//! Accounts: the SplashOS account (src/cloud.rs; its rows are SplashKit's),
//! the people who can log in (src/panels/users.rs), and signing in to Google, for the YouTube recommendations in Media
//! Player. Surf (`surf-browser --sign-in=FILE`) shows Google's own page and
//! leaves the session in FILE; Settings never sees a password. Signing out
//! deletes the file. Apps get the session from splash-accounts
//! (src/accounts.rs); the switches here say which.
//!
//! Accounts with files (Google Drive, Dropbox…) are linked here too, through
//! SplashKit's `splash-remote`. Files shows the ones that are switched on.

use crate::accounts::{Grant, Store};
use crate::cloud::{Cloud, Here, Part};
use crate::gui::{self, Config};
use crate::panels::users::People;
use adw::prelude::*;
use gtk::{gio, glib};
use splash_remote::{self as remote, Remote, KINDS};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

const DEVICES: &str = "https://myaccount.google.com/device-activity";

const EXPLAIN: &str = "Sign in to see your YouTube recommendations and subscriptions in Media.";
const KEPT: &str = "You sign in on Google's own page. Only the YouTube session is kept, in a file that only your \
user can read. Your password is not kept, and your mail and other Google data are not used.";
const SHARED: &str = " With a SplashOS account it is also in there, encrypted, for your other devices.";

const FILES: &str = "Google shows your YouTube recommendations and subscriptions in Media. The files of an \
account are in Files while its switch is on.";
const DRIVE: &str = " Google Drive has a sign-in of its own, which gives access to your files there.";

/// An account with files, or Google Drive before it is linked.
pub struct Linked {
    pub remote: Option<Remote>,
    pub row: adw::ActionRow,
    pub files: gtk::Switch,
    pub sign_out: gtk::Button,
}

/// The SplashOS account. There is none when there is no server for it.
pub struct Splash {
    pub cloud: Cloud,
    pub account: Rc<splash_account::Account>,
    pub manage: adw::PreferencesGroup,
    pub more: adw::ActionRow,
    pub dialog: adw::PreferencesDialog,
    pub parts: Vec<(Part, adw::SwitchRow)>,
    pub now: adw::ActionRow,
    pub sync: gtk::Button,
    pub mine: adw::ActionRow,
    /// somebody just signed in: their apps are offered after the first sync
    new: Cell<bool>,
    pub offer: RefCell<Option<Offer>>,
}

/// "Reinstall your apps?"
pub struct Offer {
    pub dialog: adw::Dialog,
    pub apps: Vec<(String, gtk::CheckButton)>,
    pub go: gtk::Button,
}

pub struct Accounts {
    cfg: Rc<Config>,
    me: Weak<Accounts>,
    pub page: adw::NavigationPage,
    pub splash: Option<Splash>,
    pub people: Rc<People>,
    pub google: adw::ActionRow,
    pub sign_in: gtk::Button,
    pub sign_out: gtk::Button,
    pub devices: adw::ActionRow,
    pub session: PathBuf,
    store: Store,
    pub apps: adw::PreferencesGroup,
    pub grants: RefCell<Vec<(Grant, adw::SwitchRow)>>,
    /// "Online Accounts"
    group: adw::PreferencesGroup,
    pub linked: RefCell<Vec<Linked>>,
    pub add: adw::ActionRow,
    /// Files, or this page elsewhere, changes it too
    watch: RefCell<Option<gio::FileMonitor>>,
    /// Google's page is open
    busy: Cell<bool>,
    syncing: Cell<bool>,
    /// something changed while it was syncing
    again: Cell<bool>,
}

fn next(title: &str, about: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).subtitle(about).activatable(true).build();
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row
}

impl Splash {
    fn new(cfg: &Rc<Config>, me: &Weak<Accounts>) -> Option<Splash> {
        let cloud = Cloud::new(&*cfg.sys);
        if cloud.server.is_empty() && cloud.session().is_none() {
            return None;
        }
        if let Some(d) = gtk::gdk::Display::default() {
            let css = gtk::CssProvider::new();
            css.load_from_string(splash_account::STYLE);
            gtk::style_context_add_provider_for_display(&d, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        let a = me.clone();
        let was = Cell::new(cloud.session().is_some());
        // (not at once: the rows are still busy)
        let changed = Box::new(move |signed_in| {
            let (a, new) = (a.clone(), signed_in && !was.replace(signed_in));
            glib::idle_add_local_once(move || if let Some(a) = a.upgrade() { a.signed(signed_in, new) });
        });
        let account = splash_account::Account::new(Rc::new(Here { cloud: cloud.clone(), sys: cfg.sys.clone(), changed }));
        let manage = gui::group("", "");
        let more = next("Sync, Devices and Security", "What is the same on your devices, and where you are signed in");
        manage.add(&more);

        let sync = gui::group("Sync", "Encrypted on this device. Nobody else can read it, not even the server.");
        let parts: Vec<_> = Part::ALL.into_iter().map(|p| {
            let (title, about) = match p {
                Part::Linked => ("Linked Accounts", "Sign in to Google once, for all your devices"),
                Part::Settings => ("Settings", "Style, accent color, clock, accessibility and scrolling"),
                Part::Apps => ("Apps", "Your account remembers them, and your other devices can send new ones"),
                Part::Notes => ("Notes", "Your sticky notes, with their lists, pictures and drawings"),
            };
            let row = adw::SwitchRow::builder().title(title).subtitle(about).active(cloud.syncs(p)).build();
            let (cloud, me) = (cloud.clone(), me.clone());
            row.connect_active_notify(move |row| {
                if row.is_active() == cloud.syncs(p) {
                    return;
                }
                if let Err(e) = cloud.set_syncs(p, row.is_active()) {
                    return gui::toast(row, &e);
                }
                if let Some(a) = me.upgrade() {
                    a.sync();
                }
            });
            sync.add(&row);
            (p, row)
        }).collect();
        let now = adw::ActionRow::builder().title("Last Synced").build();
        let button = gui::button("Sync Now", "");
        now.add_suffix(&button);
        sync.add(&now);
        let mine = next("Reinstall Your Apps", "Apps you had here before, or have on other devices");
        sync.add(&mine);

        let page = adw::PreferencesPage::new();
        page.add(&sync);
        page.add(&account.devices);
        page.add(&account.safety);
        let dialog = adw::PreferencesDialog::builder().title("SplashOS Account").content_height(620).build();
        dialog.add(&page);
        Some(Splash { cloud, account, manage, more, dialog, parts, now, sync: button, mine, new: Cell::new(false), offer: RefCell::default() })
    }

    fn refresh(&self, busy: bool) {
        self.manage.set_visible(self.account.session().is_some());
        self.sync.set_sensitive(!busy);
        self.now.set_subtitle(&match self.cloud.last() {
            _ if busy => "Syncing…".into(),
            None => "Not yet".to_string(),
            Some(t) => match (glib::real_time() / 1_000_000 - t).max(0) / 60 {
                0..=1 => "Just now".into(),
                m @ 2..=59 => format!("{m} minutes ago"),
                60..=119 => "An hour ago".into(),
                m @ 120..=2879 => format!("{} hours ago", m / 60),
                m => format!("{} days ago", m / 1440),
            },
        });
        for (p, row) in &self.parts {
            row.set_active(self.cloud.syncs(*p));
        }
    }
}

impl Accounts {
    pub fn new(cfg: &Rc<Config>) -> Rc<Accounts> {
        let content = adw::PreferencesPage::new();
        let people = People::new(cfg);
        let group = gui::group("Online Accounts", EXPLAIN);
        let google = adw::ActionRow::builder().title("Google").build();
        google.add_prefix(&gtk::Image::from_icon_name("avatar-default-symbolic"));
        let sign_in = gui::button("Sign In…", "suggested-action");
        let sign_out = gui::button("Sign Out", "");
        google.add_suffix(&sign_in);
        google.add_suffix(&sign_out);
        group.add(&google);
        // (its place is after the accounts)
        let add = next("Add an Account…", "Dropbox, OneDrive, iCloud Drive, MEGA, Nextcloud and others");
        let has_files = cfg.sys.which("rclone");
        if has_files {
            group.set_description(Some(FILES));
        }
        let kept = format!("{KEPT}{}", if has_files { DRIVE } else { "" });
        let more = gui::group("", &kept);
        let devices = adw::ActionRow::builder().title("Where You Are Signed In").subtitle("Google's list, where you can also end this session").activatable(true).build();
        devices.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        more.add(&devices);
        let apps = gui::group("Apps With Access", "Other apps have to ask you first.");
        let page = gui::page("Accounts", &content, None);
        let store = Cloud::new(&*cfg.sys).store;
        let a = Rc::new_cyclic(|me| Accounts { splash: Splash::new(cfg, me), cfg: cfg.clone(), me: me.clone(), page, people, google, sign_in, sign_out, devices, session: store.session(), store, apps, group: group.clone(), linked: RefCell::default(), add, watch: RefCell::default(), grants: RefCell::default(), busy: Cell::new(false), syncing: Cell::new(false), again: Cell::new(false) });
        if let Some(s) = &a.splash {
            more.set_description(Some(&format!("{KEPT}{SHARED}{}", if has_files { DRIVE } else { "" })));
            content.add(&s.account.who);
            content.add(&s.manage);
            a.connect_splash(s);
        }
        for g in [&a.people.group, &a.people.login, &group, &a.apps, &more] {
            content.add(g);
        }
        let me = a.me.clone();
        a.sign_in.connect_clicked(move |_| {
            if let Some(a) = me.upgrade() {
                a.start();
            }
        });
        let me = a.me.clone();
        a.sign_out.connect_clicked(move |_| {
            if let Some(a) = me.upgrade() {
                a.ask();
            }
        });
        let me = a.me.clone();
        a.add.connect_activated(move |_| {
            if let Some(a) = me.upgrade() {
                // Google Drive has its row already
                let kinds = KINDS.iter().filter(|k| k.cloud && k.id != "drive");
                remote::ui::choose(&a.page, "Add an Account", kinds, false, a.linker());
            }
        });
        if has_files {
            if let Ok(m) = gio::File::for_path(remote::file()).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
                let me = a.me.clone();
                m.connect_changed(move |_, _, _, _| {
                    if let Some(a) = me.upgrade() {
                        a.show_linked();
                    }
                });
                a.watch.replace(Some(m));
            }
        }
        a.devices.connect_activated(|row| {
            let window = row.root().and_downcast::<gtk::Window>();
            gtk::UriLauncher::new(DEVICES).launch(window.as_ref(), gtk::gio::Cancellable::NONE, |_| {});
        });
        a
    }

    fn connect_splash(&self, s: &Splash) {
        let press = |f: fn(&Accounts, &Splash)| {
            let me = self.me.clone();
            move || {
                if let Some((a, s)) = me.upgrade().as_ref().and_then(|a| Some((a, a.splash.as_ref()?))) {
                    f(a, s);
                }
            }
        };
        let f = press(|a, s| {
            s.account.refresh();
            s.refresh(a.syncing.get());
            s.dialog.present(Some(&a.page));
        });
        s.more.connect_activated(move |_| f());
        let f = press(|a, _| a.sync());
        s.sync.connect_clicked(move |_| f());
        let f = press(|a, _| a.offer(false));
        s.mine.connect_activated(move |_| f());
    }

    /// Somebody signed in to their SplashOS account, or out.
    fn signed(&self, signed_in: bool, new: bool) {
        let Some(s) = &self.splash else { return };
        s.new.set(new || signed_in && s.new.get());
        if signed_in {
            self.sync();
        } else {
            s.dialog.force_close();
        }
        self.refresh();
    }

    /// The apps of the account that are not here.
    pub fn offer(&self, quiet: bool) {
        if let Some(a) = self.me.upgrade().filter(|a| a.splash.as_ref().is_some_and(|s| s.cloud.syncs(Part::Apps))) {
            offer(a, quiet);
        } else if let Some(s) = self.splash.as_ref().filter(|_| !quiet) {
            gui::toast(&s.mine, "Turn on Apps first");
        }
    }

    /// Installs what was sent to this computer. That can take long, so it is
    /// not a part of Settings, which may be closed.
    fn install(&self) {
        let me = self.me.clone();
        self.cfg.spawn(&["systemctl", "--user", "start", "--no-block", "splash-accounts-sync.service"], move |out| {
            let Some(a) = me.upgrade() else { return };
            let Some(s) = &a.splash else { return };
            let near: &gtk::Widget = if s.mine.is_mapped() { s.mine.upcast_ref() } else { a.page.upcast_ref() };
            gui::toast(near, if out.ok { "Your apps are being installed" } else { "Your apps are installed the next time this computer syncs" });
        });
    }

    /// Makes this computer the same as the account, when there is one.
    pub fn sync(&self) {
        let Some(s) = self.splash.as_ref().filter(|s| s.account.session().is_some()) else { return };
        if self.syncing.replace(true) {
            return self.again.set(true);
        }
        s.refresh(true);
        let me = self.me.clone();
        self.cfg.spawn(&["splash-accounts", "--sync"], move |out| {
            let Some(a) = me.upgrade() else { return };
            a.syncing.set(false);
            if !out.ok {
                eprintln!("splash-settings: {}", out.stderr.trim());
            }
            a.refresh();
            if a.again.take() {
                a.sync();
            } else if a.splash.as_ref().is_some_and(|s| s.new.take()) {
                a.offer(true);
            }
        });
    }

    pub fn refresh(&self) {
        if let Some(s) = &self.splash {
            s.refresh(self.syncing.get());
        }
        self.people.refresh();
        let signed_in = self.session.is_file();
        let browser = self.cfg.sys.which("surf-browser");
        self.google.set_subtitle(match (signed_in, self.busy.get(), browser) {
            (_, true, _) => "Waiting for the sign-in window",
            (true, ..) => "Signed in to YouTube",
            (_, _, false) => "Surf, the browser, is not installed",
            _ => "Not signed in",
        });
        self.sign_in.set_visible(!signed_in);
        self.sign_in.set_sensitive(browser && !self.busy.get());
        self.sign_out.set_visible(signed_in);
        self.devices.set_visible(signed_in);
        self.apps.set_visible(signed_in);
        self.show_grants();
        self.show_linked();
    }

    fn linker(&self) -> remote::ui::Done {
        let me = self.me.clone();
        Rc::new(move |r: Remote| {
            if let Some(a) = me.upgrade() {
                gui::toast(&a.google, &format!("{} is in Files now", r.name));
                a.show_linked();
            }
        })
    }

    /// Google Drive, the other accounts, and the row to add one.
    fn show_linked(&self) {
        if !self.cfg.sys.which("rclone") {
            return;
        }
        let mut now: Vec<Option<Remote>> = remote::list().into_iter().filter(|r| r.kind.cloud).map(Some).collect();
        now.sort_by_key(|r| r.as_ref().is_some_and(|r| r.kind.id != "drive"));
        if !now.iter().flatten().any(|r| r.kind.id == "drive") {
            now.insert(0, None);
        }
        if self.linked.borrow().iter().map(|l| &l.remote).eq(&now) {
            // a switch that was turned on, and nothing came of it
            self.linked.borrow().iter().for_each(|l| l.files.set_active(l.remote.as_ref().is_some_and(|r| r.shown)));
            return;
        }
        for l in self.linked.take() {
            self.group.remove(&l.row);
        }
        if self.add.parent().is_some() {
            self.group.remove(&self.add);
        }
        for r in now {
            let l = self.linked_row(r);
            self.group.add(&l.row);
            self.linked.borrow_mut().push(l);
        }
        self.group.add(&self.add);
    }

    fn linked_row(&self, r: Option<Remote>) -> Linked {
        let kind = r.as_ref().map_or(remote::kind("drive"), |r| r.kind);
        let name = r.as_ref().map_or(kind.label, |r| &r.name);
        let on = r.as_ref().is_some_and(|r| r.shown);
        let about = match &r {
            None => "Not signed in. Switch it on to have it in Files",
            Some(_) if on => "In Files",
            Some(_) => "Signed in, not in Files",
        };
        let row = adw::ActionRow::builder().title(name).subtitle(about).use_markup(false).build();
        row.add_prefix(&gtk::Image::from_icon_name(kind.icon));
        let sign_out = gui::button("Sign Out", "");
        sign_out.set_visible(r.is_some());
        let files = gtk::Switch::builder().active(on).valign(gtk::Align::Center).tooltip_text("Show in Files").build();
        row.add_suffix(&sign_out);
        row.add_suffix(&files);
        row.set_activatable_widget(Some(&files));
        let (me, was) = (self.me.clone(), r.clone());
        files.connect_active_notify(move |s| {
            let Some(a) = me.upgrade() else { return };
            match &was {
                None if s.is_active() => {
                    let d = remote::ui::add(&a.page, kind, Default::default(), a.linker());
                    let me = a.me.clone();
                    // given up: the switch goes back
                    d.connect_closed(move |_| {
                        if let Some(a) = me.upgrade() {
                            a.show_linked();
                        }
                    });
                }
                Some(r) if r.shown != s.is_active() => a.show_in_files(r.clone(), s.is_active()),
                _ => {}
            }
        });
        if let Some(r) = r.clone() {
            let me = self.me.clone();
            sign_out.connect_clicked(move |_| {
                if let Some(a) = me.upgrade() {
                    let r = r.clone();
                    glib::spawn_future_local(async move { a.unlink(r).await });
                }
            });
        }
        Linked { remote: r, row, files, sign_out }
    }

    fn show_in_files(&self, r: Remote, on: bool) {
        if let Err(e) = remote::show(&r, on) {
            gui::toast(&self.google, &e);
        }
        // (not now: the switch is still busy)
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            if !on {
                match remote::unsent(&r).await {
                    // in use: it stays until logging out, Files does not show it
                    0 => drop(remote::close(&r).await),
                    n => if let Some(a) = me.upgrade() {
                        gui::toast(&a.google, &format!("{} {n} files to {}", "Still sending", r.name));
                    }
                }
            }
            if let Some(a) = me.upgrade() {
                a.show_linked();
            }
        });
    }

    async fn unlink(&self, r: Remote) {
        let lost = match remote::unsent(&r).await {
            0 => String::new(),
            1 => "One file was not sent yet and would be lost.\n\n".into(),
            n => format!("{n} files were not sent yet and would be lost.\n\n"),
        };
        let d = adw::AlertDialog::new(Some(&format!("Sign Out of {}?", r.name)), Some(&format!("{lost}Your files stay in {}, and are no longer in Files. To take away the access as well, use the security settings of the account.", r.kind.label)));
        d.add_responses(&[("cancel", "Cancel"), ("out", "Sign Out")]);
        d.set_response_appearance("out", adw::ResponseAppearance::Destructive);
        d.set_close_response("cancel");
        if d.choose_future(&self.page).await != "out" {
            return;
        }
        let done = match remote::close(&r).await {
            Ok(()) => remote::remove(&r),
            e => e,
        };
        if let Err(e) = done {
            gui::toast(&self.google, &format!("Signing out did not work: {e}"));
        }
        self.show_linked();
    }

    fn show_grants(&self) {
        let now = self.store.grants();
        if self.grants.borrow().iter().map(|(g, _)| g).eq(&now) {
            return;
        }
        for (_, row) in self.grants.take() {
            self.apps.remove(&row);
        }
        for g in now {
            let row = adw::SwitchRow::builder().title(glib::markup_escape_text(&g.name)).subtitle(glib::markup_escape_text(&g.key)).active(g.allowed).build();
            let (store, grant) = (self.store.clone(), g.clone());
            row.connect_active_notify(move |row| {
                if let Err(e) = store.set(&grant.key, &grant.name, row.is_active()) {
                    gui::toast(row, &e);
                }
            });
            self.apps.add(&row);
            self.grants.borrow_mut().push((g, row));
        }
    }

    fn start(&self) {
        self.busy.set(true);
        self.refresh();
        let me = self.me.clone();
        let file = format!("--sign-in={}", self.session.display());
        self.cfg.spawn(&["surf-browser", &file], move |out| {
            let Some(a) = me.upgrade() else { return };
            a.busy.set(false);
            a.refresh();
            if a.session.is_file() {
                gui::toast(&a.google, "Signed in");
                a.sync();
            } else if !out.ok && out.stderr.contains("surf-browser: ") {
                gui::toast(&a.google, "Signing in did not work");
            }
        });
    }

    fn ask(&self) {
        let d = adw::AlertDialog::new(Some("Sign Out of Google?"), Some(if self.shared() { "Media will no longer show your recommendations and subscriptions, also on your other devices." } else { "Media will no longer show your recommendations and subscriptions." }));
        d.add_responses(&[("cancel", "Cancel"), ("out", "Sign Out")]);
        d.set_response_appearance("out", adw::ResponseAppearance::Destructive);
        d.set_close_response("cancel");
        let me = self.me.clone();
        d.connect_response(Some("out"), move |_, _| {
            if let Some(a) = me.upgrade() {
                a.forget();
            }
        });
        d.present(Some(&self.page));
    }

    /// Is the Google account in the SplashOS account?
    fn shared(&self) -> bool {
        self.splash.as_ref().is_some_and(|s| s.account.session().is_some() && s.cloud.syncs(Part::Linked))
    }

    pub fn forget(&self) {
        if let Err(e) = remove(&self.session) {
            gui::toast(&self.google, &format!("Signing out did not work: {e}"));
        }
        self.refresh();
        self.sync();
    }
}

/// Asks which of the apps of the account have to come back. `quiet`: nobody
/// asked for it, so only when there are any.
fn offer(a: Rc<Accounts>, quiet: bool) {
    let Some(session) = a.splash.as_ref().and_then(|s| s.account.session()) else { return };
    glib::spawn_future_local(async move {
        let Some(s) = &a.splash else { return };
        let missing = match session.missing().await {
            Ok(m) => m.filter(|m| !m.apps.is_empty()),
            Err(_) if quiet => return,
            Err(e) => return gui::toast(&s.mine, &e.to_string()),
        };
        let Some(missing) = missing else {
            if !quiet {
                gui::toast(&s.mine, "All your apps are here");
            }
            return;
        };
        let group = adw::PreferencesGroup::builder().description("Your account remembers the apps you had. Choose which ones to install on this computer.").build();
        let all = gui::button("Select None", "flat");
        group.set_header_suffix(Some(&all));
        let apps: Vec<_> = missing.apps.iter().map(|(id, name)| {
            let row = adw::ActionRow::builder().title(name).subtitle(id).use_markup(false).build();
            let check = gtk::CheckButton::builder().active(true).valign(gtk::Align::Center).build();
            row.add_prefix(&check);
            row.set_activatable_widget(Some(&check));
            let forget = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Forget This App").valign(gtk::Align::Center).css_classes(["flat"]).build();
            let (session, id_, r, c, g) = (session.clone(), id.clone(), row.downgrade(), check.clone(), group.downgrade());
            forget.connect_clicked(move |b| {
                b.set_sensitive(false);
                let (session, id, r, c, g, b) = (session.clone(), id_.clone(), r.clone(), c.clone(), g.clone(), b.clone());
                glib::spawn_future_local(async move {
                    match session.forget_app(&id).await {
                        Ok(()) => {
                            c.set_active(false);
                            if let (Some(r), Some(g)) = (r.upgrade(), g.upgrade()) {
                                g.remove(&r);
                            }
                        }
                        Err(e) => {
                            b.set_sensitive(true);
                            gui::toast(&b, &e.to_string());
                        }
                    }
                });
            });
            row.add_suffix(&forget);
            group.add(&row);
            (id.clone(), check)
        }).collect();
        let page = adw::PreferencesPage::new();
        page.add(&group);

        let (later, go) = (gui::button("Not Now", "pill"), gui::button("", "pill"));
        go.add_css_class("suggested-action");
        let below = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).margin_top(12).margin_bottom(12).build();
        below.append(&later);
        below.append(&go);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&page));
        view.add_bottom_bar(&below);
        let over = adw::ToastOverlay::new();
        over.set_child(Some(&view));
        let dialog = adw::Dialog::builder().title("Reinstall Your Apps?").content_width(480).content_height(560).child(&over).build();

        let checks: Rc<Vec<gtk::CheckButton>> = Rc::new(apps.iter().map(|a| a.1.clone()).collect());
        let count = {
            let (go, all, checks) = (go.downgrade(), all.downgrade(), checks.clone());
            move || {
                let (Some(go), Some(all)) = (go.upgrade(), all.upgrade()) else { return };
                let n = checks.iter().filter(|c| c.is_active()).count();
                go.set_label(&match n {
                    0 => "Install".into(),
                    1 => "Install 1 App".into(),
                    n => format!("Install {n} Apps"),
                });
                go.set_sensitive(n > 0);
                all.set_label(if n > 0 { "Select None" } else { "Select All" });
            }
        };
        count();
        for c in checks.iter() {
            let count = count.clone();
            c.connect_toggled(move |_| count());
        }
        // (not those that were forgotten: they have no window any more)
        all.connect_clicked(move |_| {
            let on = !checks.iter().any(|c| c.is_active());
            checks.iter().filter(|c| c.root().is_some()).for_each(|c| c.set_active(on));
        });
        let d = dialog.downgrade();
        later.connect_clicked(move |_| if let Some(d) = d.upgrade() {
            d.close();
        });
        let (me, d, chosen, device) = (a.me.clone(), dialog.downgrade(), apps.clone(), missing.device);
        go.connect_clicked(move |go| {
            go.set_sensitive(false);
            let ids: Vec<String> = chosen.iter().filter(|c| c.1.is_active()).map(|c| c.0.clone()).collect();
            let (me, d, session, go) = (me.clone(), d.clone(), session.clone(), go.clone());
            glib::spawn_future_local(async move {
                // through the account: what does not work now is tried again later
                let r = session.send_apps(&ids.iter().map(String::as_str).collect::<Vec<_>>(), device, "").await;
                let (Some(a), Some(d)) = (me.upgrade(), d.upgrade()) else { return };
                match r {
                    Ok(()) => {
                        d.close();
                        a.install();
                    }
                    Err(e) => {
                        go.set_sensitive(true);
                        gui::toast(&go, &e.to_string());
                    }
                }
            });
        });
        dialog.present(Some(&a.page));
        s.offer.replace(Some(Offer { dialog, apps, go }));
    });
}

fn remove(file: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}
