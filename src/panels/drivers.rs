//! Drivers: what makes each device work, first what does not
//! (crate::drivers). A row opens a dialog to choose another driver, where
//! there is one, or to start it again; the root helper `splash-devices` does
//! that, through pkexec.

use crate::devices::{Category, Devices as Model};
use crate::drivers::{Driven, Problem, AUTOMATIC};
use crate::gui::{self, Config};
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub struct Row {
    pub driven: Driven,
    pub row: adw::ActionRow,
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

pub struct Drivers {
    cfg: Rc<Config>,
    me: Weak<Drivers>,
    pub page: adw::NavigationPage,
    content: adw::PreferencesPage,
    pub summary: adw::ActionRow,
    sign: gtk::Image,
    pub groups: RefCell<Vec<adw::PreferencesGroup>>,
    pub rows: RefCell<Vec<Row>>,
    pub details: RefCell<Option<Rc<Details>>>,
    busy: Cell<bool>,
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

impl Drivers {
    pub fn new(cfg: &Rc<Config>) -> Rc<Drivers> {
        let content = adw::PreferencesPage::new();
        content.set_description("Drivers are part of SplashOS and are updated with it. There is nothing to install.");
        let summary = adw::ActionRow::builder().build();
        let sign = gtk::Image::new();
        summary.add_prefix(&sign);
        let first = gui::group("", "");
        first.add(&summary);
        content.add(&first);
        let page = gui::page("Drivers", &content, None);
        let d = Rc::new_cyclic(|me| Drivers {
            cfg: cfg.clone(),
            me: me.clone(),
            page,
            content,
            summary,
            sign,
            groups: RefCell::default(),
            rows: RefCell::default(),
            details: RefCell::default(),
            busy: Cell::new(false),
        });
        let me = d.me.clone();
        cfg.advanced.follow(move |_| {
            if let Some(d) = me.upgrade().filter(|d| d.page.is_mapped()) {
                d.refresh();
            }
        });
        d
    }

    fn model(&self) -> Model<'_> {
        Model::new(&*self.cfg.sys, &self.cfg.root)
    }

    pub fn refresh(&self) {
        let advanced = self.cfg.advanced.on();
        // simple: what everybody knows. Mainboards are full of parts without
        // a driver that nobody misses
        let known = |d: &Driven| d.device.plain.is_some() || matches!(d.device.category, Category::Display | Category::Storage);
        let all: Vec<Driven> = self.model().driven().into_iter().filter(|d| advanced || known(d)).collect();
        let (wrong, right): (Vec<_>, Vec<_>) = all.into_iter().partition(|d| d.problem.is_some());

        self.sign.set_icon_name(Some(if wrong.is_empty() { "emblem-ok-symbolic" } else { "dialog-warning-symbolic" }));
        self.sign.set_css_classes(&[if wrong.is_empty() { "success" } else { "warning" }]);
        self.summary.set_title(&match wrong.len() {
            0 => "All devices have their driver".to_string(),
            1 => "One device needs attention".to_string(),
            n => format!("{n} devices need attention"),
        });
        let lacks = wrong.iter().any(|d| matches!(d.problem, Some(Problem::NoDriver | Problem::Firmware(_))));
        self.summary.set_subtitle(if lacks { "A newer version of SplashOS may have what is missing" } else { "" });

        for g in self.groups.borrow_mut().drain(..) {
            self.content.remove(&g);
        }
        let mut rows = Vec::new();
        let mut group = |title: &str, of_it: Vec<Driven>| {
            if of_it.is_empty() {
                return;
            }
            let g = gui::group(title, "");
            for d in of_it {
                let row = self.row(&d);
                g.add(&row);
                rows.push(Row { driven: d, row });
            }
            self.content.add(&g);
            self.groups.borrow_mut().push(g);
        };
        group("Needs Attention", wrong);
        if advanced {
            let mut right = right;
            for c in Category::ALL {
                let (of_it, others) = right.into_iter().partition(|d| d.device.category == c);
                right = others;
                group(c.title(), of_it);
            }
        } else {
            group("Devices", right);
        }
        *self.rows.borrow_mut() = rows;
        let open = self.details.borrow().clone();
        if let Some(open) = open {
            self.show(&open);
        }
    }

    fn name(&self, d: &Driven) -> String {
        match &d.device.plain {
            Some((name, _)) if !self.cfg.advanced.on() => name.clone(),
            _ => d.device.name.clone(),
        }
    }

    fn row(&self, d: &Driven) -> adw::ActionRow {
        let advanced = self.cfg.advanced.on();
        let row = adw::ActionRow::builder().title(self.name(d)).activatable(true).use_markup(false).title_lines(1).build();
        row.set_subtitle(&match &d.problem {
            Some(p) => words(p),
            None if !d.device.enabled => "Off".into(),
            None if advanced => [d.module.as_str(), if d.chosen.is_some() { "chosen by you" } else { "" }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
            None => d.device.maker.clone(),
        });
        row.add_prefix(&gtk::Image::from_icon_name(d.device.category.icon()));
        if d.problem.is_some() {
            let sign = gtk::Image::from_icon_name("dialog-warning-symbolic");
            sign.add_css_class("warning");
            row.add_suffix(&sign);
        }
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let (me, key) = (self.me.clone(), d.device.key.clone());
        row.connect_activated(move |_| {
            if let Some(d) = me.upgrade() {
                d.open(&key);
            }
        });
        row
    }

    // ---- one device --------------------------------------------------------

    pub fn open(&self, key: &str) {
        let Some((title, d)) = self.rows.borrow().iter().find(|r| r.driven.device.key == key).map(|r| (self.name(&r.driven), r.driven.clone())) else { return };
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
        let part = if d.module.is_empty() { "" } else if about.builtin { "In the kernel" } else { "Kernel module" };
        for (title, value) in [("Driver", &d.module), ("Description", &about.description), ("Version", &about.version), ("License", &about.license), ("Kind", &part.to_string()), ("Missing Firmware", &files), ("Manufacturer", &d.device.maker), ("Connection", &d.device.location), ("Hardware ID", &d.device.ids)] {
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
        let dialog = adw::Dialog::builder().title(&title).child(&view).content_width(480).content_height(if self.cfg.advanced.on() { 560 } else { 320 }).build();
        let details = Rc::new(Details { key: key.into(), dialog: dialog.clone(), toasts, status, choice, modules, restart, technical, syncing: Cell::new(false) });

        let (me, this) = (self.me.clone(), Rc::downgrade(&details));
        details.choice.connect_selected_notify(move |c| {
            let (Some(d), Some(t)) = (me.upgrade(), this.upgrade()) else { return };
            if !t.syncing.get() {
                let module = (c.selected() as usize).checked_sub(1).and_then(|i| t.modules.get(i)).map_or(AUTOMATIC, String::as_str);
                d.change(&["driver", &t.key, module]);
            }
        });
        let (me, this) = (self.me.clone(), Rc::downgrade(&details));
        details.restart.connect_activated(move |_| {
            if let (Some(d), Some(t)) = (me.upgrade(), this.upgrade()) {
                d.change(&["restart", &t.key]);
            }
        });
        let me = self.me.clone();
        dialog.connect_closed(move |_| {
            if let Some(d) = me.upgrade() {
                d.details.take();
            }
        });
        *self.details.borrow_mut() = Some(details.clone());
        self.show(&details);
        dialog.present(Some(&self.page));
    }

    fn show(&self, t: &Details) {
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
        t.restart.set_visible(!d.device.driver.is_empty() || !d.fits.is_empty());
        t.restart.set_sensitive(free);
    }

    fn change(&self, args: &[&str]) {
        self.busy.set(true);
        let open = self.details.borrow().clone();
        if let Some(t) = &open {
            t.choice.set_sensitive(false);
            t.restart.set_sensitive(false);
        }
        let argv: Vec<&str> = self.cfg.devices.iter().map(String::as_str).chain(args.iter().copied()).collect();
        let me = self.me.clone();
        self.cfg.spawn(&argv, move |out| {
            let Some(d) = me.upgrade() else { return };
            d.busy.set(false);
            let text = if out.ok { "Done".to_string() } else { out.stderr.trim().lines().last().filter(|l| !l.is_empty()).unwrap_or("The driver was not changed").to_string() };
            match d.details.borrow().as_ref() {
                Some(t) => t.toasts.add_toast(adw::Toast::new(&glib::markup_escape_text(&text))),
                None => gui::toast(&d.page, &text),
            }
            d.refresh();
        });
    }
}
