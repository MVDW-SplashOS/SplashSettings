//! splash-keep: what somebody chose for the whole system - the device name,
//! the time zone, automatic time, the keyboard of the login screen - after a
//! restart. hostnamectl, timedatectl and localectl write that to /etc, which
//! is the image's again at every start.
//!
//! `save` copies what differs from the image to /var/lib/splashos/keep: when
//! one of the files changes (splash-keep-save.path, so it does not matter
//! which program changed it) and when the system stops. `apply` puts it back
//! early in the boot (splash-keep.service).

use crate::sys::Sys;
use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

const HOSTNAME: &str = "etc/hostname";
const ZONE: &str = "etc/localtime";
const CONSOLE: &str = "etc/vconsole.conf";
pub const FILES: [&str; 4] = [HOSTNAME, ZONE, CONSOLE, "etc/X11/xorg.conf.d/00-keyboard.conf"];
/// "yes" or "no": is the clock set over the internet?
const TIME: &str = "automatic-time";
const TIMESYNC: &str = "systemd-timesyncd.service";

#[derive(Clone, Debug, PartialEq)]
enum What {
    Text(Vec<u8>),
    Link(PathBuf),
}

fn look(p: &Path) -> Option<What> {
    let m = std::fs::symlink_metadata(p).ok()?;
    if m.is_symlink() {
        return std::fs::read_link(p).ok().map(What::Link);
    }
    // (none of these is ever big)
    (m.is_file() && m.len() < 1 << 16).then(|| std::fs::read(p).ok().map(What::Text)).flatten()
}

/// Whole or not at all, also when the power goes.
fn put(p: &Path, what: &What) -> std::io::Result<()> {
    std::fs::create_dir_all(p.parent().expect("in a folder"))?;
    let mut name = p.file_name().expect("a file").to_os_string();
    name.push(".splash-keep");
    let new = p.with_file_name(name);
    let _ = std::fs::remove_file(&new);
    match what {
        What::Link(to) => symlink(to, &new)?,
        What::Text(t) => {
            let mut f = std::fs::File::create(&new)?;
            f.write_all(t)?;
            f.set_permissions(std::fs::Permissions::from_mode(0o644))?;
            f.sync_all()?;
        }
    }
    std::fs::rename(new, p)
}

pub struct Keep<'a> {
    sys: &'a dyn Sys,
    root: PathBuf,
}

impl Keep<'_> {
    pub fn new<'a>(sys: &'a dyn Sys, root: &Path) -> Keep<'a> {
        Keep { sys, root: root.into() }
    }

    fn kept(&self, rel: &str) -> PathBuf {
        self.root.join("var/lib/splashos/keep").join(rel)
    }

    /// What the image had, from this start.
    fn image(&self, rel: &str) -> PathBuf {
        self.root.join("run/splashos/keep").join(rel)
    }

    fn time(&self) -> What {
        let on = self.sys.run("systemctl", &["is-enabled", TIMESYNC]).text() == "enabled";
        What::Text(if on { "yes\n" } else { "no\n" }.into())
    }

    /// Can it be put back? A newer image may not have that time zone.
    fn fits(&self, rel: &str, what: &What) -> bool {
        match (rel, what) {
            (ZONE, What::Link(to)) => to.to_string_lossy().contains("zoneinfo/") && self.root.join("etc").join(to.strip_prefix("/").map_or(to.clone(), |t| self.root.join(t))).is_file(),
            (HOSTNAME, What::Text(t)) => {
                let name = String::from_utf8_lossy(t);
                let name = name.trim();
                !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
            }
            (ZONE, _) => false,
            (_, What::Text(_)) => true,
            _ => false,
        }
    }

    pub fn apply(&self) -> std::io::Result<()> {
        // (again on a running system: the image's are known already)
        if !self.image("").exists() {
            std::fs::create_dir_all(self.image(""))?;
            for f in FILES {
                if let Some(w) = look(&self.root.join(f)) {
                    put(&self.image(f), &w)?;
                }
            }
            put(&self.image(TIME), &self.time())?;
        }
        for f in FILES {
            let Some(what) = look(&self.kept(f)) else { continue };
            if !self.fits(f, &what) {
                eprintln!("splash-keep: {f} cannot be put back");
                continue;
            }
            let to = self.root.join(f);
            if look(&to).as_ref() == Some(&what) {
                continue;
            }
            // one that fails does not keep the others away
            if let Err(e) = put(&to, &what) {
                eprintln!("splash-keep: {f}: {e}");
                continue;
            }
            match (f, &what) {
                // systemd has set the image's already
                (HOSTNAME, What::Text(t)) => {
                    if let Err(e) = std::fs::write(self.root.join("proc/sys/kernel/hostname"), String::from_utf8_lossy(t).trim()) {
                        eprintln!("splash-keep: the device name: {e}");
                    }
                }
                (CONSOLE, _) => {
                    self.sys.run("systemctl", &["--no-block", "try-restart", "systemd-vconsole-setup.service"]);
                }
                _ => {}
            }
        }
        if let Some(time) = look(&self.kept(TIME)).filter(|t| *t != self.time()) {
            // not waiting: at boot its start waits for this program
            let verb = if time == What::Text("no\n".into()) { "disable" } else { "enable" };
            let out = self.sys.run("systemctl", &["--no-block", "--now", verb, TIMESYNC]);
            if !out.ok {
                eprintln!("splash-keep: automatic time: {}", out.stderr.trim());
            }
        }
        Ok(())
    }

    fn save_one(&self, rel: &str, now: Option<What>) -> std::io::Result<()> {
        let kept = self.kept(rel);
        let now = now.filter(|w| rel == TIME || self.fits(rel, w)).filter(|w| look(&self.image(rel)).as_ref() != Some(w));
        match now {
            Some(w) if look(&kept).as_ref() == Some(&w) => Ok(()),
            Some(w) => put(&kept, &w),
            // the image's: a newer image may change it
            None if std::fs::symlink_metadata(&kept).is_ok() => std::fs::remove_file(&kept),
            None => Ok(()),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        if !self.image("").exists() {
            return Err(std::io::Error::other("what the image has is not known: run splash-keep apply first"));
        }
        for f in FILES {
            self.save_one(f, look(&self.root.join(f)))?;
        }
        self.save_one(TIME, Some(self.time()))
    }
}

pub fn run(k: &Keep, args: &[String]) -> i32 {
    let done = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["apply"] => k.apply(),
        ["save"] => k.save(),
        _ => {
            eprintln!("usage: splash-keep apply|save");
            return 2;
        }
    };
    match done {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("splash-keep: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::{FakeSys, Out};

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Tmp {
        /// The image's /etc, as after every start.
        fn boot(&self) {
            for d in ["etc", "run", "proc"] {
                let _ = std::fs::remove_dir_all(self.0.join(d));
            }
            self.write(HOSTNAME, "splashos\n");
            self.write(CONSOLE, "KEYMAP=us\n");
            self.write("proc/sys/kernel/hostname", "splashos");
            self.zone("Europe/Brussels");
        }
        fn write(&self, rel: &str, text: &str) {
            std::fs::create_dir_all(self.0.join(rel).parent().unwrap()).unwrap();
            std::fs::write(self.0.join(rel), text).unwrap();
        }
        fn read(&self, rel: &str) -> String {
            std::fs::read_to_string(self.0.join(rel)).unwrap_or_default()
        }
        fn zone(&self, name: &str) {
            let _ = std::fs::remove_file(self.0.join(ZONE));
            symlink(format!("../usr/share/zoneinfo/{name}"), self.0.join(ZONE)).unwrap();
        }
    }

    fn new(name: &str) -> (Tmp, FakeSys) {
        let t = Tmp(std::env::temp_dir().join(format!("splash-keep-{name}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&t.0);
        for z in ["Europe/Brussels", "Asia/Tokyo"] {
            t.write(&format!("usr/share/zoneinfo/{z}"), z);
        }
        t.boot();
        let sys = FakeSys::new();
        sys.on("systemctl is-enabled", Out::ok("enabled\n"));
        (t, sys)
    }

    #[test]
    fn across_a_restart() {
        let (t, sys) = new("restart");
        let k = Keep::new(&sys, &t.0);
        assert!(k.save().is_err(), "nothing to compare with");
        k.apply().unwrap();
        k.save().unwrap();
        assert!(FILES.iter().chain([&TIME]).all(|f| !k.kept(f).exists()), "the image's own is not kept");

        t.write(HOSTNAME, "keuken\n");
        t.zone("Asia/Tokyo");
        t.write(FILES[3], "Option \"XkbLayout\" \"be\"\n");
        sys.first("systemctl is-enabled", Out::fail(""));
        k.save().unwrap();
        assert!(!k.kept(CONSOLE).exists());

        t.boot();
        sys.first("systemctl is-enabled", Out::ok("enabled\n"));
        k.apply().unwrap();
        assert_eq!((t.read(HOSTNAME), t.read(ZONE), t.read("proc/sys/kernel/hostname")), ("keuken\n".into(), "Asia/Tokyo".into(), "keuken".into()));
        assert!(t.read(FILES[3]).contains("be") && t.read(CONSOLE) == "KEYMAP=us\n");
        assert!(sys.ran("systemctl --no-block --now disable systemd-timesyncd.service"));
        // still known as chosen, not as the image's
        k.apply().unwrap();
        sys.first("systemctl is-enabled", Out::fail(""));
        k.save().unwrap();
        assert_eq!((k.kept(HOSTNAME).exists(), k.kept(TIME).exists()), (true, true));

        // back to what the image has
        t.write(HOSTNAME, "splashos\n");
        t.zone("Europe/Brussels");
        sys.first("systemctl is-enabled", Out::ok("enabled\n"));
        k.save().unwrap();
        assert!(!k.kept(HOSTNAME).exists() && std::fs::symlink_metadata(k.kept(ZONE)).is_err() && !k.kept(TIME).exists());
    }

    #[test]
    fn what_does_not_fit() {
        let (t, sys) = new("odd");
        let k = Keep::new(&sys, &t.0);
        t.write("var/lib/splashos/keep/etc/hostname", "no good!\n");
        std::fs::create_dir_all(k.kept("etc")).unwrap();
        symlink("../usr/share/zoneinfo/Mars/Olympus", k.kept(ZONE)).unwrap();
        k.apply().unwrap();
        assert_eq!((t.read(HOSTNAME), t.read(ZONE)), ("splashos\n".into(), "Europe/Brussels".into()));
        assert_eq!(run(&k, &["x".into()]), 2);
    }
}
