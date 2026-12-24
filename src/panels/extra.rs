//! Drivers that can be installed, on the Devices page (see src/extra.rs):
//! for the hardware of this computer only. The root helper `splash-drivers`
//! goes on when the window is closed; how far it is comes from its files.

use crate::extra::{Extras, Offer, State};
use crate::gui::{self, Config};
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub struct Row {
    pub offer: Offer,
    pub row: adw::ActionRow,
    bar: gtk::ProgressBar,
    /// Install, Update, Try Again or Restart
    pub act: gtk::Button,
    pub remove: gtk::Button,
}

pub struct ExtraDrivers {
    cfg: Rc<Config>,
    me: Weak<ExtraDrivers>,
    pub group: adw::PreferencesGroup,
    pub auto: adw::SwitchRow,
    pub rows: RefCell<Vec<Row>>,
    pub confirm: RefCell<Option<adw::AlertDialog>>,
    /// this driver is being changed from here
    busy: RefCell<Option<String>>,
    /// a tick for bars without an end
    tick: Cell<bool>,
}

fn size(bytes: u64) -> String {
    if bytes < 1_000_000 { "less than 1 MB".into() } else { glib::format_size(bytes).to_string() }
}

/// The driver, whatever its version is.
fn the(o: &Offer) -> String {
    format!("the {}", o.driver.title)
}

impl ExtraDrivers {
    pub fn new(cfg: &Rc<Config>) -> Rc<ExtraDrivers> {
        let group = gui::group("Additional Drivers", "Some devices need a driver of their maker, which is not part of SplashOS.");
        let auto = adw::SwitchRow::builder().title("Install Automatically").subtitle("When a device of this computer needs one").build();
        group.add(&auto);
        let d = Rc::new_cyclic(|me| ExtraDrivers { cfg: cfg.clone(), me: me.clone(), group, auto, rows: RefCell::default(), confirm: RefCell::default(), busy: RefCell::default(), tick: Cell::new(false) });
        let me = d.me.clone();
        d.auto.connect_active_notify(move |s| {
            let Some(d) = me.upgrade() else { return };
            match (s.is_active(), Extras::new(&*d.cfg.sys, &d.cfg.root).automatic()) {
                (true, false) => d.ask_automatic(),
                (false, true) => d.change("auto", "off"),
                _ => {}
            }
        });
        d
    }

    /// Is there one to install for this hardware ("10de:2684")?
    pub fn offered(&self, ids: &str) -> bool {
        self.rows.borrow().iter().any(|r| r.offer.installed.is_none() && r.offer.ids.iter().any(|i| i == ids))
    }

    pub fn refresh(&self) {
        let extras = Extras::new(&*self.cfg.sys, &self.cfg.root);
        let mut offers = extras.offers();
        // not while there is a question about it
        if self.confirm.borrow().is_none() && self.busy.borrow().is_none() {
            self.auto.set_active(extras.automatic());
        }
        if let Some(o) = self.busy.borrow().as_ref().and_then(|b| offers.iter_mut().find(|o| o.driver.name == *b)) {
            // the helper has not said anything yet, or is waiting for a password
            if !matches!(o.state, State::Busy(..)) {
                o.state = State::Busy("Please wait…".into(), None);
            }
        }
        let same = self.rows.borrow().iter().map(|r| &r.offer.driver.name).eq(offers.iter().map(|o| &o.driver.name));
        if !same {
            for r in self.rows.borrow_mut().drain(..) {
                self.group.remove(&r.row);
            }
            for o in &offers {
                let row = self.row(o);
                self.group.add(&row.row);
                self.rows.borrow_mut().push(row);
            }
        }
        for (r, o) in self.rows.borrow_mut().iter_mut().zip(offers) {
            r.offer = o;
            self.show(r);
        }
    }

    fn row(&self, o: &Offer) -> Row {
        let row = adw::ActionRow::builder().use_markup(false).title(&o.driver.title).subtitle_lines(4).build();
        let bar = gtk::ProgressBar::builder().valign(gtk::Align::Center).width_request(110).build();
        bar.update_property(&[gtk::accessible::Property::Label(&o.driver.title)]);
        let act = gtk::Button::builder().valign(gtk::Align::Center).build();
        let remove = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Remove").valign(gtk::Align::Center).css_classes(["flat"]).build();
        row.add_suffix(&bar);
        row.add_suffix(&act);
        row.add_suffix(&remove);
        for (button, removing) in [(&act, false), (&remove, true)] {
            let (me, name) = (self.me.clone(), o.driver.name.clone());
            button.connect_clicked(move |_| {
                let Some(d) = me.upgrade() else { return };
                let offer = d.rows.borrow().iter().map(|r| &r.offer).find(|o| o.driver.name == name).cloned();
                match offer {
                    Some(o) if removing => d.ask_remove(&o),
                    Some(o) if o.state == State::Restart => d.restart(),
                    // agreed to the license before
                    Some(o) if o.installed.is_some() => d.change("install", &o.driver.name),
                    Some(o) => d.ask_install(&o),
                    None => {}
                }
            });
        }
        Row { offer: o.clone(), row, bar, act, remove }
    }

    fn show(&self, r: &Row) {
        let o = &r.offer;
        let version = o.installed.as_deref().unwrap_or(&o.driver.version);
        r.row.set_subtitle(&match &o.state {
            State::Offered => o.driver.about.clone(),
            State::Busy(step, _) => step.clone(),
            State::Works if o.update() => format!("Version {} is available, {version} is installed", o.driver.version),
            State::Works => format!("Installed, version {version}"),
            State::Restart if o.installed.is_none() => "Removed. It is used until you restart".into(),
            State::Restart => "Restart the computer to use it".into(),
            State::Failed(why) if o.installed.is_none() => format!("Not installed. {why}"),
            State::Failed(why) => format!("Installed, but not used. {why}"),
        });
        let busy = matches!(o.state, State::Busy(..));
        r.bar.set_visible(busy);
        match o.state {
            State::Busy(_, Some(part)) => r.bar.set_fraction(part),
            State::Busy(..) => r.bar.pulse(),
            _ => {}
        }
        let label = match &o.state {
            _ if o.update() => "Update",
            State::Offered => "Install",
            State::Restart => "Restart",
            State::Failed(_) => "Try Again",
            _ => "",
        };
        r.act.set_label(label);
        r.act.set_visible(!label.is_empty());
        r.act.set_css_classes(if o.state == State::Offered { &["suggested-action"] } else { &[] });
        r.remove.set_visible(o.installed.is_some() && !busy);
        // one at a time
        let free = self.busy.borrow().is_none();
        r.act.set_sensitive(free);
        r.remove.set_sensitive(free);
    }

    /// Now and then while the page is there: true as long as one is busy.
    pub fn look(&self) -> bool {
        self.tick.set(!self.tick.get());
        let busy = self.rows.borrow().iter().any(|r| matches!(r.offer.state, State::Busy(..)));
        // every other time when nothing is going on
        if busy || self.tick.get() {
            self.refresh();
        }
        busy
    }

    fn ask_install(&self, o: &Offer) {
        let d = &o.driver;
        let start = if d.restart { " It is used after a restart." } else { "" };
        let body = format!("This driver comes from {}, not from SplashOS. By installing it you agree to its license.\n\n{} is downloaded, and it is prepared for this computer. That takes a few minutes.{start}", d.maker, size(d.size()));
        let dialog = adw::AlertDialog::new(Some(&format!("Install {}?", the(o))), Some(&body));
        if d.license.1.starts_with("https://") {
            dialog.set_extra_child(Some(&gtk::LinkButton::with_label(&d.license.1, &d.license.0)));
        }
        self.ask(dialog, "Agree and Install", adw::ResponseAppearance::Suggested, "install", &d.name);
    }

    fn ask_automatic(&self) {
        let body = "Drivers for the devices of this computer are then downloaded and installed without a question, now and later.\n\nThey come from the makers of the devices, not from SplashOS, and not all are open source. By switching this on you agree to their licenses.";
        self.ask(adw::AlertDialog::new(Some("Install Drivers Automatically?"), Some(body)), "Agree and Switch On", adw::ResponseAppearance::Suggested, "auto", "on");
    }

    fn ask_remove(&self, o: &Offer) {
        let what = if o.driver.restart { "After a restart the device works with the driver of SplashOS." } else { "The device may not work without it." };
        let dialog = adw::AlertDialog::new(Some(&format!("Remove {}?", the(o))), Some(what));
        self.ask(dialog, "Remove", adw::ResponseAppearance::Destructive, "remove", &o.driver.name);
    }

    fn ask(&self, dialog: adw::AlertDialog, yes: &str, look: adw::ResponseAppearance, verb: &'static str, name: &str) {
        dialog.add_responses(&[("cancel", "Cancel"), ("yes", yes)]);
        dialog.set_response_appearance("yes", look);
        dialog.set_close_response("cancel");
        let (me, name) = (self.me.clone(), name.to_string());
        dialog.connect_response(None, move |_, response| {
            let Some(d) = me.upgrade() else { return };
            let asked = d.confirm.borrow_mut().take().is_some();
            if asked && response == "yes" {
                d.change(verb, &name);
            } else {
                // a switch goes back
                d.refresh();
            }
        });
        *self.confirm.borrow_mut() = Some(dialog.clone());
        dialog.present(Some(&self.group));
    }

    fn change(&self, verb: &'static str, name: &str) {
        if self.busy.borrow().is_some() {
            self.refresh();
            return;
        }
        self.auto.set_sensitive(false);
        *self.busy.borrow_mut() = Some(name.to_string());
        self.refresh();
        let argv: Vec<&str> = self.cfg.drivers.iter().map(String::as_str).chain([verb, name]).collect();
        let me = self.me.clone();
        self.cfg.spawn(&argv, move |out| {
            let Some(d) = me.upgrade() else { return };
            d.busy.borrow_mut().take();
            d.auto.set_sensitive(true);
            if !out.ok {
                let why = out.stderr.trim().lines().last().unwrap_or("").to_string();
                gui::toast(&d.group, if why.is_empty() { "The driver was not changed" } else { &why });
            }
            d.refresh();
        });
    }

    fn restart(&self) {
        let argv: Vec<&str> = self.cfg.reboot.iter().map(String::as_str).collect();
        let me = self.me.clone();
        self.cfg.spawn(&argv, move |out| {
            if let Some(d) = me.upgrade().filter(|_| !out.ok) {
                gui::toast(&d.group, "The computer could not be restarted");
            }
        });
    }
}
