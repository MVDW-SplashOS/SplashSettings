//! The Disks page's steps against the real udisks, on a disk image of its
//! own (a loop device). As root, or somebody types the password:
//!
//! ```sh
//! cargo test --offline --test disks_live --no-run     # then, as root:
//! target/debug/.../disks_live-... --ignored --nocapture
//! ```

use gtk::glib;
use splash_settings::disks::{real, scan, Disk, Part, Step, Volume};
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
    let mut replies = vec![];
    for s in steps? {
        let method = s.method;
        let got: Rc<RefCell<Option<Result<glib::Variant, String>>>> = Rc::default();
        let g = got.clone();
        real()(s, Box::new(move |r| {
            g.replace(Some(r));
        }));
        while got.borrow().is_none() {
            glib::MainContext::default().iteration(true);
        }
        let reply = got.take().unwrap();
        println!("{what}: {method}: {reply:?}");
        replies.push(reply?);
    }
    Ok(replies)
}

#[test]
#[ignore = "needs udisks and root"]
fn a_disk_from_start_to_end() {
    let file = std::env::temp_dir().join(format!("splash-disks-live-{}.img", std::process::id()));
    std::fs::File::create(&file).unwrap().set_len(1 << 30).unwrap();
    let out = RealSys::patient().run("udisksctl", &["loop-setup", "-f", file.to_str().unwrap()]);
    let device = out.stdout.trim().trim_end_matches('.').rsplit(' ').next().unwrap_or("").to_string();
    let _image = Image { file: file.clone(), device: device.clone() };
    assert!(out.ok && device.starts_with("/dev/loop"), "{out:?}");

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
