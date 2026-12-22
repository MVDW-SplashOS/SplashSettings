use super::*;
use crate::sys::{FakeSys, Out};

mod fixture;
use fixture::*;

struct Computer(PathBuf, FakeSys);

impl Computer {
    fn new(name: &str) -> Computer {
        let root = std::env::temp_dir().join(format!("splash-devices-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        computer(&root);
        let sys = FakeSys::new();
        sys.on("udevadm info --export-db", Out::ok(UDEV));
        Computer(root, sys)
    }

    fn model(&self) -> Devices<'_> {
        Devices::new(&self.1, &self.0)
    }

    fn read(&self, path: &str) -> String {
        read(&self.0.join(path))
    }

    fn get(&self, key: &str) -> Device {
        self.model().find(key).unwrap()
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const HDMI: &str = "pci:10de:0fb9:0000:01:00.1";
const MIC: &str = "usb:046d:0825:ABC_1:sound";
const WIFI: &str = "usb:0bda:8179:port-1-3:network";
const KEYBOARD: &str = "input:AT_Keyboard:isa0060_serio0_input0";

#[test]
fn scan() {
    let c = Computer::new("scan");
    let all = c.model().scan();
    let keys: Vec<(Category, &str)> = all.iter().map(|d| (d.category, d.key.as_str())).collect();
    assert_eq!(
        keys,
        [
            (Category::Sound, "pci:8086:1c20:0000:00:1b.0"),
            (Category::Sound, HDMI),
            (Category::Sound, MIC),
            (Category::Sound, "usb:1b1c:0a51:port-1-4:sound"),
            (Category::Camera, "usb:046d:0825:ABC_1:camera"),
            (Category::Network, WIFI),
            (Category::Input, KEYBOARD),
            (Category::Input, "usb:1b1c:0a51:port-1-4:input"),
            (Category::Display, "pci:10de:1c82:0000:01:00.0"),
            (Category::Storage, "usb:0781:5567:77:storage"),
            (Category::Storage, "pci:8086:1c02:0000:00:1f.2"),
        ]
    );
    assert!(all.iter().all(|d| d.enabled));
    let hdmi = c.get(HDMI);
    assert_eq!((hdmi.name.as_str(), hdmi.maker.as_str(), hdmi.driver.as_str()), ("GP107GL <HDMI> & Audio", "NVIDIA Corporation", "snd_hda_intel"));
    let locked: Vec<&str> = all.iter().filter(|d| d.locked.is_some()).map(|d| d.key.as_str()).collect();
    assert_eq!(locked, ["pci:10de:1c82:0000:01:00.0", "usb:0781:5567:77:storage", "pci:8086:1c02:0000:00:1f.2"]);
}

#[test]
fn pci_off_and_on() {
    let c = Computer::new("pci");
    c.model().disable(HDMI).unwrap();
    assert_eq!(c.read("sys/bus/pci/devices/0000:01:00.1/driver_override"), NO_DRIVER);
    assert_eq!(c.read("sys/bus/pci/drivers/snd_hda_intel/unbind"), "0000:01:00.1");
    assert_eq!(c.read(STORE), format!("{HDMI}\t\tGP107GL <HDMI> & Audio"));
    assert!(!c.get(HDMI).enabled && c.get("pci:8086:1c20:0000:00:1b.0").enabled);
    c.model().enable(HDMI).unwrap();
    assert_eq!(c.read("sys/bus/pci/devices/0000:01:00.1/driver_override").trim(), "");
    assert_eq!(c.read("sys/bus/pci/drivers_probe"), "0000:01:00.1");
    assert!(c.1.ran("udevadm trigger --action=add --settle"));
    assert_eq!(c.read(STORE), "");
    assert!(c.get(HDMI).enabled);
}

#[test]
fn one_function_of_a_usb_device() {
    let c = Computer::new("usb");
    c.model().disable(MIC).unwrap();
    let authorized = |i: u32| c.read(&format!("sys/bus/usb/devices/1-1:1.{i}/authorized"));
    assert_eq!([0, 1, 2, 3].map(authorized), ["1", "1", "0", "0"]);
    assert!(!c.get(MIC).enabled && c.get("usb:046d:0825:ABC_1:camera").enabled);
    // plugged in again: everything is authorized, udev calls for each
    for i in 0..4 {
        write(&c.0.join(format!("sys/bus/usb/devices/1-1:1.{i}/authorized")), "1").unwrap();
        c.model().apply(Some(&format!("/devices/pci0000:00/0000:00:14.0/usb1/1-1/1-1:1.{i}"))).unwrap();
    }
    c.model().apply(Some("/devices/pci0000:00/0000:00:14.0/usb1/1-1")).unwrap();
    assert_eq!([0, 1, 2, 3].map(authorized), ["1", "1", "0", "0"]);
    c.model().enable(MIC).unwrap();
    assert_eq!([0, 1, 2, 3].map(authorized), ["1", "1", "1", "1"]);
}

#[test]
fn stays_what_it_was_without_its_driver() {
    let c = Computer::new("vendor");
    c.model().disable(WIFI).unwrap();
    std::fs::remove_dir_all(c.0.join("sys/devices/pci0000:00/0000:00:14.0/usb1/1-3/1-3:1.0/net")).unwrap();
    assert!(!c.get(WIFI).enabled, "still a network device");
    c.model().enable(WIFI).unwrap();
}

#[test]
fn input() {
    let c = Computer::new("input");
    c.model().disable(KEYBOARD).unwrap();
    assert_eq!(c.read("sys/class/input/input0/inhibited"), "1");
    // now the headset's buttons are the last one
    let last = "usb:1b1c:0a51:port-1-4:input";
    assert!(c.model().disable(last).unwrap_err().contains("only one"));
    c.model().enable(KEYBOARD).unwrap();
    assert_eq!(c.read("sys/class/input/input0/inhibited"), "0");
    c.model().disable(last).unwrap();
}

#[test]
fn refuses() {
    let c = Computer::new("refuses");
    for key in ["pci:10de:1c82:0000:01:00.0", "usb:0781:5567:77:storage", "pci:8086:1c02:0000:00:1f.2"] {
        assert!(c.model().disable(key).unwrap_err().contains("cannot be switched off"), "{key}");
    }
    assert!(c.model().disable("pci:../../x").is_err());
    assert!(!c.0.join(STORE).exists());
    // not mounted any more
    put(&c.0, "proc/self", &[("mountinfo", "")]);
    c.model().disable("usb:0781:5567:77:storage").unwrap();
    // gone: can still be forgotten
    std::fs::remove_file(c.0.join("sys/bus/usb/devices/1-2")).unwrap();
    assert!(c.model().enable("usb:0781:5567:77:storage").is_err());
    assert_eq!(c.read(STORE), "");
}

#[test]
fn at_boot() {
    let c = Computer::new("boot");
    c.model().apply(None).unwrap();
    for key in [HDMI, MIC, KEYBOARD] {
        c.model().disable(key).unwrap();
    }
    let fresh = |c: &Computer| {
        std::fs::remove_dir_all(c.0.join("sys")).unwrap();
        computer(&c.0);
    };
    fresh(&c);
    c.model().apply(None).unwrap();
    let off: Vec<String> = c.model().scan().into_iter().filter(|d| !d.enabled).map(|d| d.key).collect();
    assert_eq!(off, [HDMI, MIC, KEYBOARD]);
    // the way out
    fresh(&c);
    put(&c.0, "proc", &[("cmdline", "quiet splashos.devices=all\n")]);
    c.model().apply(None).unwrap();
    assert!(c.model().scan().iter().all(|d| d.enabled));
}

#[test]
fn command_line() {
    let c = Computer::new("cli");
    let go = |args: &[&str]| {
        let mut err = Vec::new();
        let code = run(&c.model(), &args.iter().map(|a| a.to_string()).collect::<Vec<_>>(), &mut err);
        (code, String::from_utf8(err).unwrap())
    };
    assert_eq!(go(&["disable", MIC]).0, 0);
    assert_eq!(go(&["apply"]).0, 0);
    assert_eq!(go(&["enable", MIC]).0, 0);
    assert_eq!(go(&["disable", "nothing"]), (1, "The device is not connected\n".into()));
    assert_eq!(go(&["disable", MIC]).0, 0);
    assert_eq!(go(&["apply", "/devices/../../etc"]).0, 1);
    assert_eq!(go(&[]), (2, format!("{USAGE}\n")));
}
