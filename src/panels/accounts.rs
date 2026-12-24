//! Accounts: the SplashOS account (src/cloud.rs; its rows are SplashKit's),
//! the people who can log in (src/panels/users.rs), and signing in to Google, for the YouTube recommendations in Media
//! Player. Surf (`surf-browser --sign-in=FILE`) shows Google's own page and
//! leaves the session in FILE; Settings never sees a password. Signing out
//! deletes the file. Apps get the session from splash-accounts
//! (src/accounts.rs); the switches here say which.

use crate::accounts::{Grant, Store};
use crate::cloud::{Cloud, Here, Part};
use crate::gui::{self, Config};
use crate::panels::users::People;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

const DEVICES: &str = "https://myaccount.google.com/device-activity";

const EXPLAIN: &str = "Sign in to see your YouTube recommendations and subscriptions in Media.";
const KEPT: &str = "You sign in on Google's own page. Only the YouTube session is kept, in a file that only your \
user can read. Your password is not kept, and your mail and other Google data are not used.";
const SHARED: &str = " With a SplashOS account it is also in there, encrypted, for your other devices.";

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
    pub elsewhere: adw::ActionRow,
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
        // (not at once: the rows are still busy)
        let changed = Box::new(move |signed_in| {
            let a = a.clone();
            glib::idle_add_local_once(move || if let Some(a) = a.upgrade() { a.signed(signed_in) });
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
                Part::Apps => ("Apps", "Your other devices see which apps are here, and can send new ones"),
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
        let elsewhere = next("Apps on Your Other Devices", "To install them here too");
        sync.add(&elsewhere);

        let page = adw::PreferencesPage::new();
        page.add(&sync);
        page.add(&account.devices);
        page.add(&account.safety);
        let dialog = adw::PreferencesDialog::builder().title("SplashOS Account").content_height(620).build();
        dialog.add(&page);
        Some(Splash { cloud, account, manage, more, dialog, parts, now, sync: button, elsewhere })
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
        let more = gui::group("", KEPT);
        let devices = adw::ActionRow::builder().title("Where You Are Signed In").subtitle("Google's list, where you can also end this session").activatable(true).build();
        devices.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        more.add(&devices);
        let apps = gui::group("Apps With Access", "Other apps have to ask you first.");
        let page = gui::page("Accounts", &content, None);
        let store = Cloud::new(&*cfg.sys).store;
        let a = Rc::new_cyclic(|me| Accounts { splash: Splash::new(cfg, me), cfg: cfg.clone(), me: me.clone(), page, people, google, sign_in, sign_out, devices, session: store.session(), store, apps, grants: RefCell::default(), busy: Cell::new(false), syncing: Cell::new(false), again: Cell::new(false) });
        if let Some(s) = &a.splash {
            more.set_description(Some(&format!("{KEPT}{SHARED}")));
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
        let f = press(|_, s| elsewhere(s));
        s.elsewhere.connect_activated(move |_| f());
    }

    /// Somebody signed in to their SplashOS account, or out.
    fn signed(&self, signed_in: bool) {
        let Some(s) = &self.splash else { return };
        if signed_in {
            self.sync();
        } else {
            s.dialog.force_close();
        }
        self.refresh();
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

/// The apps of the other devices that are not here; the Store installs them.
fn elsewhere(s: &Splash) {
    let Some(session) = s.account.session() else { return };
    let page = adw::PreferencesPage::new();
    let wait = adw::PreferencesGroup::new();
    wait.add(&gtk::Spinner::builder().spinning(true).width_request(32).height_request(32).build());
    page.add(&wait);
    let title = "Apps on Your Other Devices";
    let sub = gui::page(title, &page, None);
    s.dialog.push_subpage(&sub);
    glib::spawn_future_local(async move {
        let all = session.shelves().await;
        page.remove(&wait);
        let say = |text: &str| page.add(&gui::group("", text));
        let all = match all {
            Ok(all) => all,
            Err(e) => return say(&e.to_string()),
        };
        let here: std::collections::HashSet<String> = all.iter().filter(|s| s.device.this).flat_map(|s| s.apps.iter().map(|a| a.0.clone())).collect();
        let mut any = false;
        for shelf in all.iter().filter(|s| !s.device.this) {
            let new: Vec<_> = shelf.apps.iter().filter(|a| !here.contains(&a.0)).collect();
            if new.is_empty() {
                continue;
            }
            any = true;
            let group = gui::group(&glib::markup_escape_text(&shelf.device.name), "");
            for (id, name) in new {
                let row = adw::ActionRow::builder().title(name).subtitle(id).use_markup(false).activatable(true).build();
                row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
                let address = format!("appstream:{id}");
                row.connect_activated(move |row| {
                    let window = row.root().and_downcast::<gtk::Window>();
                    gtk::UriLauncher::new(&address).launch(window.as_ref(), gtk::gio::Cancellable::NONE, |_| {});
                });
                group.add(&row);
            }
            page.add(&group);
        }
        if !any {
            say("Every app on your other devices is here too.");
        }
    });
}

fn remove(file: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}
