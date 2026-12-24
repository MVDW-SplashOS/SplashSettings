use super::*;
use crate::devices::run;
use crate::sys::{FakeSys, Out, Sys};
use std::cell::RefCell;

#[path = "../devices/fixture.rs"]
mod fixture;
use fixture::*;

const CARD: &str = "pci:8086:1c20:0000:00:1b.0";
const NODE: &str = "sys/devices/pci0000:00/0000:00:1b.0";
const SOF: &str = "snd_sof_pci_intel_tgl";
const DSP: &str = "sys/module/snd_intel_dspcfg/parameters/dsp_driver";

/// Commands that change the tree, as a kernel would.
struct Kernel {
    root: PathBuf,
    fake: FakeSys,
    /// modules that load but do not start
    bad: RefCell<Vec<String>>,
}

impl Kernel {
    fn new(name: &str) -> Kernel {
        let root = std::env::temp_dir().join(format!("splash-drivers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        computer(&root);
        let k = Kernel { root, fake: FakeSys::new(), bad: RefCell::default() };
        k.fake.on("udevadm info --export-db", Out::ok(UDEV));
        k.fake.on("modprobe -R pci:card", Out::ok("snd-sof-pci-intel-tgl\nsnd_hda_intel\n"));
        k.fake.on("modprobe -R usb:wifi", Out::ok("rtw88_8822bu\n"));
        k.fake.on("modprobe -R", Out::fail("not found"));
        put(&k.root, NODE, &[("modalias", "pci:card\n")]);
        put(&k.root, &format!("{NODE}/sound/card0"), &[]);
        put(&k.root, "sys/bus/usb/devices/1-3:1.0", &[("modalias", "usb:wifi\n")]);
        k.module("snd_hda_intel");
        k.bind("snd_hda_intel");
        k
    }

    fn module(&self, name: &str) {
        std::fs::create_dir_all(self.root.join(format!("sys/module/{name}/drivers/pci:{name}"))).unwrap();
        put(&self.root, &format!("sys/bus/pci/drivers/{name}"), &[("unbind", "")]);
        let link = self.root.join(format!("sys/bus/pci/drivers/{name}/module"));
        let _ = std::os::unix::fs::symlink(self.root.join(format!("sys/module/{name}")), link);
    }

    fn bind(&self, name: &str) {
        let link = self.root.join(NODE).join("driver");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(self.root.join(format!("sys/bus/pci/drivers/{name}")), link).unwrap();
    }

    fn model(&self) -> Devices<'_> {
        Devices::new(self, &self.root)
    }

    fn read(&self, path: &str) -> String {
        read(&self.root.join(path))
    }

    fn get(&self, key: &str) -> Driven {
        self.model().driven().into_iter().find(|d| d.device.key == key).unwrap()
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Sys for Kernel {
    fn run(&self, cmd: &str, args: &[&str]) -> Out {
        match (cmd, args) {
            ("modprobe", ["--", "snd_intel_dspcfg", value]) => put(&self.root, DSP.rsplit_once('/').unwrap().0, &[("dsp_driver", value.split_once('=').unwrap().1)]),
            ("modprobe", ["--", m]) => self.module(m),
            ("udevadm", ["settle", ..]) | ("udevadm", ["trigger", ..]) => {
                let wanted = self.read(&format!("{NODE}/driver_override"));
                if self.bad.borrow().contains(&wanted) {
                    let _ = std::fs::remove_file(self.root.join(NODE).join("driver"));
                } else {
                    self.bind(if wanted.is_empty() || wanted == "(null)" { "snd_hda_intel" } else { &wanted });
                }
            }
            _ => {}
        }
        self.fake.run(cmd, args)
    }
    fn run_input(&self, cmd: &str, args: &[&str], input: &str) -> Out {
        self.fake.run_input(cmd, args, input)
    }
    fn run_stream(&self, cmd: &str, args: &[&str], line: &mut dyn FnMut(&str)) -> Out {
        self.fake.run_stream(cmd, args, line)
    }
    fn read(&self, path: &str) -> Option<String> {
        self.fake.read(path)
    }
    fn exists(&self, path: &str) -> bool {
        self.fake.exists(path)
    }
    fn is_block(&self, path: &str) -> bool {
        self.fake.is_block(path)
    }
    fn which(&self, name: &str) -> bool {
        self.fake.which(name)
    }
    fn env(&self, key: &str) -> Option<String> {
        self.fake.env(key)
    }
    fn euid(&self) -> u32 {
        self.fake.euid()
    }
    fn canonicalize(&self, path: &str) -> String {
        self.fake.canonicalize(path)
    }
    fn free_bytes(&self, path: &str) -> Option<u64> {
        self.fake.free_bytes(path)
    }
}

#[test]
fn what_is_wrong() {
    let k = Kernel::new("wrong");
    let card = k.get(CARD);
    assert_eq!((card.fits, card.module.as_str(), card.problem, card.fixed), (vec![SOF.to_string(), "snd_hda_intel".into()], "snd_hda_intel", None, None));
    let all = k.model().driven();
    assert!(all.iter().filter(|d| d.device.key.starts_with("input:")).all(|d| d.problem.is_none()));
    let of = |key: &str| all.iter().find(|d| d.device.key.starts_with(key)).unwrap();
    // it fits, but did not start
    assert_eq!(of("usb:0bda:8179").problem, Some(Problem::NotStarted));
    assert!(of("pci:10de:1c82").fixed.unwrap().contains("screen"));
    assert!(of("pci:8086:1c02").fixed.unwrap().contains("Disks"));
    // no driver at all
    pci(&k.root, "0000:03:00.0", "0x028000", ("0x14e4", "0x43a0"), "");
    assert_eq!(k.get("pci:14e4:43a0:0000:03:00.0").problem, Some(Problem::NoDriver));
    // one that is off has no problem
    k.model().disable("pci:14e4:43a0:0000:03:00.0").unwrap();
    assert_eq!(k.get("pci:14e4:43a0:0000:03:00.0").problem, None);
}

#[test]
fn firmware() {
    let log = "x\niwlwifi 0000:03:00.0: Direct firmware load for iwlwifi-9.ucode failed with error -2\niwlwifi 0000:03:00.0: Direct firmware load for iwlwifi-8.ucode failed with error -2\niwlwifi 0000:03:00.0: Direct firmware load for iwlwifi-8.ucode failed with error -2\nusb 1-3: Direct firmware load for rtl.bin failed with error -2\n";
    assert_eq!(missing_firmware(log).len(), 3);
    let k = Kernel::new("firmware");
    k.fake.on("journalctl -k", Out::ok(log));
    pci(&k.root, "0000:03:00.0", "0x028000", ("0x8086", "0x2723"), "iwlwifi");
    let key = "pci:8086:2723:0000:03:00.0";
    assert_eq!(k.get(key).problem, Some(Problem::Firmware(vec!["iwlwifi-9.ucode".into(), "iwlwifi-8.ucode".into()])));
    // it found an older one after all
    put(&k.root, "sys/devices/pci0000:00/0000:03:00.0/net/wlan1", &[]);
    assert_eq!(k.get(key).problem, None);
    assert_eq!(k.get("usb:0bda:8179:port-1-3:network").problem, Some(Problem::Firmware(vec!["rtl.bin".into()])));
}

#[test]
fn another_driver_and_back() {
    let k = Kernel::new("other");
    assert!(k.model().choose(CARD, "nouveau").unwrap_err().contains("not a driver for"));
    assert!(k.model().choose("pci:10de:1c82:0000:01:00.0", "nouveau").unwrap_err().contains("screen"));
    assert!(k.model().choose("usb:1b1c:0a51:port-1-4:sound", "x").is_err());
    k.model().choose(CARD, SOF).unwrap();
    assert_eq!(k.read(CHOICES), format!("{CARD}\t{SOF}"));
    assert_eq!(k.read(&format!("{NODE}/driver_override")), SOF);
    assert_eq!(k.read("sys/bus/pci/drivers/snd_hda_intel/unbind"), "0000:00:1b.0");
    let card = k.get(CARD);
    assert_eq!((card.module.as_str(), card.chosen.as_deref(), card.problem), (SOF, Some(SOF), None));
    k.model().choose(CARD, AUTOMATIC).unwrap();
    assert!(!k.root.join(CHOICES).exists());
    assert_eq!((k.get(CARD).module.as_str(), k.get(CARD).chosen), ("snd_hda_intel", None));
    k.model().choose(CARD, AUTOMATIC).unwrap();
}

#[test]
fn a_driver_that_does_not_work_is_not_kept() {
    let k = Kernel::new("bad");
    k.bad.borrow_mut().push(SOF.into());
    assert!(k.model().choose(CARD, SOF).unwrap_err().contains("automatically again"));
    assert!(!k.root.join(CHOICES).exists());
    assert_eq!(k.get(CARD).module, "snd_hda_intel");
    // it worked when it was chosen, and does not after an update
    put(&k.root, "var/lib/splashos/devices", &[("drivers", &format!("{CARD}\t{SOF}\nodd line\nx\t../../bad\n"))]);
    assert!(k.model().apply(None).is_err());
    let card = k.get(CARD);
    assert_eq!((card.module.as_str(), card.problem), ("snd_hda_intel", Some(Problem::NotTheChosen(SOF.into()))));
}

#[test]
fn sound_of_intel() {
    let k = Kernel::new("intel");
    put(&k.root, "sys/module/snd_intel_dspcfg/parameters", &[("dsp_driver", "0\n")]);
    std::fs::create_dir_all(k.root.join("sys/module/snd_intel_dspcfg/holders/snd_soc_x")).unwrap();
    k.model().choose(CARD, SOF).unwrap();
    assert_eq!(k.read(DSP), "3");
    for m in [SOF, "snd_hda_intel", "snd_soc_x", "snd_intel_dspcfg"] {
        assert!(k.fake.ran(&format!("modprobe -r -- {m}")), "{m}");
    }
    k.model().choose(CARD, "snd_hda_intel").unwrap();
    assert_eq!(k.read(DSP), "1");
    k.model().choose(CARD, AUTOMATIC).unwrap();
    assert_eq!(k.read(DSP), "0");
    // that of another maker does not care
    assert!(k.model().intel_sound(&k.root.join("sys/bus/pci/devices/0000:01:00.1")).is_none());
}

#[test]
fn at_boot_and_after_switching_off() {
    let k = Kernel::new("boot");
    k.model().choose(CARD, SOF).unwrap();
    let reset = || {
        put(&k.root, NODE, &[("driver_override", "(null)\n")]);
        k.bind("snd_hda_intel");
    };
    reset();
    // udev: only what is off
    k.model().apply(Some("/devices/pci0000:00/0000:00:1b.0")).unwrap();
    assert_eq!(k.get(CARD).module, "snd_hda_intel");
    k.model().apply(None).unwrap();
    assert_eq!(k.get(CARD).module, SOF);
    k.model().disable(CARD).unwrap();
    assert!(k.model().choose(CARD, AUTOMATIC).unwrap_err().contains("off"));
    k.model().enable(CARD).unwrap();
    assert_eq!(k.get(CARD).module, SOF);
    reset();
    put(&k.root, "proc", &[("cmdline", "splashos.devices=all\n")]);
    k.model().apply(None).unwrap();
    assert_eq!(k.get(CARD).module, "snd_hda_intel", "the way out");
}

#[test]
fn restarting() {
    let k = Kernel::new("restart");
    let args = |a: &[&str]| run(&k.model(), &a.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &mut Vec::new());
    assert_eq!(args(&["restart", CARD]), 0);
    assert_eq!(k.read("sys/bus/pci/drivers/snd_hda_intel/unbind"), "0000:00:1b.0");
    assert_eq!(k.read("sys/bus/pci/drivers_probe"), "0000:00:1b.0");
    assert_eq!(args(&["restart", "usb:0bda:8179:port-1-3:network"]), 1, "nothing starts");
    assert_eq!(args(&["restart", "pci:8086:1c02:0000:00:1f.2"]), 1);
    assert_eq!(args(&["driver", CARD, SOF]), 0);
}

#[test]
fn about() {
    let k = Kernel::new("about");
    k.fake.on("modinfo -- ahci", Out::ok("name:           ahci\nfilename:       (builtin)\nversion:        3.0\nlicense:        GPL\ndescription:    AHCI: SATA driver\n"));
    assert_eq!(k.model().about("ahci"), About { description: "AHCI: SATA driver".into(), version: "3.0".into(), license: "GPL".into(), builtin: true });
    assert_eq!(k.model().about("x"), About::default());
}

/// The kernel has no driver for smart card readers, and needs none.
#[test]
fn card_readers() {
    let k = Kernel::new("cards");
    fixture::usb(&k.root, "1-9", ("08e6", "4433"), ["Gemalto", "SmartCard Reader", "1"], &[("0b", "00", "00")]);
    let _ = std::fs::remove_file(k.root.join("sys/bus/usb/devices/1-9:1.0/driver"));
    let get = || k.model().driven().into_iter().find(|d| d.device.key.starts_with("usb:08e6")).unwrap();
    assert_eq!(get().problem, Some(Problem::NoDriver));
    fixture::put(&k.root, "usr/lib/pcsc/drivers/ifd-ccid.bundle/Contents", &[("Info.plist", "")]);
    let d = get();
    assert_eq!((d.problem, d.module.as_str()), (None, "ccid"));
    assert_eq!(k.model().about("ccid").description, "Smart card readers");
}

/// ... nor for fingerprint readers and scanners: known by their numbers.
#[test]
fn fingerprints_and_scanners() {
    let k = Kernel::new("prints");
    for (port, ids) in [("1-9", ("27c6", "609c")), ("1-10", ("27c6", "0001")), ("1-11", ("04a9", "190e"))] {
        fixture::usb(&k.root, port, ids, ["Maker", "Thing", port], &[("ff", "00", "00")]);
    }
    fixture::put(&k.root, "usr/lib/udev/hwdb.d", &[("60-autosuspend-libfprint-2.hwdb", "# Supported by libfprint driver goodixmoc\nusb:v27C6p609C*\n ID_AUTOSUSPEND=1\n\n# Known unsupported devices\nusb:v27C6p0001*\n")]);
    fixture::put(&k.root, "usr/lib/udev/rules.d", &[("65-libsane.rules", "# Canon\nATTR{idVendor}==\"04a9\", ATTR{idProduct}==\"190e\", MODE=\"0664\", GROUP=\"scanner\", ENV{libsane_matched}=\"yes\"\n")]);
    let all = k.model().driven();
    let get = |key: &str| all.iter().find(|d| d.device.key.starts_with(key)).map(|d| (d.problem.clone(), d.module.as_str())).unwrap();
    assert_eq!((get("usb:27c6:609c"), get("usb:04a9:190e")), ((None, "libfprint"), (None, "sane")));
    assert_eq!(get("usb:27c6:0001"), (Some(Problem::NoDriver), ""));
}
