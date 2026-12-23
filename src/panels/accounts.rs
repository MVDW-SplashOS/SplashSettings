//! Accounts: the people who can log in (src/panels/users.rs), and signing in
//! to Google, for the YouTube recommendations in Media
//! Player. Surf (`surf-browser --sign-in=FILE`) shows Google's own page and
//! leaves the session in FILE; Settings never sees a password. Signing out
//! deletes the file. Apps get the session from splash-accounts
//! (src/accounts.rs); the switches here say which.

use crate::accounts::{Grant, Store};
use crate::appsettings::Dirs;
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

pub struct Accounts {
    cfg: Rc<Config>,
    me: Weak<Accounts>,
    pub page: adw::NavigationPage,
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
}

impl Accounts {
    pub fn new(cfg: &Rc<Config>) -> Rc<Accounts> {
        let content = adw::PreferencesPage::new();
        let people = People::new(cfg);
        content.add(&people.group);
        content.add(&people.login);
        let group = gui::group("Online Accounts", EXPLAIN);
        let google = adw::ActionRow::builder().title("Google").build();
        google.add_prefix(&gtk::Image::from_icon_name("avatar-default-symbolic"));
        let sign_in = gui::button("Sign In…", "suggested-action");
        let sign_out = gui::button("Sign Out", "");
        google.add_suffix(&sign_in);
        google.add_suffix(&sign_out);
        group.add(&google);
        content.add(&group);
        let more = gui::group("", KEPT);
        let devices = adw::ActionRow::builder().title("Where You Are Signed In").subtitle("Google's list, where you can also end this session").activatable(true).build();
        devices.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        more.add(&devices);
        let apps = gui::group("Apps With Access", "Other apps have to ask you first.");
        content.add(&apps);
        content.add(&more);
        let page = gui::page("Accounts", &content, None);
        let store = Store::new(&Dirs::from_sys(&*cfg.sys));
        let a = Rc::new_cyclic(|me| Accounts { cfg: cfg.clone(), me: me.clone(), page, people, google, sign_in, sign_out, devices, session: store.session(), store, apps, grants: RefCell::default(), busy: Cell::new(false) });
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

    pub fn refresh(&self) {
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
            } else if !out.ok && out.stderr.contains("surf-browser: ") {
                gui::toast(&a.google, "Signing in did not work");
            }
        });
    }

    fn ask(&self) {
        let d = adw::AlertDialog::new(Some("Sign Out of Google?"), Some("Media will no longer show your recommendations and subscriptions."));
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

    pub fn forget(&self) {
        if let Err(e) = remove(&self.session) {
            gui::toast(&self.google, &format!("Signing out did not work: {e}"));
        }
        self.refresh();
    }
}

fn remove(file: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}
