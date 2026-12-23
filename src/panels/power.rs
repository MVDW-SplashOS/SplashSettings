//! Power: the battery, when the screen goes off and the computer to sleep,
//! and the power button. SplashShell does all of it (its src/power.rs and
//! src/input.rs) for as long as somebody is logged in.

use super::keys::{combo, switch, Keys};
use crate::gui::{self, info_row, Config};
use adw::prelude::*;
use gtk::glib::Variant;
use std::rc::Rc;

const POWER: &str = "com.splashos.power";

pub struct Power {
    cfg: Rc<Config>,
    keys: Rc<Keys>,
    pub page: adw::NavigationPage,
    pub battery: adw::PreferencesGroup,
    pub level: adw::ActionRow,
    pub percent: adw::SwitchRow,
    pub blank: adw::ComboRow,
    pub plugged: adw::ComboRow,
    pub on_battery: adw::ComboRow,
    pub button: adw::ComboRow,
}

/// The battery in `upower -i`: "80 %, 2.5 hours left". None: there is none.
pub fn battery(info: &str) -> Option<String> {
    let get = |k: &str| info.lines().find_map(|l| l.trim().strip_prefix(k)?.strip_prefix(':')).map(str::trim);
    if get("present") != Some("yes") {
        return None;
    }
    let percent = get("percentage")?.trim_end_matches('%').to_string();
    let rest = match get("state") {
        Some("charging") => get("time to full").map_or("charging".into(), |t| format!("full in {t}")),
        Some("discharging") => get("time to empty").map_or("in use".into(), |t| format!("{t} left")),
        Some("fully-charged") => "fully charged".into(),
        _ => "not charging".into(),
    };
    Some(format!("{percent} %, {rest}"))
}

impl Power {
    pub fn new(cfg: &Rc<Config>) -> Rc<Power> {
        let keys = Keys::new(cfg);
        let minutes = |all: &[(u32, &'static str)]| -> Vec<(Variant, &'static str)> { all.iter().map(|(m, n)| ((m * 60).to_variant(), *n)).collect() };
        let content = adw::PreferencesPage::new();
        let group = gui::group("Battery", "");
        let level = info_row("Charge", "");
        let percent = switch("Show Percentage", "Next to the battery in the top bar");
        keys.switch(&percent, "org.gnome.desktop.interface", "show-battery-percentage", true);
        group.add(&level);
        group.add(&percent);

        let saving = gui::group("Saving Power", "A film or a game in full screen keeps the computer awake.");
        let blank = combo("Turn Off the Screen", "When nobody uses the computer");
        keys.combo(&blank, "org.gnome.desktop.session", "idle-delay", &minutes(&[(1, "After 1 Minute"), (2, "After 2 Minutes"), (5, "After 5 Minutes"), (10, "After 10 Minutes"), (15, "After 15 Minutes"), (30, "After 30 Minutes"), (0, "Never")]));
        let sleep = [(5, "After 5 Minutes"), (15, "After 15 Minutes"), (30, "After 30 Minutes"), (60, "After 1 Hour"), (120, "After 2 Hours"), (0, "Never")];
        let on_battery = combo("Sleep on Battery", "");
        keys.combo(&on_battery, POWER, "sleep-on-battery", &minutes(&sleep));
        let plugged = combo("Sleep", "");
        keys.combo(&plugged, POWER, "sleep-plugged-in", &minutes(&sleep));
        for r in [&blank, &on_battery, &plugged] {
            saving.add(r);
        }
        let buttons = gui::group("", "");
        let button = combo("Power Button", "What a short press does");
        keys.combo(&button, POWER, "power-button", &[("power-off".to_variant(), "Power Off"), ("suspend".to_variant(), "Sleep"), ("nothing".to_variant(), "Nothing")]);
        buttons.add(&button);
        for g in [&group, &saving, &buttons] {
            content.add(g);
        }
        Rc::new(Power { cfg: cfg.clone(), keys, page: gui::page("Power", &content, None), battery: group, level, percent, blank, plugged, on_battery, button })
    }

    pub fn refresh(&self) {
        self.keys.refresh();
        let now = battery(&self.cfg.sys.run("upower", &["-i", "/org/freedesktop/UPower/devices/DisplayDevice"]).stdout);
        self.battery.set_visible(now.is_some());
        // a computer without a battery is always plugged in
        self.on_battery.set_visible(now.is_some() && self.on_battery.get_visible());
        self.plugged.set_title(if now.is_some() { "Sleep When Plugged In" } else { "Sleep" });
        self.level.set_subtitle(&now.unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn battery() {
        let b = |s: &str| super::battery(s);
        assert_eq!(b("  power supply: yes\n  battery\n    present:   yes\n    state:   discharging\n    time to empty:  2.5 hours\n    percentage:   80%\n").as_deref(), Some("80 %, 2.5 hours left"));
        assert_eq!(b("present: yes\nstate: charging\npercentage: 7%").as_deref(), Some("7 %, charging"));
        assert_eq!(b("present: yes\nstate: fully-charged\npercentage: 100%").as_deref(), Some("100 %, fully charged"));
        assert_eq!(b("  unknown\n    percentage: 0%\n"), None);
    }
}
