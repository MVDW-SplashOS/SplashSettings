//! Accounts: the SplashOS account (src/cloud.rs; its rows are SplashKit's),
//! the people who can log in (src/panels/users.rs), and the online accounts
//! (src/online.rs): one row for each account at a company, with a dialog that
//! switches what it is used for.
//!
//! YouTube, for Media: Surf (`surf-browser --sign-in=FILE`) shows Google's own
//! page and leaves the session in FILE; Settings never sees a password. Apps
//! get the session from splash-accounts (src/accounts.rs).
//! Files: signed in through SplashKit's `splash-remote`. Files shows the ones
//! that are switched on.
//! Calendars: src/panels/calendars.rs. Calendar shows the ones that are
//! switched on.

use crate::accounts::{Grant, Store};
use crate::cloud::{Cloud, Here, Part};
use crate::gui::{self, Config};
use crate::online::{self, Account, Calendars, Company, YouTube, COMPANIES};
use crate::panels::calendars;
use crate::panels::users::People;
use adw::prelude::*;
use gtk::{gio, glib};
use splash_remote::{self as remote, Remote};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

/// The app that syncs calendars.
const CALENDAR: &str = "splash-calendar";
const DEVICES: &str = "https://myaccount.google.com/device-activity";

const EXPLAIN: &str = "Your accounts at other companies, and what they are used for here.";
const KEPT: &str = "You sign in on Google's own page. For YouTube only its session is kept, in a file that only your \
user can read. Your password is not kept, and your mail and other Google data are not used.";
const SHARED: &str = " With a SplashOS account it is also in there, encrypted, for your other devices.";
const DRIVE: &str = " Google Drive has a sign-in of its own, which gives access to your files there.";

/// What an account is used for.
pub struct Detail {
    pub account: RefCell<Account>,
    pub dialog: adw::Dialog,
    pub youtube: Option<adw::SwitchRow>,
    /// by the kinds of splash-remote
    pub files: Vec<(&'static str, adw::SwitchRow)>,
    pub calendar: Option<adw::SwitchRow>,
    /// more about the calendars: the ones that are linked by an address, and
    /// what is wrong
    pub links: adw::PreferencesGroup,
    linked: RefCell<(Vec<splash_dav::Link>, bool, Vec<adw::ActionRow>)>,
    pub sign_out: gtk::Button,
    /// "Where You Are Signed In" and the apps with access, for YouTube
    pub devices: adw::ActionRow,
    pub apps: adw::PreferencesGroup,
    pub grants: RefCell<Vec<(Grant, adw::SwitchRow)>>,
    /// the switches follow the account, and not the other way around
    quiet: Cell<bool>,
}

/// Adding one: the company, and then its name and what for.
pub struct Adding {
    pub dialog: adw::Dialog,
    pub name: Option<adw::EntryRow>,
    pub youtube: Option<adw::SwitchRow>,
    pub files: Vec<(&'static str, adw::SwitchRow)>,
    pub calendar: Option<adw::SwitchRow>,
    pub go: Option<gtk::Button>,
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
    /// the YouTube session Media uses
    pub session: PathBuf,
    store: Store,
    /// "Online Accounts"
    group: adw::PreferencesGroup,
    pub online: RefCell<Vec<(Account, adw::ActionRow)>>,
    pub add: adw::ActionRow,
    pub detail: RefCell<Option<Rc<Detail>>>,
    pub adding: RefCell<Option<Adding>>,
    /// Files, or this page elsewhere, changes it too
    watch: RefCell<Vec<gio::FileMonitor>>,
    /// Google's page is open
    pub busy: Cell<bool>,
    syncing: Cell<bool>,
    /// something changed while it was syncing
    again: Cell<bool>,
}

fn next(title: &str, about: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).subtitle(about).activatable(true).build();
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row
}

fn ago(t: i64) -> String {
    match (glib::real_time() / 1_000_000 - t).max(0) / 60 {
        0..=1 => "Just now".into(),
        m @ 2..=59 => format!("{m} minutes ago"),
        60..=119 => "An hour ago".into(),
        m @ 120..=2879 => format!("{} hours ago", m / 60),
        m => format!("{} days ago", m / 1440),
    }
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
            Some(t) => ago(t),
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
        // (its place is after the accounts)
        let has_files = cfg.sys.which("rclone");
        let has_calendar = cfg.sys.which(CALENDAR);
        let add = next("Add an Account…", if has_files { "Google, Apple, Microsoft, Dropbox, Nextcloud and others" } else if has_calendar { "Google, Apple, Microsoft and Nextcloud" } else { "Google" });
        group.add(&add);
        let page = gui::page("Accounts", &content, None);
        let store = Cloud::new(&*cfg.sys).store;
        let a = Rc::new_cyclic(|me| Accounts { splash: Splash::new(cfg, me), cfg: cfg.clone(), me: me.clone(), page, people, session: store.session(), store, group: group.clone(), online: RefCell::default(), add, detail: RefCell::default(), adding: RefCell::default(), watch: RefCell::default(), busy: Cell::new(false), syncing: Cell::new(false), again: Cell::new(false) });
        if let Some(s) = &a.splash {
            content.add(&s.account.who);
            content.add(&s.manage);
            a.connect_splash(s);
        }
        for g in [&a.people.group, &a.people.login, &group] {
            content.add(g);
        }
        if has_files || has_calendar {
            if let Err(e) = online::tidy(&a.store, &a.accounts()) {
                eprintln!("splash-settings: {e}");
            }
        }
        let me = a.me.clone();
        a.add.connect_activated(move |_| {
            if let Some(a) = me.upgrade() {
                a.choose();
            }
        });
        for f in [has_files.then(remote::file), has_calendar.then(splash_dav::file), has_calendar.then(splash_dav::went_file)].into_iter().flatten() {
            if let Ok(m) = gio::File::for_path(f).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
                let me = a.me.clone();
                m.connect_changed(move |_, _, _, _| {
                    if let Some(a) = me.upgrade() {
                        a.show_online();
                    }
                });
                a.watch.borrow_mut().push(m);
            }
        }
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
        self.show_online();
    }

    fn accounts(&self) -> Vec<Account> {
        online::accounts(&self.store, if self.cfg.sys.which("rclone") { remote::list() } else { Vec::new() }, if self.cfg.sys.which(CALENDAR) { splash_dav::accounts().unwrap_or_default() } else { Vec::new() })
    }

    /// The accounts, the row to add one, and the dialog when it is open.
    fn show_online(&self) {
        let now = self.accounts();
        if !self.online.borrow().iter().map(|(a, _)| a).eq(&now) {
            for (_, row) in self.online.take() {
                self.group.remove(&row);
            }
            self.group.remove(&self.add);
            for a in now {
                let row = next(&a.title(), &a.about());
                row.set_use_markup(false);
                row.add_prefix(&logo(a.company()));
                let (me, id) = (self.me.clone(), a.id.clone());
                row.connect_activated(move |_| {
                    if let Some(a) = me.upgrade() {
                        a.open(&id);
                    }
                });
                self.group.add(&row);
                self.online.borrow_mut().push((a, row));
            }
            self.group.add(&self.add);
        }
        self.show_detail();
    }

    // ---- one account ----

    pub fn open(&self, id: &str) {
        let Some(account) = self.accounts().into_iter().find(|a| a.id == id) else { return };
        let c = account.company();
        let page = adw::PreferencesPage::new();
        let uses = gui::group("Use This Account For", "");
        let switch = |title: &str, about: &str| {
            let row = adw::SwitchRow::builder().title(title).subtitle(about).build();
            uses.add(&row);
            row
        };
        let youtube = c.youtube.then(|| switch("YouTube", ""));
        let has_files = self.cfg.sys.which("rclone");
        let files: Vec<_> = c.files.iter().filter(|_| has_files).map(|k| (*k, switch(online::files_label(k), ""))).collect();
        let calendar = c.calendar.filter(|_| self.cfg.sys.which(CALENDAR)).map(|_| switch("Calendar", ""));
        page.add(&uses);
        let links = gui::group("", "");
        page.add(&links);

        let apps = gui::group("Apps With Access to YouTube", "Other apps have to ask you first.");
        page.add(&apps);
        let more = gui::group("", "");
        let devices = adw::ActionRow::builder().title("Where You Are Signed In").subtitle("Google's list, where you can also end this session").activatable(true).build();
        devices.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        devices.connect_activated(|row| {
            let window = row.root().and_downcast::<gtk::Window>();
            gtk::UriLauncher::new(DEVICES).launch(window.as_ref(), gio::Cancellable::NONE, |_| {});
        });
        if c.youtube {
            more.add(&devices);
            let shared = if self.splash.is_some() { SHARED } else { "" };
            more.set_description(Some(&format!("{KEPT}{shared}{}", if has_files { DRIVE } else { "" })));
            page.add(&more);
        }
        let out = gui::group("", "");
        let sign_out = gui::button("Sign Out…", "destructive-action");
        sign_out.add_css_class("pill");
        sign_out.set_halign(gtk::Align::Center);
        out.add(&sign_out);
        page.add(&out);

        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&page));
        let over = adw::ToastOverlay::new();
        over.set_child(Some(&view));
        let dialog = adw::Dialog::builder().title(account.title()).content_width(480).child(&over).build();
        dialog.set_follows_content_size(false);
        dialog.set_content_height(if c.youtube { 560 } else if calendar.is_some() { 380 } else { 300 });

        let detail = Rc::new(Detail { account: RefCell::new(account), dialog, youtube, files, calendar, links, linked: RefCell::default(), sign_out, devices, apps, grants: RefCell::default(), quiet: Cell::new(false) });
        self.detail.replace(Some(detail.clone()));
        self.show_detail();
        if let Some(row) = &detail.youtube {
            let me = self.me.clone();
            row.connect_active_notify(move |row| {
                if let Some((a, d)) = me.upgrade().and_then(|a| Some((a.clone(), a.detail.borrow().clone()?))).filter(|(_, d)| !d.quiet.get()) {
                    a.set_youtube(&d, row.is_active());
                }
            });
        }
        for (k, row) in &detail.files {
            let (me, k) = (self.me.clone(), remote::kind(k));
            row.connect_active_notify(move |row| {
                let Some((a, d)) = me.upgrade().and_then(|a| Some((a.clone(), a.detail.borrow().clone()?))).filter(|(_, d)| !d.quiet.get()) else { return };
                let account = d.account.borrow().clone();
                let mine: Vec<Remote> = account.files.iter().filter(|r| r.kind.id == k.id).cloned().collect();
                if mine.is_empty() {
                    a.link(k, &account.id, &account.name, |_| {});
                }
                for r in mine {
                    a.show_in_files(r, row.is_active());
                }
            });
        }
        if let Some(row) = &detail.calendar {
            let me = self.me.clone();
            row.connect_active_notify(move |row| {
                let Some((a, d)) = me.upgrade().and_then(|a| Some((a.clone(), a.detail.borrow().clone()?))).filter(|(_, d)| !d.quiet.get()) else { return };
                let account = d.account.borrow().clone();
                match account.calendar.clone() {
                    Some(c) => {
                        if let Err(e) = splash_dav::put(splash_dav::Account { on: row.is_active(), ..c }) {
                            a.say(&e.to_string());
                        }
                        a.soon();
                    }
                    None => a.link_calendar(account),
                }
            });
        }
        let me = self.me.clone();
        detail.sign_out.connect_clicked(move |_| {
            if let Some((a, d)) = me.upgrade().and_then(|a| Some((a.clone(), a.detail.borrow().clone()?))) {
                glib::spawn_future_local(async move { a.sign_out(d).await });
            }
        });
        let me = self.me.clone();
        detail.dialog.connect_closed(move |_| if let Some(a) = me.upgrade() {
            a.detail.take();
        });
        detail.dialog.present(Some(&self.page));
    }

    fn show_detail(&self) {
        let Some(d) = self.detail.borrow().clone() else { return };
        let id = d.account.borrow().id.clone();
        let all = self.accounts();
        let Some(now) = all.iter().find(|a| a.id == id) else {
            // signed out, perhaps by another device
            glib::idle_add_local_once(move || d.dialog.force_close());
            return;
        };
        d.quiet.set(true);
        if let Some(row) = &d.youtube {
            let browser = self.cfg.sys.which("surf-browser");
            let other = all.iter().find(|a| a.id != id && a.youtube == YouTube::On);
            row.set_active(now.youtube == YouTube::On);
            row.set_sensitive(!self.busy.get() && (now.youtube != YouTube::Out || browser));
            row.set_subtitle(&match now.youtube {
                _ if self.busy.get() => "Waiting for the sign-in window".to_string(),
                YouTube::Out if !browser => "Surf, the browser, is not installed".into(),
                YouTube::On => "Media shows your recommendations and subscriptions".into(),
                _ => match other {
                    Some(o) => glib::markup_escape_text(&format!("Media uses {} now, and one account at a time", o.title())).into(),
                    None => "Your recommendations and subscriptions in Media".into(),
                },
            });
        }
        for (k, row) in &d.files {
            let mine: Vec<&Remote> = now.files.iter().filter(|r| r.kind.id == *k).collect();
            let on = mine.iter().any(|r| r.shown);
            row.set_active(on);
            row.set_subtitle(match on {
                true => "Your files are in Files, under Cloud",
                false if mine.is_empty() => "Not signed in. Switch it on to have your files in Files",
                false => "Signed in, not in Files",
            });
        }
        if let Some(row) = &d.calendar {
            let c = now.calendar.as_ref();
            let links = now.company().calendar == Some(Calendars::Links);
            let went = c.filter(|c| c.on).and_then(|c| splash_dav::went().remove(&c.id));
            row.set_active(c.is_some_and(|c| c.on));
            row.set_subtitle(&match (c, &went) {
                (None, _) if links => "Not linked. Switch it on to see your calendar in Calendar".to_string(),
                (None, _) => "Not signed in. Switch it on to have your calendars in Calendar".into(),
                (Some(c), _) if !c.on => "Signed in, not in Calendar".into(),
                (_, None) => "In Calendar. Your events are on their way".into(),
                (_, Some(w)) if !w.error.is_empty() => glib::markup_escape_text(&format!("{}{}", w.error, if w.when > 0 { format!(". Last synced: {}", ago(w.when).to_lowercase()) } else { String::new() })).into(),
                (_, Some(w)) => format!("In Calendar{}. Last synced: {}", if links { ", only to look at" } else { "" }, ago(w.when).to_lowercase()),
            });
            self.show_links(&d, now, went.is_some_and(|w| w.error == splash_dav::DENIED));
        }
        d.quiet.set(false);
        let uses = now.youtube == YouTube::On;
        d.apps.set_visible(uses);
        d.devices.set_visible(now.youtube != YouTube::Out);
        d.account.replace(now.clone());
        self.show_grants(&d);
    }

    /// The calendars that are linked by an address; or signing in again.
    fn show_links(&self, d: &Rc<Detail>, now: &Account, denied: bool) {
        let links = match now.calendar.as_ref().map(|c| &c.how) {
            Some(splash_dav::How::Links(l)) => l.clone(),
            _ => Vec::new(),
        };
        d.links.set_visible(denied || !links.is_empty());
        if (&d.linked.borrow().0, d.linked.borrow().1) == (&links, denied) {
            return;
        }
        for r in d.linked.take().2 {
            d.links.remove(&r);
        }
        d.links.set_title(if links.is_empty() { "" } else { "Calendars" });
        let mut rows = Vec::new();
        for l in &links {
            let row = adw::ActionRow::builder().title(glib::markup_escape_text(&l.name)).build();
            let b = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Remove").valign(gtk::Align::Center).css_classes(["flat"]).build();
            let (me, l) = (self.me.clone(), l.clone());
            b.connect_clicked(move |_| {
                let Some((a, d)) = me.upgrade().and_then(|a| Some((a.clone(), a.detail.borrow().clone()?))) else { return };
                let Some(mut c) = d.account.borrow().calendar.clone() else { return };
                let splash_dav::How::Links(all) = &mut c.how else { return };
                all.retain(|o| *o != l);
                let r = if all.is_empty() { splash_dav::remove(&c.id) } else { splash_dav::put(c) };
                if let Err(e) = r {
                    a.say(&e.to_string());
                }
                a.soon();
            });
            row.add_suffix(&b);
            rows.push(row);
        }
        let more = next(if denied { "Sign In Again…" } else { "Add Another Calendar…" }, "");
        let me = self.me.clone();
        more.connect_activated(move |_| if let Some((a, d)) = me.upgrade().and_then(|a| Some((a.clone(), a.detail.borrow().clone()?))) {
            a.link_calendar(d.account.borrow().clone());
        });
        rows.push(more);
        rows.iter().for_each(|r| d.links.add(r));
        d.linked.replace((links, denied, rows));
    }

    fn show_grants(&self, d: &Detail) {
        let now = self.store.grants();
        if d.grants.borrow().iter().map(|(g, _)| g).eq(&now) {
            return;
        }
        for (_, row) in d.grants.take() {
            d.apps.remove(&row);
        }
        for g in now {
            let row = adw::SwitchRow::builder().title(glib::markup_escape_text(&g.name)).subtitle(glib::markup_escape_text(&g.key)).active(g.allowed).build();
            let (store, grant) = (self.store.clone(), g.clone());
            row.connect_active_notify(move |row| {
                if let Err(e) = store.set(&grant.key, &grant.name, row.is_active()) {
                    gui::toast(row, &e);
                }
            });
            d.apps.add(&row);
            d.grants.borrow_mut().push((g, row));
        }
    }

    /// On the dialog when it is open.
    fn say(&self, text: &str) {
        match &*self.detail.borrow() {
            Some(d) if d.sign_out.is_mapped() => gui::toast(&d.sign_out, text),
            _ => gui::toast(&self.add, text),
        }
    }

    // (not now: the switch is still busy)
    fn soon(&self) {
        let me = self.me.clone();
        glib::idle_add_local_once(move || if let Some(a) = me.upgrade() {
            a.show_online();
        });
    }

    fn set_youtube(&self, d: &Detail, on: bool) {
        let account = d.account.borrow().clone();
        if on && account.youtube == YouTube::Out {
            return self.sign_in(&account.id, |_| {});
        }
        if let Err(e) = online::use_youtube(&self.store, &account.id, on) {
            self.say(&e);
        }
        self.soon();
        self.sync();
    }

    /// Google's page, in a window of Surf. `done` hears whether it worked.
    fn sign_in(&self, id: &str, done: impl FnOnce(bool) + 'static) {
        if self.busy.replace(true) {
            return done(false);
        }
        self.soon();
        let file = online::waiting(&self.store, id);
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let (me, id) = (self.me.clone(), id.to_string());
        self.cfg.spawn(&["surf-browser", &format!("--sign-in={}", file.display())], move |out| {
            let Some(a) = me.upgrade() else { return };
            a.busy.set(false);
            let there = file.is_file();
            if there {
                if let Err(e) = online::use_youtube(&a.store, &id, true) {
                    a.say(&e);
                }
                a.sync();
            }
            a.refresh();
            if there {
                a.say("Signed in to YouTube");
            } else if !out.ok && out.stderr.contains("surf-browser: ") {
                a.say("Signing in did not work");
            }
            done(there);
        });
    }

    /// Signs in to the calendars. A Nextcloud we are signed in to for its
    /// files has no questions.
    fn link_calendar(&self, account: Account) {
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            let done = {
                let me = me.clone();
                Rc::new(move || if let Some(a) = me.upgrade() {
                    a.show_online();
                    a.say("Your calendars are in Calendar now");
                })
            };
            let mut known = Default::default();
            // (after "denied" that password is no use)
            if let Some(r) = account.files.iter().find(|r| r.kind.id == "nextcloud") {
                if let Some((host, user, pass)) = remote::login(r).await {
                    if let Some(url) = calendars::server(&host).filter(|_| account.calendar.is_none()) {
                        let how = splash_dav::How::CalDav(splash_dav::Login { url, user: user.clone(), pass });
                        if calendars::keep(&account, how).await.is_ok() {
                            return done();
                        }
                    }
                    known = (host, user);
                }
            }
            let Some(a) = me.upgrade() else { return };
            let d = calendars::link(&a.page, &account, known, done);
            let me = a.me.clone();
            // given up: the switch goes back
            d.connect_closed(move |_| if let Some(a) = me.upgrade() {
                a.soon();
            });
        });
    }

    /// Signs in to a service with files. `closed`: done, or given up.
    fn link(&self, k: &'static remote::Kind, id: &str, name: &str, closed: impl Fn(&Accounts) + 'static) {
        let me = self.me.clone();
        let done: remote::ui::Done = Rc::new(move |r: Remote| {
            if let Some(a) = me.upgrade() {
                a.show_online();
                a.say(&format!("{} is in Files now", r.name));
            }
        });
        let d = remote::ui::link(&self.page, k, id, name, done);
        let me = self.me.clone();
        // given up: the switch goes back
        d.connect_closed(move |_| if let Some(a) = me.upgrade() {
            a.soon();
            closed(&a);
        });
    }

    fn show_in_files(&self, r: Remote, on: bool) {
        if let Err(e) = remote::show(&r, on) {
            self.say(&e);
        }
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            if !on {
                match remote::unsent(&r).await {
                    // in use: it stays until logging out, Files does not show it
                    0 => drop(remote::close(&r).await),
                    n => if let Some(a) = me.upgrade() {
                        a.say(&format!("Still sending {n} files to {}", r.name));
                    }
                }
            }
            if let Some(a) = me.upgrade() {
                a.show_online();
            }
        });
    }

    /// Out of everything of an account, after a question.
    async fn sign_out(&self, d: Rc<Detail>) {
        let account = d.account.borrow().clone();
        let mut lost = 0;
        for r in &account.files {
            lost += remote::unsent(r).await;
        }
        let mut text = Vec::new();
        match lost {
            0 => {}
            1 => text.push("One file was not sent yet and would be lost.".to_string()),
            n => text.push(format!("{n} files were not sent yet and would be lost.")),
        }
        if account.youtube == YouTube::On {
            text.push(format!("Media will no longer show your recommendations and subscriptions{}.", if self.shared() { ", also on your other devices" } else { "" }));
        }
        if !account.files.is_empty() {
            text.push(format!("Your files stay at {}, and are no longer in Files. To take away the access as well, use the security settings of the account.", account.company().label));
        }
        if account.calendar.is_some() {
            text.push(format!("Your calendars stay at {}, and are no longer in Calendar.", account.company().label));
        }
        let q = adw::AlertDialog::new(Some(&format!("Sign Out of {}?", account.title())), Some(&text.join("\n\n")));
        q.add_responses(&[("cancel", "Cancel"), ("out", "Sign Out")]);
        q.set_response_appearance("out", adw::ResponseAppearance::Destructive);
        q.set_close_response("cancel");
        if q.choose_future(&d.dialog).await != "out" {
            return;
        }
        let mut wrong = online::forget_youtube(&self.store, &account.id).err();
        if account.calendar.is_some() {
            wrong = splash_dav::remove(&account.id).err().map(|e| e.to_string()).or(wrong);
        }
        for r in &account.files {
            let done = match remote::close(r).await {
                Ok(()) => remote::remove(r),
                e => e,
            };
            wrong = done.err().or(wrong);
        }
        if let Some(e) = wrong {
            self.say(&format!("Signing out did not work: {e}"));
        }
        self.show_online();
        if account.youtube == YouTube::On {
            self.sync();
        }
    }

    /// Is the Google account in the SplashOS account?
    fn shared(&self) -> bool {
        self.splash.as_ref().is_some_and(|s| s.account.session().is_some() && s.cloud.syncs(Part::Linked))
    }

    // ---- a new one ----

    fn choose(&self) {
        let nav = adw::NavigationView::new();
        let dialog = adw::Dialog::builder().title("Add an Account").content_width(440).content_height(560).child(&nav).build();
        let group = gui::group("", "");
        let has_files = self.cfg.sys.which("rclone");
        let has_calendar = self.cfg.sys.which(CALENDAR);
        for c in COMPANIES.iter().filter(|c| c.youtube || has_files || has_calendar && c.calendar.is_some()) {
            let mut what: Vec<&str> = if c.youtube { vec!["YouTube"] } else { vec![] };
            if has_files {
                what.extend(c.files.iter().map(|k| online::files_label(k)).filter(|l| *l != c.label));
            }
            if has_calendar && c.calendar.is_some() {
                what.push("Calendar");
            }
            let about = match what.split_last() {
                Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
                _ => what.concat(),
            };
            let row = next(c.label, &about);
            row.add_prefix(&logo(c));
            let (me, n) = (self.me.clone(), nav.downgrade());
            row.connect_activated(move |_| if let (Some(a), Some(n)) = (me.upgrade(), n.upgrade()) {
                a.chosen(&n, c);
            });
            group.add(&row);
        }
        let page = adw::PreferencesPage::new();
        page.add(&group);
        nav.add(&adw::NavigationPage::builder().title("Add an Account").child(&bars(&page)).build());
        let me = self.me.clone();
        dialog.connect_closed(move |_| if let Some(a) = me.upgrade() {
            a.adding.take();
        });
        dialog.present(Some(&self.page));
        self.adding.replace(Some(Adding { dialog, name: None, youtube: None, files: Vec::new(), calendar: None, go: None }));
    }

    /// The name of the account, when there is one already, and what it is for.
    fn chosen(&self, nav: &adw::NavigationView, c: &'static Company) {
        let here: Vec<String> = self.accounts().into_iter().filter(|a| a.company == c.id).map(|a| a.name).collect();
        let kinds = if self.cfg.sys.which("rclone") { c.files } else { &[] };
        let has_calendar = c.calendar.is_some() && self.cfg.sys.which(CALENDAR);
        if here.is_empty() && !c.youtube && !(has_calendar && !kinds.is_empty()) {
            return self.start(c, "", false, kinds.to_vec(), has_calendar);
        }
        let page = adw::PreferencesPage::new();
        let about = if here.is_empty() { "To tell your accounts apart, like Work or Private. You can leave it empty." } else { "You have an account here already. Give this one a name, like Work or Private." };
        let who = gui::group("", about);
        let name = adw::EntryRow::builder().title("Name").build();
        who.add(&name);
        page.add(&who);
        let uses = gui::group("Use This Account For", "");
        let browser = self.cfg.sys.which("surf-browser");
        let switch = |title: &str, about: &str, can: bool| {
            let row = adw::SwitchRow::builder().title(title).subtitle(about).active(can).sensitive(can).build();
            uses.add(&row);
            row
        };
        let youtube = c.youtube.then(|| switch("YouTube", if browser { "Your recommendations and subscriptions in Media" } else { "Surf, the browser, is not installed" }, browser));
        let files: Vec<_> = kinds.iter().map(|k| (*k, switch(online::files_label(k), "Your files in Files", true))).collect();
        let calendar = has_calendar.then(|| switch("Calendar", if c.calendar == Some(Calendars::Links) { "See your calendar in Calendar, by a link" } else { "Your calendars in Calendar, the same everywhere" }, true));
        page.add(&uses);
        if youtube.iter().count() + files.len() + calendar.iter().count() > 1 && c.id != "nextcloud" {
            uses.set_description(Some("You sign in for each of them."));
        }
        let go = gui::button("Continue", "suggested-action");
        go.add_css_class("pill");
        go.set_halign(gtk::Align::Center);
        let below = gui::group("", "");
        below.add(&go);
        page.add(&below);

        let check = {
            let (name, go) = (name.downgrade(), go.downgrade());
            let rows: Vec<_> = youtube.iter().chain(files.iter().map(|f| &f.1)).chain(&calendar).map(|r| r.downgrade()).collect();
            move || {
                let (Some(name), Some(go)) = (name.upgrade(), go.upgrade()) else { return };
                let text = name.text().trim().to_lowercase();
                let free = here.iter().all(|n| n.to_lowercase() != text);
                go.set_sensitive(free && rows.iter().filter_map(|r| r.upgrade()).any(|r| r.is_active()));
            }
        };
        check();
        let check = Rc::new(check);
        for r in youtube.iter().chain(files.iter().map(|f| &f.1)).chain(&calendar) {
            let check = check.clone();
            r.connect_active_notify(move |_| check());
        }
        name.connect_changed(move |_| check());
        let b = go.downgrade();
        name.connect_entry_activated(move |_| if let Some(b) = b.upgrade().filter(|b| b.is_sensitive()) {
            b.emit_clicked();
        });
        let me = self.me.clone();
        let cal = calendar.as_ref().map(|y| y.downgrade());
        let (n, y, f) = (name.downgrade(), youtube.as_ref().map(|y| y.downgrade()), files.iter().map(|(k, r)| (*k, r.downgrade())).collect::<Vec<_>>());
        go.connect_clicked(move |_| {
            let (Some(a), Some(n)) = (me.upgrade(), n.upgrade()) else { return };
            let on = |r: &glib::WeakRef<adw::SwitchRow>| r.upgrade().is_some_and(|r| r.is_active());
            a.start(c, &n.text(), y.as_ref().is_some_and(on), f.iter().filter(|(_, r)| on(r)).map(|(k, _)| *k).collect(), cal.as_ref().is_some_and(on));
        });
        nav.push(&adw::NavigationPage::builder().title(c.label).child(&bars(&page)).build());
        if let Some(a) = &mut *self.adding.borrow_mut() {
            (a.name, a.youtube, a.files, a.calendar, a.go) = (Some(name), youtube, files, calendar, Some(go));
        }
    }

    /// Signs in to one service after the other.
    fn start(&self, c: &'static Company, name: &str, youtube: bool, kinds: Vec<&'static str>, calendar: bool) {
        if let Some(a) = self.adding.take() {
            a.dialog.force_close();
        }
        let name = name.trim().to_string();
        let id = match online::add(&self.store, &self.accounts(), c, &name) {
            Ok(id) => id,
            Err(e) => return self.say(&e),
        };
        let (me, of, of_files) = (self.me.clone(), id.clone(), id.clone());
        let files = move |_| {
            let Some(a) = me.upgrade() else { return };
            let (of, company, named) = (of.clone(), c.id, name.clone());
            let then = move |a: &Accounts| {
                if calendar {
                    // with its files, when that went well
                    let new = || Account { id: of.clone(), company, name: named.clone(), youtube: YouTube::Out, files: Vec::new(), calendar: None };
                    a.link_calendar(a.accounts().into_iter().find(|a| a.id == of).unwrap_or_else(new));
                }
            };
            match kinds.first() {
                Some(k) => a.link(remote::kind(k), &of_files, &name, then),
                None => then(&a),
            }
        };
        if youtube {
            self.say("Sign in to YouTube in the window of Surf");
            self.sign_in(&id, files);
        } else {
            files(true);
        }
    }
}

/// The logo of a company. Apple's is black or white.
fn logo(c: &Company) -> gtk::Image {
    let own = |file: &'static [u8]| gio::BytesIcon::new(&glib::Bytes::from_static(file)).upcast::<gio::Icon>();
    let image = gtk::Image::builder().pixel_size(24).build();
    match c.id {
        "google" => image.set_from_gicon(&own(include_bytes!("../../data/logos/google.svg"))),
        "microsoft" => image.set_from_gicon(&own(include_bytes!("../../data/logos/microsoft.svg"))),
        "apple" => {
            let show = move |i: &gtk::Image, dark: bool| i.set_from_gicon(&own(if dark { include_bytes!("../../data/logos/apple-dark.svg") } else { include_bytes!("../../data/logos/apple.svg") }));
            let style = adw::StyleManager::default();
            show(&image, style.is_dark());
            let i = image.downgrade();
            style.connect_dark_notify(move |s| if let Some(i) = i.upgrade() {
                show(&i, s.is_dark());
            });
        }
        _ => image.set_from_gicon(&remote::kind(c.id).icon()),
    }
    image
}

fn bars(child: &impl IsA<gtk::Widget>) -> adw::ToolbarView {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(child));
    view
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
