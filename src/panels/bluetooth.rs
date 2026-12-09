//! Bluetooth: BlueZ through bluetoothctl's one-shot commands.

use super::clear;
use crate::gui::{self, Config};
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub mac: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
}

/// `bluetoothctl devices [Filter]` → (MAC, name)
pub fn parse_devices(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let rest = l.trim().strip_prefix("Device ")?;
            let (mac, name) = rest.split_once(' ').unwrap_or((rest, ""));
            (mac.len() == 17).then(|| (mac.to_string(), if name.is_empty() { mac.to_string() } else { name.to_string() }))
        })
        .collect()
}

pub struct Bluetooth {
    cfg: Rc<Config>,
    me: Weak<Bluetooth>,
    pub page: adw::NavigationPage,
    pub status: adw::StatusPage,
    pub power: adw::SwitchRow,
    pub mine: adw::PreferencesGroup,
    pub others: adw::PreferencesGroup,
    pub search: gtk::Button,
    pub rows: RefCell<Vec<adw::ActionRow>>,
    pub other_rows: RefCell<Vec<adw::ActionRow>>,
    pub devices: RefCell<Vec<Device>>,
    content: adw::PreferencesPage,
    stack: gtk::Stack,
    syncing: std::cell::Cell<bool>,
}

impl Bluetooth {
    pub fn new(cfg: &Rc<Config>) -> Rc<Bluetooth> {
        let content = adw::PreferencesPage::new();
        let top = gui::group("", "");
        let power = adw::SwitchRow::builder().title("Bluetooth").build();
        top.add(&power);
        let mine = gui::group("Devices", "");
        let others = gui::group("Other Devices", "");
        let search = gtk::Button::with_label("Search");
        search.add_css_class("flat");
        others.set_header_suffix(Some(&search));
        content.add(&top);
        content.add(&mine);
        content.add(&others);
        let status = adw::StatusPage::builder().icon_name("bluetooth-disabled-symbolic").title("No Bluetooth Adapter").description("This computer has no Bluetooth, or it is switched off in the firmware.").build();
        let stack = gtk::Stack::new();
        stack.add_named(&content, Some("devices"));
        stack.add_named(&status, Some("none"));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&stack));
        let page = adw::NavigationPage::new(&view, "Bluetooth");
        let b = Rc::new_cyclic(|me| Bluetooth {
            cfg: cfg.clone(),
            me: me.clone(),
            page,
            status,
            power,
            mine,
            others,
            search,
            rows: RefCell::new(Vec::new()),
            other_rows: RefCell::new(Vec::new()),
            devices: RefCell::new(Vec::new()),
            content,
            stack,
            syncing: Default::default(),
        });
        let me = b.me.clone();
        b.power.connect_active_notify(move |s| {
            let Some(b) = me.upgrade() else { return };
            if !b.syncing.get() {
                b.cfg.sys.run("bluetoothctl", &["power", if s.is_active() { "on" } else { "off" }]);
                b.refresh();
            }
        });
        let me = b.me.clone();
        b.search.connect_clicked(move |s| {
            let Some(b) = me.upgrade() else { return };
            s.set_sensitive(false);
            s.set_label("Searching…");
            let (me, s) = (b.me.clone(), s.clone());
            b.cfg.spawn(&["bluetoothctl", "--timeout", "8", "scan", "on"], move |_| {
                s.set_sensitive(true);
                s.set_label("Search");
                if let Some(b) = me.upgrade() {
                    b.refresh();
                }
            });
        });
        b
    }

    pub fn refresh(&self) {
        let sys = &self.cfg.sys;
        // bluetoothctl waits forever for a bluetoothd that is not running
        if !sys.run("busctl", &["--system", "status", "org.bluez"]).ok {
            self.status.set_title("Bluetooth Is Unavailable");
            self.status.set_description(Some("The Bluetooth service is not running."));
            self.stack.set_visible_child_name("none");
            return;
        }
        self.status.set_title("No Bluetooth Adapter");
        self.status.set_description(Some("This computer has no Bluetooth, or it is switched off in the firmware."));
        let show = sys.run("bluetoothctl", &["--timeout", "3", "show"]);
        if !show.ok || !show.stdout.contains("Controller") {
            self.stack.set_visible_child_name("none");
            return;
        }
        self.stack.set_visible_child_name("devices");
        let on = show.stdout.lines().any(|l| l.trim() == "Powered: yes");
        self.syncing.set(true);
        self.power.set_active(on);
        self.syncing.set(false);
        clear(&self.mine, &self.rows);
        clear(&self.others, &self.other_rows);
        self.mine.set_visible(on);
        self.others.set_visible(on);
        if !on {
            self.devices.borrow_mut().clear();
            return;
        }
        let macs = |filter: &str| -> Vec<String> { parse_devices(&sys.run("bluetoothctl", &["devices", filter]).stdout).into_iter().map(|d| d.0).collect() };
        let (paired, connected) = (macs("Paired"), macs("Connected"));
        let devices: Vec<Device> = parse_devices(&sys.run("bluetoothctl", &["devices"]).stdout)
            .into_iter()
            .map(|(mac, name)| Device { paired: paired.contains(&mac), connected: connected.contains(&mac), mac, name })
            .collect();
        for d in &devices {
            let row = adw::ActionRow::builder().title(gtk::glib::markup_escape_text(&d.name).to_string()).build();
            let (label, args): (&str, Vec<&str>) = if d.connected {
                row.set_subtitle("Connected");
                ("Disconnect", vec!["disconnect"])
            } else if d.paired {
                row.set_subtitle("Not connected");
                ("Connect", vec!["connect"])
            } else {
                ("Set Up", vec!["pair", "trust", "connect"])
            };
            let b = gui::button(label, if d.paired { "" } else { "suggested-action" });
            let (me, mac) = (self.me.clone(), d.mac.clone());
            let steps: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            b.connect_clicked(move |b| {
                if let Some(bt) = me.upgrade() {
                    b.set_sensitive(false);
                    bt.steps(mac.clone(), steps.clone());
                }
            });
            row.add_suffix(&b);
            if d.paired {
                let forget = gtk::Button::from_icon_name("user-trash-symbolic");
                forget.add_css_class("flat");
                forget.set_valign(gtk::Align::Center);
                forget.set_tooltip_text(Some("Forget"));
                let (me, mac) = (self.me.clone(), d.mac.clone());
                forget.connect_clicked(move |_| {
                    if let Some(bt) = me.upgrade() {
                        bt.steps(mac.clone(), vec!["remove".into()]);
                    }
                });
                row.add_suffix(&forget);
                self.mine.add(&row);
                self.rows.borrow_mut().push(row);
            } else {
                self.others.add(&row);
                self.other_rows.borrow_mut().push(row);
            }
        }
        self.mine.set_visible(!self.rows.borrow().is_empty());
        self.others.set_description(self.other_rows.borrow().is_empty().then_some("Search to find devices near this computer"));
        *self.devices.borrow_mut() = devices;
    }

    /// `bluetoothctl <step> MAC` for each step in order (stop at a failure).
    fn steps(&self, mac: String, mut steps: Vec<String>) {
        if steps.is_empty() {
            self.refresh();
            return;
        }
        let step = steps.remove(0);
        let me = self.me.clone();
        let argv = ["bluetoothctl".to_string(), step.clone(), mac.clone()];
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        self.cfg.spawn(&argv, move |out| {
            let Some(b) = me.upgrade() else { return };
            if out.ok {
                b.steps(mac, steps);
            } else {
                gui::toast(&b.content, &format!("Bluetooth: “{step}” failed"));
                b.refresh();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices() {
        let t = "Device AA:BB:CC:DD:EE:FF My Headphones\nDevice 11:22:33:44:55:66\nController 00:00 x\nDevice short name\n";
        assert_eq!(
            parse_devices(t),
            [("AA:BB:CC:DD:EE:FF".to_string(), "My Headphones".to_string()), ("11:22:33:44:55:66".to_string(), "11:22:33:44:55:66".to_string())]
        );
    }
}
