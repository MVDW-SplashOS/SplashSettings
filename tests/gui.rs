//! The Settings window under Xvfb, driven like a user would: every panel
//! against a scripted system ([`FakeSys`] for quick queries, a second one
//! answering the slow commands through the spawner), the updater against a
//! stand-in helper and a stand-in curl (a shell script that "downloads").
//!
//! GTK must own the main thread: `harness = false`, own main(). Needs a
//! display: `xvfb-run -a cargo test --test gui` (scripts/test.sh).

use adw::prelude::*;
use gtk::{gio, glib};
use splash_settings::gui::{self, Config, Spawn, Window};
use splash_settings::panels::apps::{AppPanel, Row};
use serde_json::{json, Value};
use splash_settings::panels::devices::Devices;
use splash_settings::panels::displays::{Displays, SIZES};
use splash_settings::panels::{accounts::Accounts, appearance::Appearance, bluetooth::Bluetooth, datetime::DateTime, network::Network, sound::Sound, updates::Phase, updates::Updates, about::About, privacy::Privacy};
use splash_settings::sys::{FakeSys, Out, Sys};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

const SUM: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[path = "../src/devices/fixture.rs"]
mod fixture;
#[path = "../src/disks/fixture.rs"]
mod disk_fixture;

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Tmp {
        let p = std::env::temp_dir().join(format!("splash-settings-gui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn script(&self, name: &str, body: &str) -> String {
        let p = self.0.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.to_string_lossy().into_owned()
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// curl stand-in: writes 2000 bytes to -o in two steps; "fail" URLs fail,
/// "slow" ones take long
const CURL: &str = r#"out=""; url=""
while [ $# -gt 0 ]; do case "$1" in -o) out="$2"; shift;; -*) ;; *) url="$1";; esac; shift; done
case "$url" in *fail*) exit 22;; *slow*) sleep 30;; esac
head -c 1000 /dev/zero > "$out"; sleep 0.4; head -c 1000 /dev/zero >> "$out"; sleep 0.4"#;

struct World {
    sys: Rc<FakeSys>,
    /// answers the slow commands (spawned)
    slow: Rc<FakeSys>,
    cfg: Rc<Config>,
    tmp: Tmp,
    /// actions of other apps that were run: "bus path action target"
    actions: Rc<std::cell::RefCell<Vec<String>>>,
    desktop: Rc<Desktop>,
    udisks: Rc<Udisks>,
}

/// udisks: what it was told, and what it answers (else: done).
#[derive(Default)]
struct Udisks {
    calls: std::cell::RefCell<Vec<splash_settings::disks::Step>>,
    replies: std::cell::RefCell<Vec<Result<glib::Variant, String>>>,
}

impl Udisks {
    fn methods(&self) -> Vec<&'static str> {
        self.calls.take().iter().map(|c| c.method).collect()
    }
}

/// The splash-displays plugin: `state` is what it says, `calls` what it was
/// told.
#[derive(Default)]
struct Desktop {
    state: std::cell::RefCell<Option<Value>>,
    before: std::cell::RefCell<Option<Value>>,
    calls: std::cell::RefCell<Vec<(String, Value)>>,
}

impl Desktop {
    fn call(&self, method: &str, data: Value) -> Option<Value> {
        let mut state = self.state.borrow_mut();
        let now = state.as_mut()?;
        let Some(method) = method.strip_prefix("splash-displays/") else { return None };
        if method == "get" {
            return Some(now.clone());
        }
        self.calls.borrow_mut().push((method.into(), data.clone()));
        match method {
            "apply" => {
                if data["monitors"][0]["scale"] == 0.75 {
                    return Some(json!({"error": "bad scale"}));
                }
                *self.before.borrow_mut() = (data["confirm"] != 0).then(|| now.clone());
                for (m, new) in now["monitors"].as_array_mut().unwrap().iter_mut().zip(data["monitors"].as_array().unwrap()) {
                    for (k, v) in new.as_object().unwrap() {
                        m[k] = v.clone();
                    }
                }
                for k in ["primary", "mirror", "match_scale"] {
                    now[k] = data[k].clone();
                }
            }
            "confirm" => {
                if self.before.take().is_none() {
                    return Some(json!({"error": "nothing to confirm"}));
                }
            }
            "revert" => {
                if let Some(b) = self.before.take() {
                    *now = b;
                }
            }
            "set-natural-pointer" => now["natural_pointer"] = data["enabled"].clone(),
            _ => panic!("{method}"),
        }
        Some(json!({"result": "ok"}))
    }

    fn last(&self, method: &str) -> Value {
        self.calls.borrow().iter().rev().find(|c| c.0 == method).unwrap_or_else(|| panic!("no {method}")).1.clone()
    }
}

fn world(name: &str) -> World {
    let tmp = Tmp::new(name);
    let sys = Rc::new(FakeSys::new());
    let slow = Rc::new(FakeSys::new());
    let s = slow.clone();
    let spawn: Spawn = Rc::new(move |argv: Vec<String>, done: Box<dyn FnOnce(Out)>| {
        let args: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
        let out = s.run(&argv[0], &args);
        glib::idle_add_local_once(move || done(out));
    });
    let s = slow.clone();
    let spawn_input: gui::SpawnInput = Rc::new(move |argv: Vec<String>, input: String, done: Box<dyn FnOnce(Out)>| {
        let args: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
        let out = s.run_input(&argv[0], &args, &input);
        glib::idle_add_local_once(move || done(out));
    });
    let curl = tmp.script("curl", CURL);
    // apps (and their settings) only from the test's own folders
    sys.set_env("HOME", &tmp.path("home").to_string_lossy());
    sys.set_env("XDG_DATA_DIRS", &tmp.path("share").to_string_lossy());
    let actions: Rc<std::cell::RefCell<Vec<String>>> = Rc::default();
    let a = actions.clone();
    let activate: splash_settings::panels::apps::Activate = Rc::new(move |app, action, target, done| {
        a.borrow_mut().push(format!("{} {} {action} {}", app.bus_name, app.object_path(), target.unwrap_or("-")));
        done(if action == "fail" { Err("no such action".into()) } else { Ok(()) });
    });
    let desktop: Rc<Desktop> = Rc::default();
    let d = desktop.clone();
    let wayfire: splash_settings::wayfire::Call = Rc::new(move |method, data| d.call(method, data));
    let udisks: Rc<Udisks> = Rc::default();
    let u = udisks.clone();
    let disk_call: splash_settings::disks::Call = Rc::new(move |step, done| {
        u.calls.borrow_mut().push(step);
        let reply = if u.replies.borrow().is_empty() { Ok(().to_variant()) } else { u.replies.borrow_mut().remove(0) };
        glib::idle_add_local_once(move || done(reply));
    });
    let advanced = splash_settings::advanced::Advanced::load(&tmp.path("home/settings.json"));
    // everything, for the pages; "simple" is the other view
    advanced.set(true);
    let cfg = Rc::new(Config { sys: sys.clone(), spawn, spawn_input, helper: vec!["helper".into()], curl, reboot: vec!["reboot".into(), "now".into()], cache: tmp.path("cache"), activate, wayfire, udisks: disk_call, advanced, devices: vec!["devices".into()], drivers: vec!["drivers".into()], registry: vec!["registry".into()], users: vec!["users".into()], fingers: gtk::gio::BusType::Session, root: tmp.path("root") });
    World { sys, slow, cfg, tmp, actions, desktop, udisks }
}

fn spin(what: &str, cond: impl Fn() -> bool) {
    let ctx = glib::MainContext::default();
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        while ctx.iteration(false) {}
        if cond() {
            return;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn settle() {
    let ctx = glib::MainContext::default();
    for _ in 0..5 {
        while ctx.iteration(false) {}
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn open(app: &adw::Application, w: &World, panel: &str) -> Rc<Window> {
    let win = gui::build(app, w.cfg.clone());
    win.window.present();
    assert!(win.show(panel));
    settle();
    win
}

fn titles(rows: &[adw::ActionRow]) -> Vec<String> {
    rows.iter().map(|r| r.title().to_string()).collect()
}

/// The first button among a row's suffixes with this label.
fn button_in(w: &impl IsA<gtk::Widget>, label: &str) -> gtk::Button {
    fn find(w: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Ok(b) = w.clone().downcast::<gtk::Button>() {
            if b.label().as_deref() == Some(label) {
                return Some(b);
            }
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            if let Some(b) = find(&x, label) {
                return Some(b);
            }
            c = x.next_sibling();
        }
        None
    }
    find(w.upcast_ref(), label).unwrap_or_else(|| panic!("no button {label}"))
}

// ---------------------------------------------------------------------------

fn network(app: &adw::Application) {
    let w = world("network");
    w.sys.on("nmcli -t -f DEVICE,TYPE,STATE,CONNECTION device", Out::ok("enp1s0:ethernet:connected:Wired 1\nenp2s0:ethernet:unavailable:\nenp3s0:ethernet:connecting-ip-config:\nwlan0:wifi:connected:Home\nlo:loopback:unmanaged:\n"));
    w.sys.on("nmcli -t -f WIFI general", Out::ok("enabled\n"));
    w.sys.on("nmcli -t -f NAME,TYPE connection show", Out::ok("Home:802-11-wireless\nWork:802-11-wireless\nWired 1:802-3-ethernet\n"));
    w.sys.on("nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY device wifi list", Out::ok("*:Home:80:WPA2\n:Work:60:WPA2\n:Cafe:30:\n:Neighbour:50:WPA2\n"));
    let win = open(app, &w, "network");
    let n = win.panel("network").get::<Network>();
    assert_eq!(titles(&n.wired_rows.borrow()), ["Ethernet (enp1s0)", "Ethernet (enp2s0)", "Ethernet (enp3s0)"]);
    let subs: Vec<String> = n.wired_rows.borrow().iter().map(|r| r.subtitle().unwrap().to_string()).collect();
    assert_eq!(subs, ["Connected · Wired 1", "Cable unplugged", "connecting ip config"]);
    assert_eq!(titles(&n.ap_rows.borrow()), ["Home", "Work", "Neighbour", "Cafe"]);
    assert!(n.wifi_switch.is_active());

    // saved network: up; open network: connect; disconnect, forget
    n.ap_rows.borrow()[1].emit_by_name::<()>("activated", &[]);
    spin("connection up", || w.slow.ran("nmcli connection up id Work"));
    n.ap_rows.borrow()[3].emit_by_name::<()>("activated", &[]);
    spin("open connect", || w.slow.ran("nmcli device wifi connect Cafe"));
    button_in(&n.ap_rows.borrow()[0], "Disconnect").emit_clicked();
    spin("down", || w.slow.ran("nmcli connection down id Home"));
    w.slow.once("nmcli connection delete", Out::fail("Error: not allowed"));
    button_in(&n.ap_rows.borrow()[1], "Forget").emit_clicked();
    spin("delete", || w.slow.ran("nmcli connection delete id Work"));
    settle();

    // protected network: the password dialog
    n.ap_rows.borrow()[2].emit_by_name::<()>("activated", &[]);
    let (d, entry) = n.dialog.borrow().clone().expect("password dialog");
    entry.set_text("hunter22");
    d.emit_by_name::<()>("response", &[&"connect"]);
    spin("password connect", || w.slow.ran("nmcli device wifi connect Neighbour password hunter22"));
    assert!(n.dialog.borrow().is_none());
    n.ap_rows.borrow()[2].emit_by_name::<()>("activated", &[]);
    let (d, _) = n.dialog.borrow().clone().unwrap();
    d.emit_by_name::<()>("response", &[&"cancel"]);
    settle();
    assert_eq!(w.slow.calls.borrow().iter().filter(|c| c.contains("Neighbour")).count(), 1);

    // rescan, radio off
    n.rescan.emit_clicked();
    spin("rescan", || w.slow.ran("nmcli device wifi rescan") && n.rescan.is_sensitive());
    w.sys.first("nmcli -t -f WIFI general", Out::ok("disabled\n"));
    n.wifi_switch.set_active(false);
    assert!(w.sys.ran("nmcli radio wifi off"));
    assert!(n.ap_rows.borrow().is_empty() && !n.rescan.is_visible());

    // no Wi-Fi hardware; NetworkManager down
    w.sys.first("nmcli -t -f DEVICE", Out::ok("enp1s0:ethernet:connected:x\n"));
    (win.panel("network").refresh)();
    assert!(!n.wifi.is_visible());
    w.sys.first("nmcli -t -f DEVICE", Out::fail(""));
    (win.panel("network").refresh)();
    assert_eq!(n.wifi.description().as_deref(), Some("NetworkManager is not running"));
    assert!(!n.wired.is_visible());
    win.window.close();
}

fn bluetooth(app: &adw::Application) {
    let w = world("bt");
    w.sys.on("bluetoothctl --timeout 3 show", Out::ok("Controller 00:11:22:33:44:55 (public)\n\tPowered: yes\n"));
    w.sys.on("bluetoothctl devices Paired", Out::ok("Device AA:AA:AA:AA:AA:01 Headphones\nDevice AA:AA:AA:AA:AA:02 Mouse\n"));
    w.sys.on("bluetoothctl devices Connected", Out::ok("Device AA:AA:AA:AA:AA:01 Headphones\n"));
    w.sys.on("bluetoothctl devices", Out::ok("Device AA:AA:AA:AA:AA:01 Headphones\nDevice AA:AA:AA:AA:AA:02 Mouse\nDevice AA:AA:AA:AA:AA:03 Speaker\n"));
    let win = open(app, &w, "bluetooth");
    let b = win.panel("bluetooth").get::<Bluetooth>();
    assert!(b.power.is_active());
    assert_eq!(titles(&b.rows.borrow()), ["Headphones", "Mouse"]);
    assert_eq!(titles(&b.other_rows.borrow()), ["Speaker"]);
    button_in(&b.rows.borrow()[0], "Disconnect").emit_clicked();
    spin("disconnect", || w.slow.ran("bluetoothctl disconnect AA:AA:AA:AA:AA:01"));
    button_in(&b.rows.borrow()[1], "Connect").emit_clicked();
    spin("connect", || w.slow.ran("bluetoothctl connect AA:AA:AA:AA:AA:02"));
    // set up: pair, trust, connect in order; a failing step stops
    button_in(&b.other_rows.borrow()[0], "Set Up").emit_clicked();
    spin("set up", || w.slow.ran("bluetoothctl connect AA:AA:AA:AA:AA:03"));
    let calls = w.slow.calls.borrow().clone();
    let i = calls.iter().position(|c| c == "bluetoothctl pair AA:AA:AA:AA:AA:03").unwrap();
    assert_eq!(calls[i + 1..i + 3], ["bluetoothctl trust AA:AA:AA:AA:AA:03", "bluetoothctl connect AA:AA:AA:AA:AA:03"]);
    settle();
    w.slow.once("bluetoothctl pair", Out::fail("Failed to pair"));
    button_in(&b.other_rows.borrow()[0], "Set Up").emit_clicked();
    spin("pair fails", || w.slow.calls.borrow().iter().filter(|c| c.starts_with("bluetoothctl pair")).count() == 2);
    settle();
    assert_eq!(w.slow.calls.borrow().iter().filter(|c| c.starts_with("bluetoothctl trust")).count(), 1);
    // forget (the trash button)
    let mut c = b.rows.borrow()[1].first_child();
    let mut trash = None;
    while let Some(x) = c {
        let mut stack = vec![x.clone()];
        while let Some(y) = stack.pop() {
            if let Ok(btn) = y.clone().downcast::<gtk::Button>() {
                if btn.icon_name().as_deref() == Some("user-trash-symbolic") {
                    trash = Some(btn);
                }
            }
            let mut k = y.first_child();
            while let Some(z) = k {
                stack.push(z.clone());
                k = z.next_sibling();
            }
        }
        c = x.next_sibling();
    }
    trash.expect("forget button").emit_clicked();
    spin("remove", || w.slow.ran("bluetoothctl remove AA:AA:AA:AA:AA:02"));
    // search
    b.search.emit_clicked();
    assert_eq!(b.search.label().as_deref(), Some("Searching…"));
    spin("scan", || b.search.is_sensitive());
    assert!(w.slow.ran("bluetoothctl --timeout 8 scan on"));
    // power off, no devices, no adapter
    w.sys.first("bluetoothctl --timeout 3 show", Out::ok("Controller x\n\tPowered: no\n"));
    b.power.set_active(false);
    assert!(w.sys.ran("bluetoothctl power off"));
    assert!(b.rows.borrow().is_empty() && !b.mine.is_visible());
    w.sys.first("bluetoothctl --timeout 3 show", Out::ok("Controller x\n\tPowered: yes\n"));
    w.sys.first("bluetoothctl devices", Out::ok(""));
    (win.panel("bluetooth").refresh)();
    assert_eq!(b.others.description().as_deref(), Some("Search to find devices near this computer"));
    w.sys.first("bluetoothctl --timeout 3 show", Out::fail("No default controller available"));
    (win.panel("bluetooth").refresh)();
    assert_eq!(b.status.title(), "No Bluetooth Adapter");
    assert!(!b.power.is_mapped());
    // bluetoothd not running: bluetoothctl is not even asked
    w.sys.first("busctl --system status org.bluez", Out::fail("Failed to get credentials"));
    let asked = w.sys.calls.borrow().len();
    (win.panel("bluetooth").refresh)();
    assert_eq!(b.status.title(), "Bluetooth Is Unavailable");
    assert_eq!(w.sys.calls.borrow().len(), asked + 1);
    win.window.close();
}

fn sound(app: &adw::Application) {
    let w = world("sound");
    w.sys.on("pactl -f json list sinks", Out::ok(r#"[{"name": "spk", "description": "Speakers", "mute": false, "volume": {"front-left": {"value_percent": "40%"}}},
        {"name": "hdmi", "description": "HDMI", "mute": true, "volume": {"front-left": {"value_percent": "90%"}}}]"#));
    w.sys.on("pactl -f json list sources", Out::ok(r#"[{"name": "mic", "description": "Microphone", "mute": true, "volume": {"mono": {"value_percent": "20%"}}}]"#));
    w.sys.on("pactl get-default-sink", Out::ok("spk\n"));
    w.sys.on("pactl get-default-source", Out::ok("mic\n"));
    let win = open(app, &w, "sound");
    let s = win.panel("sound").get::<Sound>();
    assert_eq!(s.output.device.selected(), 0);
    assert_eq!(s.output.volume.value(), 40.0);
    assert!(!s.output.mute.is_active());
    assert!(s.input.mute.is_active() && s.input.volume.value() == 20.0);
    assert!(w.sys.calls.borrow().iter().all(|c| !c.starts_with("pactl set")), "showing changes nothing");
    s.output.volume.set_value(55.0);
    assert!(w.sys.ran("pactl set-sink-volume @DEFAULT_SINK@ 55%"));
    s.input.mute.set_active(false);
    assert!(w.sys.ran("pactl set-source-mute @DEFAULT_SOURCE@ 0"));
    w.sys.first("pactl get-default-sink", Out::ok("hdmi\n"));
    s.output.device.set_selected(1);
    assert!(w.sys.ran("pactl set-default-sink hdmi"));
    settle();
    assert!(s.output.mute.is_active() && s.output.volume.value() == 90.0);
    // no input devices; sound server down
    w.sys.first("pactl -f json list sources", Out::ok("[]"));
    (win.panel("sound").refresh)();
    assert_eq!(s.input.group.description().as_deref(), Some("No devices"));
    assert!(!s.input.volume.is_sensitive());
    // no sound card: PipeWire's placeholder is not a device
    w.sys.first("pactl -f json list sinks", Out::ok(r#"[{"name": "auto_null", "description": "Dummy Output", "mute": false, "volume": {}}]"#));
    w.sys.first("pactl get-default-sink", Out::ok("auto_null\n"));
    (win.panel("sound").refresh)();
    assert!(s.output.group.description().unwrap().contains("No sound card"));
    assert!(s.output.nodes.borrow().is_empty() && !s.output.volume.is_sensitive());
    w.sys.first("pactl info", Out::fail(""));
    (win.panel("sound").refresh)();
    assert!(s.unavailable.is_visible() && !s.output.group.is_visible());
    win.window.close();
}

fn displays(app: &adw::Application) {
    let w = world("displays");
    let win = open(app, &w, "displays");
    let d = win.panel("displays").get::<Displays>();
    assert!(d.unavailable.is_visible() && !d.monitor.is_visible() && !d.changes.reveals_child(), "no Wayfire");

    // two 27" monitors, 1440p and 1080p; the second does not say its size
    let monitors = |first: Value, second: Value| {
        let mode = |w: i64, h: i64, r: i64| json!({"width": w, "height": h, "refresh": r});
        let mut a = json!({"connector": "DP-1", "make": "Dell", "model": "U2724D", "enabled": true, "width": 2560, "height": 1440, "refresh": 59951,
            "scale": 1.0, "transform": "normal", "vrr": false, "vrr_supported": true, "native": mode(2560, 1440, 59951), "inches": null,
            "reported_inches": 27.0, "assumed_inches": 27.0, "x": 0.0, "y": 0.0,
            "modes": [mode(2560, 1440, 59951), mode(2560, 1440, 144000), mode(1920, 1080, 60000)]});
        let mut b = json!({"connector": "HDMI-A-1", "make": "AOC", "model": "27B2 <x>", "enabled": true, "width": 1920, "height": 1080, "refresh": 60000,
            "scale": 1.0, "transform": "normal", "vrr": false, "vrr_supported": false, "native": mode(1920, 1080, 60000), "inches": null,
            "reported_inches": null, "assumed_inches": 22.9, "x": 597.7, "y": 25.0, "modes": [mode(1920, 1080, 60000)]});
        for (m, change) in [(&mut a, first), (&mut b, second)] {
            for (k, v) in change.as_object().unwrap() {
                m[k] = v.clone();
            }
        }
        json!({"result": "ok", "natural_pointer": true, "primary": "DP-1", "mirror": false, "match_scale": false, "pending": false, "monitors": [a, b]})
    };
    *w.desktop.state.borrow_mut() = Some(monitors(json!({}), json!({})));
    (win.panel("displays").refresh)();
    settle();
    assert!(d.mode.is_visible() && d.primary.is_visible());
    assert!(!d.unavailable.is_visible() && d.arrangement.is_visible() && d.between.is_visible());
    assert!(d.vrr.is_visible() && !d.changes.reveals_child() && d.natural.is_active());
    assert!(w.desktop.calls.borrow().is_empty(), "showing changes nothing");
    assert_eq!((d.size.selected(), d.resolution.selected(), d.rate.selected()), (0, 0, 1));

    // the size of the second: no risk, no question
    d.which.set_selected(1);
    settle();
    assert_eq!(d.selected.get(), 1);
    assert!(!d.vrr.is_visible());
    let at27 = SIZES.iter().position(|s| *s == 27.0).unwrap() as u32 + 1;
    d.size.set_selected(at27);
    settle();
    assert!(d.changes.reveals_child());
    d.apply.emit_clicked();
    settle();
    let sent = w.desktop.last("apply");
    assert_eq!((sent["confirm"].as_i64(), sent["monitors"][1]["inches"].as_f64()), (Some(0), Some(27.0)));
    assert!(sent["monitors"][1]["y"].as_f64().unwrap().abs() < 0.5, "as high as the other: {sent}");
    assert!(sent["monitors"][0]["inches"].is_null());
    assert!(!d.changes.reveals_child() && d.dialog.borrow().is_none());
    assert_eq!(d.size.selected(), at27);

    // a size that is not listed
    d.size.set_selected(SIZES.len() as u32 + 1);
    settle();
    assert!(d.inches.is_visible() && d.inches.value() == 27.0);
    d.inches.set_value(26.5);
    settle();
    assert_eq!(d.draft.borrow().monitors[1].inches, Some(26.5));
    d.cancel.emit_clicked();
    settle();
    assert_eq!(d.draft.borrow().monitors[1].inches, Some(27.0));
    assert!(!d.inches.is_visible() && !d.changes.reveals_child());

    // the same size everywhere: the finer one is scaled, and says why
    d.same_size.set_active(true);
    settle();
    assert!((d.draft.borrow().monitors[0].scale - 4.0 / 3.0).abs() < 0.001);
    assert!(d.scale.is_sensitive(), "the coarser one can be chosen");
    d.which.set_selected(0);
    settle();
    assert!(!d.scale.is_sensitive() && d.scale.subtitle().unwrap().contains("27B2 &lt;x&gt;"));
    d.apply.emit_clicked();
    settle();
    assert_eq!(w.desktop.last("apply")["confirm"], 20);
    let ask = d.dialog.borrow().clone().expect("asks to keep it");
    ask.emit_by_name::<()>("response", &[&"keep"]);
    settle();
    w.desktop.last("confirm");
    assert!(d.live.borrow().match_scale && !d.changes.reveals_child());
    d.same_size.set_active(false);
    settle();
    assert_eq!(d.draft.borrow().monitors[0].scale, 1.25);
    d.cancel.emit_clicked();
    settle();

    // resolution, rate, orientation; reverted
    d.resolution.set_selected(1);
    settle();
    assert_eq!(d.draft.borrow().monitors[0].mode.refresh, 60000);
    d.resolution.set_selected(0);
    settle();
    d.rate.set_selected(0);
    d.orientation.set_selected(1);
    settle();
    d.apply.emit_clicked();
    settle();
    let sent = w.desktop.last("apply")["monitors"][0].clone();
    assert_eq!((sent["refresh"].as_i64(), sent["transform"].as_str()), (Some(144000), Some("90")));
    let ask = d.dialog.borrow().clone().unwrap();
    ask.emit_by_name::<()>("response", &[&"revert"]);
    settle();
    w.desktop.last("revert");
    assert_eq!((d.rate.selected(), d.orientation.selected()), (1, 0));

    // refused by the compositor: said, and the draft stays
    d.which.set_selected(1);
    settle();
    d.same_size.set_active(false);
    settle();
    d.which.set_selected(0);
    settle();
    d.scale.set_selected(0);
    settle();
    d.apply.emit_clicked();
    settle();
    assert!(d.changes.reveals_child() && d.dialog.borrow().is_none());
    d.cancel.emit_clicked();
    settle();

    // primary, off (never the last), mirrored
    d.primary.set_selected(1);
    settle();
    assert_eq!(d.draft.borrow().primary, "HDMI-A-1");
    d.on.set_active(false);
    settle();
    assert!(!d.arrangement.is_visible() && !d.between.is_visible() && !d.resolution.is_visible());
    d.which.set_selected(1);
    settle();
    assert!(d.on.is_active() && !d.on.is_sensitive());
    d.cancel.emit_clicked();
    settle();
    d.mode.set_selected(1);
    settle();
    assert!(d.mode.is_visible() && !d.arrangement.is_visible() && !d.resolution.is_visible(), "a mirror follows the primary");
    d.cancel.emit_clicked();
    settle();
    assert!(d.arrangement.is_visible() && d.resolution.is_visible());

    // at once, without Apply
    d.natural.set_active(false);
    assert_eq!(w.desktop.last("set-natural-pointer"), json!({"enabled": false}));
    assert!(!d.changed());

    // the simple view leaves the technical ones out, and a change alone
    d.scale.set_selected(0);
    settle();
    let changed = d.draft.borrow().clone();
    w.cfg.advanced.set(false);
    settle();
    assert!(!d.rate.is_visible() && !d.vrr.is_visible() && !d.natural.is_visible());
    assert!(d.resolution.is_visible() && d.size.is_visible() && d.same_size.is_visible());
    assert!(*d.draft.borrow() == changed && d.changes.reveals_child());
    w.cfg.advanced.set(true);
    d.cancel.emit_clicked();
    settle();

    // one monitor: nothing about several
    let mut one = monitors(json!({}), json!({}));
    one["monitors"].as_array_mut().unwrap().pop();
    *w.desktop.state.borrow_mut() = Some(one);
    (win.panel("displays").refresh)();
    settle();
    assert!(d.monitor.is_visible() && !d.which.is_visible() && !d.on.is_visible() && !d.mode.is_visible() && !d.between.is_visible());
    win.window.close();
}

fn devices(app: &adw::Application) {
    let w = world("devices");
    fixture::computer(&w.cfg.root);
    w.sys.on("udevadm info --export-db", Out::ok(fixture::UDEV));
    let win = open(app, &w, "devices");
    let d = win.panel("devices").get::<Devices>();
    let row = |key: &str| {
        let rows = d.rows.borrow();
        let r = rows.iter().find(|r| r.driven.device.key == key).unwrap_or_else(|| panic!("no {key}"));
        (r.row.clone(), r.switch.clone())
    };
    const HDMI: &str = "pci:10de:0fb9:0000:01:00.1";
    const KEYBOARD: &str = "input:AT_Keyboard:isa0060_serio0_input0";
    assert_eq!(d.groups.borrow().len(), 6);
    let (hdmi, on) = row(HDMI);
    assert_eq!((hdmi.title().as_str(), hdmi.subtitle().as_deref()), ("GP107GL <HDMI> & Audio", Some("NVIDIA Corporation, snd_hda_intel")));
    assert!(on.is_active() && on.is_sensitive());
    let (graphics, locked) = row("pci:10de:1c82:0000:01:00.0");
    assert!(!locked.is_sensitive() && graphics.subtitle().unwrap().contains("the screen is connected"));
    assert!(w.slow.calls.borrow().is_empty(), "showing changes nothing");

    // off
    on.set_active(false);
    assert!(w.slow.ran(&format!("devices disable {HDMI}")));
    assert!(!on.is_sensitive() && !row(KEYBOARD).1.is_sensitive(), "one at a time");
    fixture::put(&w.cfg.root, "sys/bus/pci/devices/0000:01:00.1", &[("driver_override", "splashos-disabled")]);
    spin("switched off", || on.is_sensitive());
    assert!(!on.is_active() && !on.state());
    assert_eq!(hdmi.subtitle().as_deref(), Some("Off"));

    // on, but refused: the switch goes back
    w.slow.once("devices enable", Out::fail("Not authorized\n"));
    on.set_active(true);
    spin("refused", || on.is_sensitive());
    assert!(!on.is_active() && !on.state());

    // input devices ask first
    let (_, keyboard) = row(KEYBOARD);
    keyboard.set_active(false);
    let ask = d.confirm.borrow().clone().expect("asks");
    ask.emit_by_name::<()>("response", &[&"cancel"]);
    settle();
    assert!(keyboard.is_active() && !w.slow.ran("devices disable input"));
    keyboard.set_active(false);
    let ask = d.confirm.borrow().clone().expect("asks");
    ask.emit_by_name::<()>("response", &[&"off"]);
    assert!(w.slow.ran(&format!("devices disable {KEYBOARD}")));
    spin("done", || keyboard.is_sensitive());

    // details; plugged in while the page is open
    adw::prelude::ActionRowExt::activate(&hdmi);
    assert_eq!(d.details.borrow().as_ref().unwrap().dialog.title(), "GP107GL <HDMI> & Audio");
    let before = d.rows.borrow().len();
    fixture::usb(&w.cfg.root, "1-5", ("04b8", "0005"), ["EPSON", "Printer", "1"], &[("07", "01", "02")]);
    spin("noticed", || d.rows.borrow().len() == before + 1);
    win.window.close();
}

/// Drivers that can be installed (src/extra.rs), on the Devices page.
fn extra_drivers(app: &adw::Application) {
    use splash_settings::extra::State;
    let w = world("extra");
    let root = w.cfg.root.clone();
    fixture::computer(&root);
    w.sys.on("udevadm info --export-db", Out::ok(fixture::UDEV));
    let win = open(app, &w, "devices");
    let d = win.panel("devices").get::<Devices>();
    assert!(d.extra.rows.borrow().is_empty(), "nothing to offer");

    // the graphics card has one, and the Wi-Fi stick that has none
    let file = |name: &str| format!(r#"{{"url":"https://x.org/{name}","name":"{name}","sha256":"{}","size":549000000}}"#, "a".repeat(64));
    let one = |name: &str, title: &str, version: &str, bus: &str, vendor: &str| {
        format!(r#"{{"name":"{name}","title":"{title}","maker":"Maker & Co","about":"Faster <graphics>","version":"{version}","license":{{"name":"The License","url":"https://x.org/l"}},"fits":[{{"bus":"{bus}","vendor":"{vendor}"}}],"modules":["m"],"instead":[],"restart":true,"space":1,"recipe":{},"downloads":[{}]}}"#, file("r"), file("d"))
    };
    let list = |version: &str| format!(r#"{{"format":1,"made":1,"drivers":[{},{}]}}"#, one("card", "Graphics Driver", version, "pci", "10de"), one("wifi", "Wi-Fi Driver", version, "usb", "0bda"));
    fixture::put(&root, "var/lib/splashos/drivers", &[("index.json", &list("1.0"))]);
    spin("offered", || !d.extra.rows.borrow().is_empty());
    let row = |name: &str| {
        let rows = d.extra.rows.borrow();
        let r = rows.iter().find(|r| r.offer.driver.name == name).unwrap_or_else(|| panic!("no {name}"));
        (r.row.clone(), r.act.clone(), r.remove.clone())
    };
    let state = |name: &str| d.extra.rows.borrow().iter().find(|r| r.offer.driver.name == name).unwrap().offer.state.clone();
    let (card, act, remove) = row("card");
    assert_eq!((card.title().as_str(), card.subtitle().as_deref(), act.label().as_deref()), ("Graphics Driver", Some("Faster <graphics>"), Some("Install")));
    assert!(!remove.is_visible());
    (win.panel("devices").refresh)();
    let stick = d.rows.borrow().iter().find(|r| r.driven.device.key.starts_with("usb:0bda")).unwrap().row.clone();
    assert!(stick.subtitle().unwrap().contains("additional driver"));
    assert_eq!(d.summary.subtitle().as_deref(), Some("A driver can be installed"));

    if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
        std::thread::sleep(Duration::from_millis(400));
        settle();
        let _ = std::process::Command::new("import").args(["-window", "root"]).arg(PathBuf::from(dir).join("drivers.png")).status();
    }
    // all of them without a question: on, until somebody does not want that
    let auto = &d.extra.auto;
    assert!(auto.is_active() && !w.slow.ran("drivers"));
    auto.set_active(false);
    fixture::put(&root, "var/lib/splashos/drivers", &[("by-hand", "")]);
    spin("off", || auto.is_sensitive());
    assert!(!auto.is_active() && w.slow.ran("drivers auto off"));
    w.slow.once("drivers auto", Out::fail("no\n"));
    auto.set_active(true);
    spin("refused", || auto.is_sensitive());
    assert!(!auto.is_active() && w.slow.ran("drivers auto on"));
    std::fs::remove_file(root.join("var/lib/splashos/drivers/by-hand")).unwrap();
    spin("on", || auto.is_active());
    w.slow.calls.borrow_mut().clear();

    // the license first; cancelled
    act.emit_clicked();
    let ask = d.extra.confirm.borrow().clone().expect("asks");
    assert!(ask.body().contains("license") && ask.body().contains("Maker & Co") && ask.body().contains("restart") && ask.extra_child().is_some());
    ask.emit_by_name::<()>("response", &[&"cancel"]);
    settle();
    assert!(!w.slow.ran("drivers"));

    // agreed; how far it is comes from the helper's file
    act.emit_clicked();
    let ask = d.extra.confirm.borrow().clone().expect("asks");
    ask.emit_by_name::<()>("response", &[&"yes"]);
    assert!(w.slow.ran("drivers install card"));
    assert!(matches!(state("card"), State::Busy(..)) && !act.is_visible() && !row("wifi").1.is_sensitive(), "one at a time");
    spin("done", || row("wifi").1.is_sensitive());
    fixture::put(&root, "proc/77", &[("x", "")]);
    fixture::put(&root, "run/splashos/drivers", &[("card.json", r#"{"pid":77,"step":"Downloading…","part":0.5}"#)]);
    spin("progress", || card.subtitle().as_deref() == Some("Downloading…"));

    // installed: a restart
    std::fs::remove_file(root.join("run/splashos/drivers/card.json")).unwrap();
    fixture::put(&root, "var/lib/splashos/drivers/card.new", &[("driver.json", &one("card", "Graphics Driver", "1.0", "pci", "10de"))]);
    spin("installed", || act.label().as_deref() == Some("Restart") && act.is_visible());
    act.emit_clicked();
    assert!(w.slow.ran("reboot now"));

    // at work, with a newer version
    std::fs::rename(root.join("var/lib/splashos/drivers/card.new"), root.join("var/lib/splashos/drivers/card")).unwrap();
    fixture::put(&root, "run/splashos/drivers", &[("card.on", "1.0")]);
    spin("works", || card.subtitle().as_deref() == Some("Installed, version 1.0"));
    fixture::put(&root, "var/lib/splashos/drivers", &[("index.json", &list("2.0"))]);
    spin("update", || act.label().as_deref() == Some("Update") && act.is_visible());

    // away
    remove.emit_clicked();
    let ask = d.extra.confirm.borrow().clone().expect("asks");
    w.slow.once("drivers remove card", Out::fail("It is in use\n"));
    ask.emit_by_name::<()>("response", &[&"yes"]);
    assert!(w.slow.ran("drivers remove card"));
    spin("refused", || remove.is_visible() && remove.is_sensitive());
    win.window.close();
}

fn drivers(app: &adw::Application) {
    let w = world("drivers");
    fixture::computer(&w.cfg.root);
    const CARD: &str = "pci:8086:1c20:0000:00:1b.0";
    fixture::put(&w.cfg.root, "sys/bus/pci/devices/0000:00:1b.0", &[("modalias", "pci:card")]);
    w.sys.on("udevadm info --export-db", Out::ok(fixture::UDEV));
    w.sys.on("modprobe -R pci:card", Out::ok("snd_sof_pci\nsnd_hda_intel\n"));
    w.sys.on("modinfo -- snd_sof_pci", Out::ok("description:    SOF <new>\n"));
    let win = open(app, &w, "drivers");
    let d = win.panel("devices").get::<Devices>();
    let row = |key: &str| d.rows.borrow().iter().find(|r| r.driven.device.key.starts_with(key)).unwrap_or_else(|| panic!("no {key}")).row.clone();
    assert!(win.panels.iter().all(|p| p.id != "drivers"), "part of Devices");
    // the Wi-Fi stick has no driver: first, and counted
    assert_eq!(d.summary.title(), "One device needs attention");
    assert!(d.summary.subtitle().unwrap().contains("newer version"));
    assert_eq!(d.groups.borrow()[0].title(), "Needs Attention");
    assert!(row("usb:0bda").subtitle().unwrap().contains("no driver"));
    assert_eq!(row(CARD).subtitle().as_deref(), Some("Intel Corporation, snd_hda_intel"));

    // another driver, refused, then done
    adw::prelude::ActionRowExt::activate(&row(CARD));
    let t = d.details.borrow().clone().expect("open");
    assert!(t.choice.is_visible() && t.choice.is_sensitive() && t.technical.is_visible());
    assert_eq!((t.choice.selected(), t.status.subtitle().as_deref()), (0, Some("Works")));
    assert!(w.slow.calls.borrow().is_empty(), "showing changes nothing");
    w.slow.once("devices driver", Out::fail("snd_sof_pci does not work with this device\n"));
    t.choice.set_selected(1);
    assert!(w.slow.ran(&format!("devices driver {CARD} snd_sof_pci")) && !t.choice.is_sensitive());
    spin("refused", || t.choice.is_sensitive());
    assert_eq!(t.choice.selected(), 0, "the system's word");
    fixture::put(&w.cfg.root, "var/lib/splashos/devices", &[("drivers", &format!("{CARD}\tsnd_sof_pci\n"))]);
    t.choice.set_selected(1);
    spin("changed", || t.choice.is_sensitive());
    assert_eq!(t.choice.selected(), 1);
    // the fixture's kernel still has the old one
    assert!(t.status.subtitle().unwrap().contains("another driver took over"));
    adw::prelude::ActionRowExt::activate(&t.restart);
    assert!(w.slow.ran(&format!("devices restart {CARD}")));
    spin("restarted", || t.restart.is_sensitive());
    t.dialog.force_close();
    spin("closed", || d.details.borrow().is_none());

    // the graphics card keeps its driver
    adw::prelude::ActionRowExt::activate(&row("pci:10de:1c82"));
    let t = d.details.borrow().clone().expect("open");
    assert!(!t.restart.is_sensitive() && !t.choice.is_visible());
    t.dialog.force_close();

    // simple: the names everybody knows
    let many = d.rows.borrow().len();
    win.advanced.set_active(false);
    settle();
    assert!(d.rows.borrow().len() < many && d.groups.borrow().len() == 2);
    assert_eq!(row(CARD).title(), "Built-in Sound");
    win.window.close();
}

fn storage(app: &adw::Application) {
    use disk_fixture::{computer, CMDLINE};
    use splash_settings::panels::disks::Disks;
    let w = world("storage");
    let df = |left: u64| {
        w.sys.first("df -B1", Out::ok(&format!("Used Avail Mounted on\n100000000000 {left}000000 /var\n")));
    };
    w.sys.on("busctl --json=short call org.freedesktop.UDisks2", Out::ok(&computer().json())).file("/proc/cmdline", CMDLINE);
    df(400_000);
    let store = |here: &[(&str, u64)], away: &[(&str, u64)], unused: u64| {
        let all = |l: &[(&str, u64)]| l.iter().map(|(n, mb)| json!({"id": format!("test.{n}"), "name": n, "icon": null, "size": mb * 1_000_000, "data": 2_000_000, "offload": *n != "Tool"})).collect::<Vec<_>>();
        w.slow.first("splash-store --storage", Out::ok(&json!({"apps": all(here), "offloaded": all(away), "unused": {"count": 1, "size": unused * 1_000_000}}).to_string()));
    };
    let mut here = vec![("Game <3>", 3000), ("Tool", 2000), ("Draw", 400), ("Film", 300), ("Mail", 200), ("Notes", 100), ("Maps", 90)];
    store(&here, &[], 700);
    w.slow.on("du -s -B1", Out::ok("80000000\t/x\n"));
    let win = open(app, &w, "disks");
    let s = win.panel("disks").get::<Disks>().storage.clone();
    let ideas = || s.idea_rows.borrow().iter().map(|r| r.0.clone()).collect::<Vec<_>>();
    let apps = || s.app_rows.borrow().iter().map(|r| (r.0.clone(), r.2.as_ref().and_then(|b| b.label()).unwrap_or_default().to_string())).collect::<Vec<_>>();
    // (not in one go: pressing one makes new rows)
    let press = |id: &str| {
        let b = s.app_rows.borrow().iter().find(|r| r.0 == id).unwrap().2.clone().unwrap();
        b.emit_clicked();
    };

    // there is room: only what nobody misses
    spin("the store", || s.apps.is_visible());
    assert_eq!(ideas(), ["*unused", "*trash"]);
    assert_eq!(s.ideas.description().unwrap_or_default(), "");
    assert_eq!(apps().len(), 5);
    assert_eq!(apps()[..2], [("test.Game <3>".to_string(), "Offload".to_string()), ("test.Tool".into(), "".into())], "a tool cannot come back");
    assert_eq!(s.more.title(), "Show All 7 Apps");
    s.more.emit_by_name::<()>("activated", &[]);
    assert_eq!(apps().len(), 7);
    assert!(!w.slow.ran("splash-store --offload") && !w.slow.ran("splash-store --clean") && !w.slow.ran("gio"), "showing changes nothing");

    // almost full: the largest apps too
    df(2_000);
    (win.panel("disks").refresh)();
    spin("it is almost full", || s.ideas.description().is_some_and(|d| d.contains("2.0 GB is left")));
    assert_eq!(ideas(), ["test.Game <3>", "*unused", "test.Draw", "test.Film", "*trash"]);

    // the Store that is open does it later
    let first = s.idea_rows.borrow()[0].2.clone();
    first.emit_clicked();
    spin("offloading", || w.slow.ran("splash-store --offload test.Game <3>"));
    assert!(!s.idea_rows.borrow()[0].2.is_sensitive(), "not twice");
    let game = here.remove(0);
    store(&here, &[game], 700);
    df(5_000);
    spin("offloaded", || !ideas().contains(&"test.Game <3>".into()) && apps().last().unwrap().1 == "Download");
    spin("the disk too", || s.ideas.description().is_some_and(|d| d.contains("5.0 GB is left")));
    assert!(s.app_rows.borrow().last().unwrap().1.subtitle().unwrap().contains("Offloaded, 3.0 GB saved"));
    press("test.Game <3>");
    spin("restoring", || w.slow.ran("splash-store --restore test.Game <3>"));
    here.insert(0, game);
    store(&here, &[], 700);
    spin("back", || apps()[0] == ("test.Game <3>".to_string(), "Offload".to_string()));

    // the Store cannot: it can be tried again
    w.slow.once("splash-store --offload", Out::fail("no"));
    press("test.Draw");
    assert!(!s.app_rows.borrow().iter().find(|r| r.0 == "test.Draw").unwrap().2.as_ref().unwrap().is_sensitive());
    spin("not offloaded", || s.app_rows.borrow().iter().find(|r| r.0 == "test.Draw").unwrap().2.as_ref().unwrap().is_sensitive());

    // leftovers; the trash only after a question
    let button = |key: &str| s.idea_rows.borrow().iter().find(|r| r.0 == key).unwrap().2.clone();
    store(&here, &[], 0);
    button("*unused").emit_clicked();
    spin("cleaned", || w.slow.ran("splash-store --clean") && !ideas().contains(&"*unused".into()));
    for (r, ran) in [("cancel", false), ("ok", true)] {
        button("*trash").emit_clicked();
        let q = s.question.borrow().clone().unwrap();
        spin("asked", || q.is_mapped());
        settle();
        w.slow.first("du -s -B1", Out::ok(if ran { "4096\t/x\n" } else { "80000000\t/x\n" }));
        q.emit_by_name_with_details::<()>("response", glib::Quark::from_str(r), &[&r]);
        q.force_close();
        settle();
        spin("the answer", || ideas().contains(&"*trash".into()) != ran);
        assert_eq!(w.slow.ran("gio trash --empty"), ran);
    }

    // a Store that cannot tell
    w.slow.first("splash-store --storage", Out::fail("Unknown option --storage"));
    (win.panel("disks").refresh)();
    spin("nothing to show", || !s.apps.is_visible() && !s.ideas.is_visible());
    win.window.close();
    settle();
}

/// What the labels below `w` say, from the top.
fn texts(w: &gtk::Widget) -> Vec<String> {
    let mut all: Vec<String> = w.downcast_ref::<gtk::Label>().map(|l| l.text().to_string()).into_iter().collect();
    let mut c = w.first_child();
    while let Some(x) = c {
        all.extend(texts(&x));
        c = x.next_sibling();
    }
    all
}

fn sidebar(app: &adw::Application) {
    let w = world("sidebar");
    let win = open(app, &w, "network");
    let headings = || {
        let rows: Vec<gtk::ListBoxRow> = (0..).map_while(|i| win.sidebar.row_at_index(i)).filter(|r| r.is_visible()).collect();
        rows.iter().filter_map(|r| Some((r.header()?.downcast::<gtk::Label>().ok()?.text().to_string(), win.panels[r.index() as usize].id.clone()))).collect::<Vec<_>>()
    };
    settle();
    let shown = headings();
    let names: Vec<&str> = shown.iter().map(|h| h.0.as_str()).filter(|n| *n != "Apps").collect();
    assert_eq!(names, ["Connections", "Hardware", "Personalization", "Accounts & Privacy", "System"], "each once");
    assert_eq!(win.panels[0].id, "updates", "at the top, without a heading");
    assert!(shown.contains(&("Connections".into(), "network".into())));
    // the last page is below the edge
    let last = win.sidebar.row_at_index(win.panels.iter().position(|p| p.id == "about").unwrap() as i32).unwrap();
    let scroller = win.sidebar.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();
    let in_sight = || last.compute_bounds(&scroller).is_some_and(|b| b.y() >= 0.0 && b.y() + b.height() <= scroller.height() as f32);
    assert!(!in_sight());
    win.show("about");
    spin("scrolled to it", in_sight);
    // a page that goes away takes no heading with it
    w.cfg.advanced.set(false);
    settle();
    assert_eq!(headings(), shown);
    win.window.close();
    settle();
}

fn disks(app: &adw::Application) {
    use disk_fixture::{computer, Computer, CMDLINE, DF};
    use splash_settings::panels::disks::{Disks, VolumeRow};
    const BUS: &str = "busctl --json=short call org.freedesktop.UDisks2";
    let w = world("disks");
    let now = |c: &Computer| {
        w.sys.first(BUS, Out::ok(&c.json()));
    };
    now(&computer());
    w.sys.on("df -B1", Out::ok(DF)).file("/proc/cmdline", CMDLINE).command("mkfs.vfat").command("mkfs.ext4").command("resize2fs");
    let win = open(app, &w, "disks");
    let p = win.panel("disks").get::<Disks>();
    let act = |device: &str, id: &str| {
        let row = p.groups.borrow().iter().flat_map(|g| &g.volumes).find(|v| v.volume.device == device).and_then(|v| v.actions.iter().find(|a| a.0 == id)).unwrap_or_else(|| panic!("no {id} of {device}")).1.clone();
        adw::prelude::ActionRowExt::activate(&row);
    };
    let actions = |device: &str| p.groups.borrow().iter().flat_map(|g| &g.volumes).find(|v| v.volume.device == device).map(|v: &VolumeRow| v.actions.iter().map(|a| a.0).collect::<Vec<_>>()).unwrap();
    let answer = |r: &str| {
        let q = p.question.borrow().clone().expect("a question");
        spin("asked", || q.is_mapped());
        settle();
        q.emit_by_name_with_details::<()>("response", glib::Quark::from_str(r), &[&r]);
        q.force_close();
    };
    let idle = || spin("done", || !p.busy.get());
    let shown = || p.groups.borrow().iter().map(|g| (g.disk.name.clone(), g.volumes.len(), g.erase.is_visible(), g.eject.is_visible())).collect::<Vec<_>>();
    assert_eq!(shown(), [("Fast <SSD>".into(), 5, false, false), ("New Disk".into(), 0, true, false), ("disk.img".into(), 1, true, false), ("Kingston DataTraveler".into(), 1, true, true)]);
    // what the system needs has nothing to choose
    assert!(actions("/dev/nvme0n1p3").is_empty() && actions("/dev/nvme0n1p4").is_empty());
    assert_eq!(actions("/dev/nvme0n1p5"), ["mount", "rename", "check", "resize", "format", "delete"]);
    assert_eq!(actions("/dev/sda1"), ["open", "unmount", "rename", "check", "format", "delete"]);
    assert!(w.udisks.calls.borrow().is_empty(), "showing changes nothing");
    let subtitle = |device: &str| p.groups.borrow().iter().flat_map(|g| &g.volumes).find(|v| v.volume.device == device).unwrap().row.subtitle().to_string();
    assert_eq!(subtitle("/dev/sda1"), "FAT · 1.0 GB of 8.6 GB used, 7.5 GB free");
    w.sys.first("df -B1", Out::ok("Used Avail Mounted on\n8000000000 500000000 /run/media/me/My Stick\n"));
    (win.panel("disks").refresh)();
    assert!(subtitle("/dev/sda1").starts_with("Almost full · "));
    assert!(texts(p.page.upcast_ref()).iter().any(|t| t == "95 %"));

    // unmounting; refused
    act("/dev/sda1", "unmount");
    assert!(p.busy.get() && p.banner.is_revealed());
    let mut c = computer();
    c.mounts("sda1", &[]);
    now(&c);
    idle();
    assert_eq!(w.udisks.methods(), ["Filesystem.Unmount"]);
    assert!(!p.banner.is_revealed() && actions("/dev/sda1").contains(&"mount"));
    now(&computer());
    (win.panel("disks").refresh)();
    w.udisks.replies.borrow_mut().push(Err("target is busy".into()));
    act("/dev/sda1", "format");
    let f = p.last_form.borrow().upgrade().expect("a form");
    assert!(!f.dialog.is_response_enabled("ok") && !f.size.is_visible(), "asks first");
    f.sure.set_active(true);
    f.name.set_text("too long a name");
    assert!(!f.dialog.is_response_enabled("ok") && f.problem.text().contains("11"));
    f.name.set_text("PHOTOS");
    assert!(f.dialog.is_response_enabled("ok"));
    answer("ok");
    idle();
    assert_eq!(w.udisks.methods(), ["Filesystem.Unmount"], "not formatted while in use");

    // cancelled; then done
    act("/dev/sda1", "delete");
    answer("cancel");
    settle();
    assert!(w.udisks.methods().is_empty());
    act("/dev/sda1", "delete");
    answer("ok");
    idle();
    assert_eq!(w.udisks.methods(), ["Filesystem.Unmount", "Partition.Delete"]);

    // errors are repaired when somebody wants that
    w.udisks.replies.borrow_mut().push(Ok((false,).to_variant()));
    act("/dev/nvme0n1p5", "check");
    idle();
    assert_eq!(w.udisks.methods(), ["Filesystem.Check"]);
    answer("ok");
    idle();
    assert_eq!(w.udisks.methods(), ["Filesystem.Repair"]);

    act("/dev/sda1", "rename");
    answer("ok");
    idle();
    assert_eq!(w.udisks.methods(), ["Filesystem.Unmount", "Filesystem.SetLabel", "Filesystem.Mount"]);

    // another size: only when it is another one
    let resize = |gb: Option<f64>| {
        act("/dev/nvme0n1p5", "resize");
        let f = p.last_resize.borrow().upgrade().expect("a dialog");
        assert!(!f.dialog.is_response_enabled("ok"), "as it is");
        f.size.set_value(gb.unwrap_or(f64::MAX));
        assert!(f.dialog.is_response_enabled("ok"), "{}", f.note.text());
        let note = f.note.text().to_string();
        answer("ok");
        idle();
        let sizes: Vec<u64> = w.udisks.calls.take().iter().filter(|c| c.method == "Partition.Resize").map(|c| c.params.child_value(0).get().unwrap()).collect();
        (note, sizes)
    };
    let (note, sizes) = resize(Some(100.0));
    assert!(note.contains("smaller") && note.contains("Mount it first"), "{note}");
    assert_eq!(sizes, [(100_000_000_000 >> 20) << 20]);
    let (note, sizes) = resize(None);
    assert!(note.contains("larger"), "{note}");
    assert_eq!(sizes, [(361 << 30) - (1 << 20)], "all of the free space");

    // part of the free space, and all of it
    let new = |size: Option<f64>| {
        let b = p.groups.borrow()[3].free[0].1.clone();
        b.emit_clicked();
        let f = p.last_form.borrow().upgrade().expect("a form");
        assert!(f.size.is_visible() && f.dialog.is_response_enabled("ok"));
        if let Some(s) = size {
            f.size.set_value(s);
        }
        answer("ok");
        idle();
        let calls = w.udisks.calls.take();
        assert_eq!((calls.len(), calls[0].method), (1, "PartitionTable.CreatePartitionAndFormat"));
        calls[0].params.child_value(1).get::<u64>().unwrap()
    };
    assert_eq!(new(Some(2.0)), (2_000_000_000 >> 20) << 20);
    assert_eq!(new(None), (8 << 30) - (1 << 20));

    // another stick in the same place, between the question and the answer
    let erase = p.groups.borrow()[3].erase.clone();
    erase.emit_clicked();
    p.last_form.borrow().upgrade().unwrap().sure.set_active(true);
    let mut c = computer();
    c.set(disk_fixture::STICK, "Drive", &[("Serial", json!("K2"))]);
    now(&c);
    answer("ok");
    settle();
    assert!(w.udisks.methods().is_empty() && !p.busy.get(), "not the one that was meant");
    let erase = p.groups.borrow()[3].erase.clone();
    erase.emit_clicked();
    p.last_form.borrow().upgrade().unwrap().sure.set_active(true);
    answer("ok");
    idle();
    assert_eq!(w.udisks.methods(), ["Filesystem.Unmount", "Block.Format", "PartitionTable.CreatePartitionAndFormat"]);
    let eject = p.groups.borrow()[3].eject.clone();
    eject.emit_clicked();
    idle();
    assert_eq!(w.udisks.methods(), ["Filesystem.Unmount", "Drive.PowerOff"]);

    // simple: no images, small partitions, free space
    win.advanced.set_active(false);
    settle();
    assert_eq!(shown(), [("Fast <SSD>".into(), 3, false, false), ("New Disk".into(), 0, true, false), ("Kingston DataTraveler".into(), 1, true, true)]);
    assert!(p.groups.borrow().iter().all(|g| g.free.is_empty()));
    assert_eq!(actions("/dev/sda1"), ["open", "unmount", "rename", "format"]);

    // a volume stays open; without udisks the page says so
    p.groups.borrow()[2].volumes[0].row.set_expanded(true);
    let mut c = computer();
    c.mounts("sda1", &[]);
    now(&c);
    w.sys.file("/proc/self/mountinfo", "changed");
    spin("noticed", || actions("/dev/sda1").contains(&"mount"));
    assert!(p.groups.borrow()[2].volumes[0].row.is_expanded());
    w.sys.first(BUS, Out::fail("gone"));
    (win.panel("disks").refresh)();
    assert!(p.groups.borrow().is_empty());
    win.window.close();
}

fn partitions(app: &adw::Application) {
    use disk_fixture::{computer, CMDLINE, DF};
    use splash_settings::disks::{mover, ARRANGE};
    use splash_settings::panels::disks::{Disks, Editor};
    use splash_settings::panels::partmap::Grip;
    const G: u64 = 1 << 30;
    let w = world("partitions");
    w.sys.on("busctl --json=short call org.freedesktop.UDisks2", Out::ok(&computer().json())).on("df -B1", Out::ok(DF)).file("/proc/cmdline", CMDLINE);
    for tool in ["resize2fs", "sfdisk", "splash-disks"] {
        w.sys.command(tool);
    }
    w.sys.uid.set(1000);
    w.sys.on("pkexec --disable-internal-agent /usr/bin/splash-disks usage", Out::ok("/dev/nvme0n1p5 21474836480 182536110080\n"));
    let win = open(app, &w, "disks");
    let p = win.panel("disks").get::<Disks>();
    let editor = || -> Rc<Editor> { p.groups.borrow()[0].editor.clone().expect("a map") };
    let debian = p.groups.borrow()[0].disk.volumes().last().unwrap().path.clone();
    spin("drawn", || editor().map.width() > 200);
    let e = editor();
    assert!(!e.apply.is_visible() && e.summary.text().contains("Drag"));
    let (from, to) = e.map.spot(&debian).unwrap();
    let middle = (from + to) / 2.0;
    assert_eq!([from + 2.0, middle, to - 2.0, to + 4.0, 3.0].map(|x| e.map.grip_at(x).map(|g| g.1)), [Some(Some(Grip::Start)), Some(Some(Grip::All)), Some(Some(Grip::End)), None, Some(None)], "the first one is the system's");
    // the edge follows the pointer
    let drag = |x: f64, dx: f64| {
        assert!(editor().map.begin(x));
        editor().map.update(dx / 2.0);
        editor().map.update(dx);
        editor().map.end();
    };
    drag(to - 2.0, -60.0);
    let now = e.map.spot(&debian).unwrap();
    assert!((now.0 - from).abs() < 0.01 && (now.1 - (to - 60.0)).abs() < 1.0, "{now:?}");
    assert!(e.apply.is_visible() && e.summary.text().starts_with("debian: 214.7 GB → "), "{}", e.summary.text());
    e.undo.emit_clicked();
    assert!(!e.apply.is_visible() && e.map.wanted().is_empty());
    assert!(!e.map.begin(3.0));
    // to the very end of the disk
    drag(middle, 5000.0);
    assert_eq!(e.map.wanted()[0].end(), 500 * G - (1 << 20));
    assert!(e.summary.text().contains("later"), "{}", e.summary.text());
    // it is still wanted when the page is made again
    w.sys.file("/proc/self/mountinfo", "changed");
    w.sys.first("df -B1", Out::ok("Used Avail Mounted on\n8000000000 500000000 /run/media/me/My Stick\n"));
    (win.panel("disks").refresh)();
    assert!(!Rc::ptr_eq(&e, &editor()) && editor().map.wanted() == e.map.wanted());
    let answer = |r: &str| {
        let q = p.question.borrow().clone().expect("a question");
        spin("asked", || q.is_mapped());
        settle();
        let text = q.body().to_string();
        q.emit_by_name_with_details::<()>("response", glib::Quark::from_str(r), &[&r]);
        q.force_close();
        text
    };
    editor().apply.emit_clicked();
    answer("cancel");
    settle();
    assert!(w.udisks.methods().is_empty() && editor().apply.is_visible());
    editor().apply.emit_clicked();
    let text = answer("ok");
    assert!(text.contains("214.7 GB has to be moved") && !text.contains("restarts"), "{text}");
    spin("done", || !p.busy.get());
    assert_eq!(w.udisks.methods(), [ARRANGE]);
    editor().undo.emit_clicked();

    // with numbers: goes to the map
    let row = p.groups.borrow()[0].volumes.last().unwrap().actions.iter().find(|a| a.0 == "resize").unwrap().1.clone();
    adw::prelude::ActionRowExt::activate(&row);
    let f = p.last_resize.borrow().upgrade().expect("a dialog");
    assert!(f.before.is_visible() && !f.dialog.is_response_enabled("ok"), "{}", f.note.text());
    f.before.set_value(50.0);
    f.size.set_value(100.0);
    assert!(f.dialog.is_response_enabled("ok"), "{}", f.note.text());
    answer("ok");
    let place = editor().map.wanted().remove(0);
    assert_eq!((place.offset, place.size), (139 * G + (50_000_000_000 >> 20 << 20), 100_000_000_000 >> 20 << 20));
    editor().undo.emit_clicked();

    // what SplashOS uses: at the next start
    let data = p.groups.borrow()[0].disk.volumes().nth(3).unwrap().path.clone();
    let (from, _) = editor().map.spot(&data).unwrap();
    drag(from + 2.0, 40.0);
    w.udisks.replies.borrow_mut().push(Ok(("SCHEDULED",).to_variant()));
    editor().apply.emit_clicked();
    w.sys.file(mover::SCHEDULED, "Your Files and Apps\n");
    assert!(answer("ok").contains("when the computer restarts"));
    spin("done", || !p.busy.get());
    settle();
    assert_eq!(w.udisks.methods(), [ARRANGE], "nothing is unmounted");
    answer("cancel");
    assert!(!w.slow.ran("reboot now"));
    assert!(!editor().map.begin(middle), "one at a time");
    let waiting = p.waiting.take().unwrap();
    assert_eq!(waiting.row.subtitle().unwrap(), "Your Files and Apps");
    waiting.restart.emit_clicked();
    spin("restarts", || w.slow.ran("reboot now"));
    waiting.cancel.emit_clicked();
    spin("cancelled", || w.slow.ran("pkexec /usr/bin/splash-disks cancel"));
    win.window.close();
    settle();
}

fn password(app: &adw::Application) {
    use splash_settings::polkit::Question;
    let w = world("password");
    let win = open(app, &w, "disks");
    let ask = |wrong: bool, text: &str, r: &'static str| {
        let q = Question::new("To erase <a disk>", "Max <W>", wrong);
        let (dialog, password) = (q.dialog.clone(), q.password.clone());
        assert_eq!((password.title().as_str(), dialog.body().as_str()), ("Password of Max &lt;W&gt;", "To erase <a disk>"));
        let said: Rc<std::cell::RefCell<Option<Option<String>>>> = Rc::default();
        let (s, over) = (said.clone(), win.window.clone());
        glib::spawn_future_local(async move {
            let a = q.answer(over.upcast_ref()).await;
            s.replace(Some(a));
        });
        spin("asked", || dialog.is_mapped());
        settle();
        password.set_text(text);
        dialog.emit_by_name_with_details::<()>("response", glib::Quark::from_str(r), &[&r]);
        dialog.force_close();
        spin("answered", || said.borrow().is_some());
        assert_eq!(password.text(), "", "not kept");
        said.take().unwrap()
    };
    assert_eq!(ask(false, "a b", "ok"), Some("a b".into()));
    assert_eq!(ask(true, "a b", "cancel"), None);
    win.window.close();
}

fn simple(app: &adw::Application) {
    let w = world("simple");
    fixture::computer(&w.cfg.root);
    w.sys.on("udevadm info --export-db", Out::ok(fixture::UDEV));
    w.cfg.advanced.set(false);
    let win = open(app, &w, "devices");
    assert!(!win.advanced.is_active());
    let d = win.panel("devices").get::<Devices>();
    let shown = || d.rows.borrow().iter().map(|r| r.row.title().to_string()).collect::<Vec<_>>();
    assert_eq!(shown(), ["802.11n NIC", "Built-in Sound", "HD Webcam Microphone", "Headset", "Monitor Sound", "HD Webcam"]);
    assert_eq!(d.groups.borrow().len(), 2);
    let mic = d.rows.borrow()[2].row.clone();
    assert_eq!(mic.subtitle().as_deref(), Some("The microphone in the camera"));
    assert!(d.rows.borrow()[0].row.subtitle().unwrap().contains("no driver"));
    adw::prelude::ActionRowExt::activate(&mic);
    let t = d.details.borrow().clone().expect("open");
    assert!(t.restart.is_visible() && !t.technical.is_visible() && !t.choice.is_visible());
    spin("shown", || t.dialog.is_mapped());
    settle();
    t.dialog.force_close();
    spin("closed", || d.details.borrow().is_none());
    assert!(!win.panel("about").get::<About>().kernel.is_visible());
    assert!(!win.panel("updates").get::<Updates>().file_group.is_visible());

    // what is off is always there
    fixture::put(&w.cfg.root, "sys/class/input/input0", &[("inhibited", "1")]);
    (win.panel("devices").refresh)();
    assert!(shown().contains(&"AT Keyboard".to_string()));

    // the other view, at once and remembered
    win.advanced.set_active(true);
    settle();
    assert!(d.groups.borrow().len() == 6 && d.rows.borrow()[0].row.is_activatable());
    assert!(shown().contains(&"GP107GL <HDMI> & Audio".to_string()));
    assert!(win.panel("about").get::<About>().kernel.is_visible() && win.panel("updates").get::<Updates>().file_group.is_visible());
    assert!(splash_settings::advanced::Advanced::load(&w.tmp.path("home/settings.json")).on());
    win.window.close();
}

fn appearance(app: &adw::Application) {
    let w = world("look");
    w.sys.on("gsettings get org.gnome.desktop.interface color-scheme", Out::ok("'prefer-dark'\n"));
    w.sys.on("gsettings get org.gnome.desktop.interface accent-color", Out::ok("'green'\n"));
    let win = open(app, &w, "appearance");
    let a = win.panel("appearance").get::<Appearance>();
    assert!(a.dark.is_active() && !a.light.is_active());
    assert!(a.accents[2].is_active());
    assert!(!w.sys.ran("gsettings set"));
    a.light.set_active(true);
    assert!(w.sys.ran("gsettings set org.gnome.desktop.interface color-scheme default"));
    a.dark.set_active(true);
    assert!(w.sys.ran("gsettings set org.gnome.desktop.interface color-scheme prefer-dark"));
    a.accents[7].set_active(true);
    assert!(w.sys.ran("gsettings set org.gnome.desktop.interface accent-color purple"));
    // off, and on again with the color it had
    assert!(!a.colored.is_visible(), "a schema without none");
    w.sys.on("gsettings range org.gnome.desktop.interface accent-color", Out::ok("enum\n'blue'\n'none'\n"));
    w.sys.first("gsettings get org.gnome.desktop.interface accent-color", Out::ok("'purple'\n"));
    (win.panel("appearance").refresh)();
    assert!(a.colored.is_visible() && a.colored.is_active());
    a.colored.set_active(false);
    assert!(w.sys.ran("gsettings set org.gnome.desktop.interface accent-color none") && !a.swatches.is_visible());
    w.sys.calls.borrow_mut().clear();
    a.colored.set_active(true);
    assert!(w.sys.ran("gsettings set org.gnome.desktop.interface accent-color purple") && a.swatches.is_visible());
    w.sys.calls.borrow_mut().clear();
    w.sys.first("gsettings get org.gnome.desktop.interface accent-color", Out::ok("'none'\n"));
    (win.panel("appearance").refresh)();
    assert!(!a.colored.is_active() && !a.swatches.is_visible() && !w.sys.ran("gsettings set"));
    w.sys.first("gsettings get org.gnome.desktop.interface accent-color", Out::fail("No such key"));
    (win.panel("appearance").refresh)();
    assert!(!a.accent_group.is_visible());

    // effects: all of them at first
    w.sys.on("gsettings get org.gnome.desktop.interface enable-animations", Out::ok("true\n"));
    w.sys.on("gsettings get com.splashos.desktop reduced-graphics", Out::ok("false\n"));
    w.sys.calls.borrow_mut().clear();
    (win.panel("appearance").refresh)();
    assert!(!a.less_motion.is_active() && a.less_graphics.is_visible() && !a.less_graphics.is_active());
    assert!(!w.sys.ran("gsettings set"), "showing them changes nothing");
    a.less_motion.set_active(true);
    assert!(w.sys.ran("gsettings set org.gnome.desktop.interface enable-animations false"));
    a.less_motion.set_active(false);
    assert!(w.sys.ran("gsettings set org.gnome.desktop.interface enable-animations true"));
    a.less_graphics.set_active(true);
    assert!(w.sys.ran("gsettings set com.splashos.desktop reduced-graphics true"));
    a.less_graphics.set_active(false);
    assert!(w.sys.ran("gsettings set com.splashos.desktop reduced-graphics false"));
    // changed elsewhere, and a SplashAdwaita without the key
    w.sys.calls.borrow_mut().clear();
    w.sys.first("gsettings get org.gnome.desktop.interface enable-animations", Out::ok("false\n"));
    w.sys.first("gsettings get com.splashos.desktop reduced-graphics", Out::fail("No such schema"));
    (win.panel("appearance").refresh)();
    assert!(a.less_motion.is_active() && !a.less_graphics.is_visible() && !w.sys.ran("gsettings set"));
    win.window.close();
}

fn privacy(app: &adw::Application) {
    let w = world("privacy");
    w.sys.on("splash-report status", Out::ok("enabled=yes\nsent=3\nlast_sent=2026-12-09 17:00 UTC\n"));
    let win = open(app, &w, "privacy");
    let p = win.panel("privacy").get::<Privacy>();
    assert!(p.enabled.is_active() && p.enabled.is_sensitive());
    assert_eq!(p.sent.subtitle().as_deref(), Some("3, the last on 2026-12-09 17:00 UTC"));
    assert!(!w.slow.ran("pkexec"), "showing the state changes nothing");

    // off: the system agrees
    w.sys.first("splash-report status", Out::ok("enabled=no\nsent=0\n"));
    p.enabled.set_active(false);
    spin("disable", || w.slow.ran("pkexec /usr/bin/splash-report disable"));
    spin("refreshed", || p.enabled.is_sensitive());
    assert!(!p.enabled.is_active());
    assert_eq!(p.sent.subtitle().as_deref(), Some("None"));

    // on, but the password dialog is cancelled: the switch goes back
    w.slow.once("pkexec /usr/bin/splash-report enable", Out::fail("Not authorized"));
    p.enabled.set_active(true);
    spin("refused", || w.slow.ran("pkexec /usr/bin/splash-report enable") && p.enabled.is_sensitive());
    assert!(!p.enabled.is_active());

    // the preview
    w.slow.on("splash-report preview", Out::ok("{\"problems\": []}\n"));
    p.show.emit_clicked();
    spin("preview", || w.slow.ran("splash-report preview") && p.show.is_sensitive());
    settle();

    // without SplashReport
    w.sys.first("splash-report status", Out::fail("splash-report: not found"));
    (win.panel("privacy").refresh)();
    assert!(!p.enabled.is_sensitive() && !p.show.is_sensitive());
    assert_eq!(p.enabled.subtitle().as_deref(), Some("Problem reporting is not installed"));
    win.window.close();
}

fn accounts(app: &adw::Application) {
    use splash_settings::online::waiting;
    let w = world("accounts");
    let win = open(app, &w, "accounts");
    let a = win.panel("accounts").get::<Accounts>();
    let file = w.tmp.path("home/.local/share/splashos/accounts/google.cookies");
    let store = splash_settings::accounts::Store(file.parent().unwrap().into());
    assert_eq!(a.session, file);
    let rows = || a.online.borrow().iter().map(|(_, r)| format!("{}: {}", r.title(), r.subtitle().unwrap_or_default())).collect::<Vec<_>>();
    let activate = |r: &adw::ActionRow| r.emit_by_name::<()>("activated", &[]);
    assert!(rows().is_empty());

    // without the browser there is nothing to sign in with
    let google = || {
        activate(&a.add);
        settle();
        let d = a.adding.borrow().as_ref().unwrap().dialog.clone();
        activate(&find(d.upcast_ref(), "Google").downcast().unwrap());
        settle();
        let n = a.adding.borrow();
        let n = n.as_ref().unwrap();
        // files need rclone
        assert!(n.files.is_empty());
        (d, n.name.clone().unwrap(), n.youtube.clone().unwrap(), n.go.clone().unwrap())
    };
    let (d, _, y, go) = google();
    assert!(!y.is_sensitive() && !go.is_sensitive());
    d.force_close();
    w.sys.command("surf-browser");

    // the window is closed again
    let first = waiting(&store, "google");
    w.slow.once(&format!("surf-browser --sign-in={}", first.display()), Out::fail(""));
    let (_, _, y, go) = google();
    assert!(y.is_active() && go.is_sensitive());
    go.emit_clicked();
    assert!(a.busy.get() && a.adding.borrow().is_none());
    spin("closed", || !a.busy.get());
    assert!(rows().is_empty());
    // signed in (its first place is taken by the one that came to nothing)
    let second = waiting(&store, "google-2");
    w.slow.on(&format!("surf-browser --sign-in={}", second.display()), Out::ok(""));
    let (.., go) = google();
    go.emit_clicked();
    std::fs::write(&second, "one").unwrap();
    spin("signed in", || rows() == ["Google: YouTube"]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");

    // one more, from work: it needs a name, and Media has one at a time
    let third = waiting(&store, "google-3");
    w.slow.on(&format!("surf-browser --sign-in={}", third.display()), Out::ok(""));
    let (_, name, _, go) = google();
    assert!(!go.is_sensitive());
    name.set_text("Work");
    assert!(go.is_sensitive());
    go.emit_clicked();
    std::fs::write(&third, "two").unwrap();
    spin("both", || rows() == ["Google: Signed in, nothing is switched on", "Google Work: YouTube"]);
    assert_eq!((std::fs::read_to_string(&file).unwrap(), std::fs::read_to_string(&second).unwrap()), ("two".into(), "one".into()));
    picture("accounts");
    let open = |i: usize| {
        let row = a.online.borrow()[i].1.clone();
        activate(&row);
        settle();
        a.detail.borrow().clone().unwrap()
    };
    let d = open(0);
    let y = d.youtube.clone().unwrap();
    assert!(!y.is_active() && y.subtitle().unwrap().contains("Google Work") && !d.apps.is_visible() && d.devices.is_visible());
    y.set_active(true);
    spin("the other way around", || rows() == ["Google: YouTube", "Google Work: Signed in, nothing is switched on"]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");

    // who may use it: Media, and an app that was allowed
    assert!(d.apps.is_visible() && d.grants.borrow().len() == 1);
    store.set("org.example.App", "An <App>", true).unwrap();
    (win.panel("accounts").refresh)();
    let row = d.grants.borrow()[0].1.clone();
    assert!(row.is_active() && row.title() == "An &lt;App&gt;");
    row.set_active(false);
    assert!(!store.grants()[0].allowed);
    picture("account-google");
    y.set_active(false);
    spin("off", || !file.exists() && rows()[0].ends_with("nothing is switched on"));
    y.set_active(true);
    spin("on", || file.exists());

    // out: only after the question, and only that one
    d.sign_out.emit_clicked();
    spin("a question", || win.window.visible_dialog().and_downcast::<adw::AlertDialog>().is_some());
    assert!(file.exists());
    press(&win.window, "Sign Out");
    spin("signed out", || rows() == ["Google Work: Signed in, nothing is switched on"]);
    assert!(!file.exists() && third.exists());
    spin("its dialog closed", || a.detail.borrow().is_none());
    spin("nothing is open", || win.window.visible_dialog().is_none());
    picture("accounts-end");
    win.window.close();
    spin("the window is gone", || !win.window.is_visible());
}

/// Presses a button of the question that is open.
fn press(window: &adw::ApplicationWindow, label: &str) {
    fn go(w: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(b) = w.downcast_ref::<gtk::Button>().filter(|b| b.label().as_deref() == Some(label) && b.is_mapped()) {
            return Some(b.clone());
        }
        std::iter::successors(w.first_child(), |c| c.next_sibling()).find_map(|c| go(&c, label))
    }
    let d = window.visible_dialog().expect("a question");
    spin(label, || go(d.upcast_ref(), label).is_some());
    go(d.upcast_ref(), label).unwrap().emit_clicked();
}

/// A row of a dialog.
fn find(w: &gtk::Widget, title: &str) -> adw::PreferencesRow {
    fn go(w: &gtk::Widget, title: &str) -> Option<adw::PreferencesRow> {
        if let Some(r) = w.downcast_ref::<adw::PreferencesRow>().filter(|r| r.title() == title) {
            return Some(r.clone());
        }
        std::iter::successors(w.first_child(), |c| c.next_sibling()).find_map(|c| go(&c, title))
    }
    go(w, title).unwrap_or_else(|| panic!("no {title}"))
}

fn picture(name: &str) {
    settle();
    if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
        std::thread::sleep(Duration::from_millis(400));
        settle();
        let _ = std::process::Command::new("import").args(["-window", "root"]).arg(PathBuf::from(dir).join(format!("{name}.png"))).status();
    }
}

/// Accounts with files: linked here, shown in Files. The signing in itself
/// only with rclone, on a server of its own.
/// A calendar server, as far as Settings looks: one calendar for `me`, and the
/// address of another.
fn calendar_server() -> u16 {
    use std::io::{BufRead, BufReader, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || for s in l.incoming() {
        let Ok(mut s) = s else { return };
        let mut r = BufReader::new(s.try_clone().unwrap());
        let (mut head, mut len) = (String::new(), 0);
        while r.read_line(&mut head).is_ok_and(|n| n > 2) {
            if let Some(n) = head.lines().last().and_then(|l| l.to_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse().unwrap())) {
                len = n;
            }
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).unwrap();
        let body = String::from_utf8_lossy(&body);
        let answer = |href: &str, prop: &str| ("207 Multi-Status", format!(r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><response><href>{href}</href><propstat><prop>{prop}</prop><status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#));
        // me:secret
        let (status, text) = if head.starts_with("GET /team.ics") {
            ("200 OK", "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Team & Co\r\nEND:VCALENDAR\r\n".into())
        } else if !head.contains("Basic bWU6c2VjcmV0") {
            ("401 Unauthorized", String::new())
        } else if body.contains("current-user-principal") {
            answer("/", "<current-user-principal><href>/me/</href></current-user-principal>")
        } else if body.contains("calendar-home-set") {
            answer("/me/", "<c:calendar-home-set><href>/cal/</href></c:calendar-home-set>")
        } else {
            answer("/cal/work/", "<resourcetype><collection/><c:calendar/></resourcetype><displayname>Work</displayname>")
        };
        let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
    });
    port
}

/// Is there a label with this text to be seen?
fn says(w: &gtk::Widget, text: &str) -> bool {
    let mut c = w.first_child();
    while let Some(x) = c {
        if x.downcast_ref::<gtk::Label>().is_some_and(|l| l.is_mapped() && l.label() == text) || says(&x, text) {
            return true;
        }
        c = x.next_sibling();
    }
    false
}

fn linked_calendars(app: &adw::Application) {
    let w = world("linked-calendars");
    w.sys.command("splash-calendar").command("rclone").command("surf-browser");
    let port = calendar_server();
    let conf = splash_remote::file();
    std::fs::create_dir_all(conf.parent().unwrap()).unwrap();
    let obscured = std::process::Command::new("rclone").args(["obscure", "secret"]).output().ok().map(|o| String::from_utf8(o.stdout).unwrap());
    std::fs::write(&conf, format!("[Nextcloud]\ntype = webdav\nvendor = nextcloud\nurl = http://127.0.0.1:{port}/remote.php/dav/files/me\nuser = me\npass = {}\n", obscured.clone().unwrap_or_default())).unwrap();
    let win = open(app, &w, "accounts");
    let a = win.panel("accounts").get::<Accounts>();
    let rows = || a.online.borrow().iter().map(|(_, r)| format!("{}: {}", r.title(), r.subtitle().unwrap_or_default())).collect::<Vec<_>>();
    let activate = |r: &adw::ActionRow| r.emit_by_name::<()>("activated", &[]);
    let open_account = |i: usize| {
        let row = a.online.borrow()[i].1.clone();
        activate(&row);
        settle();
        a.detail.borrow().clone().unwrap()
    };
    let form = || win.window.visible_dialog().filter(|d| d.title() == "Calendar").expect("the form");
    let fill = |f: &str, v: &str| find(form().upcast_ref(), f).downcast::<adw::EntryRow>().unwrap().set_text(v);
    let send = |f: &str| find(form().upcast_ref(), f).downcast::<adw::EntryRow>().unwrap().emit_by_name::<()>("entry-activated", &[]);
    assert_eq!(rows(), ["Nextcloud: Files"]);

    // the password of its files is good for its calendars
    let d = open_account(0);
    let row = d.calendar.clone().unwrap();
    row.set_active(true);
    if obscured.is_some() {
        spin("no questions", || rows() == ["Nextcloud: Files, Calendar"]);
    } else {
        settle();
        fill("Address", &format!("http://127.0.0.1:{port}"));
        fill("User Name", "me");
        fill("Password", "secret");
        send("Password");
        spin("linked", || rows() == ["Nextcloud: Files, Calendar"]);
    }
    let kept = splash_dav::accounts().unwrap();
    assert_eq!((kept[0].id.as_str(), kept[0].name.as_str(), kept[0].on), ("nextcloud", "Nextcloud", true));
    assert!(matches!(&kept[0].how, splash_dav::How::CalDav(l) if l.url == format!("http://127.0.0.1:{port}/remote.php/dav/") && l.pass == "secret"));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(splash_dav::file()).unwrap().permissions().mode() & 0o777, 0o600);
    // what the service says about it
    let tell = |when, error: &str| splash_dav::tell(&[("nextcloud".to_string(), splash_dav::Went { when, error: error.into() })].into()).unwrap();
    std::fs::create_dir_all(splash_dav::went_file().parent().unwrap()).unwrap();
    let about = || row.subtitle().unwrap().to_string();
    assert_eq!(about(), "In Calendar. Your events are on their way");
    tell(glib::real_time() / 1_000_000, "");
    spin("synced", || { a.refresh(); about() == "In Calendar. Last synced: just now" });
    picture("linked-calendar");
    tell(0, splash_dav::DENIED);
    spin("denied", || { a.refresh(); about() == splash_dav::DENIED });
    activate(&find(d.dialog.upcast_ref(), "Sign In Again…").downcast().unwrap());
    spin("the form", || win.window.visible_dialog().is_some_and(|d| d.title() == "Calendar"));
    fill("Password", "wrong");
    send("Password");
    spin("still wrong", || says(form().upcast_ref(), splash_dav::DENIED));
    form().force_close();
    settle();
    // off, and on without questions
    row.set_active(false);
    spin("off", || rows() == ["Nextcloud: Files"]);
    assert!(!splash_dav::accounts().unwrap()[0].on);
    row.set_active(true);
    spin("on", || rows() == ["Nextcloud: Files, Calendar"]);
    d.dialog.force_close();
    settle();

    // Google: by an address, more than one
    activate(&a.add);
    settle();
    let add = a.adding.borrow().as_ref().unwrap().dialog.clone();
    picture("calendar-add");
    activate(&find(add.upcast_ref(), "Google").downcast().unwrap());
    settle();
    let go = {
        let n = a.adding.borrow();
        let n = n.as_ref().unwrap();
        n.youtube.as_ref().unwrap().set_active(false);
        n.files[0].1.set_active(false);
        assert!(n.calendar.as_ref().unwrap().is_active());
        picture("calendar-new");
        n.go.clone().unwrap()
    };
    go.emit_clicked();
    settle();
    picture("calendar-link");
    fill("Address of the Calendar", "nonsense");
    send("Address of the Calendar");
    settle();
    fill("Address of the Calendar", &format!("http://127.0.0.1:{port}/team.ics"));
    send("Address of the Calendar");
    spin("linked by an address", || rows() == ["Google: Calendar", "Nextcloud: Files, Calendar"]);
    let d = open_account(0);
    assert!(find(d.dialog.upcast_ref(), "Team &amp; Co").is_mapped());
    picture("calendar-google");
    activate(&find(d.dialog.upcast_ref(), "Add Another Calendar…").downcast().unwrap());
    spin("the form again", || win.window.visible_dialog().is_some_and(|d| d.title() == "Calendar"));
    fill("Address of the Calendar", &format!("http://127.0.0.1:{port}/team.ics"));
    send("Address of the Calendar");
    spin("not twice", || says(form().upcast_ref(), "This calendar is here already"));
    form().force_close();
    settle();
    // out
    d.sign_out.emit_clicked();
    spin("a question", || win.window.visible_dialog().and_downcast::<adw::AlertDialog>().is_some());
    press(&win.window, "Sign Out");
    spin("signed out", || rows() == ["Nextcloud: Files, Calendar"] && a.detail.borrow().is_none());

    // Apple: a password of its own; nothing is sent there in this test
    activate(&a.add);
    settle();
    let add = a.adding.borrow().as_ref().unwrap().dialog.clone();
    activate(&find(add.upcast_ref(), "Apple").downcast().unwrap());
    settle();
    let go = {
        let n = a.adding.borrow();
        let n = n.as_ref().unwrap();
        n.files[0].1.set_active(false);
        n.go.clone().unwrap()
    };
    go.emit_clicked();
    settle();
    fill("App-Specific Password", "abcd");
    picture("calendar-apple");
    form().force_close();
    settle();
    assert_eq!(rows().len(), 1);
    splash_dav::remove("nextcloud").unwrap();
    std::fs::remove_file(&conf).unwrap();
    let _ = std::fs::remove_file(splash_dav::went_file());
    spin("gone", || rows().is_empty());
    win.window.close();
}

/// Passwords on the bus: `said` is what it was told, `error` what Disconnect
/// and Sync answer.
struct FakePasswords {
    bus: gio::DBusConnection,
    id: Option<gio::RegistrationId>,
    said: Rc<std::cell::RefCell<Vec<String>>>,
    to: Rc<std::cell::RefCell<String>>,
}

impl FakePasswords {
    const XML: &'static str = r#"<node><interface name="com.splashos.Passwords.Managers">
<method name="Connect"><arg name="fields" type="h" direction="in"/><arg name="job" type="s" direction="out"/></method>
<method name="Answer"><arg name="job" type="s" direction="in"/><arg name="code" type="h" direction="in"/></method>
<method name="Cancel"><arg name="job" type="s" direction="in"/></method>
<method name="Sync"><arg name="manager" type="s" direction="in"/><arg name="error" type="s" direction="out"/></method>
<method name="Disconnect"><arg name="manager" type="s" direction="in"/><arg name="error" type="s" direction="out"/></method>
<signal name="Step"><arg name="job" type="s"/><arg name="what" type="s"/><arg name="text" type="s"/></signal>
</interface></node>"#;

    fn new() -> FakePasswords {
        use splash_settings::panels::passwords::{INTERFACE, NAME, PATH};
        // (a connection of its own, as the real one has)
        let address = gio::dbus_address_get_for_bus_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
        let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
        let bus = gio::DBusConnection::for_address_sync(&address, flags, None, gio::Cancellable::NONE).unwrap();
        let said: Rc<std::cell::RefCell<Vec<String>>> = Rc::default();
        let to: Rc<std::cell::RefCell<String>> = Rc::default();
        let (s, t) = (said.clone(), to.clone());
        let info = gio::DBusNodeInfo::for_xml(Self::XML).unwrap().lookup_interface(INTERFACE).unwrap();
        let id = bus.register_object(PATH, &info).method_call(move |_, sender, _, _, method, args, call| {
            t.replace(sender.unwrap().into());
            let first = || args.child_value(0).get::<String>().unwrap_or_default();
            let pipe = |i: usize| {
                let n = args.child_value(i).get::<glib::variant::Handle>().unwrap().0;
                let fd = call.message().unix_fd_list().unwrap().get(n).unwrap();
                std::io::read_to_string(unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(fd) }).unwrap()
            };
            let (what, answer) = match method {
                "Connect" => (format!("Connect {}", pipe(0)), ("job",).to_variant()),
                "Answer" => (format!("Answer {} {}", first(), pipe(1)), ().to_variant()),
                "Cancel" => (format!("Cancel {}", first()), ().to_variant()),
                m => (format!("{m} {}", first()), ("",).to_variant()),
            };
            s.borrow_mut().push(what);
            call.return_value(Some(&answer));
        }).build().unwrap();
        let r = bus.call_sync(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName", Some(&(NAME, 4u32).to_variant()), None, gio::DBusCallFlags::NONE, 5000, gio::Cancellable::NONE).unwrap();
        assert_eq!(r.get::<(u32,)>(), Some((1,)), "the real Passwords is on this bus: give the tests one of their own");
        FakePasswords { bus, id: Some(id), said, to }
    }

    fn step(&self, what: &str, text: &str) {
        use splash_settings::panels::passwords::{INTERFACE, PATH};
        self.bus.emit_signal(Some(&self.to.borrow()), PATH, INTERFACE, "Step", Some(&("job", what, text).to_variant())).unwrap();
    }

    fn told(&self, what: &str) {
        spin(what, || self.said.borrow().last().is_some_and(|s| s.starts_with(what)));
    }
}

/// The same with the real Passwords, which runs already: SPLASH_KDBX is a file
/// with the password "open". (Somebody else answers what Passwords asks.)
fn real_passwords(app: &adw::Application) {
    use splash_settings::panels::passwords;
    let Some(kdbx) = std::env::var_os("SPLASH_KDBX") else { return };
    let w = world("real-passwords");
    w.sys.command("splash-passwords");
    // (where the real one writes)
    let data = PathBuf::from(std::env::var_os("SPLASH_DATA").unwrap());
    std::os::unix::fs::symlink(data.join("splash-passwords"), glib::user_data_dir().join("splash-passwords")).unwrap();
    let win = open(app, &w, "accounts");
    let m = win.panel("accounts").get::<Accounts>().managers.clone().unwrap();
    m.add.emit_by_name::<()>("activated", &[]);
    settle();
    let d = m.choosing.borrow().clone().unwrap();
    find(d.upcast_ref(), "KeePass").downcast::<adw::ActionRow>().unwrap().emit_by_name::<()>("activated", &[]);
    settle();
    let f = m.form.borrow().clone().unwrap();
    f.set_file("account", kdbx.to_str().unwrap());
    let password = |v: &str| find(f.dialog.upcast_ref(), "Password").downcast::<adw::EntryRow>().unwrap().set_text(v);
    password("wrong");
    f.go.emit_clicked();
    spin("refused", || says(f.dialog.upcast_ref(), "That is not the password of this file"));
    password("open");
    f.go.emit_clicked();
    spin("the dialog is closed", || m.form.borrow().is_none());
    // (a test's folder is new, so nobody watches it yet)
    spin("connected", || { m.refresh(); m.rows.borrow().len() == 1 });
    assert!(m.rows.borrow()[0].1.subtitle().unwrap().ends_with(".kdbx · 1 login"));
    let row = m.rows.borrow()[0].1.clone();
    row.emit_by_name::<()>("activated", &[]);
    settle();
    let d = m.detail.borrow().clone().unwrap();
    d.sync.emit_clicked();
    assert!(!d.sync.is_sensitive());
    spin("synced", || d.sync.is_sensitive());
    assert_eq!(d.synced.subtitle().unwrap(), "Just now");
    d.disconnect.emit_clicked();
    spin("a question", || win.window.visible_dialog().and_downcast::<adw::AlertDialog>().is_some());
    press(&win.window, "Disconnect");
    spin("disconnected", || m.rows.borrow().is_empty() && m.detail.borrow().is_none());
    assert_eq!(std::fs::read_to_string(passwords::file()).unwrap().trim(), "[]");

    // a Passbolt server that wants codes, with a user whose passphrase is "other horse"
    if let (Ok(server), Ok(kit), Ok(key)) = (std::env::var("SPLASH_PASSBOLT"), std::env::var("SPLASH_PASSBOLT_KIT"), std::env::var("SPLASH_PASSBOLT_KEY")) {
        m.add.emit_by_name::<()>("activated", &[]);
        settle();
        let d = m.choosing.borrow().clone().unwrap();
        find(d.upcast_ref(), "Passbolt").downcast::<adw::ActionRow>().unwrap().emit_by_name::<()>("activated", &[]);
        settle();
        let f = m.form.borrow().clone().unwrap();
        let fill = |r: &str, v: &str| find(f.dialog.upcast_ref(), r).downcast::<adw::EntryRow>().unwrap().set_text(v);
        fill("Server Address", &server);
        f.set_file("key-file", &kit);
        fill("Passphrase", "wrong");
        f.go.emit_clicked();
        spin("refused", || says(f.dialog.upcast_ref(), "The passphrase is not right"));
        fill("Passphrase", "other horse");
        f.go.emit_clicked();
        spin("a key", || f.code.is_mapped());
        f.code.set_text(&key);
        f.code.emit_by_name::<()>("entry-activated", &[]);
        spin("the dialog is closed", || m.form.borrow().is_none());
        spin("connected", || { m.refresh(); m.rows.borrow().len() == 1 });
        assert_eq!(m.rows.borrow()[0].1.subtitle().unwrap(), "mfa@example.org · 0 logins");
        picture("managers-real-passbolt");
    }
    win.window.close();
}

fn password_managers(app: &adw::Application) {
    use splash_settings::panels::passwords;
    let w = world("password-managers");
    let win = open(app, &w, "accounts");
    assert!(win.panel("accounts").get::<Accounts>().managers.is_none());
    win.window.close();
    settle();

    w.sys.command("splash-passwords");
    let mut service = FakePasswords::new();
    let win = open(app, &w, "accounts");
    let a = win.panel("accounts").get::<Accounts>();
    let m = a.managers.clone().unwrap();
    let rows = || m.rows.borrow().iter().map(|(_, r)| format!("{}: {}", r.title(), r.subtitle().unwrap_or_default())).collect::<Vec<_>>();
    let activate = |r: &adw::ActionRow| r.emit_by_name::<()>("activated", &[]);
    let write = |all: Value| {
        std::fs::create_dir_all(passwords::file().parent().unwrap()).unwrap();
        // (as Passwords does: another file in its place)
        let new = passwords::file().with_extension("new");
        std::fs::write(&new, all.to_string()).unwrap();
        std::fs::rename(new, passwords::file()).unwrap();
    };
    let start = |name: &str| {
        activate(&m.add);
        settle();
        let d = m.choosing.borrow().clone().unwrap();
        if name == "Bitwarden" {
            picture("managers-choose");
        }
        activate(&find(d.upcast_ref(), name).downcast().unwrap());
        settle();
        m.form.borrow().clone().unwrap()
    };
    let fill = |f: &str, v: &str| find(m.form.borrow().as_ref().unwrap().dialog.upcast_ref(), f).downcast::<adw::EntryRow>().unwrap().set_text(v);
    assert!(rows().is_empty());

    // Bitwarden: a wrong password, and then a code
    let f = start("Bitwarden");
    assert!(!f.go.is_sensitive());
    fill("Email Address", "me@example.org");
    fill("Master Password", "wrong");
    picture("managers-bitwarden");
    f.go.emit_clicked();
    service.told("Connect");
    let sent: Value = serde_json::from_str(service.said.borrow()[0].strip_prefix("Connect ").unwrap()).unwrap();
    assert_eq!(sent, json!({"kind": "bitwarden", "account": "me@example.org", "password": "wrong", "server": ""}));
    service.step("doing", "Signing in…");
    spin("busy", || says(f.dialog.upcast_ref(), "Signing in…"));
    service.step("failed", "That is not right");
    spin("back", || says(f.dialog.upcast_ref(), "That is not right"));
    picture("managers-wrong");
    fill("Master Password", "right");
    f.go.emit_clicked();
    service.told("Connect {\"account\":\"me@example.org\",\"kind\":\"bitwarden\",\"password\":\"right\"");
    service.step("code", "The code of your two-step login");
    spin("a code", || f.code.is_mapped());
    picture("managers-code");
    f.code.set_text(" 123456 ");
    f.code.emit_by_name::<()>("entry-activated", &[]);
    service.told("Answer job 123456");
    let now = glib::real_time() / 1_000_000;
    let bitwarden = json!({"id": "a", "kind": "bitwarden", "account": "me@example.org", "server": "", "synced": now, "error": "", "logins": 42});
    write(json!([bitwarden]));
    service.step("done", "a");
    spin("connected", || m.form.borrow().is_none() && rows() == ["Bitwarden: me@example.org · 42 logins"]);
    drop(f);

    // KeePass needs a file, but no password
    let f = start("KeePass");
    assert!(!f.go.is_sensitive());
    f.set_file("account", "/home/me/My & Co.kdbx");
    assert!(f.go.is_sensitive());
    picture("managers-keepass");
    f.go.emit_clicked();
    service.told("Connect {\"account\":\"/home/me/My & Co.kdbx\"");
    // closed while it is busy
    f.dialog.close();
    service.told("Cancel job");
    spin("the form is gone", || m.form.borrow().is_none());
    drop(f);
    // Passbolt: a server, a file and a passphrase
    let f = start("Passbolt");
    fill("Server Address", "https://pass.example.org");
    fill("Passphrase", "secret");
    assert!(!f.go.is_sensitive());
    f.set_file("key-file", "/home/me/passbolt-recovery-kit.asc");
    assert!(f.go.is_sensitive());
    picture("managers-passbolt");
    f.go.emit_clicked();
    service.told("Connect {\"key-file\":\"/home/me/passbolt-recovery-kit.asc\",\"kind\":\"passbolt\",\"password\":\"secret\",\"server\":\"https://pass.example.org\"}");
    service.step("code", "Passbolt asks for one-time codes. Give the key they are made with, not a code");
    spin("a key", || f.code.is_mapped());
    assert_eq!(f.code.title(), "Key");
    picture("managers-passbolt-key");
    f.dialog.close();
    service.told("Cancel job");
    spin("the form is gone", || m.form.borrow().is_none());
    drop(f);
    // the unlocking was given up: nothing is wrong
    let f = start("1Password");
    assert!(!f.go.is_sensitive());
    picture("managers-1password");
    fill("Email Address", "me@example.org");
    fill("Secret Key", "A3-XXXX");
    fill("Password", "secret");
    f.go.emit_clicked();
    service.told("Connect");
    assert!(service.said.borrow().last().unwrap().contains("\"server\":\"my.1password.com\""));
    service.step("failed", "cancelled");
    spin("the form again", || f.go.is_mapped());
    assert!(!says(f.dialog.upcast_ref(), "cancelled"));
    f.dialog.close();
    spin("closed", || m.form.borrow().is_none());
    drop(f);

    // all of them; one has a problem
    write(json!([bitwarden, {"id": "b", "kind": "one-password", "account": "me@work.example", "server": "work.1password.com", "synced": now, "error": "", "logins": 1}, {"id": "c", "kind": "proton-pass", "account": "me@proton.example", "synced": now, "logins": 7}, {"id": "e", "kind": "passbolt", "account": "me@team.example", "server": "https://pass.example.org", "synced": now, "logins": 12}, {"id": "d", "kind": "keepass", "account": "/home/me/My & Co.kdbx", "synced": 0, "error": "The file is not there", "logins": 0}]));
    spin("all", || rows().len() == 5);
    assert_eq!(rows()[1..], ["1Password: me@work.example · 1 login", "Proton Pass: me@proton.example · 7 logins", "Passbolt: me@team.example · 12 logins", "KeePass: My & Co.kdbx · The file is not there"]);
    // (down to it)
    m.add.grab_focus();
    settle();
    picture("managers");
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    settle();
    picture("managers-dark");
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::Default);

    let detail = |i: usize| {
        let row = m.rows.borrow()[i].1.clone();
        activate(&row);
        settle();
        m.detail.borrow().clone().unwrap()
    };
    // once more, with what is known of it
    let d = detail(4);
    assert!(d.again.is_visible() && d.synced.subtitle().unwrap() == "The file is not there");
    activate(&d.again);
    settle();
    let f = m.form.borrow().clone().unwrap();
    assert!(says(f.dialog.upcast_ref(), "/home/me/My & Co.kdbx") && f.go.is_sensitive());
    f.dialog.force_close();
    spin("closed again", || m.form.borrow().is_none());
    drop((f, d));
    let d = detail(0);
    assert!(!d.again.is_visible());
    picture("managers-detail");
    d.sync.emit_clicked();
    service.told("Sync a");
    spin("synced", || d.sync.is_sensitive());
    d.disconnect.emit_clicked();
    spin("a question", || win.window.visible_dialog().and_downcast::<adw::AlertDialog>().is_some());
    press(&win.window, "Disconnect");
    service.told("Disconnect a");
    write(json!([]));
    spin("gone", || rows().is_empty() && m.detail.borrow().is_none());
    spin("nothing is open", || win.window.visible_dialog().is_none());

    // Passwords stops in the middle
    let f = start("Proton Pass");
    picture("managers-proton");
    f.go.emit_clicked();
    service.told("Connect");
    service.step("doing", "Getting the tool…");
    spin("busy again", || says(f.dialog.upcast_ref(), "Getting the tool…"));
    service.bus.unregister_object(service.id.take().unwrap()).unwrap();
    service.bus.close_sync(gio::Cancellable::NONE).unwrap();
    spin("it stopped", || says(f.dialog.upcast_ref(), "Passwords stopped. Try it again"));
    f.dialog.force_close();
    settle();
    std::fs::remove_file(passwords::file()).unwrap();
    win.window.close();
}

fn linked(app: &adw::Application) {
    use splash_remote as remote;
    let w = world("linked");
    w.sys.command("rclone").command("surf-browser");
    let win = open(app, &w, "accounts");
    let a = win.panel("accounts").get::<Accounts>();
    let rows = || a.online.borrow().iter().map(|(_, r)| format!("{}: {}", r.title(), r.subtitle().unwrap_or_default())).collect::<Vec<_>>();
    let activate = |r: &adw::ActionRow| r.emit_by_name::<()>("activated", &[]);
    let open_account = |i: usize| {
        let row = a.online.borrow()[i].1.clone();
        activate(&row);
        settle();
        a.detail.borrow().clone().unwrap()
    };
    let new = |company: &str| {
        activate(&a.add);
        settle();
        let d = a.adding.borrow().as_ref().unwrap().dialog.clone();
        if company == "Google" {
            picture("account-add");
        }
        activate(&find(d.upcast_ref(), company).downcast().unwrap());
        settle();
    };
    assert!(rows().is_empty());

    // those that are there already, also when they come while we look
    let conf = remote::file();
    std::fs::create_dir_all(conf.parent().unwrap()).unwrap();
    std::fs::write(&conf, "[me@nas]\ntype = sftp\nhost = nas\n\n[Dropbox]\ntype = dropbox\n\n[Google Drive]\ntype = drive\nsplash_files = false\n\n[OneDrive]\ntype = onedrive\n\n[iCloud Drive]\ntype = iclouddrive\n\n[Dropbox Work]\ntype = dropbox\nsplash_account = dropbox-2\n").unwrap();
    spin("the file is followed", || rows() == ["Google: Signed in, nothing is switched on", "Apple: iCloud Drive", "Microsoft: OneDrive", "Dropbox: Dropbox", "Dropbox Work: Dropbox"]);
    picture("linked");
    let d = open_account(0);
    let drive = d.files[0].1.clone();
    assert!(!drive.is_active() && !d.youtube.as_ref().unwrap().is_active());
    drive.set_active(true);
    spin("on", || remote::list()[2].shown && rows()[0] == "Google: Google Drive");
    picture("linked-google");
    d.dialog.force_close();
    settle();
    let d = open_account(4);
    d.files[0].1.set_active(false);
    spin("off", || remote::list().iter().map(|r| r.shown).eq([true, true, true, true, true, false]));
    // out, after the question
    d.sign_out.emit_clicked();
    spin("a question", || win.window.visible_dialog().and_downcast::<adw::AlertDialog>().is_some());
    picture("linked-out");
    press(&win.window, "Sign Out");
    spin("signed out", || rows().len() == 4 && a.detail.borrow().is_none());
    spin("nothing is open", || win.window.visible_dialog().is_none());
    assert_eq!(remote::list().iter().map(|r| r.name.clone()).collect::<Vec<_>>(), ["me@nas", "Dropbox", "Google Drive", "OneDrive", "iCloud Drive"]);

    // a second one there: a name, and what it is for
    new("Google");
    {
        let n = a.adding.borrow();
        let n = n.as_ref().unwrap();
        n.name.as_ref().unwrap().set_text("Work");
        n.youtube.as_ref().unwrap().set_active(false);
        picture("account-new");
    }
    let go = a.adding.borrow().as_ref().unwrap().go.clone().unwrap();
    go.emit_clicked();
    settle();
    let f = win.window.visible_dialog().expect("a form");
    assert_eq!(f.title(), "Google Drive");
    picture("linked-drive");
    f.force_close();
    settle();
    assert_eq!(rows().len(), 4);
    std::fs::remove_file(&conf).unwrap();
    spin("gone", || rows().is_empty());

    if !remote::is_installed() {
        println!("no rclone: signing in is not tested");
        return win.window.close();
    }
    let far = w.tmp.path("far");
    std::fs::create_dir_all(far.join("Photos")).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut server = std::process::Command::new("rclone").args(["serve", "webdav", "--config", "/dev/null", "--user", "me", "--pass", "secret", "--baseurl", "/remote.php/dav/files/me", "--addr", &format!("127.0.0.1:{port}")]).arg(&far).stderr(std::process::Stdio::null()).spawn().unwrap();
    let fill = || {
        let d = win.window.visible_dialog().expect("a form");
        for (f, v) in [("Address", format!("http://127.0.0.1:{port}")), ("User Name", "me".into()), ("Password", "secret".into())] {
            find(d.upcast_ref(), f).downcast::<adw::EntryRow>().unwrap().set_text(&v);
        }
        find(d.upcast_ref(), "Password").downcast::<adw::EntryRow>().unwrap().emit_by_name::<()>("entry-activated", &[]);
    };
    // the first one has no questions
    new("Nextcloud");
    fill();
    spin("linked", || rows() == ["Nextcloud: Files"]);
    new("Nextcloud");
    let (name, go) = { let n = a.adding.borrow(); let n = n.as_ref().unwrap(); (n.name.clone().unwrap(), n.go.clone().unwrap()) };
    assert!(!go.is_sensitive());
    name.set_text("School");
    go.emit_clicked();
    settle();
    fill();
    spin("both", || rows() == ["Nextcloud: Files", "Nextcloud School: Files"]);
    let all = remote::list();
    assert_eq!(all.iter().map(|r| (r.name.as_str(), r.account.as_str(), r.shown)).collect::<Vec<_>>(), [("Nextcloud", "nextcloud", true), ("Nextcloud School", "nextcloud-2", true)]);
    // Files has both open; one that is switched off is closed again
    for r in &all {
        let q = r.clone();
        glib::spawn_future_local(async move { remote::open(&q).await.unwrap() });
    }
    spin("opened", || all.iter().all(|r| r.is_mounted()));
    assert!(all.iter().all(|r| r.path().join("Photos").is_dir()));
    let d = open_account(1);
    d.files[0].1.set_active(false);
    spin("closed", || !all[1].is_mounted());
    assert!(all[0].is_mounted());
    d.dialog.force_close();
    settle();
    let d = open_account(0);
    d.files[0].1.set_active(false);
    spin("closed too", || !all[0].is_mounted());
    all.iter().for_each(|r| remote::remove(r).unwrap());
    server.kill().unwrap();
    server.wait().unwrap();
    let socket = glib::user_runtime_dir().join("splash-files-rclone/socket");
    let _ = std::process::Command::new("pkill").args(["-f", &format!("rcd.*{}", socket.display())]).status();
    win.window.close();
}

/// Who can log in: adding, changing and removing, and automatic login.
/// A service like fprintd with a reader, on the bus of the test.
fn fake_fprintd(calls: Rc<std::cell::RefCell<Vec<String>>>, known: Rc<std::cell::RefCell<Vec<String>>>) -> gtk::gio::DBusConnection {
    use gtk::gio;
    const XML: &str = r#"<node><interface name="net.reactivated.Fprint.Manager"><method name="GetDevices"><arg type="ao" direction="out"/></method></interface>
<interface name="net.reactivated.Fprint.Device"><method name="ListEnrolledFingers"><arg type="s" direction="in"/><arg type="as" direction="out"/></method><method name="DeleteEnrolledFinger"><arg type="s" direction="in"/></method>
<method name="Claim"><arg type="s" direction="in"/></method><method name="Release"/><method name="EnrollStart"><arg type="s" direction="in"/></method><method name="EnrollStop"/>
<property name="name" type="s" access="read"/><property name="num-enroll-stages" type="i" access="read"/><property name="scan-type" type="s" access="read"/></interface></node>"#;
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    let node = gio::DBusNodeInfo::for_xml(XML).unwrap();
    for (path, name) in [("/net/reactivated/Fprint/Manager", "net.reactivated.Fprint.Manager"), ("/net/reactivated/Fprint/Device/0", "net.reactivated.Fprint.Device")] {
        let (calls, known) = (calls.clone(), known.clone());
        bus.register_object(path, &node.lookup_interface(name).unwrap())
            .method_call(move |_, _, _, _, method, args, reply| {
                let arg = args.try_child_value(0).and_then(|v| v.get::<String>()).unwrap_or_default();
                calls.borrow_mut().push(format!("{method} {arg}").trim().to_string());
                match method {
                    "GetDevices" => reply.return_value(Some(&(vec![glib::variant::ObjectPath::try_from("/net/reactivated/Fprint/Device/0").unwrap()],).to_variant())),
                    "ListEnrolledFingers" if known.borrow().is_empty() => reply.return_dbus_error("net.reactivated.Fprint.Error.NoEnrolledPrints", "none"),
                    "ListEnrolledFingers" => reply.return_value(Some(&(known.borrow().clone(),).to_variant())),
                    "EnrollStart" if arg == "left-thumb" => reply.return_dbus_error("net.reactivated.Fprint.Error.PermissionDenied", "Not Authorized"),
                    _ => {
                        if method == "DeleteEnrolledFinger" {
                            known.borrow_mut().retain(|f| *f != arg);
                        }
                        reply.return_value(None);
                    }
                }
            })
            .property(|_, _, _, _, name| match name {
                "name" => "A Reader".to_variant(),
                "num-enroll-stages" => 4i32.to_variant(),
                _ => "press".to_variant(),
            })
            .build()
            .unwrap();
    }
    gio::bus_own_name_on_connection(&bus, "net.reactivated.Fprint", gio::BusNameOwnerFlags::NONE, |_, _| {}, |_, _| {});
    bus
}

fn fingerprints(app: &adw::Application) {
    let w = world("fingerprints");
    let calls: Rc<std::cell::RefCell<Vec<String>>> = Rc::default();
    let known = Rc::new(std::cell::RefCell::new(vec!["right-index-finger".to_string()]));
    let win = open(app, &w, "accounts");
    let p = win.panel("accounts").get::<Accounts>().prints.clone();
    std::thread::sleep(Duration::from_millis(200));
    settle();
    assert!(!p.group.is_visible(), "no reader");
    win.window.close();

    let bus = fake_fprintd(calls.clone(), known.clone());
    settle();
    let win = open(app, &w, "accounts");
    let p = win.panel("accounts").get::<Accounts>().prints.clone();
    spin("the reader", || p.group.is_visible());
    assert_eq!(p.rows.borrow()[0].1.title(), "Right Index Finger");
    let say = |result: &str, done: bool| {
        bus.emit_signal(None, "/net/reactivated/Fprint/Device/0", "net.reactivated.Fprint.Device", "EnrollStatus", Some(&(result, done).to_variant())).unwrap();
    };
    let ran = |what: &str| calls.borrow().iter().any(|c| c == what);
    let dialog = || p.dialog.borrow().clone().expect("a dialog");
    let answer = |r: &str| {
        let d = dialog().dialog.clone();
        d.emit_by_name_with_details::<()>("response", glib::Quark::from_str(r), &[&r]);
        d.force_close();
    };

    // a new one, that is not in the choice when it is there
    p.add.emit_clicked();
    let which = dialog().which.clone();
    assert_eq!(which.model().unwrap().n_items(), 9);
    which.set_selected(0);
    answer("start");
    spin("reading", || ran("EnrollStart right-middle-finger"));
    let d = dialog();
    say("enroll-stage-passed", false);
    spin("a part", || d.bar.fraction() == 0.25);
    say("enroll-finger-not-centered", false);
    spin("a hint", || d.say.text().contains("middle"));
    if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
        std::thread::sleep(Duration::from_millis(400));
        settle();
        let _ = std::process::Command::new("import").args(["-window", "root"]).arg(PathBuf::from(dir).join("fingerprints.png")).status();
    }
    known.borrow_mut().push("right-middle-finger".into());
    say("enroll-completed", true);
    spin("known", || p.rows.borrow().len() == 2);
    assert!(d.bar.fraction() == 1.0 && d.dialog.response_label("cancel") == "Done" && ran("EnrollStop") && ran("Release"));
    answer("cancel");

    // stopped halfway
    calls.borrow_mut().clear();
    p.add.emit_clicked();
    answer("start");
    spin("reading", || ran("EnrollStart right-ring-finger"));
    answer("cancel");
    spin("free again", || ran("EnrollStop") && ran("Release"));
    settle();
    assert!(p.dialog.borrow().is_none());

    // no password
    p.add.emit_clicked();
    let l = dialog();
    l.which.set_selected(l.which.model().unwrap().n_items() - 1);
    answer("start");
    let d = dialog();
    spin("refused", || d.say.text().contains("Not Authorized"));
    answer("cancel");

    // away
    let forget = p.rows.borrow()[0].2.clone();
    forget.emit_clicked();
    spin("removed", || p.rows.borrow().len() == 1);
    assert!(ran("DeleteEnrolledFinger right-index-finger"));
    win.window.close();
}

fn people(app: &adw::Application) {
    let w = world("people");
    let passwd = "root:x:0:0::/root:/bin/bash\nsplash:x:1000:1000:SplashOS User:/home/splash:/bin/bash\n";
    let greetd = "[default_session]\nuser = \"greeter\"\n";
    w.sys.file("/etc/passwd", passwd).file("/etc/group", "wheel:x:97:splash\n").file("/etc/greetd/config.toml", greetd).set_env("USER", "splash");
    let win = open(app, &w, "accounts");
    let p = win.panel("accounts").get::<Accounts>().people.clone();
    let refresh = || (win.panel("accounts").refresh)();
    let answer = |r: &str| {
        let d = win.window.visible_dialog().and_downcast::<adw::AlertDialog>().expect("a question");
        d.emit_by_name_with_details::<()>("response", glib::Quark::from_str(r), &[&r]);
        d.force_close();
    };
    {
        let rows = p.rows.borrow();
        assert_eq!((rows.len(), rows[0].row.title().as_str(), rows[0].row.subtitle().as_str()), (1, "SplashOS User", "splash · Administrator · You"));
        // yourself and the only administrator stay
        assert!(!rows[0].remove.is_sensitive() && !rows[0].admin.is_sensitive());
    }
    assert_eq!((p.auto.selected(), p.auto.model().unwrap().n_items()), (0, 2));
    assert!(w.slow.calls.borrow().is_empty(), "showing changes nothing");

    // a new one
    let f = p.form(None);
    let enabled = || f.dialog.is_response_enabled("ok");
    assert!(!enabled());
    f.full.set_text("Max Tester");
    assert_eq!(f.name.text(), "max");
    f.password.set_text("secret");
    assert!(!enabled() && f.problem.text().contains("8 characters"));
    f.password.set_text("secret pass");
    assert!(!enabled() && f.problem.text().contains("not the same"));
    f.again.set_text("secret pass");
    assert!(enabled());
    f.name.set_text("splash");
    assert!(!enabled() && f.problem.text().contains("in use"));
    f.name.set_text("maxt");
    f.full.set_text("Max Other");
    assert_eq!(f.name.text(), "maxt", "typed names stay");
    f.admin.set_active(true);
    settle();
    w.sys.file("/etc/passwd", &format!("{passwd}maxt:x:1001:1001:Max Other:/home/maxt:/bin/bash\n")).file("/etc/group", "wheel:x:97:splash,maxt\n");
    answer("ok");
    spin("added", || p.rows.borrow().len() == 2);
    assert_eq!(w.slow.calls.borrow().as_slice(), ["users add maxt Max Other --admin"]);
    assert_eq!(w.slow.inputs.borrow().as_slice(), ["secret pass\n"]);
    let shot = |name: &str| {
        if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
            settle();
            let _ = std::process::Command::new("import").args(["-window", "root"]).arg(PathBuf::from(dir).join(format!("{name}.png"))).status();
        }
    };
    shot("people");

    // automatic login; a refusal puts it back
    w.slow.once("users autologin", Out::fail("Error executing command as another user: Not authorized"));
    p.auto.set_selected(1);
    assert!(!p.group.is_sensitive());
    spin("refused", || p.group.is_sensitive());
    assert_eq!(p.auto.selected(), 0);
    w.sys.file("/etc/greetd/config.toml", &format!("{greetd}[initial_session]\nuser = \"splash\"\n"));
    p.auto.set_selected(2);
    assert!(w.slow.ran("users autologin splash"));
    spin("on", || p.group.is_sensitive());
    assert_eq!(p.auto.selected(), 2);
    w.sys.file("/etc/greetd/config.toml", greetd);
    p.auto.set_selected(0);
    spin("off", || p.group.is_sensitive());
    assert!(w.slow.ran("users autologin --off"));

    // no more questions for a password, but one about that first
    let asked = || w.slow.calls.borrow().iter().filter(|c| c.starts_with("users ask")).cloned().collect::<Vec<_>>();
    assert!(p.ask.is_active());
    p.ask.set_active(false);
    settle();
    shot("ask-password");
    answer("cancel");
    assert!(p.ask.is_active() && asked().is_empty());
    // the password was not typed
    w.slow.once("users ask", Out::fail("Error executing command as another user: Not authorized"));
    p.ask.set_active(false);
    settle();
    answer("off");
    spin("refused", || p.group.is_sensitive());
    assert!(p.ask.is_active());
    w.sys.file(splash_settings::users::NOT_ASKED, "");
    p.ask.set_active(false);
    settle();
    answer("off");
    spin("not asked", || p.group.is_sensitive());
    assert!(!p.ask.is_active() && p.ask.subtitle().unwrap().starts_with("Off"));
    settle();
    shot("not-asked");
    // back on without a question
    w.sys.no_file(splash_settings::users::NOT_ASKED);
    p.ask.set_active(true);
    spin("asked", || p.group.is_sensitive());
    assert!(p.ask.is_active());
    assert_eq!(asked(), ["users ask off", "users ask off", "users ask on"]);

    // (sorted: maxt, splash) no longer an administrator, another password
    w.sys.file("/etc/group", "wheel:x:97:splash\n");
    let admin = p.rows.borrow()[0].admin.clone();
    admin.set_active(false);
    spin("no administrator", || p.group.is_sensitive());
    assert!(w.slow.ran("users admin maxt off"));
    let user = p.rows.borrow()[0].user.clone();
    let f = p.form(Some(&user));
    assert!(!f.full.is_visible() && !f.admin.is_visible());
    f.password.set_text("another one");
    f.again.set_text("another one");
    settle();
    answer("ok");
    spin("changed", || p.group.is_sensitive());
    assert!(w.slow.ran("users password maxt") && w.slow.inputs.borrow().last().unwrap() == "another one\n");

    // away, after the question
    let calls = || w.slow.calls.borrow().iter().filter(|c| c.starts_with("users remove")).cloned().collect::<Vec<_>>();
    let remove = || p.rows.borrow()[0].remove.clone().emit_clicked();
    remove();
    settle();
    answer("cancel");
    assert!(calls().is_empty());
    w.slow.once("users remove", Out::fail("splash-users: This account is logged in. Log it out first"));
    remove();
    settle();
    answer("keep");
    spin("not removed", || p.group.is_sensitive());
    assert_eq!(p.rows.borrow().len(), 2);
    remove();
    settle();
    w.sys.file("/etc/passwd", passwd);
    answer("delete");
    spin("removed", || p.rows.borrow().len() == 1);
    assert_eq!(calls(), ["users remove maxt", "users remove maxt --delete-files"]);
    refresh();
    win.window.close();
}

/// The other computers of the account, as splash-link has them.
fn connected_computers(w: &World, s: &splash_settings::panels::accounts::Splash, shot: &dyn Fn(&str)) {
    use splash_link_client::{Computer, How, Stage, State, Transfer};
    let _ = w;
    let c = s.computers.as_ref().expect("splash-link is there");
    c.open.emit_by_name::<()>("activated", &[]);
    spin("the computers", || c.dialog.is_mapped());
    settle();
    // no service: nobody
    assert!(c.rows.borrow().is_empty());
    let one = |id, name: &str, how| Computer { id, name: name.into(), how };
    let t = |id: &str, sending, stage| Transfer { id: id.into(), computer: "Desktop".into(), sending, title: "holiday <1>.mp4".into(), stage, done: 30_000_000, total: 100_000_000 };
    let mut now = State { on: true, computers: vec![one(1, "Desktop & Co", How::Near), one(2, "Laptop", How::Away)], transfers: vec![t("a", true, Stage::Moving), t("b", false, Stage::Done)] };
    c.show(&now);
    settle();
    let says = |i: usize| c.rows.borrow()[i].1.subtitle().unwrap().to_string();
    assert_eq!((c.rows.borrow().len(), says(0).as_str(), says(1).as_str()), (2, "Connected on this network", "Not connected"));
    assert_eq!(c.rows.borrow()[0].1.title(), "Desktop & Co");
    assert_eq!(c.moving.borrow().iter().map(|m| (m.row.subtitle().unwrap().to_string(), m.stop.is_visible())).collect::<Vec<_>>(), [("To Desktop, 30.0\u{a0}MB of 100.0\u{a0}MB".to_string(), true), ("From Desktop, in Downloads".to_string(), false)]);
    shot("computers");
    // the rows stay when only their state changes
    let row = c.rows.borrow()[1].1.clone();
    now.computers[1].how = How::Direct;
    now.transfers.clear();
    c.show(&now);
    assert!(c.rows.borrow()[1].1 == row && says(1) == "Connected directly over the internet" && c.moving.borrow().is_empty());
    for (p, row) in &c.parts {
        assert!(row.is_active());
        row.set_active(false);
        assert!(!s.cloud.syncs(*p));
        row.set_active(true);
        assert!(s.cloud.syncs(*p));
    }
    c.dialog.force_close();
    settle();
}

/// The SplashOS account: hidden without a server, and what a sign-in does.
/// With SPLASH_CLOUD (see tests/cloud.rs) on a real one, else without a connection.
fn splash_account(app: &adw::Application) {
    use splash_account::{Me, Session};
    use splash_settings::cloud::Part;
    let w = world("no-server");
    let win = open(app, &w, "accounts");
    assert!(win.panel("accounts").get::<Accounts>().splash.is_none());
    win.window.close();

    let w = world("splash-account");
    let real = std::env::var("SPLASH_CLOUD").ok();
    w.sys.set_env("SPLASH_ACCOUNT_SERVER", real.as_deref().unwrap_or("http://127.0.0.1:1"));
    w.sys.command("splash-link");
    w.slow.on("splash-accounts --sync", Out::ok(""));
    let win = open(app, &w, "accounts");
    let a = win.panel("accounts").get::<Accounts>();
    let s = a.splash.as_ref().expect("there is a server");
    assert!(s.account.who.is_visible() && !s.manage.is_visible() && a.people.group.is_visible());
    let shot = |name: &str| {
        settle();
        if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
            std::thread::sleep(Duration::from_millis(400));
            settle();
            let _ = std::process::Command::new("import").args(["-window", "root"]).arg(PathBuf::from(dir).join(format!("splash-account-{name}.png"))).status();
        }
    };
    shot("out");
    // nobody to sync
    a.sync();
    assert!(!w.slow.ran("splash-accounts"));

    let session = match &real {
        Some(server) => glib::MainContext::default().block_on(async {
            let email = format!("gui-{}@example.org", glib::real_time());
            let me = |name: &str| Me { name: name.into(), browser: false };
            let other = Session::create(server, &email, "Ann", "a long password", &me("Desktop")).await.unwrap().0;
            let id = other.devices().await.unwrap()[0].id;
            use splash_account::sync::{apps_of, as_value, remember};
            let had: Vec<_> = [("org.example.One", "One & Only"), ("org.example.Two", "Two"), ("org.example.Three", "Three")].map(|(i, n)| (i.to_string(), n.to_string())).into();
            other.put(&apps_of(id), 0, Some(&as_value(&had))).await.unwrap();
            remember(&other, &[], id, &had, &mut Vec::new()).await.unwrap();
            // this one is new and has nothing yet
            let s = Session::sign_in(server, &email, "a long password", &me("Laptop")).await.unwrap();
            let id = s.devices().await.unwrap().iter().find(|d| d.this).unwrap().id;
            s.put(&apps_of(id), 0, Some(&json!([]))).await.unwrap();
            s
        }),
        None => Session::from_text(&json!({"server": "http://127.0.0.1:1", "email": "ann@example.org", "name": "Ann", "token": "t", "key": "00".repeat(32)}).to_string()).unwrap(),
    };
    win.window.close();
    s.cloud.keep(Some(&session)).unwrap();
    let win = open(app, &w, "accounts");
    let a = win.panel("accounts").get::<Accounts>();
    let s = a.splash.as_ref().unwrap();
    assert!(s.manage.is_visible());
    shot("in");
    connected_computers(&w, s, &shot);
    s.more.emit_by_name::<()>("activated", &[]);
    spin("the dialog", || s.dialog.is_mapped());
    assert_eq!(s.now.subtitle().as_deref(), Some("Not yet"));
    s.sync.emit_clicked();
    assert!(!s.sync.is_sensitive() && s.now.subtitle().as_deref() == Some("Syncing…"));
    spin("synced", || s.sync.is_sensitive());
    assert!(w.slow.ran("splash-accounts --sync"));
    let row = &s.parts.iter().find(|p| p.0 == Part::Apps).unwrap().1;
    assert!(row.is_active());
    row.set_active(false);
    assert!(!s.cloud.syncs(Part::Apps) && s.cloud.syncs(Part::Linked));
    spin("synced again", || s.sync.is_sensitive());
    shot("dialog");
    // the apps of before; not with the switch off
    s.mine.emit_by_name::<()>("activated", &[]);
    settle();
    assert!(s.offer.borrow().is_none());
    row.set_active(true);
    spin("synced with apps", || s.sync.is_sensitive());
    if real.is_some() {
        w.slow.on("systemctl --user start --no-block splash-accounts-sync.service", Out::ok(""));
        s.mine.emit_by_name::<()>("activated", &[]);
        spin("the question", || s.offer.borrow().as_ref().is_some_and(|o| o.dialog.is_mapped()));
        shot("reinstall");
        {
            let o = s.offer.borrow();
            let o = o.as_ref().unwrap();
            assert_eq!((o.apps.len(), o.go.label().as_deref()), (3, Some("Install 3 Apps")));
            o.apps.iter().find(|a| a.0 == "org.example.Two").unwrap().1.set_active(false);
            assert_eq!(o.go.label().as_deref(), Some("Install 2 Apps"));
            o.go.emit_clicked();
        }
        spin("it is asked for", || w.slow.ran("systemctl --user start"));
        let left = glib::MainContext::default().block_on(session.missing()).unwrap().unwrap().apps;
        assert_eq!(left, [("org.example.Two".to_string(), "Two".to_string())]);
    }
    s.dialog.force_close();

    // signed out, here or from elsewhere
    s.cloud.keep(None).unwrap();
    win.window.close();
}

/// A new install: somebody signs in, and is asked for the apps they had.
fn new_install(app: &adw::Application) {
    use splash_account::sync::{apps_of, as_value, remember};
    use splash_account::{Me, Session};
    let Ok(server) = std::env::var("SPLASH_CLOUD") else { return };
    let email = format!("new-{}@example.org", glib::real_time());
    glib::MainContext::default().block_on(async {
        let old = Session::create(&server, &email, "Ann", "a long password", &Me { name: "Old".into(), browser: false }).await.unwrap().0;
        let id = old.devices().await.unwrap()[0].id;
        let had = vec![("org.example.One".to_string(), "One".to_string())];
        old.put(&apps_of(id), 0, Some(&as_value(&had))).await.unwrap();
        remember(&old, &[], id, &had, &mut Vec::new()).await.unwrap();
        // the old install is gone
        old.sign_out().await.unwrap();
    });
    let mut w = world("new-install");
    w.sys.set_env("SPLASH_ACCOUNT_SERVER", &server);
    w.slow.on("flatpak list --app --columns=application,name", Out::ok(""));
    // the real syncing, on the test's computer
    let (sys, slow) = (w.sys.clone(), w.slow.clone());
    let spawn: Spawn = Rc::new(move |argv, done| {
        assert_eq!(argv, ["splash-accounts", "--sync"]);
        let (cloud, slow) = (splash_settings::cloud::Cloud::new(&*sys), slow.clone());
        glib::spawn_future_local(async move {
            splash_settings::cloud::once(&cloud, &*slow, &|_, _| {}).await.unwrap();
            done(Out::ok(""));
        });
    });
    Rc::get_mut(&mut w.cfg).expect("nobody has it yet").spawn = spawn;
    let win = open(app, &w, "accounts");
    let a = win.panel("accounts").get::<Accounts>();
    let s = a.splash.as_ref().unwrap();
    let sign_in = || {
        s.account.ask_sign_in();
        spin("the sign-in dialog", || win.window.visible_dialog().is_some_and(|d| d.title() == "Sign In"));
        let d = win.window.visible_dialog().unwrap();
        let (mut entries, mut buttons) = (Vec::new(), Vec::new());
        let mut all = vec![d.upcast::<gtk::Widget>()];
        while let Some(w) = all.pop() {
            let mut c = w.last_child();
            while let Some(x) = c {
                c = x.prev_sibling();
                all.push(x);
            }
            if let Some(e) = w.downcast_ref::<adw::EntryRow>() {
                entries.push(e.clone());
            } else if let Some(b) = w.downcast_ref::<gtk::Button>().filter(|b| b.label().as_deref() == Some("Sign In")) {
                buttons.push(b.clone());
            }
        }
        entries[0].set_text(&email);
        entries[1].set_text("a long password");
        buttons[0].emit_clicked();
    };
    sign_in();
    spin("the question", || s.offer.borrow().as_ref().is_some_and(|o| o.dialog.is_mapped()));
    let o = s.offer.take().unwrap();
    assert_eq!((o.apps.len(), o.apps[0].0.as_str(), o.go.label().as_deref()), (1, "org.example.One", Some("Install 1 App")));
    settle();
    if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
        std::thread::sleep(Duration::from_millis(400));
        settle();
        let _ = std::process::Command::new("import").args(["-window", "root"]).arg(PathBuf::from(dir).join("new-install.png")).status();
    }
    // not now: it does not ask again by itself
    o.dialog.close();
    a.sync();
    spin("synced", || s.sync.is_sensitive());
    let end = Instant::now() + Duration::from_millis(500);
    spin("nothing", || Instant::now() > end);
    assert!(s.offer.borrow().is_none());
    win.window.close();
}

/// An app (gdbus) asks the service on a bus of its own.
fn accounts_service(_: &adw::Application) {
    use splash_settings::accounts::{self, Answer, Store};
    const COOKIES: &str = "#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tLOGIN_INFO\tme";
    let tmp = Tmp::new("accounts-service");
    let store = Store(tmp.path("accounts"));
    std::fs::create_dir_all(&store.0).unwrap();
    let test_bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    // (it unsets DISPLAY)
    let display = std::env::var_os("DISPLAY");
    test_bus.up();
    if let Some(d) = display {
        std::env::set_var("DISPLAY", d);
    }
    let address = test_bus.bus_address().unwrap();
    let bus = gio::DBusConnection::for_address_sync(&address, gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION, None, gio::Cancellable::NONE).unwrap();
    bus.set_exit_on_close(false);
    let asked: Rc<std::cell::RefCell<Vec<String>>> = Rc::default();
    let answer = Rc::new(std::cell::Cell::new(Answer::NotNow));
    let (a, w) = (asked.clone(), answer.clone());
    let ask: accounts::Ask = Rc::new(move |who, done| {
        a.borrow_mut().push(who.key.clone());
        let w = w.clone();
        glib::timeout_add_local_once(Duration::from_millis(100), move || done(w.get()));
    });
    accounts::serve(&bus, store.clone(), ask, || Box::new(())).unwrap();
    let name = bus.unique_name().unwrap().to_string();
    let call = |program: &str, method: &str, args: &[&str]| {
        let p = std::process::Command::new(program).args(["call", "--address", &address, "--dest", &name, "--object-path", accounts::PATH, "--method"]).arg(format!("{}.{method}", accounts::INTERFACE)).args(args).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        std::thread::spawn(move || p.wait_with_output().map(|o| String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned()).unwrap())
    };
    let wait = |t: std::thread::JoinHandle<String>| {
        spin("an answer", || t.is_finished());
        t.join().unwrap()
    };
    let get = || wait(call("gdbus", "GetSession", &["youtube"]));

    assert_eq!(wait(call("gdbus", "ListAccounts", &[])).trim(), "(@as [],)");
    assert!(get().contains("Error.NotSignedIn") && asked.borrow().is_empty());
    std::fs::write(store.session(), COOKIES).unwrap();
    assert_eq!(wait(call("gdbus", "ListAccounts", &[])).trim(), "(['youtube'],)");
    assert!(wait(call("gdbus", "GetSession", &["mail"])).contains("Error.Unknown"));
    // without asking first it cannot put a session in
    assert!(wait(call("gdbus", "RenewSession", &["youtube", COOKIES])).contains("Error.Denied") && asked.borrow().is_empty());

    // the question is closed: not now, and asked again
    assert!(get().contains("Error.Denied"));
    answer.set(Answer::Allow);
    // twice at once is one question
    let (one, two) = (call("gdbus", "GetSession", &["youtube"]), call("gdbus", "GetSession", &["youtube"]));
    assert!(wait(one).contains("LOGIN_INFO") && wait(two).contains("LOGIN_INFO"));
    assert_eq!(asked.borrow().len(), 2);
    let who = asked.borrow()[0].clone();
    assert!(who.ends_with("/gdbus"), "{who}");
    // remembered
    assert!(get().contains("LOGIN_INFO") && asked.borrow().len() == 2);
    assert_eq!(wait(call("gdbus", "RenewSession", &["youtube", &COOKIES.replace("me", "new")])).trim(), "()");
    assert!(std::fs::read_to_string(store.session()).unwrap().ends_with("new"));
    // Settings takes it back
    store.set(&who, "gdbus", false).unwrap();
    assert!(get().contains("Error.Denied") && asked.borrow().len() == 2);
    // a program anybody can change is asked about every time
    let own = tmp.path("gdbus");
    std::fs::copy(&who, &own).unwrap();
    for n in [3, 4] {
        assert!(wait(call(own.to_str().unwrap(), "GetSession", &["youtube"])).contains("LOGIN_INFO"));
        assert_eq!(asked.borrow().len(), n);
    }

    // the real question
    let said = Rc::new(std::cell::Cell::new(None));
    let s = said.clone();
    let d = accounts::dialog(&accounts::Caller { key: "org.example.App".into(), name: "An App".into(), lasting: true }, Box::new(move |a| s.set(Some(a))));
    d.present(gtk::Widget::NONE);
    spin("the question", || d.is_mapped());
    if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
        let end = Instant::now() + Duration::from_millis(600);
        spin("it is drawn", || Instant::now() > end);
        let shot = std::process::Command::new("import").args(["-window", "root"]).arg(PathBuf::from(dir).join("question.png")).status();
        eprintln!("gui: picture: {shot:?}");
    }
    d.close();
    spin("closed", || said.get().is_some());
    assert_eq!(said.get(), Some(Answer::NotNow));
    let _ = bus.close_sync(gio::Cancellable::NONE);
    // (down() waits half a minute for GTK to let go of the bus)
    test_bus.stop();
    std::mem::forget(test_bus);
}

fn datetime_and_about(app: &adw::Application) {
    let w = world("time");
    w.sys.on("timedatectl show", Out::ok("Timezone=Europe/Amsterdam\nNTP=yes\nTimeUSec=Wed 2026-12-09 12:00:00 CET\n"));
    w.sys.on("timedatectl list-timezones", Out::ok("Europe/Amsterdam\nUTC\n"));
    w.sys.file("/etc/os-release", "PRETTY_NAME=\"SplashOS 0.0.1 (Kokomi)\"\nVERSION_ID=0.0.1\n");
    w.sys.file("/proc/sys/kernel/osrelease", "7.1.8\n");
    w.sys.file("/proc/cpuinfo", "model name\t: Test CPU\nmodel name\t: Test CPU\n");
    w.sys.file("/proc/meminfo", "MemTotal:       16777216 kB\n");
    w.sys.file("/proc/cmdline", "root=UUID=r ro");
    w.sys.on("blkid -U r", Out::ok("/dev/nvme0n1p3\n"));
    w.sys.on("lsblk -nro PKNAME /dev/nvme0n1p3", Out::ok("nvme0n1\n"));
    w.sys.on("lsblk -bdno SIZE /dev/nvme0n1", Out::ok("512110190592\n"));
    w.sys.on("hostnamectl hostname", Out::ok("splash-laptop\n"));
    let win = open(app, &w, "datetime");
    let d = win.panel("datetime").get::<DateTime>();
    assert!(d.ntp.is_active());
    assert_eq!(d.now.subtitle().as_deref(), Some("Wed 2026-12-09 12:00:00 CET"));
    assert_eq!(d.zone.selected(), 0);
    d.ntp.set_active(false);
    assert!(w.sys.ran("timedatectl set-ntp false"));
    settle();
    w.sys.first("timedatectl set-timezone", Out::fail("Access denied"));
    d.zone.set_selected(1);
    assert!(w.sys.ran("timedatectl set-timezone UTC"));
    settle();
    w.sys.first("timedatectl show", Out::ok("Timezone=Mars/Olympus\nNTP=no\n"));
    (win.panel("datetime").refresh)();
    assert_eq!(d.zone.subtitle().as_deref(), Some("Mars/Olympus"));

    assert!(win.show("about"));
    settle();
    let a = win.panel("about").get::<About>();
    assert_eq!(a.name.text(), "splash-laptop");
    assert_eq!(a.os.subtitle().as_deref(), Some("SplashOS 0.0.1 (Kokomi)"));
    assert_eq!(a.kernel.subtitle().as_deref(), Some("7.1.8"));
    assert_eq!(a.cpu.subtitle().as_deref(), Some("Test CPU × 2"));
    assert_eq!(a.ram.subtitle().as_deref(), Some("16 GiB"));
    assert_eq!(a.disk.subtitle().as_deref(), Some("477 GiB"));
    a.name.set_text("  new-name ");
    a.name.emit_by_name::<()>("apply", &[]);
    assert!(w.sys.ran("hostnamectl set-hostname new-name"));
    w.sys.first("hostnamectl", Out::fail(""));
    w.sys.file("/proc/sys/kernel/hostname", "fallback\n");
    w.sys.files.borrow_mut().remove("/proc/meminfo");
    w.sys.file("/proc/cmdline", "root=/dev/sda3");
    a.name.emit_by_name::<()>("apply", &[]);
    assert_eq!(a.name.text(), "fallback");
    assert_eq!(a.ram.subtitle().as_deref(), Some("Unknown"));
    assert_eq!(a.disk.subtitle().as_deref(), Some("Unknown"));
    assert!(!win.show("nope"));
    win.window.close();
}

/// No update server: an image from a file, queued, restart, cancel.
fn updates_from_file(app: &adw::Application) {
    let w = world("upfile");
    w.sys.file("/etc/os-release", "PRETTY_NAME=\"SplashOS 0.0.1\"\nVERSION_ID=0.0.1\n");
    w.sys.file("/etc/splashos/update.conf", "server=none\n");
    w.slow.on("helper status", Out::ok("current=0.0.1\ncurrent_name=SplashOS 0.0.1\n"));
    let win = open(app, &w, "updates");
    let u = win.panel("updates").get::<Updates>();
    spin("no channel", || *u.phase.borrow() == Phase::NoChannel);
    assert_eq!(u.current.title(), "SplashOS 0.0.1");
    assert_eq!(u.current.subtitle().as_deref(), Some("Version 0.0.1"));
    assert!(!u.action.is_visible() && !u.banner.is_revealed());

    w.slow.first("helper status", Out::ok("current=0.0.1\npending=0.0.2\npending_name=SplashOS 0.0.2\n"));
    u.stage_file(&PathBuf::from("/media/usb/splashos.sqfs"));
    assert_eq!(*u.phase.borrow(), Phase::Staging);
    assert!(u.progress.is_visible() && !u.from_file.is_sensitive());
    spin("queued", || *u.phase.borrow() == Phase::Queued("SplashOS 0.0.2".into()));
    assert!(w.slow.ran("helper stage /media/usb/splashos.sqfs"));
    assert_eq!(u.state.title(), "SplashOS 0.0.2 is ready to install");
    assert_eq!(u.action.label().as_deref(), Some("Restart Now"));
    u.action.emit_clicked();
    spin("reboot", || w.slow.ran("reboot now"));
    w.slow.once("reboot", Out::fail("denied"));
    u.action.emit_clicked();
    settle();

    // cancel the queued update
    w.slow.first("helper status", Out::ok("current=0.0.1\n"));
    u.cancel.emit_clicked();
    spin("cancelled", || *u.phase.borrow() == Phase::NoChannel);
    assert!(w.slow.ran("helper cancel"));
    // a cancel that fails
    u.set(Phase::Queued("X".into()));
    w.slow.once("helper cancel", Out { ok: false, stdout: "ERROR The Splash Boot Manager partition was not found\n".into(), stderr: String::new() });
    u.cancel.emit_clicked();
    spin("cancel error", || matches!(*u.phase.borrow(), Phase::Error(_)));
    assert_eq!(u.state.subtitle().as_deref(), Some("The Splash Boot Manager partition was not found"));
    // a failed staging (not an administrator)
    w.slow.once("helper stage", Out::fail("Error executing command as another user: Not authorized"));
    u.stage_file(&PathBuf::from("/x.sqfs"));
    spin("not authorized", || *u.phase.borrow() == Phase::Error("Only administrators can install updates".into()));
    // Try Again = refresh; the file chooser opens
    u.action.emit_clicked();
    spin("refreshed", || *u.phase.borrow() == Phase::NoChannel);
    u.from_file.emit_clicked();
    settle();
    win.window.close();
}

/// Update server: check, download (stand-in curl), stage, queued; the last
/// result banner.
fn updates_from_server(app: &adw::Application) {
    let w = world("upserver");
    w.sys.file("/etc/splashos/update.conf", "channel=https://updates/stable.json\n");
    w.sys.file("/etc/os-release", "VERSION_ID=0.0.1\n");
    let manifest = |v: &str, url: &str| {
        format!(r#"{{"version": "{v}", "name": "SplashOS {v}", "url": "{url}", "sha256": "{SUM}", "size": 2000, "notes": "Faster boot"}}"#)
    };
    let curl = w.cfg.curl.clone();
    w.slow.on(&format!("{curl} -fsSL --max-time 30 https://updates/stable.json"), Out::ok(&manifest("0.0.2", "https://updates/0.0.2.sqfs")));
    w.slow.on("helper status", Out::ok("current=0.0.1\nresult=failed\nresult_version=0.0.2\nresult_message=the update is damaged (checksum mismatch)\n"));
    let win = open(app, &w, "updates");
    let u = win.panel("updates").get::<Updates>();
    spin("available", || matches!(*u.phase.borrow(), Phase::Available(_)));
    assert!(u.banner.is_revealed());
    assert_eq!(u.banner.title(), "The last update could not be installed: the update is damaged (checksum mismatch)");
    assert_eq!(u.state.title(), "SplashOS 0.0.2 is available");
    assert_eq!(u.state.subtitle().as_deref(), Some("Download 0 MiB"));
    assert!(u.notes.is_visible() && u.notes.text() == "Faster boot");

    // dismiss the banner
    w.slow.first("helper status", Out::ok("current=0.0.1\nresult=ok\nresult_version=0.0.1\nresult_message=Updated\n"));
    u.banner.emit_by_name::<()>("button-clicked", &[]);
    spin("dismissed", || w.slow.ran("helper dismiss") && matches!(*u.phase.borrow(), Phase::Available(_)));
    assert!(!u.banner.is_revealed());
    assert_eq!(u.current.subtitle().as_deref(), Some("Version 0.0.1 · updated to 0.0.1"));

    // download (two progress steps), then staged with the checksum
    w.slow.first("helper status", Out::ok("current=0.0.1\npending=0.0.2\npending_name=SplashOS 0.0.2\n"));
    u.action.emit_clicked();
    assert!(matches!(*u.phase.borrow(), Phase::Downloading(_)));
    assert!(u.cancel.is_visible() && !u.action.is_visible());
    spin("progress", || u.progress.fraction() >= 0.5);
    spin("queued", || matches!(*u.phase.borrow(), Phase::Queued(_)));
    let file = w.tmp.path("cache/splashos-0.0.2.sqfs");
    assert!(w.slow.ran(&format!("helper stage --sha256 {SUM} --move {}", file.display())));
    assert!(file.is_file() && !w.tmp.path("cache/splashos-0.0.2.sqfs.part").exists());

    // already downloaded: staged straight away
    w.slow.first("helper status", Out::ok("current=0.0.1\n"));
    (win.panel("updates").refresh)();
    spin("available again", || matches!(*u.phase.borrow(), Phase::Available(_)));
    let staged = w.slow.calls.borrow().iter().filter(|c| c.starts_with("helper stage")).count();
    u.action.emit_clicked();
    spin("staged again", || w.slow.calls.borrow().iter().filter(|c| c.starts_with("helper stage")).count() == staged + 1);
    spin("settled", || !matches!(*u.phase.borrow(), Phase::Staging));
    std::fs::remove_file(&file).unwrap();

    // a patch for the running image: only the patch is downloaded
    w.slow.first("helper status", Out::ok("current=0.0.1\n"));
    let with_patch = format!(
        r#"{{"version": "0.0.6", "url": "0.0.6/splashos.sqfs", "sha256": "{SUM}", "size": 3221225472,
            "patches": [{{"from": "0.0.0", "url": "0.0.6/from-0.0.0.patch", "sha256": "{SUM}", "size": 1}},
                        {{"from": "0.0.1", "url": "0.0.6/from-0.0.1.patch", "sha256": "{SUM}", "size": 2000}}]}}"#
    );
    w.slow.first(&format!("{curl} -fsSL"), Out::ok(&with_patch));
    w.slow.first("helper status", Out::ok("current=0.0.1\n"));
    (win.panel("updates").refresh)();
    spin("0.0.6", || matches!(&*u.phase.borrow(), Phase::Available(m) if m.version == "0.0.6"));
    assert_eq!(u.state.subtitle().as_deref(), Some("Download 0 MiB instead of 3 GiB"));
    w.slow.first("helper status", Out::ok("current=0.0.1\npending=0.0.6\npending_name=SplashOS 0.0.6\n"));
    u.action.emit_clicked();
    spin("patch queued", || matches!(*u.phase.borrow(), Phase::Queued(_)));
    let patch = w.tmp.path("cache/splashos-0.0.6.patch");
    assert!(w.slow.ran(&format!("helper stage --sha256 {SUM} --move {}", patch.display())));
    std::fs::remove_file(&patch).unwrap();
    w.slow.first("helper status", Out::ok("current=0.0.1\n"));

    // cancel a download
    w.slow.first(&format!("{curl} -fsSL"), Out::ok(&manifest("0.0.3", "https://updates/slow.sqfs")));
    u.check();
    spin("0.0.3", || matches!(&*u.phase.borrow(), Phase::Available(m) if m.version == "0.0.3"));
    u.action.emit_clicked();
    spin("downloading", || matches!(*u.phase.borrow(), Phase::Downloading(_)));
    u.cancel.emit_clicked();
    assert!(matches!(*u.phase.borrow(), Phase::Available(_)));
    settle();

    // a failing download
    w.slow.first(&format!("{curl} -fsSL"), Out::ok(&manifest("0.0.4", "https://updates/fail.sqfs")));
    u.check();
    spin("0.0.4", || matches!(&*u.phase.borrow(), Phase::Available(m) if m.version == "0.0.4"));
    u.action.emit_clicked();
    spin("download failed", || matches!(*u.phase.borrow(), Phase::Error(_)));
    assert!(u.state.subtitle().unwrap().starts_with("The download failed"));

    // up to date, unreachable, garbage
    w.slow.first(&format!("{curl} -fsSL"), Out::ok(&manifest("0.0.1", "u")));
    u.check();
    spin("up to date", || *u.phase.borrow() == Phase::UpToDate);
    assert_eq!(u.action.label().as_deref(), Some("Check Again"));
    w.slow.first(&format!("{curl} -fsSL"), Out::fail("Could not resolve host"));
    u.action.emit_clicked();
    spin("unreachable", || *u.phase.borrow() == Phase::CheckFailed("Could not reach the update server".into()));
    assert_eq!(u.state.title(), "Could not check for updates");
    // a server without an image for this version
    w.slow.first(&format!("{curl} -fsSL"), Out::fail("curl: (22) The requested URL returned error: 404\n"));
    u.action.emit_clicked();
    spin("none published", || *u.phase.borrow() == Phase::NonePublished);
    assert!(u.state.title() == "No updates yet" && u.action.is_visible());
    w.slow.first(&format!("{curl} -fsSL"), Out::ok("<html>"));
    u.check();
    spin("garbage", || *u.phase.borrow() == Phase::CheckFailed("The update server sent an unreadable answer".into()));
    // the helper refuses status (no pkexec agent): still the running version
    w.slow.first("helper status", Out::fail("No authentication agent found"));
    w.slow.first(&format!("{curl} -fsSL"), Out::ok(&manifest("0.0.1", "u")));
    (win.panel("updates").refresh)();
    spin("up to date 2", || *u.phase.borrow() == Phase::UpToDate);
    // the cache cannot be created
    std::fs::remove_dir_all(w.tmp.path("cache")).unwrap();
    std::fs::write(w.tmp.path("cache"), "a file").unwrap();
    u.set(Phase::Available(splash_settings::update::Manifest::parse(&manifest("0.0.5", "u"), "").unwrap()));
    u.action.emit_clicked();
    assert!(matches!(&*u.phase.borrow(), Phase::Error(e) if e.starts_with("Could not create")));
    // curl missing
    std::fs::remove_file(w.tmp.path("cache")).unwrap();
    win.window.close();
}

fn updates_no_curl(app: &adw::Application) {
    let mut w = world("nocurl");
    Rc::get_mut(&mut w.cfg).unwrap().curl = "/nonexistent/curl".into();
    w.sys.file("/etc/splashos/update.conf", "channel=https://u/s.json\n");
    w.slow.on("helper status", Out::ok("current=0.0.1\n"));
    w.slow.on("/nonexistent/curl", Out::ok(&format!(r#"{{"version": "9", "url": "https://u/9.sqfs", "sha256": "{SUM}"}}"#)));
    let win = open(app, &w, "updates");
    let u = win.panel("updates").get::<Updates>();
    spin("available", || matches!(*u.phase.borrow(), Phase::Available(_)));
    assert_eq!(u.state.subtitle().as_deref(), Some(""));
    u.action.emit_clicked();
    assert!(matches!(&*u.phase.borrow(), Phase::Error(e) if e.starts_with("Could not start the download")));
    win.window.close();
}

fn configuration() {
    let sys = Rc::new(FakeSys::new());
    sys.set_env("SPLASH_SETTINGS_HELPER", "sudo splash-update");
    let c = Config::from_env(sys, gui::real_spawn());
    assert_eq!(c.helper, ["sudo", "splash-update"]);
    // the real spawner runs commands off the main thread
    let got = Rc::new(std::cell::RefCell::new(None));
    let g = got.clone();
    c.spawn(&["sh", "-c", "echo spawned"], move |out| *g.borrow_mut() = Some(out));
    spin("real spawn", || got.borrow().is_some());
    assert_eq!(got.borrow().as_ref().unwrap().text(), "spawned");
    let got2 = got.clone();
    c.helper(&["status"], move |out| *got2.borrow_mut() = Some(out));
    *got.borrow_mut() = None;
    spin("helper spawn", || got.borrow().is_some());
}

const TRAM: &str = r#"{
  "api": 1,
  "changed_action": "settings-changed",
  "groups": [
    { "title": "Departures <b>",
      "settings": [
        { "key": "line", "type": "choice", "title": "Line", "default": "all",
          "choices": [ {"value": "all", "title": "All lines"}, {"value": "12"}, {"value": "3"} ] },
        { "key": "walk", "type": "number", "title": "Minutes to the stop", "min": 0, "max": 30, "default": 5 },
        { "key": "notify", "type": "switch", "title": "Warn <me>", "subtitle": "Before the tram leaves", "default": true },
        { "key": "message", "type": "text", "title": "Message", "default": "Run!", "enabled_when": {"notify": true} },
        { "type": "action", "title": "Departures now", "action": "refresh", "button": "Refresh" },
        { "type": "action", "title": "Forget", "action": "fail", "confirm": "Sure?", "style": "destructive" }
      ] }
  ]
}"#;

fn app_settings(app: &adw::Application) {
    let w = world("apps");
    let write = |rel: &str, body: &str| {
        let p = w.tmp.path(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    };
    write("share/applications/com.example.Tram.desktop", "[Desktop Entry]\nType=Application\nName=Tram\nIcon=com.example.Tram\nExec=tram\n");
    write("share/splashos/settings/com.example.Tram.json", TRAM);
    write("share/applications/org.x.Plain.desktop", "[Desktop Entry]\nType=Application\nName=Plain\nExec=plain\n");
    let values = w.tmp.path("home/.config/splashos/settings/com.example.Tram.json");
    let read = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&values).unwrap_or("{}".into())).unwrap();

    let win = open(app, &w, "app/com.example.Tram");
    assert_eq!(win.panels.iter().filter(|p| p.id.starts_with("app/")).count(), 1, "only apps that declare settings");
    let panel = win.panel("app/com.example.Tram");
    assert_eq!(panel.title, "Tram");
    let p = panel.get::<AppPanel>();
    let rows = p.rows.borrow();
    assert_eq!(rows.len(), 6);
    let (Row::Choice(line, _), Row::Number(walk), Row::Switch(notify), Row::Text(message), Row::Action(_, refresh), Row::Action(_, forget)) =
        (&rows[0].1, &rows[1].1, &rows[2].1, &rows[3].1, &rows[4].1, &rows[5].1)
    else {
        panic!("rows of the wrong kind")
    };
    // the defaults, and texts that are not markup
    assert_eq!((line.selected(), walk.value(), notify.is_active(), message.text().as_str()), (0, 5.0, true, "Run!"));
    assert_eq!((notify.title().as_str(), notify.uses_markup()), ("Warn <me>", false));
    assert!(message.is_sensitive());
    assert!(!values.exists(), "showing writes nothing");

    // changes go to the app's file
    notify.set_active(false);
    assert_eq!(read(), serde_json::json!({"notify": false}));
    assert!(!message.is_sensitive(), "enabled_when");
    line.set_selected(1);
    walk.set_value(7.0);
    notify.set_active(true);
    message.set_text("Hurry");
    message.emit_by_name::<()>("apply", &[]);
    assert_eq!(read(), serde_json::json!({"notify": true, "line": "12", "walk": 7, "message": "Hurry"}));
    assert_eq!(
        *w.actions.borrow(),
        ["notify", "line", "walk", "notify", "message"].map(|k| format!("com.example.Tram /com/example/Tram settings-changed {k}")),
        "the app hears of every change"
    );
    w.actions.borrow_mut().clear();

    // the app changes its file itself: the rows follow
    std::fs::write(&values, r#"{"line": "3", "walk": 99}"#).unwrap();
    spin("file change", || line.selected() == 2);
    assert_eq!((walk.value(), message.text().as_str()), (5.0, "Run!"), "bad values are defaults");

    // actions
    refresh.emit_clicked();
    assert_eq!(*w.actions.borrow(), ["com.example.Tram /com/example/Tram refresh -"]);
    forget.emit_clicked();
    settle();
    assert_eq!(w.actions.borrow().len(), 1, "asks first");
    drop(rows);

    // a broken declaration: one row that says so
    write("share/splashos/settings/com.example.Tram.json", "{\"api\": 9, \"groups\": []}");
    (panel.refresh)();
    assert!(p.rows.borrow().is_empty());
    win.window.close();
    settle();
}

fn mouse(app: &adw::Application) {
    use splash_settings::panels::mouse::Mouse;
    let w = world("mouse");
    let (m, t) = ("org.gnome.desktop.peripherals.mouse", "org.gnome.desktop.peripherals.touchpad");
    w.sys.on(&format!("gsettings list-recursively {m}"), Out::ok(&format!("{m} accel-profile 'flat'\n{m} left-handed true\n{m} natural-scroll false\n{m} speed 0.5\n")));
    w.sys.on(&format!("gsettings list-recursively {t}"), Out::ok(&format!("{t} click-method 'areas'\n{t} edge-scrolling-enabled false\n{t} two-finger-scrolling-enabled true\n{t} tap-to-click true\n{t} speed 0.0\n")));
    w.sys.on("gsettings set", Out::ok(""));
    let win = open(app, &w, "mouse");
    let p = win.panel("mouse").get::<Mouse>();
    assert_eq!((p.primary.selected(), p.speed.value(), p.acceleration.is_active(), p.natural.is_active()), (1, 0.5, false, false));
    assert!(!p.touchpad.is_visible(), "there is none");
    let udev = w.tmp.path("root/run/udev/data");
    std::fs::create_dir_all(&udev).unwrap();
    std::fs::write(udev.join("c13:70"), "E:ID_INPUT=1\nE:ID_INPUT_TOUCHPAD=1\n").unwrap();
    (win.panel("mouse").refresh)();
    assert!(p.touchpad.is_visible() && p.pad_tap.is_active());
    assert_eq!((p.pad_click.selected(), p.pad_edge.selected()), (2, 0));
    assert!(!w.sys.ran("gsettings set"), "showing changes nothing");

    p.natural.set_active(true);
    p.acceleration.set_active(true);
    p.primary.set_selected(0);
    p.pad_edge.set_selected(1);
    for c in [format!("{m} natural-scroll true"), format!("{m} accel-profile 'default'"), format!("{m} left-handed false"), format!("{t} edge-scrolling-enabled true"), format!("{t} two-finger-scrolling-enabled false")] {
        assert!(w.sys.ran(&format!("gsettings set {c}")), "{c}: {:?}", w.sys.calls.borrow());
    }
    // a slider: only where it stops
    p.speed.set_value(0.75);
    p.speed.set_value(-0.5);
    spin("the speed", || w.sys.ran(&format!("gsettings set {m} speed -0.5")));
    assert!(!w.sys.ran(&format!("gsettings set {m} speed 0.75")));
    win.window.close();
    settle();
}

fn keyboard(app: &adw::Application) {
    use splash_settings::panels::keyboard::Keyboard;
    let w = world("keyboard");
    let (s, k) = ("org.gnome.desktop.input-sources", "org.gnome.desktop.peripherals.keyboard");
    let now = |sources: &str| w.sys.first(&format!("gsettings list-recursively {s}"), Out::ok(&format!("{s} sources {sources}\n{s} xkb-options ['compose:menu', 'caps:none']\n"))).ran("");
    now("@a(ss) []");
    w.sys.on(&format!("gsettings list-recursively {k}"), Out::ok(&format!("{k} delay uint32 300\n{k} repeat true\n{k} repeat-interval uint32 50\n")));
    w.sys.on("gsettings set", Out::ok(""));
    w.sys.file("/usr/share/X11/xkb/rules/evdev.lst", "! layout\n  us   English (US)\n  be   Belgian\n  fr   French\n  de   German\n! variant\n  dvorak  us: English (Dvorak)\n");
    let win = open(app, &w, "keyboard");
    let p = win.panel("keyboard").get::<Keyboard>();
    assert_eq!(titles(&p.rows.borrow()), ["English (US)"]);
    assert_eq!((p.login.subtitle().as_deref(), p.same.is_visible()), (Some("English (US)"), false));
    assert_eq!((p.compose.selected(), p.alternate.selected(), p.speed.value(), p.delay.value()), (4, 0, 20.0, 300.0));
    assert!(!w.sys.ran("gsettings set"), "showing changes nothing");

    // add: search, then a click
    p.add.emit_by_name::<()>("activated", &[]);
    settle();
    let (_, search, list) = p.picker.borrow().clone().unwrap();
    let shown = |list: &gtk::ListBox| (0..).map_while(|i| list.row_at_index(i)).filter(|r| r.is_child_visible()).map(|r| r.downcast::<adw::ActionRow>().unwrap()).collect::<Vec<_>>();
    assert_eq!(titles(&shown(&list)), ["Belgian", "English (Dvorak)", "French", "German"], "not the one in use");
    search.set_text("dvo ENG");
    spin("the search", || shown(&list).len() == 1);
    now("[('xkb', 'us'), ('xkb', 'us+dvorak')]");
    list.emit_by_name::<()>("row-activated", &[&shown(&list)[0]]);
    settle();
    assert!(w.sys.ran(&format!("gsettings set {s} sources [('xkb', 'us'), ('xkb', 'us+dvorak')]")), "{:?}", w.sys.calls.borrow());
    spin("the rows", || p.rows.borrow().len() == 2);
    assert!(p.group.description().unwrap().contains("Super+Space"));

    // the login screen
    assert!(p.same.is_visible());
    w.slow.on("localectl", Out::fail(""));
    p.same.emit_clicked();
    spin("localectl", || w.slow.ran("localectl --no-ask-password set-x11-keymap us,us  ,dvorak grp:win_space_toggle"));
    settle();
    assert!(p.same.is_visible() && p.same.is_sensitive(), "it did not work");

    // order, and away
    now("[('xkb', 'us+dvorak'), ('xkb', 'us')]");
    gtk::prelude::WidgetExt::activate_action(&p.rows.borrow()[1], "layout.up", None).unwrap();
    spin("the order", || titles(&p.rows.borrow()) == ["English (Dvorak)", "English (US)"]);
    now("[('xkb', 'us')]");
    p.remove(0);
    assert!(w.sys.calls.borrow().iter().any(|c| c == &format!("gsettings set {s} sources [('xkb', 'us')]")));
    spin("one left", || p.rows.borrow().len() == 1);
    p.remove(0);
    assert_eq!(p.sources.borrow().len(), 1, "one has to stay");
    now("[('xkb', 'us'), ('xkb', 'be'), ('xkb', 'fr'), ('xkb', 'de')]");
    (win.panel("keyboard").refresh)();
    assert!(!p.add.is_sensitive());

    p.compose.set_selected(1);
    assert!(w.sys.ran(&format!("gsettings set {s} xkb-options ['caps:none', 'compose:ralt']")));
    p.repeat.set_active(false);
    assert!(w.sys.ran(&format!("gsettings set {k} repeat false")) && !p.speed.is_sensitive());
    // copy and paste: the shell follows its settings, the rest of which stays
    let file = w.tmp.path("home/.config/splashos/settings/com.splashos.Shell.json");
    assert!(p.copy.selected() == 0 && !file.exists(), "showing changes nothing");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, r#"{"window-gap": 4}"#).unwrap();
    p.copy.set_selected(1);
    let values: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(values, serde_json::json!({ "window-gap": 4, "copy-paste-keys": "ctrl" }));
    std::fs::write(&file, r#"{"copy-paste-keys": "super"}"#).unwrap();
    (win.panel("keyboard").refresh)();
    assert_eq!(p.copy.selected(), 0);
    picture("keyboard");
    p.shortcuts.emit_by_name::<()>("activated", &[]);
    settle();
    win.window.close();
    settle();
}

/// Which files are searched.
fn finding(app: &adw::Application) {
    use splash_search_client::{home, Settings};
    use splash_settings::panels::finding::{Finding, List};
    let w = world("finding");
    let win = open(app, &w, "search");
    let p = win.panel("search").get::<Finding>();
    let restarts = || w.slow.calls.borrow().iter().filter(|c| *c == "systemctl --user restart splash-search.service").count();
    // as it is without any settings; looking changes nothing
    assert!(p.on.is_active() && p.see.is_active() && !p.kept.is_visible());
    assert_eq!((titles(&p.searched.rows.borrow()), titles(&p.left_out.rows.borrow())), (vec!["Home".to_string()], vec![]));
    assert!(restarts() == 0 && Settings::load() == Settings::default());
    // no pictures
    p.see.set_active(false);
    assert!(!Settings::load().see && Settings::load().on);
    // folders: added, moved to the other list, removed
    p.add(List::Searched, "/mnt/disk/Photos & <Films>".into());
    p.add(List::LeftOut, home().join("Private"));
    settle();
    picture("finding");
    assert_eq!((titles(&p.searched.rows.borrow()), titles(&p.left_out.rows.borrow())), (vec!["Home".to_string(), "Photos & <Films>".into()], vec!["Private".to_string()]));
    p.add(List::Searched, home().join("Private"));
    assert_eq!(Settings::load().without, Vec::<PathBuf>::new());
    p.add(List::LeftOut, home().join("Private"));
    let bin = |row: &adw::ActionRow| {
        fn go(w: &gtk::Widget) -> Option<gtk::Button> {
            let mut c = w.first_child();
            while let Some(x) = c {
                if let Some(b) = x.clone().downcast::<gtk::Button>().ok().or_else(|| go(&x)) {
                    return Some(b);
                }
                c = x.next_sibling();
            }
            None
        }
        go(row.upcast_ref()).unwrap()
    };
    let home_row = p.searched.rows.borrow()[0].clone();
    bin(&home_row).emit_clicked();
    let s = Settings::load();
    assert_eq!((s.folders, s.without), (vec![PathBuf::from("/mnt/disk/Photos & <Films>")], vec![home().join("Private")]));
    let last = p.searched.rows.borrow()[0].clone();
    bin(&last).emit_clicked();
    assert!(Settings::load().folders.is_empty() && p.searched.group.description().unwrap().contains("add one"));
    // off: the rest is for later, and what is known can be deleted
    p.on.set_active(false);
    assert!(!Settings::load().on && !p.see.is_sensitive() && !p.searched.group.is_sensitive() && p.kept.is_visible());
    assert!(!splash_search_client::available());
    settle();
    picture("finding-off");
    // each change starts the service again
    assert_eq!(restarts(), 8);
    w.slow.on("splash-search --forget", Out::ok(""));
    p.forget.emit_clicked();
    spin("deleted", || w.slow.ran("splash-search --forget") && p.forget.is_sensitive());
    // found by other words, and on again
    win.search_bar.set_search_mode(true);
    win.search.set_text("indexing");
    spin("the page", || win.results.row_at_index(0).is_some_and(|r| first_label(&r) == "Search"));
    p.on.set_active(true);
    assert!(Settings::load().on && !p.kept.is_visible());
    win.window.close();
    settle();
}

fn search(app: &adw::Application) {
    let w = world("search");
    let win = open(app, &w, "network");
    let side = || win.side.visible_child_name().unwrap().to_string();
    assert_eq!(side(), "panels");
    win.search_bar.set_search_mode(true);
    win.search.set_text("time zone");
    spin("the results", || side() == "results");
    win.search.emit_by_name::<()>("activate", &[]);
    spin("the page", || win.split.content() == Some(win.panel("datetime").page.clone()));
    win.search.set_text("time");
    spin("the page first", || win.results.row_at_index(0).is_some_and(|r| first_label(&r) == "Date & Time"));
    // another word for a page
    win.search.set_text("monitor");
    spin("other results", || win.results.row_at_index(0).is_some_and(|r| first_label(&r) == "Displays"));
    win.search.set_text("qwxyz");
    spin("no results", || side() == "none");
    win.search_bar.set_search_mode(false);
    spin("the pages again", || side() == "panels");
    win.window.close();
    settle();
}

/// `gsettings list-recursively` answers these keys, before anything else.
fn keys(w: &World, schema: &str, keys: &[(&str, &str)]) {
    let name = schema.split(':').next().unwrap();
    let all: String = keys.iter().map(|(k, v)| format!("{name} {k} {v}\n")).collect();
    w.sys.first(&format!("gsettings list-recursively {schema}"), Out::ok(&all));
}

fn notifications(app: &adw::Application) {
    use splash_settings::panels::notifications::Notifications;
    let w = world("notifications");
    let n = "org.gnome.desktop.notifications";
    let path = |id: &str| format!("{n}.application:/org/gnome/desktop/notifications/application/{id}/");
    w.sys.on("gsettings set", Out::ok(""));
    keys(&w, n, &[("show-banners", "false"), ("application-children", "['test-one', 'gone-app']")]);
    keys(&w, &path("test-one"), &[("application-id", "'test.One.desktop'"), ("enable", "true"), ("show-banners", "false")]);
    keys(&w, &path("gone-app"), &[("application-id", "'gone.App.desktop'")]);
    let win = open(app, &w, "notifications");
    let p = win.panel("notifications").get::<Notifications>();
    assert!(p.quiet.is_active());
    let row = |id: &str| p.rows.borrow().iter().find(|r| r.0 == id).map(|r| r.1.clone());
    assert_eq!(row("test-one").map(|r| (r.title().to_string(), r.selected())), Some(("One".into(), 1)));
    assert_eq!(row("test-two").map(|r| r.selected()), Some(0), "says that it sends some");
    assert!(row("gone-app").is_none() && row("test-three").is_none());
    assert!(!w.sys.ran("gsettings set"), "showing changes nothing");
    row("test-two").unwrap().set_selected(2);
    for c in [format!("{} enable false", path("test-two")), format!("{} application-id 'test.Two.desktop'", path("test-two")), format!("{n} application-children ['test-one', 'gone-app', 'test-two']")] {
        assert!(w.sys.ran(&format!("gsettings set {c}")), "{c}: {:?}", w.sys.calls.borrow());
    }
    p.quiet.set_active(false);
    assert!(w.sys.ran(&format!("gsettings set {n} show-banners true")));
    win.window.close();
    settle();
}

fn registry(app: &adw::Application) {
    use splash_settings::panels::registry::{Registry, View};
    let w = world("registry");
    let folder = |path: &str, more: &str| Out::ok(&format!(r#"{{"path":"{path}","name":"x","locked":false{more}}}"#));
    let value = |v: &str, changed: bool| format!(r#"{{"name":"Sleep","path":"/system/a/Sleep","kind":"bool","value":"{v}","default":"yes","changed":{changed},"choices":["yes","no"],"strict":true,"writable":true}}"#);
    let a = |v: &str, changed| folder("/system/a", &format!(r#","extensible":true,"values":[{},{{"name":"Size","path":"/system/a/Size","kind":"integer","value":"5","default":"5","min":1,"max":9,"writable":true}}]"#, value(v, changed)));
    w.slow.on("registry --json list /", folder("/", r#","folders":[{"name":"system","path":"/system","folders":true},{"name":"kernel","path":"/kernel","folders":true}]"#));
    w.slow.first("registry --json list /system", folder("/system", r#","folders":[{"name":"a","path":"/system/a","folders":false},{"name":"b","path":"/system/b","folders":false}]"#));
    w.slow.first("registry --json list /system/a", a("yes", false));
    w.slow.first("registry --json list /system/b", Out::ok(r#"{"path":"/system/b","name":"b","locked":true}"#));
    w.slow.first("registry --json list /nothing", Out { ok: false, stderr: "registry: There is no /nothing\n".into(), ..Out::default() });
    w.slow.first("pkexec /usr/bin/registry --json list /system/b", folder("/system/b", r#","values":[{"name":"K","path":"/system/b/K","value":"v","writable":true}]"#));
    let win = open(app, &w, "registry");
    let p = win.panel("registry").get::<Registry>();
    let page = || p.stack.visible_child_name().unwrap().to_string();
    let names = || titles(&p.rows.borrow());
    spin("the roots", || names() == ["system", "kernel"] && p.tree.n_items() == 2);

    // the row with the focus goes away while there is text to select at the top: that was a crash
    w.slow.first("registry --json list /kernel", folder("/kernel", r#","source":"/usr/share/kernel","folders":[{"name":"c","path":"/kernel/c","folders":false}]"#));
    let focused = |n: usize| gtk::prelude::GtkWindowExt::focus(&win.window).is_some_and(|f| f == p.rows.borrow()[n] || f.is_ancestor(&p.rows.borrow()[n]));
    assert!(p.rows.borrow()[1].grab_focus() && focused(1));
    p.rows.borrow()[1].emit_activate();
    spin("the folder of the kernel", || names() == ["c"]);
    spin("the focus on the first row", || focused(0));

    // a path that is typed: the tree opens down to it
    p.path.set_text(" system/a/ ");
    p.path.emit_activate();
    spin("the folder", || names() == ["Sleep", "Size"]);
    spin("the tree", || p.tree.n_items() == 4 && p.tree.selected() == 1);
    assert_eq!(p.path.text(), "/system/a");

    // a switch; the program says what is so afterwards
    fn switch(w: &gtk::Widget) -> Option<gtk::Switch> {
        let mut c = w.first_child();
        while let Some(x) = c {
            if let Some(s) = x.clone().downcast::<gtk::Switch>().ok().or_else(|| switch(&x)) {
                return Some(s);
            }
            c = x.next_sibling();
        }
        None
    }
    w.slow.first("registry --json set /system/a/Sleep no", Out::ok(""));
    w.slow.first("registry --json list /system/a", a("no", true));
    let s = switch(p.rows.borrow()[0].upcast_ref()).unwrap();
    assert!(s.is_active());
    s.set_active(false);
    spin("set", || p.shown.borrow().values[0].changed);
    assert!(!switch(p.rows.borrow()[0].upcast_ref()).unwrap().is_active());

    // the dialog stays open with what is wrong
    w.slow.first("registry --json set /system/a/Size 5x", Out { ok: false, stderr: "registry: Size is a number\n".into(), ..Out::default() });
    let row = p.rows.borrow()[1].clone();
    row.emit_by_name::<()>("activated", &[]);
    settle();
    let d = win.window.visible_dialog().expect("the setting");
    fn entry(w: &gtk::Widget) -> Option<adw::EntryRow> {
        let mut c = w.first_child();
        while let Some(x) = c {
            if let Some(e) = x.clone().downcast::<adw::EntryRow>().ok().or_else(|| entry(&x)) {
                return Some(e);
            }
            c = x.next_sibling();
        }
        None
    }
    let save = button_in(&d, "_Save");
    assert!(!save.is_sensitive(), "nothing to save");
    entry(d.upcast_ref()).unwrap().set_text("5x");
    save.emit_clicked();
    spin("refused", || w.slow.ran("registry --json set /system/a/Size 5x") && save.is_sensitive());
    assert!(win.window.visible_dialog().is_some());
    w.slow.first("registry --json set /system/a/Size 7", Out::ok(""));
    entry(d.upcast_ref()).unwrap().set_text("7");
    save.emit_clicked();
    spin("saved", || win.window.visible_dialog().is_none());

    // only for administrators
    p.tree.set_selected(2);
    spin("locked", || page() == "status" && p.status.title() == "Administrator Needed");
    assert!(p.unlock.is_visible());
    p.unlock.emit_clicked();
    spin("unlocked", || page() == "list" && names() == ["K"]);

    p.go("/nothing");
    spin("not there", || page() == "status" && p.status.title() == "Folder Not Found");
    w.slow.first("registry --json changes", Out::ok(&format!("[{}]", value("no", true))));
    p.open(View::Changes);
    spin("the changes", || page() == "list" && names() == ["Sleep"]);
    w.slow.first("registry --json reset /system/a/Sleep", Out::ok(""));
    w.slow.first("registry --json changes", Out::ok("[]"));
    p.change(vec!["reset".into(), "/system/a/Sleep".into()], |why| assert!(why.is_none()));
    spin("no changes", || page() == "status" && p.status.title() == "No Changes");

    // not in the simple view
    w.cfg.advanced.set(false);
    settle();
    assert_ne!(win.sidebar.selected_row().map(|r| win.panels[r.index() as usize].id.clone()).as_deref(), Some("registry"));
    win.window.close();
    settle();
}

fn power(app: &adw::Application) {
    use splash_settings::panels::power::Power;
    let w = world("power");
    w.sys.on("gsettings set", Out::ok(""));
    keys(&w, "org.gnome.desktop.session", &[("idle-delay", "uint32 420")]);
    keys(&w, "org.gnome.desktop.interface", &[("show-battery-percentage", "false")]);
    w.sys.on("upower -i", Out::ok("  battery\n    present:   yes\n    state:   charging\n    percentage:   40%\n"));
    let win = open(app, &w, "power");
    let p = win.panel("power").get::<Power>();
    assert_eq!((p.battery.is_visible(), p.level.subtitle().as_deref()), (true, Some("40 %, charging")));
    assert!(!p.plugged.is_visible() && !p.button.is_visible(), "a shell without these keys");
    // a value that is not in the list
    assert_eq!(p.blank.selected_item().and_downcast::<gtk::StringObject>().unwrap().string(), "Custom");
    p.blank.set_selected(2);
    assert!(w.sys.ran("gsettings set org.gnome.desktop.session idle-delay uint32 300") || w.sys.ran("gsettings set org.gnome.desktop.session idle-delay 300"), "{:?}", w.sys.calls.borrow());
    keys(&w, "org.gnome.desktop.session", &[("idle-delay", "uint32 300")]);
    keys(&w, "com.splashos.power", &[("sleep-plugged-in", "uint32 0"), ("sleep-on-battery", "uint32 900"), ("power-button", "'suspend'")]);
    (win.panel("power").refresh)();
    assert_eq!((p.blank.selected(), p.blank.model().unwrap().n_items()), (2, 7));
    assert_eq!((p.plugged.selected(), p.on_battery.selected(), p.button.selected()), (5, 1, 1));
    // no battery
    w.sys.first("upower -i", Out::ok("  unknown\n    percentage: 0%\n"));
    (win.panel("power").refresh)();
    assert!(!p.battery.is_visible() && !p.on_battery.is_visible() && p.plugged.title() == "Sleep");
    p.button.set_selected(0);
    assert!(w.sys.ran("gsettings set com.splashos.power power-button 'power-off'"));
    win.window.close();
    settle();
}

fn accessibility(app: &adw::Application) {
    use splash_settings::panels::accessibility::Accessibility;
    let w = world("accessibility");
    let i = "org.gnome.desktop.interface";
    w.sys.on("gsettings set", Out::ok(""));
    keys(&w, i, &[("text-scaling-factor", "1.25"), ("cursor-size", "24"), ("overlay-scrolling", "true"), ("enable-animations", "true"), ("cursor-blink", "true")]);
    keys(&w, "org.gnome.desktop.a11y.interface", &[("high-contrast", "false")]);
    let win = open(app, &w, "accessibility");
    let p = win.panel("accessibility").get::<Accessibility>();
    assert_eq!((p.text.selected(), p.cursor.selected(), p.contrast.is_active()), (1, 0, false));
    assert!(!w.sys.ran("gsettings set"));
    p.text.set_selected(2);
    p.cursor.set_selected(2);
    p.contrast.set_active(true);
    for c in [format!("{i} text-scaling-factor 1.5"), format!("{i} cursor-size 48"), "org.gnome.desktop.a11y.interface high-contrast true".into()] {
        assert!(w.sys.ran(&format!("gsettings set {c}")), "{c}");
    }
    win.window.close();
    settle();
}

fn default_apps(app: &adw::Application) {
    use splash_settings::panels::defaults::Defaults;
    let w = world("defaults");
    let win = open(app, &w, "defaults");
    let p = win.panel("defaults").get::<Defaults>();
    let mail = p.rows.iter().find(|r| r.title() == "Mail").unwrap();
    let name = || mail.selected_item().and_downcast::<gtk::StringObject>().map(|s| s.string().to_string());
    assert_eq!((name().as_deref(), mail.model().unwrap().n_items()), (Some("One"), 2));
    mail.set_selected(1);
    assert_eq!(gio::AppInfo::default_for_type("x-scheme-handler/mailto", false).unwrap().id().as_deref(), Some("test.Two.desktop"));
    (win.panel("defaults").refresh)();
    assert_eq!(name().as_deref(), Some("Two"));
    win.window.close();
    settle();
}

fn connections(app: &adw::Application) {
    let w = world("connections");
    w.sys.on("nmcli -t -f DEVICE,TYPE,STATE,CONNECTION device", Out::ok("eth0:ethernet:connected:Wired 1\nwlan0:wifi:disconnected:\n"));
    w.sys.on("nmcli -t -f WIFI general", Out::ok("enabled\n"));
    w.sys.on("nmcli -t -f GENERAL.HWADDR,IP4,IP6 device show eth0", Out::ok("GENERAL.HWADDR:52\\:54\nIP4.ADDRESS[1]:10.0.2.15/24\n"));
    w.sys.on("nmcli -t -f ipv4 connection show id Wired 1", Out::ok("ipv4.method:auto\nipv4.dns:\nipv4.addresses:\n"));
    let win = open(app, &w, "network");
    let n = win.panel("network").get::<Network>();
    // the button is the last in the row
    fn button(w: &gtk::Widget) -> Option<gtk::Button> {
        if let Some(b) = w.downcast_ref::<gtk::Button>() {
            return Some(b.clone());
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            if let Some(b) = button(&x) {
                return Some(b);
            }
            c = x.next_sibling();
        }
        None
    }
    button(n.wired_rows.borrow()[0].upcast_ref()).unwrap().emit_clicked();
    settle();
    let c = n.details.borrow().clone().unwrap();
    assert_eq!((c.method.selected(), c.address.is_visible()), (0, false));
    c.method.set_selected(1);
    assert!(c.address.is_visible());
    c.apply.emit_clicked();
    assert!(c.banner.is_revealed() && !w.slow.ran("nmcli"), "no address yet");
    c.address.set_text("10.0.2.50/24");
    c.apply.emit_clicked();
    spin("the change", || w.slow.ran("nmcli connection modify id Wired 1 ipv4.method manual ipv4.addresses 10.0.2.50/24"));

    n.hidden.emit_by_name::<()>("activated", &[]);
    settle();
    let (d, name, password) = n.hidden_dialog.borrow().clone().unwrap();
    assert!(!d.is_response_enabled("connect"));
    name.set_text("Attic");
    password.set_text("secret12");
    assert!(d.is_response_enabled("connect"));
    d.emit_by_name::<()>("response", &[&"connect"]);
    spin("the hidden network", || w.slow.ran("nmcli device wifi connect Attic password secret12 hidden yes"));
    d.force_close();
    w.sys.first("nmcli -t -f DEVICE,TYPE,STATE,CONNECTION device", Out::fail(""));
    (win.panel("network").refresh)();
    assert!(!n.hidden.is_visible(), "no NetworkManager");
    win.window.close();
    settle();
}

/// The first label below `w`.
fn first_label(w: &impl IsA<gtk::Widget>) -> String {
    fn find(w: &gtk::Widget) -> Option<String> {
        if let Some(l) = w.downcast_ref::<gtk::Label>() {
            return Some(l.label().to_string());
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            if let Some(l) = find(&x) {
                return Some(l);
            }
            c = x.next_sibling();
        }
        None
    }
    find(w.upcast_ref()).unwrap_or_default()
}

/// The icons on the desktop: SplashShell declares them, without being an app.
fn desktop(app: &adw::Application) {
    let w = world("desktop");
    let win = open(app, &w, "appearance");
    assert!(win.panels.iter().all(|p| p.id != "desktop"), "without a shell that declares it");
    win.window.close();
    let file = w.tmp.path("share/splashos/settings/com.splashos.Shell.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let switch = |key: &str, on: bool, when: &str| format!(r#"{{"key": "{key}", "type": "switch", "title": "{key}", "default": {on}{when}}}"#);
    let when = r#", "enabled_when": {"desktop-icons": true}"#;
    std::fs::write(&file, format!(r#"{{"api": 1, "groups": [{{"title": "Icons", "settings": [{}, {}]}}]}}"#, switch("desktop-icons", false, ""), switch("desktop-trash", true, when))).unwrap();

    let win = open(app, &w, "desktop");
    let ids: Vec<&str> = win.panels.iter().map(|p| p.id.as_str()).collect();
    let at = ids.iter().position(|i| *i == "desktop").unwrap();
    assert_eq!((ids[at - 1], ids.iter().any(|i| i.starts_with("app/"))), ("appearance", false), "{ids:?}");
    let panel = win.panel("desktop");
    assert_eq!(panel.title, "Desktop");
    let p = panel.get::<AppPanel>();
    let rows = p.rows.borrow();
    let (Row::Switch(icons), Row::Switch(trash)) = (&rows[0].1, &rows[1].1) else { panic!("not switches") };
    assert_eq!((icons.is_active(), trash.is_active(), trash.is_sensitive()), (false, true, false));
    icons.set_active(true);
    assert!(trash.is_sensitive());
    trash.set_active(false);
    let values = std::fs::read_to_string(w.tmp.path("home/.config/splashos/settings/com.splashos.Shell.json")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&values).unwrap(), json!({"desktop-icons": true, "desktop-trash": false}));
    win.window.close();
    settle();
}

fn main() {
    // only ever the virtual display: with WAYLAND_DISPLAY set GTK would
    // open the test windows on the developer's real desktop
    std::env::remove_var("WAYLAND_DISPLAY");
    // the default apps are GIO's, which reads its folders once: not the
    // developer's own
    let xdg = Tmp::new("xdg");
    let apps = xdg.path("data/applications");
    std::fs::create_dir_all(&apps).unwrap();
    for (id, name, extra) in [("test.One", "One", ""), ("test.Two", "Two", "X-GNOME-UsesNotifications=true\n"), ("test.Three", "Three", "")] {
        std::fs::write(apps.join(format!("{id}.desktop")), format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\nMimeType=application/pdf;x-scheme-handler/mailto;\n{extra}")).unwrap();
    }
    std::fs::write(apps.join("mimeinfo.cache"), "[MIME Cache]\nx-scheme-handler/mailto=test.One.desktop;test.Two.desktop;\n").unwrap();
    std::env::set_var("XDG_DATA_HOME", xdg.path("data"));
    std::env::set_var("XDG_STATE_HOME", xdg.path("state"));
    std::env::set_var("XDG_CONFIG_HOME", xdg.path("config"));
    // (a program that is there; it is never run)
    std::env::set_var("SPLASH_SEARCH", "/bin/true");
    std::env::set_var("GDK_BACKEND", "x11");
    gtk::init().expect("the GUI tests need a display: run them under xvfb-run -a");
    adw::init().unwrap();
    configuration();
    let app = adw::Application::builder().application_id("com.splashos.SettingsTest").flags(gtk::gio::ApplicationFlags::NON_UNIQUE).build();
    let failed = Rc::new(std::cell::Cell::new(true));
    let f = failed.clone();
    app.connect_activate(move |app| {
        let hold = app.hold();
        type Scenario = fn(&adw::Application);
        let scenarios: [(&str, Scenario); 41] = [
            ("network", network),
            ("bluetooth", bluetooth),
            ("sound", sound),
            ("displays", displays),
            ("devices", devices),
            ("extra drivers", extra_drivers),
            ("drivers", drivers),
            ("disks", disks),
            ("partitions", partitions),
            ("storage", storage),
            ("sidebar", sidebar),
            ("password", password),
            ("simple view", simple),
            ("appearance", appearance),
            ("date & time, about", datetime_and_about),
            ("updates from a file", updates_from_file),
            ("updates from the server", updates_from_server),
            ("updates without curl", updates_no_curl),
            ("privacy", privacy),
            ("accounts", accounts),
            ("accounts with files", linked),
            ("accounts with calendars", linked_calendars),
            ("password managers", password_managers),
            ("the real Passwords", real_passwords),
            ("SplashOS account", splash_account),
            ("new install", new_install),
            ("people", people),
            ("fingerprints", fingerprints),
            ("the accounts service", accounts_service),
            ("settings of apps", app_settings),
            ("desktop", desktop),
            ("mouse", mouse),
            ("keyboard", keyboard),
            ("search", search),
            ("searching files", finding),
            ("notifications", notifications),
            ("power", power),
            ("registry", registry),
            ("accessibility", accessibility),
            ("default apps", default_apps),
            ("connections", connections),
        ];
        // `-- devices drivers`: only these
        let only: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect();
        assert!(only.iter().all(|o| scenarios.iter().any(|(n, _)| n == o)), "no such scenario: {only:?}");
        for (name, s) in scenarios.into_iter().filter(|(n, _)| only.is_empty() || only.iter().any(|o| o == n)) {
            eprintln!("gui: {name}");
            s(app);
        }
        f.set(false);
        drop(hold);
        app.quit();
    });
    app.run_with_args::<&str>(&[]);
    assert!(!failed.get(), "a scenario did not finish");
    eprintln!("gui: {} passed", if std::env::args().len() > 1 { "the chosen scenarios" } else { "all scenarios" });
}
