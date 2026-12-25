//! `splash-disks` - the root half of moving partitions (Settings' Storage
//! page runs it through pkexec, and systemd before /var is mounted).
//!
//! ```text
//! splash-disks usage          how full the partitions are that are not mounted
//! splash-disks apply PLAN     another arrangement of a disk (disks/arrange.rs)
//! splash-disks cancel         forget what is to be done at the next start
//! splash-disks boot           do that, or go on where the power failed
//! ```
//!
//! What is being done is in a journal on the boot manager partition, which
//! never moves. A copy goes in pieces that are not larger than the distance,
//! so a piece never overwrites itself, and the journal follows closely enough
//! that what was copied since can be copied again. The partition table is
//! changed after the copy.

use super::arrange::{agreed, Op, Plan};
use super::{superblock, Disk, Part, R};
use crate::helper::Helper;
use crate::sys::{RealSys, Sys};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const PROGRAM: &str = "splash-disks";
pub const USAGE: &str = "usage: splash-disks usage | apply PLAN | cancel | boot";
/// What the page can read; gone after a restart.
pub const RUN: &str = "/run/splash-disks";
/// In it, while something is to be done at the next start.
pub const SCHEDULED: &str = "/run/splash-disks/scheduled";
/// ... and how it went at this start: `ok` or what went wrong.
pub const RESULT: &str = "/run/splash-disks/result";
const JOURNAL: &str = "partitions.json";
const RESULT_FILE: &str = "partitions.result";
const CHUNK: u64 = 8 << 20;
/// How far the journal may be behind, when the distance allows it.
const LAG: u64 = 256 << 20;

/// How full what is not mounted is, by device.
pub fn usage(sys: &dyn Sys) -> HashMap<String, (u64, u64)> {
    let text = if sys.euid() == 0 { usage_text(sys) } else { sys.run("pkexec", &["--disable-internal-agent", "/usr/bin/splash-disks", "usage"]).stdout };
    let line = |l: &str| {
        let w: Vec<&str> = l.split_whitespace().collect();
        Some((w.first()?.to_string(), (w.get(1)?.parse().ok()?, w.get(2)?.parse().ok()?)))
    };
    text.lines().filter_map(line).collect()
}

fn usage_text(sys: &dyn Sys) -> String {
    let all = sys.read("/proc/partitions").unwrap_or_default();
    let names = all.lines().skip(2).filter_map(|l| l.split_whitespace().nth(3));
    names.filter_map(|n| {
        let device = format!("/dev/{n}");
        let (used, left) = superblock::usage(&mut File::open(&device).ok()?)?;
        Some(format!("{device} {used} {left}\n"))
    }).collect()
}

/// /dev/sda and 1: /dev/sda1; /dev/nvme0n1 and 1: /dev/nvme0n1p1.
fn partition(disk: &str, n: u32) -> String {
    let p = if disk.ends_with(|c: char| c.is_ascii_digit()) { "p" } else { "" };
    format!("{disk}{p}{n}")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub id: String,
    pub sector: u64,
    /// number, offset, size
    pub parts: Vec<(u32, u64, u64)>,
}

impl Table {
    pub fn read(sys: &dyn Sys, disk: &str) -> R<Table> {
        let out = sys.run("sfdisk", &["--json", disk]);
        let v: Value = serde_json::from_str(&out.stdout).map_err(|_| "The partition table could not be read")?;
        let t = &v["partitiontable"];
        let sector = t["sectorsize"].as_u64().unwrap_or(512);
        let part = |p: &Value| {
            let n = p["node"].as_str()?.strip_prefix(disk)?.trim_start_matches('p').parse().ok()?;
            Some((n, p["start"].as_u64()? * sector, p["size"].as_u64()? * sector))
        };
        let parts = t["partitions"].as_array().into_iter().flatten().map(part).collect::<Option<Vec<_>>>();
        Ok(Table { id: t["id"].as_str().unwrap_or("").into(), sector, parts: parts.ok_or("The partition table could not be read")? })
    }

    fn get(&self, n: u32) -> R<(u64, u64)> {
        self.parts.iter().find(|p| p.0 == n).map(|p| (p.1, p.2)).ok_or_else(|| "The partition is gone".into())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Journal {
    pub disk: String,
    /// of the partition table; device names change
    pub id: String,
    pub size: u64,
    /// how the table was before the first one
    pub before: Vec<(u32, u64, u64)>,
    pub ops: Vec<Op>,
    /// the op that is being done
    pub at: usize,
    /// bytes of it that are surely copied
    pub done: u64,
    /// it did not work, and what was copied goes back
    pub back: Option<String>,
}

impl Journal {
    pub fn to_json(&self) -> Value {
        json!({
            "disk": self.disk, "id": self.id, "size": self.size,
            "before": self.before, "ops": self.ops.iter().map(Op::to_json).collect::<Vec<_>>(),
            "at": self.at, "done": self.done, "back": self.back,
        })
    }

    pub fn from_json(text: &str) -> Option<Journal> {
        let v: Value = serde_json::from_str(text).ok()?;
        let three = |p: &Value| Some((p[0].as_u64()? as u32, p[1].as_u64()?, p[2].as_u64()?));
        Some(Journal {
            disk: v["disk"].as_str()?.into(),
            id: v["id"].as_str()?.into(),
            size: v["size"].as_u64()?,
            before: v["before"].as_array()?.iter().map(three).collect::<Option<_>>()?,
            ops: v["ops"].as_array()?.iter().map(Op::from_json).collect::<Option<_>>()?,
            at: v["at"].as_u64()? as usize,
            done: v["done"].as_u64()?,
            back: v["back"].as_str().map(String::from),
        })
    }

    fn started(&self) -> bool {
        self.at > 0 || self.done > 0 || self.back.is_some()
    }

    fn copies(&self, ops: usize) -> u64 {
        self.ops[..ops].iter().map(|o| if let Op::Copy { size, .. } = o { *size } else { 0 }).sum()
    }
}

/// How it ended when not all was done.
#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    /// all volumes are whole
    Failed(String),
    /// one is half copied: the journal is needed
    Halfway(String),
}

fn failed(e: impl ToString) -> Stop {
    Stop::Failed(e.to_string())
}

pub struct Mover<'a> {
    pub sys: &'a dyn Sys,
    /// where the journal is
    pub store: PathBuf,
    /// where a btrfs is mounted to resize it
    pub mount: PathBuf,
    /// how much of it is done, from 0 to 1
    pub progress: Box<dyn FnMut(f64) + 'a>,
    /// for the tests: after this many pieces the power fails
    pub fuse: Option<u64>,
}

impl Mover<'_> {
    fn save(&self, j: &Journal) -> R<()> {
        let write = || {
            let tmp = self.store.join(format!("{JOURNAL}.tmp"));
            let mut f = File::create(&tmp)?;
            f.write_all(j.to_json().to_string().as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, self.store.join(JOURNAL))?;
            File::open(&self.store)?.sync_all()
        };
        write().map_err(|e| format!("The journal could not be written: {e}"))
    }

    pub fn load(&self) -> Option<Journal> {
        Journal::from_json(&std::fs::read_to_string(self.store.join(JOURNAL)).ok()?)
    }

    pub fn forget(&self) {
        let _ = std::fs::remove_file(self.store.join(JOURNAL));
        let _ = File::open(&self.store).and_then(|d| d.sync_all());
    }

    pub fn journal(&self, disk: &str, size: u64, plan: &Plan) -> R<Journal> {
        let t = Table::read(self.sys, disk)?;
        Ok(Journal { disk: disk.into(), id: t.id, size, before: t.parts, ops: plan.ops.clone(), at: 0, done: 0, back: None })
    }

    pub fn write(&self, j: &Journal) -> R<()> {
        if self.store.join(JOURNAL).exists() {
            return Err("Another change of the partitions is not done yet. Restart the computer first".into());
        }
        std::fs::create_dir_all(&self.store).map_err(|e| e.to_string())?;
        self.save(j)
    }

    /// Everything from where the journal is.
    pub fn run(&mut self, j: &mut Journal) -> Result<(), Stop> {
        let out = self.all(j);
        if let (Err(Stop::Halfway(_)), Some(op), true) = (&out, j.ops.get(j.at), self.sys.is_block(&j.disk)) {
            // the table still has the old place, with half a volume in it:
            // nobody may mount or repair that before the rest is done
            // (udev looks at a disk that was written to, and holds it for a moment)
            for _ in 0..50 {
                self.sys.run("udevadm", &["settle", "--timeout=5"]);
                self.sys.run("partx", &["--delete", "--nr", &op.number().to_string(), &j.disk]);
                if !self.sys.is_block(&partition(&j.disk, op.number())) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        out
    }

    fn all(&mut self, j: &mut Journal) -> Result<(), Stop> {
        if !j.started() {
            let now = Table::read(self.sys, &j.disk).map_err(failed);
            if now.as_ref().is_ok_and(|t| t.id != j.id || t.parts != j.before) {
                self.forget();
                return Err(failed("The disk has changed"));
            }
            if let Err(e) = now {
                self.forget();
                return Err(e);
            }
        }
        while let Some(op) = j.ops.get(j.at).cloned() {
            let out = match &op {
                Op::Copy { n, from, to, size } => self.copy(j, *n, *from, *to, *size),
                // the volume is at its new place, or the table has it already:
                // that has to be finished
                Op::Table { n, offset, size } => self.small(&j.disk, &op).map_err(|e| {
                    let moved = j.at > 0 && matches!(j.ops[j.at - 1], Op::Copy { .. });
                    let written = Table::read(self.sys, &j.disk).and_then(|t| t.get(*n)).is_ok_and(|now| now == (*offset, *size));
                    if moved || written { Stop::Halfway(e) } else { Stop::Failed(e) }
                }),
                // (it is only for starting another system from it)
                Op::Start { .. } => {
                    let _ = self.small(&j.disk, &op);
                    Ok(())
                }
                other => self.small(&j.disk, other).map_err(Stop::Failed),
            };
            if let Err(stop) = out {
                if let Stop::Failed(_) = stop {
                    // file systems that were made smaller fill their partition again
                    for op in j.ops[j.at..].iter().filter(|o| matches!(o, Op::Fs { size: 0, .. })) {
                        let _ = self.small(&j.disk, op);
                    }
                    self.forget();
                }
                return Err(stop);
            }
            j.at += 1;
            j.done = 0;
            self.save(j).map_err(Stop::Halfway)?;
        }
        self.forget();
        Ok(())
    }

    fn small(&self, disk: &str, op: &Op) -> R<()> {
        let part = partition(disk, op.number());
        let tool = |cmd: &str, args: &[&str]| {
            let out = self.sys.run(cmd, args);
            let said = if out.stderr.trim().is_empty() { out.text().to_string() } else { out.stderr.trim().to_string() };
            if out.ok { Ok(()) } else { Err(said) }
        };
        match op {
            Op::Check { .. } => match Fs::of(&part)? {
                // (the first time it can say that it repaired something)
                Fs::Ext => tool("e2fsck", &["-f", "-p", &part]).or_else(|_| tool("e2fsck", &["-f", "-p", &part])).map_err(|_| "There are errors on the volume. Check it for errors first".into()),
                _ => Ok(()),
            },
            Op::Fs { size, .. } => match Fs::of(&part)? {
                Fs::Ext if *size == 0 => tool("resize2fs", &[&part]),
                Fs::Ext => tool("resize2fs", &[&part, &format!("{}K", size / 1024)]),
                Fs::Btrfs(device) => {
                    let (to, dir) = (if *size == 0 { "max".into() } else { size.to_string() }, self.mount.to_string_lossy());
                    std::fs::create_dir_all(&self.mount).map_err(|e| e.to_string())?;
                    tool("mount", &["-t", "btrfs", &part, &dir])?;
                    let out = tool("btrfs", &["filesystem", "resize", &format!("{device}:{to}"), &dir]);
                    tool("umount", &[&dir])?;
                    out
                }
                Fs::Other => Err("Only ext4 and Btrfs volumes can be resized".into()),
            },
            Op::Table { n, offset, size } => self.set_table(disk, *n, *offset, *size),
            Op::Start { n } => self.set_start(disk, *n, &part),
            Op::Copy { .. } => unreachable!("a copy has a journal"),
        }
    }

    /// The entry of one partition; all else in the table stays.
    fn set_table(&self, disk: &str, n: u32, offset: u64, size: u64) -> R<()> {
        let t = Table::read(self.sys, disk)?;
        t.get(n)?;
        free_for(&t, n, offset, size)?;
        let line = format!("start={}, size={}\n", offset / t.sector, size / t.sector);
        let out = self.sys.run_input("sfdisk", &["--no-reread", "--no-tell-kernel", "--wipe", "never", "--wipe-partitions", "never", "-N", &n.to_string(), disk], &line);
        if Table::read(self.sys, disk)?.get(n)? != (offset, size) {
            return Err(format!("The partition table could not be changed: {}", out.stderr.trim()));
        }
        if !self.sys.is_block(disk) {
            return Ok(());
        }
        // the kernel has to know as well; something may look at it right now
        let part = partition(disk, n);
        let name = part.trim_start_matches("/dev/").to_string();
        let sys = |what: &str| self.sys.read(&format!("/sys/class/block/{name}/{what}")).and_then(|t| t.trim().parse::<u64>().ok()).map(|s| s * 512);
        for _ in 0..50 {
            self.sys.run("udevadm", &["settle", "--timeout=5"]);
            self.sys.run("partx", &["--update", "--nr", &n.to_string(), disk]);
            if (sys("start"), sys("size")) == (Some(offset), Some(size)) {
                self.sys.run("udevadm", &["settle", "--timeout=5"]);
                if self.sys.is_block(&part) {
                    return Ok(());
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Err("The partition is in use".into())
    }

    /// Only computers that start from the partition look at it.
    fn set_start(&self, disk: &str, n: u32, part: &str) -> R<()> {
        let t = Table::read(self.sys, disk)?;
        let (offset, size) = t.get(n)?;
        let write = || {
            let f = File::options().read(true).write(true).open(part)?;
            let mut first = vec![0; 512];
            f.read_exact_at(&mut first, 0)?;
            for at in superblock::start_sectors(&first, size) {
                f.write_all_at(&((offset / t.sector) as u32).to_le_bytes(), at + 0x1c)?;
            }
            f.sync_all()
        };
        write().map_err(|e: std::io::Error| e.to_string())
    }

    fn copy(&mut self, j: &mut Journal, n: u32, from: u64, to: u64, size: u64) -> Result<(), Stop> {
        let stop = |j: &Journal, e: String| if j.done > 0 || j.back.is_some() { Stop::Halfway(e) } else { failed(e) };
        let t = Table::read(self.sys, &j.disk).map_err(|e| stop(j, e))?;
        // (never over something else, whatever the journal says)
        free_for(&t, n, to, size).map_err(|e| stop(j, e))?;
        if t.get(n).map_err(|e| stop(j, e))? != (from, size) {
            return Err(stop(j, "The disk has changed".into()));
        }
        let block = self.sys.is_block(&j.disk);
        let open = || -> std::io::Result<(File, Option<File>)> {
            // nobody can mount it while this is open
            let part = if block { Some(File::options().read(true).custom_flags(libc::O_EXCL).open(partition(&j.disk, n))?) } else { None };
            let disk = File::options().read(true).write(true).open(&j.disk)?;
            for f in part.iter().chain([&disk]).filter(|_| block) {
                // what was written to the partition is not in the disk's cache
                const BLKFLSBUF: libc::c_ulong = 0x1261;
                // SAFETY: an open file, and an ioctl without an argument
                if unsafe { libc::ioctl(f.as_raw_fd(), BLKFLSBUF as _, 0) } != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok((disk, part))
        };
        let (disk, _part) = open().map_err(|e| stop(j, if e.raw_os_error() == Some(libc::EBUSY) { "The partition is in use".into() } else { e.to_string() }))?;

        let distance = from.abs_diff(to);
        // to the front: the first bytes first; to the back: the last ones
        let piece = |done: u64, len: u64| if to < from { done } else { size - done - len };
        let (chunk, lag) = (CHUNK.min(distance), LAG.min(distance));
        let mut buffer = vec![0; chunk as usize];
        let (before, all) = (j.copies(j.at), j.copies(j.ops.len()).max(1));
        let settle = |me: &Self, j: &mut Journal, done: u64| -> R<()> {
            disk.sync_data().map_err(|e| e.to_string())?;
            j.done = done;
            me.save(j)?;
            // SAFETY: an open file; it is only advice
            unsafe { libc::posix_fadvise(disk.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
            Ok(())
        };

        let mut done = j.done;
        while j.back.is_none() && done < size {
            let len = chunk.min(size - done);
            if done + len - j.done > lag {
                settle(self, j, done).map_err(Stop::Halfway)?;
            }
            if self.fuse.as_mut().is_some_and(|f| { *f = f.saturating_sub(1); *f == 0 }) {
                return Err(Stop::Halfway("the power failed".into()));
            }
            let (at, b) = (piece(done, len), &mut buffer[..len as usize]);
            match disk.read_exact_at(b, from + at).and_then(|()| disk.write_all_at(b, to + at)) {
                Ok(()) => done += len,
                Err(e) => {
                    // back, as long as the disk lets us
                    j.back = Some(format!("The disk has a problem: {e}"));
                    settle(self, j, done).map_err(Stop::Halfway)?;
                }
            }
            (self.progress)((before + done) as f64 / all as f64);
        }
        if j.back.is_none() {
            // (the journal says so once the table is next)
            return disk.sync_all().map_err(|e| Stop::Halfway(e.to_string()));
        }
        while done > 0 {
            let len = chunk.min(done);
            if j.done - (done - len) > lag {
                settle(self, j, done).map_err(Stop::Halfway)?;
            }
            let (at, b) = (piece(done - len, len), &mut buffer[..len as usize]);
            disk.read_exact_at(b, to + at).and_then(|()| disk.write_all_at(b, from + at)).map_err(|e| Stop::Halfway(e.to_string()))?;
            done -= len;
            (self.progress)((before + done) as f64 / all as f64);
        }
        settle(self, j, 0).map_err(Stop::Halfway)?;
        Err(Stop::Failed(j.back.clone().unwrap_or_default()))
    }
}

fn free_for(t: &Table, n: u32, offset: u64, size: u64) -> R<()> {
    let hit = t.parts.iter().any(|p| p.0 != n && offset < p.1 + p.2 && p.1 < offset + size);
    if hit { Err("Another partition is there".into()) } else { Ok(()) }
}

enum Fs {
    Ext,
    Btrfs(u64),
    Other,
}

impl Fs {
    fn of(device: &str) -> R<Fs> {
        let mut f = File::open(device).map_err(|e| e.to_string())?;
        if let Some(n) = superblock::btrfs_device(&mut f) {
            return Ok(Fs::Btrfs(n));
        }
        let mut magic = [0; 2];
        f.read_exact_at(&mut magic, 1024 + 0x38).map_err(|e| e.to_string())?;
        Ok(if magic == [0x53, 0xef] { Fs::Ext } else { Fs::Other })
    }
}

/// For the page: somebody without rights reads it.
fn tell(file: &str, text: &str) {
    let _ = std::fs::create_dir_all(RUN);
    let _ = std::fs::write(file, text);
}

/// The disk of the journal, whatever it is called now.
fn find(sys: &dyn Sys, j: &Journal) -> Option<String> {
    let all = sys.read("/proc/partitions")?;
    let names = all.lines().skip(2).filter_map(|l| l.split_whitespace().nth(3)).map(|n| format!("/dev/{n}"));
    let size = |d: &str| sys.run("blockdev", &["--getsize64", d]).text().parse::<u64>().ok();
    [j.disk.clone()].into_iter().chain(names).find(|d| size(d) == Some(j.size) && Table::read(sys, d).is_ok_and(|t| t.id == j.id))
}

/// Nobody shuts down or suspends while the child lives: until this process
/// ends its input.
fn inhibit() -> Option<std::process::Child> {
    std::process::Command::new("systemd-inhibit")
        .args(["--what=shutdown:sleep:idle:handle-lid-switch", "--who=Settings", "--why=Partitions are being moved", "cat"])
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().ok()
}

fn say(line: &str) {
    // (Settings may be closed by now)
    let _ = writeln!(std::io::stdout(), "{line}").and_then(|()| std::io::stdout().flush());
}

/// The helper's command line → exit status.
pub fn main(args: &[String]) -> i32 {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut sys = RealSys::default();
    // (a file system of terabytes takes its time)
    sys.limit = std::time::Duration::from_secs(7 * 86400);
    let out = match a.as_slice() {
        ["usage"] => {
            say(usage_text(&sys).trim_end());
            return 0;
        }
        ["apply", _] | ["cancel"] | ["boot"] if sys.euid() != 0 => Err("splash-disks must run as root".to_string()),
        ["apply", plan] => apply(&sys, plan),
        ["cancel"] => cancel(&sys),
        ["boot"] => boot(&sys),
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    match out {
        Ok(()) => 0,
        Err(e) => {
            say(&format!("ERROR {}", e.replace('\n', " ")));
            1
        }
    }
}

/// With the store, on the boot manager partition.
fn with_store<T>(sys: &dyn Sys, work: impl FnOnce(Mover) -> R<T>) -> R<T> {
    let mut h = Helper::new(sys, Path::new("/"), &Path::new(RUN).join("store"));
    let (at, _) = h.bm()?;
    let m = Mover { sys, store: at.join("splashos"), mount: Path::new(RUN).join("volume"), progress: Box::new(|_| ()), fuse: None };
    let out = work(m);
    h.finish();
    out
}

fn apply(sys: &dyn Sys, request: &str) -> R<()> {
    let (disk, plan) = agreed(&super::scan(sys)?, request)?;
    if disk.parts.iter().any(|p| matches!(p, Part::Volume(v) if !plan.restart && !v.mounts.is_empty() && plan.places.iter().any(|w| w.path == v.path))) {
        return Err("The partition is in use".into());
    }
    // (nothing else would ever do it)
    if plan.restart && !sys.run("systemctl", &["is-enabled", "-q", "splash-disks.service"]).ok {
        return Err("SplashOS uses this partition, and splash-disks.service, which changes it at the start, is not enabled".into());
    }
    with_store(sys, |mut m| {
        let mut j = m.journal(&disk.device, disk.size, &plan)?;
        m.write(&j)?;
        if plan.restart {
            tell(SCHEDULED, &names(&disk, &plan));
            say("SCHEDULED");
            return Ok(());
        }
        let _awake = inhibit();
        let mut last = 0;
        m.progress = Box::new(move |p| {
            let now = (p * 100.0) as i32;
            if now != last {
                last = now;
                say(&format!("PROGRESS {now}"));
            }
        });
        m.run(&mut j).map_err(|s| match s {
            Stop::Failed(e) => e,
            Stop::Halfway(e) => format!("It is not done: {e}. Do not use the partition, and restart the computer: it goes on then"),
        })?;
        say("DONE");
        Ok(())
    })
}

/// The volumes it is about.
fn names(disk: &Disk, plan: &Plan) -> String {
    disk.volumes().filter(|v| plan.places.iter().any(|p| p.path == v.path)).map(|v| v.title() + "\n").collect()
}

fn cancel(sys: &dyn Sys) -> R<()> {
    with_store(sys, |m| match m.load() {
        Some(j) if j.started() => Err("It has started already".into()),
        _ => {
            m.forget();
            let _ = std::fs::remove_file(SCHEDULED);
            Ok(())
        }
    })
}

/// Is there something for the start? Almost never: only looking writes
/// nothing to the partition the computer starts from.
fn anything(sys: &dyn Sys) -> bool {
    // disks can take a moment, and missing a half moved volume is not an option
    let device = (0..10).find_map(|i| {
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        sys.run("udevadm", &["settle", "--timeout=30"]);
        Helper::new(sys, Path::new("/"), Path::new("/")).bm_device().ok()
    });
    let Some(device) = device else { return false };
    let at = Path::new(RUN).join("look");
    let _ = std::fs::create_dir_all(&at);
    let dir = at.to_string_lossy();
    if !sys.run("mount", &["-o", "ro", &device, &dir]).ok {
        return false;
    }
    let found = [JOURNAL, RESULT_FILE].iter().any(|f| at.join("splashos").join(f).exists());
    sys.run("umount", &[&dir]);
    let _ = std::fs::remove_dir(&at);
    found
}

fn screen(text: &str) {
    if let Ok(mut t) = File::options().write(true).open("/dev/tty1") {
        let _ = t.write_all(text.as_bytes());
    }
}

/// Before /var is mounted. When something was done the computer starts again,
/// so that nothing remembers the old places.
fn boot(sys: &dyn Sys) -> R<()> {
    if !anything(sys) {
        return Ok(());
    }
    let again = with_store(sys, |mut m| {
        let result = m.store.join(RESULT_FILE);
        if let Ok(text) = std::fs::read_to_string(&result) {
            tell(RESULT, &text);
            let _ = std::fs::remove_file(&result);
        }
        let Some(mut j) = m.load() else {
            // one that cannot be read was not begun
            m.forget();
            return Ok(false);
        };
        let disk = (0..20).find_map(|i| {
            std::thread::sleep(std::time::Duration::from_millis(if i == 0 { 0 } else { 500 }));
            find(sys, &j)
        });
        let Some(disk) = disk else {
            tell(RESULT, "The disk whose partitions are being moved is not there. Connect it and restart the computer");
            return Ok(false);
        };
        j.disk = disk;
        screen("\x1b[2J\x1b[3;3HSplashOS is changing the partitions of this computer.\x1b[4;3HThis can take long. Do not switch it off.");
        m.progress = Box::new(|p| screen(&format!("\x1b[6;3H{:3.0} % ", p * 100.0)));
        let out = m.run(&mut j);
        let text = match &out {
            Ok(()) => "ok".to_string(),
            Err(Stop::Failed(e) | Stop::Halfway(e)) => e.clone(),
        };
        if let Err(Stop::Halfway(e)) = &out {
            // starting again would only bring us here again
            tell(RESULT, &format!("{e}. It goes on at the next start"));
            return Ok(false);
        }
        let mut f = File::create(&result).map_err(|e| e.to_string())?;
        f.write_all(text.as_bytes()).and_then(|()| f.sync_all()).map_err(|e| e.to_string())?;
        Ok(true)
    })?;
    if again {
        screen("\x1b[2J");
        sys.run("sync", &[]);
        sys.run("systemctl", &["--force", "reboot"]);
        // /var must not be mounted any more
        loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "mover_tests.rs"]
mod tests;
