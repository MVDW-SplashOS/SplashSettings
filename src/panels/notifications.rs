//! Notifications: Do Not Disturb, and what each app may do. GNOME's keys;
//! SplashShell shows the notifications (its src/notify.rs) and writes down
//! which apps have sent any.

use super::keys::{combo, switch, Keys};
use crate::gui::{self, Config};
use crate::input::{Values, Writer};
use adw::prelude::*;
use gtk::gio;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

const SCHEMA: &str = "org.gnome.desktop.notifications";
const SHOWN: [&str; 3] = ["Banners", "Only in the List", "Off"];

pub struct Notifications {
    cfg: Rc<Config>,
    me: Weak<Notifications>,
    keys: Rc<Keys>,
    writer: Rc<Writer>,
    pub page: adw::NavigationPage,
    pub quiet: adw::SwitchRow,
    pub apps: adw::PreferencesGroup,
    /// (the id in the settings, its row)
    pub rows: RefCell<Vec<(String, adw::ComboRow)>>,
    syncing: Cell<bool>,
}

/// "org.x.App" → "org-x-app", as GNOME (and SplashShell) name an app here.
fn munge(id: &str) -> String {
    id.trim_end_matches(".desktop").to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

fn path(id: &str) -> String {
    format!("{SCHEMA}.application:/org/gnome/desktop/notifications/application/{id}/")
}

impl Notifications {
    pub fn new(cfg: &Rc<Config>) -> Rc<Notifications> {
        let keys = Keys::new(cfg);
        let content = adw::PreferencesPage::new();
        let general = gui::group("", "");
        let quiet = switch("Do Not Disturb", "Notifications are kept in the list, without a banner; urgent ones are still shown");
        keys.switch(&quiet, SCHEMA, "show-banners", false);
        general.add(&quiet);
        let apps = gui::group("Apps", "");
        content.add(&general);
        content.add(&apps);
        let page = gui::page("Notifications", &content, None);
        Rc::new_cyclic(|me| Notifications { cfg: cfg.clone(), me: me.clone(), keys, writer: Writer::new(cfg), page, quiet, apps, rows: RefCell::default(), syncing: Cell::default() })
    }

    /// Apps that have sent something, and those that say they will:
    /// (id here, desktop id, name, icon), by name.
    fn list(&self, known: &[String]) -> Vec<(String, String, String, Option<gio::Icon>)> {
        let mut all: Vec<(String, String, String, Option<gio::Icon>)> = Vec::new();
        let mut add = |id: String, desktop: String, app: Option<gio::DesktopAppInfo>| {
            // one that is gone has nothing to show
            if let Some(a) = app.filter(|_| !all.iter().any(|x| x.0 == id)) {
                all.push((id, desktop, a.display_name().to_string(), a.icon()));
            }
        };
        for id in known {
            let desktop = Values::read(&*self.cfg.sys, &path(id)).text("application-id");
            add(id.clone(), desktop.clone(), gio::DesktopAppInfo::new(&desktop));
        }
        for a in gio::AppInfo::all().into_iter().filter(|a| a.should_show()).filter_map(|a| a.downcast::<gio::DesktopAppInfo>().ok()) {
            if let Some(id) = a.id().filter(|_| a.boolean("X-GNOME-UsesNotifications")) {
                add(munge(&id), id.to_string(), Some(a));
            }
        }
        all.sort_by_key(|a| a.2.to_lowercase());
        all
    }

    fn change(&self, id: &str, desktop: &str, to: u32) {
        let p = path(id);
        let mut ok = self.writer.set(&p, "enable", &(to != 2).to_variant()) && self.writer.set(&p, "show-banners", &(to == 0).to_variant());
        let mut known = Values::read(&*self.cfg.sys, SCHEMA).list("application-children");
        if ok && !known.iter().any(|k| k == id) {
            known.push(id.into());
            ok = self.writer.set(&p, "application-id", &desktop.to_variant()) && self.writer.set(SCHEMA, "application-children", &known.to_variant());
        }
        if !ok {
            gui::toast(&self.page, "The setting could not be changed");
        }
    }

    pub fn refresh(&self) {
        self.keys.refresh();
        for (_, r) in self.rows.take() {
            self.apps.remove(&r);
        }
        let known = Values::read(&*self.cfg.sys, SCHEMA).list("application-children");
        self.syncing.set(true);
        for (id, desktop, name, icon) in self.list(&known) {
            let row = combo("", "");
            row.set_use_markup(false);
            row.set_title(&name);
            row.set_model(Some(&gtk::StringList::new(&SHOWN)));
            let image = gtk::Image::builder().pixel_size(32).build();
            match icon {
                Some(i) => image.set_from_gicon(&i),
                None => image.set_icon_name(Some("application-x-executable-symbolic")),
            }
            row.add_prefix(&image);
            let v = if known.contains(&id) { Some(Values::read(&*self.cfg.sys, &path(&id))) } else { None };
            let on = |key| v.as_ref().is_none_or(|v| v.flag(key, true));
            row.set_selected(if !on("enable") { 2 } else { !on("show-banners") as u32 });
            let (me, i) = (self.me.clone(), id.clone());
            row.connect_selected_notify(move |r| {
                if let Some(n) = me.upgrade().filter(|n| !n.syncing.get()) {
                    n.change(&i, &desktop, r.selected());
                }
            });
            self.apps.add(&row);
            self.rows.borrow_mut().push((id, row));
        }
        self.syncing.set(false);
        let none = self.rows.borrow().is_empty();
        self.apps.set_description(none.then_some("Apps are here once they have sent a notification"));
    }
}
