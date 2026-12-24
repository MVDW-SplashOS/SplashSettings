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
    /// what happens while somebody waits for a second
    #[allow(clippy::type_complexity)]
    done: RefCell<Option<Box<dyn Fn(&Path)>>>,
}

impl World {
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("splash-extra-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        fixture::computer(&root);
        fixture::put(&root, "proc/sys/kernel", &[("osrelease", "7.3.11\n")]);
        fixture::put(&root, "proc/self", &[("mounts", "x /var ext4 rw 0 0\n")]);
        fixture::put(&root, "usr/lib", &[("libsplash.so", "ours")]);
        let w = World { root, calls: RefCell::default(), broken: RefCell::default(), free: 9_000_000_000, done: RefCell::default() };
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
            "sleep" => {
                if let Some(f) = self.done.take() {
                    f(&self.root);
                }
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
    assert_eq!(w.x().install("card").unwrap_err(), "recipe.tar.gz could not be downloaded. There is no connection to the internet. Use a cable or a phone on USB, or download this on another computer and connect it on a USB stick: https://x.org/recipe.tar.gz");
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
    w.x().set_automatic(false).unwrap();
    let args = ["notify".to_string()];
    assert_eq!(run(&w.x(), &args, &mut Vec::new()), 0);
    assert!(w.ran("timeout 120 notify-send"));
    w.calls.borrow_mut().clear();
    run(&w.x(), &args, &mut Vec::new());
    assert!(!w.ran("timeout"));
}

/// Nobody is asked: what fits is installed, and updated.
#[test]
fn by_itself() {
    let w = World::new("auto");
    let installs = || w.calls.borrow().iter().filter(|c| c.starts_with("env") && c.ends_with("prepare")).count();
    w.x().refresh().unwrap();
    w.x().set_automatic(false).unwrap();
    w.x().detect().unwrap();
    assert_eq!(w.state("card"), State::Offered, "switched off");
    assert_eq!(run(&w.x(), &["auto".into(), "on".into()], &mut Vec::new()), 0);
    assert!(w.x().automatic() && w.ran("systemctl start --no-block splash-drivers-auto.service"));

    // nowhere to keep it
    fixture::put(&w.root, "proc/self", &[("mounts", "overlay / overlay rw 0 0\n")]);
    w.x().detect().unwrap();
    assert_eq!(w.state("card"), State::Offered, "no data partition");
    fixture::put(&w.root, "proc/self", &[("mounts", "x /var ext4 rw 0 0\n")]);

    // no connection, then there is one
    w.broken.borrow_mut().push(("curl", "curl: (6) Could not resolve host: x.org\n"));
    assert!(w.x().detect().is_err());
    w.broken.borrow_mut().clear();
    w.x().detect().unwrap();
    assert_eq!((w.state("card"), installs()), (State::Restart, 1));
    w.restart();
    w.serve("2.0", 200);
    w.x().refresh().unwrap();
    w.x().detect().unwrap();
    w.x().detect().unwrap();
    w.restart();
    assert_eq!((w.offer("card").unwrap().installed.as_deref(), w.state("card")), (Some("2.0"), State::Works));

    // what somebody removed stays away
    w.x().remove("card").unwrap();
    w.restart();
    w.x().detect().unwrap();
    assert_eq!((w.state("card"), installs()), (State::Offered, 0));
    // until it is installed again
    w.x().install("card").unwrap();
    assert_eq!(std::fs::read_to_string(w.root.join(STORE).join(KEPT_OUT)).unwrap(), "");
    w.x().remove("card").unwrap();

    // one that does not work: once for a version and a kernel
    fixture::usb(&w.root, "1-7", ("17e9", "6006"), ["DisplayLink", "Dock", "1"], &[("ff", "00", "00")]);
    w.broken.borrow_mut().push(("splash-drivers/dock.new prepare", ""));
    w.broken.borrow_mut().push(("dock.new prepare", ""));
    assert!(w.x().detect().is_err());
    w.restart();
    w.broken.borrow_mut().clear();
    w.x().detect().unwrap();
    assert_eq!((w.state("dock"), installs()), (State::Offered, 0));
    fixture::put(&w.root, "proc/sys/kernel", &[("osrelease", "7.4.0\n")]);
    w.x().detect().unwrap();
    assert_eq!(w.state("dock"), State::Works);

    w.x().set_automatic(false).unwrap();
    assert!(!w.x().automatic());
}

#[test]
fn without_a_connection() {
    let w = World::new("offline");
    w.x().refresh().unwrap();
    let list = std::fs::read_to_string(w.root.join(STORE).join("index.json")).unwrap();
    std::fs::remove_dir_all(w.root.join(STORE)).unwrap();
    // the recipe comes with SplashOS, the driver on a stick
    fixture::put(&w.root, SHIPPED, &[("index.json", &list.replace("https://x.org/recipe.tar.gz", &format!("{URL}/card/recipe.tar.gz")))]);
    fixture::put(&w.root, &format!("{SHIPPED}/card"), &[("recipe.tar.gz", "0123456789")]);
    w.broken.borrow_mut().push(("curl", "curl: (6) Could not resolve host: x.org\n"));
    assert_eq!(w.state("card"), State::Offered);
    let why = w.x().install("card").unwrap_err();
    assert!(why.starts_with("big.run could not") && why.ends_with("https://x.org/big.run"), "{why}");
    fixture::put(&w.root, "run/media/me/STICK", &[("another name.run", "9876543210"), ("notes", "x")]);
    w.x().install("card").unwrap();
    assert_eq!(w.state("card"), State::Restart);

    // a link of somebody is not followed
    fixture::put(&w.root, "home/me/Downloads", &[]);
    std::os::unix::fs::symlink(w.root.join("run/media/me/STICK/another name.run"), w.root.join("home/me/Downloads/x")).unwrap();
    std::fs::remove_file(w.root.join("run/media/me/STICK/notes")).unwrap();
    std::fs::rename(w.root.join("run/media/me/STICK"), w.root.join("stick")).unwrap();
    assert!(w.x().install("card").is_err());
}

/// What is said while a driver is installed by itself.
#[test]
fn tells_how_it_goes() {
    let w = World::new("follow");
    let told = w.root.join("told");
    let said = || w.calls.borrow().iter().filter(|c| c.contains("notify-send")).map(|c| c.split("com.splashos.Settings ").last().unwrap().to_string()).collect::<Vec<_>>();
    w.x().refresh().unwrap();
    w.x().watch(&told).unwrap();
    assert!(said().is_empty());

    fixture::put(&w.root, "proc/77", &[("x", "")]);
    let status = |v: &str| fixture::put(&w.root, RUN, &[("card.json", v)]);
    // somebody does it in Settings, and is told there
    status(r#"{"pid":77,"step":"Downloading…","unasked":false}"#);
    w.done.borrow_mut().replace(Box::new(|root: &Path| std::fs::remove_file(root.join(RUN).join("card.json")).unwrap()));
    w.x().watch(&told).unwrap();
    assert!(said().is_empty());
    // by itself: at the beginning and at the end
    status(r#"{"pid":77,"step":"Downloading…","unasked":true}"#);
    w.done.borrow_mut().replace(Box::new(|root: &Path| {
        std::fs::remove_file(root.join(RUN).join("card.json")).unwrap();
        let list: Value = serde_json::from_str(&std::fs::read_to_string(root.join(STORE).join("index.json")).unwrap()).unwrap();
        fixture::put(root, &format!("{STORE}/card.new"), &[("driver.json", &list["drivers"][0].to_string())]);
    }));
    w.x().watch(&told).unwrap();
    let all = said();
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[0].starts_with("Getting a Driver A Driver from Maker is being") && all[1].contains("Restart to Use the Driver"), "{all:?}");

    // one that failed, once
    std::fs::remove_dir_all(w.root.join(STORE).join("card.new")).unwrap();
    status(r#"{"failed":"No room","unasked":true}"#);
    w.calls.borrow_mut().clear();
    w.x().watch(&told).unwrap();
    w.x().watch(&told).unwrap();
    assert_eq!(said().len(), 1);
    assert!(said()[0].ends_with("Driver Not Installed A Driver: No room"));

    // nobody has to choose what is installed anyway
    w.x().set_automatic(true).unwrap();
    std::fs::remove_file(w.root.join(RUN).join("card.json")).unwrap();
    w.calls.borrow_mut().clear();
    w.x().notify(&told).unwrap();
    assert!(said().is_empty());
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
