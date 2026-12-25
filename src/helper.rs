//! `splash-update` - the root half of system updates, run by Settings
//! through pkexec (polkit: data/com.splashos.update.policy + rules).
//!
//! ```text
//! splash-update status                          what is installed / queued / the last result
//! splash-update stage [--sha256 HEX] [--move] IMAGE
//!                                               check IMAGE, store it, queue it for the next start
//! splash-update cancel                          drop the queued update
//! splash-update dismiss                         forget the last result
//! ```
//!
//! Output is `key=value` lines (status) or one `QUEUED <version>` /
//! `CANCELLED` / `DISMISSED` line; failures print `ERROR <message>` and
//! exit 1 (usage errors exit 2).
//!
//! Where things go: the boot manager partition (label SplashBootloader, on
//! the disk SplashOS runs from) gets the queue file; the image goes to
//! /var/lib/splashos/updates when /var is persistent (the data partition),
//! else next to the queue file.

use crate::osrelease::os_release;
use crate::update::{image_name, is_sha256, kv, parse_kv, patch_name, running, Pending, Status, PENDING, RESULT};
use crate::sys::Sys;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: splash-update status | stage [--sha256 HEX] [--move] IMAGE | cancel | dismiss";
pub const BM_LABEL: &str = "SplashBootloader";
pub const STORE: &str = "/var/lib/splashos/updates";
pub const MOUNT_DIR: &str = "/run/splash-update/bm";
/// head room kept free on the store when copying an image
const MARGIN: u64 = 256 * 1024 * 1024;

type R<T> = Result<T, String>;

/// A staged file: a full image, or a patch from `from`.
#[derive(Debug, PartialEq)]
pub struct Image {
    pub version: String,
    pub name: String,
    pub from: Option<String>,
}

pub struct Helper<'a> {
    pub sys: &'a dyn Sys,
    pub store: PathBuf,
    pub mount_dir: PathBuf,
    mounted: Option<PathBuf>,
}

/// The value of `key=` in a kernel command line.
fn param<'a>(cmdline: &'a str, key: &str) -> Option<&'a str> {
    cmdline.split_whitespace().find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
}

fn io<T>(r: std::io::Result<T>, what: &str) -> R<T> {
    r.map_err(|e| format!("{what}: {e}"))
}

impl<'a> Helper<'a> {
    pub fn new(sys: &'a dyn Sys, store: &Path, mount_dir: &Path) -> Helper<'a> {
        Helper { sys, store: store.into(), mount_dir: mount_dir.into(), mounted: None }
    }

    /// root=… → device node
    fn device(&self, spec: &str) -> Option<String> {
        let dev = if let Some(u) = spec.strip_prefix("UUID=") {
            self.sys.run("blkid", &["-U", u]).text().to_string()
        } else if spec.contains('=') {
            self.sys.run("blkid", &["-o", "device", "-t", spec]).text().lines().next().unwrap_or("").to_string()
        } else {
            spec.to_string()
        };
        dev.starts_with("/dev/").then_some(dev)
    }

    /// The boot manager partition of the disk SplashOS runs from (any one
    /// labeled SplashBootloader when that cannot be told).
    pub fn bm_device(&self) -> R<String> {
        let cmdline = self.sys.read("/proc/cmdline").unwrap_or_default();
        let on_disk = param(&cmdline, "root").and_then(|r| self.device(r)).and_then(|root| {
            let disk = self.sys.run("lsblk", &["-nro", "PKNAME", &root]).text().lines().next()?.to_string();
            let parts = self.sys.run("lsblk", &["-nrpo", "PATH,LABEL", &format!("/dev/{disk}")]);
            parts.stdout.lines().find_map(|l| {
                let mut w = l.split_whitespace();
                let path = w.next()?;
                (w.next() == Some(BM_LABEL)).then(|| path.to_string())
            })
        });
        on_disk
            .or_else(|| Some(self.sys.run("blkid", &["-L", BM_LABEL]).text().lines().next()?.to_string()).filter(|d| d.starts_with("/dev/")))
            .ok_or_else(|| "The Splash Boot Manager partition was not found".to_string())
    }

    /// The boot manager partition, mounted (where it already is, or under
    /// mount_dir until [`Helper::finish`]).
    pub(crate) fn bm(&mut self) -> R<(PathBuf, String)> {
        let dev = self.bm_device()?;
        let at = self.sys.run("findmnt", &["-nro", "TARGET", "-S", &dev]).text().lines().next().unwrap_or("").to_string();
        if !at.is_empty() {
            return Ok((PathBuf::from(at), dev));
        }
        io(std::fs::create_dir_all(&self.mount_dir), "Could not create the mount point")?;
        let out = self.sys.run("mount", &[&dev, &self.mount_dir.to_string_lossy()]);
        if !out.ok {
            return Err(format!("Could not mount the boot manager partition: {}", out.stderr.trim()));
        }
        self.mounted = Some(self.mount_dir.clone());
        Ok((self.mount_dir.clone(), dev))
    }

    pub fn finish(&mut self) {
        if let Some(at) = self.mounted.take() {
            self.sys.run("umount", &[&at.to_string_lossy()]);
        }
    }

    fn fs_info(&self, dev: &str, tag: &str) -> String {
        self.sys.run("blkid", &["-s", tag, "-o", "value", dev]).text().to_string()
    }

    /// Where the image goes: (directory, fs UUID, fs type, directory
    /// relative to that file system's root).
    fn store_location(&self, bm: &Path, bm_dev: &str) -> R<(PathBuf, String, String, String)> {
        io(std::fs::create_dir_all(&self.store), "Could not create the update directory")?;
        let line = self.sys.run("findmnt", &["-nro", "SOURCE,TARGET,FSTYPE", "-T", &self.store.to_string_lossy()]).stdout;
        let mut w = line.split_whitespace();
        let (source, target, fstype) = (w.next().unwrap_or(""), w.next().unwrap_or(""), w.next().unwrap_or(""));
        let source = source.split('[').next().unwrap_or("");
        let rel = self.store.strip_prefix(target).ok().map(|r| r.to_string_lossy().into_owned());
        let persistent = source.starts_with("/dev/") && !matches!(fstype, "overlay" | "tmpfs" | "ramfs");
        if let (true, Some(rel)) = (persistent, rel) {
            let uuid = self.fs_info(source, "UUID");
            if !uuid.is_empty() {
                return Ok((self.store.clone(), uuid, fstype.to_string(), rel));
            }
        }
        // no persistent /var: next to the queue file
        let uuid = self.fs_info(bm_dev, "UUID");
        if uuid.is_empty() {
            return Err("Could not identify the boot manager partition".into());
        }
        Ok((bm.join("splashos/update"), uuid, self.fs_info(bm_dev, "TYPE"), "splashos/update".into()))
    }

    /// What `image` is: a full SplashOS root image (with a kernel and an
    /// initramfs), or a patch for the running image (SplashBuilder's
    /// mkupdate.sh: changed files + `.splash-delta/info` and `removed`).
    pub fn inspect(&self, image: &str) -> R<Image> {
        let info = self.sys.run("unsquashfs", &["-cat", image, ".splash-delta/info"]);
        let pairs = parse_kv(&info.stdout);
        if info.ok && !kv(&pairs, "to").is_empty() {
            let (from, to) = (kv(&pairs, "from").to_string(), kv(&pairs, "to").to_string());
            let current = running(self.sys).version;
            if from != current {
                return Err(format!("This patch updates SplashOS {from}, but this computer runs {current}"));
            }
            let name = Some(kv(&pairs, "name").to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("SplashOS {to}"));
            return Ok(Image { version: to, name, from: Some(from) });
        }
        let not_splash = || "This is not a SplashOS system image".to_string();
        let mut osr = self.sys.run("unsquashfs", &["-cat", image, "etc/os-release"]);
        if !osr.ok || osr.text().is_empty() {
            osr = self.sys.run("unsquashfs", &["-cat", image, "usr/lib/os-release"]);
        }
        let distro = os_release(&osr.stdout, "VERSION_ID").ok_or_else(not_splash)?;
        let version = os_release(&osr.stdout, "IMAGE_VERSION").unwrap_or(distro);
        let name = os_release(&osr.stdout, "PRETTY_NAME").unwrap_or_else(|| format!("SplashOS {version}"));
        let listing = self.sys.run("unsquashfs", &["-l", image, "boot"]).stdout;
        if !listing.contains("/boot/vmlinuz-") || !listing.contains("/boot/initramfs-") {
            return Err("The system image has no kernel".into());
        }
        Ok(Image { version, name, from: None })
    }

    pub fn stage(&mut self, image: &str, sha256: Option<&str>, move_it: bool) -> R<String> {
        // SplashBuilder's build root, booted: an update would take the compilers
        // away that are only left out of images, and the next build needs them
        if self.sys.exists("/.build_state") {
            return Err("SplashOS is built on this partition. Update it with SplashBuilder: run.sh update".into());
        }
        let src = Path::new(image);
        if !src.is_file() {
            return Err(format!("{image}: no such file"));
        }
        let Image { version, name, from } = self.inspect(image)?;
        let sum = self.sys.run("sha256sum", &[image]);
        let sum = sum.text().split_whitespace().next().unwrap_or("").to_ascii_lowercase();
        if !is_sha256(&sum) {
            return Err("Could not read the system image".into());
        }
        if sha256.is_some_and(|want| want.to_ascii_lowercase() != sum) {
            return Err("The download is damaged (checksum mismatch)".into());
        }
        let size = io(std::fs::metadata(src), "Could not read the system image")?.len();

        let (bm, bm_dev) = self.bm()?;
        let (dir, uuid, fstype, rel) = self.store_location(&bm, &bm_dev)?;
        io(std::fs::create_dir_all(&dir), "Could not create the update directory")?;
        let file = if from.is_some() { patch_name(&version) } else { image_name(&version) };
        let dest = dir.join(&file);
        // earlier downloads / queued images
        for e in io(std::fs::read_dir(&dir), "Could not read the update directory")?.filter_map(|e| e.ok()) {
            let p = e.path();
            let n = e.file_name().to_string_lossy().into_owned();
            if (n.ends_with(".sqfs") || n.ends_with(".patch") || n.ends_with(".part")) && p != dest && p != src {
                let _ = std::fs::remove_file(p);
            }
        }
        if dest != src && !(move_it && std::fs::rename(src, &dest).is_ok()) {
            if self.sys.free_bytes(&dir.to_string_lossy()).unwrap_or(0) < size + MARGIN {
                return Err(format!("Not enough free space for the update ({} needed)", crate::units::human(size + MARGIN)));
            }
            let part = dir.join(format!("{file}.part"));
            io(std::fs::copy(src, &part), "Could not copy the system image")?;
            io(std::fs::rename(&part, &dest), "Could not copy the system image")?;
            if move_it {
                let _ = std::fs::remove_file(src);
            }
        }
        // root's file now (a moved download belonged to the user)
        use std::os::unix::fs::PermissionsExt;
        let _ = std::os::unix::fs::chown(&dest, Some(0), Some(0));
        let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o644));

        let queue = Pending { version: version.clone(), name, image_uuid: uuid, image_fstype: fstype, image_path: format!("{rel}/{file}"), sha256: sum, size, from };
        let pending = bm.join(PENDING);
        io(std::fs::create_dir_all(pending.parent().expect("has a parent")), "Could not write the update queue")?;
        let tmp = pending.with_extension("tmp");
        io(std::fs::write(&tmp, queue.to_text()), "Could not write the update queue")?;
        io(std::fs::rename(&tmp, &pending), "Could not write the update queue")?;
        let _ = std::fs::remove_file(bm.join(RESULT));
        self.sys.run("sync", &[]);
        Ok(version)
    }

    pub fn status(&mut self) -> Status {
        let r = running(self.sys);
        let mut s = Status { current: r.version, current_name: r.name, ..Default::default() };
        if let Ok((bm, _)) = self.bm() {
            if let Some(p) = std::fs::read_to_string(bm.join(PENDING)).ok().and_then(|t| Pending::parse(&t)) {
                s.pending_name = if p.name.is_empty() { format!("SplashOS {}", p.version) } else { p.name };
                s.pending = Some(p.version);
            }
            if let Ok(t) = std::fs::read_to_string(bm.join(RESULT)) {
                let r = parse_kv(&t);
                s.result = Some((kv(&r, "status") == "ok", kv(&r, "version").into(), kv(&r, "message").into()));
            }
        }
        s
    }

    pub fn cancel(&mut self) -> R<()> {
        let (bm, _) = self.bm()?;
        let _ = std::fs::remove_file(bm.join(PENDING));
        for dir in [self.store.clone(), bm.join("splashos/update")] {
            for e in std::fs::read_dir(dir).into_iter().flatten().filter_map(|e| e.ok()) {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.ends_with(".sqfs") || n.ends_with(".patch") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        self.sys.run("sync", &[]);
        Ok(())
    }

    pub fn dismiss(&mut self) -> R<()> {
        let (bm, _) = self.bm()?;
        let _ = std::fs::remove_file(bm.join(RESULT));
        Ok(())
    }
}

/// The helper's command line → exit status.
pub fn run(h: &mut Helper, args: &[String], out: &mut dyn Write) -> i32 {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let usage = |out: &mut dyn Write| {
        let _ = writeln!(out, "{USAGE}");
        2
    };
    let result = match a.as_slice() {
        ["status"] => {
            let s = h.status();
            let _ = write!(out, "{}", s.to_text());
            Ok(None)
        }
        ["cancel"] => h.cancel().map(|_| Some("CANCELLED".to_string())),
        ["dismiss"] => h.dismiss().map(|_| Some("DISMISSED".to_string())),
        ["stage", rest @ ..] => {
            let (mut sha, mut mv, mut image) = (None, false, None);
            let mut it = rest.iter();
            while let Some(x) = it.next() {
                match *x {
                    "--sha256" => match it.next() {
                        Some(v) => sha = Some(*v),
                        None => return usage(out),
                    },
                    "--move" => mv = true,
                    f if !f.starts_with('-') && image.is_none() => image = Some(f),
                    _ => return usage(out),
                }
            }
            let Some(image) = image else { return usage(out) };
            if h.sys.euid() != 0 {
                Err("splash-update must run as root".into())
            } else {
                h.stage(image, sha, mv).map(|v| Some(format!("QUEUED {v}")))
            }
        }
        _ => return usage(out),
    };
    h.finish();
    match result {
        Ok(line) => {
            if let Some(l) = line {
                let _ = writeln!(out, "{l}");
            }
            0
        }
        Err(e) => {
            let _ = writeln!(out, "ERROR {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests;
