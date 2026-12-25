//! A computer for the tests, as busctl shows udisks' objects: an SSD with
//! SplashOS and Debian, a USB stick, an empty disk, a disk image, a CD drive.

use serde_json::{json, Map, Value};

pub const B: &str = "/org/freedesktop/UDisks2/block_devices/";
pub const STICK: &str = "drives/Kingston_DataTraveler_1";

fn interface(props: &[(&str, Value)]) -> Value {
    props.iter().map(|(k, v)| (k.to_string(), json!({"type": "?", "data": v}))).collect::<Map<_, _>>().into()
}

fn path(p: &str) -> Value {
    p.bytes().chain([0]).collect::<Vec<u8>>().into()
}

pub struct Computer(pub Map<String, Value>);

impl Computer {
    pub fn set(&mut self, object: &str, name: &str, props: &[(&str, Value)]) {
        let o = self.0.entry(format!("/org/freedesktop/UDisks2/{object}")).or_insert(json!({}));
        let i = &mut o[format!("org.freedesktop.UDisks2.{name}")];
        match (i.as_object_mut(), interface(props)) {
            (Some(old), Value::Object(new)) => old.extend(new),
            (_, new) => *i = new,
        }
    }

    pub fn block(&mut self, dev: &str, size: u64, drive: &str, more: &[(&str, Value)]) {
        let o = format!("block_devices/{dev}");
        self.set(&o, "Block", &[("PreferredDevice", path(&format!("/dev/{dev}"))), ("Size", json!(size)), ("Drive", json!(if drive.is_empty() { "/".into() } else { format!("/org/freedesktop/UDisks2/{drive}") })), ("CryptoBackingDevice", json!("/"))]);
        self.set(&o, "Block", more);
    }

    pub fn part(&mut self, disk: &str, dev: &str, drive: &str, at: (u64, u64), fs: (&str, &str), mounts: &[&str]) {
        let usage = if fs.0.is_empty() { "" } else { "filesystem" };
        self.block(dev, at.1, drive, &[("IdType", json!(fs.0)), ("IdLabel", json!(fs.1)), ("IdUsage", json!(usage)), ("IdUUID", json!(format!("uuid-{dev}")))]);
        let o = format!("block_devices/{dev}");
        self.set(&o, "Partition", &[("Table", json!(format!("{B}{disk}"))), ("Offset", json!(at.0)), ("Size", json!(at.1)), ("Number", json!(dev.rsplit(|c: char| !c.is_ascii_digit()).next().unwrap().parse::<u32>().unwrap()))]);
        if !fs.0.is_empty() {
            self.set(&o, "Filesystem", &[]);
            self.mounts(dev, mounts);
        }
    }

    pub fn mounts(&mut self, dev: &str, at: &[&str]) {
        self.set(&format!("block_devices/{dev}"), "Filesystem", &[("MountPoints", at.iter().map(|m| path(m)).collect())]);
    }

    pub fn json(&self) -> String {
        json!({"type": "a{oa{sa{sv}}}", "data": [self.0]}).to_string()
    }
}

pub const CMDLINE: &str = "root=UUID=uuid-nvme0n1p3 ro quiet";
pub const DF: &str = "       Used       Avail Mounted on\n10000000000 90000000000 /var\n1000000000  7500000000 /run/media/me/My Stick\n";
const M: u64 = 1 << 20;
const G: u64 = 1 << 30;

pub fn computer() -> Computer {
    let mut c = Computer(Map::new());
    let ssd = "drives/SSD";
    c.set(ssd, "Drive", &[("Vendor", json!("")), ("Model", json!("Fast <SSD>")), ("Serial", json!("S1"))]);
    c.set(ssd, "NVMe.Controller", &[("SmartUpdated", json!(1)), ("SmartTemperature", json!(310)), ("SmartCriticalWarning", json!([]))]);
    c.block("nvme0n1", 500 * G, ssd, &[("HintSystem", json!(true))]);
    c.set("block_devices/nvme0n1", "PartitionTable", &[("Type", json!("gpt"))]);
    c.part("nvme0n1", "nvme0n1p1", ssd, (M, 512 * M), ("vfat", "EFI"), &["/efi"]);
    c.set("block_devices/nvme0n1p1", "Partition", &[("Type", json!("c12a7328-f81f-11d2-ba4b-00a0c93ec93b"))]);
    c.part("nvme0n1", "nvme0n1p2", ssd, (G, 8 * G), ("ext4", "SplashBootloader"), &[]);
    // below an overlay: not mounted, as far as udisks knows
    c.part("nvme0n1", "nvme0n1p3", ssd, (9 * G, 30 * G), ("ext4", "Root"), &[]);
    c.part("nvme0n1", "nvme0n1p4", ssd, (39 * G, 100 * G), ("ext4", "splashos-data"), &["/var"]);
    c.part("nvme0n1", "nvme0n1p5", ssd, (139 * G, 200 * G), ("ext4", "debian"), &[]);
    c.set(STICK, "Drive", &[("Vendor", json!("Kingston")), ("Model", json!("DataTraveler")), ("Serial", json!("K1")), ("ConnectionBus", json!("usb")), ("Removable", json!(true)), ("CanPowerOff", json!(true)), ("Ejectable", json!(true)), ("SortKey", json!("01"))]);
    c.block("sda", 16 * G, STICK, &[]);
    c.set("block_devices/sda", "PartitionTable", &[("Type", json!("dos"))]);
    c.part("sda", "sda1", STICK, (M, 8 * G), ("vfat", "My Stick"), &["/run/media/me/My Stick"]);
    c.set("drives/New", "Drive", &[("Model", json!("New Disk"))]);
    c.block("sdb", 1000 * G, "drives/New", &[]);
    c.block("loop0", G, "", &[("IdUsage", json!("filesystem")), ("IdType", json!("ext4"))]);
    c.set("block_devices/loop0", "Loop", &[("BackingFile", path("/home/me/disk.img"))]);
    c.set("block_devices/loop0", "Filesystem", &[("MountPoints", json!([]))]);
    c.block("loop1", 0, "", &[]);
    c.set("drives/CD", "Drive", &[("Optical", json!(true))]);
    c.block("sr0", 700 * M, "drives/CD", &[]);
    c
}
