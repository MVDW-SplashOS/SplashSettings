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

pub mod arrange;
pub mod mover;
pub mod superblock;

const NAME: &str = "org.freedesktop.UDisks2";
pub const MIB: u64 = 1 << 20;
/// Smaller gaps are alignment.
pub const MIN_FREE: u64 = 16 * MIB;
/// mkfs.fat and MBR partition tables end here.
const TIB2: u64 = 2 << 40;
/// Between a file system and the end of its partition, while that shrinks:
/// the end may be put a little elsewhere than asked.
const MARGIN: u64 = 4 * MIB;
/// With this much free a volume is not called almost full, however large it is.
const PLENTY: u64 = 50_000_000_000;
/// Why the volumes that are mounted for the system are locked.
const RUNNING: &str = "SplashOS is using it";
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
    /// it answers whether all is well, and nothing goes on when it is not
    pub must: bool,
    /// also after an earlier step has failed: mounting it again
    pub always: bool,
}

impl Step {
    fn new(path: &str, method: &'static str, params: impl IntoIterator<Item = Variant>) -> Step {
        Step { path: path.into(), method, params: Variant::tuple_from_iter(params), must: false, always: false }
    }
}

/// One step after the other, until one fails. What was unmounted for it is
/// then still mounted again.
pub fn run(call: Call, steps: Vec<Step>, done: Box<dyn FnOnce(R<Vec<Variant>>)>) {
    next(call, steps.into_iter(), vec![], None, done);
}

fn next(call: Call, mut steps: std::vec::IntoIter<Step>, mut replies: Vec<Variant>, failed: Option<String>, done: Box<dyn FnOnce(R<Vec<Variant>>)>) {
    // (when the first one fails there is nothing to put back)
    let step = match failed {
        Some(_) if replies.is_empty() => None,
        Some(_) => steps.find(|s| s.always),
        None => steps.next(),
    };
    let Some(step) = step else { return done(failed.map_or(Ok(replies), Err)) };
    let (after, must) = (call.clone(), step.must);
    call(step, Box::new(move |out| {
        let failed = match out {
            Ok(v) if must && v.get::<(bool,)>() == Some((false,)) => failed.or(Some("There are errors on the volume. Check it for errors first".into())),
            Ok(v) => {
                replies.push(v);
                failed
            }
            Err(e) => failed.or(Some(e)),
        };
        next(after, steps, replies, failed, done);
    }));
}

/// The step that is not udisks': partitions that move (disks/mover.rs). Its
/// parameter is the plan.
pub const ARRANGE: &str = "Helper.Arrange";

/// Runs a step; the reply comes back on the main loop.
pub type Call = std::rc::Rc<dyn Fn(Step, Box<dyn FnOnce(R<Variant>)>)>;

pub fn real() -> Call {
    use gtk::gio;
    std::rc::Rc::new(|step, done| {
        glib::spawn_future_local(async move {
            if step.method == ARRANGE {
                return done(arrange_real(&step).await);
            }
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

thread_local! {
    static PROGRESS: std::cell::RefCell<Option<std::rc::Rc<dyn Fn(i32)>>> = const { std::cell::RefCell::new(None) };
}

/// Called with the percentage while partitions are moved.
pub fn on_progress(f: impl Fn(i32) + 'static) {
    PROGRESS.set(Some(std::rc::Rc::new(f)));
}

/// The helper with a plan; the reply is its last word: DONE or SCHEDULED.
async fn arrange_real(step: &Step) -> R<Variant> {
    use gtk::gio::{self, prelude::DataInputStreamExtManual};
    let plan: String = step.params.child_value(0).get().ok_or("This is not a plan")?;
    let words = |e: glib::Error| e.message().to_string();
    let argv: Vec<&std::ffi::OsStr> = ["pkexec", "/usr/bin/splash-disks", "apply", &plan].into_iter().map(AsRef::as_ref).collect();
    let child = gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE).map_err(words)?;
    let out = gio::DataInputStream::new(&child.stdout_pipe().ok_or("The helper does not answer")?);
    let mut last = String::new();
    while let Some(line) = out.read_line_utf8_future(glib::Priority::DEFAULT).await.map_err(words)? {
        let progress = line.strip_prefix("PROGRESS ").and_then(|p| p.parse().ok());
        match (progress, PROGRESS.with_borrow(Clone::clone)) {
            (Some(p), Some(f)) => f(p),
            (Some(_), None) => {}
            _ => last = line.to_string(),
        }
    }
    child.wait_future().await.map_err(words)?;
    match last.strip_prefix("ERROR ") {
        Some(e) => Err(e.into()),
        None if child.is_successful() => Ok((last,).to_variant()),
        // pkexec: closed, or a wrong password
        None => Err("Not authorized".into()),
    }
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
    /// its number in the partition table
    pub number: u32,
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
    /// bytes in use, as far as that is known
    pub used: Option<u64>,
    /// bytes that files can still take. Less than what is not
    /// in use: the file system keeps some for itself
    pub left: Option<u64>,
    pub role: Option<Role>,
    /// firmware's and other systems' small ones
    pub hidden: bool,
    pub locked: Option<&'static str>,
    /// a partition with a file system SplashOS can resize
    pub resizable: bool,
    /// a partition that can be somewhere else on the disk
    pub movable: bool,
    /// how large the partition can get where it is
    pub max: u64,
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

/// What the bytes of a disk are.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Space {
    pub used: u64,
    pub left: u64,
    /// in volumes that are not mounted
    pub unknown: u64,
    /// in no volume
    pub unassigned: u64,
}

impl Disk {
    pub fn space(&self) -> Space {
        let mut s = Space::default();
        for p in &self.parts {
            match p {
                Part::Volume(v) if v.container => {}
                Part::Volume(v) => match (v.used, v.left) {
                    (Some(u), Some(l)) => {
                        // (a btrfs over several partitions tells of all of them)
                        s.used += u.min(v.size);
                        s.left += l.min(v.size.saturating_sub(u));
                    }
                    _ => s.unknown += v.size,
                },
                Part::Free { size, .. } => s.unassigned += size,
            }
        }
        s
    }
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

    /// What is on it: "ext4", "Encrypted", ...
    pub fn kind(&self) -> &str {
        match (self.fs.as_str(), self.usage.as_str()) {
            _ if self.container => "Extended partition",
            ("vfat", _) => "FAT",
            ("exfat", _) => "exFAT",
            ("ntfs", _) => "NTFS",
            (_, "crypto") => "Encrypted",
            ("", _) => "Not formatted",
            (fs, _) => fs,
        }
    }

    pub fn about(&self) -> String {
        let fs = self.kind();
        let not = if self.filesystem && self.mounts.is_empty() && self.locked.is_none() { " · Not mounted" } else { "" };
        match (self.used, self.left) {
            (Some(u), Some(l)) => format!("{fs} · {} of {} used, {} free{not}", size(u), size(self.size), size(l)),
            _ => format!("{fs} · {}{not}", size(self.size)),
        }
    }

    /// How full it is for files, from 0 to 1; as `df` counts it.
    pub fn full(&self) -> Option<f64> {
        let (used, left) = (self.used?, self.left?);
        (used + left > 0).then(|| used as f64 / (used + left) as f64)
    }

    pub fn almost_full(&self) -> bool {
        // (nothing is written to one that is not mounted)
        !self.mounts.is_empty() && self.full().is_some_and(|f| f >= 0.9) && self.left.is_some_and(|l| l < PLENTY)
    }

    pub fn can_check(&self) -> bool {
        self.locked.is_none() && matches!(self.fs.as_str(), "ext2" | "ext3" | "ext4" | "vfat")
    }

    fn free(&self) -> R<()> {
        self.locked.map_or(Ok(()), |why| Err(format!("This volume is protected. {why}")))
    }

    fn step(&self, method: &'static str, params: impl IntoIterator<Item = Variant>) -> Step {
        Step::new(&self.path, method, params)
    }

    fn unmount_steps(&self) -> Vec<Step> {
        let unmount = |path: &String| Step::new(path, "Filesystem.Unmount", [options([])]);
        let mut steps: Vec<Step> = self.mounts.iter().map(|_| unmount(&self.path)).chain(self.inside.iter().map(unmount)).collect();
        steps.extend(self.unlocked.then(|| self.step("Encrypted.Lock", [options([])])));
        steps
    }

    /// Mounted again, when it was.
    fn back(&self) -> Option<Step> {
        (!self.mounts.is_empty()).then(|| Step { always: true, ..self.step("Filesystem.Mount", [options([])]) })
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

    /// The smallest and the largest size it can get, when it can be resized.
    /// The volume with the files and apps is in use all the time: it can
    /// grow, not shrink.
    pub fn sizes(&self) -> Option<(u64, u64)> {
        let data = self.role == Some(Role::Data) && self.locked == Some(RUNNING) && !self.mounts.is_empty() && self.fs != "btrfs";
        if !self.resizable || (self.locked.is_some() && !data) {
            return None;
        }
        let max = if self.max >= self.size + MIN_FREE { self.max } else { self.size };
        Some((if data { self.size } else { self.least() }, max))
    }

    /// The smallest it can get.
    fn least(&self) -> u64 {
        // what a file system needs for itself comes on top of the files;
        // when they do not fit after all, the file system refuses
        let least = MARGIN + if self.fs == "btrfs" { 256 * MIB } else { 32 * MIB };
        let min = match self.used {
            // (btrfs takes its room in large pieces, some of them twice)
            Some(u) if self.fs == "btrfs" => least.max(u + u / 10 + (self.size / 4).min(3 << 30)),
            Some(u) => least.max(u + u / 10 + (self.size / 20).min(1 << 30)),
            None => least,
        };
        let min = min.div_ceil(MIB) * MIB;
        if min + MIN_FREE <= self.size { min } else { self.size }
    }

    /// Why somebody who looks for it cannot resize this one.
    pub fn size_problem(&self) -> Option<&'static str> {
        let mine = self.locked.is_none() || self.role == Some(Role::Data);
        match self.sizes() {
            _ if !mine || !self.partition || self.container => None,
            None if self.contained => Some("Partitions in an extended partition cannot be resized"),
            None if !self.resizable => Some("Only ext4 and Btrfs volumes can be resized"),
            None => Some("It is in use"),
            Some((min, max)) if (min, max) == (self.size, self.size) => Some(if self.locked.is_some() { "It cannot grow: there is no free space directly behind it" } else { "It is full and there is no free space directly behind it" }),
            Some(_) => None,
        }
    }

    /// Shrinking: first the file system, then the partition around it;
    /// growing the other way round. So the file system always fits, also
    /// when it stops half way.
    pub fn resize(&self, size: u64) -> R<Vec<Step>> {
        let Some((min, max)) = self.sizes() else {
            self.free()?;
            return Err("This volume cannot be resized".into());
        };
        if size < min || size > max || size == self.size {
            return Err("It cannot get this size".into());
        }
        let (shrink, mounted) = (size < self.size, !self.mounts.is_empty());
        let fs = |size: u64| self.step("Filesystem.Resize", [size.to_variant(), options([])]);
        let (mut steps, mut after) = (vec![], None);
        if self.fs == "btrfs" {
            // only while it is mounted
            if !mounted {
                steps.push(self.step("Filesystem.Mount", [options([])]));
                after = Some(Step { always: true, ..self.step("Filesystem.Unmount", [options([])]) });
            }
        } else if shrink || !mounted {
            // only while it is not, and only when it has no errors
            steps = self.unmount_steps();
            steps.push(Step { must: true, ..self.step("Filesystem.Repair", [options([])]) });
            after = self.back();
        }
        steps.extend(shrink.then(|| fs(size - MARGIN)));
        steps.push(self.step("Partition.Resize", [size.to_variant(), options([])]));
        // (0: all of the partition)
        steps.push(fs(0));
        steps.extend(after);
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
        steps.push(Step::new(&self.path, "Block.Format", [table.to_variant(), options([])]));
        steps.push(fill);
        Ok(steps)
    }

    pub fn eject(&self) -> R<Vec<Step>> {
        self.free()?;
        let mut steps = self.unmount_steps();
        let drive = self.drive.clone().filter(|_| self.power_off || self.ejectable).ok_or("This disk cannot be ejected")?;
        steps.push(Step::new(&drive, if self.power_off { "Drive.PowerOff" } else { "Drive.Eject" }, [options([])]));
        Ok(steps)
    }
}

fn create(disk: &str, offset: u64, size: u64, fs: &str, label: &str) -> R<Step> {
    let none = "".to_variant();
    let params = [offset.to_variant(), size.to_variant(), none.clone(), none, options([]), fs.to_variant(), format_options(fs, label)?];
    Ok(Step::new(disk, "PartitionTable.CreatePartitionAndFormat", params))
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
        room(sys, &mut volumes, &disk);
        disk.parts = with_free(volumes, &disk);
        disks.push((o.is("Block", "HintSystem"), drive.map_or(String::new(), |d| d.text("Drive", "SortKey")), disk));
    }
    disks.sort_by(|a, b| (a.2.removable, &a.1, &a.2.path).cmp(&(b.2.removable, &b.1, &b.2.path)));
    let mut disks: Vec<Disk> = disks.into_iter().map(|d| d.2).collect();
    // a btrfs over several partitions: udisks would shrink the file system on
    // another one than the partition
    let ids: Vec<String> = disks.iter().flat_map(Disk::volumes).filter(|v| v.fs == "btrfs").map(|v| v.uuid.clone()).collect();
    for p in disks.iter_mut().flat_map(|d| d.parts.iter_mut()) {
        if let Part::Volume(v) = p {
            v.resizable &= v.fs != "btrfs" || ids.iter().filter(|i| **i == v.uuid).count() == 1;
        }
    }
    // moving keeps its journal with the boot manager: it goes on at the next
    // start when the power fails
    let store = disks.iter().flat_map(Disk::volumes).any(|v| v.role == Some(Role::BootManager) && v.fs == "ext4");
    let tools = store && sys.which("sfdisk") && sys.which(mover::PROGRAM);
    for d in disks.iter_mut() {
        let read_only = d.read_only;
        for p in d.parts.iter_mut() {
            if let Part::Volume(v) = p {
                v.movable = tools && v.partition && v.number > 0 && !v.container && !v.contained && !read_only;
            }
        }
    }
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
        number: o.num("Partition", "Number") as u32,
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
        left: None,
        role,
        hidden: o.is("Block", "HintIgnore") || kind == BIOS_BOOT || matches!(role, Some(Role::Logs | Role::BootManager | Role::Efi)),
        locked: None,
        resizable: false,
        movable: false,
        max: 0,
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
            _ if is_root(v, &o) || mounts.into_iter().any(|m| !for_people(&m)) => Some(RUNNING),
            _ if o.is("Swapspace", "Active") || inside.iter().any(|i| i.is("Swapspace", "Active")) => Some("It is used as memory"),
            _ if v.usage == "raid" || inside.iter().any(|i| i.text("Block", "IdUsage") == "raid") => Some("It is part of a set of disks"),
            _ if v.role == Some(Role::BootManager) && !disk.removable => Some("The computer starts from it"),
            _ if disk.read_only => Some("The disk is write protected"),
            _ => None,
        };
    }
    // the rest of the system is on the same disk
    let system = volumes.iter().any(|v| v.locked == Some(RUNNING));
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

/// Where the last partition can end.
fn limit(disk: &Disk) -> u64 {
    (if disk.table == "dos" { disk.size.min(TIB2) } else { disk.size.saturating_sub(MIB) }) / MIB * MIB
}

/// What can be resized, and how far it can grow.
fn room(sys: &dyn Sys, volumes: &mut [Volume], disk: &Disk) {
    let starts: Vec<u64> = volumes.iter().filter(|v| !v.contained).map(|v| v.offset).collect();
    for v in volumes.iter_mut() {
        let tool = match v.fs.as_str() {
            "ext2" | "ext3" | "ext4" => "resize2fs",
            "btrfs" => "btrfs",
            _ => "",
        };
        let whole = v.partition && !v.container && !v.contained && !disk.read_only;
        v.resizable = whole && !tool.is_empty() && sys.which(tool);
        let end = starts.iter().filter(|s| **s > v.offset).min().map_or(limit(disk), |s| s / MIB * MIB);
        v.max = end.saturating_sub(v.offset).max(v.size);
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
    parts.extend(gap(at, limit(disk)));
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

/// How full they are: `df` for the mounted ones, the superblock for others.
fn usage(sys: &dyn Sys, disks: &mut [Disk]) {
    mounted_usage(sys, disks);
    if !sys.which(mover::PROGRAM) {
        return;
    }
    let known = mover::usage(sys);
    for p in disks.iter_mut().flat_map(|d| d.parts.iter_mut()) {
        if let Part::Volume(v) = p {
            if let Some((used, left)) = known.get(&v.device).filter(|_| v.used.is_none()) {
                (v.used, v.left) = (Some(*used), Some(*left));
            }
        }
    }
}

fn mounted_usage(sys: &dyn Sys, disks: &mut [Disk]) {
    let volumes = || disks.iter().flat_map(Disk::volumes).filter_map(|v| v.mounts.first().cloned());
    let mounts: Vec<String> = volumes().collect();
    if mounts.is_empty() {
        return;
    }
    let args: Vec<&str> = ["-B1", "--output=used,avail,target", "--"].into_iter().chain(mounts.iter().map(String::as_str)).collect();
    // (one that fails does not stop the others)
    let line = |l: &str| {
        let (used, rest) = l.trim().split_once(' ')?;
        let (left, target) = rest.trim().split_once(' ')?;
        Some((target.trim().to_string(), (used.parse().ok()?, left.parse().ok()?)))
    };
    let space: HashMap<String, (u64, u64)> = sys.run("df", &args).stdout.lines().filter_map(line).collect();
    for p in disks.iter_mut().flat_map(|d| d.parts.iter_mut()) {
        if let Part::Volume(v) = p {
            (v.used, v.left) = v.mounts.first().and_then(|m| space.get(m)).copied().unzip();
        }
    }
}

#[cfg(test)]
mod fixture;

#[cfg(test)]
mod tests;
