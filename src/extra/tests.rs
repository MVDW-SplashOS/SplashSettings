use super::*;
use crate::sys::{Out, RealSys};
use std::cell::RefCell;

#[path = "../devices/fixture.rs"]
#[allow(dead_code)]
mod fixture;

/// A computer with a GTX 1050 Ti (10de:1c82), and a server.
struct World {
    root: PathBuf,
    calls: RefCell<Vec<String>>,
    /// the first word of what fails, and what it says
    broken: RefCell<Vec<(&'static str, &'static str)>>,
    free: u64,
}

impl World {
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("splash-extra-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        fixture::computer(&root);
        fixture::put(&root, "proc/sys/kernel", &[("osrelease", "7.3.11\n")]);
        fixture::put(&root, "proc/self", &[("mounts", "x /var ext4 rw 0 0\n")]);
        fixture::put(&root, "usr/lib", &[("libsplash.so", "ours")]);
        let w = World { root, calls: RefCell::default(), broken: RefCell::default(), free: 9_000_000_000 };
        w.serve("1.0", 100);
        w
    }

    /// The list on the server: a graphics card's driver, one for a dock.
    fn serve(&self, version: &str, made: u64) {
        let f = |name: &str| json!({ "url": format!("https://x.org/{name}"), "name": name, "sha256": "a".repeat(64), "size": 10 });
        let one = |name: &str, bus: &str, vendor: &str, devices: Value, restart: bool| {
            json!({ "name": name, "title": "A Driver", "maker": "Maker", "about": "Faster", "version": version, "license": { "name": "L", "url": "https://l" },
                "fits": [{ "bus": bus, "vendor": vendor, "devices": devices }], "modules": [format!("{name}-mod")], "instead": if restart { json!(["nouveau"]) } else { json!([]) },
                "restart": restart, "space": 1000, "recipe": f("recipe.tar.gz"), "downloads": [f("big.run")] })
        };
        let v = json!({ "format": 1, "made": made, "drivers": [one("card", "pci", "10de", json!(["1c82"]), true), one("dock", "usb", "17e9", json!([]), false), one("../up", "pci", "10de", json!([]), false)] });
        fixture::put(&self.root, "server", &[("index.json", v.to_string().as_str()), ("index.json.sig", "sig")]);
    }

    fn x(&self) -> Extras<'_> {
        Extras::new(self, &self.root)
    }

    fn offer(&self, name: &str) -> Option<Offer> {
        self.x().offers().into_iter().find(|o| o.driver.name == name)
    }

    fn state(&self, name: &str) -> State {
        self.offer(name).expect("listed").state
    }

    /// /usr, /etc and /run are new, and what starts at boot is started.
    fn restart(&self) {
        for d in ["usr", "run"] {
            let _ = std::fs::remove_dir_all(self.root.join(d));
        }
        fixture::put(&self.root, "usr/lib", &[("libsplash.so", "ours")]);
        self.calls.borrow_mut().clear();
        self.x().apply().unwrap();
    }

    fn ran(&self, what: &str) -> bool {
        self.calls.borrow().iter().any(|c| c.starts_with(what))
    }

    fn has(&self, path: &str) -> bool {
        self.root.join(path).exists()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Sys for World {
    fn run(&self, cmd: &str, args: &[&str]) -> Out {
        let line = format!("{cmd} {}", args.join(" "));
        self.calls.borrow_mut().push(line.clone());
        if let Some((_, why)) = self.broken.borrow().iter().find(|(b, _)| line.contains(b)) {
            return Out::fail(why);
        }
        match cmd {
            "curl" => {
                let to = args[args.iter().position(|a| *a == "-o").unwrap() + 1];
                let name = args.last().unwrap().split('?').next().unwrap().rsplit('/').next().unwrap();
                let served = self.root.join("server").join(name);
                std::fs::write(to, std::fs::read(served).unwrap_or(b"0123456789".to_vec())).unwrap();
            }
            "sha256sum" => return Out::ok(&"a".repeat(64)),
            // a recipe: fills root/, compiles
            "env" => {
                let var = |k: &str| args.iter().find_map(|a| a.strip_prefix(k)).unwrap();
                match *args.last().unwrap() {
                    "prepare" => fixture::put(Path::new(var("ROOT=")), "usr/lib/new", &[("lib.so", var("VERSION="))]),
                    "modules" => {
                        let name = Path::new(var("DRIVER=")).file_name().unwrap().to_str().unwrap();
                        fixture::put(Path::new(var("MODULES=")), "", &[(&format!("{name}-mod.ko"), "")]);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Out::ok("")
    }
    fn run_input(&self, cmd: &str, args: &[&str], _: &str) -> Out {
        self.run(cmd, args)
    }
    fn run_stream(&self, cmd: &str, args: &[&str], _: &mut dyn FnMut(&str)) -> Out {
        self.run(cmd, args)
    }
    fn read(&self, _: &str) -> Option<String> {
        None
    }
    fn exists(&self, _: &str) -> bool {
        false
    }
    fn is_block(&self, _: &str) -> bool {
        false
    }
    fn which(&self, _: &str) -> bool {
        true
    }
    fn env(&self, key: &str) -> Option<String> {
        (key == "HOME").then(|| self.root.join("home").to_string_lossy().into())
    }
    fn euid(&self) -> u32 {
        0
    }
    fn canonicalize(&self, p: &str) -> String {
        p.into()
    }
    fn free_bytes(&self, _: &str) -> Option<u64> {
        Some(self.free)
    }
}

const NEW: &str = "usr/lib/new/lib.so";
const MODULE: &str = "usr/lib/modules/7.3.11/updates/card/card-mod.ko";

#[test]
fn a_graphics_card() {
    let w = World::new("card");
    assert!(w.x().offers().is_empty(), "no list yet");
    w.x().refresh().unwrap();
    let o = w.offer("card").unwrap();
    assert_eq!((o.ids, o.installed, o.state), (vec!["10de:1c82".to_string()], None, State::Offered));
    assert!(w.offer("dock").is_none(), "nothing of it here");
    assert_eq!(w.x().offers().len(), 1, "a name that is a path is none");
    assert!(!w.x().instead("nouveau"));

    // used after a restart, not before
    w.x().install("card").unwrap();
    assert_eq!((w.state("card"), w.offer("card").unwrap().installed.as_deref()), (State::Restart, Some("1.0")));
    assert!(!w.has(NEW) && !w.ran("modprobe") && !w.has("var/lib/splashos/drivers/card.new/downloads"));
    assert!(w.x().instead("nouveau") && !w.x().instead("i915"));
    w.restart();
    assert_eq!(w.state("card"), State::Works);
    assert!(w.has(NEW) && w.has(MODULE) && w.ran("depmod -a 7.3.11") && w.ran("ldconfig") && w.ran("modprobe -- card-mod"));

    // a new version, also after a restart
    w.serve("2.0", 200);
    w.x().refresh().unwrap();
    assert!(w.offer("card").unwrap().update());
    w.x().install("card").unwrap();
    assert_eq!(std::fs::read_to_string(w.root.join(NEW)).unwrap(), "1.0");
    w.restart();
    assert_eq!(std::fs::read_to_string(w.root.join(NEW)).unwrap(), "2.0");
    assert!(!w.offer("card").unwrap().update());

    // away: it is in use until then
    w.x().remove("card").unwrap();
    assert!(w.has(NEW));
    assert_eq!((w.state("card"), w.offer("card").unwrap().installed), (State::Restart, None));
    assert!(!w.x().instead("nouveau"));
    w.restart();
    assert!(!w.has(NEW) && !w.has("var/lib/splashos/drivers/card"));
    assert_eq!(w.state("card"), State::Offered);
}

#[test]
fn a_dock_at_once() {
    let w = World::new("dock");
    fixture::usb(&w.root, "1-7", ("17e9", "6006"), ["DisplayLink", "Dock", "1"], &[("ff", "00", "00")]);
    w.x().install("dock").unwrap();
    assert_eq!(w.state("dock"), State::Works);
    assert!(w.has(NEW) && w.calls.borrow().last().unwrap().ends_with("start"));
    w.x().remove("dock").unwrap();
    assert!(!w.has(NEW) && w.root.join(NEW).symlink_metadata().is_err() && w.ran("modprobe -r -- dock-mod"));
    assert_eq!(w.state("dock"), State::Offered);
}

#[test]
fn another_kernel() {
    let w = World::new("kernel");
    w.x().install("card").unwrap();
    w.restart();
    fixture::put(&w.root, "proc/sys/kernel", &[("osrelease", "7.4.0\n")]);
    assert!(!w.x().instead("nouveau"), "the card has a driver meanwhile");
    w.restart();
    assert!(!w.has(NEW) && !w.ran("modprobe"));
    w.x().rebuild().unwrap();
    assert!(w.x().instead("nouveau") && !w.has(NEW));
    w.restart();
    assert!(w.has(NEW) && w.has("usr/lib/modules/7.4.0/updates/card/card-mod.ko"));

    // one it cannot be compiled for
    fixture::put(&w.root, "proc/sys/kernel", &[("osrelease", "7.5.0\n")]);
    w.broken.borrow_mut().push(("build.log 2>&1 < /dev/null splash-drivers", ""));
    w.restart();
    assert!(w.x().rebuild().unwrap_err().contains("Linux 7.5.0"));
    assert!(matches!(w.state("card"), State::Failed(why) if why.contains("yet")));
    assert!(!w.x().instead("nouveau"));
}

#[test]
fn a_driver_that_does_not_start() {
    let w = World::new("fails");
    w.x().install("card").unwrap();
    w.broken.borrow_mut().push(("modprobe -- card-mod", "modprobe: No such device\n"));
    w.restart();
    assert!(!w.has(NEW) && w.ran("modprobe --ignore-install -- nouveau"), "the kernel's own then");
    assert_eq!(w.state("card"), State::Failed("The driver does not start. No such device".into()));
    // and from now on
    w.broken.borrow_mut().clear();
    assert!(!w.x().instead("nouveau"));
    w.restart();
    assert!(!w.has(NEW) && !w.ran("modprobe"));

    // without a login screen: only twice
    w.x().install("card").unwrap();
    for _ in 0..2 {
        assert!(w.x().instead("nouveau"));
        w.restart();
        assert!(w.has(NEW));
    }
    assert!(!w.x().instead("nouveau"));
    w.restart();
    assert!(!w.has(NEW) && matches!(w.state("card"), State::Failed(why) if why.contains("login screen")));
}

#[test]
fn the_way_back() {
    let w = World::new("back");
    w.x().install("card").unwrap();
    fixture::put(&w.root, "proc", &[("cmdline", "quiet splashos.drivers=off")]);
    assert!(!w.x().instead("nouveau"));
    w.restart();
    assert!(!w.has(NEW));
}

#[test]
fn refuses() {
    let w = World::new("refuses");
    // a list that is not signed, or an old one
    w.broken.borrow_mut().push(("openssl", ""));
    assert!(w.x().refresh().unwrap_err().contains("not signed"));
    assert!(w.x().offers().is_empty() && w.x().install("card").is_err());
    w.broken.borrow_mut().clear();
    w.x().refresh().unwrap();
    w.serve("0.9", 50);
    assert!(w.x().refresh().unwrap_err().contains("older"));
    assert_eq!(w.offer("card").unwrap().driver.version, "1.0");

    // no connection
    w.broken.borrow_mut().push(("curl", "curl: (6) Could not resolve host: x.org\n"));
    assert_eq!(w.x().install("card").unwrap_err(), "recipe.tar.gz could not be downloaded. There is no connection to the internet");
    w.broken.borrow_mut().clear();

    // the wrong file
    w.broken.borrow_mut().push(("sha256sum", ""));
    assert!(w.x().install("card").unwrap_err().contains("not the file it should be"));
    assert!(matches!(w.state("card"), State::Failed(_)) && !w.has("var/lib/splashos/drivers/card.new"));
    w.broken.borrow_mut().clear();

    // a file of SplashOS in its place
    fixture::usb(&w.root, "1-7", ("17e9", "6006"), ["DisplayLink", "Dock", "1"], &[("ff", "00", "00")]);
    w.serve("1.0", 300);
    fixture::put(&w.root, "usr/lib/new", &[("lib.so", "ours")]);
    assert!(w.x().install("dock").unwrap_err().contains("part of SplashOS"));
    assert_eq!(std::fs::read_to_string(w.root.join(NEW)).unwrap(), "ours");

    // no room
    let mut w = World::new("room");
    w.free = 10;
    assert!(w.x().install("card").unwrap_err().contains("not enough free space"));

    let run = |args: &[&str]| run(&w.x(), &args.iter().map(|a| a.to_string()).collect::<Vec<_>>(), &mut Vec::new());
    assert_eq!((run(&["install", "../x"]), run(&["install"]), run(&["instead", "nouveau"]), run(&["apply"])), (2, 2, 1, 0));
}

#[test]
fn tells_once() {
    let w = World::new("tells");
    w.x().refresh().unwrap();
    let args = ["notify".to_string()];
    assert_eq!(run(&w.x(), &args, &mut Vec::new()), 0);
    assert!(w.ran("notify-send"));
    w.calls.borrow_mut().clear();
    run(&w.x(), &args, &mut Vec::new());
    assert!(!w.ran("notify-send"));
}

/// The real tools: only what the key signed is taken.
#[test]
fn the_signature() {
    let dir = std::env::temp_dir().join(format!("splash-extra-sig-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = |n: &str| dir.join(n).to_string_lossy().into_owned();
    let sys = RealSys::default();
    let ssl = |args: &[&str]| sys.run("openssl", args);
    std::fs::write(p("list"), "{}").unwrap();
    assert!(ssl(&["genpkey", "-algorithm", "ed25519", "-out", &p("key")]).ok);
    assert!(ssl(&["pkey", "-in", &p("key"), "-pubout", "-out", &p("pub")]).ok);
    assert!(ssl(&["pkeyutl", "-sign", "-inkey", &p("key"), "-rawin", "-in", &p("list"), "-out", &p("sig")]).ok);
    std::fs::write(p("ours"), KEY).unwrap();
    let check = |key: &str| ssl(&["pkeyutl", "-verify", "-pubin", "-inkey", &p(key), "-rawin", "-in", &p("list"), "-sigfile", &p("sig")]).ok;
    assert!(check("pub") && !check("ours"));
    std::fs::write(p("list"), "{ }").unwrap();
    assert!(!check("pub"));
    std::fs::remove_dir_all(&dir).unwrap();
}
