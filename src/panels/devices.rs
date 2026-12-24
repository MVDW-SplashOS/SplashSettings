//! Devices: what is in and on the computer, first what does not work, then by
//! kind, each with a switch (crate::devices). A row opens the details, with
//! the driver (crate::drivers): another one, where there is a choice, or
//! starting it again. The root helper `splash-devices` does all that, through
//! pkexec.

use crate::devices::{Category, Devices as Model};
use super::extra::ExtraDrivers;
use crate::drivers::{Driven, Problem, AUTOMATIC, SERVICES};
use crate::gui::{self, Config};
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// How often the page looks whether something was plugged in, in seconds.
const LOOK: u32 = 2;

/// The helper failed without a word.
const UNCHANGED: &str = "The driver was not changed";
const ATTENTION: &str = "Needs Attention";

pub struct Row {
    pub driven: Driven,
    /// the title of its group
    section: &'static str,
    pub row: adw::ActionRow,
    pub switch: gtk::Switch,
    /// something is wrong
    sign: gtk::Image,
}

/// The dialog of one device.
pub struct Details {
    pub key: String,
    pub dialog: adw::Dialog,
    toasts: adw::ToastOverlay,
    pub status: adw::ActionRow,
    pub choice: adw::ComboRow,
    /// the modules in `choice`, after "Automatic"
    pub modules: Vec<String>,
    pub restart: adw::ActionRow,
    pub technical: adw::PreferencesGroup,
    /// the choice is being set from the system, not by the user
    syncing: Cell<bool>,
}

pub struct Devices {
    cfg: Rc<Config>,
    me: Weak<Devices>,
    pub page: adw::NavigationPage,
    content: adw::PreferencesPage,
    pub summary: adw::ActionRow,
    pub extra: Rc<ExtraDrivers>,
    sign: gtk::Image,
    pub groups: RefCell<Vec<adw::PreferencesGroup>>,
    pub rows: RefCell<Vec<Row>>,
    pub details: RefCell<Option<Rc<Details>>>,
    pub confirm: RefCell<Option<adw::AlertDialog>>,
    /// the helper is at work: everything waits
    busy: Cell<bool>,
    /// the view the rows are for
    advanced: Cell<bool>,
    /// the switches are being set from the system, not by the user
    syncing: Cell<bool>,
    /// names of what is plugged in, to notice a change
    plugged: RefCell<Vec<String>>,
}

/// In one line, for everybody.
fn words(p: &Problem) -> String {
    match p {
        Problem::NoDriver => "SplashOS has no driver for it".into(),
        Problem::NotStarted => "The driver did not start".into(),
        Problem::Firmware(_) => "SplashOS does not have the firmware it needs".into(),
        Problem::NotTheChosen(m) => format!("{m} did not start; another driver took over"),
    }
}

impl Devices {
    pub fn new(cfg: &Rc<Config>) -> Rc<Devices> {
        let content = adw::PreferencesPage::new();
        let summary = adw::ActionRow::new();
        let sign = gtk::Image::new();
        summary.add_prefix(&sign);
        let first = gui::group("", "");
        first.add(&summary);
        content.add(&first);
        let extra = ExtraDrivers::new(cfg);
        content.add(&extra.group);
        let page = gui::page("Devices", &content, None);
        let d = Rc::new_cyclic(|me| Devices {
            cfg: cfg.clone(),
            me: me.clone(),
            page,
            content,
            summary,
            extra,
            sign,
            groups: RefCell::default(),
            rows: RefCell::default(),
            details: RefCell::default(),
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
                "Devices that are off are not used by the system or any app, also after a restart. Drivers are part of SplashOS and are updated with it."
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
            if d.page.is_mapped() {
                d.extra.look();
            }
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

    fn model(&self) -> Model<'_> {
        Model::new(&*self.cfg.sys, &self.cfg.root)
    }

    pub fn refresh(&self) {
        *self.plugged.borrow_mut() = self.plugged();
        self.extra.refresh();
        let advanced = self.cfg.advanced.on();
        // simple: what everybody knows, and what is off, to get it back.
        // Mainboards are full of parts without a driver that nobody misses
        let shown = |d: &Driven| {
            let (known, vital) = (d.device.plain.is_some(), matches!(d.device.category, Category::Display | Category::Storage));
            advanced || !d.device.enabled || (known && d.device.locked.is_none()) || (d.problem.is_some() && (known || vital))
        };
        let mut devices: Vec<Driven> = self.model().driven().into_iter().filter(shown).collect();
        if !advanced {
            devices.sort_by_key(|d| (d.device.category, self.words(d).0.to_lowercase()));
        }
        // what is wrong comes first; both sorts keep the order otherwise
        devices.sort_by_key(|d| d.problem.is_none());
        let wrong = devices.iter().filter(|d| d.problem.is_some()).count();
        self.summarize(&devices, wrong);
        // simple: one short list
        let section = |d: &Driven| match () {
            _ if d.problem.is_some() => ATTENTION,
            _ if advanced => d.device.category.title(),
            _ if wrong > 0 => "Other Devices",
            _ => "",
        };

        // the same devices: keep the rows (and the keyboard focus)
        let same = {
            let rows = self.rows.borrow();
            self.advanced.get() == advanced && rows.len() == devices.len() && rows.iter().zip(&devices).all(|(r, d)| r.driven.device.key == d.device.key && r.section == section(d))
        };
        if !same {
            self.advanced.set(advanced);
            for g in self.groups.borrow_mut().drain(..) {
                self.content.remove(&g);
            }
            self.rows.borrow_mut().clear();
            for of_it in devices.chunk_by(|a, b| section(a) == section(b)) {
                let title = section(&of_it[0]);
                let group = gui::group(title, "");
                for d in of_it {
                    let row = self.row(d, title);
                    group.add(&row.row);
                    self.rows.borrow_mut().push(row);
                }
                self.content.add(&group);
                self.groups.borrow_mut().push(group);
            }
        }
        for (r, d) in self.rows.borrow_mut().iter_mut().zip(devices) {
            r.driven = d;
            self.show(r);
        }
        let open = self.details.borrow().clone();
        if let Some(open) = open {
            self.show_details(&open);
        }
    }

    fn summarize(&self, devices: &[Driven], wrong: usize) {
        self.sign.set_icon_name(Some(if wrong == 0 { "emblem-ok-symbolic" } else { "dialog-warning-symbolic" }));
        self.sign.set_css_classes(&[if wrong == 0 { "success" } else { "warning" }]);
        self.summary.set_title(&match wrong {
            0 => "All devices have their driver".to_string(),
            1 => "One device needs attention".to_string(),
            n => format!("{n} devices need attention"),
        });
        let lacks = devices.iter().any(|d| matches!(d.problem, Some(Problem::NoDriver | Problem::Firmware(_))));
        let offered = devices.iter().any(|d| d.problem.is_some() && self.extra.offered(&d.device.ids));
        self.summary.set_subtitle(if offered { "A driver can be installed" } else if lacks { "A newer version of SplashOS may have what is missing" } else { "" });
    }

    fn row(&self, d: &Driven, section: &'static str) -> Row {
        let row = adw::ActionRow::builder().activatable(true).use_markup(false).title_lines(1).build();
        row.add_prefix(&gtk::Image::from_icon_name(d.device.category.icon()));
        let sign = gtk::Image::from_icon_name("dialog-warning-symbolic");
        sign.add_css_class("warning");
        row.add_suffix(&sign);
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        switch.update_property(&[gtk::accessible::Property::Label(&format!("Use {}", self.words(d).0))]);
        row.add_suffix(&switch);
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let (me, key) = (self.me.clone(), d.device.key.clone());
        row.connect_activated(move |_| {
            if let Some(d) = me.upgrade() {
                d.open(&key);
            }
        });
        // state-set: the switch moves, the state follows when it is done
        let (me, key) = (self.me.clone(), d.device.key.clone());
        switch.connect_state_set(move |s, on| {
            if let Some(d) = me.upgrade().filter(|d| !d.syncing.get() && on != s.state()) {
                d.ask(&key, on);
            }
            glib::Propagation::Stop
        });
        Row { driven: d.clone(), section, row, switch, sign }
    }

    /// Name and explanation, as the view has them.
    fn words(&self, d: &Driven) -> (String, String) {
        let d = &d.device;
        d.plain.clone().filter(|_| !self.cfg.advanced.on()).unwrap_or_else(|| (d.name.clone(), d.maker.clone()))
    }

    fn show(&self, r: &Row) {
        let d = &r.driven.device;
        let (name, about) = self.words(&r.driven);
        r.row.set_title(&name);
        r.row.set_subtitle(&match (&r.driven.problem, &d.locked) {
            _ if !d.enabled => "Off".to_string(),
            (Some(_), _) if self.extra.offered(&d.ids) => "Needs an additional driver".to_string(),
            (Some(p), _) => words(p),
            (_, Some(why)) => format!("Cannot be switched off: {}{}", why[..1].to_lowercase(), &why[1..]),
            _ if self.cfg.advanced.on() => {
                let chosen = if r.driven.chosen.is_some() { "chosen by you" } else { "" };
                [about.as_str(), r.driven.module.as_str(), chosen].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
            }
            _ => about,
        });
        r.sign.set_visible(r.driven.problem.is_some());
        self.syncing.set(true);
        r.switch.set_state(d.enabled);
        r.switch.set_active(d.enabled);
        self.syncing.set(false);
        r.switch.set_sensitive(!self.busy.get() && (d.locked.is_none() || !d.enabled));
    }

    fn device(&self, key: &str) -> Option<Driven> {
        self.rows.borrow().iter().map(|r| &r.driven).find(|d| d.device.key == key).cloned()
    }

    /// Without a keyboard or mouse there may be no way back.
    fn ask(&self, key: &str, on: bool) {
        let Some(device) = self.device(key).filter(|d| !on && d.device.category == Category::Input) else {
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
        self.change(&[if on { "enable" } else { "disable" }, key], "The device was not changed");
    }

    /// Run the root helper; `failed` is for when it does not say why.
    fn change(&self, args: &[&str], failed: &'static str) {
        self.busy.set(true);
        for r in self.rows.borrow().iter() {
            r.switch.set_sensitive(false);
        }
        if let Some(t) = self.details.borrow().as_ref() {
            t.choice.set_sensitive(false);
            t.restart.set_sensitive(false);
        }
        let argv: Vec<&str> = self.cfg.devices.iter().map(String::as_str).chain(args.iter().copied()).collect();
        let me = self.me.clone();
        self.cfg.spawn(&argv, move |out| {
            let Some(d) = me.upgrade() else { return };
            d.busy.set(false);
            let why = out.stderr.trim().lines().last().filter(|l| !l.is_empty()).unwrap_or(failed);
            match d.details.borrow().as_ref() {
                Some(t) => t.toasts.add_toast(adw::Toast::new(&glib::markup_escape_text(if out.ok { "Done" } else { why }))),
                None if !out.ok => gui::toast(&d.page, why),
                None => {}
            }
            // the system's word, also when the change was refused
            d.refresh();
        });
    }

    // ---- one device --------------------------------------------------------

    pub fn open(&self, key: &str) {
        let Some(d) = self.device(key) else { return };
        let modules: Vec<String> = d.fits.clone();
        let label = |m: &String| {
            let about = self.model().about(m).description;
            if about.is_empty() { m.clone() } else { format!("{about} ({m})") }
        };
        let labels: Vec<String> = std::iter::once("Automatic".to_string()).chain(modules.iter().map(label)).collect();
        let choice = adw::ComboRow::builder().title("Driver").model(&gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>())).build();
        let status = gui::info_row("Status", "");
        status.set_use_markup(false);
        let restart = adw::ActionRow::builder().title("Restart Driver").subtitle("Can help when the device has stopped working").activatable(true).build();
        restart.add_suffix(&gtk::Image::from_icon_name("view-refresh-symbolic"));
        let first = gui::group("", "");
        first.add(&status);
        first.add(&choice);
        let second = gui::group("", "");
        second.add(&restart);
        let technical = gui::group("Technical Details", "");
        let about = self.model().about(&d.module);
        let files = if let Some(Problem::Firmware(f)) = &d.problem { f.join("\n") } else { String::new() };
        let service = SERVICES.iter().find(|s| s.0 == d.module).map(|s| s.2);
        let part = if d.module.is_empty() { "" } else if let Some(s) = service { s } else if about.builtin { "In the kernel" } else { "Kernel module" };
        let details = [
            ("Manufacturer", d.device.maker.as_str()),
            ("Kind", d.device.category.title()),
            ("Connection", &d.device.location),
            ("Hardware ID", &d.device.ids),
            ("Driver", &d.module),
            ("Driver Description", &about.description),
            ("Driver Version", &about.version),
            ("Driver License", &about.license),
            ("Driver Type", part),
            ("Missing Firmware", &files),
        ];
        for (title, value) in details {
            if !value.is_empty() {
                let row = gui::info_row(title, "");
                row.set_use_markup(false);
                row.set_subtitle(value);
                technical.add(&row);
            }
        }
        self.cfg.advanced.only(&technical);
        let content = adw::PreferencesPage::new();
        for g in [&first, &second, &technical] {
            content.add(g);
        }
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&content));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&toasts));
        let dialog = adw::Dialog::builder().title(self.words(&d).0).child(&view).content_width(480).content_height(if self.cfg.advanced.on() { 560 } else { 320 }).build();
        let details = Rc::new(Details { key: key.into(), dialog: dialog.clone(), toasts, status, choice, modules, restart, technical, syncing: Cell::new(false) });

        let (me, this) = (self.me.clone(), Rc::downgrade(&details));
        details.choice.connect_selected_notify(move |c| {
            let (Some(d), Some(t)) = (me.upgrade(), this.upgrade()) else { return };
            if !t.syncing.get() {
                let module = (c.selected() as usize).checked_sub(1).and_then(|i| t.modules.get(i)).map_or(AUTOMATIC, String::as_str);
                d.change(&["driver", &t.key, module], UNCHANGED);
            }
        });
        let (me, this) = (self.me.clone(), Rc::downgrade(&details));
        details.restart.connect_activated(move |_| {
            if let (Some(d), Some(t)) = (me.upgrade(), this.upgrade()) {
                d.change(&["restart", &t.key], UNCHANGED);
            }
        });
        let me = self.me.clone();
        dialog.connect_closed(move |_| {
            if let Some(d) = me.upgrade() {
                d.details.take();
            }
        });
        *self.details.borrow_mut() = Some(details.clone());
        self.show_details(&details);
        dialog.present(Some(&self.page));
    }

    fn show_details(&self, t: &Details) {
        let rows = self.rows.borrow();
        // unplugged meanwhile
        let Some(d) = rows.iter().map(|r| &r.driven).find(|d| d.device.key == t.key) else {
            t.status.set_subtitle("Not connected");
            t.choice.set_sensitive(false);
            t.restart.set_sensitive(false);
            return;
        };
        t.status.set_subtitle(&match &d.problem {
            Some(p) => words(p),
            None if !d.device.enabled => "Off".into(),
            None => "Works".into(),
        });
        // with one driver there is nothing to choose; USB cannot
        t.choice.set_visible(d.device.key.starts_with("pci:") && (d.fits.len() > 1 || d.chosen.is_some()));
        t.choice.set_subtitle(d.fixed.unwrap_or("Automatic is best, unless the device does not work well"));
        t.syncing.set(true);
        let at = d.chosen.as_ref().and_then(|c| t.modules.iter().position(|m| m == c)).map_or(0, |i| i + 1);
        t.choice.set_selected(at as u32);
        t.syncing.set(false);
        let free = !self.busy.get() && d.fixed.is_none();
        t.choice.set_sensitive(free);
        t.restart.set_visible(!d.device.key.starts_with("input:") && (!d.device.driver.is_empty() || !d.fits.is_empty()));
        t.restart.set_sensitive(free);
    }
}
