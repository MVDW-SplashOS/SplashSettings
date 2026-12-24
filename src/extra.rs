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
//! splash-drivers auto on|off    install what fits without being asked
//! splash-drivers detect         do that now, when it is on
//! splash-drivers notify         as a user: tell about a driver that fits
//! splash-drivers follow         as a user: tell how an installation goes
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
use std::cell::Cell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const USAGE: &str = "usage: splash-drivers refresh | install NAME | remove NAME | apply | rebuild | instead MODULE | auto on|off | detect | notify | follow";
/// below /var: kept on the data partition
pub const STORE: &str = "var/lib/splashos/drivers";
/// what is going on, for Settings; gone after a restart
pub const RUN: &str = "run/splashos/drivers";
/// comes with SplashOS: the list and the recipes of its release, for a
/// computer that has no connection without a driver
const SHIPPED: &str = "usr/share/splashos/drivers";
const URL: &str = "https://syspkg.splashos.com/drivers";
/// in STORE. BY_HAND: fitting drivers are not installed by themselves, somebody
/// switched that off. KEPT_OUT: the drivers somebody removed, or that could
/// not be installed (`name version kernel`)
const BY_HAND: &str = "by-hand";
const KEPT_OUT: &str = "kept-out";
/// in what `fetch` says: worth another try later
const NOT_FETCHED: &str = "could not be downloaded.";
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
    /// nobody is looking: `follow` tells about it
    unasked: Cell<bool>,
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
        Extras { sys, root: root.into(), unasked: Cell::new(false) }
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

    fn index(&self) -> String {
        std::fs::read_to_string(self.store("index.json")).or_else(|_| std::fs::read_to_string(self.at(SHIPPED).join("index.json"))).unwrap_or_default()
    }

    fn known(&self) -> Vec<Extra> {
        list(&self.index())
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

    fn is_right(&self, f: &File, path: &str) -> bool {
        self.sys.run("sha256sum", &["--", path]).stdout.split_whitespace().next() == Some(&f.sha256)
    }

    /// A file that is here already: a recipe that came with SplashOS, or what
    /// somebody has put on a USB stick (or in Downloads) for a computer
    /// without a connection. It is known by its size and its checksum.
    fn have(&self, f: &File, to: &str) -> bool {
        if f.sha256.is_empty() {
            return false;
        }
        let mut places: Vec<PathBuf> = f.url.strip_prefix(URL).map(|p| self.at(SHIPPED).join(p.trim_start_matches('/'))).into_iter().collect();
        let sticks = dirs(&self.at("run/media")).into_iter().flat_map(|user| dirs(&user));
        let homes = dirs(&self.at("home")).into_iter().map(|h| h.join("Downloads"));
        places.extend(sticks.chain(homes).flat_map(|d| dirs(&d)));
        // a link or a pipe of somebody is not followed; the sum is of the copy
        let size = |p: &Path| p.symlink_metadata().ok().filter(|m| m.is_file()).map(|m| m.len());
        places.iter().any(|p| size(p) == Some(f.size) && copy(p, Path::new(to), f.size) && self.is_right(f, to))
    }

    fn fetch(&self, f: &File, to: &Path) -> R<()> {
        let to = to.to_string_lossy();
        if self.have(f, &to) {
            return Ok(());
        }
        let size = f.size.to_string();
        // the size: a page of the maker instead of the file is not kept
        let limit = if f.size > 0 { size.as_str() } else { "4000000" };
        let out = self.sys.run("curl", &["-fsSL", "--proto", "=https", "--retry", "3", "--connect-timeout", "20", "--speed-limit", "1000", "--speed-time", "60", "--max-filesize", limit, "-A", "SplashOS", "-o", &to, "--", &f.url]);
        if !out.ok {
            // "curl: (6) Could not resolve host: x.org"
            let why = out.stderr.trim().lines().last().unwrap_or("").to_string();
            let _ = std::fs::remove_file(&*to);
            // the lists are asked for by a timer: nobody has to do something
            let why = match why.contains("resolve host") {
                true if f.sha256.is_empty() => "There is no connection to the internet".to_string(),
                true => format!("There is no connection to the internet. Use a cable or a phone on USB, or download this on another computer and connect it on a USB stick: {}", f.url),
                false => why.split_once(") ").map_or(why.clone(), |w| w.1.to_string()),
            };
            return Err(format!("{} {NOT_FETCHED} {why}", f.name).trim_end().into());
        }
        if !f.sha256.is_empty() && !self.is_right(f, &to) {
            let _ = std::fs::remove_file(&*to);
            return Err(format!("{} is not the file it should be; it was not used", f.name));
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

    fn status(&self, name: &str, mut v: Value) {
        v["unasked"] = self.unasked.get().into();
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
        let (done, dir, unasked) = (AtomicBool::new(false), self.at(RUN), self.unasked.get());
        let _ = std::fs::create_dir_all(&dir);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    // the same as `step`: `self` stays in its thread
                    let v = json!({ "pid": std::process::id(), "step": step, "part": part().clamp(0.0, 1.0), "unasked": unasked });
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
        self.keep_out(name, None);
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
        let raw = self.index();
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

    /// Not again by itself; `why`: None forgets that.
    fn keep_out(&self, name: &str, why: Option<&str>) {
        let file = self.store(KEPT_OUT);
        let old = std::fs::read_to_string(&file).unwrap_or_default();
        let others = old.lines().filter(|l| l.split(' ').next() != Some(name)).map(String::from);
        let new: String = others.chain(why.map(|w| format!("{name} {w}").trim_end().to_string())).map(|l| l + "\n").collect();
        if new != old {
            let _ = std::fs::write(&file, new);
        }
    }

    pub fn automatic(&self) -> bool {
        !self.store(BY_HAND).exists()
    }

    /// Is there a data partition? Without one, such as before SplashOS is
    /// installed, everything would be fetched again at every start.
    fn lasting(&self) -> bool {
        let mounts = std::fs::read_to_string(self.at("proc/self/mounts")).unwrap_or_default();
        let kind = mounts.lines().map(|l| l.split(' ').collect::<Vec<_>>()).filter(|f| f.get(1) == Some(&"/var")).last().and_then(|f| f.get(2).copied());
        kind.is_some_and(|k| !matches!(k, "overlay" | "tmpfs" | "ramfs"))
    }

    pub fn set_automatic(&self, on: bool) -> R<()> {
        let file = self.store(BY_HAND);
        if !on {
            return std::fs::create_dir_all(self.at(STORE)).and_then(|_| std::fs::write(&file, "")).map_err(say);
        }
        if file.exists() {
            std::fs::remove_file(&file).map_err(say)?;
        }
        self.sys.run("systemctl", &["start", "--no-block", "splash-drivers-auto.service"]);
        Ok(())
    }

    /// Install and update what fits, unless that was switched off. What does not
    /// work is tried again with another version, or another kernel.
    pub fn detect(&self) -> R<()> {
        if !self.automatic() || !self.lasting() || self.off() {
            return Ok(());
        }
        self.unasked.set(true);
        // 1, 3: NetworkManager knows or guesses that it costs money
        let metered = || self.sys.run("busctl", &["get-property", "org.freedesktop.NetworkManager", "/org/freedesktop/NetworkManager", "org.freedesktop.NetworkManager", "Metered"]).stdout;
        let (kernel, mut failed) = (self.kernel(), Vec::new());
        for o in self.offers() {
            let (name, tried) = (&o.driver.name, format!("{} {kernel}", o.driver.version));
            let kept = std::fs::read_to_string(self.store(KEPT_OUT)).unwrap_or_default();
            let out = kept.lines().any(|l| l == name || l == format!("{name} {tried}"));
            let wanted = match &o.state {
                State::Offered => true,
                State::Works => o.update(),
                State::Failed(why) => o.installed.is_none() && why.contains(NOT_FETCHED),
                _ => false,
            };
            if out || !wanted || o.ids.is_empty() || (o.driver.size() > 20_000_000 && matches!(metered().trim(), "u 1" | "u 3")) {
                continue;
            }
            if let Err(why) = self.install(name) {
                if !why.contains(NOT_FETCHED) {
                    self.keep_out(name, Some(&tried));
                }
                failed.push(format!("{}: {why}", o.driver.title));
            }
        }
        if failed.is_empty() { Ok(()) } else { Err(failed.join("\n")) }
    }

    pub fn remove(&self, name: &str) -> R<()> {
        self.keep_out(name, Some(""));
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

    /// A line that was not in the file `told` yet. (First that, then telling:
    /// a second one of these must not tell as well.)
    fn first(&self, told: &Path, line: &str) -> R<bool> {
        if std::fs::read_to_string(told).unwrap_or_default().lines().any(|l| l == line) {
            return Ok(false);
        }
        std::fs::create_dir_all(told.parent().ok_or("no directory")?).map_err(say)?;
        let mut f = std::fs::OpenOptions::new().append(true).create(true).open(told).map_err(say)?;
        writeln!(f, "{line}").map_err(say)?;
        Ok(true)
    }

    /// A notification that opens the Devices page.
    fn tell(&self, title: &str, body: &str) {
        let out = self.sys.run("timeout", &["120", "notify-send", "-a", "Settings", "-i", "com.splashos.Settings", "-h", "string:desktop-entry:com.splashos.Settings", "-A", "default=Show", title, body]);
        if out.stdout.trim() == "default" {
            self.sys.run("gdbus", &["call", "--session", "--dest", "com.splashos.Settings", "--object-path", "/com/splashos/Settings", "--method", "org.gtk.Actions.Activate", "show-panel", "[<'devices'>]", "{}"]);
        }
    }

    /// As a user: a driver that fits and is not installed, once.
    pub fn notify(&self, told: &Path) -> R<()> {
        // else it is installed instead, and `follow` tells about that
        if self.automatic() && self.lasting() {
            return Ok(());
        }
        for o in self.offers() {
            if o.state == State::Offered && self.first(told, &format!("{} {}", o.driver.name, o.ids.join(" ")))? {
                self.tell("Driver Available", &format!("{} is available for a device of this computer.", o.driver.title));
            }
        }
        Ok(())
    }

    /// As a user: what is installed by itself, from the beginning to the end.
    /// (Somebody who installs one in Settings sees it there.)
    pub fn watch(&self, told: &Path) -> R<()> {
        let unasked = |name: &str| {
            let v: Value = serde_json::from_str(&std::fs::read_to_string(self.at(RUN).join(format!("{name}.json"))).unwrap_or_default()).unwrap_or_default();
            v["unasked"] == true
        };
        let mut going: Vec<String> = Vec::new();
        loop {
            let offers = self.offers();
            for o in &offers {
                let (name, title) = (&o.driver.name, &o.driver.title);
                let known = going.iter().position(|g| g == name);
                match &o.state {
                    State::Busy(..) if known.is_none() && unasked(name) => {
                        going.push(name.clone());
                        // without a button: it does not wait for an answer
                        self.sys.run("notify-send", &["-a", "Settings", "-i", "com.splashos.Settings", "-h", "string:desktop-entry:com.splashos.Settings", "Getting a Driver", &format!("{title} from {} is being downloaded and installed for a device of this computer.", o.driver.maker)]);
                    }
                    State::Busy(..) => {}
                    // also one that failed before anybody could look
                    State::Failed(why) if known.is_some() || unasked(name) => {
                        going.retain(|g| g != name);
                        if self.first(told, &format!("failed {name} {} {}", o.driver.version, self.kernel()))? {
                            self.tell("Driver Not Installed", &format!("{title}: {}", why.chars().take(200).collect::<String>()));
                        }
                    }
                    state if known.is_some() => {
                        going.retain(|g| g != name);
                        match state {
                            State::Restart => self.tell("Restart to Use the Driver", &format!("{title} is installed. It is used after a restart.")),
                            State::Works => self.tell("Driver Installed", &format!("{title} is ready.")),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            going.retain(|g| offers.iter().any(|o| o.driver.name == *g));
            // the next one may follow at once
            if going.is_empty() && !self.offers().iter().any(|o| matches!(o.state, State::Busy(..))) {
                return Ok(());
            }
            self.sys.run("sleep", &["1"]);
        }
    }
}

/// `size` bytes of a file of somebody.
fn copy(from: &Path, to: &Path, size: u64) -> bool {
    use std::os::unix::fs::OpenOptionsExt;
    // O_NOFOLLOW | O_NONBLOCK: it may have become something else
    let file = std::fs::OpenOptions::new().read(true).custom_flags(0o400000 | 0o4000).open(from);
    let done = file.and_then(|f| std::io::copy(&mut std::io::Read::take(f, size), &mut std::fs::File::create(to)?));
    done.is_ok_and(|n| n == size)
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
        ["auto", on @ ("on" | "off")] => x.set_automatic(on == "on"),
        ["detect"] => x.detect(),
        ["notify" | "follow"] => {
            let state = x.sys.env("XDG_STATE_HOME").filter(|s| !s.is_empty()).map(PathBuf::from).or_else(|| Some(Path::new(&x.sys.env("HOME")?).join(".local/state")));
            state.ok_or("HOME is not set".to_string()).and_then(|s| {
                let told = s.join("splashos/drivers-told");
                if args[0] == "notify" { x.notify(&told) } else { x.watch(&told) }
            })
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
