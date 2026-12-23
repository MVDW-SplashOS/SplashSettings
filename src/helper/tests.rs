use super::*;
use crate::sys::{FakeSys, Out};

const SUM: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Tmp {
        let p = std::env::temp_dir().join(format!("splash-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }

    fn p(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn s(&self, rel: &str) -> String {
        self.p(rel).to_string_lossy().into_owned()
    }

    fn write(&self, rel: &str, text: &str) {
        let p = self.p(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.p(rel)).unwrap_or_default()
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A SplashOS install: root on vda3 (cmdline), boot manager vda2 (not
/// mounted), /var = data partition vda5 (bcachefs), an image in ~/Downloads.
fn system(t: &Tmp) -> FakeSys {
    let f = FakeSys::new();
    f.file("/proc/cmdline", "root=UUID=rootuuid ro rootfstype=bcachefs quiet");
    f.file("/etc/os-release", "VERSION_ID=\"0.0.1\"\nPRETTY_NAME=\"SplashOS 0.0.1\"\n");
    f.on("blkid -U rootuuid", Out::ok("/dev/vda3\n"));
    f.on("lsblk -nro PKNAME /dev/vda3", Out::ok("vda\n"));
    f.on("lsblk -nrpo PATH,LABEL /dev/vda", Out::ok("/dev/vda1 EFI\n/dev/vda2 SplashBootloader\n/dev/vda3 SplashOS\n/dev/vda4\n"));
    f.on("findmnt -nro TARGET -S /dev/vda2", Out::ok(""));
    f.on(&format!("findmnt -nro SOURCE,TARGET,FSTYPE -T {}", t.s("var/lib/splashos/updates")), Out::ok(&format!("/dev/vda5 {} bcachefs\n", t.s("var"))));
    f.on("blkid -s UUID -o value /dev/vda5", Out::ok("datauuid\n"));
    f.on("blkid -s UUID -o value /dev/vda2", Out::ok("bmuuid\n"));
    f.on("blkid -s TYPE -o value /dev/vda2", Out::ok("ext4\n"));
    f.on("unsquashfs -cat", Out::ok("NAME=SplashOS\nVERSION_ID=\"0.0.2\"\nPRETTY_NAME=\"SplashOS 0.0.2 (Kokomi)\"\n"));
    f.on("unsquashfs -l", Out::ok("squashfs-root\nsquashfs-root/boot\nsquashfs-root/boot/vmlinuz-7.2.0\nsquashfs-root/boot/initramfs-7.2.0.img\n"));
    f.on("sha256sum", Out::ok(&format!("{SUM}  file\n")));
    f.free.set(Some(1 << 40));
    f.uid.set(0);
    t.write("home/Downloads/new.sqfs", "image bytes");
    f
}

fn helper<'a>(t: &Tmp, f: &'a FakeSys) -> Helper<'a> {
    Helper::new(f, &t.p("var/lib/splashos/updates"), &t.p("run/bm"))
}

fn cmd(t: &Tmp, f: &FakeSys, args: &[&str]) -> (i32, String) {
    let mut h = helper(t, f);
    let mut out = Vec::new();
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let code = run(&mut h, &args, &mut out);
    (code, String::from_utf8(out).unwrap())
}

#[test]
fn stages_onto_the_data_partition() {
    let t = Tmp::new("stage");
    let f = system(&t);
    // an older queued image is replaced
    t.write("var/lib/splashos/updates/splashos-0.0.1.sqfs", "old");
    t.write("var/lib/splashos/updates/keep.txt", "");
    t.write("run/bm/splashos/update/result", "status=failed\n");
    let img = t.s("home/Downloads/new.sqfs");
    let (code, out) = cmd(&t, &f, &["stage", "--sha256", &SUM.to_uppercase(), "--move", &img]);
    assert_eq!((code, out.as_str()), (0, "QUEUED 0.0.2\n"));
    assert_eq!(t.read("var/lib/splashos/updates/splashos-0.0.2.sqfs"), "image bytes");
    assert!(!t.p("home/Downloads/new.sqfs").exists(), "moved");
    assert!(!t.p("var/lib/splashos/updates/splashos-0.0.1.sqfs").exists());
    assert!(t.p("var/lib/splashos/updates/keep.txt").exists());
    assert!(!t.p("run/bm/splashos/update/result").exists(), "the old result is gone");
    let q = Pending::parse(&t.read("run/bm/splashos/update/pending")).unwrap();
    assert_eq!(
        q,
        Pending {
            version: "0.0.2".into(),
            name: "SplashOS 0.0.2 (Kokomi)".into(),
            image_uuid: "datauuid".into(),
            image_fstype: "bcachefs".into(),
            image_path: "lib/splashos/updates/splashos-0.0.2.sqfs".into(),
            sha256: SUM.into(),
            size: 11,
            from: None,
        }
    );
    assert!(f.ran(&format!("mount /dev/vda2 {}", t.s("run/bm"))));
    assert_eq!(f.calls.borrow().last().unwrap(), &format!("umount {}", t.s("run/bm")));
    assert!(f.ran("sync"));
}

#[test]
fn copies_when_not_moving_and_keeps_the_source() {
    let t = Tmp::new("copy");
    let f = system(&t);
    let img = t.s("home/Downloads/new.sqfs");
    let (code, _) = cmd(&t, &f, &["stage", &img]);
    assert_eq!(code, 0);
    assert!(t.p("home/Downloads/new.sqfs").exists());
    assert_eq!(t.read("var/lib/splashos/updates/splashos-0.0.2.sqfs"), "image bytes");
    assert!(!t.p("var/lib/splashos/updates/splashos-0.0.2.sqfs.part").exists());
    // staging the stored file again: nothing to copy
    let stored = t.s("var/lib/splashos/updates/splashos-0.0.2.sqfs");
    f.free.set(Some(0));
    assert_eq!(cmd(&t, &f, &["stage", &stored]).0, 0);
    assert!(t.p("var/lib/splashos/updates/splashos-0.0.2.sqfs").exists());
}

#[test]
fn copy_failures_and_space() {
    let t = Tmp::new("space");
    let f = system(&t);
    let img = t.s("home/Downloads/new.sqfs");
    f.free.set(Some(100));
    assert_eq!(cmd(&t, &f, &["stage", &img]), (1, "ERROR Not enough free space for the update (256 MiB needed)\n".into()));
    f.free.set(None);
    assert_eq!(cmd(&t, &f, &["stage", "--move", &img]).0, 0, "a move on one file system needs no space");
}

#[test]
fn no_persistent_var_uses_the_boot_partition_already_mounted() {
    let t = Tmp::new("volatile");
    let f = system(&t);
    f.first(&format!("findmnt -nro SOURCE,TARGET,FSTYPE -T {}", t.s("var/lib/splashos/updates")), Out::ok("overlay / overlay\n"));
    f.first("findmnt -nro TARGET -S /dev/vda2", Out::ok(&format!("{}\n", t.s("boot"))));
    let img = t.s("home/Downloads/new.sqfs");
    assert_eq!(cmd(&t, &f, &["stage", &img]).0, 0);
    assert_eq!(t.read("boot/splashos/update/splashos-0.0.2.sqfs"), "image bytes");
    let q = Pending::parse(&t.read("boot/splashos/update/pending")).unwrap();
    assert_eq!((q.image_uuid.as_str(), q.image_fstype.as_str(), q.image_path.as_str()), ("bmuuid", "ext4", "splashos/update/splashos-0.0.2.sqfs"));
    assert!(!f.ran("mount ") && !f.ran("umount"), "used where it was");
}

#[test]
fn finds_the_boot_manager_partition() {
    let t = Tmp::new("bm");
    let f = system(&t);
    let h = helper(&t, &f);
    assert_eq!(h.bm_device(), Ok("/dev/vda2".into()));
    // PARTUUID / device root= and the label fallback
    f.file("/proc/cmdline", "root=PARTUUID=p ro");
    f.on("blkid -o device -t PARTUUID=p", Out::ok("/dev/vda3\n"));
    assert_eq!(h.bm_device(), Ok("/dev/vda2".into()));
    f.file("/proc/cmdline", "root=/dev/sdb3 ro");
    f.on("blkid -L SplashBootloader", Out::ok("/dev/sdb2\n/dev/sdc2\n"));
    assert_eq!(h.bm_device(), Ok("/dev/sdb2".into()), "no PKNAME answer: by label");
    f.file("/proc/cmdline", "root=live:CDLABEL=X");
    assert_eq!(h.bm_device(), Ok("/dev/sdb2".into()));
    f.first("blkid -L", Out::fail(""));
    assert_eq!(h.bm_device(), Err("The Splash Boot Manager partition was not found".into()));
    f.files.borrow_mut().remove("/proc/cmdline");
    assert!(h.bm_device().is_err());
}

#[test]
fn stage_refusals() {
    let t = Tmp::new("refuse");
    let img = t.s("home/Downloads/new.sqfs");
    type Break = fn(&FakeSys, &Tmp);
    let cases: Vec<(&str, Break, &str)> = vec![
        ("notroot", |f, _| f.uid.set(1000), "splash-update must run as root"),
        ("buildroot", |f, _| { f.file("/.build_state", "BUILD_STEP=9"); }, "SplashOS is built on this partition"),
        ("nofile", |_, t| std::fs::remove_file(t.p("home/Downloads/new.sqfs")).unwrap(), "no such file"),
        ("notsplash", |f, _| { f.first("unsquashfs -cat", Out::fail("not found")); }, "This is not a SplashOS system image"),
        ("nokernel", |f, _| { f.first("unsquashfs -l", Out::ok("squashfs-root/boot/vmlinuz-1\n")); }, "The system image has no kernel"),
        ("unreadable", |f, _| { f.first("sha256sum", Out::fail("I/O error")); }, "Could not read the system image"),
        ("checksum", |_, _| {}, "The download is damaged (checksum mismatch)"),
        ("nobm", |f, _| { f.first("lsblk -nrpo", Out::ok("/dev/vda1 EFI\n")); f.first("blkid -L", Out::fail("")); }, "The Splash Boot Manager partition was not found"),
        ("mount", |f, _| { f.first("mount /dev/vda2", Out::fail("mount: wrong fs type\n")); }, "Could not mount the boot manager partition: mount: wrong fs type"),
        ("mountdir", |_, t| t.write("run", "a file"), "Could not create the mount point"),
        ("storedir", |_, t| t.write("var", "a file"), "Could not create the update directory"),
        ("bmuuid", |f, _| {
            f.first(&format!("findmnt -nro SOURCE,TARGET,FSTYPE"), Out::ok("tmpfs /var tmpfs\n"));
            f.first("blkid -s UUID -o value /dev/vda2", Out::ok(""));
        }, "Could not identify the boot manager partition"),
        ("queue", |_, t| t.write("run/bm/splashos/update/pending.tmp/x", ""), "Could not write the update queue"),
    ];
    for (name, brk, want) in cases {
        let t = Tmp::new(&format!("refuse-{name}"));
        let f = system(&t);
        brk(&f, &t);
        let sha = if name == "checksum" { "f".repeat(64) } else { SUM.into() };
        let img = t.s("home/Downloads/new.sqfs");
        let (code, out) = cmd(&t, &f, &["stage", "--sha256", &sha, &img]);
        assert_eq!(code, 1, "{name}: {out}");
        assert!(out.starts_with("ERROR ") && out.contains(want), "{name}: {out}");
        assert!(!t.p("run/bm/splashos/update/pending").is_file(), "{name}");
    }
    drop(img);
}

#[test]
fn os_release_fallback_and_default_name() {
    let t = Tmp::new("osr");
    let f = system(&t);
    f.first("unsquashfs -cat", Out::fail("etc/os-release is a symlink"));
    f.once("unsquashfs -cat", Out::fail(""));
    let h = helper(&t, &f);
    f.first("unsquashfs -cat x usr/lib/os-release", Out::ok("VERSION_ID=3\n"));
    assert_eq!(h.inspect("x"), Ok(Image { version: "3".into(), name: "SplashOS 3".into(), from: None }));
}

#[test]
fn status_cancel_dismiss() {
    let t = Tmp::new("status");
    let f = system(&t);
    assert_eq!(cmd(&t, &f, &["status"]), (0, "current=0.0.1\ncurrent_name=SplashOS 0.0.1\n".into()));
    t.write("run/bm/splashos/update/pending", "version=0.0.2\n");
    t.write("run/bm/splashos/update/result", "status=failed\nversion=0.0.2\nmessage=the update is damaged\n");
    let (code, out) = cmd(&t, &f, &["status"]);
    assert_eq!(code, 0);
    assert_eq!(
        Status::parse(&out),
        Status {
            current: "0.0.1".into(),
            current_name: "SplashOS 0.0.1".into(),
            pending: Some("0.0.2".into()),
            pending_name: "SplashOS 0.0.2".into(),
            result: Some((false, "0.0.2".into(), "the update is damaged".into())),
        }
    );
    t.write("run/bm/splashos/update/pending", "version=0.0.2\nname=Two\n");
    assert!(cmd(&t, &f, &["status"]).1.contains("pending_name=Two\n"));

    t.write("var/lib/splashos/updates/splashos-0.0.2.sqfs", "x");
    t.write("var/lib/splashos/updates/notes.txt", "x");
    t.write("run/bm/splashos/update/splashos-0.0.2.sqfs", "x");
    assert_eq!(cmd(&t, &f, &["cancel"]), (0, "CANCELLED\n".into()));
    assert!(!t.p("run/bm/splashos/update/pending").exists());
    assert!(!t.p("var/lib/splashos/updates/splashos-0.0.2.sqfs").exists() && !t.p("run/bm/splashos/update/splashos-0.0.2.sqfs").exists());
    assert!(t.p("var/lib/splashos/updates/notes.txt").exists());
    assert_eq!(cmd(&t, &f, &["dismiss"]), (0, "DISMISSED\n".into()));
    assert!(!t.p("run/bm/splashos/update/result").exists());

    // no boot manager partition: status still says what runs
    f.first("lsblk -nrpo", Out::ok(""));
    f.first("blkid -L", Out::fail(""));
    assert_eq!(cmd(&t, &f, &["status"]).1, "current=0.0.1\ncurrent_name=SplashOS 0.0.1\n");
    assert_eq!(cmd(&t, &f, &["cancel"]), (1, "ERROR The Splash Boot Manager partition was not found\n".into()));
    assert_eq!(cmd(&t, &f, &["dismiss"]).0, 1);
}

#[test]
fn usage() {
    let t = Tmp::new("usage");
    let f = system(&t);
    for args in [&[][..], &["what"], &["stage"], &["stage", "--sha256"], &["stage", "a", "b"], &["stage", "--bogus", "a"], &["status", "x"]] {
        assert_eq!(cmd(&t, &f, args), (2, format!("{USAGE}\n")), "{args:?}");
    }
    assert_eq!(param("a root=x b", "root"), Some("x"));
    assert_eq!(param("rootwait", "root"), None);
}

#[test]
fn stages_a_patch_for_the_running_image() {
    let t = Tmp::new("patch");
    let f = system(&t);
    f.file("/etc/os-release", "VERSION_ID=dev-0.0.1\nIMAGE_VERSION=20261201.1\n");
    let img = t.s("home/Downloads/new.sqfs");
    let info = format!("unsquashfs -cat {img} .splash-delta/info");
    f.first(&info, Out::ok("from=20261201.1\nto=20261209.1\nname=SplashOS 20261209.1\n"));
    t.write("var/lib/splashos/updates/splashos-20261201.1.patch", "older patch");
    let (code, out) = cmd(&t, &f, &["stage", "--move", &img]);
    assert_eq!((code, out.as_str()), (0, "QUEUED 20261209.1\n"));
    assert!(!t.p("var/lib/splashos/updates/splashos-20261201.1.patch").exists());
    let q = Pending::parse(&t.read("run/bm/splashos/update/pending")).unwrap();
    assert_eq!(q.from.as_deref(), Some("20261201.1"));
    assert_eq!(q.image_path, "lib/splashos/updates/splashos-20261209.1.patch");
    assert_eq!(q.name, "SplashOS 20261209.1");
    // cancel removes patches too
    assert_eq!(cmd(&t, &f, &["cancel"]).0, 0);
    assert!(!t.p("var/lib/splashos/updates/splashos-20261209.1.patch").exists());

    // a patch for another image is refused; a nameless one gets a name
    t.write("home/Downloads/new.sqfs", "x");
    f.first(&info, Out::ok("from=20261125.1\nto=20261209.1\n"));
    assert_eq!(cmd(&t, &f, &["stage", &img]), (1, "ERROR This patch updates SplashOS 20261125.1, but this computer runs 20261201.1\n".into()));
    let h = helper(&t, &f);
    f.first(&info, Out::ok("from=20261201.1\nto=20261209.1\n"));
    assert_eq!(h.inspect(&img), Ok(Image { version: "20261209.1".into(), name: "SplashOS 20261209.1".into(), from: Some("20261201.1".into()) }));
    // a full image with IMAGE_VERSION
    f.first(&info, Out::fail(""));
    f.first(&format!("unsquashfs -cat {img} etc/os-release"), Out::ok("VERSION_ID=dev-0.0.1\nIMAGE_VERSION=20261209.1\n"));
    assert_eq!(h.inspect(&img), Ok(Image { version: "20261209.1".into(), name: "SplashOS 20261209.1".into(), from: None }));
}
