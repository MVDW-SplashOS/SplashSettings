//! The devices of the computer, and switching them off (the Devices page,
//! and its root helper `splash-devices`).
//!
//! ```text
//! splash-devices disable KEY     switch a device off, now and from now on
//! splash-devices enable KEY      and on again
//! splash-devices apply [DEVPATH] switch off what is remembered as off: all
//!                                (at boot), or one device (udev, when it
//!                                appears); at boot also the chosen drivers
//! splash-devices driver KEY MODULE   use this driver (src/drivers.rs)
//! splash-devices restart KEY         stop its driver and start it again
//! ```
//!
//! A USB device is listed once for each thing it does: a webcam is a camera
//! and a microphone, and either can be off. Off means, in the kernel's own
//! terms:
//! - PCI: no driver may bind (`driver_override`)
//! - USB: the interfaces are not authorized (`authorized`)
//! - built-in keyboards, touchpads, ...: `inhibited`
//!
//! What is off is remembered in [`STORE`], a line per device:
//! `key <tab> USB interface numbers <tab> name`. The kernel parameter
//! `splashos.devices=all` leaves everything on (when somebody switched off
//! what they needed).

use crate::sys::Sys;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: splash-devices disable KEY | enable KEY | driver KEY MODULE|automatic | restart KEY | apply [DEVPATH]";
/// below /var: kept on the data partition
pub const STORE: &str = "var/lib/splashos/devices/disabled";
/// the "driver" of a PCI device that is off: there is none of this name
const NO_DRIVER: &str = "splashos-disabled";
const ALL_ON: &str = "splashos.devices=all";

pub(crate) type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    Sound,
    Camera,
    Network,
    Bluetooth,
    Input,
    Display,
    Storage,
    Printer,
    Other,
}

impl Category {
    pub const ALL: [Category; 9] = {
        use Category::*;
        [Sound, Camera, Network, Bluetooth, Input, Display, Storage, Printer, Other]
    };

    /// in keys
    fn id(self) -> &'static str {
        ["sound", "camera", "network", "bluetooth", "input", "display", "storage", "printer", "other"][self as usize]
    }

    pub fn title(self) -> &'static str {
        ["Sound", "Cameras", "Network", "Bluetooth", "Keyboards, Mice and Touchpads", "Graphics", "Storage", "Printers", "Other Devices"][self as usize]
    }

    pub fn icon(self) -> &'static str {
        [
            "audio-card-symbolic",
            "camera-web-symbolic",
            "network-wired-symbolic",
            "bluetooth-active-symbolic",
            "input-keyboard-symbolic",
            "video-display-symbolic",
            "drive-harddisk-symbolic",
            "printer-symbolic",
            "application-x-addon-symbolic",
        ][self as usize]
    }

    /// None: part of the mainboard, nothing to switch (bridges, memory,
    /// USB controllers, ...)
    fn of_pci(class: u32) -> Option<Category> {
        Some(match (class >> 16, (class >> 8) & 0xff) {
            (0x04, 0x00) => Category::Camera,
            (0x04, _) => Category::Sound,
            (0x02, _) | (0x0d, 0x20 | 0x21 | 0x80) => Category::Network,
            (0x0d, 0x11) => Category::Bluetooth,
            (0x03, _) => Category::Display,
            (0x01, _) | (0x08, 0x05) => Category::Storage,
            (0x07 | 0x09 | 0x10 | 0xff, _) | (0x0c, 0x00) | (0x0d, _) => Category::Other,
            _ => return None,
        })
    }

    /// None: only the device can tell (vendor specific)
    fn of_usb(class: u32, subclass: u32, protocol: u32) -> Option<Category> {
        Some(match (class, subclass, protocol) {
            (0x01, ..) => Category::Sound,
            (0x0e, ..) | (0x06, ..) => Category::Camera,
            (0x03, ..) => Category::Input,
            (0x07, ..) => Category::Printer,
            (0x08, ..) => Category::Storage,
            (0xe0, 0x01, 0x01) => Category::Bluetooth,
            (0xe0, 0x01, _) | (0x02 | 0x0a, ..) => Category::Network,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub key: String,
    pub category: Category,
    pub name: String,
    pub maker: String,
    pub driver: String,
    /// "PCI 0000:00:1b.0", "USB 1-2", ...
    pub location: String,
    /// vendor:product
    pub ids: String,
    pub enabled: bool,
    /// name and explanation in plain words, for the simple view; None: only
    /// for those who know what it is
    pub plain: Option<(String, String)>,
    /// why it cannot be switched off
    pub locked: Option<String>,
    /// what is written to in /sys (USB: its interfaces)
    pub(crate) nodes: Vec<PathBuf>,
}

/// A line of [`STORE`].
#[derive(Clone, Debug, PartialEq)]
struct Off {
    key: String,
    interfaces: Vec<String>,
    name: String,
}

pub struct Devices<'a> {
    pub(crate) sys: &'a dyn Sys,
    /// "/" (tests: a tree of their own)
    root: PathBuf,
}

pub(crate) fn read(path: &Path) -> String {
    std::fs::read_to_string(path).map(|s| s.trim().to_string()).unwrap_or_default()
}

pub(crate) fn hex(path: &Path) -> u32 {
    u32::from_str_radix(read(path).trim_start_matches("0x"), 16).unwrap_or(0)
}

pub(crate) fn write(path: &Path, value: &str) -> R<()> {
    // not std::fs::write: an attribute must never be created
    std::fs::OpenOptions::new().write(true).truncate(true).open(path).and_then(|mut f| f.write_all(value.as_bytes())).map_err(|e| format!("{}: {e}", path.display()))
}

fn list(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    v.sort();
    v
}

pub(crate) fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Directories called `name` below `dir` (not through links).
pub(crate) fn below(dir: &Path, name: &str, depth: u32) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for p in list(dir) {
        if !p.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            continue;
        }
        if file_name(&p) == name {
            found.push(p);
        } else if depth > 0 {
            found.extend(below(&p, name, depth - 1));
        }
    }
    found
}

pub(crate) fn driver(dir: &Path) -> String {
    std::fs::canonicalize(dir.join("driver")).map(|d| file_name(&d)).unwrap_or_default()
}

/// Safe in a key: serial numbers and names come from the device.
fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect()
}

impl<'a> Devices<'a> {
    pub fn new(sys: &'a dyn Sys, root: &Path) -> Devices<'a> {
        Devices { sys, root: root.into() }
    }

    pub(crate) fn at(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    // ---- the store ---------------------------------------------------------

    fn off(&self) -> Vec<Off> {
        let line = |l: &str| {
            let mut f = l.split('\t');
            let key = f.next().filter(|k| !k.is_empty())?.to_string();
            let interfaces = f.next().unwrap_or("").split(',').filter(|i| !i.is_empty()).map(String::from).collect();
            Some(Off { key, interfaces, name: f.next().unwrap_or("").to_string() })
        };
        std::fs::read_to_string(self.at(STORE)).unwrap_or_default().lines().filter_map(line).collect()
    }

    fn save(&self, off: &[Off]) -> R<()> {
        let path = self.at(STORE);
        let text: String = off.iter().map(|o| format!("{}\t{}\t{}\n", o.key, o.interfaces.join(","), o.name)).collect();
        let tmp = path.with_extension("new");
        std::fs::create_dir_all(path.parent().expect("a file in a directory"))
            .and_then(|_| std::fs::write(&tmp, text))
            .and_then(|_| std::fs::rename(&tmp, &path))
            .map_err(|e| format!("Could not remember it: {e}"))
    }

    // ---- what there is -------------------------------------------------------

    /// udev's properties of every device, by its path below /sys.
    fn udev(&self) -> HashMap<String, HashMap<String, String>> {
        let out = self.sys.run("udevadm", &["info", "--export-db"]);
        let mut all = HashMap::new();
        let mut path = String::new();
        for l in out.stdout.lines() {
            if let Some(p) = l.strip_prefix("P: ") {
                path = p.trim().to_string();
            } else if let Some((k, v)) = l.strip_prefix("E: ").and_then(|l| l.split_once('=')) {
                all.entry(path.clone()).or_insert_with(HashMap::new).insert(k.to_string(), v.to_string());
            }
        }
        all
    }

    pub fn scan(&self) -> Vec<Device> {
        let (udev, off) = (self.udev(), self.off());
        let sys = std::fs::canonicalize(self.at("sys")).unwrap_or_default();
        let props = |dir: &Path, key: &str| {
            let real = std::fs::canonicalize(dir).ok()?;
            let path = format!("/{}", real.strip_prefix(&sys).ok()?.to_string_lossy());
            udev.get(&path)?.get(key).filter(|v| !v.is_empty()).cloned()
        };
        let mut all = Vec::new();
        for dir in list(&self.at("sys/bus/pci/devices")) {
            all.extend(self.pci(&dir, &props));
        }
        for dir in list(&self.at("sys/bus/usb/devices")) {
            all.extend(self.usb(&dir, &off, &props));
        }
        for dir in list(&self.at("sys/class/input")) {
            all.extend(self.input(&dir, &props));
        }
        // somebody has to be able to switch it on again
        let inputs = all.iter().filter(|d| d.category == Category::Input && d.enabled).count();
        for d in all.iter_mut().filter(|d| d.category == Category::Input && d.enabled && inputs < 2) {
            d.locked = Some("The only one there is".into());
        }
        let plain: Vec<_> = all.iter().map(|d| self.plain(d, &all)).collect();
        for (d, p) in all.iter_mut().zip(plain) {
            d.plain = p;
        }
        all.sort_by(|a, b| (a.category, a.name.to_lowercase(), &a.key).cmp(&(b.category, b.name.to_lowercase(), &b.key)));
        all
    }

    fn pci(&self, dir: &Path, props: &dyn Fn(&Path, &str) -> Option<String>) -> Option<Device> {
        let category = Category::of_pci(hex(&dir.join("class")))?;
        let slot = file_name(dir);
        let ids = format!("{:04x}:{:04x}", hex(&dir.join("vendor")), hex(&dir.join("device")));
        let locked = match category {
            Category::Display => Some("The screen is connected to it".to_string()),
            Category::Storage if hex(&dir.join("class")) >> 16 == 0x01 => Some("Disks are connected to it".to_string()),
            _ => self.in_use(dir),
        };
        Some(Device {
            key: format!("pci:{ids}:{slot}"),
            category,
            name: props(dir, "ID_MODEL_FROM_DATABASE").or_else(|| props(dir, "ID_PCI_SUBCLASS_FROM_DATABASE")).unwrap_or_else(|| "Unknown Device".into()),
            maker: props(dir, "ID_VENDOR_FROM_DATABASE").unwrap_or_default(),
            driver: driver(dir),
            location: format!("PCI {slot}"),
            ids,
            enabled: read(&dir.join("driver_override")) != NO_DRIVER,
            plain: None,
            locked,
            nodes: vec![dir.into()],
        })
    }

    /// `usb:vendor:product:serial`, or the port when it has no serial number.
    fn usb_key(dir: &Path) -> String {
        let serial = clean(&read(&dir.join("serial")));
        let which = if serial.is_empty() { format!("port-{}", file_name(dir)) } else { serial };
        format!("usb:{}:{}:{which}", read(&dir.join("idVendor")), read(&dir.join("idProduct")))
    }

    fn usb(&self, dir: &Path, off: &[Off], props: &dyn Fn(&Path, &str) -> Option<String>) -> Vec<Device> {
        // interfaces (1-2:1.0) and hubs are in the list as well
        let port = file_name(dir);
        if port.contains(':') || !dir.join("idVendor").exists() || hex(&dir.join("bDeviceClass")) == 0x09 {
            return Vec::new();
        }
        let base = Self::usb_key(dir);
        let mut by_category: Vec<(Category, Vec<PathBuf>)> = Vec::new();
        for i in list(dir).into_iter().filter(|i| i.join("bInterfaceClass").exists()) {
            let number = read(&i.join("bInterfaceNumber"));
            let [class, subclass, protocol] = ["bInterfaceClass", "bInterfaceSubClass", "bInterfaceProtocol"].map(|f| hex(&i.join(f)));
            let category = Category::of_usb(class, subclass, protocol)
                // it was something when it was switched off
                .or_else(|| {
                    let o = off.iter().find(|o| o.key.starts_with(&format!("{base}:")) && o.interfaces.contains(&number))?;
                    Category::ALL.into_iter().find(|c| o.key.ends_with(&format!(":{}", c.id())))
                })
                .unwrap_or_else(|| {
                    let has = |name| !below(&i, name, 3).is_empty();
                    match () {
                        _ if has("net") => Category::Network,
                        _ if has("bluetooth") => Category::Bluetooth,
                        _ if has("block") => Category::Storage,
                        _ => Category::Other,
                    }
                });
            match by_category.iter_mut().find(|(c, _)| *c == category) {
                Some((_, nodes)) => nodes.push(i),
                None => by_category.push((category, vec![i])),
            }
        }
        // the odd vendor interface of a device that is something else
        if by_category.len() > 1 {
            by_category.retain(|(c, _)| *c != Category::Other);
        }
        let text = |file: &str, db: &str| Some(read(&dir.join(file))).filter(|s| !s.is_empty()).or_else(|| props(dir, db));
        let one = |(category, nodes): (Category, Vec<PathBuf>)| Device {
            key: format!("{base}:{}", category.id()),
            category,
            name: text("product", "ID_MODEL_FROM_DATABASE").unwrap_or_else(|| "USB Device".into()),
            maker: text("manufacturer", "ID_VENDOR_FROM_DATABASE").unwrap_or_default(),
            driver: nodes.iter().map(|n| driver(n)).find(|d| !d.is_empty()).unwrap_or_default(),
            location: format!("USB {port}"),
            ids: format!("{}:{}", read(&dir.join("idVendor")), read(&dir.join("idProduct"))),
            enabled: nodes.iter().any(|n| read(&n.join("authorized")) != "0"),
            plain: None,
            locked: nodes.iter().find_map(|n| self.in_use(n)),
            nodes,
        };
        by_category.into_iter().map(one).collect()
    }

    /// Keyboards, touchpads, ... that are built in: USB ones are above, and
    /// Bluetooth has its own page.
    fn input(&self, dir: &Path, props: &dyn Fn(&Path, &str) -> Option<String>) -> Option<Device> {
        let real = std::fs::canonicalize(dir).ok()?;
        let path = real.to_string_lossy();
        if !dir.join("inhibited").exists() || path.contains("/usb") || path.contains("/virtual/") {
            return None;
        }
        let kinds = [
            ("ID_INPUT_TOUCHPAD", "Touchpad"),
            ("ID_INPUT_TOUCHSCREEN", "Touchscreen"),
            ("ID_INPUT_TABLET", "Pen"),
            ("ID_INPUT_POINTINGSTICK", "Pointing stick"),
            ("ID_INPUT_MOUSE", "Mouse"),
            ("ID_INPUT_KEYBOARD", "Keyboard"),
        ];
        let kind = kinds.iter().find(|(k, _)| props(dir, k).is_some())?.1;
        let (name, phys) = (read(&dir.join("name")), read(&dir.join("phys")));
        Some(Device {
            key: Self::input_key(dir),
            category: Category::Input,
            name: if name.is_empty() { kind.into() } else { name },
            maker: format!("{kind}, built in"),
            driver: driver(&real.join("device")),
            location: phys,
            ids: format!("{}:{}", read(&dir.join("id/vendor")), read(&dir.join("id/product"))),
            enabled: read(&dir.join("inhibited")) != "1",
            plain: None,
            locked: None,
            nodes: vec![dir.into()],
        })
    }

    fn plain(&self, d: &Device, all: &[Device]) -> Option<(String, String)> {
        let two = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        let pci = d.key.starts_with("pci:");
        // the same card or USB device
        let same = |c: Category| {
            let part = |d: &Device| d.location.split('.').next().unwrap_or("").to_string() + if pci { "" } else { &d.location };
            all.iter().any(|o| o.category == c && part(o) == part(d))
        };
        match d.category {
            // Intel's graphics up to Broadwell have theirs at 00:03.0
            Category::Sound if pci && (same(Category::Display) || (d.ids.starts_with("8086:") && d.location.ends_with("0000:00:03.0"))) => two("Monitor Sound", "Speakers in or on a monitor (HDMI, DisplayPort)"),
            Category::Sound if pci => two("Built-in Sound", "Speakers, headphones and microphone of this computer"),
            Category::Sound if same(Category::Camera) => two(&format!("{} Microphone", d.name), "The microphone in the camera"),
            Category::Sound => two(&d.name, "Headset, speakers or microphone"),
            Category::Camera => two(&d.name, "Camera"),
            Category::Network if pci && hex(&d.nodes[0].join("class")) >> 8 == 0x0200 => two("Wired Network", &d.maker),
            Category::Network if pci => two("Wi-Fi", &d.maker),
            Category::Network => two(&d.name, "Network adapter"),
            Category::Bluetooth => two("Bluetooth", &d.maker),
            Category::Printer => two(&d.name, "Printer"),
            Category::Input if d.maker.starts_with("Touchpad") => two("Touchpad", "Built in"),
            Category::Input if d.maker.starts_with("Touchscreen") => two("Touchscreen", "Built in"),
            _ => None,
        }
    }

    fn input_key(dir: &Path) -> String {
        format!("input:{}:{}", clean(&read(&dir.join("name"))), clean(&read(&dir.join("phys"))))
    }

    /// Is a disk below `dir` mounted, or swap, or part of another one?
    fn in_use(&self, dir: &Path) -> Option<String> {
        let disks: Vec<PathBuf> = below(&std::fs::canonicalize(dir).ok()?, "block", 8).iter().flat_map(|b| list(b)).collect();
        if disks.is_empty() {
            return None;
        }
        let mounts = std::fs::read_to_string(self.at("proc/self/mountinfo")).unwrap_or_default();
        let swaps = std::fs::read_to_string(self.at("proc/swaps")).unwrap_or_default();
        // "... - btrfs /dev/sda3 rw"; bcachefs: "/dev/sda3:/dev/sdb1"
        let used: Vec<String> = mounts
            .lines()
            .filter_map(|l| l.split(" - ").nth(1)?.split(' ').nth(1))
            .flat_map(|s| s.split(':'))
            .chain(swaps.lines().filter_map(|l| l.split_whitespace().next()))
            .filter(|s| s.starts_with("/dev/"))
            .map(|s| self.sys.canonicalize(s))
            .collect();
        let busy = disks.iter().any(|d| {
            let part_of_another = std::iter::once(d.clone()).chain(list(d)).any(|p| !list(&p.join("holders")).is_empty());
            part_of_another || used.iter().any(|u| u.starts_with(&format!("/dev/{}", file_name(d))))
        });
        busy.then(|| "In use: eject it first".to_string())
    }

    // ---- switching ---------------------------------------------------------

    pub(crate) fn find(&self, key: &str) -> R<Device> {
        self.scan().into_iter().find(|d| d.key == key).ok_or_else(|| "The device is not connected".to_string())
    }

    pub fn disable(&self, key: &str) -> R<()> {
        let d = self.find(key)?;
        if let Some(why) = d.locked {
            return Err(format!("{} cannot be switched off. {why}", d.name));
        }
        let interfaces = if key.starts_with("usb:") { d.nodes.iter().map(|n| read(&n.join("bInterfaceNumber"))).collect() } else { Vec::new() };
        let mut off: Vec<Off> = self.off().into_iter().filter(|o| o.key != key).collect();
        off.push(Off { key: key.into(), interfaces, name: d.name.replace(['\t', '\n'], " ") });
        d.nodes.iter().try_for_each(|n| self.switch_off(n))?;
        self.save(&off)
    }

    pub fn enable(&self, key: &str) -> R<()> {
        // before it is forgotten: what it is may only be remembered there
        let found = self.find(key);
        let mut off = self.off();
        off.retain(|o| o.key != key);
        self.save(&off)?;
        let d = found?;
        for n in &d.nodes {
            match () {
                _ if key.starts_with("pci:") => write(&n.join("driver_override"), "\n")?,
                _ if key.starts_with("usb:") => write(&n.join("authorized"), "1")?,
                _ => write(&n.join("inhibited"), "0")?,
            }
        }
        // with all of them on: a driver may want several interfaces
        let bus = key.split(':').next().unwrap_or("");
        for n in d.nodes.iter().filter(|_| bus != "input") {
            // loads the driver, should that not have happened yet
            self.sys.run("udevadm", &["trigger", "--action=add", "--settle", &n.to_string_lossy()]);
            // a driver that fails is not this one's fault
            let _ = write(&self.at(&format!("sys/bus/{bus}/drivers_probe")), &file_name(n));
        }
        d.nodes.iter().filter(|_| bus == "pci").try_for_each(|n| self.apply_choice(n, key))
    }

    fn switch_off(&self, node: &Path) -> R<()> {
        if node.join("inhibited").exists() {
            return write(&node.join("inhibited"), "1");
        }
        if node.join("authorized").exists() {
            return write(&node.join("authorized"), "0");
        }
        write(&node.join("driver_override"), NO_DRIVER)?;
        if node.join("driver").exists() {
            write(&node.join("driver/unbind"), &file_name(node))?;
        }
        Ok(())
    }

    /// Switch off what is remembered as off. `devpath` (udev's: below /sys)
    /// is one device that appeared. Only from /sys: udev's own database is
    /// not written yet while its rules run.
    pub fn apply(&self, devpath: Option<&str>) -> R<()> {
        let off = self.off();
        if (off.is_empty() && !self.has_choices()) || read(&self.at("proc/cmdline")).split_whitespace().any(|w| w == ALL_ON) {
            return Ok(());
        }
        let dirs = match devpath {
            Some(p) if p.split('/').any(|c| c == "..") => return Err(format!("not a device: {p}")),
            Some(p) => vec![self.at("sys").join(p.trim_start_matches('/'))],
            None => ["bus/pci/devices", "bus/usb/devices", "class/input"].iter().flat_map(|d| list(&self.at("sys").join(d))).collect(),
        };
        let mut failed = Vec::new();
        for dir in &dirs {
            let done = match Self::pci_key(dir) {
                _ if self.is_off(dir, &off) => self.switch_off(dir),
                // not from udev: this waits for udev
                Some(key) if devpath.is_none() => self.apply_choice(dir, &key),
                _ => Ok(()),
            };
            failed.extend(done.err());
        }
        if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
    }

    fn pci_key(dir: &Path) -> Option<String> {
        dir.join("driver_override").exists().then(|| format!("pci:{:04x}:{:04x}:{}", hex(&dir.join("vendor")), hex(&dir.join("device")), file_name(dir)))
    }

    fn is_off(&self, dir: &Path, off: &[Off]) -> bool {
        if dir.join("bInterfaceNumber").exists() {
            // the device: the directory it really is in
            let Some(device) = std::fs::canonicalize(dir).ok().and_then(|d| Some(d.parent()?.to_path_buf())) else { return false };
            let (base, number) = (format!("{}:", Self::usb_key(&device)), read(&dir.join("bInterfaceNumber")));
            return off.iter().any(|o| o.key.starts_with(&base) && o.interfaces.contains(&number));
        }
        let key = if let Some(key) = Self::pci_key(dir) {
            key
        } else if dir.join("inhibited").exists() {
            Self::input_key(dir)
        } else {
            return false;
        };
        off.iter().any(|o| o.key == key)
    }
}

/// `splash-devices ARGS`: the exit code.
pub fn run(d: &Devices, args: &[String], err: &mut dyn Write) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args[..] {
        ["disable", key] => d.disable(key),
        ["enable", key] => d.enable(key),
        ["driver", key, module] => d.choose(key, module),
        ["restart", key] => d.restart(key),
        ["apply"] => d.apply(None),
        ["apply", path] => d.apply(Some(path)),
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
#[path = "devices/tests.rs"]
mod tests;
