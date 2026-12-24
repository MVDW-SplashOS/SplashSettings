//! "Password Managers" on the Accounts page. Passwords (the app and service
//! `splash-passwords`) does the work and keeps what signs in; this asks for
//! it once, and shows `managers.json`, which Passwords writes.
//!
//! What is typed here goes through a pipe, as others can listen on the bus.

use crate::gui::{self, Config};
use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

/// The app.
pub const APP: &str = "splash-passwords";
pub const NAME: &str = "com.splashos.Passwords";
pub const PATH: &str = "/com/splashos/Passwords/Managers";
pub const INTERFACE: &str = "com.splashos.Passwords.Managers";

const EXPLAIN: &str = "Their logins come together in Passwords, and can be used when an app or a site asks for a password. With Super+P you fill one in anywhere.";
const CANCELLED: &str = "cancelled";

/// A field of the form: its name for Passwords, its title.
enum Field {
    Text(&'static str, &'static str),
    Secret(&'static str, &'static str),
    File(&'static str, &'static str),
}

pub struct Kind {
    pub id: &'static str,
    pub name: &'static str,
    about: &'static str,
    fields: &'static [Field],
    /// these may stay empty
    more: &'static [Field],
    note: &'static str,
}

pub const KINDS: [Kind; 5] = [
    Kind {
        id: "bitwarden",
        name: "Bitwarden",
        about: "Also Vaultwarden, or a server of your own",
        fields: &[Field::Text("account", "Email Address"), Field::Secret("password", "Master Password")],
        more: &[Field::Text("server", "Your Own Server (Optional)")],
        note: "Your master password is used once to sign in, and is not kept.",
    },
    Kind {
        id: "one-password",
        name: "1Password",
        about: "Personal, family and work accounts",
        fields: &[Field::Text("server", "Sign-In Address"), Field::Text("account", "Email Address"), Field::Secret("key", "Secret Key"), Field::Secret("password", "Password")],
        more: &[],
        note: "The Secret Key is in your Emergency Kit, and in 1Password on your other devices. 1Password signs out every half hour, so your password is kept too: encrypted, in Passwords.",
    },
    Kind {
        id: "proton-pass",
        name: "Proton Pass",
        about: "Needs a paid Proton plan",
        fields: &[],
        more: &[],
        note: "You sign in on Proton's own page, in the browser. Proton lets only accounts with a paid plan do this.",
    },
    Kind {
        id: "passbolt",
        name: "Passbolt",
        about: "The server of your team, or of your own",
        fields: &[Field::Text("server", "Server Address"), Field::File("key-file", "Recovery Kit"), Field::Secret("password", "Passphrase")],
        more: &[],
        note: "The recovery kit is the file with your private key that Passbolt gave you. You can download it again in Passbolt, in your profile under Keys Inspector. Passbolt asks for the key each time, so it is kept with your passphrase: encrypted, in Passwords.",
    },
    Kind {
        id: "keepass",
        name: "KeePass",
        about: "A file of KeePassXC, KeePass and others",
        fields: &[Field::File("account", "File")],
        more: &[Field::Secret("password", "Password"), Field::File("key-file", "Key File (Optional)")],
        note: "The file stays where it is and is not changed. Its password is kept encrypted, in Passwords.",
    },
];

pub fn kind(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

/// One that is connected.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manager {
    pub id: String,
    pub kind: String,
    pub account: String,
    pub server: String,
    pub synced: i64,
    pub error: String,
    pub logins: u64,
}

pub fn file() -> PathBuf {
    glib::user_data_dir().join(APP).join("managers.json")
}

/// What Passwords wrote about them.
fn read(text: &str) -> Vec<Manager> {
    let all: Value = serde_json::from_str(text).unwrap_or_default();
    let one = |m: &Value| {
        let s = |k: &str| m[k].as_str().unwrap_or_default().to_string();
        Manager { id: s("id"), kind: s("kind"), account: s("account"), server: s("server"), synced: m["synced"].as_i64().unwrap_or(0), error: s("error"), logins: m["logins"].as_u64().unwrap_or(0) }
    };
    all.as_array().map(|a| a.iter().map(one).filter(|m| !m.id.is_empty() && kind(&m.kind).is_some()).collect()).unwrap_or_default()
}

impl Manager {
    fn name(&self) -> &'static str {
        kind(&self.kind).map_or("", |k| k.name)
    }

    /// The account; of a file only its name.
    fn who(&self) -> &str {
        if self.kind == "keepass" { self.account.rsplit('/').next().unwrap_or("") } else { &self.account }
    }

    fn count(&self) -> String {
        match self.logins {
            1 => "1 login".into(),
            n => format!("{n} logins"),
        }
    }

    fn about(&self) -> String {
        let end = if self.error.is_empty() { self.count() } else { self.error.clone() };
        if self.who().is_empty() { end } else { format!("{} · {end}", self.who()) }
    }
}

fn logo(id: &str) -> gtk::Image {
    match id {
        "bitwarden" => gui::logo(include_bytes!("../../data/logos/bitwarden.svg"), None),
        "one-password" => gui::logo(include_bytes!("../../data/logos/1password.svg"), Some(include_bytes!("../../data/logos/1password-dark.svg"))),
        "proton-pass" => gui::logo(include_bytes!("../../data/logos/proton-pass.svg"), None),
        "passbolt" => gui::logo(include_bytes!("../../data/logos/passbolt.svg"), None),
        _ => gui::logo(include_bytes!("../../data/logos/keepassxc.svg"), None),
    }
}

/// The reading end of a pipe with this in it.
fn pipe(text: &str) -> std::io::Result<std::os::fd::OwnedFd> {
    let (mut to, from) = std::os::unix::net::UnixStream::pair()?;
    to.write_all(text.as_bytes())?;
    Ok(from.into())
}

/// Calls Passwords, which is started when it does not run. It may ask the
/// user something first, so there is no end to the waiting.
async fn call(method: &str, args: &glib::Variant, fd: Option<std::os::fd::OwnedFd>) -> Result<glib::Variant, String> {
    let said = |e: glib::Error| {
        let mut e = e;
        gio::DBusError::strip_remote_error(&mut e);
        e.message().to_string()
    };
    let bus = gio::bus_get_future(gio::BusType::Session).await.map_err(said)?;
    let fds = gio::UnixFDList::new();
    if let Some(fd) = fd {
        fds.append(fd).map_err(said)?;
    }
    let r = bus.call_with_unix_fd_list_future(Some(NAME), PATH, INTERFACE, method, Some(args), None, gio::DBusCallFlags::NONE, i32::MAX, Some(&fds)).await;
    r.map(|(v, _)| v).map_err(said)
}

/// Sync or Disconnect: what went wrong.
async fn order(method: &str, id: &str) -> Result<(), String> {
    let error = call(method, &(id,).to_variant(), None).await?.child_value(0).get::<String>().unwrap_or_default();
    if error.is_empty() || error == CANCELLED { Ok(()) } else { Err(error) }
}

/// Connecting one: what signs in, and then what happens.
pub struct Form {
    pub dialog: adw::Dialog,
    pub kind: &'static Kind,
    me: Weak<Form>,
    stack: gtk::Stack,
    entries: Vec<(&'static str, adw::EntryRow)>,
    files: RefCell<BTreeMap<&'static str, String>>,
    file_rows: Vec<(&'static str, adw::ActionRow)>,
    top: adw::PreferencesGroup,
    problem: gtk::Label,
    pub go: gtk::Button,
    doing: gtk::Label,
    spinner: gtk::Spinner,
    page: gtk::Button,
    url: RefCell<String>,
    asked: adw::PreferencesGroup,
    pub code: adw::EntryRow,
    /// what Passwords calls it; steps can come before that is known
    job: RefCell<String>,
    early: RefCell<Vec<(String, String, String)>>,
    heard: RefCell<Option<Heard>>,
}

/// Listening to Passwords, as long as this is kept.
struct Heard {
    bus: gio::DBusConnection,
    steps: Option<gio::SignalSubscriptionId>,
    unwatch: Option<Box<dyn FnOnce()>>,
}

impl Drop for Heard {
    #[allow(deprecated)]
    fn drop(&mut self) {
        if let Some(s) = self.steps.take() {
            self.bus.signal_unsubscribe(s);
        }
        if let Some(unwatch) = self.unwatch.take() {
            unwatch();
        }
    }
}

fn bars(child: &impl IsA<gtk::Widget>) -> adw::ToolbarView {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(child));
    view
}

impl Form {
    fn new(kind: &'static Kind, known: Option<&Manager>) -> Rc<Form> {
        let page = adw::PreferencesPage::new();
        let problem = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).css_classes(["error"]).build();
        let top = gui::group("", "");
        top.add(&problem);
        top.set_visible(false);
        page.add(&top);
        let (mut entries, mut file_rows) = (Vec::new(), Vec::new());
        for fields in [kind.fields, kind.more] {
            let group = gui::group("", "");
            for f in fields {
                match *f {
                    Field::Text(id, title) => {
                        let e = adw::EntryRow::builder().title(title).build();
                        group.add(&e);
                        entries.push((id, e));
                    }
                    Field::Secret(id, title) => {
                        let e = adw::PasswordEntryRow::builder().title(title).build();
                        group.add(&e);
                        entries.push((id, e.upcast()));
                    }
                    Field::File(id, title) => {
                        let r = adw::ActionRow::builder().title(title).subtitle("Choose a file").use_markup(false).activatable(true).build();
                        r.add_suffix(&gtk::Image::from_icon_name("document-open-symbolic"));
                        group.add(&r);
                        file_rows.push((id, r));
                    }
                }
            }
            if !fields.is_empty() {
                page.add(&group);
            }
        }
        let go = gui::button(if kind.fields.is_empty() { "Sign In with the Browser" } else { "Connect" }, "suggested-action");
        go.add_css_class("pill");
        go.set_halign(gtk::Align::Center);
        let below = gui::group("", "");
        below.add(&go);
        below.add(&gtk::Label::builder().label(kind.note).wrap(true).justify(gtk::Justification::Center).margin_top(18).css_classes(["caption", "dim-label"]).build());
        page.add(&below);

        // what happens
        let busy = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).valign(gtk::Align::Center).margin_start(24).margin_end(24).margin_bottom(36).build();
        let picture = logo(kind.id);
        picture.set_pixel_size(64);
        let doing = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).build();
        let spinner = gtk::Spinner::builder().spinning(true).height_request(32).build();
        let open = gui::button("Open the Page Again", "pill");
        open.set_halign(gtk::Align::Center);
        let asked = gui::group("", "");
        let code = adw::EntryRow::builder().title(if kind.id == "passbolt" { "Key" } else { "Code" }).show_apply_button(false).build();
        let send = gui::button("Continue", "suggested-action");
        code.add_suffix(&send);
        asked.add(&code);
        busy.append(&picture);
        busy.append(&doing);
        busy.append(&spinner);
        busy.append(&asked);
        busy.append(&open);

        let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vhomogeneous(false).build();
        stack.add_named(&page, Some("form"));
        stack.add_named(&busy, Some("busy"));
        let dialog = adw::Dialog::builder().title(kind.name).content_width(440).content_height(if kind.fields.is_empty() { 320 } else { 500 }).child(&bars(&stack)).build();
        let f = Rc::new_cyclic(|me| Form { dialog, kind, me: me.clone(), stack, entries, files: RefCell::default(), file_rows, top, problem, go, doing, spinner, page: open, url: RefCell::default(), asked, code, job: RefCell::default(), early: RefCell::default(), heard: RefCell::default() });

        for (id, e) in &f.entries {
            e.set_text(match (*id, known) {
                ("account", Some(m)) => &m.account,
                ("server", Some(m)) => &m.server,
                ("server", None) if kind.id == "one-password" => "my.1password.com",
                _ => "",
            });
            let (a, b) = (f.me.clone(), f.me.clone());
            e.connect_changed(move |_| if let Some(f) = a.upgrade() {
                f.check();
            });
            e.connect_entry_activated(move |_| if let Some(f) = b.upgrade().filter(|f| f.go.is_sensitive()) {
                f.go.emit_clicked();
            });
        }
        if let Some(m) = known.filter(|_| kind.id == "keepass") {
            f.set_file("account", &m.account);
        }
        for (id, r) in &f.file_rows {
            let (me, id) = (f.me.clone(), *id);
            r.connect_activated(move |r| {
                let window = r.root().and_downcast::<gtk::Window>();
                let choose = gtk::FileDialog::builder().title(r.title()).build();
                if id == "account" {
                    let (kdbx, any) = (gtk::FileFilter::new(), gtk::FileFilter::new());
                    kdbx.set_name(Some("KeePass Files"));
                    kdbx.add_suffix("kdbx");
                    any.set_name(Some("All Files"));
                    any.add_pattern("*");
                    let all = gio::ListStore::new::<gtk::FileFilter>();
                    all.append(&kdbx);
                    all.append(&any);
                    choose.set_filters(Some(&all));
                }
                let me = me.clone();
                choose.open(window.as_ref(), gio::Cancellable::NONE, move |file| {
                    if let (Some(f), Some(path)) = (me.upgrade(), file.ok().and_then(|f| f.path())) {
                        f.set_file(id, &path.to_string_lossy());
                    }
                });
            });
        }
        let me = f.me.clone();
        f.go.connect_clicked(move |_| if let Some(f) = me.upgrade() {
            glib::spawn_future_local(async move { f.start().await });
        });
        let me = f.me.clone();
        f.page.connect_clicked(move |_| if let Some(f) = me.upgrade() {
            f.open();
        });
        let me = f.me.clone();
        send.connect_clicked(move |_| if let Some(f) = me.upgrade() {
            f.answer();
        });
        let me = f.me.clone();
        f.code.connect_entry_activated(move |_| if let Some(f) = me.upgrade() {
            f.answer();
        });
        f.check();
        f
    }

    pub fn set_file(&self, id: &'static str, path: &str) {
        self.files.borrow_mut().insert(id, path.into());
        if let Some((_, r)) = self.file_rows.iter().find(|(i, _)| *i == id) {
            r.set_subtitle(path);
        }
        self.check();
    }

    fn value(&self, id: &str) -> String {
        match self.entries.iter().find(|(i, _)| *i == id) {
            Some((_, e)) => e.text().into(),
            None => self.files.borrow().get(id).cloned().unwrap_or_default(),
        }
    }

    fn check(&self) {
        let filled = self.kind.fields.iter().all(|f| match f {
            Field::Text(id, _) | Field::Secret(id, _) | Field::File(id, _) => !self.value(id).trim().is_empty(),
        });
        self.go.set_sensitive(filled);
    }

    /// Back to what was filled in.
    fn failed(&self, error: &str) {
        self.heard.take();
        self.job.take();
        self.top.set_visible(error != CANCELLED);
        self.problem.set_label(error);
        self.stack.set_visible_child_name("form");
    }

    fn doing(&self, text: &str) {
        self.doing.set_label(text);
        self.spinner.set_visible(true);
        self.asked.set_visible(false);
        self.page.set_visible(false);
    }

    async fn start(self: Rc<Self>) {
        self.doing("Passwords may ask for its own password first");
        self.stack.set_visible_child_name("busy");
        self.early.take();
        let mut fields: BTreeMap<&str, String> = [("kind", self.kind.id.to_string())].into();
        for f in self.kind.fields.iter().chain(self.kind.more) {
            let (Field::Text(id, _) | Field::Secret(id, _) | Field::File(id, _)) = f;
            fields.insert(id, self.value(id));
        }
        let bus = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(b) => b,
            Err(e) => return self.failed(e.message()),
        };
        let me = self.me.clone();
        #[allow(deprecated)]
        let steps = bus.signal_subscribe(Some(NAME), Some(INTERFACE), Some("Step"), Some(PATH), None, gio::DBusSignalFlags::NONE, move |_, _, _, _, _, args| {
            if let (Some(f), Some(step)) = (me.upgrade(), args.get::<(String, String, String)>()) {
                f.hear(step);
            }
        });
        self.heard.replace(Some(Heard { bus: bus.clone(), steps: Some(steps), unwatch: None }));
        let r = match pipe(&serde_json::to_string(&fields).unwrap_or_default()) {
            Ok(fd) => call("Connect", &(glib::variant::Handle(0),).to_variant(), Some(fd)).await,
            Err(e) => Err(e.to_string()),
        };
        let job = match r {
            Ok(v) => v.child_value(0).get::<String>().unwrap_or_default(),
            Err(e) => return self.failed(&e),
        };
        self.job.replace(job);
        if self.heard.borrow().is_none() {
            // closed in the meantime
            return self.cancel();
        }
        let me = self.me.clone();
        let name = gio::bus_watch_name_on_connection(&bus, NAME, gio::BusNameWatcherFlags::NONE, |_, _, _| {}, move |_, _| {
            // (not here: this is what is being called)
            let me = me.clone();
            glib::idle_add_local_once(move || if let Some(f) = me.upgrade().filter(|f| !f.job.borrow().is_empty()) {
                f.failed("Passwords stopped. Try it again");
            });
        });
        if let Some(h) = self.heard.borrow_mut().as_mut() {
            h.unwatch = Some(Box::new(move || gio::bus_unwatch_name(name)));
        }
        for step in self.early.take() {
            self.hear(step);
        }
    }

    fn hear(&self, step: (String, String, String)) {
        if self.job.borrow().is_empty() {
            return self.early.borrow_mut().push(step);
        }
        let (job, what, text) = step;
        if job != *self.job.borrow() {
            return;
        }
        match what.as_str() {
            "doing" => self.doing(&text),
            "open" => {
                self.doing("Sign in on the page in your browser");
                self.page.set_visible(true);
                self.url.replace(text);
                self.open();
            }
            "code" => {
                self.doing(&text);
                self.spinner.set_visible(false);
                self.asked.set_visible(true);
                self.code.set_text("");
                self.code.grab_focus();
            }
            // (not in the signal itself, which stops with this)
            "done" | "failed" => {
                let me = self.me.clone();
                glib::idle_add_local_once(move || if let Some(f) = me.upgrade() {
                    if what == "failed" {
                        f.failed(&text);
                    } else {
                        f.heard.take();
                        f.job.take();
                        f.dialog.close();
                    }
                });
            }
            _ => {}
        }
    }

    fn open(&self) {
        let url = self.url.borrow().clone();
        if url.starts_with("https://") {
            let window = self.dialog.root().and_downcast::<gtk::Window>();
            gtk::UriLauncher::new(&url).launch(window.as_ref(), gio::Cancellable::NONE, |_| {});
        }
    }

    fn answer(&self) {
        let (job, code) = (self.job.borrow().clone(), self.code.text());
        if code.trim().is_empty() || job.is_empty() {
            return;
        }
        self.doing("Signing in…");
        if let Ok(fd) = pipe(code.trim()) {
            glib::spawn_future_local(async move {
                let _ = call("Answer", &(job, glib::variant::Handle(0)).to_variant(), Some(fd)).await;
            });
        }
    }

    /// The dialog was closed.
    fn cancel(&self) {
        self.heard.take();
        let job = self.job.take();
        if !job.is_empty() {
            glib::spawn_future_local(async move {
                let _ = call("Cancel", &(job,).to_variant(), None).await;
            });
        }
    }
}

/// About one that is connected.
pub struct Detail {
    pub dialog: adw::Dialog,
    pub id: String,
    pub synced: adw::ActionRow,
    pub sync: gtk::Button,
    pub again: adw::ActionRow,
    logins: adw::ActionRow,
    pub disconnect: gtk::Button,
    busy: Cell<bool>,
}

pub struct Managers {
    cfg: Rc<Config>,
    me: Weak<Managers>,
    pub group: adw::PreferencesGroup,
    pub add: adw::ActionRow,
    pub rows: RefCell<Vec<(Manager, adw::ActionRow)>>,
    /// the dialog that chooses the kind
    pub choosing: RefCell<Option<adw::Dialog>>,
    pub form: RefCell<Option<Rc<Form>>>,
    pub detail: RefCell<Option<Rc<Detail>>>,
    watch: RefCell<Option<gio::FileMonitor>>,
}

impl Managers {
    /// None: Passwords is not installed.
    pub fn new(cfg: &Rc<Config>) -> Option<Rc<Managers>> {
        if !cfg.sys.which(APP) {
            return None;
        }
        let group = gui::group("Password Managers", EXPLAIN);
        let open = gui::button("Open Passwords", "flat");
        open.set_valign(gtk::Align::Start);
        group.set_header_suffix(Some(&open));
        let add = gui::next("Connect a Password Manager…", "Bitwarden, 1Password, Proton Pass, Passbolt and KeePass");
        group.add(&add);
        let m = Rc::new_cyclic(|me| Managers { cfg: cfg.clone(), me: me.clone(), group, add, rows: RefCell::default(), choosing: RefCell::default(), form: RefCell::default(), detail: RefCell::default(), watch: RefCell::default() });
        let me = m.me.clone();
        open.connect_clicked(move |b| if let Some(m) = me.upgrade() {
            let b = b.clone();
            m.cfg.spawn(&["gtk4-launch", NAME], move |out| if !out.ok {
                gui::toast(&b, "Passwords could not be opened");
            });
        });
        let me = m.me.clone();
        m.add.connect_activated(move |_| if let Some(m) = me.upgrade() {
            m.choose();
        });
        if let Ok(f) = gio::File::for_path(file()).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
            let me = m.me.clone();
            f.connect_changed(move |_, _, _, _| if let Some(m) = me.upgrade() {
                m.refresh();
            });
            m.watch.replace(Some(f));
        }
        m.refresh();
        Some(m)
    }

    pub fn refresh(&self) {
        let all = read(&std::fs::read_to_string(file()).unwrap_or_default());
        let same = all.iter().map(|m| &m.id).eq(self.rows.borrow().iter().map(|(m, _)| &m.id));
        if !same {
            self.group.remove(&self.add);
            for (_, r) in self.rows.take() {
                self.group.remove(&r);
            }
            for m in &all {
                let row = gui::next(m.name(), "");
                row.set_use_markup(false);
                row.add_prefix(&logo(&m.kind));
                let (me, id) = (self.me.clone(), m.id.clone());
                row.connect_activated(move |_| if let Some(m) = me.upgrade() {
                    m.show(&id);
                });
                self.group.add(&row);
                self.rows.borrow_mut().push((m.clone(), row));
            }
            self.group.add(&self.add);
        }
        for ((old, row), m) in self.rows.borrow_mut().iter_mut().zip(all) {
            row.set_subtitle(&m.about());
            *old = m;
        }
        self.show_detail();
    }

    fn choose(&self) {
        let group = gui::group("", "Its logins can be used here. Nothing is changed in the password manager itself.");
        for k in &KINDS {
            let row = gui::next(k.name, k.about);
            row.add_prefix(&logo(k.id));
            let me = self.me.clone();
            row.connect_activated(move |_| if let Some(m) = me.upgrade() {
                if let Some(d) = m.choosing.take() {
                    d.close();
                }
                m.connect(k, None);
            });
            group.add(&row);
        }
        let page = adw::PreferencesPage::new();
        page.add(&group);
        let d = adw::Dialog::builder().title("Connect a Password Manager").content_width(440).content_height(420).child(&bars(&page)).build();
        d.present(Some(&self.group));
        self.choosing.replace(Some(d));
    }

    fn connect(&self, kind: &'static Kind, known: Option<&Manager>) {
        let f = Form::new(kind, known);
        let (me, form) = (self.me.clone(), Rc::downgrade(&f));
        f.dialog.connect_closed(move |_| {
            if let Some(f) = form.upgrade() {
                f.cancel();
            }
            if let Some(m) = me.upgrade() {
                m.form.take();
                m.refresh();
            }
        });
        f.dialog.present(Some(&self.group));
        self.form.replace(Some(f));
    }

    fn manager(&self, id: &str) -> Option<Manager> {
        self.rows.borrow().iter().find(|(m, _)| m.id == id).map(|(m, _)| m.clone())
    }

    fn show(&self, id: &str) {
        let Some(m) = self.manager(id) else { return };
        let page = adw::PreferencesPage::new();
        let group = gui::group("", "");
        let line = |title: &str, value: &str| {
            let r = adw::ActionRow::builder().title(title).subtitle(value).use_markup(false).css_classes(["property"]).build();
            group.add(&r);
            r
        };
        if !m.account.is_empty() {
            line(if m.kind == "keepass" { "File" } else { "Account" }, &m.account);
        }
        if !m.server.is_empty() {
            line("Server", &m.server);
        }
        let logins = line("Logins", "");
        let synced = adw::ActionRow::builder().title("Last Synced").use_markup(false).build();
        let sync = gui::button("Sync Now", "");
        synced.add_suffix(&sync);
        group.add(&synced);
        let again = gui::next("Connect Again…", "Sign in once more");
        group.add(&again);
        page.add(&group);
        let below = gui::group("", "");
        let disconnect = gui::button("Disconnect…", "destructive-action");
        disconnect.add_css_class("pill");
        disconnect.set_halign(gtk::Align::Center);
        below.add(&disconnect);
        page.add(&below);
        let dialog = adw::Dialog::builder().title(m.name()).content_width(440).content_height(440).child(&bars(&page)).build();
        let d = Rc::new(Detail { dialog, id: m.id.clone(), synced, sync, again, logins, disconnect, busy: Cell::new(false) });

        let me = self.me.clone();
        d.sync.connect_clicked(move |_| if let Some(m) = me.upgrade() {
            m.order("Sync");
        });
        let me = self.me.clone();
        d.again.connect_activated(move |_| {
            let Some(m) = me.upgrade() else { return };
            let known = m.detail.take().and_then(|d| {
                d.dialog.close();
                m.manager(&d.id)
            });
            if let Some(known) = known {
                if let Some(k) = kind(&known.kind) {
                    m.connect(k, Some(&known));
                }
            }
        });
        let (me, name) = (self.me.clone(), m.name());
        d.disconnect.connect_clicked(move |b| {
            let ask = adw::AlertDialog::new(Some(&format!("Disconnect {name}?")), Some(&format!("Its logins are taken off this computer. In {name} itself nothing changes.")));
            ask.add_responses(&[("no", "Cancel"), ("yes", "Disconnect")]);
            ask.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
            ask.set_close_response("no");
            let me = me.clone();
            ask.connect_response(Some("yes"), move |_, _| if let Some(m) = me.upgrade() {
                m.order("Disconnect");
            });
            ask.present(Some(b));
        });
        let me = self.me.clone();
        d.dialog.connect_closed(move |_| if let Some(m) = me.upgrade() {
            m.detail.take();
        });
        d.dialog.present(Some(&self.group));
        self.detail.replace(Some(d));
        self.show_detail();
    }

    /// The dialog follows the file; without its manager it closes.
    fn show_detail(&self) {
        let Some(d) = self.detail.borrow().clone() else { return };
        let Some(m) = self.manager(&d.id) else {
            d.dialog.force_close();
            return;
        };
        d.logins.set_subtitle(&m.logins.to_string());
        d.synced.set_subtitle(&match () {
            _ if d.busy.get() => "Busy…".to_string(),
            _ if !m.error.is_empty() => m.error.clone(),
            _ if m.synced == 0 => "Not yet".into(),
            _ => gui::ago(m.synced),
        });
        d.again.set_visible(!m.error.is_empty());
        d.sync.set_sensitive(!d.busy.get());
        d.disconnect.set_sensitive(!d.busy.get());
    }

    fn order(&self, method: &'static str) {
        let (Some(d), Some(me)) = (self.detail.borrow().clone(), self.me.upgrade()) else { return };
        if d.busy.replace(true) {
            return;
        }
        self.show_detail();
        glib::spawn_future_local(async move {
            let r = order(method, &d.id).await;
            d.busy.set(false);
            me.refresh();
            // (what a sync says is in the file too)
            if let Err(e) = r {
                gui::toast(&me.group, &e);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_passwords_wrote() {
        let all = read(r#"[{"id":"a","kind":"bitwarden","account":"me@example.org","server":"","synced":5,"error":"","logins":2},{"id":"b","kind":"keepass","account":"/home/me/My.kdbx","error":"It is not there"},{"id":"c","kind":"new"}]"#);
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].name(), all[0].about(), all[0].synced), ("Bitwarden", "me@example.org · 2 logins".into(), 5));
        assert_eq!(all[1].about(), "My.kdbx · It is not there");
        assert!(read("").is_empty() && read("{").is_empty() && read("{}").is_empty());
    }

    #[test]
    fn pipes() {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::fs::File::from(pipe("secret").unwrap()), &mut text).unwrap();
        assert_eq!(text, "secret");
    }
}
