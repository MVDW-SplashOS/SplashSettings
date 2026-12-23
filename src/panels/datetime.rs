//! Date & Time: network time and the time zone (systemd-timedated through
//! timedatectl; polkit lets active local administrators change both).

use super::keys::{combo, switch, Keys};
use crate::gui::{self, Config};
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

pub struct DateTime {
    cfg: Rc<Config>,
    keys: Rc<Keys>,
    me: Weak<DateTime>,
    pub page: adw::NavigationPage,
    pub now: adw::ActionRow,
    pub ntp: adw::SwitchRow,
    pub zone: adw::ComboRow,
    pub format: adw::ComboRow,
    pub zones: RefCell<Vec<String>>,
    syncing: std::cell::Cell<bool>,
}

/// "Europe/Amsterdam" → "Amsterdam (Europe)"
pub fn zone_label(zone: &str) -> String {
    match zone.rsplit_once('/') {
        Some((region, city)) => format!("{} ({})", city.replace('_', " "), region.replace('_', " ")),
        None => zone.replace('_', " "),
    }
}

impl DateTime {
    pub fn new(cfg: &Rc<Config>) -> Rc<DateTime> {
        let content = adw::PreferencesPage::new();
        let g = gui::group("", "");
        let now = adw::ActionRow::builder().title("Date & Time").use_markup(false).build();
        now.add_css_class("property");
        let ntp = adw::SwitchRow::builder().title("Automatic Date & Time").use_markup(false).subtitle("Requires an internet connection").build();
        let zone = adw::ComboRow::builder().title("Time Zone").enable_search(true).build();
        zone.set_expression(Some(gtk::PropertyExpression::new(gtk::StringObject::static_type(), None::<gtk::Expression>, "string")));
        g.add(&now);
        g.add(&ntp);
        g.add(&zone);
        content.add(&g);
        let keys = Keys::new(cfg);
        let clock = gui::group("Clock in the Top Bar", "");
        let format = combo("Time Format", "");
        const SCHEMA: &str = "org.gnome.desktop.interface";
        keys.combo(&format, SCHEMA, "clock-format", &[("24h".to_variant(), "24-Hour"), ("12h".to_variant(), "AM / PM")]);
        clock.add(&format);
        for (title, key) in [("Day of the Week", "clock-show-weekday"), ("Date", "clock-show-date"), ("Seconds", "clock-show-seconds")] {
            let r = switch(title, "");
            keys.switch(&r, SCHEMA, key, true);
            clock.add(&r);
        }
        content.add(&clock);
        let page = gui::page("Date & Time", &content, None);
        let d = Rc::new_cyclic(|me| DateTime { cfg: cfg.clone(), keys, me: me.clone(), page, now, ntp, zone, format, zones: RefCell::new(Vec::new()), syncing: Default::default() });
        let me = d.me.clone();
        d.ntp.connect_active_notify(move |s| {
            let Some(d) = me.upgrade() else { return };
            if !d.syncing.get() {
                d.set(&["set-ntp", if s.is_active() { "true" } else { "false" }]);
            }
        });
        let me = d.me.clone();
        d.zone.connect_selected_notify(move |c| {
            let Some(d) = me.upgrade() else { return };
            let z = d.zones.borrow().get(c.selected() as usize).cloned();
            if let (false, Some(z)) = (d.syncing.get(), z) {
                d.set(&["set-timezone", &z]);
            }
        });
        d
    }

    fn set(&self, args: &[&str]) {
        let out = self.cfg.sys.run("timedatectl", args);
        if !out.ok {
            gui::toast(&self.page, "Only administrators can change the date & time settings");
        }
        // not from inside the combo row's own signal
        let me = self.me.clone();
        gtk::glib::idle_add_local_once(move || {
            if let Some(d) = me.upgrade() {
                d.refresh();
            }
        });
    }

    pub fn refresh(&self) {
        self.keys.refresh();
        let sys = &self.cfg.sys;
        let show = sys.run("timedatectl", &["show", "-p", "Timezone", "-p", "NTP", "-p", "TimeUSec"]);
        let get = |k: &str| show.stdout.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("").to_string();
        self.syncing.set(true);
        self.now.set_subtitle(&get("TimeUSec"));
        self.ntp.set_active(get("NTP") == "yes");
        if self.zones.borrow().is_empty() {
            let zones: Vec<String> = sys.run("timedatectl", &["list-timezones"]).stdout.lines().map(String::from).collect();
            let labels: Vec<String> = zones.iter().map(|z| zone_label(z)).collect();
            let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
            self.zone.set_model(Some(&gtk::StringList::new(&labels)));
            *self.zones.borrow_mut() = zones;
        }
        let tz = get("Timezone");
        let i = self.zones.borrow().iter().position(|z| *z == tz);
        self.zone.set_selected(i.map(|i| i as u32).unwrap_or(gtk::INVALID_LIST_POSITION));
        self.zone.set_subtitle(if i.is_none() && !tz.is_empty() { &tz } else { "" });
        self.syncing.set(false);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn labels() {
        assert_eq!(super::zone_label("America/Argentina/Buenos_Aires"), "Buenos Aires (America/Argentina)");
        assert_eq!(super::zone_label("UTC"), "UTC");
    }
}
