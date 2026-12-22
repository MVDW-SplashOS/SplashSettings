//! Devices: what is in and on the computer, by kind, each with a switch
//! (crate::devices). A row opens the details. The root helper
//! `splash-devices` does the switching, through pkexec.

use crate::devices::{Category, Device, Devices as Model};
use crate::gui::{self, Config};
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// How often the page looks whether something was plugged in, in seconds.
const LOOK: u32 = 2;

pub struct Row {
    pub device: Device,
    pub row: adw::ActionRow,
    pub switch: gtk::Switch,
}

pub struct Devices {
    cfg: Rc<Config>,
    me: Weak<Devices>,
    pub page: adw::NavigationPage,
    content: adw::PreferencesPage,
    pub groups: RefCell<Vec<(Option<Category>, adw::PreferencesGroup)>>,
    pub rows: RefCell<Vec<Row>>,
    pub dialog: RefCell<Option<adw::Dialog>>,
    pub confirm: RefCell<Option<adw::AlertDialog>>,
    /// the helper is at work: the switches wait
    busy: Cell<bool>,
    /// the view the rows are for
    advanced: Cell<bool>,
    /// the switches are being set from the system, not by the user
    syncing: Cell<bool>,
    /// names of what is plugged in, to notice a change
    plugged: RefCell<Vec<String>>,
}

impl Devices {
    pub fn new(cfg: &Rc<Config>) -> Rc<Devices> {
        let content = adw::PreferencesPage::new();
        let page = gui::page("Devices", &content, None);
        let d = Rc::new_cyclic(|me| Devices {
            cfg: cfg.clone(),
            me: me.clone(),
            page,
            content,
            groups: RefCell::default(),
            rows: RefCell::default(),
            dialog: RefCell::default(),
            confirm: RefCell::default(),
            busy: Cell::new(false),
            advanced: Cell::new(false),
            syncing: Cell::new(false),
            plugged: RefCell::default(),
        });
        let me = d.me.clone();
        cfg.advanced.follow(move |on| {
            let Some(d) = me.upgrade() else { return };
            d.content.set_description(if on {
                "Devices that are off are not used by the system or any app, also after a restart."
            } else {
                "Switch off what you do not use. The advanced settings show every device."
            });
            if d.page.is_mapped() {
                d.refresh();
            }
        });
        let me = d.me.clone();
        glib::timeout_add_seconds_local(LOOK, move || {
            let Some(d) = me.upgrade() else { return glib::ControlFlow::Break };
            if d.page.is_mapped() && !d.busy.get() && d.plugged() != *d.plugged.borrow() {
                d.refresh();
            }
            glib::ControlFlow::Continue
        });
        d
    }

    fn plugged(&self) -> Vec<String> {
        let names = |dir: &str| std::fs::read_dir(self.cfg.root.join(dir)).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();
        let mut all: Vec<String> = ["sys/bus/usb/devices", "sys/bus/pci/devices"].iter().flat_map(|d| names(d)).collect();
        all.sort();
        all
    }

    pub fn refresh(&self) {
        *self.plugged.borrow_mut() = self.plugged();
        let devices = Model::new(&*self.cfg.sys, &self.cfg.root).scan();
        let advanced = self.cfg.advanced.on();
        // simple: what everybody knows, and what is off, to get it back
        let mut devices: Vec<Device> = devices.into_iter().filter(|d| advanced || !d.enabled || (d.plain.is_some() && d.locked.is_none())).collect();
        if !advanced {
            devices.sort_by_key(|d| (d.category, d.plain.as_ref().map_or(&d.name, |p| &p.0).to_lowercase()));
        }
        // the same devices: keep the rows (and the keyboard focus)
        let same = {
            let rows = self.rows.borrow();
            self.advanced.get() == advanced && rows.len() == devices.len() && rows.iter().zip(&devices).all(|(r, d)| r.device.key == d.key && r.device.category == d.category)
        };
        if !same {
            self.advanced.set(advanced);
            for (_, g) in self.groups.borrow_mut().drain(..) {
                self.content.remove(&g);
            }
            self.rows.borrow_mut().clear();
            // simple: one short list
            let lists: &[Option<Category>] = if advanced { &Category::ALL.map(Some) } else { &[None] };
            for &category in lists {
                let mut of_it = devices.iter().filter(|d| category.is_none_or(|c| d.category == c)).peekable();
                if of_it.peek().is_none() {
                    continue;
                }
                let group = gui::group(category.map(Category::title).unwrap_or(""), "");
                for d in of_it {
                    let row = self.row(d);
                    group.add(&row.row);
                    self.rows.borrow_mut().push(row);
                }
                self.content.add(&group);
                self.groups.borrow_mut().push((category, group));
            }
        }
        for (r, d) in self.rows.borrow_mut().iter_mut().zip(devices) {
            r.device = d;
            self.show(r);
        }
    }

    fn row(&self, d: &Device) -> Row {
        let row = adw::ActionRow::builder().activatable(self.advanced.get()).use_markup(false).title_lines(1).build();
        row.add_prefix(&gtk::Image::from_icon_name(d.category.icon()));
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        switch.update_property(&[gtk::accessible::Property::Label(&format!("Use {}", self.words(d).0))]);
        row.add_suffix(&switch);
        if self.advanced.get() {
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        }
        let (me, key) = (self.me.clone(), d.key.clone());
        row.connect_activated(move |_| {
            if let Some(d) = me.upgrade() {
                d.details(&key);
            }
        });
        // state-set: the switch moves, the state follows when it is done
        let (me, key) = (self.me.clone(), d.key.clone());
        switch.connect_state_set(move |s, on| {
            if let Some(d) = me.upgrade().filter(|d| !d.syncing.get() && on != s.state()) {
                d.ask(&key, on);
            }
            glib::Propagation::Stop
        });
        Row { device: d.clone(), row, switch }
    }

    /// Name and explanation, as the view has them.
    fn words(&self, d: &Device) -> (String, String) {
        d.plain.clone().filter(|_| !self.advanced.get()).unwrap_or_else(|| (d.name.clone(), d.maker.clone()))
    }

    fn show(&self, r: &Row) {
        let d = &r.device;
        let (name, about) = self.words(d);
        r.row.set_title(&name);
        r.row.set_subtitle(&match (&d.locked, d.enabled) {
            (_, false) => "Off".to_string(),
            (Some(why), _) => format!("Cannot be switched off: {}{}", why[..1].to_lowercase(), &why[1..]),
            _ if d.driver.is_empty() && !d.key.starts_with("input:") => (if self.advanced.get() { "No driver for it" } else { "Does not work: SplashOS has no driver for it" }).to_string(),
            _ => about,
        });
        self.syncing.set(true);
        r.switch.set_state(d.enabled);
        r.switch.set_active(d.enabled);
        self.syncing.set(false);
        r.switch.set_sensitive(!self.busy.get() && (d.locked.is_none() || !d.enabled));
    }

    fn device(&self, key: &str) -> Option<Device> {
        self.rows.borrow().iter().find(|r| r.device.key == key).map(|r| r.device.clone())
    }

    /// Without a keyboard or mouse there may be no way back.
    fn ask(&self, key: &str, on: bool) {
        let Some(device) = self.device(key).filter(|d| !on && d.category == Category::Input) else {
            return self.switch(key, on);
        };
        let dialog = adw::AlertDialog::new(Some("Switch Off This Input Device?"), Some(&format!("“{}” will not work until it is switched on again here, with another keyboard or mouse.", self.words(&device).0)));
        dialog.add_responses(&[("cancel", "Cancel"), ("off", "Switch Off")]);
        dialog.set_response_appearance("off", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let (me, key) = (self.me.clone(), key.to_string());
        dialog.connect_response(None, move |_, response| {
            let Some(d) = me.upgrade() else { return };
            if d.confirm.borrow_mut().take().is_none() {
                return;
            }
            if response == "off" {
                d.switch(&key, false);
            } else {
                d.refresh();
            }
        });
        *self.confirm.borrow_mut() = Some(dialog.clone());
        dialog.present(Some(&self.page));
    }

    fn switch(&self, key: &str, on: bool) {
        self.busy.set(true);
        for r in self.rows.borrow().iter() {
            r.switch.set_sensitive(false);
        }
        let argv: Vec<&str> = self.cfg.devices.iter().map(String::as_str).chain([if on { "enable" } else { "disable" }, key]).collect();
        let me = self.me.clone();
        self.cfg.spawn(&argv, move |out| {
            let Some(d) = me.upgrade() else { return };
            d.busy.set(false);
            if !out.ok {
                let why = out.stderr.trim().lines().last().unwrap_or("").to_string();
                gui::toast(&d.page, if why.is_empty() { "The device was not changed" } else { &why });
            }
            // the system's word, also when the change was refused
            d.refresh();
        });
    }

    fn details(&self, key: &str) {
        let Some(d) = self.device(key) else { return };
        let group = gui::group("", "");
        let status = match (d.enabled, d.driver.is_empty()) {
            (false, _) => "Off",
            (_, true) if !d.key.starts_with("input:") => "On, but no driver uses it",
            _ => "On",
        };
        for (title, value) in [("Status", status), ("Manufacturer", &d.maker), ("Kind", d.category.title()), ("Driver", &d.driver), ("Connection", &d.location), ("Hardware ID", &d.ids)] {
            if !value.is_empty() {
                let row = gui::info_row(title, "");
                row.set_use_markup(false);
                row.set_subtitle(value);
                group.add(&row);
            }
        }
        let content = adw::PreferencesPage::new();
        content.add(&group);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&content));
        let dialog = adw::Dialog::builder().title(&d.name).child(&view).content_width(460).follows_content_size(false).content_height(480).build();
        dialog.present(Some(&self.page));
        *self.dialog.borrow_mut() = Some(dialog);
    }
}
