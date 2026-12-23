//! A panel per app that declares settings (see crate::appsettings): the
//! declaration becomes rows, a change goes straight to the app's values
//! file, and a change the app makes itself shows up here while it is open.

use crate::appsettings::{self, App, Declaration, Kind, Setting};
use crate::gui::{self, Config};
use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// A row and the setting it shows.
pub enum Row {
    Switch(adw::SwitchRow),
    Choice(adw::ComboRow, Vec<String>),
    Text(adw::EntryRow),
    Lines(adw::ExpanderRow, gtk::TextView),
    Number(adw::SpinRow),
    Action(adw::ActionRow, gtk::Button),
}

impl Row {
    pub fn widget(&self) -> gtk::Widget {
        match self {
            Row::Switch(r) => r.clone().upcast(),
            Row::Choice(r, _) => r.clone().upcast(),
            Row::Text(r) => r.clone().upcast(),
            Row::Lines(r, _) => r.clone().upcast(),
            Row::Number(r) => r.clone().upcast(),
            Row::Action(r, _) => r.clone().upcast(),
        }
    }
}

pub struct AppPanel {
    pub app: App,
    pub page: adw::NavigationPage,
    prefs: adw::PreferencesPage,
    cfg: Rc<Config>,
    pub declaration: RefCell<Declaration>,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    pub rows: RefCell<Vec<(Setting, Row)>>,
    /// set while rows are filled in from the file (their signals then are
    /// not the user's)
    filling: Cell<bool>,
    monitor: RefCell<Option<gio::FileMonitor>>,
}

impl AppPanel {
    pub fn new(cfg: &Rc<Config>, app: App) -> Rc<AppPanel> {
        let prefs = adw::PreferencesPage::new();
        let page = gui::page(&app.name, &prefs, None);
        let p = Rc::new(AppPanel {
            app,
            page,
            prefs,
            cfg: cfg.clone(),
            declaration: RefCell::default(),
            groups: RefCell::default(),
            rows: RefCell::default(),
            filling: Cell::new(false),
            monitor: RefCell::default(),
        });
        // the app may change its values itself while this panel is open
        let file = gio::File::for_path(&p.app.values);
        if let Ok(m) = file.monitor_file(gio::FileMonitorFlags::WATCH_MOVES, None::<&gio::Cancellable>) {
            let weak = Rc::downgrade(&p);
            m.connect_changed(move |_, _, _, _| {
                if let Some(p) = weak.upgrade() {
                    p.fill();
                }
            });
            *p.monitor.borrow_mut() = Some(m);
        }
        p
    }

    /// Read the declaration again and rebuild the rows (the panel is shown).
    pub fn refresh(self: &Rc<Self>) {
        for g in self.groups.borrow_mut().drain(..) {
            self.prefs.remove(&g);
        }
        self.rows.borrow_mut().clear();
        let declaration = match self.app.load() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("splash-settings: {e}");
                let g = gui::group("", "");
                let row = adw::ActionRow::builder().title(format!("The settings of {} cannot be shown", self.app.name)).subtitle(e).use_markup(false).build();
                g.add(&row);
                self.prefs.add(&g);
                self.groups.borrow_mut().push(g);
                return;
            }
        };
        for problem in &declaration.problems {
            eprintln!("splash-settings: {}: {problem}", self.app.declaration.display());
        }
        for group in &declaration.groups {
            // group titles and descriptions are markup in libadwaita
            let g = gui::group(&glib::markup_escape_text(&group.title), &glib::markup_escape_text(&group.description));
            for s in &group.settings {
                let row = self.row(s);
                g.add(&row.widget());
                self.rows.borrow_mut().push((s.clone(), row));
            }
            self.prefs.add(&g);
            self.groups.borrow_mut().push(g);
        }
        *self.declaration.borrow_mut() = declaration;
        self.fill();
    }

    fn row(self: &Rc<Self>, s: &Setting) -> Row {
        let weak = Rc::downgrade(self);
        let key = s.key.clone();
        // what a change does: write it, then update which rows can be used
        let change = move |v: Value| {
            let Some(p) = weak.upgrade() else { return };
            if p.filling.get() {
                return;
            }
            match appsettings::write_value(&p.app.values, &key, v) {
                Err(e) => gui::toast(&p.page, &format!("Cannot save the setting: {e}")),
                Ok(()) => {
                    let changed = p.declaration.borrow().changed_action.clone();
                    if let Some(action) = changed {
                        // quietly: the app reads the file anyway when it starts
                        let name = p.app.name.clone();
                        (p.cfg.activate)(&p.app, &action, Some(&key), Box::new(move |r| {
                            if let Err(e) = r {
                                eprintln!("splash-settings: {name}: changed_action: {e}");
                            }
                        }));
                    }
                }
            }
            p.fill();
        };
        let row = match &s.kind {
            Kind::Switch => {
                let r = adw::SwitchRow::new();
                r.connect_active_notify(move |r| change(Value::Bool(r.is_active())));
                Row::Switch(r)
            }
            Kind::Choice(choices) => {
                let titles: Vec<&str> = choices.iter().map(|c| c.title.as_str()).collect();
                let r = adw::ComboRow::builder().model(&gtk::StringList::new(&titles)).build();
                let values: Vec<String> = choices.iter().map(|c| c.value.clone()).collect();
                let v = values.clone();
                r.connect_selected_notify(move |r| {
                    if let Some(value) = v.get(r.selected() as usize) {
                        change(Value::String(value.clone()));
                    }
                });
                Row::Choice(r, values)
            }
            Kind::Text => {
                let r = adw::EntryRow::builder().show_apply_button(true).build();
                r.connect_apply(move |r| change(Value::String(r.text().to_string())));
                Row::Text(r)
            }
            Kind::Lines { monospace, placeholder } => lines_row(*monospace, placeholder, change),
            Kind::Password => {
                let r = adw::PasswordEntryRow::builder().show_apply_button(true).build();
                r.connect_apply(move |r| change(Value::String(r.text().to_string())));
                Row::Text(r.upcast())
            }
            Kind::Number { min, max, step, digits } => {
                let r = adw::SpinRow::with_range(*min, *max, *step);
                r.set_digits(*digits);
                let d = *digits;
                r.connect_value_notify(move |r| change(appsettings::json_number(r.value(), d)));
                Row::Number(r)
            }
            Kind::Action { action, target, button, confirm, destructive } => {
                let r = adw::ActionRow::new();
                let b = gui::button(button, if *destructive { "destructive-action" } else { "" });
                r.add_suffix(&b);
                let (weak, action, target, confirm) = (Rc::downgrade(self), action.clone(), target.clone(), confirm.clone());
                let title = s.title.clone();
                b.connect_clicked(move |b| {
                    let Some(p) = weak.upgrade() else { return };
                    match &confirm {
                        None => p.activate(&action, target.as_deref()),
                        Some(question) => p.confirm(b, &title, question, &action, target.as_deref()),
                    }
                });
                Row::Action(r, b)
            }
        };
        // texts from the app are never markup
        let w = row.widget().downcast::<adw::PreferencesRow>().expect("a preferences row");
        w.set_use_markup(false);
        w.set_title(&s.title);
        if let Ok(a) = w.clone().downcast::<adw::ActionRow>() {
            if !s.subtitle.is_empty() {
                a.set_subtitle(&s.subtitle);
            }
        } else if let Ok(e) = w.clone().downcast::<adw::ExpanderRow>() {
            e.set_subtitle(&s.subtitle);
        } else if !s.subtitle.is_empty() {
            // an entry row has no subtitle
            w.set_tooltip_text(Some(&s.subtitle));
        }
        row
    }

    /// Put the values from the file into the rows.
    pub fn fill(&self) {
        let values = appsettings::read_values(&self.app.values);
        let d = self.declaration.borrow();
        self.filling.set(true);
        for (s, row) in self.rows.borrow().iter() {
            let v = d.value(&s.key, &values);
            match row {
                Row::Switch(r) => r.set_active(v.as_bool().unwrap_or(false)),
                Row::Choice(r, vs) => {
                    let i = vs.iter().position(|x| Some(x.as_str()) == v.as_str()).unwrap_or(0);
                    r.set_selected(i as u32);
                }
                // not while the user is typing in it
                Row::Text(r) => {
                    let text = v.as_str().unwrap_or("");
                    if r.text() != text && !r.has_focus() && !r.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
                        r.set_text(text);
                    }
                }
                Row::Lines(_, view) => {
                    let text = v.as_str().unwrap_or("");
                    let buffer = view.buffer();
                    let now = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
                    if now != text && !view.has_focus() {
                        buffer.set_text(text);
                    }
                }
                Row::Number(r) => r.set_value(v.as_f64().unwrap_or(0.0)),
                Row::Action(..) => {}
            }
            row.widget().set_sensitive(d.enabled(s, &values));
        }
        self.filling.set(false);
    }

    /// Ask before an action (the declaration's "confirm").
    fn confirm(self: &Rc<Self>, parent: &gtk::Button, title: &str, question: &str, action: &str, target: Option<&str>) {
        let dialog = adw::AlertDialog::new(Some(title), Some(question));
        // the declaration's texts are not markup
        dialog.set_body_use_markup(false);
        dialog.add_responses(&[("cancel", "Cancel"), ("go", title)]);
        dialog.set_response_appearance("go", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let (weak, action, target) = (Rc::downgrade(self), action.to_string(), target.map(String::from));
        dialog.connect_response(None, move |_, r| {
            if let (Some(p), "go") = (weak.upgrade(), r) {
                p.activate(&action, target.as_deref());
            }
        });
        dialog.present(Some(parent));
    }

    /// Activate an action of the app (starting it if it is D-Bus activatable).
    pub fn activate(&self, action: &str, target: Option<&str>) {
        let page = self.page.downgrade();
        let name = self.app.name.clone();
        (self.cfg.activate)(
            &self.app,
            action,
            target,
            Box::new(move |result| {
                if let (Err(e), Some(page)) = (result, page.upgrade()) {
                    eprintln!("splash-settings: action {name}: {e}");
                    gui::toast(&page, &format!("{name} did not respond"));
                }
            }),
        );
    }
}

/// Runs an action of an app: app, action, target, then the result.
pub type Activate = Rc<dyn Fn(&App, &str, Option<&str>, Box<dyn FnOnce(Result<(), String>)>)>;

/// org.freedesktop.Application.ActivateAction on the session bus: what a
/// GApplication offers, and what SplashShell's widgets use too.
pub fn real_activate() -> Activate {
    Rc::new(|app: &App, action: &str, target: Option<&str>, done: Box<dyn FnOnce(Result<(), String>)>| {
        let (bus, path, action) = (app.bus_name.clone(), app.object_path(), action.to_string());
        let params: Vec<glib::Variant> = target.map(|t| t.to_variant()).into_iter().collect();
        gio::bus_get(gio::BusType::Session, None::<&gio::Cancellable>, move |conn| {
            let conn = match conn {
                Ok(c) => c,
                Err(e) => return done(Err(e.to_string())),
            };
            let platform: std::collections::HashMap<String, glib::Variant> = Default::default();
            let args = (action, params, platform).to_variant();
            conn.call(
                Some(&bus),
                &path,
                "org.freedesktop.Application",
                "ActivateAction",
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                25_000,
                None::<&gio::Cancellable>,
                move |r| done(r.map(|_| ()).map_err(|e| e.message().to_string())),
            );
        });
    })
}

/// The panel of the desktop: SplashShell declares it (its data/settings/).
pub fn desktop(cfg: &Rc<Config>) -> Option<Rc<AppPanel>> {
    let dirs = appsettings::Dirs::from_sys(&*cfg.sys);
    appsettings::part("com.splashos.Shell", "Desktop", "user-desktop-symbolic", &dirs).map(|app| AppPanel::new(cfg, app))
}

/// A panel for every app that declares settings, by name.
pub fn all(cfg: &Rc<Config>) -> Vec<Rc<AppPanel>> {
    appsettings::discover(&appsettings::Dirs::from_sys(&*cfg.sys)).into_iter().map(|app| AppPanel::new(cfg, app)).collect()
}

/// A "lines" setting: an expander row with a text box, saved a moment
/// after the typing stops (and when the box loses focus).
fn lines_row(monospace: bool, placeholder: &str, change: impl Fn(Value) + 'static) -> Row {
    let row = adw::ExpanderRow::new();
    let view = gtk::TextView::builder()
        .monospace(monospace)
        .wrap_mode(if monospace { gtk::WrapMode::None } else { gtk::WrapMode::WordChar })
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .accepts_tab(false)
        .build();
    view.add_css_class("card");
    let scrolled = gtk::ScrolledWindow::builder().child(&view).min_content_height(180).max_content_height(400).propagate_natural_height(true).build();
    let hint = gtk::Label::builder().label(placeholder).wrap(true).xalign(0.0).css_classes(["dim-label", "caption"]).visible(!placeholder.is_empty()).build();
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_top(10).margin_bottom(10).margin_start(10).margin_end(10).build();
    content.append(&scrolled);
    content.append(&hint);
    let inner = gtk::ListBoxRow::builder().child(&content).activatable(false).selectable(false).build();
    row.add_row(&inner);

    let change = std::rc::Rc::new(change);
    let pending: std::rc::Rc<std::cell::RefCell<Option<glib::SourceId>>> = Default::default();
    let save = {
        let (change, pending) = (change.clone(), pending.clone());
        move |buffer: &gtk::TextBuffer| {
            if let Some(id) = pending.borrow_mut().take() {
                id.remove();
            }
            let mut text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string();
            if text.len() > appsettings::MAX_LINES_BYTES {
                let mut end = appsettings::MAX_LINES_BYTES;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
            }
            change(Value::String(text));
        }
    };
    let save = std::rc::Rc::new(save);
    let (s, p) = (save.clone(), pending.clone());
    view.buffer().connect_changed(move |buffer| {
        if let Some(id) = p.borrow_mut().take() {
            id.remove();
        }
        let (s, b, p2) = (s.clone(), buffer.clone(), p.clone());
        *p.borrow_mut() = Some(glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
            p2.borrow_mut().take();
            s(&b);
        }));
    });
    let focus = gtk::EventControllerFocus::new();
    let (s, p, v) = (save, pending, view.downgrade());
    focus.connect_leave(move |_| {
        if p.borrow().is_some() {
            if let Some(v) = v.upgrade() {
                s(&v.buffer());
            }
        }
    });
    view.add_controller(focus);
    Row::Lines(row, view)
}
