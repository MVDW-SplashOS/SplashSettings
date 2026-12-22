//! Displays: how the monitors stand, resolution, scale and so on, like
//! GNOME's, and how big they are. The splash-displays Wayfire plugin does
//! the work (crate::displays is the model, crate::wayfire the connection).
//!
//! Changes gather in a draft until "Apply". What could leave the user
//! without a picture has to be kept within [`CONFIRM_SECONDS`]; the plugin
//! takes it back otherwise, also when Settings is gone.

use crate::displays::{self as model, Mode, Setup};
use crate::gui::{self, Config};
use adw::prelude::*;
use gtk::{gdk, glib};
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub const CONFIRM_SECONDS: u32 = 20;

/// Diagonals monitors and laptops are sold with, in inches.
pub const SIZES: [f64; 25] = [
    11.6, 13.3, 14.0, 15.6, 16.0, 17.3, 19.0, 21.5, 22.0, 23.8, 24.0, 24.5, 25.0, 27.0, 28.0, 29.0, 31.5, 32.0, 34.0, 38.0, 42.0, 43.0, 49.0, 55.0, 65.0,
];

const ORIENTATIONS: [(&str, &str); 4] = [("normal", "Landscape"), ("90", "Portrait Left"), ("270", "Portrait Right"), ("180", "Landscape (Flipped)")];

pub struct Displays {
    cfg: Rc<Config>,
    me: Weak<Displays>,
    window: glib::WeakRef<adw::ApplicationWindow>,
    pub page: adw::NavigationPage,
    pub unavailable: adw::PreferencesGroup,
    pub arrangement: adw::PreferencesGroup,
    pub canvas: gtk::DrawingArea,
    pub several: adw::PreferencesGroup,
    pub mode: adw::ComboRow,
    pub primary: adw::ComboRow,
    pub which: adw::ComboRow,
    pub monitor: adw::PreferencesGroup,
    pub on: adw::SwitchRow,
    pub orientation: adw::ComboRow,
    pub resolution: adw::ComboRow,
    pub rate: adw::ComboRow,
    pub vrr: adw::SwitchRow,
    pub scale: adw::ComboRow,
    pub size: adw::ComboRow,
    pub inches: adw::SpinRow,
    pub between: adw::PreferencesGroup,
    pub same_size: adw::SwitchRow,
    pub natural: adw::SwitchRow,
    pub changes: gtk::Revealer,
    pub apply: gtk::Button,
    pub cancel: gtk::Button,
    pub dialog: RefCell<Option<adw::AlertDialog>>,
    /// what the compositor does, and what the user is putting together
    pub live: RefCell<Setup>,
    pub draft: RefCell<Setup>,
    /// the monitor the rows are about
    pub selected: Cell<usize>,
    /// "Custom" stays chosen while its value is one of [`SIZES`]
    custom: Cell<bool>,
    /// the monitor being dragged, where it is (mm) and the view it began in
    dragging: RefCell<Option<(usize, f64, f64, View)>>,
    syncing: Cell<bool>,
}

fn combo(title: &str) -> adw::ComboRow {
    adw::ComboRow::builder().title(title).build()
}

fn switch(title: &str, subtitle: &str) -> adw::SwitchRow {
    adw::SwitchRow::builder().title(title).subtitle(subtitle).build()
}

fn choices(row: &adw::ComboRow, names: &[String], selected: Option<usize>) {
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    // the popup of an unchanged list stays as it is
    let same = row.model().and_downcast::<gtk::StringList>().is_some_and(|l| l.n_items() as usize == names.len() && names.iter().enumerate().all(|(i, n)| l.string(i as u32).as_deref() == Some(n)));
    if !same {
        row.set_model(Some(&gtk::StringList::new(&names)));
    }
    row.set_selected(selected.map(|i| i as u32).unwrap_or(gtk::INVALID_LIST_POSITION));
}

/// How the arrangement is drawn: millimetres to pixels of the canvas.
#[derive(Clone, Copy)]
struct View {
    scale: f64,
    x: f64,
    y: f64,
}

fn view(setup: &Setup, width: f64, height: f64) -> View {
    let rects: Vec<model::Rect> = setup.enabled().into_iter().map(|i| setup.monitors[i].rect()).collect();
    let min = |f: fn(&model::Rect) -> f64| rects.iter().map(f).fold(f64::INFINITY, f64::min);
    let max = |f: fn(&model::Rect) -> f64| rects.iter().map(f).fold(f64::NEG_INFINITY, f64::max);
    let (x0, y0, x1, y1) = (min(|r| r.x), min(|r| r.y), max(|r| r.x + r.w), max(|r| r.y + r.h));
    // room to drag a monitor around the others
    let scale = (width / ((x1 - x0) * 1.5)).min(height / ((y1 - y0) * 1.7)).max(0.001);
    View { scale, x: width / 2.0 - (x0 + x1) / 2.0 * scale, y: height / 2.0 - (y0 + y1) / 2.0 * scale }
}

impl Displays {
    pub fn new(cfg: &Rc<Config>, window: &adw::ApplicationWindow) -> Rc<Displays> {
        let content = adw::PreferencesPage::new();
        let unavailable = gui::group("", "The desktop does not answer. Monitors can be set up in a SplashOS session.");
        content.add(&unavailable);

        let arrangement = gui::group("Arrangement", "Drag the displays to where they stand on your desk. They are drawn at their real size.");
        let canvas = gtk::DrawingArea::builder().content_height(260).focusable(true).hexpand(true).build();
        canvas.add_css_class("card");
        canvas.update_property(&[gtk::accessible::Property::Label("Arrangement of the displays"), gtk::accessible::Property::Description("The arrow keys move the selected display to a side of its neighbour")]);
        let mode = combo("Displays");
        mode.set_subtitle("Use them as one desktop, or show the same on all");
        let primary = combo("Primary Display");
        primary.set_subtitle("Has the top bar and the Activities overview");
        arrangement.add(&canvas);
        content.add(&arrangement);

        let several = gui::group("", "");
        several.add(&mode);
        several.add(&primary);
        content.add(&several);

        let monitor = gui::group("", "");
        let which = combo("Display");
        let on = switch("Use This Display", "");
        let orientation = combo("Orientation");
        let resolution = combo("Resolution");
        let rate = combo("Refresh Rate");
        let vrr = switch("Variable Refresh Rate", "Smoother games and videos; some displays flicker");
        let scale = combo("Scale");
        let size = combo("Screen Size");
        let inches = adw::SpinRow::with_range(3.0, 200.0, 0.1);
        inches.set_title("Diagonal in Inches");
        inches.set_digits(1);
        monitor.add(&which);
        for r in [on.upcast_ref::<gtk::Widget>(), orientation.upcast_ref(), resolution.upcast_ref(), rate.upcast_ref(), vrr.upcast_ref(), scale.upcast_ref(), size.upcast_ref(), inches.upcast_ref()] {
            monitor.add(r);
        }
        content.add(&monitor);

        let between = gui::group("Between Displays", "These use the screen sizes set above.");
        let same_size = switch("Same Size on Every Display", "Text and windows are as big on one display as on the other");
        let natural = switch("Natural Pointer Movement", "The pointer keeps its height and speed when it moves to another display");
        between.add(&same_size);
        between.add(&natural);
        content.add(&between);

        // "Apply" and "Cancel", below the header bar while there are changes
        let bar = gtk::CenterBox::new();
        bar.set_margin_top(6);
        bar.set_margin_bottom(6);
        bar.set_margin_start(12);
        bar.set_margin_end(12);
        let cancel = gui::button("Cancel", "");
        let apply = gui::button("Apply", "suggested-action");
        bar.set_start_widget(Some(&cancel));
        bar.set_center_widget(Some(&gtk::Label::new(Some("Apply Changes?"))));
        bar.set_end_widget(Some(&apply));
        let changes = gtk::Revealer::builder().child(&bar).build();

        let page = gui::page("Displays", &content, Some(changes.upcast_ref()));
        let d = Rc::new_cyclic(|me| Displays {
            cfg: cfg.clone(),
            me: me.clone(),
            window: window.downgrade(),
            page,
            unavailable,
            arrangement,
            canvas,
            several,
            mode,
            primary,
            which,
            monitor,
            on,
            orientation,
            resolution,
            rate,
            vrr,
            scale,
            size,
            inches,
            between,
            same_size,
            natural,
            changes,
            apply,
            cancel,
            dialog: RefCell::default(),
            live: RefCell::default(),
            draft: RefCell::default(),
            selected: Cell::new(0),
            custom: Cell::new(false),
            dragging: RefCell::default(),
            syncing: Cell::new(false),
        });
        d.connect();
        d
    }

    /// The user changed something: `edit` the draft, then show it.
    fn edit(&self, edit: impl FnOnce(&mut Setup, usize)) {
        if self.syncing.get() || self.draft.borrow().monitors.is_empty() {
            return;
        }
        {
            let mut d = self.draft.borrow_mut();
            edit(&mut d, self.selected.get());
        }
        // replacing a combo's model inside its own notify crashes libadwaita
        let me = self.me.clone();
        glib::idle_add_local_once(move || {
            if let Some(d) = me.upgrade() {
                d.show();
            }
        });
    }

    fn connect(&self) {
        /// `row.connect_*` to an edit of the draft
        macro_rules! on {
            ($row:ident . $signal:ident, |$d:ident, $s:ident, $i:ident, $r:ident| $body:expr) => {
                let me = self.me.clone();
                self.$row.$signal(move |$r| {
                    let Some($d) = me.upgrade() else { return };
                    $d.edit(|$s, $i| $body);
                });
            };
        }
        on!(mode.connect_selected_notify, |d, s, _i, r| s.mirror = r.selected() == 1);
        on!(primary.connect_selected_notify, |d, s, _i, r| if let Some(&m) = s.enabled().get(r.selected() as usize) {
            s.primary = s.monitors[m].connector.clone();
        });
        on!(on.connect_active_notify, |d, s, i, r| {
            s.set_enabled(i, r.is_active());
        });
        on!(orientation.connect_selected_notify, |d, s, i, r| if let Some((t, _)) = ORIENTATIONS.get(r.selected() as usize) {
            s.resize(i, |m| m.transform = t.to_string());
        });
        on!(resolution.connect_selected_notify, |d, s, i, r| {
            let m = &mut s.monitors[i];
            if let Some(&(width, height)) = model::resolutions(m).get(r.selected() as usize) {
                if (width, height) != (m.mode.width, m.mode.height) {
                    // the rate closest to the one it had
                    let refresh = model::rates(m, (width, height)).into_iter().min_by_key(|r| (r - m.mode.refresh).abs()).unwrap_or(0);
                    m.mode = Mode { width, height, refresh };
                    // a scale that leaves no room there
                    if m.scale > 1.0 && (width.min(height) as f64) / m.scale < 480.0 {
                        m.scale = 1.0;
                    }
                    s.match_scales();
                }
            }
        });
        on!(rate.connect_selected_notify, |d, s, i, r| {
            let m = &mut s.monitors[i];
            if let Some(&refresh) = model::rates(m, (m.mode.width, m.mode.height)).get(r.selected() as usize) {
                m.mode.refresh = refresh;
            }
        });
        on!(vrr.connect_active_notify, |d, s, i, r| s.monitors[i].vrr = r.is_active());
        on!(scale.connect_selected_notify, |d, s, i, r| if let Some(&x) = model::scales(&s.monitors[i]).get(r.selected() as usize) {
            s.monitors[i].scale = x;
            s.match_scales();
        });
        on!(size.connect_selected_notify, |d, s, i, r| {
            let n = r.selected() as usize;
            d.custom.set(n == SIZES.len() + 1);
            let inches = match n {
                0 => None,
                n if n <= SIZES.len() => Some(SIZES[n - 1]),
                // start from what it is
                _ => Some((s.monitors[i].diagonal() * 10.0).round() / 10.0),
            };
            s.resize(i, |m| m.inches = inches);
            s.match_scales();
        });
        on!(inches.connect_value_notify, |d, s, i, r| {
            let v = (r.value() * 10.0).round() / 10.0;
            s.resize(i, |m| m.inches = Some(v));
            s.match_scales();
        });
        on!(same_size.connect_active_notify, |d, s, _i, r| {
            s.match_scale = r.is_active();
            if s.match_scale {
                s.match_scales();
            } else {
                // back to what they had, or the nearest usual scale
                let live = d.live.borrow();
                for (m, l) in s.monitors.iter_mut().zip(&live.monitors) {
                    m.scale = if live.match_scale { (m.scale * 4.0).round() / 4.0 } else { l.scale };
                }
            }
        });

        let me = self.me.clone();
        self.cfg.advanced.follow(move |_| {
            if let Some(d) = me.upgrade() {
                d.show();
            }
        });
        let me = self.me.clone();
        self.which.connect_selected_notify(move |r| {
            let Some(d) = me.upgrade() else { return };
            if !d.syncing.get() && (r.selected() as usize) < d.draft.borrow().monitors.len() {
                d.select(r.selected() as usize);
            }
        });
        // takes effect at once: nothing can go wrong with it
        let me = self.me.clone();
        self.natural.connect_active_notify(move |r| {
            let Some(d) = me.upgrade() else { return };
            if !d.syncing.get() {
                (d.cfg.wayfire)("splash-displays/set-natural-pointer", json!({ "enabled": r.is_active() }));
                d.live.borrow_mut().natural_pointer = r.is_active();
                d.draft.borrow_mut().natural_pointer = r.is_active();
            }
        });
        let me = self.me.clone();
        self.apply.connect_clicked(move |_| {
            if let Some(d) = me.upgrade() {
                d.commit();
            }
        });
        let me = self.me.clone();
        self.cancel.connect_clicked(move |_| {
            if let Some(d) = me.upgrade() {
                d.reload();
            }
        });
        self.connect_canvas();
    }

    // ---- the arrangement ----------------------------------------------------

    fn connect_canvas(&self) {
        let me = self.me.clone();
        self.canvas.set_draw_func(move |area, cr, width, height| {
            if let Some(d) = me.upgrade() {
                d.draw(area, cr, width as f64, height as f64);
            }
        });
        // where the drag began: the monitor, its place and the view (which
        // must not follow the monitor while it moves)
        let start: Rc<Cell<Option<(usize, f64, f64, View)>>> = Rc::default();
        let drag = gtk::GestureDrag::new();
        let (me, s) = (self.me.clone(), start.clone());
        drag.connect_drag_begin(move |g, x, y| {
            let Some(d) = me.upgrade() else { return };
            d.canvas.grab_focus();
            let hit = d.monitor_at(x, y);
            s.set(hit.map(|(i, v)| {
                let m = &d.draft.borrow().monitors[i];
                (i, m.x, m.y, v)
            }));
            match hit {
                Some((i, _)) => d.select(i),
                None => {
                    g.set_state(gtk::EventSequenceState::Denied);
                }
            }
        });
        let (me, s) = (self.me.clone(), start.clone());
        drag.connect_drag_update(move |_, dx, dy| {
            if let (Some(d), Some(start)) = (me.upgrade(), s.get()) {
                d.drag(start, dx, dy);
            }
        });
        let me = self.me.clone();
        drag.connect_drag_end(move |_, dx, dy| {
            if let (Some(d), Some(from)) = (me.upgrade(), start.take()) {
                *d.dragging.borrow_mut() = None;
                // a click is not a move
                if dx.hypot(dy) > 3.0 {
                    d.edit(|s, _| {
                        (s.monitors[from.0].x, s.monitors[from.0].y) = (from.1 + dx / from.3.scale, from.2 + dy / from.3.scale);
                        s.snap(from.0);
                    });
                } else {
                    d.canvas.queue_draw();
                }
            }
        });
        self.canvas.add_controller(drag);
        let keys = gtk::EventControllerKey::new();
        let me = self.me.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            let (dx, dy) = match key {
                gdk::Key::Left => (-1, 0),
                gdk::Key::Right => (1, 0),
                gdk::Key::Up => (0, -1),
                gdk::Key::Down => (0, 1),
                _ => return glib::Propagation::Proceed,
            };
            if let Some(d) = me.upgrade() {
                d.edit(|s, i| {
                    if s.monitors[i].enabled {
                        s.place(i, dx, dy);
                    }
                });
            }
            glib::Propagation::Stop
        });
        self.canvas.add_controller(keys);
    }

    fn drag(&self, (i, x, y, view): (usize, f64, f64, View), dx: f64, dy: f64) {
        *self.dragging.borrow_mut() = Some((i, x + dx / view.scale, y + dy / view.scale, view));
        self.canvas.queue_draw();
    }

    fn view(&self) -> View {
        view(&self.draft.borrow(), self.canvas.width() as f64, self.canvas.height() as f64)
    }

    fn monitor_at(&self, x: f64, y: f64) -> Option<(usize, View)> {
        let v = self.view();
        let d = self.draft.borrow();
        let hit = d.enabled().into_iter().find(|&i| d.monitors[i].rect().contains((x - v.x) / v.scale, (y - v.y) / v.scale));
        hit.map(|i| (i, v))
    }

    // GtkStyleContext: the accent colour and Pango text on cairo have no
    // other way without the pangocairo crate
    #[allow(deprecated)]
    fn draw(&self, area: &gtk::DrawingArea, cr: &gtk::cairo::Context, width: f64, height: f64) {
        let draft = self.draft.borrow();
        let dragging = *self.dragging.borrow();
        let v = dragging.map(|(.., v)| v).unwrap_or_else(|| view(&draft, width, height));
        let fg = area.color();
        let style = area.style_context();
        let accent = style.lookup_color("accent_bg_color").unwrap_or(gdk::RGBA::new(0.21, 0.52, 0.89, 1.0));
        let set = |c: gdk::RGBA, alpha: f64| cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, alpha);
        let selected = self.selected.get();
        // the selected one last, on top while it is dragged
        let mut order = draft.enabled();
        order.sort_by_key(|&i| i == selected);
        for i in order {
            let m = &draft.monitors[i];
            let mut r = m.rect();
            if let Some((_, x, y, _)) = dragging.filter(|d| d.0 == i) {
                (r.x, r.y) = (x, y);
            }
            let (x, y, w, h) = (v.x + r.x * v.scale + 1.5, v.y + r.y * v.scale + 1.5, r.w * v.scale - 3.0, r.h * v.scale - 3.0);
            let radius = 6.0_f64.min(w / 2.0).min(h / 2.0).max(0.0);
            use std::f64::consts::{FRAC_PI_2, PI};
            cr.new_sub_path();
            cr.arc(x + w - radius, y + radius, radius, -FRAC_PI_2, 0.0);
            cr.arc(x + w - radius, y + h - radius, radius, 0.0, FRAC_PI_2);
            cr.arc(x + radius, y + h - radius, radius, FRAC_PI_2, PI);
            cr.arc(x + radius, y + radius, radius, PI, 3.0 * FRAC_PI_2);
            cr.close_path();
            if i == selected {
                set(accent, 0.35);
            } else {
                set(fg, 0.12);
            }
            let _ = cr.fill_preserve();
            if i == selected {
                set(accent, 1.0);
            } else {
                set(fg, 0.4);
            }
            cr.set_line_width(if i == selected { 2.0 } else { 1.0 });
            let _ = cr.stroke();
            if m.connector == draft.primary {
                // the top bar
                let _ = cr.save();
                cr.rectangle(x + radius, y + 4.0, (w - 2.0 * radius).max(0.0), 3.0);
                set(fg, 0.7);
                let _ = cr.fill();
                let _ = cr.restore();
            }
            let label = area.create_pango_layout(Some(&format!("{}\n{}", m.name(), model::inches(m.diagonal()))));
            label.set_alignment(gtk::pango::Alignment::Center);
            label.set_width(((w - 8.0).max(1.0) * gtk::pango::SCALE as f64) as i32);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let (_, text_height) = label.pixel_size();
            gtk::render_layout(&style, cr, x + 4.0, y + (h - text_height as f64) / 2.0, &label);
        }
    }

    // ---- showing the draft -----------------------------------------------------

    pub fn select(&self, i: usize) {
        if self.selected.replace(i) != i {
            let me = self.me.clone();
            glib::idle_add_local_once(move || {
                if let Some(d) = me.upgrade() {
                    d.custom.set(false);
                    d.show();
                }
            });
        }
    }

    /// The panel is shown: what the compositor says, unless the user is in
    /// the middle of a change.
    pub fn refresh(&self) {
        if self.dialog.borrow().is_none() && (self.draft.borrow().monitors.is_empty() || !self.changed()) {
            self.reload();
        }
    }

    fn reload(&self) {
        let setup = (self.cfg.wayfire)("splash-displays/get", json!({})).and_then(|v| Setup::parse(&v));
        let known = setup.is_some();
        self.unavailable.set_visible(!known);
        let setup = setup.unwrap_or_default();
        // stay with the monitor the rows are about
        let old = self.draft.borrow().monitors.get(self.selected.get()).map(|m| m.connector.clone()).unwrap_or_else(|| setup.primary.clone());
        self.selected.set(setup.monitors.iter().position(|m| m.connector == old).unwrap_or(0));
        self.custom.set(false);
        *self.live.borrow_mut() = setup.clone();
        *self.draft.borrow_mut() = setup;
        self.show();
    }

    pub fn changed(&self) -> bool {
        *self.draft.borrow() != *self.live.borrow()
    }

    fn show(&self) {
        self.syncing.set(true);
        let d = self.draft.borrow();
        let advanced = self.cfg.advanced.on();
        let (known, several) = (!d.monitors.is_empty(), d.monitors.len() > 1);
        let on = d.enabled();
        for (w, visible) in [
            (self.arrangement.upcast_ref::<gtk::Widget>(), on.len() > 1 && !d.mirror),
            (self.several.upcast_ref(), on.len() > 1),
            (self.primary.upcast_ref(), on.len() > 1 && !d.mirror),
            (self.monitor.upcast_ref(), known),
            (self.which.upcast_ref(), several),
            (self.on.upcast_ref(), several && !d.mirror),
            (self.between.upcast_ref(), on.len() > 1 && !d.mirror),
        ] {
            w.set_visible(visible);
        }
        self.changes.set_reveal_child(known && *d != *self.live.borrow());
        if let Some(m) = d.monitors.get(self.selected.get()) {
            // twins are told apart by their connector
            let name = |m: &model::Monitor| {
                let n = m.name();
                if d.monitors.iter().filter(|o| o.name() == n).count() > 1 { format!("{n} ({})", m.connector) } else { n }
            };
            let names: Vec<String> = d.monitors.iter().map(name).collect();
            choices(&self.mode, &["Join Displays".into(), "Mirror".into()], Some(d.mirror as usize));
            choices(&self.primary, &on.iter().map(|&i| names[i].clone()).collect::<Vec<_>>(), on.iter().position(|&i| d.monitors[i].connector == d.primary));
            choices(&self.which, &names, Some(self.selected.get()));
            self.monitor.set_title(&glib::markup_escape_text(&names[self.selected.get()]));
            self.on.set_active(m.enabled);
            self.on.set_sensitive(!(m.enabled && on.len() == 1));
            // a mirror shows what the primary shows
            let follows = d.mirror && m.connector != d.primary;
            for w in [self.orientation.upcast_ref::<gtk::Widget>(), self.resolution.upcast_ref(), self.scale.upcast_ref()] {
                w.set_visible(m.enabled && !follows);
            }
            self.rate.set_visible(advanced && m.enabled && !follows);
            self.vrr.set_visible(advanced && m.enabled && !follows && m.vrr_supported);
            let orientation = ORIENTATIONS.iter().position(|(t, _)| *t == m.transform);
            choices(&self.orientation, &ORIENTATIONS.map(|(_, n)| n.to_string()), orientation);
            let resolutions = model::resolutions(m);
            let native = (m.native.width, m.native.height);
            choices(
                &self.resolution,
                &resolutions.iter().map(|r| format!("{} × {}{}", r.0, r.1, if *r == native { " (native)" } else { "" })).collect::<Vec<_>>(),
                resolutions.iter().position(|r| *r == (m.mode.width, m.mode.height)),
            );
            let rates = model::rates(m, (m.mode.width, m.mode.height));
            choices(&self.rate, &rates.iter().map(|r| if *r > 0 { model::hertz(*r) } else { "Automatic".into() }).collect::<Vec<_>>(), rates.iter().position(|r| *r == m.mode.refresh));
            self.rate.set_sensitive(rates.len() > 1);
            self.vrr.set_active(m.vrr);
            let scales = model::scales(m);
            choices(&self.scale, &scales.iter().map(|s| format!("{} %", (s * 100.0).round())).collect::<Vec<_>>(), scales.iter().position(|s| (s - m.scale).abs() < 0.004));
            let reference = d.reference().filter(|&r| d.match_scale && on.len() > 1 && !d.mirror && r != self.selected.get());
            self.scale.set_sensitive(reference.is_none());
            self.scale.set_subtitle(&glib::markup_escape_text(&reference.map(|r| format!("Follows {}, for the same size", names[r])).unwrap_or_default()));

            let automatic = match m.reported {
                Some(v) => format!("Automatic ({})", model::inches(v)),
                None => "Automatic (unknown)".into(),
            };
            let mut sizes = vec![automatic];
            sizes.extend(SIZES.iter().map(|s| model::inches(*s)));
            sizes.push("Custom".into());
            let listed = m.inches.and_then(|v| SIZES.iter().position(|s| (s - v).abs() < 0.01));
            let chosen = match (m.inches, listed) {
                (None, _) => 0,
                (Some(_), Some(i)) if !self.custom.get() => i + 1,
                _ => SIZES.len() + 1,
            };
            choices(&self.size, &sizes, Some(chosen));
            self.size.set_subtitle(if m.reported.is_none() && m.inches.is_none() {
                "This display does not say how big it is: choose its diagonal"
            } else {
                "The diagonal, for the size of things and the pointer"
            });
            self.inches.set_visible(chosen == SIZES.len() + 1);
            self.inches.set_value(m.diagonal());
            self.same_size.set_active(d.match_scale);
            self.natural.set_visible(advanced);
            self.natural.set_active(d.natural_pointer);
        }
        drop(d);
        self.canvas.queue_draw();
        self.syncing.set(false);
    }

    // ---- applying --------------------------------------------------------------

    fn commit(&self) {
        let (request, risky) = {
            let (draft, live) = (self.draft.borrow(), self.live.borrow());
            let risky = draft.risky(&live);
            (draft.request(risky.then_some(CONFIRM_SECONDS)), risky)
        };
        let reply = (self.cfg.wayfire)("splash-displays/apply", request);
        if reply.as_ref().is_none_or(|r| r["result"] != "ok") {
            let why = reply.and_then(|r| r["error"].as_str().map(String::from)).unwrap_or_else(|| "the desktop does not answer".into());
            gui::toast(&self.page, &format!("Could not change the displays: {why}"));
            return;
        }
        if risky {
            self.ask();
        } else {
            self.reload();
        }
    }

    /// "Keep these settings?", for as long as the plugin waits.
    fn ask(&self) {
        let body = |left: u32| format!("The settings go back in {left} {}.", if left == 1 { "second" } else { "seconds" });
        let dialog = adw::AlertDialog::new(Some("Keep These Display Settings?"), Some(&body(CONFIRM_SECONDS)));
        dialog.add_responses(&[("revert", "Revert Settings"), ("keep", "Keep Changes")]);
        dialog.set_response_appearance("keep", adw::ResponseAppearance::Suggested);
        // Enter on a picture nobody can see must not keep it
        dialog.set_default_response(Some("revert"));
        dialog.set_close_response("revert");
        let me = self.me.clone();
        dialog.connect_response(None, move |_, response| {
            let Some(d) = me.upgrade() else { return };
            // taken: the countdown ends
            if d.dialog.borrow_mut().take().is_none() {
                return;
            }
            let method = if response == "keep" { "splash-displays/confirm" } else { "splash-displays/revert" };
            let reply = (d.cfg.wayfire)(method, json!({}));
            if response == "keep" && reply.is_none_or(|r| r["result"] != "ok") {
                gui::toast(&d.page, "Too late: the display settings went back");
            }
            d.reload();
        });
        *self.dialog.borrow_mut() = Some(dialog.clone());
        dialog.present(self.window.upgrade().as_ref());
        let (me, mut left) = (self.me.clone(), CONFIRM_SECONDS);
        glib::timeout_add_seconds_local(1, move || {
            let Some(d) = me.upgrade() else { return glib::ControlFlow::Break };
            if d.dialog.borrow().as_ref() != Some(&dialog) {
                return glib::ControlFlow::Break;
            }
            left -= 1;
            dialog.set_body(&body(left));
            if left == 0 {
                // the close response reverts (the plugin did already)
                dialog.close();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }
}
