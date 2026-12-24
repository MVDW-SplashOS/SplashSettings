//! Drivers that are not part of the SplashOS image, because of their size or
//! their license: NVIDIA's own, DisplayLink, ... (the Devices page, and the
//! root helper `splash-drivers`).
//!
//! splash-drivers refresh        fetch the list from syspkg.splashos.com
//! splash-drivers install NAME   download, compile and use a driver
//! splash-drivers remove NAME    stop using it
//! splash-drivers apply          at boot: put the installed ones in place
//! splash-drivers rebuild        compile what is missing for this kernel
//! splash-drivers instead MODULE at boot, by modprobe: is another driver
//!                               used instead of the kernel's MODULE?
//! splash-drivers notify         as a user: tell about a driver that fits
//!
//! The list (`drivers/index.json`, made from `drivers/` in the configuration
//! repository) is signed: what comes from it is run as root. It has the
//! hardware a driver is for, a small recipe, and where its maker has the
//! driver itself, all with their checksums.
//!
//! /usr and /etc are new at every start, so a driver lives in
//! [`STORE`]`/NAME`: `root/` is linked into the system at boot, and
//! `modules/KERNEL/` too when it was compiled for this kernel. After an
//! update of SplashOS with a new kernel it is compiled again in the
//! background, and until then the device works as if it was not installed.
//! `splashos.drivers=off` on the kernel command line leaves all of them out.

use crate::devices::{read, R};
use crate::sys::Sys;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const USAGE: &str = "usage: splash-drivers refresh | install NAME | remove NAME | apply | rebuild | instead MODULE | notify";
/// below /var: kept on the data partition
pub const STORE: &str = "var/lib/splashos/drivers";
/// what is going on, for Settings; gone after a restart
pub const RUN: &str = "run/splashos/drivers";
const URL: &str = "https://syspkg.splashos.com/drivers";
const ALL_OFF: &str = "splashos.drivers=off";
/// The private half is a secret of the configuration repository.
const KEY: &str = include_str!("../data/drivers.pem");

#[derive(Clone, Debug, PartialEq, Default)]
pub struct File {
    pub url: String,
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

/// One driver of the list.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Extra {
    pub name: String,
    pub title: String,
    pub maker: String,
    pub about: String,
    pub version: String,
    /// name and address
    pub license: (String, String),
    fits: Vec<Fit>,
    /// starts with the next start of the computer
    pub restart: bool,
    /// kernel modules to load; none: it has none
    modules: Vec<String>,
    /// modules of the kernel that stay out when this one is used
    instead: Vec<String>,
    /// bytes on the disk while installing
    pub space: u64,
    recipe: File,
    downloads: Vec<File>,
}

/// Hardware: a bus, a vendor, and devices (none: all of them) or a class.
#[derive(Clone, Debug, PartialEq, Default)]
struct Fit {
    bus: String,
    vendor: String,
    devices: Vec<String>,
    class: String,
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_string()
}

fn texts(v: &Value, key: &str) -> Vec<String> {
    v[key].as_array().into_iter().flatten().filter_map(|s| Some(s.as_str()?.to_string())).collect()
}

/// a name in paths and on command lines
fn is_name(s: &str) -> bool {
    !s.is_empty() && !s.starts_with(['-', '.']) && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

impl File {
    fn read(v: &Value) -> Option<File> {
        let f = File { url: text(v, "url"), name: text(v, "name"), sha256: text(v, "sha256"), size: v["size"].as_u64()? };
        (is_name(&f.name) && f.sha256.len() == 64 && f.url.starts_with("https://")).then_some(f)
    }
}

impl Extra {
    fn read(v: &Value) -> Option<Extra> {
        let fits = v["fits"].as_array()?.iter().map(|f| Fit { bus: text(f, "bus"), vendor: text(f, "vendor"), devices: texts(f, "devices"), class: text(f, "class") });
        let e = Extra {
            name: text(v, "name"),
            title: text(v, "title"),
            maker: text(v, "maker"),
            about: text(v, "about"),
            version: text(v, "version"),
            license: (text(&v["license"], "name"), text(&v["license"], "url")),
            fits: fits.collect(),
            restart: v["restart"].as_bool().unwrap_or(false),
            modules: texts(v, "modules"),
            instead: texts(v, "instead"),
            space: v["space"].as_u64().unwrap_or(0),
            recipe: File::read(&v["recipe"])?,
            downloads: v["downloads"].as_array()?.iter().map(File::read).collect::<Option<_>>()?,
        };
        let good = [&e.name, &e.version].into_iter().chain(&e.modules).chain(&e.instead).all(|n| is_name(n));
        good.then_some(e)
    }

    /// What has to be fetched, in bytes.
    pub fn size(&self) -> u64 {
        self.recipe.size + self.downloads.iter().map(|d| d.size).sum::<u64>()
    }
}

/// The drivers of a list; what a newer SplashOS has to understand is skipped.
pub fn list(index: &str) -> Vec<Extra> {
    let v: Value = serde_json::from_str(index).unwrap_or_default();
    if v["format"] != 1 {
        return Vec::new();
    }
    v["drivers"].as_array().into_iter().flatten().filter_map(Extra::read).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// can be installed
    Offered,
    /// what is being done, and how far it is
    Busy(String, Option<f64>),
    Works,
    /// installed (or another version, or removed): the next start
    Restart,
    /// installed, but not at work
    Failed(String),
}

/// A driver for this computer, or an installed one.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub driver: Extra,
    /// keys of the devices it is for, as in `Device::ids` ("10de:2684")
    pub ids: Vec<String>,
    pub installed: Option<String>,
    pub state: State,
}

impl Offer {
    pub fn update(&self) -> bool {
        self.installed.as_ref().is_some_and(|v| *v != self.driver.version) && matches!(self.state, State::Works | State::Failed(_))
    }
}

pub struct Extras<'a> {
    sys: &'a dyn Sys,
    root: PathBuf,
}

fn dirs(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    all.sort();
    all
}

fn say(e: std::io::Error) -> String {
    e.to_string()
}

/// The files and links below `dir`, relative to it.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for p in dirs(dir) {
        let name = PathBuf::from(p.file_name().expect("of a directory"));
        if p.is_dir() && !p.is_symlink() {
            all.extend(files(&p).into_iter().map(|f| name.join(f)));
        } else {
            all.push(name);
        }
    }
    all
}

impl<'a> Extras<'a> {
    pub fn new(sys: &'a dyn Sys, root: &Path) -> Extras<'a> {
        Extras { sys, root: root.into() }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    fn store(&self, name: &str) -> PathBuf {
        self.at(STORE).join(name)
    }

    fn kernel(&self) -> String {
        read(&self.at("proc/sys/kernel/osrelease"))
    }

    // ---- looking -----------------------------------------------------------

    /// "10de:2684" of all hardware `e` is for.
    fn matching(&self, e: &Extra) -> Vec<String> {
        let mut found = Vec::new();
        for (bus, vendor, device, class) in [("pci", "vendor", "device", "class"), ("usb", "idVendor", "idProduct", "bDeviceClass")] {
            for d in dirs(&self.at(&format!("sys/bus/{bus}/devices"))) {
                let get = |f: &str| read(&d.join(f)).trim_start_matches("0x").to_lowercase();
                let (v, p, c) = (get(vendor), get(device), get(class));
                let fits = e.fits.iter().any(|f| f.bus == bus && f.vendor == v && c.starts_with(&f.class) && (f.devices.is_empty() || f.devices.contains(&p)));
                let id = format!("{v}:{p}");
                if fits && !found.contains(&id) {
                    found.push(id);
                }
            }
        }
        found
    }

    fn known(&self) -> Vec<Extra> {
        list(&std::fs::read_to_string(self.store("index.json")).unwrap_or_default())
    }

    /// The names of what is installed.
    fn names(&self) -> Vec<String> {
        let name = |p: PathBuf| p.join("driver.json").exists().then(|| p.file_name()?.to_str().filter(|n| !n.ends_with(".new")).map(String::from))?;
        dirs(&self.at(STORE)).into_iter().filter_map(name).collect()
    }

    fn info(&self, name: &str) -> Option<Extra> {
        Extra::read(&serde_json::from_str(&std::fs::read_to_string(self.store(name).join("driver.json")).ok()?).ok()?)
    }

    /// What fits this computer, and what is installed.
    pub fn offers(&self) -> Vec<Offer> {
        let mut all = Vec::new();
        let known = self.known();
        // installed, but no longer in the list
        let gone: Vec<Extra> = self.names().iter().filter(|n| known.iter().all(|k| k.name != **n)).filter_map(|n| self.info(n)).collect();
        for driver in known.into_iter().chain(gone) {
            let dir = self.store(&driver.name);
            let (ids, now, next) = (self.matching(&driver), self.info(&driver.name), self.info(&format!("{}.new", driver.name)));
            let status: Value = serde_json::from_str(&std::fs::read_to_string(self.at(RUN).join(format!("{}.json", driver.name))).unwrap_or_default()).unwrap_or_default();
            // a helper that was killed says nothing any more
            let busy = status["pid"].as_u64().is_some_and(|p| self.at(&format!("proc/{p}")).exists());
            let failed = || read(&dir.join("failed"));
            let state = match () {
                _ if busy => State::Busy(text(&status, "step"), status["part"].as_f64()),
                _ if next.is_some() || dir.join("removed").exists() => State::Restart,
                _ if now.is_none() => match text(&status, "failed") {
                    e if e.is_empty() => State::Offered,
                    e => State::Failed(e),
                },
                _ if !failed().is_empty() => State::Failed(failed()),
                _ if self.at(RUN).join(format!("{}.on", driver.name)).exists() => State::Works,
                _ => State::Restart,
            };
            let installed = now.or(next).map(|e| e.version).filter(|_| !dir.join("removed").exists());
            if !ids.is_empty() || installed.is_some() || state == State::Restart {
                all.push(Offer { driver, ids, installed, state });
            }
        }
        all
    }

    // ---- the list ----------------------------------------------------------

    fn fetch(&self, f: &File, to: &Path) -> R<()> {
        let to = to.to_string_lossy();
        let size = f.size.to_string();
        // the size: a page of the maker instead of the file is not kept
        let limit = if f.size > 0 { size.as_str() } else { "4000000" };
        let out = self.sys.run("curl", &["-fsSL", "--proto", "=https", "--retry", "3", "--connect-timeout", "20", "--speed-limit", "1000", "--speed-time", "60", "--max-filesize", limit, "-A", "SplashOS", "-o", &to, "--", &f.url]);
        if !out.ok {
            // "curl: (6) Could not resolve host: x.org"
            let why = out.stderr.trim().lines().last().unwrap_or("").to_string();
            let why = if why.contains("resolve host") { "There is no connection to the internet" } else { why.split_once(") ").map_or(why.as_str(), |w| w.1) };
            return Err(format!("{} could not be downloaded. {why}", f.name).trim_end().into());
        }
        if !f.sha256.is_empty() {
            let sum = self.sys.run("sha256sum", &["--", &to]);
            if sum.stdout.split_whitespace().next() != Some(&f.sha256) {
                let _ = std::fs::remove_file(&*to);
                return Err(format!("{} is not the file it should be; it was not used", f.name));
            }
        }
        Ok(())
    }

    pub fn refresh(&self) -> R<()> {
        let dir = self.at(STORE);
        std::fs::create_dir_all(&dir).map_err(say)?;
        let (new, signature, key) = (dir.join(".index.new"), dir.join(".index.sig"), dir.join(".key"));
        let file = |name: &str| File { url: format!("{URL}/{name}?t={}", now()), name: name.into(), ..File::default() };
        let done = (|| {
            self.fetch(&file("index.json"), &new)?;
            self.fetch(&file("index.json.sig"), &signature)?;
            std::fs::write(&key, KEY).map_err(say)?;
            let [n, s, k] = [&new, &signature, &key].map(|p| p.to_string_lossy());
            let ok = self.sys.run("openssl", &["pkeyutl", "-verify", "-pubin", "-inkey", &k, "-rawin", "-in", &n, "-sigfile", &s]).ok;
            let text = std::fs::read_to_string(&new).map_err(say)?;
            if !ok || list(&text).is_empty() {
                return Err("The list of drivers is not signed by SplashOS; it was not used".to_string());
            }
            // an old list, with a fault that was repaired since, is signed too
            let made = |t: &str| serde_json::from_str::<Value>(t).ok().and_then(|v| v["made"].as_u64()).unwrap_or(0);
            let old = std::fs::read_to_string(dir.join("index.json")).unwrap_or_default();
            if made(&text) < made(&old) {
                return Err("The list of drivers is older than the one here; it was not used".to_string());
            }
            if text != old {
                std::fs::rename(&new, dir.join("index.json")).map_err(say)?;
            }
            Ok(())
        })();
        for f in [&new, &signature, &key] {
            let _ = std::fs::remove_file(f);
        }
        done
    }

    // ---- installing --------------------------------------------------------

    fn status(&self, name: &str, v: Value) {
        let dir = self.at(RUN);
        let _ = std::fs::create_dir_all(&dir);
        let tmp = dir.join(format!("{name}.tmp"));
        if std::fs::write(&tmp, v.to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, dir.join(format!("{name}.json")));
        }
    }

    fn step(&self, name: &str, step: &str, part: Option<f64>) {
        self.status(name, json!({ "pid": std::process::id(), "step": step, "part": part }));
    }

    /// `f`, and in the status how far it is.
    fn follow<T>(&self, name: &str, step: &str, part: impl Fn() -> f64 + Sync, f: impl FnOnce() -> T) -> T {
        let (done, dir) = (AtomicBool::new(false), self.at(RUN));
        let _ = std::fs::create_dir_all(&dir);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    // the same as `step`: `self` stays in its thread
                    let v = json!({ "pid": std::process::id(), "step": step, "part": part().clamp(0.0, 1.0) });
                    let tmp = dir.join(format!("{name}.tmp"));
                    if std::fs::write(&tmp, v.to_string()).is_ok() {
                        let _ = std::fs::rename(&tmp, dir.join(format!("{name}.json")));
                    }
                    std::thread::park_timeout(Duration::from_millis(500));
                }
            });
            let r = f();
            done.store(true, Ordering::Relaxed);
            r
        })
    }

    /// One part of a recipe; what it says is in `build.log`.
    fn recipe(&self, dir: &Path, part: &str, e: &Extra) -> R<()> {
        let kernel = self.kernel();
        let set = |k: &str, v: &Path| format!("{k}={}", v.display());
        let vars = [
            "PATH=/usr/bin:/usr/sbin".to_string(),
            "HOME=/root".into(),
            "LC_ALL=C.UTF-8".into(),
            format!("VERSION={}", e.version),
            format!("KERNEL={kernel}"),
            set("DOWNLOADS", &dir.join("downloads")),
            set("ROOT", &dir.join("root")),
            // where it is in the end
            set("DRIVER", &self.store(&e.name)),
            set("SOURCE", &dir.join("source")),
            set("MODULES", &dir.join("modules").join(&kernel)),
            set("WORK", &dir.join("work")),
        ];
        let line = "cd \"$1\" && exec nice -n 10 bash -e recipe/build.sh \"$2\" >> build.log 2>&1 < /dev/null";
        let here = dir.to_string_lossy();
        let args: Vec<&str> = std::iter::once("-i").chain(vars.iter().map(String::as_str)).chain(["bash", "-c", line, "splash-drivers", &here, part]).collect();
        std::fs::create_dir_all(dir.join("work")).map_err(say)?;
        let out = self.sys.run("env", &args);
        let _ = std::fs::remove_dir_all(dir.join("work"));
        if out.ok {
            return Ok(());
        }
        let log = std::fs::read(dir.join("build.log")).unwrap_or_default();
        let log = String::from_utf8_lossy(&log);
        // the first complaint of a compiler says more than its last line
        let why = log.lines().rev().take(400).collect::<Vec<_>>().into_iter().rev().find(|l| l.contains("rror:") || l.contains("***")).or(log.lines().last()).unwrap_or("").trim().to_string();
        Err(why.chars().take(200).collect())
    }

    fn compile(&self, dir: &Path, e: &Extra) -> R<()> {
        if e.modules.is_empty() || self.compiled(dir, e) {
            return Ok(());
        }
        let kernel = self.kernel();
        let to = dir.join("modules").join(&kernel);
        let _ = std::fs::remove_dir_all(&to);
        std::fs::create_dir_all(&to).map_err(say)?;
        let done = self.recipe(dir, "modules", e).map_err(|why| format!("It does not work with this version of SplashOS yet (Linux {kernel}). {why}")).and_then(|_| if self.compiled(dir, e) { Ok(()) } else { Err("The driver has no module for this kernel".to_string()) });
        if done.is_err() {
            let _ = std::fs::remove_dir_all(&to);
        }
        done
    }

    /// Is there a module for this kernel, all of them?
    fn compiled(&self, dir: &Path, e: &Extra) -> bool {
        let dir = dir.join("modules").join(self.kernel());
        e.modules.iter().all(|m| dir.join(format!("{m}.ko")).exists())
    }

    pub fn install(&self, name: &str) -> R<()> {
        self.step(name, "Looking for the driver…", None);
        let new = self.store(&format!("{name}.new"));
        let done = self.install_to(name, &new);
        match &done {
            Ok(()) => {
                let _ = std::fs::remove_file(self.at(RUN).join(format!("{name}.json")));
            }
            Err(e) => {
                // for whoever wants to know more
                let _ = std::fs::copy(new.join("build.log"), self.at(RUN).join(format!("{name}.log")));
                let _ = std::fs::remove_dir_all(&new);
                self.status(name, json!({ "failed": e }));
            }
        }
        done
    }

    fn install_to(&self, name: &str, new: &Path) -> R<()> {
        // without a connection the list that is here may do, and else the
        // download says what is wrong
        let fresh = self.refresh();
        let raw = std::fs::read_to_string(self.store("index.json")).unwrap_or_default();
        let e = match list(&raw).into_iter().find(|e| e.name == name) {
            Some(e) => e,
            None => return Err(fresh.err().unwrap_or_else(|| format!("There is no driver {name}"))),
        };
        if let Some(free) = self.sys.free_bytes(&self.at("var").to_string_lossy()).filter(|f| *f < e.space) {
            return Err(format!("There is not enough free space: {:.1} GB is needed, {:.1} GB is free", e.space as f64 / 1e9, free as f64 / 1e9));
        }
        let _ = std::fs::remove_dir_all(new);
        let downloads = new.join("downloads");
        for d in ["downloads", "recipe", "root", "source"] {
            std::fs::create_dir_all(new.join(d)).map_err(say)?;
        }
        let all: Vec<&File> = std::iter::once(&e.recipe).chain(&e.downloads).collect();
        let (total, dir) = (e.size().max(1), downloads.clone());
        let have = move || dirs(&dir).iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum::<u64>() as f64 / total as f64;
        self.follow(name, "Downloading…", have, || all.iter().try_for_each(|f| self.fetch(f, &downloads.join(&f.name))))?;
        self.step(name, "Installing…", None);
        let [from, to] = [downloads.join(&e.recipe.name), new.join("recipe")].map(|p| p.to_string_lossy().into_owned());
        let out = self.sys.run("tar", &["-xf", &from, "-C", &to, "--no-same-owner"]);
        if !out.ok {
            return Err(format!("The recipe of the driver could not be opened. {}", out.stderr.trim()));
        }
        self.recipe(new, "prepare", &e).map_err(|why| format!("The driver could not be unpacked. {why}"))?;
        let _ = std::fs::remove_dir_all(&downloads);
        if !e.modules.is_empty() {
            self.step(name, "Preparing it for this version of SplashOS…", None);
            self.compile(new, &e)?;
        }
        // last: with this file it is complete
        let v: Value = serde_json::from_str(&raw).unwrap_or_default();
        let own = v["drivers"].as_array().into_iter().flatten().find(|d| d["name"] == name).cloned().unwrap_or_default();
        std::fs::write(new.join("driver.json"), own.to_string()).map_err(say)?;
        self.sys.run("sync", &["-f", &new.to_string_lossy()]);
        if e.restart {
            return Ok(());
        }
        self.step(name, "Starting the driver…", None);
        self.stop(name);
        self.promote(name)?;
        self.start(&[name.to_string()]);
        match read(&self.store(name).join("failed")) {
            why if why.is_empty() => Ok(()),
            why => Err(why),
        }
    }

    /// The new version in place of the old one.
    fn promote(&self, name: &str) -> R<()> {
        let (new, dir) = (self.store(&format!("{name}.new")), self.store(name));
        if !new.join("driver.json").exists() {
            // an installation that was cut off
            let _ = std::fs::remove_dir_all(&new);
            return Ok(());
        }
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(say)?;
        }
        std::fs::rename(&new, &dir).map_err(say)
    }

    pub fn remove(&self, name: &str) -> R<()> {
        let _ = std::fs::remove_file(self.at(RUN).join(format!("{name}.json")));
        let (new, dir) = (self.store(&format!("{name}.new")), self.store(name));
        let _ = std::fs::remove_dir_all(&new);
        if !dir.exists() {
            return Ok(());
        }
        // in use until the next start: apply removes it then
        if self.info(name).is_some_and(|e| e.restart) && self.at(RUN).join(format!("{name}.on")).exists() {
            return std::fs::write(dir.join("removed"), "").map_err(say);
        }
        self.stop(name);
        std::fs::remove_dir_all(&dir).map_err(|e| format!("The driver could not be removed. {e}"))
    }

    // ---- at work -----------------------------------------------------------

    /// (link, what it points to) of an installed driver
    fn links(&self, name: &str) -> Vec<(PathBuf, PathBuf)> {
        let (dir, kernel) = (self.store(name), self.kernel());
        let link = |from: PathBuf, to: PathBuf| files(&from).into_iter().map(move |f| (to.join(&f), from.join(&f))).collect::<Vec<_>>();
        let mut all = link(dir.join("root"), self.root.clone());
        all.extend(link(dir.join("modules").join(&kernel), self.at(&format!("usr/lib/modules/{kernel}/updates/{name}"))));
        all
    }

    /// Everything knows the new files, or that they are gone.
    fn settle(&self) {
        self.sys.run("depmod", &["-a", &self.kernel()]);
        self.sys.run("ldconfig", &[]);
        self.sys.run("systemctl", &["daemon-reload"]);
        self.sys.run("udevadm", &["control", "--reload"]);
    }

    fn link(&self, name: &str) -> R<()> {
        for (link, file) in self.links(name) {
            if std::fs::read_link(&link).is_ok_and(|l| l == file) {
                continue;
            }
            // SplashOS' own files stay what they are
            if std::fs::read_link(&link).is_ok_and(|l| l.starts_with(self.at(STORE))) {
                return Err("Another driver that is installed cannot be used at the same time. Remove one of them".into());
            }
            if link.symlink_metadata().is_ok() {
                return Err(format!("{} is part of SplashOS", link.display()));
            }
            std::fs::create_dir_all(link.parent().expect("a file in a directory")).and_then(|_| std::os::unix::fs::symlink(&file, &link)).map_err(|e| format!("{}: {e}", link.display()))?;
        }
        Ok(())
    }

    fn unlink(&self, name: &str) {
        for (link, file) in self.links(name) {
            if std::fs::read_link(&link).is_ok_and(|l| l == file) {
                let _ = std::fs::remove_file(&link);
            }
        }
        let _ = std::fs::remove_file(self.at(RUN).join(format!("{name}.on")));
    }

    fn stop(&self, name: &str) {
        let Some(e) = self.info(name) else { return };
        if self.at(RUN).join(format!("{name}.on")).exists() {
            let _ = self.recipe(&self.store(name), "stop", &e);
            for m in &e.modules {
                self.sys.run("modprobe", &["-r", "--", m]);
            }
            self.unlink(name);
            self.settle();
        }
    }

    /// Put drivers in place and start them. One that does not start is taken
    /// away again: a device that works badly is better than none.
    fn start(&self, names: &[String]) {
        let ready: Vec<(String, Extra)> = names.iter().filter_map(|n| Some((n.clone(), self.info(n)?))).filter(|(n, e)| self.compiled(&self.store(n), e)).collect();
        if ready.is_empty() {
            return;
        }
        let _ = std::fs::create_dir_all(self.at(RUN));
        let linked: Vec<R<()>> = ready.iter().map(|(n, _)| self.link(n)).collect();
        self.settle();
        for ((name, e), linked) in ready.iter().zip(linked) {
            let dir = self.store(name);
            let done = linked.and_then(|_| {
                e.modules.iter().try_for_each(|m| match self.sys.run("modprobe", &["--", m]) {
                    out if out.ok => Ok(()),
                    out => Err(format!("The driver does not start. {}", out.stderr.trim().lines().last().unwrap_or("").trim_start_matches("modprobe: "))),
                })?;
                self.recipe(&dir, "start", e)
            });
            match done {
                Ok(()) => {
                    let _ = std::fs::remove_file(dir.join("failed"));
                    let _ = std::fs::write(self.at(RUN).join(format!("{name}.on")), &e.version);
                }
                Err(why) => {
                    let _ = std::fs::write(dir.join("failed"), why.trim());
                    self.unlink(name);
                    self.settle();
                    for m in &e.instead {
                        self.sys.run("modprobe", &["--ignore-install", "--", m]);
                    }
                }
            }
        }
    }

    fn off(&self) -> bool {
        read(&self.at("proc/cmdline")).split_whitespace().any(|w| w == ALL_OFF)
    }

    /// At boot, before the login screen.
    pub fn apply(&self) -> R<()> {
        for d in dirs(&self.at(STORE)) {
            match d.file_name().and_then(|n| n.to_str()) {
                Some(n) if n.ends_with(".new") => self.promote(n.trim_end_matches(".new"))?,
                Some(_) if d.join("removed").exists() => std::fs::remove_dir_all(&d).map_err(say)?,
                _ => {}
            }
        }
        if self.off() {
            return Ok(());
        }
        let mut names = self.names();
        names.retain(|name| {
            let (dir, Some(e)) = (self.store(name), self.info(name)) else { return false };
            if !e.restart {
                return true;
            }
            // the kernel's own driver has the device then
            if dir.join("failed").exists() {
                return false;
            }
            // twice without a login screen: not a third time
            let tries = read(&dir.join("tries")).parse().unwrap_or(0);
            if tries >= 2 {
                let _ = std::fs::remove_file(dir.join("tries"));
                let _ = std::fs::write(dir.join("failed"), "The login screen did not appear with this driver");
                for m in &e.instead {
                    self.sys.run("modprobe", &["--ignore-install", "--", m]);
                }
                return false;
            }
            !self.compiled(&dir, &e) || std::fs::write(dir.join("tries"), (tries + 1).to_string()).is_ok()
        });
        self.start(&names);
        Ok(())
    }

    /// Some time after the start: the login screen is there, and has not
    /// been started again and again.
    fn confirm(&self) {
        let tried: Vec<PathBuf> = dirs(&self.at(STORE)).into_iter().map(|d| d.join("tries")).filter(|t| t.exists()).collect();
        if tried.is_empty() {
            return;
        }
        self.sys.run("sleep", &["20"]);
        let greeter = self.sys.run("systemctl", &["show", "greetd.service", "-p", "ActiveState", "-p", "NRestarts"]).stdout;
        if greeter.contains("ActiveState=active") && greeter.contains("NRestarts=0") {
            for t in tried {
                let _ = std::fs::remove_file(t);
            }
        }
    }

    /// After an update of SplashOS: for its kernel, in the background.
    pub fn rebuild(&self) -> R<()> {
        if self.off() {
            return Ok(());
        }
        self.confirm();
        let mut failed = Vec::new();
        for name in self.names() {
            let (Some(e), dir) = (self.info(&name), self.store(&name)) else { continue };
            if self.compiled(&dir, &e) || dir.join("removed").exists() {
                continue;
            }
            self.step(&name, "Preparing it for this version of SplashOS…", None);
            let done = self.compile(&dir, &e);
            let _ = std::fs::remove_file(self.at(RUN).join(format!("{name}.json")));
            match done {
                Ok(()) => {
                    let _ = std::fs::remove_file(dir.join("failed"));
                    // else at the next start
                    if !e.restart {
                        self.start(&[name]);
                    }
                }
                Err(why) => {
                    let _ = std::fs::write(dir.join("failed"), &why);
                    failed.push(format!("{}: {why}", e.title));
                }
            }
        }
        if failed.is_empty() { Ok(()) } else { Err(failed.join("\n")) }
    }

    /// Is a driver about to be used instead of the kernel's `module`? The
    /// kernel finds its devices before /var is there: that is waited for.
    pub fn instead(&self, module: &str) -> bool {
        let var = || std::fs::read_to_string(self.at("proc/self/mounts")).unwrap_or_default().lines().any(|l| l.split(' ').nth(1) == Some("/var"));
        let units = ["run/systemd/generator/var.mount", "etc/systemd/system/var.mount", "usr/lib/systemd/system/var.mount"];
        if units.iter().any(|u| self.at(u).exists()) {
            for _ in 0..150 {
                if var() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        // one that is about to be put in place, too
        let of = |d: PathBuf| {
            let e = Extra::read(&serde_json::from_str(&std::fs::read_to_string(d.join("driver.json")).ok()?).ok()?)?;
            let new = self.store(&format!("{}.new", e.name)).join("driver.json").exists() && !d.to_string_lossy().ends_with(".new");
            (e.instead.iter().any(|m| m == module) && !new && !d.join("removed").exists() && !d.join("failed").exists() && read(&d.join("tries")).parse().unwrap_or(0) < 2 && self.compiled(&d, &e)).then_some(())
        };
        !self.off() && dirs(&self.at(STORE)).into_iter().any(|d| of(d).is_some())
    }

    // ---- telling about it --------------------------------------------------

    /// As a user: a driver that fits and is not installed, once.
    pub fn notify(&self, told: &Path) -> R<()> {
        let before = std::fs::read_to_string(told).unwrap_or_default();
        for o in self.offers() {
            let line = format!("{} {}", o.driver.name, o.ids.join(" "));
            if o.state != State::Offered || before.lines().any(|l| l == line) {
                continue;
            }
            // first: a second one of these must not ask as well
            std::fs::create_dir_all(told.parent().ok_or("no directory")?).map_err(say)?;
            let mut f = std::fs::OpenOptions::new().append(true).create(true).open(told).map_err(say)?;
            writeln!(f, "{line}").map_err(say)?;
            let body = format!("{} is available for a device of this computer.", o.driver.title);
            let out = self.sys.run("notify-send", &["-a", "Settings", "-i", "com.splashos.Settings", "-h", "string:desktop-entry:com.splashos.Settings", "-A", "default=Show", "Driver Available", &body]);
            if out.stdout.trim() == "default" {
                self.sys.run("gdbus", &["call", "--session", "--dest", "com.splashos.Settings", "--object-path", "/com/splashos/Settings", "--method", "org.gtk.Actions.Activate", "show-panel", "[<'devices'>]", "{}"]);
            }
        }
        Ok(())
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `splash-drivers ARGS`: the exit code.
pub fn run(x: &Extras, args: &[String], err: &mut dyn Write) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args[..] {
        ["refresh"] => x.refresh(),
        ["install", name] if is_name(name) => x.install(name),
        ["remove", name] if is_name(name) => x.remove(name),
        ["apply"] => x.apply(),
        ["rebuild"] => x.rebuild(),
        ["instead", module] => return i32::from(!x.instead(module)),
        ["notify"] => {
            let state = x.sys.env("XDG_STATE_HOME").filter(|s| !s.is_empty()).map(PathBuf::from).or_else(|| Some(Path::new(&x.sys.env("HOME")?).join(".local/state")));
            state.ok_or("HOME is not set".to_string()).and_then(|s| x.notify(&s.join("splashos/drivers-told")))
        }
        _ => {
            let _ = writeln!(err, "{USAGE}");
            return 2;
        }
    };
    match done {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "{e}");
            1
        }
    }
}

#[cfg(test)]
#[path = "extra/tests.rs"]
mod tests;
