//! The drivers of the devices: which one is at work, what is wrong, and
//! using another (the Devices page, and `splash-devices driver`/`restart`).
//!
//! All drivers are part of the SplashOS image; for some devices the kernel
//! has two. The choice is remembered in [`CHOICES`], a line per device:
//! `key <tab> module`. A chosen driver that does not start is left for the
//! kernel's own choice: a device that works badly is better than none.

use crate::devices::{below, driver, file_name, hex, read, write, Category, Device, Devices, R};
use std::path::{Path, PathBuf};

pub const CHOICES: &str = "var/lib/splashos/devices/drivers";
pub const AUTOMATIC: &str = "automatic";
/// Which driver takes Intel's sound is decided in this module, by a
/// parameter that can only be given when it is loaded.
const INTEL_SOUND: &str = "snd_intel_dspcfg";
/// USB devices the kernel has no driver for, and needs none: a service or a
/// library talks to them. (its driver, for what, what runs it)
pub const SERVICES: [(&str, &str, &str); 3] = [("ccid", "Smart card readers", "System service (pcscd)"), ("libfprint", "Fingerprint readers", "System service (fprintd)"), ("sane", "Scanners", "Apps that scan (SANE)")];
const CARD_READERS_AT: &str = "usr/lib/pcsc/drivers/ifd-ccid.bundle/Contents/Info.plist";
/// `usb:v08FFp1600*` for every reader that works, and after "unsupported"
/// those that do not
const FINGERPRINTS_AT: &str = "usr/lib/udev/hwdb.d/60-autosuspend-libfprint-2.hwdb";
/// `ATTR{idVendor}=="03f0", ATTR{idProduct}=="0101"`
const SCANNERS_AT: &str = "usr/lib/udev/rules.d/65-libsane.rules";

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// SplashOS has none
    NoDriver,
    /// there is one, but it does not run the device
    NotStarted,
    /// files the device needs, which are not there
    Firmware(Vec<String>),
    /// this one was chosen, but another is at work
    NotTheChosen(String),
}

#[derive(Clone, Debug)]
pub struct Driven {
    pub device: Device,
    /// the kernel modules that fit
    pub fits: Vec<String>,
    /// the module at work; the driver's name when it is part of the kernel
    pub module: String,
    pub chosen: Option<String>,
    pub problem: Option<Problem>,
    /// why the driver stays what it is
    pub fixed: Option<&'static str>,
}

/// What `modinfo` says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub description: String,
    pub version: String,
    pub license: String,
    pub builtin: bool,
}

/// Modules are written with - and with _.
fn plain(module: &str) -> String {
    module.trim().replace('-', "_")
}

fn is_module(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The files the kernel looked for in vain: (device, file).
pub fn missing_firmware(log: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for l in log.lines() {
        // iwlwifi 0000:03:00.0: Direct firmware load for iwlwifi-1.ucode failed with error -2
        let Some((who, what)) = l.split_once(": Direct firmware load for ") else { continue };
        let (Some(device), Some((file, _))) = (who.split_whitespace().last(), what.split_once(" failed with error")) else { continue };
        let one = (device.to_string(), file.to_string());
        if !found.contains(&one) {
            found.push(one);
        }
    }
    found
}

impl Devices<'_> {
    fn choices(&self) -> Vec<(String, String)> {
        let text = std::fs::read_to_string(self.at(CHOICES)).unwrap_or_default();
        text.lines().filter_map(|l| l.split_once('\t')).filter(|(_, m)| is_module(m)).map(|(k, m)| (k.to_string(), m.to_string())).collect()
    }

    fn save_choice(&self, key: &str, module: Option<&str>) -> R<()> {
        let mut all = self.choices();
        all.retain(|(k, _)| k != key);
        all.extend(module.map(|m| (key.to_string(), m.to_string())));
        let path = self.at(CHOICES);
        if all.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Could not remember it: {e}")),
                _ => Ok(()),
            };
        }
        let tmp = path.with_extension("new");
        std::fs::create_dir_all(path.parent().expect("a file in a directory"))
            .and_then(|_| std::fs::write(&tmp, all.iter().map(|(k, m)| format!("{k}\t{m}\n")).collect::<String>()))
            .and_then(|_| std::fs::rename(&tmp, &path))
            .map_err(|e| format!("Could not remember it: {e}"))
    }

    /// The modules for a device, the kernel's first.
    fn fits(&self, d: &Device) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for alias in d.nodes.iter().map(|n| read(&n.join("modalias"))).filter(|a| !a.is_empty()) {
            for m in self.sys.run("modprobe", &["-R", &alias]).stdout.lines().map(plain) {
                if is_module(&m) && !all.contains(&m) {
                    all.push(m);
                }
            }
        }
        all
    }

    /// The module of the driver at work.
    fn module(&self, d: &Device) -> String {
        let of = |n: &PathBuf| std::fs::canonicalize(n.join("driver/module")).ok().map(|m| file_name(&m));
        d.nodes.iter().find_map(of).unwrap_or_else(|| plain(&d.driver))
    }

    /// All devices, with their drivers.
    pub fn driven(&self) -> Vec<Driven> {
        let log = self.sys.run("journalctl", &["-k", "-b", "-o", "cat", "--no-pager", "-g", "Direct firmware load"]);
        let log = if log.ok && !log.stdout.is_empty() { log } else { self.sys.run("dmesg", &["--notime"]) };
        let (missing, choices) = (missing_firmware(&log.stdout), self.choices());
        self.scan().into_iter().map(|d| self.look(d, &missing, &choices)).collect()
    }

    /// Which of SERVICES runs this device?
    fn service(&self, d: &Device) -> Option<&'static str> {
        if !d.driver.is_empty() || !d.key.starts_with("usb:") {
            return None;
        }
        let interface = |kind: u32| d.nodes.iter().any(|n| hex(&n.join("bInterfaceClass")) == kind);
        if interface(0x0b) && self.at(CARD_READERS_AT).exists() {
            return Some(SERVICES[0].0);
        }
        let text = |path: &str| std::fs::read_to_string(self.at(path)).unwrap_or_default();
        let (vendor, product) = d.ids.split_once(':')?;
        let line = format!("usb:v{}p{}*", vendor.to_uppercase(), product.to_uppercase());
        if text(FINGERPRINTS_AT).lines().take_while(|l| !l.contains("unsupported")).any(|l| l.starts_with(&line)) {
            return Some(SERVICES[1].0);
        }
        let rule = format!("ATTR{{idVendor}}==\"{vendor}\", ATTR{{idProduct}}==\"{product}\"");
        text(SCANNERS_AT).lines().any(|l| l.starts_with(&rule)).then_some(SERVICES[2].0)
    }

    fn look(&self, device: Device, missing: &[(String, String)], choices: &[(String, String)]) -> Driven {
        let (fits, mut module) = (self.fits(&device), self.module(&device));
        let service = self.service(&device);
        if let Some(s) = service {
            module = s.into();
        }
        let chosen = choices.iter().find(|(k, _)| *k == device.key).map(|(_, m)| m.clone());
        let files: Vec<String> = missing
            .iter()
            .filter(|(who, _)| device.nodes.iter().any(|n| file_name(n) == *who || file_name(n).split(':').next() == Some(who)))
            .map(|(_, f)| f.clone())
            .collect();
        // drivers try one version after the other: only when nothing came of
        // it is a file really missing
        let sign = match device.category {
            Category::Network => Some("net"),
            Category::Bluetooth => Some("bluetooth"),
            Category::Display => Some("drm"),
            Category::Sound => Some("sound"),
            _ => None,
        };
        let works = !device.driver.is_empty() && sign.is_none_or(|s| device.nodes.iter().any(|n| std::fs::canonicalize(n).is_ok_and(|n| !below(&n, s, 5).is_empty())));
        let problem = match () {
            // the input itself has no driver, what it is connected to has
            _ if !device.enabled || device.key.starts_with("input:") => None,
            _ if service.is_some() => None,
            _ if !works && !files.is_empty() => Some(Problem::Firmware(files)),
            _ if device.driver.is_empty() && fits.is_empty() => Some(Problem::NoDriver),
            _ if device.driver.is_empty() => Some(Problem::NotStarted),
            _ => chosen.clone().filter(|c| *c != module).map(Problem::NotTheChosen),
        };
        let fixed = match () {
            _ if device.category == Category::Display => Some("The screen is connected to it"),
            _ if device.locked.is_some() => Some("Disks are connected to it"),
            _ if !device.enabled => Some("The device is off"),
            _ => None,
        };
        Driven { device, fits, module, chosen, problem, fixed }
    }

    pub fn about(&self, module: &str) -> About {
        if let Some((_, what, _)) = SERVICES.iter().find(|s| s.0 == module) {
            return About { description: (*what).into(), version: String::new(), license: "LGPL".into(), builtin: false };
        }
        let out = self.sys.run("modinfo", &["--", module]).stdout;
        let get = |key: &str| out.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')).unwrap_or("").trim().to_string();
        About { description: get("description"), version: get("version"), license: get("license"), builtin: get("filename") == "(builtin)" }
    }

    // ---- changing ----------------------------------------------------------

    fn changeable(&self, key: &str) -> R<Driven> {
        let d = self.look(self.find(key)?, &[], &self.choices());
        match d.fixed {
            Some(why) => Err(format!("The driver of {} stays as it is. {why}", d.device.name)),
            None => Ok(d),
        }
    }

    /// Use `module` for a device from now on, or the kernel's choice.
    pub fn choose(&self, key: &str, module: &str) -> R<()> {
        let d = self.changeable(key)?;
        if !key.starts_with("pci:") {
            return Err("Only the driver of a built-in device can be chosen".into());
        }
        let node = &d.device.nodes[0];
        if module == AUTOMATIC {
            self.save_choice(key, None)?;
            self.automatic(node);
            return Ok(());
        }
        if !d.fits.iter().any(|m| m == module) {
            return Err(format!("{module} is not a driver for {}", d.device.name));
        }
        self.put_to_work(node, module)?;
        self.save_choice(key, Some(module))
    }

    /// Stop the driver of a device and start it again.
    pub fn restart(&self, key: &str) -> R<()> {
        let d = self.changeable(key)?;
        let bus = key.split(':').next().unwrap_or("");
        for n in &d.device.nodes {
            if n.join("driver").exists() {
                write(&n.join("driver/unbind"), &file_name(n))?;
            }
        }
        for n in &d.device.nodes {
            self.sys.run("udevadm", &["trigger", "--action=add", "--settle", &n.to_string_lossy()]);
            let _ = write(&self.at(&format!("sys/bus/{bus}/drivers_probe")), &file_name(n));
        }
        if d.device.nodes.iter().all(|n| driver(n).is_empty()) {
            return Err(format!("The driver of {} did not start again", d.device.name));
        }
        Ok(())
    }

    /// The choice for a device, at boot.
    pub(crate) fn apply_choice(&self, node: &Path, key: &str) -> R<()> {
        match self.choices().iter().find(|(k, _)| k == key) {
            Some((_, m)) if hex(&node.join("class")) >> 16 != 0x03 => self.put_to_work(node, m),
            _ => Ok(()),
        }
    }

    pub(crate) fn has_choices(&self) -> bool {
        self.at(CHOICES).exists()
    }

    /// Whatever the kernel takes.
    fn automatic(&self, node: &Path) {
        if self.intel_sound(node).is_some() {
            self.decide_intel_sound(node, 0);
        }
        let _ = write(&node.join("driver_override"), "\n");
        self.stop(node);
        self.sys.run("udevadm", &["trigger", "--action=add", "--settle", &node.to_string_lossy()]);
        let _ = write(&self.at("sys/bus/pci/drivers_probe"), &file_name(node));
    }

    fn stop(&self, node: &Path) {
        if node.join("driver").exists() {
            let _ = write(&node.join("driver/unbind"), &file_name(node));
        }
    }

    fn put_to_work(&self, node: &Path, module: &str) -> R<()> {
        let at_work = || std::fs::canonicalize(node.join("driver/module")).is_ok_and(|m| file_name(&m) == module);
        if at_work() {
            return Ok(());
        }
        if let Some(n) = self.intel_sound(node).and(dsp_driver(module)) {
            self.decide_intel_sound(node, n);
        }
        let loaded = self.sys.run("modprobe", &["--", module]);
        // a driver has a name of its own: module/drivers/pci:NAME
        let name = std::fs::read_dir(self.at(&format!("sys/module/{module}/drivers"))).into_iter().flatten().flatten().find_map(|e| Some(e.file_name().to_string_lossy().strip_prefix("pci:")?.to_string()));
        if let Some(name) = name {
            write(&node.join("driver_override"), &name)?;
            self.stop(node);
            let _ = write(&self.at("sys/bus/pci/drivers_probe"), &file_name(node));
            // some go on in the background
            self.sys.run("udevadm", &["settle", "--timeout=10"]);
            if at_work() {
                return Ok(());
            }
        }
        self.automatic(node);
        Err(format!("{module} does not work with this device{}. The driver is chosen automatically again", loaded.stderr.lines().last().map(|l| format!(" ({l})")).unwrap_or_default()))
    }

    /// The parameter there is, for a sound card of Intel's with a choice.
    fn intel_sound(&self, node: &Path) -> Option<PathBuf> {
        let p = self.at(&format!("sys/module/{INTEL_SOUND}/parameters/dsp_driver"));
        (hex(&node.join("vendor")) == 0x8086 && hex(&node.join("class")) >> 16 == 0x04 && p.exists()).then_some(p)
    }

    fn decide_intel_sound(&self, node: &Path, value: u8) {
        let now = self.intel_sound(node).map(|p| read(&p)).unwrap_or_default();
        if now == value.to_string() {
            return;
        }
        // out with all that uses it; what is busy stays, and so does the
        // parameter: then the driver does not start and all is put back
        self.stop(node);
        let users: Vec<String> = std::fs::read_dir(self.at(&format!("sys/module/{INTEL_SOUND}/holders"))).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        for m in self.fits_of(node).iter().chain(&users) {
            self.sys.run("modprobe", &["-r", "--", m]);
        }
        self.sys.run("modprobe", &["-r", "--", INTEL_SOUND]);
        self.sys.run("modprobe", &["--", INTEL_SOUND, &format!("dsp_driver={value}")]);
    }

    fn fits_of(&self, node: &Path) -> Vec<String> {
        self.sys.run("modprobe", &["-R", &read(&node.join("modalias"))]).stdout.lines().map(plain).filter(|m| is_module(m)).collect()
    }
}

/// sound/hda/core/intel-dsp-config.c
fn dsp_driver(module: &str) -> Option<u8> {
    match module {
        "snd_hda_intel" => Some(1),
        m if m.starts_with("snd_sof_") => Some(3),
        "snd_soc_avs" => Some(4),
        _ => None,
    }
}

#[cfg(test)]
#[path = "drivers/tests.rs"]
mod tests;
