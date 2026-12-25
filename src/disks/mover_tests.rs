use super::*;
use crate::disks::arrange::Op;
use crate::disks::MIB;

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A disk in a file: 64 MB with partitions at 1 (4 MB), 10 (20 MB), 40 (8 MB).
fn disk(name: &str) -> (Dir, String, Vec<u8>) {
    let dir = Dir(std::env::temp_dir().join(format!("splash-mover-{name}-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let file = dir.0.join("disk").to_str().unwrap().to_string();
    let f = File::create(&file).unwrap();
    f.set_len(64 * MIB).unwrap();
    let out = RealSys::default().run_input("sfdisk", &[&file], "label: gpt\nstart=1MiB, size=4MiB, name=one\nstart=10MiB, size=20MiB, name=two, uuid=01234567-89AB-CDEF-0123-456789ABCDEF, attrs=\"GUID:63\"\nstart=40MiB, size=8MiB\n");
    assert!(out.ok, "{out:?}");
    let data: Vec<u8> = (0..20 * MIB as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    let f = File::options().write(true).open(&file).unwrap();
    f.write_all_at(&data, 10 * MIB).unwrap();
    f.write_all_at(&vec![1; 4 * MIB as usize], MIB).unwrap();
    f.write_all_at(&vec![3; 8 * MIB as usize], 40 * MIB).unwrap();
    (dir, file, data)
}

fn mover<'a>(sys: &'a RealSys, dir: &Dir) -> Mover<'a> {
    Mover { sys, store: dir.0.clone(), mount: dir.0.join("m"), progress: Box::new(|_| ()), fuse: None }
}

fn plan(to: u64) -> Plan {
    let ops = vec![Op::Copy { n: 2, from: 10 * MIB, to, size: 20 * MIB }, Op::Table { n: 2, offset: to, size: 20 * MIB }];
    Plan { places: vec![], ops, restart: false, copies: 20 * MIB }
}

fn at(file: &str, offset: u64, len: u64) -> Vec<u8> {
    let mut b = vec![0; len as usize];
    File::open(file).unwrap().read_exact_at(&mut b, offset).unwrap();
    b
}

/// The others are as they were.
fn others(file: &str) {
    assert!(at(file, MIB, 4 * MIB).iter().all(|b| *b == 1) && at(file, 40 * MIB, 8 * MIB).iter().all(|b| *b == 3));
}

#[test]
fn moves_over_itself_with_a_power_cut_anywhere() {
    let sys = RealSys::default();
    // over itself both ways, by little and by much
    for to in [5 * MIB, 9 * MIB, 13 * MIB, 20 * MIB] {
        for cut in [1, 2, 3, 5, 8, 13] {
            let (dir, file, data) = disk(&format!("cut-{to}-{cut}"));
            let mut m = mover(&sys, &dir);
            let mut j = m.journal(&file, 64 * MIB, &plan(to)).unwrap();
            m.write(&j).unwrap();
            assert!(m.write(&j).is_err(), "one at a time");
            let mut cuts = 0;
            loop {
                // every start gets as far as this, or to the end
                m.fuse = Some(cut + cuts);
                match m.run(&mut j) {
                    Ok(()) => break,
                    Err(Stop::Halfway(_)) => j = m.load().expect("the journal"),
                    Err(e) => panic!("{e:?}"),
                }
                cuts += 1;
                assert!(cuts < 100, "it goes on");
            }
            assert!(at(&file, to, 20 * MIB) == data, "to {to}, cut after {cut}");
            others(&file);
            assert_eq!(Table::read(&sys, &file).unwrap().get(2).unwrap(), (to, 20 * MIB));
            assert!(m.load().is_none());
            // its name and all else stay
            let dump = sys.run("sfdisk", &["-d", &file]).stdout;
            assert!(dump.contains("uuid=01234567-89AB-CDEF-0123-456789ABCDEF") && dump.contains("name=\"two\"") && dump.contains("GUID:63"), "{dump}");
        }
    }
}

#[test]
fn goes_back_when_the_disk_fails() {
    let sys = RealSys::default();
    for to in [7 * MIB, 18 * MIB] {
        let (dir, file, data) = disk(&format!("back-{to}"));
        let mut m = mover(&sys, &dir);
        let mut j = m.journal(&file, 64 * MIB, &plan(to)).unwrap();
        m.write(&j).unwrap();
        m.fuse = Some(2);
        assert!(matches!(m.run(&mut j), Err(Stop::Halfway(_))));
        let mut j = m.load().unwrap();
        j.back = Some("bad".into());
        m.fuse = None;
        assert_eq!(m.run(&mut j), Err(Stop::Failed("bad".into())));
        assert!(at(&file, 10 * MIB, 20 * MIB) == data);
        others(&file);
        assert_eq!(Table::read(&sys, &file).unwrap().get(2).unwrap().0, 10 * MIB);
        assert!(m.load().is_none());
    }
}

#[test]
fn never_over_another_one() {
    let sys = RealSys::default();
    let (dir, file, data) = disk("other");
    let mut m = mover(&sys, &dir);
    for to in [4 * MIB, 21 * MIB, 39 * MIB] {
        let mut j = m.journal(&file, 64 * MIB, &plan(to)).unwrap();
        m.write(&j).unwrap();
        assert!(matches!(m.run(&mut j), Err(Stop::Failed(_))));
        assert!(m.load().is_none() && at(&file, 10 * MIB, 20 * MIB) == data);
        others(&file);
    }
    // another table than when it was planned
    let mut j = m.journal(&file, 64 * MIB, &plan(12 * MIB)).unwrap();
    j.before[0].2 += MIB;
    assert_eq!(m.run(&mut j), Err(Stop::Failed("The disk has changed".into())));
}

#[test]
fn the_journal_is_read_as_written() {
    let ops = vec![Op::Check { n: 1 }, Op::Fs { n: 1, size: 5 }, Op::Table { n: 1, offset: 2, size: 3 }, Op::Copy { n: 1, from: u64::MAX, to: 2, size: 3 }, Op::Start { n: 9 }];
    let j = Journal { disk: "/dev/sda".into(), id: "x".into(), size: 7, before: vec![(1, 2, 3)], ops, at: 3, done: 9, back: Some("e".into()) };
    assert_eq!(Journal::from_json(&j.to_json().to_string()), Some(j));
    assert_eq!(Journal::from_json("{\"disk\":\"/dev/sda\"}"), None);
    assert_eq!((partition("/dev/sda", 2), partition("/dev/nvme0n1", 2)), ("/dev/sda2".into(), "/dev/nvme0n1p2".into()));
}

#[test]
fn how_full_without_mounting() {
    let sys = RealSys::default();
    let dir = Dir(std::env::temp_dir().join(format!("splash-usage-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    for (tool, args) in [("mkfs.ext4", vec!["-q", "-b", "4096"]), ("mkfs.vfat", vec!["-F", "32"]), ("mkfs.btrfs", vec!["-q"])] {
        let file = dir.0.join(tool);
        File::create(&file).unwrap().set_len(300 * MIB).unwrap();
        let out = sys.run(tool, &args.into_iter().chain([file.to_str().unwrap()]).collect::<Vec<_>>());
        assert!(out.ok, "{out:?}");
        let (used, left) = superblock::usage(&mut File::open(&file).unwrap()).expect(tool);
        println!("{tool} {used} {left}");
        assert!(used < 60 * MIB && left > 220 * MIB && used + left <= 300 * MIB, "{tool} {used} {left}");
    }
    assert_eq!(superblock::usage(&mut std::io::Cursor::new(vec![0; 70000])), None);
    assert_eq!(superblock::usage(&mut std::io::Cursor::new(vec![0; 10])), None);
}
