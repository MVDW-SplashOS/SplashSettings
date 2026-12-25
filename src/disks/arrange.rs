//! Another arrangement of the partitions of a disk: which places are allowed,
//! and what has to be done for them, in which order. disks/mover.rs does it.

use super::*;
use serde_json::json;

/// Where a partition is, or should be.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub path: String,
    pub offset: u64,
    pub size: u64,
}

impl Place {
    pub fn end(&self) -> u64 {
        self.offset + self.size
    }
}

/// What can be done with the place of a volume.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edit {
    /// it can start elsewhere
    pub moves: bool,
    /// the smallest and the largest it can be; the same when it cannot be resized
    pub min: u64,
    pub max: u64,
    /// SplashOS is using it: only before it starts
    pub in_use: bool,
}

/// One thing to do; each can be done again when it was cut off.
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// look for errors, repair what is safe to repair
    Check { n: u32 },
    /// the size of the file system; 0: all of its partition
    Fs { n: u32, size: u64 },
    /// the entry in the partition table
    Table { n: u32, offset: u64, size: u64 },
    Copy { n: u32, from: u64, to: u64, size: u64 },
    /// where it starts, for file systems that say so themselves
    Start { n: u32 },
}

impl Op {
    pub fn number(&self) -> u32 {
        match self {
            Op::Check { n } | Op::Fs { n, .. } | Op::Table { n, .. } | Op::Copy { n, .. } | Op::Start { n } => *n,
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Op::Check { n } => json!(["check", n]),
            Op::Fs { n, size } => json!(["fs", n, size]),
            Op::Table { n, offset, size } => json!(["table", n, offset, size]),
            Op::Copy { n, from, to, size } => json!(["copy", n, from, to, size]),
            Op::Start { n } => json!(["start", n]),
        }
    }

    pub fn from_json(v: &Value) -> Option<Op> {
        let a = v.as_array()?;
        let num = |i: usize| a.get(i).and_then(Value::as_u64);
        let n = num(1)? as u32;
        Some(match a.first()?.as_str()? {
            "check" => Op::Check { n },
            "fs" => Op::Fs { n, size: num(2)? },
            "table" => Op::Table { n, offset: num(2)?, size: num(3)? },
            "copy" => Op::Copy { n, from: num(2)?, to: num(3)?, size: num(4)? },
            "start" => Op::Start { n },
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub places: Vec<Place>,
    pub ops: Vec<Op>,
    /// only at the next start: SplashOS is using one of them
    pub restart: bool,
    /// bytes that are moved
    pub copies: u64,
}

impl Volume {
    /// None: it stays as it is.
    pub fn edit(&self) -> Option<Edit> {
        let in_use = matches!(self.role, Some(Role::Data | Role::Logs)) && self.locked == Some(RUNNING) && !self.mounts.is_empty();
        if self.locked.is_some() && !in_use {
            return None;
        }
        // growing where it is needs nothing but udisks
        let (moves, resizes) = (self.movable, self.resizable && (self.movable || !in_use));
        let (min, max) = match () {
            _ if !resizes => (self.size, self.size),
            _ if self.movable => (self.least(), u64::MAX),
            // udisks does that, as far as there is room behind it
            _ => self.sizes().unwrap_or((self.size, self.size)),
        };
        (moves || resizes).then_some(Edit { moves, min, max, in_use })
    }

    pub fn place(&self) -> Place {
        Place { path: self.path.clone(), offset: self.offset, size: self.size }
    }
}

impl Disk {
    /// The room for partitions.
    pub fn span(&self) -> (u64, u64) {
        (MIB, limit(self))
    }

    /// The ones that are next to each other, in their order.
    pub fn places(&self) -> Vec<Place> {
        self.volumes().filter(|v| v.partition && !v.contained).map(Volume::place).collect()
    }

    /// What is to be done for `wanted`: places for some of its volumes, the
    /// others stay where they are.
    pub fn arrange(&self, wanted: &[Place]) -> R<Plan> {
        let now = self.places();
        let mut then = now.clone();
        let mut changes: Vec<(&Volume, Place)> = vec![];
        for w in wanted {
            let i = now.iter().position(|p| p.path == w.path).ok_or("The volume is gone")?;
            if now[i] == *w {
                continue;
            }
            let v = self.volumes().find(|v| v.path == w.path).ok_or("The volume is gone")?;
            let title = v.title();
            let edit = v.edit().ok_or_else(|| format!("“{title}” cannot be changed"))?;
            if w.size < edit.min || w.size > edit.max {
                return Err(format!("“{title}” cannot get this size"));
            }
            if w.offset != v.offset && !edit.moves {
                return Err(format!("“{title}” cannot be moved"));
            }
            if (w.offset != v.offset && w.offset % MIB != 0) || (w.size != v.size && w.end() % MIB != 0 && w.size % MIB != 0) || (w.offset != v.offset && w.offset.abs_diff(v.offset) < MIN_FREE) {
                return Err(format!("“{title}” cannot be there"));
            }
            if changes.iter().any(|c| c.1.path == w.path) {
                return Err("A volume is there twice".into());
            }
            then[i] = w.clone();
            changes.push((v, w.clone()));
        }
        let (first, last) = self.span();
        for (i, p) in then.iter().enumerate() {
            let changed = |i: usize| then[i] != now[i];
            // (what other tools made may be odd: that is only asked of what changes)
            let after = i == 0 || !(changed(i) || changed(i - 1)) || p.offset >= then[i - 1].end();
            if !after || (changed(i) && (p.offset < first.min(now[i].offset) || p.end() > last.max(now[i].end()))) {
                return Err("There is no room for it".into());
            }
        }

        let mut ops = vec![];
        for (v, w) in changes.iter().filter(|(v, w)| w.size < v.size) {
            ops.extend([Op::Check { n: v.number }, Op::Fs { n: v.number, size: w.size - MARGIN }, Op::Table { n: v.number, offset: v.offset, size: w.size }]);
        }
        // They keep their order, so one that goes to the front only has to wait
        // for those before it, and one that goes to the back for those behind it.
        let mut moves: Vec<_> = changes.iter().filter(|(v, w)| w.offset != v.offset).collect();
        moves.sort_by_key(|(v, w)| if w.offset < v.offset { (0, v.offset) } else { (1, u64::MAX - v.offset) });
        let mut copies = 0;
        for (v, w) in moves {
            let size = v.size.min(w.size);
            copies += size;
            ops.extend([Op::Copy { n: v.number, from: v.offset, to: w.offset, size }, Op::Table { n: v.number, offset: w.offset, size }]);
            ops.extend(matches!(v.fs.as_str(), "vfat" | "ntfs").then_some(Op::Start { n: v.number }));
        }
        for (v, w) in &changes {
            if w.size > v.size {
                ops.extend([Op::Table { n: v.number, offset: w.offset, size: w.size }, Op::Check { n: v.number }]);
            }
            if w.size != v.size {
                ops.push(Op::Fs { n: v.number, size: 0 });
            }
        }
        if ops.is_empty() {
            return Err("Nothing is different".into());
        }
        let restart = changes.iter().any(|(v, _)| v.edit().is_some_and(|e| e.in_use));
        Ok(Plan { places: changes.into_iter().map(|c| c.1).collect(), ops, restart, copies })
    }

    /// The steps for `wanted`. One volume that only gets another size where it
    /// is needs no more than udisks: a stick then asks for no password, and
    /// the files and apps can grow while they are used.
    pub fn rearrange(&self, wanted: &[Place]) -> R<Vec<Step>> {
        if let [w] = wanted {
            let v = self.volumes().find(|v| v.path == w.path).ok_or("The volume is gone")?;
            if w.offset == v.offset && v.sizes().is_some_and(|(min, max)| (min..=max).contains(&w.size)) {
                return v.resize(w.size);
            }
        }
        let plan = self.arrange(wanted)?;
        let touched: Vec<&Volume> = self.volumes().filter(|v| !plan.restart && plan.places.iter().any(|p| p.path == v.path)).collect();
        let mut steps: Vec<Step> = touched.iter().flat_map(|v| v.unmount_steps()).collect();
        steps.push(Step::new(&self.path, ARRANGE, [self.request(&plan.places).to_string().to_variant()]));
        steps.extend(touched.iter().filter_map(|v| v.back()));
        Ok(steps)
    }

    /// What the helper is told: how the disk was when somebody agreed to it,
    /// and the new places.
    pub fn request(&self, wanted: &[Place]) -> Value {
        let list = |all: &[Place]| all.iter().map(|p| json!([p.path, p.offset, p.size])).collect::<Vec<_>>();
        json!({ "disk": self.path, "size": self.size, "now": list(&self.places()), "then": list(wanted) })
    }
}

/// The other end of [`Disk::request`].
pub fn agreed(disks: &[Disk], request: &str) -> R<(Disk, Plan)> {
    let v: Value = serde_json::from_str(request).map_err(|_| "This is not a plan")?;
    let list = |key: &str| -> Option<Vec<Place>> {
        v[key].as_array()?.iter().map(|p| Some(Place { path: p[0].as_str()?.into(), offset: p[1].as_u64()?, size: p[2].as_u64()? })).collect()
    };
    let (now, then) = list("now").zip(list("then")).ok_or("This is not a plan")?;
    let disk = disks.iter().find(|d| v["disk"].as_str() == Some(&d.path) && v["size"].as_u64() == Some(d.size) && d.places() == now);
    let disk = disk.ok_or("The disk has changed. Look at it again before you try")?;
    Ok((disk.clone(), disk.arrange(&then)?))
}
