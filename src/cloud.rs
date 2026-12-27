//! The SplashOS account on this computer: where it is kept, and what goes
//! into it. The account itself, its rows and the rules of syncing are in
//! SplashKit (`splash-account`), which the website uses too.
//!
//! `splash-accounts --sync` runs [`run`] every quarter of an hour
//! (data/splash-accounts-sync.timer), when an app was installed or removed
//! (splash-accounts-sync.path), when one is sent to this computer
//! (splash-accounts-wait.service) and when Settings asks. It makes the linked
//! accounts and some settings the same as in the account, says which apps are
//! here, and installs apps that were sent to this computer. The account keeps
//! the list of apps, so a new install can have them back: Settings asks after
//! signing in, and sends them to the computer it is on.
//!
//! In `~/.local/share/splashos/accounts`, only for the user:
//! - `splashos.json`: who is signed in, with the key of the account
//! - `sync.json`: what was the same the last time, gone after signing out
//! - `sync-options.json`: the switches of the Accounts page

use crate::accounts::{is_session, Store};
use crate::appsettings::{read_values, write_value, Dirs};
use crate::sys::{RealSys, Sys};
use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::{Map, Value};
use splash_account::sync::{self, App, Memory, Thing};
use splash_account::{Host, Me, Session, Wrong};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The server of SplashOS. Empty: there is none yet, and the page does not
/// show the account.
const SERVER: &str = "";

/// What every computer of somebody should have. Not here: what belongs to the
/// screen, the mouse or the keyboard that is in front of them.
const SETTINGS: [(&str, &[&str]); 5] = [
    ("org.gnome.desktop.interface", &["color-scheme", "accent-color", "clock-format", "clock-show-date", "clock-show-seconds", "clock-show-weekday", "enable-animations", "show-battery-percentage"]),
    ("org.gnome.desktop.a11y.interface", &["high-contrast", "show-status-shapes"]),
    ("org.gnome.desktop.notifications", &["show-banners"]),
    ("org.gnome.desktop.peripherals.mouse", &["natural-scroll"]),
    ("org.gnome.desktop.peripherals.touchpad", &["natural-scroll", "tap-to-click"]),
];

/// An app that cannot be installed is not tried for ever.
const TRIES: i64 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Linked,
    Settings,
    Apps,
    /// synced by Notes itself
    Notes,
    /// not synced, but straight from one computer to the other, by splash-link
    Files,
    Clipboard,
    Notifications,
}

impl Part {
    pub const ALL: [Part; 4] = [Part::Linked, Part::Settings, Part::Apps, Part::Notes];
    pub const LINK: [Part; 3] = [Part::Files, Part::Clipboard, Part::Notifications];

    fn key(self) -> &'static str {
        match self {
            Part::Linked => "linked",
            Part::Settings => "settings",
            Part::Apps => "apps",
            Part::Notes => "notes",
            // SplashLink reads them by these names
            Part::Files => "link-files",
            Part::Clipboard => "link-clipboard",
            Part::Notifications => "link-notifications",
        }
    }
}

/// The files.
#[derive(Clone, Debug)]
pub struct Cloud {
    pub store: Store,
    /// "" when there is none
    pub server: String,
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    glib::file_set_contents_full(path, text.as_bytes(), glib::FileSetContentsFlags::CONSISTENT, 0o600).map_err(|e| e.to_string())
}

impl Cloud {
    pub fn new(sys: &dyn Sys) -> Cloud {
        let dirs = Dirs::from_sys(sys);
        // a server of your own: {"server": "https://…"}
        let own = read_values(&dirs.user_config.join("splashos/account.json")).get("server").and_then(Value::as_str).map(String::from);
        let server = sys.env("SPLASH_ACCOUNT_SERVER").or(own).unwrap_or_else(|| SERVER.into());
        Cloud { store: Store::new(&dirs), server: server.trim_end_matches('/').into() }
    }

    pub fn session_file(&self) -> PathBuf {
        self.store.0.join("splashos.json")
    }

    fn memory_file(&self) -> PathBuf {
        self.store.0.join("sync.json")
    }

    fn options_file(&self) -> PathBuf {
        self.store.0.join("sync-options.json")
    }

    pub fn session(&self) -> Option<Session> {
        Session::from_text(&std::fs::read_to_string(self.session_file()).ok()?)
    }

    pub fn keep(&self, s: Option<&Session>) -> Result<(), String> {
        match s {
            Some(s) => write(&self.session_file(), &s.to_text()),
            None => {
                // who signs in next is new here
                for f in [self.session_file(), self.memory_file()] {
                    match std::fs::remove_file(&f) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
                        _ => {}
                    }
                }
                Ok(())
            }
        }
    }

    pub fn syncs(&self, p: Part) -> bool {
        read_values(&self.options_file()).get(p.key()) != Some(&Value::Bool(false))
    }

    pub fn set_syncs(&self, p: Part, on: bool) -> Result<(), String> {
        write_value(&self.options_file(), p.key(), on.into())
    }

    /// When it was last the same as the account, in seconds.
    pub fn last(&self) -> Option<i64> {
        read_values(&self.memory_file()).get("when")?.as_i64()
    }
}

/// What this computer is called.
pub fn device_name(sys: &dyn Sys) -> String {
    let out = sys.run("hostnamectl", &["hostname", "--pretty"]);
    let name = if out.ok && !out.text().is_empty() { out.text().to_string() } else { sys.run("hostnamectl", &["hostname"]).text().to_string() };
    if name.is_empty() { "SplashOS".into() } else { name }
}

/// For the rows of SplashKit.
pub struct Here {
    pub cloud: Cloud,
    pub sys: Rc<dyn Sys>,
    /// somebody signed in or out
    pub changed: Box<dyn Fn(bool)>,
}

impl Host for Here {
    fn server(&self) -> String {
        self.cloud.server.clone()
    }
    fn me(&self) -> Me {
        Me { name: device_name(&*self.sys), browser: false }
    }
    fn load(&self) -> Option<Session> {
        self.cloud.session()
    }
    fn save(&self, s: Option<&Session>) {
        if let Err(e) = self.cloud.keep(s) {
            eprintln!("splash-settings: the account could not be kept: {e}");
        }
        (self.changed)(s.is_some());
    }
}

// ---------------------------------------------------------------------------
// What is synced

/// The YouTube session (src/accounts.rs).
fn linked(store: &Store) -> Thing {
    let (g, s) = (store.session(), store.session());
    Thing {
        name: "account/youtube".into(),
        get: Box::new(move || std::fs::read_to_string(&g).ok().filter(|t| is_session(t)).map(Value::String)),
        set: Box::new(move |v| {
            let r = match v.and_then(Value::as_str) {
                Some(t) if is_session(t) => write(&s, t),
                Some(_) => Ok(()),
                None => std::fs::remove_file(&s).map_err(|e| e.to_string()),
            };
            if let Err(e) = r {
                eprintln!("splash-accounts: {}: {e}", s.display());
            }
        }),
    }
}

/// The settings there are here. `None` for one that was never changed.
fn settings() -> Vec<Thing> {
    let Some(source) = gio::SettingsSchemaSource::default() else { return Vec::new() };
    let mut all = Vec::new();
    for (id, keys) in SETTINGS {
        let Some(schema) = source.lookup(id, true) else { continue };
        let settings = gio::Settings::new(id);
        for key in keys.iter().filter(|k| schema.has_key(k)) {
            let (g, s, schema) = (settings.clone(), settings.clone(), schema.key(key));
            all.push(Thing {
                name: format!("setting/{id}/{key}"),
                get: Box::new(move || g.user_value(key).map(|v| v.print(false).as_str().into())),
                set: Box::new(move |v| match v {
                    None => s.reset(key),
                    Some(v) => {
                        // another version of SplashOS may have other choices
                        let v = v.as_str().and_then(|t| glib::Variant::parse(Some(&schema.value_type()), t).ok()).filter(|v| schema.range_check(v));
                        if let Some(v) = v {
                            let _ = s.set_value(key, &v);
                        }
                    }
                }),
            });
        }
    }
    all
}

/// The apps that are here. None: flatpak does not say.
fn apps(sys: &dyn Sys) -> Option<Vec<App>> {
    let out = sys.run("flatpak", &["list", "--app", "--columns=application,name"]);
    if !out.ok {
        return None;
    }
    let mut all: Vec<App> = out.stdout.lines().filter_map(|l| l.trim().split_once('\t')).filter(|(id, _)| gio::Application::id_is_valid(id)).map(|(id, name)| (id.into(), name.into())).collect();
    all.sort();
    all.dedup_by(|a, b| a.0 == b.0);
    Some(all)
}

/// From the first place that has it.
fn install(sys: &dyn Sys, app: &str) -> Result<(), String> {
    let remotes = sys.run("flatpak", &["remotes", "--columns=name,options"]);
    let mut wrong = "there is no place to get apps from".to_string();
    for (name, options) in remotes.stdout.lines().filter_map(|l| l.trim().split_once('\t')) {
        let whose = if options.split(',').any(|o| o == "user") { "--user" } else { "--system" };
        let out = sys.run("flatpak", &["install", "--noninteractive", "-y", whose, "--or-update", name, app]);
        if out.ok {
            return Ok(());
        }
        wrong = out.stderr.trim().to_string();
    }
    Err(wrong)
}

fn tell(title: &str, body: &str) {
    let hints = std::collections::HashMap::<String, glib::Variant>::from([("desktop-entry".into(), "com.splashos.Store".to_variant())]);
    let what = ("Store", 0u32, "com.splashos.Store", title, body, Vec::<String>::new(), hints, -1i32).to_variant();
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE);
    let r = bus.and_then(|b| b.call_sync(Some("org.freedesktop.Notifications"), "/org/freedesktop/Notifications", "org.freedesktop.Notifications", "Notify", Some(&what), None, gio::DBusCallFlags::NONE, 5000, gio::Cancellable::NONE));
    if let Err(e) = r {
        eprintln!("splash-accounts: {title}: {e}");
    }
}

/// One at a time: held for as long as the file is open.
fn only_one(dir: &Path) -> Option<std::fs::File> {
    use std::os::fd::AsRawFd;
    std::fs::create_dir_all(dir).ok()?;
    let f = std::fs::File::create(dir.join("sync.lock")).ok()?;
    (unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(f)
}

/// Everything, once. `say` shows a notification.
pub async fn once(cloud: &Cloud, sys: &dyn Sys, say: &dyn Fn(&str, &str)) -> Result<(), Wrong> {
    let Some(_only) = cloud.session().and_then(|_| only_one(&cloud.store.0)) else { return Ok(()) };
    // the apps it installed belong in the account too, and the path unit does
    // not see what happens while this runs; more may have been sent meanwhile
    for _ in 0..10 {
        if !pass(cloud, sys, say).await? {
            break;
        }
    }
    Ok(())
}

/// Was something installed?
async fn pass(cloud: &Cloud, sys: &dyn Sys, say: &dyn Fn(&str, &str)) -> Result<bool, Wrong> {
    let Some(session) = cloud.session() else { return Ok(false) };
    // it may have been signed out while waiting; then nothing is written
    let kept = |file: &Map<String, Value>| {
        if cloud.session().as_ref().is_some_and(|s| *s == session) {
            if let Err(e) = write(&cloud.memory_file(), &Value::Object(file.clone()).to_string()) {
                eprintln!("splash-accounts: {e}");
            }
        }
    };
    let mut file = read_values(&cloud.memory_file());
    let device = match file.get("device").and_then(Value::as_i64) {
        Some(d) => d,
        None => session.devices().await?.iter().find(|d| d.this).ok_or(Wrong::Server)?.id,
    };
    file.insert("device".into(), device.into());

    let mut things = Vec::new();
    if cloud.syncs(Part::Linked) {
        things.push(linked(&cloud.store));
    }
    if cloud.syncs(Part::Settings) {
        things.extend(settings());
    }
    let shares = cloud.syncs(Part::Apps);
    let here = if shares { apps(sys) } else { None };
    if !shares || here.is_some() {
        // only this computer writes it
        let list = here.as_deref().map(sync::as_value);
        things.push(Thing { name: sync::apps_of(device), get: Box::new(move || list.clone()), set: Box::new(|_| {}) });
    }
    let mut memory: Memory = file.get("memory").and_then(Value::as_object).cloned().unwrap_or_default();
    let done = sync::sync(&session, &things, &mut memory).await;
    gio::Settings::sync();
    // also what went well before it went wrong
    file.insert("memory".into(), memory.into());
    if let (Ok(items), Some(here)) = (&done, &here) {
        let mut before: Vec<String> = file.get("apps").and_then(Value::as_array).into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect();
        if let Err(e) = sync::remember(&session, items, device, here, &mut before).await {
            // the next time
            eprintln!("splash-accounts: {e}");
        }
        file.insert("apps".into(), before.into());
    }
    if done.is_ok() {
        file.insert("when".into(), (glib::real_time() / 1_000_000).into());
    }
    kept(&file);
    let items = done?;
    if !shares {
        return Ok(false);
    }

    let mut tries = file.get("tries").and_then(Value::as_object).cloned().unwrap_or_default();
    let sent = sync::for_device(&items, device);
    // those this computer asked for itself, told all at once
    let mut back = Vec::new();
    let mut installed = false;
    for s in &sent {
        let from = &s.from;
        let result = install(sys, &s.app);
        let done = result.is_ok();
        match result {
            Ok(()) => {
                installed = true;
                let name = sys.run("flatpak", &["info", &s.app]).stdout.lines().find(|l| !l.trim().is_empty()).map_or(s.app.clone(), |l| l.split(" - ").next().unwrap_or(l).trim().into());
                match from.is_empty() {
                    true => back.push(name),
                    false => say(&format!("{name} Is Installed"), &format!("It was sent from {from}.")),
                }
            }
            Err(e) => {
                eprintln!("splash-accounts: {}: {e}", s.app);
                let n = tries.get(&s.app).and_then(Value::as_i64).unwrap_or(0) + 1;
                tries.insert(s.app.clone(), n.into());
                if n < TRIES {
                    continue;
                }
                say("An App Could Not Be Installed", &match from.is_empty() {
                    true => format!("Try {} in the Store.", s.app),
                    false => format!("{} was sent from {from}. Try it in the Store.", s.app),
                });
            }
        }
        // who sent it sees what became of it
        match tries.remove(&s.app) {
            Some(_) if !done => session.refused(s).await?,
            _ => session.received(s).await?,
        }
    }
    match &back[..] {
        [] => {}
        [one] => say(&format!("{one} Is Installed"), "It is back on this computer."),
        all => say("Your Apps Are Installed", &all.join(", ")),
    }
    let old = file.insert("tries".into(), tries.clone().into());
    if old != Some(tries.into()) {
        kept(&file);
    }
    Ok(installed)
}

/// Waits until an app is sent to this computer, for at most half a minute, and
/// starts the sync for it. `since` is where it was. False: nothing to wait for.
pub async fn wait(cloud: &Cloud, sys: &dyn Sys, since: &mut i64) -> Result<bool, Wrong> {
    let Some(session) = cloud.session().filter(|_| cloud.syncs(Part::Apps)) else { return Ok(false) };
    // the first sync finds out which device this is
    let Some(device) = read_values(&cloud.memory_file()).get("device").and_then(Value::as_i64) else { return Ok(true) };
    let start = || {
        let out = sys.run("systemctl", &["--user", "start", "splash-accounts-sync.service"]);
        if !out.ok {
            eprintln!("splash-accounts: {}", out.stderr.trim());
        }
    };
    let (clock, items) = session.changes(*since, 25).await?;
    *since = clock;
    let sent = sync::for_device(&items, device);
    if !sent.is_empty() {
        start();
        // it may have been busy already, and not have seen this one
        let (_, now) = session.items(0).await?;
        if sync::for_device(&now, device).iter().any(|s| sent.contains(s)) {
            start();
        }
    }
    Ok(true)
}

/// `--wait`: for as long as somebody is signed in.
pub fn run_wait() -> glib::ExitCode {
    let sys = RealSys::patient();
    let cloud = Cloud::new(&sys);
    let now = || glib::monotonic_time() / 1_000_000;
    let (mut since, mut who, mut pause) = (0, cloud.session(), 0u64);
    glib::MainContext::default().block_on(async {
        loop {
            let begun = now();
            match wait(&cloud, &sys, &mut since).await {
                Ok(true) => pause = 0,
                Ok(false) => return glib::ExitCode::SUCCESS,
                // the sync says it, and signs out
                Err(Wrong::SignedOut) => return glib::ExitCode::SUCCESS,
                // no connection: ask less and less often
                Err(_) => pause = (pause * 2).clamp(15, 300),
            }
            let s = cloud.session();
            if s != who {
                (since, who) = (0, s);
            }
            // also when the server answers at once
            let rest = pause.max(5u64.saturating_sub((now() - begun) as u64));
            glib::timeout_future_seconds(rest as u32).await;
        }
    })
}

pub fn run() -> glib::ExitCode {
    let sys = RealSys::patient();
    let cloud = Cloud::new(&sys);
    let before = cloud.session();
    match glib::MainContext::default().block_on(once(&cloud, &sys, &tell)) {
        Ok(()) => glib::ExitCode::SUCCESS,
        // no connection is nothing special
        Err(Wrong::Offline) => glib::ExitCode::SUCCESS,
        Err(e) => {
            if e == Wrong::SignedOut && cloud.session() == before {
                let _ = cloud.keep(None);
            }
            eprintln!("splash-accounts: {e}");
            glib::ExitCode::FAILURE
        }
    }
}
