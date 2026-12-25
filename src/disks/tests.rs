use super::fixture::{computer, Computer, CMDLINE, DF, STICK};
use super::*;
use crate::sys::{FakeSys, Out};
use serde_json::json;

fn look(c: &Computer) -> Vec<Disk> {
    let f = FakeSys::new();
    f.command("resize2fs").command("btrfs").on("busctl", Out::ok(&c.json())).on("df", Out { ok: false, stdout: DF.into(), stderr: "one is gone".into() }).file("/proc/cmdline", CMDLINE);
    scan(&f).unwrap()
}

fn disk(c: &Computer, dev: &str) -> Disk {
    look(c).into_iter().find(|d| d.device == format!("/dev/{dev}")).unwrap_or_else(|| panic!("no {dev}"))
}

fn vol(d: &Disk, dev: &str) -> Volume {
    d.volumes().find(|v| v.device == format!("/dev/{dev}")).unwrap_or_else(|| panic!("no {dev}")).clone()
}

fn methods(steps: &R<Vec<Step>>) -> Vec<&'static str> {
    steps.as_ref().unwrap().iter().map(|s| s.method).collect()
}

#[test]
fn what_there_is() {
    let all = look(&computer());
    let names: Vec<(&str, &str)> = all.iter().map(|d| (d.name.as_str(), d.kind)).collect();
    assert_eq!(names, [("Fast <SSD>", "NVMe"), ("New Disk", "Internal"), ("disk.img", "Disk image"), ("Kingston DataTraveler", "USB")]);
    let ssd = &all[0];
    assert_eq!(ssd.health, Some(Health { good: true, temperature: Some(37) }));
    let data = vol(ssd, "nvme0n1p4");
    assert_eq!((data.title().as_str(), data.used), ("Your Files and Apps", Some(10_000_000_000)));
    let stick = vol(&all[3], "sda1");
    assert_eq!((stick.title().as_str(), stick.mounts.as_slice()), ("My Stick", ["/run/media/me/My Stick".to_string()].as_slice()));
    assert_eq!(stick.about(), "FAT · 1.0 GB of 8.6 GB used, 7.5 GB free");
    // a file system without partitions
    assert!(matches!(&all[2].parts[..], [Part::Volume(v)] if !v.partition));
    // the space that is left
    let free: Vec<u64> = ssd.parts.iter().filter_map(|p| match p { Part::Free { size, .. } => Some(size >> 30), _ => None }).collect();
    assert_eq!(free, [0, 160], "half a GB after the first, and the end");
    assert!(matches!(all[3].parts[1], Part::Free { offset, size } if offset == MIB + (8 << 30) && offset + size == 16 << 30));
    assert!(all[1].parts.is_empty());
}

#[test]
fn how_full() {
    const GB: u64 = 1_000_000_000;
    let ssd = disk(&computer(), "nvme0n1");
    let data = vol(&ssd, "nvme0n1p4");
    assert_eq!((data.full(), data.almost_full()), (Some(0.1), false));
    let s = ssd.space();
    assert_eq!((s.used, s.left), (10 * GB, 90 * GB));
    // the EFI partition is mounted, and df has nothing about it
    assert_eq!((s.unknown >> 20, s.unassigned >> 30), (512 + ((8 + 30 + 200) << 10), 161), "with the half before the boot manager");
    let debian = vol(&ssd, "nvme0n1p5");
    assert_eq!((debian.full(), debian.about().as_str()), (None, "ext4 · 214.7 GB · Not mounted"));
    assert_eq!(vol(&ssd, "nvme0n1p3").about(), "ext4 · 32.2 GB", "SplashOS runs from it");
    let with = |used, left| Volume { used: Some(used), left: Some(left), ..data.clone() };
    assert!(with(95 * GB, 5 * GB).almost_full() && with(GB, 0).almost_full());
    assert!(!with(8000 * GB, 200 * GB).almost_full(), "there is plenty");
    assert_eq!(with(0, 0).full(), None);
    // more than there can be
    let two = Disk { parts: vec![Part::Volume(with(900 * GB, 900 * GB))], ..ssd };
    assert_eq!(two.space(), Space { used: data.size, ..Space::default() });
    assert_eq!(disk(&computer(), "sdb").space(), Space::default());
}

#[test]
fn no_answer() {
    let f = FakeSys::new();
    f.on("busctl", Out::fail("x"));
    assert!(scan(&f).is_err());
    let f = FakeSys::new();
    f.on("busctl", Out::ok("{}"));
    assert!(scan(&f).is_err());
}

#[test]
fn what_splashos_needs_is_locked() {
    let ssd = disk(&computer(), "nvme0n1");
    let locked: Vec<bool> = ssd.volumes().map(|v| v.locked.is_some()).collect();
    assert_eq!(locked, [true, true, true, true, false], "all but Debian");
    assert!(ssd.erase("ext4", "").is_err() && ssd.eject().is_err());
    for v in ssd.volumes().filter(|v| v.locked.is_some()) {
        for steps in [v.format("ext4", ""), v.delete(), v.unmount(), v.mount(), v.rename("x"), v.check(), v.repair()] {
            assert!(steps.unwrap_err().contains("protected"));
        }
        assert!(!v.can_check());
    }
    assert_eq!(methods(&vol(&ssd, "nvme0n1p5").delete()), ["Partition.Delete"]);

    // whichever way the kernel is told, and also when only the root tells
    for arg in ["root=/dev/sda1", "quiet root=LABEL=stick", "root=PARTUUID=AB-1"] {
        let mut c = computer();
        c.block("sda1", 8 << 30, STICK, &[("IdLabel", json!("stick"))]);
        c.set("block_devices/sda1", "Partition", &[("UUID", json!("ab-1"))]);
        c.mounts("sda1", &[]);
        let f = FakeSys::new();
        f.on("busctl", Out::ok(&c.json())).file("/proc/cmdline", arg);
        let d = scan(&f).unwrap().into_iter().find(|d| d.device == "/dev/sda").unwrap();
        assert!(d.locked.is_some() && vol(&d, "sda1").locked.is_some(), "{arg}");
    }
}

#[test]
fn what_else_is_locked() {
    // the system in an encrypted partition, swap, a member of a set
    let locked = |change: &dyn Fn(&mut Computer)| {
        let mut c = computer();
        change(&mut c);
        let d = disk(&c, "sda");
        assert_eq!(d.locked.is_some(), vol(&d, "sda1").locked.is_some());
        d.locked.is_some()
    };
    assert!(!locked(&|_| {}));
    let inside = |mount: &'static str| {
        move |c: &mut Computer| {
            c.block("dm-0", 1 << 30, "", &[("CryptoBackingDevice", json!(format!("{}sda1", fixture::B)))]);
            c.set("block_devices/dm-0", "Filesystem", &[]);
            c.mounts("dm-0", &[mount]);
        }
    };
    assert!(locked(&inside("/home")) && !locked(&inside("/run/media/me/x")));
    // an unlocked one is locked again before it goes
    let mut c = computer();
    c.mounts("sda1", &[]);
    inside("/run/media/me/x")(&mut c);
    let format = vol(&disk(&c, "sda"), "sda1").format("ext4", "").unwrap();
    assert_eq!(format.iter().map(|s| (s.method, s.path.rsplit('/').next().unwrap())).collect::<Vec<_>>(), [("Filesystem.Unmount", "dm-0"), ("Encrypted.Lock", "sda1"), ("Block.Format", "sda1")]);
    assert!(locked(&|c| c.mounts("sda1", &["/run/media/me/x", "/srv"])));
    assert!(locked(&|c| c.mounts("sda1", &["/run/mediaserver"])));
    assert!(locked(&|c| c.set("block_devices/sda1", "Swapspace", &[("Active", json!(true))])));
    assert!(locked(&|c| c.set("block_devices/sda1", "Block", &[("IdUsage", json!("raid"))])));
    assert!(locked(&|c| {
        c.set("block_devices/sda", "Block", &[("ReadOnly", json!(true))]);
    }));
}

#[test]
fn extended_partitions() {
    let mut c = computer();
    c.part("sda", "sda2", STICK, (9 << 30, 4 << 30), ("", ""), &[]);
    c.set("block_devices/sda2", "Partition", &[("IsContainer", json!(true))]);
    c.part("sda", "sda5", STICK, ((9 << 30) + MIB, 1 << 30), ("ext4", "in"), &["/srv"]);
    c.set("block_devices/sda5", "Partition", &[("IsContained", json!(true))]);
    let d = disk(&c, "sda");
    assert!(vol(&d, "sda2").locked.is_some(), "the box of a locked one");
    assert!(vol(&d, "sda1").locked.is_none());
    let free: Vec<u64> = d.parts.iter().filter_map(|p| match p { Part::Free { offset, .. } => Some(*offset), _ => None }).collect();
    assert_eq!(free, [MIB + (8 << 30), 13 << 30], "none inside");
    c.mounts("sda5", &[]);
    let d = disk(&c, "sda");
    assert!(vol(&d, "sda2").format("ext4", "").is_err() && vol(&d, "sda2").delete().is_ok());
    // an MBR is full with four
    for (n, at) in [(3, 13), (4, 14)] {
        c.part("sda", &format!("sda{n}"), STICK, (at << 30, 1 << 30), ("", ""), &[]);
    }
    assert!(disk(&c, "sda").parts.iter().all(|p| matches!(p, Part::Volume(_))));
}

#[test]
fn steps() {
    let c = computer();
    let (d, v) = (disk(&c, "sda"), vol(&disk(&c, "sda"), "sda1"));
    assert_eq!(methods(&v.unmount()), ["Filesystem.Unmount"]);
    assert_eq!(methods(&v.rename("NEW")), ["Filesystem.Unmount", "Filesystem.SetLabel", "Filesystem.Mount"]);
    assert_eq!(methods(&v.check()), ["Filesystem.Unmount", "Filesystem.Check", "Filesystem.Mount"]);
    assert_eq!(methods(&d.eject()), ["Filesystem.Unmount", "Drive.PowerOff"]);
    let format = v.format("ext4", "It's").unwrap();
    assert_eq!((format.len(), format[1].method, format[1].params.type_().as_str()), (2, "Block.Format", "(sa{sv})"));
    let text = format[1].params.print(false).to_string();
    assert!(text.contains("'label': <\"It's\">") && text.contains("'take-ownership': <true>"), "{text}");
    // it asks for a password, also for a stick
    assert!(!text.contains("tear-down"));
    assert!(v.format("vfat", "").unwrap()[1].params.print(false).contains("'take-ownership': <false>"));
    assert!(v.format("zfs", "").is_err());

    let erase = d.erase("vfat", "X").unwrap();
    assert_eq!(erase.iter().map(|s| s.method).collect::<Vec<_>>(), ["Filesystem.Unmount", "Block.Format", "PartitionTable.CreatePartitionAndFormat"]);
    assert!(erase[1].params.print(false).starts_with("('dos'") && erase[1].path.ends_with("/sda"));
    assert_eq!(erase[2].params.type_().as_str(), "(ttssa{sv}sa{sv})");
    assert!(disk(&c, "sdb").erase("ext4", "").unwrap()[0].params.print(false).starts_with("('gpt'"));

    let Part::Free { offset, size } = d.parts[1] else { panic!("free") };
    assert_eq!(methods(&d.create(offset, size, "ext4", "")), ["PartitionTable.CreatePartitionAndFormat"]);
    assert!(d.create(offset, size + 1, "ext4", "").is_err() && d.create(offset + 1, MIB, "ext4", "").is_err() && d.create(offset, 1, "ext4", "").is_err());
}

#[test]
fn another_stick() {
    let shown = disk(&computer(), "sda");
    let same = |change: &dyn Fn(&mut Computer)| {
        let mut c = computer();
        change(&mut c);
        disk(&c, "sda").same(&shown)
    };
    assert!(same(&|_| {}));
    assert!(same(&|c| c.mounts("sda1", &[])), "only mounted elsewhere");
    assert!(!same(&|c| c.set(STICK, "Drive", &[("Serial", json!("K2"))])));
    assert!(!same(&|c| c.set("block_devices/sda1", "Block", &[("IdUUID", json!("other"))])));
    assert!(!same(&|c| c.set("block_devices/sda1", "Partition", &[("Offset", json!(5 << 20))])));
}

#[test]
fn names_and_formats() {
    assert_eq!(label_problem("vfat", "MY STICK"), None);
    assert!(label_problem("vfat", "twelve chars").is_some() && label_problem("vfat", "a/b").is_some() && label_problem("vfat", "é").is_some());
    assert!(label_problem("ext4", "é/").is_none() && label_problem("ext4", "a\nb").is_some() && label_problem("ext4", "seventeen letters").is_some());
    let f = FakeSys::new();
    f.command("mkfs.vfat").command("mkfs.ext4");
    let fs = |size, removable| formats(&f, size, removable).iter().map(|f| f.fs).collect::<Vec<_>>();
    assert_eq!(fs(1 << 30, true), ["vfat", "ext4"]);
    assert_eq!(fs(1 << 30, false), ["ext4", "vfat"]);
    assert_eq!(fs(3 << 40, true), ["ext4"]);
}

#[test]
fn failing() {
    let mut c = computer();
    c.set("drives/SSD", "NVMe.Controller", &[("SmartCriticalWarning", json!(["temperature"]))]);
    assert!(disk(&c, "nvme0n1").health.unwrap().good);
    c.set("drives/SSD", "NVMe.Controller", &[("SmartCriticalWarning", json!(["spare"]))]);
    assert!(!disk(&c, "nvme0n1").health.unwrap().good);
    c.set("drives/New", "Drive.Ata", &[("SmartUpdated", json!(5)), ("SmartFailing", json!(true)), ("SmartTemperature", json!(300.15))]);
    assert_eq!(disk(&c, "sdb").health, Some(Health { good: false, temperature: Some(27) }));
}

#[test]
fn other_sizes() {
    const G: u64 = 1 << 30;
    let mut c = computer();
    let v = vol(&disk(&c, "nvme0n1"), "nvme0n1p5");
    let (min, max) = v.sizes().unwrap();
    assert_eq!((min, max), (36 * MIB, 361 * G - MIB), "to the end of the disk, without the copy of the table");
    assert_eq!(methods(&v.resize(max)), ["Filesystem.Repair", "Partition.Resize", "Filesystem.Resize"]);
    let steps = v.resize(100 * G).unwrap();
    assert_eq!(steps.iter().map(|s| s.method).collect::<Vec<_>>(), ["Filesystem.Repair", "Filesystem.Resize", "Partition.Resize", "Filesystem.Resize"]);
    let sizes: Vec<u64> = steps[1..].iter().map(|s| s.params.child_value(0).get().unwrap()).collect();
    assert_eq!(sizes, [100 * G - MARGIN, 100 * G, 0], "the file system is never larger than its partition");
    assert!(steps[0].must);
    for wrong in [0, min - 1, max + 1, v.size] {
        assert!(v.resize(wrong).is_err());
    }

    // mounted: not smaller than its files; grows as it is
    c.mounts("nvme0n1p5", &["/run/media/me/My Stick"]);
    let v = vol(&disk(&c, "nvme0n1"), "nvme0n1p5");
    assert!((G..3 * G).contains(&v.sizes().unwrap().0), "{:?}", v.sizes());
    assert_eq!(methods(&v.resize(max)), ["Partition.Resize", "Filesystem.Resize"]);
    let steps = v.resize(100 * G).unwrap();
    assert_eq!((steps[0].method, steps.last().unwrap().method, steps.last().unwrap().always), ("Filesystem.Unmount", "Filesystem.Mount", true));

    // the files and apps: only larger, and only with room behind it
    let data = |c: &Computer| vol(&disk(c, "nvme0n1"), "nvme0n1p4");
    assert!(data(&c).resize(150 * G).is_err() && data(&c).size_problem().unwrap().contains("no free space"));
    c.0.remove("/org/freedesktop/UDisks2/block_devices/nvme0n1p5");
    let d = data(&c);
    assert_eq!((d.sizes(), d.size_problem()), (Some((100 * G, 461 * G - MIB)), None));
    assert_eq!(methods(&d.resize(150 * G)), ["Partition.Resize", "Filesystem.Resize"], "while it is in use");
    assert!(d.resize(99 * G).is_err());
    // nothing else of the system
    for v in disk(&c, "nvme0n1").volumes().filter(|v| v.role != Some(Role::Data)) {
        assert!(v.sizes().is_none() && v.resize(v.size + G).is_err(), "{}", v.device);
    }

    // FAT cannot; btrfs only while mounted, and not one over two partitions
    assert!(vol(&disk(&c, "sda"), "sda1").size_problem().unwrap().contains("Only ext4"));
    c.part("sda", "sda1", STICK, (MIB, 8 * G), ("btrfs", "B"), &[]);
    let b = |c: &Computer| vol(&disk(c, "sda"), "sda1");
    assert_eq!(methods(&b(&c).resize(4 * G)), ["Filesystem.Mount", "Filesystem.Resize", "Partition.Resize", "Filesystem.Resize", "Filesystem.Unmount"]);
    c.part("sda", "sda2", STICK, (9 * G, G), ("btrfs", "B"), &[]);
    assert_eq!(b(&c).sizes().unwrap().1, 9 * G - MIB, "up to the next one");
    c.block("sda2", G, STICK, &[("IdUUID", json!("uuid-sda1"))]);
    assert!(b(&c).sizes().is_none());
    // without the tool
    let f = FakeSys::new();
    f.on("busctl", Out::ok(&computer().json()));
    assert!(scan(&f).unwrap().iter().flat_map(Disk::volumes).all(|v| v.sizes().is_none()));
}

#[test]
fn after_a_failure() {
    use std::{cell::RefCell, rc::Rc};
    let mut c = computer();
    c.mounts("nvme0n1p5", &["/run/media/me/x"]);
    let v = vol(&disk(&c, "nvme0n1"), "nvme0n1p5");
    let run_with = |fails: &'static str, reply: R<Variant>| {
        let (calls, out): (Rc<RefCell<Vec<&str>>>, Rc<RefCell<Option<R<Vec<Variant>>>>>) = Default::default();
        let (c, o) = (calls.clone(), out.clone());
        let call: Call = Rc::new(move |s, done| {
            c.borrow_mut().push(s.method);
            done(if s.method == fails { reply.clone() } else { Ok(().to_variant()) });
        });
        run(call, v.resize(100 << 30).unwrap(), Box::new(move |r| {
            o.replace(Some(r));
        }));
        (calls.take(), out.take().unwrap())
    };
    let (calls, out) = run_with("Filesystem.Resize", Err("too small".into()));
    assert_eq!((calls, out.unwrap_err().as_str()), (vec!["Filesystem.Unmount", "Filesystem.Repair", "Filesystem.Resize", "Filesystem.Mount"], "too small"), "the partition stays as it is");
    let (calls, out) = run_with("Filesystem.Repair", Ok((false,).to_variant()));
    assert!(calls == ["Filesystem.Unmount", "Filesystem.Repair", "Filesystem.Mount"] && out.is_err());
    let (calls, out) = run_with("Filesystem.Unmount", Err("busy".into()));
    assert!(calls == ["Filesystem.Unmount"] && out.is_err());
    assert_eq!(run_with("", Ok(().to_variant())).1.unwrap().len(), 6);
}

mod arranging {
    use super::super::arrange::{agreed, Op, Place, Plan};
    use super::*;
    use crate::panels::partmap::{dragged, room, Grip};

    const G: u64 = 1 << 30;

    /// With the helper and its tools. What it says about how full they are.
    fn able(c: &Computer) -> Vec<Disk> {
        let f = FakeSys::new();
        for tool in ["resize2fs", "btrfs", "sfdisk", "splash-disks"] {
            f.command(tool);
        }
        f.uid.set(1000);
        f.on("busctl", Out::ok(&c.json())).on("df", Out::ok(DF)).file("/proc/cmdline", CMDLINE);
        f.on("pkexec", Out::ok(&format!("/dev/nvme0n1p5 {} {}\n/dev/nvme0n1p4 1 1\n", 20 * G, 170 * G)));
        scan(&f).unwrap()
    }

    fn ssd(c: &Computer) -> Disk {
        able(c).remove(0)
    }

    fn at(d: &Disk, dev: &str, offset: u64, size: u64) -> Place {
        Place { path: vol(d, dev).path, offset, size }
    }

    /// Played on the table: at no time two are in the same place, and
    /// nothing is copied over another one.
    fn play(d: &Disk, plan: &Plan) -> Vec<(u32, u64, u64)> {
        let mut now: Vec<(u32, u64, u64)> = d.volumes().map(|v| (v.number, v.offset, v.size)).collect();
        let mut fs: Vec<(u32, u64)> = d.volumes().map(|v| (v.number, v.size)).collect();
        let free = |now: &[(u32, u64, u64)], n: u32, o: u64, s: u64| assert!(now.iter().all(|p| p.0 == n || o >= p.1 + p.2 || p.1 >= o + s), "{n} over another one: {now:?}");
        for op in &plan.ops {
            let n = op.number();
            let i = now.iter().position(|p| p.0 == n).unwrap();
            match *op {
                Op::Copy { from, to, size, .. } => {
                    assert_eq!((from, size), (now[i].1, now[i].2));
                    free(&now, n, to, size);
                }
                Op::Table { offset, size, .. } => {
                    free(&now, n, offset, size);
                    now[i] = (n, offset, size);
                }
                Op::Fs { size, .. } => fs[i].1 = if size == 0 { now[i].2 } else { size },
                _ => {}
            }
            assert!(fs[i].1 <= now[i].2, "the file system fits: {op:?}");
        }
        for (f, n) in fs.iter().zip(&now) {
            assert_eq!(f.1, n.2, "and fills its partition");
        }
        now
    }

    #[test]
    fn what_can_change() {
        let d = ssd(&computer());
        let can: Vec<_> = d.volumes().map(|v| v.edit().map(|e| (e.moves, e.min != e.max, e.in_use))).collect();
        assert_eq!(can, [None, None, None, Some((true, true, true)), Some((true, true, false))], "the files and apps, and Debian");
        let debian = vol(&d, "nvme0n1p5");
        assert_eq!((debian.used, debian.about().as_str()), (Some(20 * G), "ext4 · 21.5 GB of 214.7 GB used, 182.5 GB free · Not mounted"));
        assert!(debian.edit().unwrap().min > 22 * G, "its files have to fit");
        assert_eq!(vol(&d, "nvme0n1p4").used, Some(10_000_000_000), "df knows better");
        // FAT can be moved, not resized; and nothing without the boot manager
        let stick = able(&computer()).pop().unwrap();
        let e = vol(&stick, "sda1").edit();
        assert_eq!(e, None.or(Some(super::super::arrange::Edit { moves: true, min: 8 * G, max: 8 * G, in_use: false })));
        let mut c = computer();
        c.0.remove("/org/freedesktop/UDisks2/block_devices/nvme0n1p2");
        assert!(able(&c).iter().flat_map(Disk::volumes).all(|v| !v.movable));
    }

    #[test]
    fn room_from_the_one_in_front() {
        // Debian in front of the files and apps, as on many computers
        let mut c = computer();
        let drive = "drives/SSD";
        c.part("nvme0n1", "nvme0n1p5", drive, (39 * G, 200 * G), ("ext4", "debian"), &[]);
        c.part("nvme0n1", "nvme0n1p4", drive, (239 * G, 100 * G), ("ext4", "splashos-data"), &["/var"]);
        let d = ssd(&c);
        let wanted = [at(&d, "nvme0n1p5", 39 * G, 100 * G), at(&d, "nvme0n1p4", 139 * G, 200 * G)];
        let plan = d.arrange(&wanted).unwrap();
        assert!(plan.restart && plan.copies == 100 * G);
        let ops: Vec<String> = plan.ops.iter().map(|o| o.to_json()[0].as_str().unwrap().to_string() + &o.number().to_string()).collect();
        assert_eq!(ops, ["check5", "fs5", "table5", "copy4", "table4", "fs5", "table4", "check4", "fs4"]);
        let now = play(&d, &plan);
        assert!(now.contains(&(5, 39 * G, 100 * G)) && now.contains(&(4, 139 * G, 200 * G)));
        // nothing is unmounted for what comes at the next start
        assert_eq!(methods(&d.rearrange(&wanted)), [ARRANGE]);
        // the helper comes to the same plan, and not when the disk is another
        let request = d.request(&wanted).to_string();
        assert_eq!(agreed(&able(&c), &request).unwrap().1, plan);
        assert!(agreed(&able(&computer()), &request).is_err() && agreed(&able(&c), "{}").is_err());
    }

    #[test]
    fn any_order() {
        // four in a row, to every place that is allowed
        let mut c = computer();
        for (n, o) in [(1, 1), (2, 3), (3, 6), (4, 10)] {
            c.part("sda", &format!("sda{n}"), STICK, (o * G, 2 * G), ("ext4", &format!("v{n}")), &[]);
        }
        let d = able(&c).pop().unwrap();
        let mut played = 0;
        for a in 0..=2u64 {
            for b in 2..=6 {
                for e in 4..=9 {
                    for f in 6..=14 {
                        for sizes in [[2, 2, 2, 2], [1, 2, 3, 2], [2, 1, 1, 2], [1, 3, 1, 1]] {
                            let wanted: Vec<Place> = [a, b, e, f].iter().zip(sizes).enumerate().map(|(i, (o, s))| at(&d, &format!("sda{}", i + 1), (o * G).max(MIB), if *o == 0 { s * G - MIB } else { s * G })).collect();
                            let fits = wanted.windows(2).all(|w| w[0].end() <= w[1].offset) && wanted[3].end() <= 16 * G;
                            match d.arrange(&wanted) {
                                Ok(plan) => {
                                    assert!(fits);
                                    let now = play(&d, &plan);
                                    assert!(wanted.iter().zip(&now).all(|(w, n)| (w.offset, w.size) == (n.1, n.2)));
                                    played += 1;
                                }
                                Err(e) => assert!(!fits || e == "Nothing is different", "{e} {wanted:?}"),
                            }
                        }
                    }
                }
            }
        }
        assert!(played > 100, "{played}");
    }

    #[test]
    fn what_is_refused() {
        let d = ssd(&computer());
        let no = |dev: &str, offset: u64, size: u64| d.arrange(&[at(&d, dev, offset, size)]).unwrap_err();
        assert!(no("nvme0n1p3", 9 * G, 20 * G).contains("cannot be changed"), "the system");
        assert!(no("nvme0n1p5", 139 * G, 10 * G).contains("size"), "its files do not fit");
        assert!(no("nvme0n1p5", 138 * G, 200 * G).contains("no room"), "over the one in front");
        assert!(no("nvme0n1p5", 301 * G, 200 * G).contains("no room"), "over the end");
        assert!(no("nvme0n1p5", 139 * G + 5, 200 * G).contains("cannot be there") && no("nvme0n1p5", 139 * G + MIB, 200 * G).contains("cannot be there"));
        assert_eq!(d.arrange(&[vol(&d, "nvme0n1p5").place()]).unwrap_err(), "Nothing is different");
        let twice = at(&d, "nvme0n1p5", 200 * G, 200 * G);
        assert!(d.arrange(&[twice.clone(), twice]).is_err());
        // only another size, where it is: udisks can do that
        assert_eq!(methods(&d.rearrange(&[at(&d, "nvme0n1p5", 139 * G, 300 * G)])), ["Filesystem.Repair", "Partition.Resize", "Filesystem.Resize"]);
        // a mounted stick is unmounted for it, and mounted again
        let stick = able(&computer()).pop().unwrap();
        let steps = stick.rearrange(&[at(&stick, "sda1", 4 * G, 8 * G)]);
        assert_eq!(methods(&steps), ["Filesystem.Unmount", ARRANGE, "Filesystem.Mount"]);
        assert!(stick.arrange(&[at(&stick, "sda1", 4 * G, 8 * G)]).unwrap().ops.contains(&Op::Start { n: 1 }), "FAT says where it starts");
    }

    #[test]
    fn dragging() {
        let d = ssd(&computer());
        let all = d.places();
        let was = all[4].clone();
        let drag = |grip, by: i64| dragged(&d, &all, 4, &was, grip, by as f64 * G as f64, G as f64).unwrap();
        let end = d.span().1;
        assert_eq!(room(&d, &all, 4), (139 * G, end));
        assert_eq!(drag(Grip::End, -50), Place { size: 150 * G, ..was.clone() });
        assert_eq!(drag(Grip::End, 1000).end(), end, "to the end of the disk, not further");
        assert_eq!(drag(Grip::End, -1000).size, vol(&d, "nvme0n1p5").edit().unwrap().min, "not smaller than its files");
        assert_eq!(drag(Grip::All, 60), Place { offset: 199 * G, ..was.clone() });
        assert_eq!((drag(Grip::All, -60), drag(Grip::All, 1000).end()), (was.clone(), end));
        let p = drag(Grip::Start, 60);
        assert_eq!((p.offset, p.end()), (199 * G, was.end()));
        // everything it can be dragged to is allowed
        for grip in [Grip::Start, Grip::All, Grip::End] {
            for by in -300..300 {
                let p = drag(grip, by);
                assert!(p == was || d.arrange(&[p.clone()]).is_ok(), "{grip:?} {by} {p:?}");
            }
        }
        // the files and apps lie between two others
        let was = all[3].clone();
        assert_eq!(dragged(&d, &all, 3, &was, Grip::All, 9e9, 1.0), Some(was.clone()));
        assert!(dragged(&d, &all, 2, &all[2], Grip::All, 9e9, 1.0).is_none(), "not the system");
        let smaller = dragged(&d, &all, 3, &was, Grip::Start, 20.0 * G as f64, 1.0).unwrap();
        assert_eq!((smaller.offset, smaller.end()), (59 * G, was.end()));
    }
}
