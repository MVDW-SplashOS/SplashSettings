//! The accounts service: apps ask it over D-Bus for an account of the user,
//! the user is asked the first time, and Settings → Accounts shows who may.
//!
//! Bus name `com.splashos.Accounts`, object `/com/splashos/Accounts`,
//! interface `com.splashos.Accounts1` (Flatpaks need
//! `--talk-name=com.splashos.Accounts`):
//!
//! - `ListAccounts() → as`: what is signed in: `youtube`. Not secret.
//! - `GetSession(s service) → s`: the cookies, in Netscape's format (curl's
//!   and yt-dlp's). Waits for the user when they have to be asked, so call
//!   it without a time limit.
//! - `RenewSession(s service, s cookies)`: sites renew cookies in their
//!   answers; who used a session hands the new ones back.
//!
//! Errors: `com.splashos.Accounts.Error.NotSignedIn`, `.Denied`,
//! `.Unknown` (no such service), `.Failed`.
//!
//! Who asks is what the bus and the kernel say, not the app: a Flatpak by
//! its id, other programs by their file. The answer is only remembered when
//! that cannot be another program the next time. For Flatpaks this is a
//! wall; programs outside a sandbox run as the user and could read the file
//! themselves.

use crate::appsettings::{read_values, write_value, Dirs};
use crate::sys::RealSys;
use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::json;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const NAME: &str = "com.splashos.Accounts";
pub const PATH: &str = "/com/splashos/Accounts";
pub const INTERFACE: &str = "com.splashos.Accounts1";
const YOUTUBE: &str = "youtube";
/// Signing in says what it is for: this one needs no question.
const PLAYER: (&str, &str) = ("/usr/bin/splash-media", "Media");

const XML: &str = r#"<node><interface name="com.splashos.Accounts1">
<method name="ListAccounts"><arg type="as" direction="out"/></method>
<method name="GetSession"><arg name="service" type="s" direction="in"/><arg name="cookies" type="s" direction="out"/></method>
<method name="RenewSession"><arg name="service" type="s" direction="in"/><arg name="cookies" type="s" direction="in"/></method>
</interface></node>"#;

// ---------------------------------------------------------------------------
// What is kept

/// The folder with the sessions and who may use them.
#[derive(Clone, Debug)]
pub struct Store(pub PathBuf);

/// An app that asked before.
#[derive(Clone, Debug, PartialEq)]
pub struct Grant {
    pub key: String,
    pub name: String,
    pub allowed: bool,
}

impl Store {
    pub fn new(dirs: &Dirs) -> Store {
        Store(dirs.user_data.join("splashos/accounts"))
    }

    /// The YouTube session; Surf writes it.
    pub fn session(&self) -> PathBuf {
        self.0.join("google.cookies")
    }

    fn permissions(&self) -> PathBuf {
        self.0.join("permissions.json")
    }

    /// Who asked, by name.
    pub fn grants(&self) -> Vec<Grant> {
        let mut all: Vec<Grant> = read_values(&self.permissions()).iter().filter_map(|(k, v)| Some(Grant { key: k.clone(), name: v["name"].as_str()?.into(), allowed: v["allowed"] == true })).collect();
        if all.iter().all(|g| g.key != PLAYER.0) {
            all.push(Grant { key: PLAYER.0.into(), name: PLAYER.1.into(), allowed: true });
        }
        all.sort_by_key(|g| g.name.to_lowercase());
        all
    }

    pub fn set(&self, key: &str, name: &str, allowed: bool) -> Result<(), String> {
        write_value(&self.permissions(), key, json!({"name": name, "allowed": allowed}))
    }

    fn allowed(&self, key: &str) -> Option<bool> {
        self.grants().iter().find(|g| g.key == key).map(|g| g.allowed)
    }

    fn renew(&self, cookies: &str) -> Result<(), String> {
        let file = self.session();
        // signed out in the meantime
        if !file.is_file() {
            return Err("nobody is signed in".into());
        }
        if !is_session(cookies) {
            return Err("this is not a signed-in YouTube session".into());
        }
        // Media uses another account by now, and these are of the one before
        let old = std::fs::read_to_string(&file).unwrap_or_default();
        if let (Some(a), Some(b)) = (whose(&old), whose(cookies)) {
            if a != b {
                return Err("this session is of another account".into());
            }
        }
        glib::file_set_contents_full(&file, cookies.as_bytes(), glib::FileSetContentsFlags::CONSISTENT, 0o600).map_err(|e| e.to_string())
    }
}

/// The cookie that stays the same for as long as somebody is signed in.
fn whose(cookies: &str) -> Option<&str> {
    cookies.lines().map(|l| l.split('\t').collect::<Vec<_>>()).filter(|f| f.len() == 7 && ["SAPISID", "__Secure-3PAPISID"].contains(&f[5])).max_by_key(|f| f[5] == "SAPISID").map(|f| f[6])
}

/// Cookies of YouTube only, with somebody signed in.
pub(crate) fn is_session(text: &str) -> bool {
    let mut signed_in = false;
    for line in text.lines() {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let domain = f[0].trim_start_matches('.');
        if f.len() != 7 || !(domain == "youtube.com" || domain.ends_with(".youtube.com")) {
            return false;
        }
        signed_in |= f[5] == "LOGIN_INFO" && !f[6].is_empty();
    }
    signed_in && text.len() < 200_000
}

// ---------------------------------------------------------------------------
// Who asks

#[derive(Clone, Debug, PartialEq)]
pub struct Caller {
    /// a Flatpak's id, or the program's file
    pub key: String,
    pub name: String,
    /// it is the same program the next time
    pub lasting: bool,
}

/// The process behind a bus connection (for a Flatpak: its bus proxy, which
/// has the sandbox's /.flatpak-info too).
pub fn caller(proc: &Path) -> Option<Caller> {
    let info = proc.join("root/.flatpak-info");
    match std::fs::read_to_string(&info) {
        Ok(text) => {
            let keys = glib::KeyFile::new();
            keys.load_from_data(&text, glib::KeyFileFlags::NONE).ok()?;
            let id = keys.string("Application", "name").ok()?.to_string();
            let name = gio::DesktopAppInfo::new(&format!("{id}.desktop")).map_or(id.clone(), |a| a.name().to_string());
            return Some(Caller { key: id, name, lasting: true });
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        // a sandbox that cannot be looked into is not trusted
        Err(_) => return None,
    }
    let exe = std::fs::read_link(proc.join("exe")).ok()?;
    // (AppInfo::executable() panics for apps without a command)
    let program = |a: &gio::AppInfo| glib::shell_parse_argv(a.commandline()?).ok().and_then(|v| glib::find_program_in_path(v.first()?)?.canonicalize().ok());
    let name = gio::AppInfo::all().into_iter().find(|a| program(a).as_deref() == Some(&exe)).map(|a| a.name().to_string());
    Some(Caller { key: exe.to_str()?.into(), name: name.unwrap_or_else(|| exe.to_string_lossy().into()), lasting: lasting(&exe) })
}

/// Not one that anybody can replace, and not one that runs what it is given.
fn lasting(exe: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    const RUN_OTHERS: [&str; 16] = ["python", "pypy", "bash", "dash", "sh", "zsh", "fish", "busybox", "perl", "ruby", "node", "gjs", "lua", "java", "php", "electron"];
    let name = exe.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    // python3.14, lua5.4
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-');
    std::fs::metadata(exe).is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0) && !RUN_OTHERS.contains(&name)
}

// ---------------------------------------------------------------------------
// The service

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    Allow,
    Deny,
    /// closed without an answer
    NotNow,
}

/// Asks the user; the tests answer themselves.
pub type Ask = Rc<dyn Fn(&Caller, Box<dyn FnOnce(Answer)>)>;

type Waiting = Box<dyn FnOnce(bool)>;

struct Service {
    store: Store,
    ask: Ask,
    /// questions that are open, and what waits for them
    open: RefCell<Vec<(String, Vec<Waiting>)>>,
}

fn fail(call: gio::DBusMethodInvocation, kind: &str, text: &str) {
    call.return_dbus_error(&format!("{NAME}.Error.{kind}"), text);
}

/// Puts the service on the bus. `busy` is held while somebody waits.
pub fn serve(bus: &gio::DBusConnection, store: Store, ask: Ask, busy: impl Fn() -> Box<dyn std::any::Any> + 'static) -> Result<gio::RegistrationId, glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(XML)?;
    let interface = node.lookup_interface(INTERFACE).expect("in the XML");
    let service = Rc::new(Service { store, ask, open: RefCell::default() });
    bus.register_object(PATH, &interface)
        .method_call(move |bus, sender, _, _, method, args, call| {
            let hold = busy();
            let (service, method, sender) = (service.clone(), method.to_string(), sender.unwrap_or_default().to_string());
            glib::spawn_future_local(async move {
                service.answer(&bus, &sender, &method, args, call).await;
                drop(hold);
            });
        })
        .build()
}

impl Service {
    async fn answer(&self, bus: &gio::DBusConnection, sender: &str, method: &str, args: glib::Variant, call: gio::DBusMethodInvocation) {
        let there = self.store.session().is_file();
        if method == "ListAccounts" {
            let all: Vec<&str> = there.then_some(YOUTUBE).into_iter().collect();
            return call.return_value(Some(&(all,).to_variant()));
        }
        if args.child_value(0).str() != Some(YOUTUBE) {
            return fail(call, "Unknown", "there is no such service");
        }
        if !there {
            return fail(call, "NotSignedIn", "nobody is signed in");
        }
        let pid = bus.call_future(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetConnectionUnixProcessID", Some(&(sender,).to_variant()), None, gio::DBusCallFlags::NONE, -1).await;
        let who = pid.ok().and_then(|r| r.child_value(0).get::<u32>()).and_then(|pid| caller(Path::new(&format!("/proc/{pid}"))));
        let Some(who) = who else { return fail(call, "Denied", "it is not clear which app asks") };
        let allowed = match self.store.allowed(&who.key).filter(|_| who.lasting) {
            Some(known) => known,
            // only who has the session can renew it
            None if method == "RenewSession" => false,
            None => self.question(&who).await,
        };
        if !allowed {
            return fail(call, "Denied", "the user does not allow it");
        }
        if method == "RenewSession" {
            return match self.store.renew(args.child_value(1).str().unwrap_or("")) {
                Ok(()) => call.return_value(None),
                Err(e) => fail(call, "Failed", &e),
            };
        }
        // (signed out while the question was open)
        match std::fs::read_to_string(self.store.session()) {
            Ok(cookies) => call.return_value(Some(&(cookies,).to_variant())),
            Err(_) => fail(call, "NotSignedIn", "nobody is signed in"),
        }
    }

    /// One question for an app, however often it asks meanwhile.
    async fn question(&self, who: &Caller) -> bool {
        let (tx, rx) = futures_channel();
        let waiting: Waiting = Box::new(tx);
        let known = {
            let mut open = self.open.borrow_mut();
            match open.iter_mut().find(|(k, _)| *k == who.key) {
                Some((_, all)) => {
                    all.push(waiting);
                    true
                }
                None => {
                    open.push((who.key.clone(), vec![waiting]));
                    false
                }
            }
        };
        if !known {
            let (atx, arx) = futures_channel();
            (self.ask)(who, Box::new(atx));
            let answer = arx.await;
            if who.lasting && answer != Answer::NotNow {
                if let Err(e) = self.store.set(&who.key, &who.name, answer == Answer::Allow) {
                    eprintln!("splash-accounts: {e}");
                }
            }
            let mut open = self.open.borrow_mut();
            let at = open.iter().position(|(k, _)| *k == who.key).expect("it is open");
            for w in open.remove(at).1 {
                w(answer == Answer::Allow);
            }
        }
        rx.await
    }
}

/// A value that comes later, on this thread.
fn futures_channel<T: 'static>() -> (impl FnOnce(T), impl std::future::Future<Output = T>) {
    type Slot<T> = Rc<RefCell<(Option<T>, Option<std::task::Waker>)>>;
    let slot: Slot<T> = Rc::new(RefCell::new((None, None)));
    let s = slot.clone();
    let send = move |v| {
        let waker = {
            let mut s = s.borrow_mut();
            s.0 = Some(v);
            s.1.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    };
    let receive = std::future::poll_fn(move |cx| {
        let mut s = slot.borrow_mut();
        match s.0.take() {
            Some(v) => std::task::Poll::Ready(v),
            None => {
                s.1 = Some(cx.waker().clone());
                std::task::Poll::Pending
            }
        }
    });
    (send, receive)
}

/// The question, in a window of its own.
pub fn dialog(who: &Caller, done: Box<dyn FnOnce(Answer)>) -> adw::AlertDialog {
    let note = if who.lasting { "You can change this in Settings, under Accounts." } else { "It will be asked again the next time." };
    let d = adw::AlertDialog::new(Some(&format!("Allow {} to Use Your YouTube Account?", who.name)), Some(&format!("It can see your recommendations and subscriptions, and do on YouTube what you can.\n\n{}\n\n{note}", who.key.replace('/', "/\u{200b}"))));
    d.add_responses(&[("deny", "Don't Allow"), ("allow", "Allow")]);
    d.set_close_response("close");
    d.set_default_response(Some("deny"));
    let done = RefCell::new(Some(done));
    d.connect_response(None, move |_, r| {
        if let Some(done) = done.take() {
            done(match r {
                "allow" => Answer::Allow,
                "deny" => Answer::Deny,
                _ => Answer::NotNow,
            });
        }
    });
    d
}

pub fn run() -> glib::ExitCode {
    let app = gio::Application::builder().application_id(NAME).flags(gio::ApplicationFlags::IS_SERVICE).inactivity_timeout(30_000).build();
    let ask: Ask = Rc::new(|who, done| {
        // GTK only when there is a question
        if let Err(e) = adw::init() {
            eprintln!("splash-accounts: cannot ask: {e}");
            return done(Answer::NotNow);
        }
        dialog(who, done).present(gtk::Widget::NONE);
    });
    let registration = RefCell::new(None);
    app.connect_startup(move |app| {
        let Some(bus) = app.dbus_connection() else { return };
        let a = app.clone();
        let store = Store::new(&Dirs::from_sys(&RealSys::default()));
        match serve(&bus, store, ask.clone(), move || Box::new(a.hold())) {
            Ok(id) => {
                registration.replace(Some(id));
            }
            Err(e) => eprintln!("splash-accounts: {e}"),
        }
    });
    app.connect_activate(|_| {});
    app.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "# Netscape HTTP Cookie File\n#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tLOGIN_INFO\tme\n";

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("splash-accounts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn sessions() {
        assert!(is_session(SESSION));
        for bad in ["", "# Netscape", "nonsense", &SESSION.replace(".youtube.com", ".google.com"), &SESSION.replace(".youtube.com", ".notyoutube.com"), &SESSION.replace("LOGIN_INFO", "PREF")] {
            assert!(!is_session(bad), "{bad}");
        }
    }

    #[test]
    fn grants() {
        let s = Store(tmp("grants"));
        assert_eq!(s.grants(), [Grant { key: PLAYER.0.into(), name: PLAYER.1.into(), allowed: true }]);
        s.set("org.example.App", "An App", false).unwrap();
        assert_eq!((s.allowed("org.example.App"), s.allowed(PLAYER.0), s.allowed("other")), (Some(false), Some(true), None));
        s.set(PLAYER.0, PLAYER.1, false).unwrap();
        assert_eq!((s.grants().len(), s.allowed(PLAYER.0)), (2, Some(false)));
        // signing out is not undone by an app that still had the session
        assert!(s.renew(SESSION).is_err() && !s.session().exists());
        std::fs::write(s.session(), "old").unwrap();
        assert!(s.renew("nonsense").is_err());
        s.renew(SESSION).unwrap();
        assert_eq!(std::fs::read_to_string(s.session()).unwrap(), SESSION);
        // nor is it given to an account that took its place
        let of = |id: &str| format!("{SESSION}.youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\t{id}\n");
        s.renew(&of("a")).unwrap();
        s.renew(&of("a").replace("LOGIN_INFO\tme", "LOGIN_INFO\tnew")).unwrap();
        assert!(s.renew(&of("b")).is_err());
        let _ = std::fs::remove_dir_all(s.0);
    }

    #[test]
    fn callers() {
        let proc = tmp("proc");
        std::fs::create_dir_all(proc.join("root")).unwrap();
        std::os::unix::fs::symlink("/usr/bin/env", proc.join("exe")).unwrap();
        let c = caller(&proc).unwrap();
        assert_eq!((c.key.as_str(), c.lasting), ("/usr/bin/env", true));
        // a Flatpak, whatever its program is called
        std::fs::write(proc.join("root/.flatpak-info"), "[Application]\nname=org.example.App\n").unwrap();
        assert_eq!(caller(&proc).unwrap(), Caller { key: "org.example.App".into(), name: "org.example.App".into(), lasting: true });
        std::fs::write(proc.join("root/.flatpak-info"), "nonsense").unwrap();
        assert_eq!(caller(&proc), None);
        assert_eq!(caller(Path::new("/nonexistent")), None);
        // anybody can change these, or have them run something else
        let own = proc.join("program");
        std::fs::write(&own, "").unwrap();
        assert!(!lasting(&own));
        if let Ok(sh) = Path::new("/bin/sh").canonicalize() {
            assert!(!lasting(&sh));
        }
        let _ = std::fs::remove_dir_all(proc);
    }
}
