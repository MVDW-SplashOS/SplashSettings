//! Disks: what udisks2 knows about the disks and what is on them, and the
//! calls that change it (the Disks page). udisks does the work, as root, and
//! has polkit ask for a password where one is needed.
//!
//! What SplashOS runs from is locked: [`Volume::locked`] says why. The model
//! refuses to make steps for it, whatever the page shows.

use crate::sys::Sys;
use gtk::glib::{self, prelude::*, Variant};
use serde_json::Value;
use std::collections::HashMap;

const NAME: &str = "org.freedesktop.UDisks2";
const MIB: u64 = 1 << 20;
/// Smaller gaps are alignment.
const MIN_FREE: u64 = 16 * MIB;
/// mkfs.fat and MBR partition tables end here.
const TIB2: u64 = 2 << 40;
const ESP: &str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";
const BIOS_BOOT: &str = "21686148-6449-6e6f-744e-656564454649";

type R<T> = Result<T, String>;

/// One call to udisks.
#[derive(Clone, Debug)]
pub struct Step {
    /// the object
    pub path: String,
    /// `Filesystem.Mount`, ... (without org.freedesktop.UDisks2)
    pub method: &'static str,
    pub params: Variant,
}

/// Runs a step; the reply comes back on the main loop.
pub type Call = std::rc::Rc<dyn Fn(Step, Box<dyn FnOnce(R<Variant>)>)>;

pub fn real() -> Call {
    use gtk::gio;
    std::rc::Rc::new(|step, done| {
        glib::spawn_future_local(async move {
            let (interface, method) = step.method.rsplit_once('.').expect("Interface.Method");
            let words = |e: glib::Error| {
                let mut e = e;
                gio::DBusError::strip_remote_error(&mut e);
                e.message().to_string()
            };
            let bus = match gio::bus_get_future(gio::BusType::System).await {
                Ok(b) => b,
                Err(e) => return done(Err(words(e))),
            };
            // no time limit: somebody may be typing a password, and big
            // disks take long
            let out = bus.call_future(Some(NAME), &step.path, &format!("{NAME}.{interface}"), method, Some(&step.params), None, gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION, i32::MAX).await;
            done(out.map_err(words));
        });
    })
}

/// What a volume of SplashOS is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role {
    System,
    Data,
    Logs,
    BootManager,
    Efi,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    pub path: String,
    /// /dev/sda1
    pub device: String,
    pub offset: u64,
    pub size: u64,
    /// ext4, vfat, ...; empty: nothing known on it
    pub fs: String,
    pub usage: String,
    pub label: String,
    pub uuid: String,
    /// its name in the partition table
    pub part_name: String,
    /// a partition, not a disk with a file system all over it
    pub partition: bool,
    /// an extended partition: a box for others
    pub container: bool,
    /// inside of one
    pub contained: bool,
    pub filesystem: bool,
    pub mounts: Vec<String>,
    /// what was unlocked of an encrypted one: the objects, once for every
    /// place they are mounted at
    pub inside: Vec<String>,
    /// an encrypted one that is unlocked
    pub unlocked: bool,
    /// bytes in use, while mounted
    pub used: Option<u64>,
    pub role: Option<Role>,
    /// firmware's and other systems' small ones
    pub hidden: bool,
    pub locked: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Volume(Volume),
    Free { offset: u64, size: u64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Health {
    pub good: bool,
    /// °C
    pub temperature: Option<i32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Disk {
    pub path: String,
    pub device: String,
    pub drive: Option<String>,
    pub name: String,
    pub serial: String,
    pub size: u64,
    /// "USB", "NVMe", ...
    pub kind: &'static str,
    pub removable: bool,
    pub power_off: bool,
    pub ejectable: bool,
    pub read_only: bool,
    /// "gpt", "dos"; empty: none
    pub table: String,
    pub parts: Vec<Part>,
    pub health: Option<Health>,
    /// a disk image, not a disk
    pub image: bool,
    /// why it cannot be erased
    pub locked: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Format {
    pub fs: &'static str,
    pub title: &'static str,
    /// bytes in a name
    pub label: usize,
    /// what makes it
    tool: &'static str,
    max: u64,
}

pub const FORMATS: [Format; 5] = [
    Format { fs: "exfat", title: "exFAT, for every computer", label: 11, tool: "mkfs.exfat", max: u64::MAX },
    Format { fs: "vfat", title: "FAT32, for every device; files up to 4 GB", label: 11, tool: "mkfs.vfat", max: TIB2 },
    Format { fs: "ntfs", title: "NTFS, for Windows", label: 32, tool: "mkfs.ntfs", max: u64::MAX },
    Format { fs: "ext4", title: "ext4, for SplashOS and Linux", label: 16, tool: "mkfs.ext4", max: u64::MAX },
    Format { fs: "btrfs", title: "Btrfs, for Linux", label: 255, tool: "mkfs.btrfs", max: u64::MAX },
];

/// The ones this system can make, the best for the disk first.
pub fn formats(sys: &dyn Sys, size: u64, removable: bool) -> Vec<Format> {
    let mut all: Vec<Format> = FORMATS.into_iter().filter(|f| size <= f.max && sys.which(f.tool)).collect();
    if !removable {
        all.sort_by_key(|f| f.fs != "ext4");
    }
    all
}

/// Why this cannot be the name of a volume.
pub fn label_problem(fs: &str, label: &str) -> Option<String> {
    let fat = matches!(fs, "vfat" | "exfat");
    let max = FORMATS.iter().find(|f| f.fs == fs).map_or(16, |f| f.label);
    if label.len() > max {
        Some(format!("The name can have {max} characters at most"))
    } else if label.chars().any(char::is_control) || (fat && (!label.is_ascii() || label.contains(['*', '?', '.', ',', ';', ':', '/', '\\', '|', '+', '=', '<', '>', '[', ']', '"']))) {
        Some("The name has a character that cannot be used".into())
    } else {
        None
    }
}

pub fn size(bytes: u64) -> String {
    glib::format_size(bytes).replace('\u{a0}', " ")
}

impl Volume {
    /// Its name, or what it is.
    pub fn title(&self) -> String {
        match self.role {
            Some(Role::System) => "SplashOS".into(),
            Some(Role::Data) => "Your Files and Apps".into(),
            Some(Role::Logs) => "System Logs".into(),
            Some(Role::BootManager) => "Boot Manager".into(),
            Some(Role::Efi) => "EFI System Partition".into(),
            None if !self.label.is_empty() => self.label.clone(),
            None => format!("{} Volume", size(self.size)),
        }
    }

    pub fn about(&self) -> String {
        let fs = match (self.fs.as_str(), self.usage.as_str()) {
            _ if self.container => "Extended partition",
            ("vfat", _) => "FAT",
            ("exfat", _) => "exFAT",
            ("ntfs", _) => "NTFS",
            (_, "crypto") => "Encrypted",
            ("", _) => "Not formatted",
            (fs, _) => fs,
        };
        match self.used {
            Some(u) => format!("{fs} · {} of {} used", size(u), size(self.size)),
            None => format!("{fs} · {}", size(self.size)),
        }
    }

    pub fn can_check(&self) -> bool {
        self.locked.is_none() && matches!(self.fs.as_str(), "ext2" | "ext3" | "ext4" | "vfat")
    }

    fn free(&self) -> R<()> {
        self.locked.map_or(Ok(()), |why| Err(format!("This volume is protected. {why}")))
    }

    fn step(&self, method: &'static str, params: impl IntoIterator<Item = Variant>) -> Step {
        Step { path: self.path.clone(), method, params: Variant::tuple_from_iter(params) }
    }

    fn unmount_steps(&self) -> Vec<Step> {
        let unmount = |path: &String| Step { path: path.clone(), method: "Filesystem.Unmount", params: Variant::tuple_from_iter([options([])]) };
        let mut steps: Vec<Step> = self.mounts.iter().map(|_| unmount(&self.path)).chain(self.inside.iter().map(unmount)).collect();
        steps.extend(self.unlocked.then(|| self.step("Encrypted.Lock", [options([])])));
        steps
    }

    /// Mounted again, when it was.
    fn back(&self) -> Option<Step> {
        (!self.mounts.is_empty()).then(|| self.step("Filesystem.Mount", [options([])]))
    }

    pub fn mount(&self) -> R<Vec<Step>> {
        self.free()?;
        Ok(vec![self.step("Filesystem.Mount", [options([])])])
    }

    pub fn unmount(&self) -> R<Vec<Step>> {
        self.free()?;
        Ok(self.unmount_steps())
    }

    /// Unmounted for it where that is needed, and mounted again.
    pub fn rename(&self, label: &str) -> R<Vec<Step>> {
        self.free()?;
        if let Some(p) = label_problem(&self.fs, label) {
            return Err(p);
        }
        let set = self.step("Filesystem.SetLabel", [label.to_variant(), options([])]);
        if self.mounts.is_empty() || matches!(self.fs.as_str(), "ext2" | "ext3" | "ext4" | "btrfs") {
            return Ok(vec![set]);
        }
        let mut steps = self.unmount_steps();
        steps.push(set);
        steps.extend(self.back());
        Ok(steps)
    }

    /// The reply says whether all is well.
    pub fn check(&self) -> R<Vec<Step>> {
        self.free()?;
        let mut steps = self.unmount_steps();
        steps.push(self.step("Filesystem.Check", [options([])]));
        steps.extend(self.back());
        Ok(steps)
    }

    pub fn repair(&self) -> R<Vec<Step>> {
        self.free()?;
        let mut steps = self.unmount_steps();
        steps.push(self.step("Filesystem.Repair", [options([])]));
        steps.extend(self.back());
        Ok(steps)
    }

    pub fn format(&self, fs: &str, label: &str) -> R<Vec<Step>> {
        self.free()?;
        if self.container {
            return Err("An extended partition cannot be formatted".into());
        }
        let how = format_options(fs, label)?;
        let mut steps = self.unmount_steps();
        steps.push(self.step("Block.Format", [fs.to_variant(), how]));
        Ok(steps)
    }

    pub fn delete(&self) -> R<Vec<Step>> {
        self.free()?;
        if !self.partition {
            return Err("This is not a partition".into());
        }
        let mut steps = self.unmount_steps();
        steps.push(self.step("Partition.Delete", [options([])]));
        Ok(steps)
    }
}

/// a{sv}
fn options<const N: usize>(all: [(&str, Variant); N]) -> Variant {
    let d = glib::VariantDict::new(None);
    for (k, v) in all {
        d.insert_value(k, &v);
    }
    d.end()
}

fn format_options(fs: &str, label: &str) -> R<Variant> {
    if !FORMATS.iter().any(|f| f.fs == fs) {
        return Err(format!("SplashOS cannot make {fs}"));
    }
    if let Some(p) = label_problem(fs, label) {
        return Err(p);
    }
    let unix = matches!(fs, "ext4" | "btrfs");
    Ok(options([
        ("label", label.to_variant()),
        // else only root could write to it
        ("take-ownership", unix.to_variant()),
        ("update-partition-type", true.to_variant()),
    ]))
}

impl Disk {
    pub fn volumes(&self) -> impl Iterator<Item = &Volume> {
        self.parts.iter().filter_map(|p| match p {
            Part::Volume(v) => Some(v),
            Part::Free { .. } => None,
        })
    }

    /// The same thing as when the page showed it? /dev/sdb can be another
    /// stick by now.
    pub fn same(&self, other: &Disk) -> bool {
        let what = |d: &Disk| d.volumes().map(|v| (v.path.clone(), v.offset, v.size, v.uuid.clone(), v.fs.clone())).collect::<Vec<_>>();
        (&self.path, &self.name, &self.serial, self.size, &self.table) == (&other.path, &other.name, &other.serial, other.size, &other.table) && what(self) == what(other)
    }

    fn free(&self) -> R<()> {
        self.locked.map_or(Ok(()), |why| Err(format!("This disk is protected. {why}")))
    }

    fn unmount_steps(&self) -> Vec<Step> {
        self.volumes().flat_map(Volume::unmount_steps).collect()
    }

    pub fn create(&self, offset: u64, size: u64, fs: &str, label: &str) -> R<Vec<Step>> {
        if self.read_only {
            return Err("The disk is write protected".into());
        }
        let fits = |p: &Part| matches!(p, Part::Free { offset: o, size: s } if *o == offset && size <= *s);
        if size < MIB || !self.parts.iter().any(fits) {
            return Err("There is no room for it".into());
        }
        Ok(vec![create(&self.path, offset, size, fs, label)?])
    }

    /// One new, empty volume in the place of all there is.
    pub fn erase(&self, fs: &str, label: &str) -> R<Vec<Step>> {
        self.free()?;
        // old televisions and cars only know MBR
        let table = if self.removable && self.size < TIB2 { "dos" } else { "gpt" };
        // (0: all of it)
        let fill = create(&self.path, MIB, 0, fs, label)?;
        let mut steps = self.unmount_steps();
        steps.push(Step { path: self.path.clone(), method: "Block.Format", params: Variant::tuple_from_iter([table.to_variant(), options([])]) });
        steps.push(fill);
        Ok(steps)
    }

    pub fn eject(&self) -> R<Vec<Step>> {
        self.free()?;
        let mut steps = self.unmount_steps();
        let drive = self.drive.clone().filter(|_| self.power_off || self.ejectable).ok_or("This disk cannot be ejected")?;
        steps.push(Step { path: drive, method: if self.power_off { "Drive.PowerOff" } else { "Drive.Eject" }, params: Variant::tuple_from_iter([options([])]) });
        Ok(steps)
    }
}

fn create(disk: &str, offset: u64, size: u64, fs: &str, label: &str) -> R<Step> {
    let none = "".to_variant();
    let params = Variant::tuple_from_iter([offset.to_variant(), size.to_variant(), none.clone(), none, options([]), fs.to_variant(), format_options(fs, label)?]);
    Ok(Step { path: disk.into(), method: "PartitionTable.CreatePartitionAndFormat", params })
}

// ---------------------------------------------------------------------------
// What there is

/// The interfaces of one object of udisks, as busctl writes them.
struct Object<'a>(&'a Value);

impl<'a> Object<'a> {
    fn has(&self, interface: &str) -> bool {
        self.0.get(format!("{NAME}.{interface}")).is_some()
    }

    fn get(&self, interface: &str, key: &str) -> &'a Value {
        &self.0[format!("{NAME}.{interface}")][key]["data"]
    }

    fn text(&self, interface: &str, key: &str) -> String {
        self.get(interface, key).as_str().unwrap_or("").trim().to_string()
    }

    fn num(&self, interface: &str, key: &str) -> u64 {
        self.get(interface, key).as_u64().unwrap_or(0)
    }

    fn is(&self, interface: &str, key: &str) -> bool {
        self.get(interface, key).as_bool().unwrap_or(false)
    }
}

/// A path: bytes with a 0 at the end.
fn bytes(v: &Value) -> String {
    let b: Vec<u8> = v.as_array().into_iter().flatten().filter_map(|b| Some(b.as_u64()? as u8)).take_while(|b| *b != 0).collect();
    String::from_utf8_lossy(&b).into_owned()
}

/// Mounted by somebody, not by the system.
fn for_people(mount: &str) -> bool {
    ["/run/media/", "/media/", "/mnt/"].iter().any(|p| mount.starts_with(p)) || mount == "/mnt"
}

/// `root=UUID=...`: the root is below an overlay, udisks does not see it.
fn boot_root(cmdline: &str) -> Option<&str> {
    cmdline.split_whitespace().find_map(|a| a.strip_prefix("root="))
}

/// Something that changes when a disk comes or goes, or is mounted.
pub fn stamp(sys: &dyn Sys) -> String {
    let read = |f: &str| sys.read(f).unwrap_or_default();
    read("/proc/partitions") + &read("/proc/self/mountinfo") + &read("/proc/swaps")
}

pub fn scan(sys: &dyn Sys) -> R<Vec<Disk>> {
    let out = sys.run("busctl", &["--json=short", "call", NAME, "/org/freedesktop/UDisks2", "org.freedesktop.DBus.ObjectManager", "GetManagedObjects"]);
    if !out.ok {
        return Err("The disk service does not answer".into());
    }
    let json: Value = serde_json::from_str(&out.stdout).map_err(|e| format!("The disk service says something strange: {e}"))?;
    let objects = json["data"][0].as_object().ok_or("The disk service says something strange")?;
    let get = |path: &str| objects.get(path).map(Object);
    let root = boot_root(&sys.read("/proc/cmdline").unwrap_or_default()).map(String::from);

    let mut disks = Vec::new();
    for (path, o) in objects {
        let o = Object(o);
        let size = o.num("Block", "Size");
        // whole ones; not the inside of encrypted ones, CD drives, zram
        if !o.has("Block") || size == 0 || o.has("Partition") || o.text("Block", "CryptoBackingDevice").len() > 1 {
            continue;
        }
        let drive_path = o.text("Block", "Drive");
        let drive = get(&drive_path);
        let image = o.has("Loop") && !bytes(o.get("Loop", "BackingFile")).is_empty();
        if (drive.is_none() && !image) || drive.as_ref().is_some_and(|d| d.is("Drive", "Optical")) {
            continue;
        }
        let d = |key: &str| drive.as_ref().map_or(String::new(), |d| d.text("Drive", key));
        let is = |key: &str| drive.as_ref().is_some_and(|d| d.is("Drive", key));
        let table = o.text("PartitionTable", "Type");
        let mut volumes: Vec<Volume> = objects.iter().map(|(p, v)| (p, Object(v))).filter(|(_, v)| v.text("Partition", "Table") == *path).map(|(p, v)| volume(p, &v)).collect();
        volumes.sort_by_key(|v| (v.offset, !v.container));
        if table.is_empty() && volumes.is_empty() && !o.text("Block", "IdUsage").is_empty() {
            volumes.push(volume(path, &o));
        }
        let name = [d("Vendor"), d("Model")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        let name = match name.is_empty() {
            _ if image => bytes(o.get("Loop", "BackingFile")).rsplit('/').next().unwrap_or("").to_string(),
            true => "Disk".into(),
            false => name,
        };
        let kind = match () {
            _ if image => "Disk image",
            _ if d("ConnectionBus") == "usb" => "USB",
            _ if d("ConnectionBus") == "sdio" || d("Media").starts_with("flash_") => "Memory card",
            _ if path.rsplit('/').next().is_some_and(|n| n.starts_with("nvme")) => "NVMe",
            _ => "Internal",
        };
        let removable = is("Removable") || is("MediaRemovable") || matches!(kind, "USB" | "Memory card") || image;
        let mut disk = Disk {
            path: path.clone(),
            device: bytes(o.get("Block", "PreferredDevice")),
            serial: d("Serial"),
            drive: drive.is_some().then_some(drive_path),
            name,
            size,
            kind,
            removable,
            power_off: is("CanPowerOff") && removable,
            ejectable: is("Ejectable"),
            read_only: o.is("Block", "ReadOnly"),
            parts: vec![],
            health: drive.as_ref().and_then(health),
            image,
            locked: None,
            table,
        };
        protect(&mut volumes, &disk, objects, root.as_deref());
        disk.locked = match () {
            _ if volumes.iter().any(|v| v.locked.is_some()) => Some("SplashOS or something else that is running uses it"),
            _ if disk.read_only => Some("It is write protected"),
            _ => None,
        };
        disk.parts = with_free(volumes, &disk);
        disks.push((o.is("Block", "HintSystem"), drive.map_or(String::new(), |d| d.text("Drive", "SortKey")), disk));
    }
    disks.sort_by(|a, b| (a.2.removable, &a.1, &a.2.path).cmp(&(b.2.removable, &b.1, &b.2.path)));
    let mut disks: Vec<Disk> = disks.into_iter().map(|d| d.2).collect();
    usage(sys, &mut disks);
    Ok(disks)
}

fn volume(path: &str, o: &Object) -> Volume {
    let block = |k: &str| o.text("Block", k);
    let kind = o.text("Partition", "Type");
    let role = match block("IdLabel").as_str() {
        "SplashOS" => Some(Role::System),
        "splashos-data" => Some(Role::Data),
        "splashos-logs" => Some(Role::Logs),
        "SplashBootloader" => Some(Role::BootManager),
        _ if kind == ESP => Some(Role::Efi),
        _ => None,
    };
    Volume {
        path: path.into(),
        device: bytes(o.get("Block", "PreferredDevice")),
        offset: o.num("Partition", "Offset"),
        size: o.num("Block", "Size").max(o.num("Partition", "Size")),
        fs: block("IdType"),
        usage: block("IdUsage"),
        label: block("IdLabel"),
        uuid: block("IdUUID"),
        part_name: o.text("Partition", "Name"),
        partition: o.has("Partition"),
        container: o.is("Partition", "IsContainer"),
        contained: o.is("Partition", "IsContained"),
        filesystem: o.has("Filesystem"),
        mounts: o.get("Filesystem", "MountPoints").as_array().into_iter().flatten().map(bytes).collect(),
        inside: vec![],
        unlocked: false,
        used: None,
        role,
        hidden: o.is("Block", "HintIgnore") || kind == BIOS_BOOT || matches!(role, Some(Role::Logs | Role::BootManager | Role::Efi)),
        locked: None,
    }
}

/// Lock what must stay.
fn protect(volumes: &mut [Volume], disk: &Disk, objects: &serde_json::Map<String, Value>, root: Option<&str>) {
    let is_root = |v: &Volume, o: &Object| {
        root.is_some_and(|r| match r.split_once('=') {
            Some(("UUID", u)) => u == v.uuid,
            Some(("LABEL", l)) => l == v.label,
            Some(("PARTUUID", u)) => u.eq_ignore_ascii_case(&o.text("Partition", "UUID")),
            _ => r == v.device,
        })
    };
    for v in volumes.iter_mut() {
        let Some(o) = objects.get(&v.path).map(Object) else { continue };
        // what was opened of an encrypted one
        let opened: Vec<(&String, Object)> = objects.iter().map(|(p, i)| (p, Object(i))).filter(|(_, i)| i.text("Block", "CryptoBackingDevice") == v.path).collect();
        v.unlocked = !opened.is_empty();
        v.inside = opened.iter().flat_map(|(p, i)| i.get("Filesystem", "MountPoints").as_array().into_iter().flatten().map(|_| p.to_string())).collect();
        let inside: Vec<&Object> = opened.iter().map(|(_, i)| i).collect();
        let mounts = inside.iter().flat_map(|i| i.get("Filesystem", "MountPoints").as_array().into_iter().flatten().map(bytes)).chain(v.mounts.iter().cloned());
        v.locked = match () {
            _ if is_root(v, &o) || mounts.into_iter().any(|m| !for_people(&m)) => Some("SplashOS is using it"),
            _ if o.is("Swapspace", "Active") || inside.iter().any(|i| i.is("Swapspace", "Active")) => Some("It is used as memory"),
            _ if v.usage == "raid" || inside.iter().any(|i| i.text("Block", "IdUsage") == "raid") => Some("It is part of a set of disks"),
            _ if v.role == Some(Role::BootManager) && !disk.removable => Some("The computer starts from it"),
            _ if disk.read_only => Some("The disk is write protected"),
            _ => None,
        };
    }
    // the rest of the system is on the same disk
    let system = volumes.iter().any(|v| v.locked == Some("SplashOS is using it"));
    for v in volumes.iter_mut().filter(|v| system && v.locked.is_none()) {
        let bios = objects.get(&v.path).map(Object).is_some_and(|o| o.text("Partition", "Type") == BIOS_BOOT);
        if v.role.is_some() || bios {
            v.locked = Some("SplashOS needs it");
        }
    }
    // the box around a locked one
    if volumes.iter().any(|v| v.contained && v.locked.is_some()) {
        for v in volumes.iter_mut().filter(|v| v.container && v.locked.is_none()) {
            v.locked = Some("There is a protected partition in it");
        }
    }
}

/// The volumes with the room between them.
fn with_free(volumes: Vec<Volume>, disk: &Disk) -> Vec<Part> {
    // (four is all an MBR has; what is inside of an extended one is not offered)
    let full = disk.table == "dos" && volumes.iter().filter(|v| !v.contained).count() >= 4;
    if disk.table.is_empty() || disk.read_only || full {
        return volumes.into_iter().map(Part::Volume).collect();
    }
    let up = |n: u64| n.div_ceil(MIB) * MIB;
    let limit = if disk.table == "dos" { disk.size.min(TIB2) } else { disk.size.saturating_sub(MIB) } / MIB * MIB;
    let mut parts = Vec::new();
    let mut at = MIB;
    let gap = |from: u64, to: u64| (to > from && to - from >= MIN_FREE).then(|| Part::Free { offset: from, size: to - from });
    for v in volumes {
        if !v.contained {
            parts.extend(gap(at, v.offset / MIB * MIB));
            at = at.max(up(v.offset + v.size));
        }
        parts.push(Part::Volume(v));
    }
    parts.extend(gap(at, limit));
    parts
}

fn health(drive: &Object) -> Option<Health> {
    let kelvin = |k: f64| (k > 0.0).then_some((k - 273.15).round() as i32);
    if drive.has("Drive.Ata") && drive.num("Drive.Ata", "SmartUpdated") > 0 {
        let t = drive.get("Drive.Ata", "SmartTemperature").as_f64().unwrap_or(0.0);
        return Some(Health { good: !drive.is("Drive.Ata", "SmartFailing"), temperature: kelvin(t) });
    }
    if drive.has("NVMe.Controller") && drive.num("NVMe.Controller", "SmartUpdated") > 0 {
        let t = drive.get("NVMe.Controller", "SmartTemperature").as_f64().unwrap_or(0.0);
        // "temperature" is about now, not about the disk
        let bad = drive.get("NVMe.Controller", "SmartCriticalWarning").as_array().is_some_and(|w| w.iter().any(|w| w != "temperature"));
        return Some(Health { good: !bad, temperature: kelvin(t) });
    }
    None
}

/// How full the mounted ones are.
fn usage(sys: &dyn Sys, disks: &mut [Disk]) {
    let volumes = || disks.iter().flat_map(Disk::volumes).filter_map(|v| v.mounts.first().cloned());
    let mounts: Vec<String> = volumes().collect();
    if mounts.is_empty() {
        return;
    }
    let args: Vec<&str> = ["-B1", "--output=used,target", "--"].into_iter().chain(mounts.iter().map(String::as_str)).collect();
    // (one that fails does not stop the others)
    let used: HashMap<String, u64> = sys.run("df", &args).stdout.lines().filter_map(|l| l.trim().split_once(' ')).filter_map(|(u, t)| Some((t.trim().to_string(), u.parse().ok()?))).collect();
    for p in disks.iter_mut().flat_map(|d| d.parts.iter_mut()) {
        if let Part::Volume(v) = p {
            v.used = v.mounts.first().and_then(|m| used.get(m)).copied();
        }
    }
}

#[cfg(test)]
mod fixture;

#[cfg(test)]
mod tests;
