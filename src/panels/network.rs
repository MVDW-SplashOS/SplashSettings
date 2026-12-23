//! Wi-Fi & Network: NetworkManager through nmcli (like the shell's quick
//! settings).

use super::connection;
use super::{clear, terse};
use crate::gui::{self, Config};
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

#[derive(Debug, Clone, PartialEq)]
pub struct Ap {
    pub ssid: String,
    pub signal: u32,
    pub secured: bool,
    pub active: bool,
    pub known: bool,
}

/// `nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY device wifi list` + the saved
/// connection names → one entry per network (the strongest), connected
/// first, then by signal.
pub fn parse_aps(list: &str, known: &[String]) -> Vec<Ap> {
    let mut aps: Vec<Ap> = Vec::new();
    for l in list.lines() {
        let f = terse(l);
        let [in_use, ssid, signal, security] = f.as_slice() else { continue };
        if ssid.is_empty() {
            continue;
        }
        let ap = Ap {
            ssid: ssid.clone(),
            signal: signal.parse().unwrap_or(0),
            secured: !security.is_empty() && security != "--",
            active: in_use == "*",
            known: known.contains(ssid),
        };
        match aps.iter_mut().find(|a| a.ssid == ap.ssid) {
            Some(a) => {
                a.active |= ap.active;
                if ap.signal > a.signal {
                    a.signal = ap.signal;
                }
            }
            None => aps.push(ap),
        }
    }
    aps.sort_by(|a, b| b.active.cmp(&a.active).then(b.signal.cmp(&a.signal)).then(a.ssid.cmp(&b.ssid)));
    aps
}

pub fn signal_icon(signal: u32) -> &'static str {
    match signal {
        80.. => "network-wireless-signal-excellent-symbolic",
        55..=79 => "network-wireless-signal-good-symbolic",
        30..=54 => "network-wireless-signal-ok-symbolic",
        5..=29 => "network-wireless-signal-weak-symbolic",
        _ => "network-wireless-signal-none-symbolic",
    }
}

pub struct Network {
    cfg: Rc<Config>,
    window: adw::ApplicationWindow,
    me: Weak<Network>,
    pub page: adw::NavigationPage,
    pub wifi: adw::PreferencesGroup,
    pub wifi_switch: adw::SwitchRow,
    pub rescan: gtk::Button,
    pub ap_rows: RefCell<Vec<adw::ActionRow>>,
    pub aps: RefCell<Vec<Ap>>,
    pub wired: adw::PreferencesGroup,
    pub wired_rows: RefCell<Vec<adw::ActionRow>>,
    /// the open password dialog (tests answer it)
    pub dialog: RefCell<Option<(adw::AlertDialog, gtk::PasswordEntry)>>,
    pub hidden: adw::ActionRow,
    /// the open dialogs for a hidden network and for the details
    pub hidden_dialog: RefCell<Option<(adw::AlertDialog, adw::EntryRow, adw::PasswordEntryRow)>>,
    pub details: RefCell<Option<Rc<connection::Connection>>>,
    syncing: std::cell::Cell<bool>,
}

impl Network {
    pub fn new(cfg: &Rc<Config>, window: &adw::ApplicationWindow) -> Rc<Network> {
        let content = adw::PreferencesPage::new();
        let wifi = gui::group("Wi-Fi", "");
        let wifi_switch = adw::SwitchRow::builder().title("Wi-Fi").build();
        let rescan = gtk::Button::from_icon_name("view-refresh-symbolic");
        rescan.add_css_class("flat");
        rescan.set_tooltip_text(Some("Search for networks"));
        wifi.set_header_suffix(Some(&rescan));
        wifi.add(&wifi_switch);
        let wired = gui::group("Wired", "");
        let hidden = adw::ActionRow::builder().title("Connect to Hidden Network…").activatable(true).build();
        hidden.add_prefix(&gtk::Image::from_icon_name("list-add-symbolic"));
        let more = gui::group("", "");
        more.add(&hidden);
        hidden.bind_property("visible", &more, "visible").sync_create().build();
        content.add(&wifi);
        content.add(&more);
        content.add(&wired);
        let page = gui::page("Wi-Fi & Network", &content, None);
        let n = Rc::new_cyclic(|me| Network {
            cfg: cfg.clone(),
            window: window.clone(),
            me: me.clone(),
            page,
            wifi,
            wifi_switch,
            rescan,
            ap_rows: RefCell::new(Vec::new()),
            aps: RefCell::new(Vec::new()),
            wired,
            wired_rows: RefCell::new(Vec::new()),
            dialog: RefCell::new(None),
            hidden,
            hidden_dialog: RefCell::default(),
            details: RefCell::default(),
            syncing: Default::default(),
        });
        let me = n.me.clone();
        n.wifi_switch.connect_active_notify(move |s| {
            let Some(n) = me.upgrade() else { return };
            if n.syncing.get() {
                return;
            }
            n.cfg.sys.run("nmcli", &["radio", "wifi", if s.is_active() { "on" } else { "off" }]);
            n.refresh();
        });
        let me = n.me.clone();
        n.hidden.connect_activated(move |_| {
            if let Some(n) = me.upgrade() {
                n.connect_hidden();
            }
        });
        let me = n.me.clone();
        n.rescan.connect_clicked(move |b| {
            let Some(n) = me.upgrade() else { return };
            b.set_sensitive(false);
            let me = n.me.clone();
            let b = b.clone();
            n.cfg.spawn(&["nmcli", "device", "wifi", "rescan"], move |_| {
                b.set_sensitive(true);
                if let Some(n) = me.upgrade() {
                    n.refresh();
                }
            });
        });
        n
    }

    pub fn refresh(&self) {
        let sys = &self.cfg.sys;
        let devices = sys.run("nmcli", &["-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "device"]);
        clear(&self.wired, &self.wired_rows);
        clear(&self.wifi, &self.ap_rows);
        self.hidden.set_visible(false);
        if !devices.ok {
            self.wifi.set_visible(true);
            self.wifi.set_description(Some("NetworkManager is not running"));
            self.wifi_switch.set_sensitive(false);
            self.wired.set_visible(false);
            return;
        }
        self.wifi.set_description(None);
        self.wifi_switch.set_sensitive(true);
        let devs: Vec<Vec<String>> = devices.stdout.lines().map(terse).collect();
        for d in devs.iter().filter(|d| d.get(1).map(String::as_str) == Some("ethernet")) {
            let state = d.get(2).map(String::as_str).unwrap_or("");
            let sub = match state {
                "connected" => format!("Connected · {}", d.get(3).map(String::as_str).unwrap_or("")),
                "unavailable" => "Cable unplugged".into(),
                s => s.replace('-', " "),
            };
            let row = adw::ActionRow::builder().title(format!("Ethernet ({})", d[0])).subtitle(sub).build();
            row.add_prefix(&gtk::Image::from_icon_name("network-wired-symbolic"));
            if state == "connected" {
                row.add_suffix(&self.details_button(&d[0], d.get(3).map_or("", String::as_str)));
            }
            self.wired.add(&row);
            self.wired_rows.borrow_mut().push(row);
        }
        self.wired.set_visible(!self.wired_rows.borrow().is_empty());

        let has_wifi = devs.iter().any(|d| d.get(1).map(String::as_str) == Some("wifi"));
        self.wifi.set_visible(has_wifi);
        if !has_wifi {
            return;
        }
        let on = sys.run("nmcli", &["-t", "-f", "WIFI", "general"]).text() == "enabled";
        self.syncing.set(true);
        self.wifi_switch.set_active(on);
        self.syncing.set(false);
        self.rescan.set_visible(on);
        self.hidden.set_visible(on);
        if !on {
            self.aps.borrow_mut().clear();
            return;
        }
        let known: Vec<String> = sys
            .run("nmcli", &["-t", "-f", "NAME,TYPE", "connection", "show"])
            .stdout
            .lines()
            .map(terse)
            .filter(|f| f.get(1).map(String::as_str) == Some("802-11-wireless"))
            .map(|f| f[0].clone())
            .collect();
        let list = sys.run("nmcli", &["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "device", "wifi", "list", "--rescan", "no"]);
        let aps = parse_aps(&list.stdout, &known);
        for ap in &aps {
            let sub = if ap.active {
                "Connected"
            } else if ap.known {
                "Saved"
            } else {
                ""
            };
            let row = adw::ActionRow::builder().title(glib_escape(&ap.ssid)).subtitle(sub).activatable(!ap.active).build();
            row.add_prefix(&gtk::Image::from_icon_name(signal_icon(ap.signal)));
            if ap.secured {
                row.add_suffix(&gtk::Image::from_icon_name("network-wireless-encrypted-symbolic"));
            }
            if ap.active {
                let on = devs.iter().find(|d| d.get(1).is_some_and(|t| t == "wifi") && d.get(2).is_some_and(|s| s == "connected"));
                if let Some(d) = on {
                    row.add_suffix(&self.details_button(&d[0], d.get(3).map_or("", String::as_str)));
                }
                let b = gui::button("Disconnect", "");
                let (me, ssid) = (self.me.clone(), ap.ssid.clone());
                b.connect_clicked(move |_| {
                    if let Some(n) = me.upgrade() {
                        n.run(&["nmcli", "connection", "down", "id", &ssid]);
                    }
                });
                row.add_suffix(&b);
            } else if ap.known {
                let b = gui::button("Forget", "flat");
                let (me, ssid) = (self.me.clone(), ap.ssid.clone());
                b.connect_clicked(move |_| {
                    if let Some(n) = me.upgrade() {
                        n.run(&["nmcli", "connection", "delete", "id", &ssid]);
                    }
                });
                row.add_suffix(&b);
            }
            let (me, ap2) = (self.me.clone(), ap.clone());
            row.connect_activated(move |_| {
                if let Some(n) = me.upgrade() {
                    n.connect(&ap2);
                }
            });
            self.wifi.add(&row);
            self.ap_rows.borrow_mut().push(row);
        }
        *self.aps.borrow_mut() = aps;
    }

    fn details_button(&self, device: &str, name: &str) -> gtk::Button {
        let b = gtk::Button::builder().icon_name("emblem-system-symbolic").tooltip_text("Details").valign(gtk::Align::Center).css_classes(["flat"]).build();
        let (me, device, name) = (self.me.clone(), device.to_string(), name.to_string());
        b.connect_clicked(move |_| {
            let Some(n) = me.upgrade() else { return };
            let me = me.clone();
            let c = connection::show(&n.cfg, &n.page, &device, &name, move |r| {
                let Some(n) = me.upgrade() else { return };
                if let Err(e) = r {
                    let e = e.trim().trim_start_matches("Error: ");
                    gui::toast(&n.page, if e.is_empty() { "The connection could not be changed" } else { e });
                }
                n.refresh();
            });
            n.details.replace(Some(c));
        });
        b
    }

    /// A network that does not say its name.
    fn connect_hidden(&self) {
        let name = adw::EntryRow::builder().title("Network Name").activates_default(true).build();
        let password = adw::PasswordEntryRow::builder().title("Password (empty: none)").activates_default(true).build();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        list.append(&name);
        list.append(&password);
        let d = adw::AlertDialog::new(Some("Connect to Hidden Network"), None);
        d.add_responses(&[("cancel", "Cancel"), ("connect", "Connect")]);
        d.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("connect"));
        d.set_close_response("cancel");
        d.set_response_enabled("connect", false);
        d.set_extra_child(Some(&list));
        let weak = d.downgrade();
        name.connect_changed(move |e| {
            if let Some(d) = weak.upgrade() {
                d.set_response_enabled("connect", !e.text().is_empty());
            }
        });
        let (me, n2, p) = (self.me.clone(), name.clone(), password.clone());
        d.connect_response(None, move |_, r| {
            let Some(n) = me.upgrade() else { return };
            n.hidden_dialog.replace(None);
            if r == "connect" {
                let (name, password) = (n2.text(), p.text());
                let mut argv = vec!["nmcli", "device", "wifi", "connect", name.as_str()];
                if !password.is_empty() {
                    argv.extend(["password", password.as_str()]);
                }
                argv.extend(["hidden", "yes"]);
                n.run(&argv);
            }
        });
        d.present(Some(&self.window));
        self.hidden_dialog.replace(Some((d, name, password)));
    }

    /// Run a (slow) nmcli command, then re-read; failures become a toast.
    fn run(&self, argv: &[&str]) {
        let me = self.me.clone();
        self.cfg.spawn(argv, move |out| {
            let Some(n) = me.upgrade() else { return };
            if !out.ok {
                let msg = out.stderr.trim().trim_start_matches("Error: ").to_string();
                gui::toast(&n.page, if msg.is_empty() { "The network could not be changed" } else { &msg });
            }
            n.refresh();
        });
    }

    pub fn connect(&self, ap: &Ap) {
        if ap.known {
            self.run(&["nmcli", "connection", "up", "id", &ap.ssid]);
        } else if !ap.secured {
            self.run(&["nmcli", "device", "wifi", "connect", &ap.ssid]);
        } else {
            let entry = gtk::PasswordEntry::builder().show_peek_icon(true).activates_default(true).build();
            let d = adw::AlertDialog::new(Some(&format!("Connect to “{}”", ap.ssid)), Some("This network is protected by a password."));
            d.add_responses(&[("cancel", "Cancel"), ("connect", "Connect")]);
            d.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
            d.set_default_response(Some("connect"));
            d.set_close_response("cancel");
            d.set_extra_child(Some(&entry));
            let (me, ssid, e) = (self.me.clone(), ap.ssid.clone(), entry.clone());
            d.connect_response(None, move |_, r| {
                let Some(n) = me.upgrade() else { return };
                n.dialog.replace(None);
                if r == "connect" {
                    n.run(&["nmcli", "device", "wifi", "connect", &ssid, "password", &e.text()]);
                }
            });
            d.present(Some(&self.window));
            self.dialog.replace(Some((d, entry)));
        }
    }
}

/// SSIDs are arbitrary bytes: keep them out of Pango markup.
fn glib_escape(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_points() {
        let list = "*:Home:70:WPA2\n:Home:90:WPA2\n:Cafe:40:\n::99:WPA2\n:Open:40:--\nbad line\n:Work\\:5G:85:WPA3\n";
        let aps = parse_aps(list, &["Work:5G".to_string()]);
        let names: Vec<&str> = aps.iter().map(|a| a.ssid.as_str()).collect();
        assert_eq!(names, ["Home", "Work:5G", "Cafe", "Open"]);
        assert_eq!(aps[0], Ap { ssid: "Home".into(), signal: 90, secured: true, active: true, known: false });
        assert!(aps[1].known && aps[1].secured);
        assert!(!aps[2].secured && !aps[3].secured);
    }

    #[test]
    fn icons() {
        assert_eq!(signal_icon(100), "network-wireless-signal-excellent-symbolic");
        assert_eq!(signal_icon(60), "network-wireless-signal-good-symbolic");
        assert_eq!(signal_icon(40), "network-wireless-signal-ok-symbolic");
        assert_eq!(signal_icon(10), "network-wireless-signal-weak-symbolic");
        assert_eq!(signal_icon(0), "network-wireless-signal-none-symbolic");
    }
}
