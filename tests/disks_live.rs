//! The Disks page's steps against the real udisks, on a disk image of its
//! own (a loop device). Who makes the image may change it, without a password:
//!
//! ```sh
//! cargo test --offline --test disks_live --no-run     # then:
//! target/debug/.../disks_live-... --ignored --nocapture --test-threads=1
//! ```

use gtk::glib;
use splash_settings::disks::{real, run, scan, Call, Disk, Part, Step, Volume};
use splash_settings::sys::{RealSys, Sys};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

struct Image {
    file: PathBuf,
    device: String,
}

impl Drop for Image {
    fn drop(&mut self) {
        let sys = RealSys::default();
        for v in find(&self.file).iter().flat_map(Disk::volumes) {
            for _ in &v.mounts {
                sys.run("udisksctl", &["unmount", "-b", &v.device]);
            }
        }
        println!("{:?}", sys.run("udisksctl", &["loop-delete", "-b", &self.device]));
        let _ = std::fs::remove_file(&self.file);
    }
}

fn find(file: &Path) -> Option<Disk> {
    let name = file.file_name().unwrap().to_str().unwrap();
    scan(&RealSys::default()).unwrap().into_iter().find(|d| d.image && d.name == name)
}

fn go(what: &str, steps: Result<Vec<Step>, String>) -> Result<Vec<glib::Variant>, String> {
    let got: Rc<RefCell<Option<Result<Vec<glib::Variant>, String>>>> = Rc::default();
    let (g, what) = (got.clone(), what.to_string());
    let call: Call = Rc::new(move |s, done| {
        let said = format!("{what}: {}", s.method);
        real()(s, Box::new(move |r| {
            println!("{said}: {r:?}");
            done(r);
        }));
    });
    run(call, steps?, Box::new(move |r| {
        g.replace(Some(r));
    }));
    while got.borrow().is_none() {
        glib::MainContext::default().iteration(true);
    }
    got.take().unwrap()
}

fn image(name: &str) -> Image {
    let file = std::env::temp_dir().join(format!("splash-{name}-live-{}.img", std::process::id()));
    std::fs::File::create(&file).unwrap().set_len(1 << 30).unwrap();
    let out = RealSys::patient().run("udisksctl", &["loop-setup", "-f", file.to_str().unwrap()]);
    let device = out.stdout.trim().trim_end_matches('.').rsplit(' ').next().unwrap_or("").to_string();
    assert!(out.ok && device.starts_with("/dev/loop"), "{out:?}");
    Image { file, device }
}

#[test]
#[ignore = "needs udisks"]
fn other_sizes_ext4() {
    other_sizes("ext4", false);
}

#[test]
#[ignore = "needs udisks"]
fn other_sizes_ext4_mbr() {
    other_sizes("ext4", true);
}

#[test]
#[ignore = "needs udisks"]
fn other_sizes_btrfs() {
    other_sizes("btrfs", false);
}

/// Smaller and larger, with files on it.
fn other_sizes(fs: &str, removable: bool) {
    const M: u64 = 1 << 20;
    let image = image(&format!("{fs}-{removable}"));
    let look = || find(&image.file).expect("the image");
    let vol = || look().volumes().next().unwrap().clone();
    go("erase", Disk { removable, ..look() }.erase(fs, "sizes")).unwrap();
    go("mount", vol().mount()).unwrap();
    // 150 MB that can be checked
    let data: Vec<u8> = (0..150 * M).map(|i| (i ^ (i >> 9)) as u8).collect();
    std::fs::write(Path::new(&vol().mounts[0]).join("data"), &data).unwrap();
    // SAFETY: sync has no preconditions
    unsafe { libc::sync() };
    let whole = |v: &Volume| {
        assert!(std::fs::read(Path::new(&v.mounts[0]).join("data")).unwrap() == data, "the file is damaged");
        // the file system fills the partition
        let out = RealSys::default().run("df", &["-B1", "--output=size", &v.mounts[0]]);
        let has: u64 = out.stdout.lines().last().unwrap().trim().parse().unwrap();
        println!("{fs}: partition {} file system {has}", v.size);
        assert!(has <= v.size && has > v.size / 10 * 8, "{has} of {}", v.size);
    };
    let full = vol().size;
    for (what, mounted, size) in [("smaller", true, 600 * M), ("larger", true, 800 * M), ("all", true, 0), ("smaller", false, 500 * M), ("larger", false, 700 * M), ("all", false, 0), ("smallest", true, 1)] {
        if !mounted {
            go("unmount", vol().unmount()).unwrap();
        }
        let (min, max) = vol().sizes().unwrap();
        let size = match size {
            0 => max,
            1 => min,
            s => s,
        };
        go(what, vol().resize(size)).unwrap();
        let v = vol();
        assert_eq!((v.size, v.mounts.is_empty()), (size, !mounted), "{fs} {what}");
        if !mounted {
            go("mount", v.mount()).unwrap();
        }
        whole(&vol());
    }
    assert!(vol().size < full);
    // more on it than would fit: refused, and all is as it was
    go("all", vol().resize(vol().sizes().unwrap().1)).unwrap();
    go("unmount", vol().unmount()).unwrap();
    let before = vol().size;
    // (with splash-disks it is known how full it is, and the smallest size is one that fits)
    if vol().used.is_none() {
        assert!(go("too small", vol().resize(vol().sizes().unwrap().0.max(100 * M))).is_err() || fs == "btrfs");
        assert_eq!((vol().size, vol().mounts.len()), (before, 0));
    }
    go("mount", vol().mount()).unwrap();
    whole(&vol());
    // room for another one, and that one is in the way
    go("smaller", vol().resize(500 * M)).unwrap();
    let Some(Part::Free { offset, size }) = look().parts.last().cloned() else { panic!("no room: {:?}", look().parts) };
    go("create", look().create(offset, size, "ext4", "two")).unwrap();
    assert!(vol().sizes().unwrap().1 == vol().size && vol().resize(600 * M).is_err());
    whole(&vol());
    go("unmount", vol().unmount()).unwrap();
    if fs != "btrfs" {
        let good = go("check", vol().check()).unwrap();
        assert_eq!(good[0].get::<(bool,)>(), Some((true,)));
    }
}

#[test]
#[ignore = "needs udisks"]
fn a_disk_from_start_to_end() {
    let image = image("disks");
    let file = image.file.clone();

    let look = || find(&file).expect("the image");
    let volumes = || look().volumes().cloned().collect::<Vec<Volume>>();
    let vol = || volumes()[0].clone();
    let free = || look().parts.iter().filter_map(|p| if let Part::Free { offset, size } = p { Some((*offset, *size)) } else { None }).collect::<Vec<_>>();
    let read = |v: &Volume, f: &str| std::fs::read_to_string(Path::new(&v.mounts[0]).join(f)).unwrap();
    assert!(look().parts.is_empty());

    go("erase", look().erase("vfat", "STICK")).unwrap();
    let v = vol();
    assert_eq!((look().table.as_str(), volumes().len(), v.fs.as_str(), v.label.as_str(), v.offset), ("dos", 1, "vfat", "STICK", 1 << 20));
    assert!(v.size > (1 << 30) - (4 << 20) && free().is_empty() && look().same(&look()), "all of it: {}", v.size);

    go("mount", v.mount()).unwrap();
    assert!(vol().used.is_some() && vol().locked.is_none(), "{:?}", vol());
    std::fs::write(Path::new(&vol().mounts[0]).join("a"), "hi").unwrap();
    go("rename", vol().rename("OTHER")).unwrap();
    assert_eq!((vol().label.as_str(), read(&vol(), "a").as_str()), ("OTHER", "hi"), "mounted again, nothing lost");
    let checked = go("check", vol().check()).unwrap();
    assert_eq!(checked.iter().find_map(|r| r.get::<(bool,)>()), Some((true,)));

    // in use: nothing happens to it
    let used = std::fs::File::open(Path::new(&vol().mounts[0]).join("a")).unwrap();
    assert!(go("in use", vol().format("ext4", "")).is_err());
    assert!(go("in use", look().erase("ext4", "")).is_err());
    assert_eq!((vol().fs.as_str(), read(&vol(), "a").as_str()), ("vfat", "hi"));
    drop(used);

    go("format", vol().format("ext4", "Linux é")).unwrap();
    assert_eq!((vol().fs.as_str(), vol().label.as_str()), ("ext4", "Linux é"));
    go("repair", vol().repair()).unwrap();
    go("delete", vol().delete()).unwrap();
    assert!(volumes().is_empty() && free().len() == 1);

    // as a disk in the computer: GPT
    let inside = Disk { removable: false, ..look() };
    go("erase", inside.erase("btrfs", "B")).unwrap();
    assert_eq!((look().table.as_str(), vol().fs.as_str()), ("gpt", "btrfs"));
    go("delete", vol().delete()).unwrap();
    let (at, _) = free()[0];
    go("create", look().create(at, 200 << 20, "ext4", "one")).unwrap();
    let (at, size) = *free().last().unwrap();
    go("create", look().create(at, size, "vfat", "TWO")).unwrap();
    let all = volumes();
    assert_eq!(all.iter().map(|v| (v.label.as_str(), v.size)).collect::<Vec<_>>(), [("one", 200 << 20), ("TWO", size)]);
    assert!(free().is_empty(), "{:?}", look().parts);
}
