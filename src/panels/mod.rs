//! The panels, in sidebar order, and the headings above them.

pub mod about;
pub mod accessibility;
pub mod accounts;
pub mod calendars;
pub mod computers;
pub mod users;
pub mod apps;
pub mod appearance;
pub mod bluetooth;
pub mod connection;
pub mod datetime;
pub mod defaults;
pub mod devices;
pub mod disks;
pub mod extra;
pub mod finding;
pub mod fingers;
pub mod keyboard;
pub mod keys;
pub mod mouse;
pub mod displays;
pub mod network;
pub mod passwords;
pub mod notifications;
pub mod power;
pub mod privacy;
pub mod registry;
pub mod sound;
pub mod partmap;
pub mod storage;
pub mod updates;

use crate::gui::Config;
use std::any::Any;
use std::rc::Rc;

/// The panel shown first.
pub const DEFAULT: &str = "network";

pub struct Panel {
    /// `network`, ...; `app/<desktop id>` for the settings of an app
    pub id: String,
    pub title: String,
    pub icon: gtk::gio::Icon,
    pub page: adw::NavigationPage,
    /// re-read the system (when the panel is shown)
    pub refresh: Rc<dyn Fn()>,
    /// the panel's own state (tests downcast it)
    pub state: Rc<dyn Any>,
}

impl Panel {
    pub fn get<T: 'static>(&self) -> Rc<T> {
        self.state.clone().downcast::<T>().unwrap_or_else(|_| panic!("panel {} is not a {}", self.id, std::any::type_name::<T>()))
    }
}

fn panel<T: 'static>(id: &'static str, title: &'static str, icon: &'static str, page: adw::NavigationPage, state: Rc<T>, refresh: impl Fn(&T) + 'static) -> Panel {
    let s = state.clone();
    Panel { id: id.into(), title: title.into(), icon: gtk::gio::ThemedIcon::new(icon).into(), page, refresh: Rc::new(move || refresh(&s)), state }
}

/// The panel of settings that are declared.
fn declared(id: String, a: Rc<apps::AppPanel>) -> Panel {
    let s = a.clone();
    Panel { id, title: a.app.name.clone(), icon: a.app.gicon(), page: a.page.clone(), refresh: Rc::new(move || s.refresh()), state: a }
}

/// Only in the sidebar with the advanced settings on.
pub fn is_advanced(id: &str) -> bool {
    id == "registry"
}

/// The heading a panel is under in the sidebar; empty: none, at the top.
pub fn category(id: &str) -> &'static str {
    match id {
        "updates" => "",
        "network" | "bluetooth" => "Connections",
        "displays" | "sound" | "mouse" | "keyboard" | "power" | "disks" | "devices" => "Hardware",
        "appearance" | "desktop" | "notifications" | "accessibility" => "Personalization",
        "accounts" | "privacy" | "search" => "Accounts & Privacy",
        _ if id.starts_with(APP_PREFIX) => "Apps",
        _ => "System",
    }
}

/// The prefix of the panels of apps.
pub const APP_PREFIX: &str = "app/";

pub fn all(cfg: &Rc<Config>, window: &adw::ApplicationWindow) -> Vec<Panel> {
    let net = network::Network::new(cfg, window);
    let bt = bluetooth::Bluetooth::new(cfg);
    let displays = displays::Displays::new(cfg, window);
    let devices = devices::Devices::new(cfg);
    let disks = disks::Disks::new(cfg);
    let snd = sound::Sound::new(cfg);
    let notes = notifications::Notifications::new(cfg);
    let power = power::Power::new(cfg);
    let access = accessibility::Accessibility::new(cfg);
    let defaults = defaults::Defaults::new();
    let mouse = mouse::Mouse::new(cfg);
    let keys = keyboard::Keyboard::new(cfg);
    let look = appearance::Appearance::new(cfg);
    let accounts = accounts::Accounts::new(cfg);
    let time = datetime::DateTime::new(cfg);
    let up = updates::Updates::new(cfg, window);
    let privacy = privacy::Privacy::new(cfg);
    let registry = registry::Registry::new(cfg);
    let about = about::About::new(cfg);
    let mut all = vec![
        panel("updates", "System Update", "software-update-available-symbolic", up.page.clone(), up, updates::Updates::refresh),
        panel("network", "Wi-Fi & Network", "network-wireless-symbolic", net.page.clone(), net, network::Network::refresh),
        panel("bluetooth", "Bluetooth", "bluetooth-active-symbolic", bt.page.clone(), bt, bluetooth::Bluetooth::refresh),
        panel("displays", "Displays", "video-display-symbolic", displays.page.clone(), displays, displays::Displays::refresh),
        panel("sound", "Sound", "audio-volume-high-symbolic", snd.page.clone(), snd, sound::Sound::refresh),
        panel("mouse", "Mouse & Touchpad", "input-mouse-symbolic", mouse.page.clone(), mouse, mouse::Mouse::refresh),
        panel("keyboard", "Keyboard", "input-keyboard-symbolic", keys.page.clone(), keys, keyboard::Keyboard::refresh),
        panel("power", "Power", "battery-good-symbolic", power.page.clone(), power, power::Power::refresh),
        panel("disks", "Storage", "drive-harddisk-symbolic", disks.page.clone(), disks, disks::Disks::refresh),
        panel("devices", "Devices", "preferences-system-devices-symbolic", devices.page.clone(), devices, devices::Devices::refresh),
        panel("appearance", "Appearance", "applications-graphics-symbolic", look.page.clone(), look, appearance::Appearance::refresh),
        panel("notifications", "Notifications", "preferences-system-notifications-symbolic", notes.page.clone(), notes, notifications::Notifications::refresh),
        panel("accessibility", "Accessibility", "preferences-desktop-accessibility-symbolic", access.page.clone(), access, accessibility::Accessibility::refresh),
        panel("accounts", "Accounts", "avatar-default-symbolic", accounts.page.clone(), accounts, accounts::Accounts::refresh),
        panel("privacy", "Privacy", "preferences-system-privacy-symbolic", privacy.page.clone(), privacy, privacy::Privacy::refresh),
        panel("defaults", "Default Apps", "starred-symbolic", defaults.page.clone(), defaults, defaults::Defaults::refresh),
        panel("datetime", "Date & Time", "preferences-system-time-symbolic", time.page.clone(), time, datetime::DateTime::refresh),
        panel("registry", "Registry", "preferences-other-symbolic", registry.page.clone(), registry, registry::Registry::refresh),
        panel("about", "About", "help-about-symbolic", about.page.clone(), about, about::About::refresh),
    ];
    // icons on the desktop: what SplashShell declares
    if let Some(desktop) = apps::desktop(cfg) {
        let after = all.iter().position(|p| p.id == "appearance").map_or(all.len(), |i| i + 1);
        all.insert(after, declared("desktop".into(), desktop));
    }
    if splash_search_client::installed() {
        let finding = finding::Finding::new(cfg);
        let after = all.iter().position(|p| p.id == "privacy").map_or(all.len(), |i| i + 1);
        all.insert(after, panel("search", "Search", "system-search-symbolic", finding.page.clone(), finding, finding::Finding::refresh));
    }
    // then the apps
    all.extend(apps::all(cfg).into_iter().map(|a| declared(format!("{APP_PREFIX}{}", a.app.id), a)));
    all
}

/// Fields of one line of `nmcli -t` output (`:` separated, `\:` and `\\`
/// escaped).
pub fn terse(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => fields.last_mut().expect("one field").push(chars.next().unwrap_or('\\')),
            ':' => fields.push(String::new()),
            c => fields.last_mut().expect("one field").push(c),
        }
    }
    fields
}

/// Remove every row a preferences group got from `rows`.
pub fn clear(group: &adw::PreferencesGroup, rows: &std::cell::RefCell<Vec<adw::ActionRow>>) {
    use adw::prelude::*;
    for r in rows.borrow_mut().drain(..) {
        group.remove(&r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terse_fields() {
        assert_eq!(terse("*:My\\:Net:80:WPA2"), ["*", "My:Net", "80", "WPA2"]);
        assert_eq!(terse("a\\\\b:"), ["a\\b", ""]);
        assert_eq!(terse("trailing\\"), ["trailing\\"]);
        assert_eq!(terse(""), [""]);
    }
}
