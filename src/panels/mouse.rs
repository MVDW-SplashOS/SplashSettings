//! Mouse & Touchpad: the main button, speed and scrolling (crate::input).

use crate::gui::{self, Config};
use crate::input::{has_touchpad, Values, Writer, MOUSE, TOUCHPAD};
use adw::prelude::*;
use gtk::glib::Variant;
use std::cell::Cell;
use std::rc::Rc;

const CLICKS: [(&str, &str); 3] = [("default", "Automatic"), ("fingers", "Two-Finger Press"), ("areas", "Bottom Right Corner")];

pub struct Mouse {
    cfg: Rc<Config>,
    pub page: adw::NavigationPage,
    pub primary: adw::ComboRow,
    pub speed: gtk::Scale,
    pub acceleration: adw::SwitchRow,
    pub natural: adw::SwitchRow,
    pub touchpad: adw::PreferencesGroup,
    pub pad_speed: gtk::Scale,
    pub pad_typing: adw::SwitchRow,
    pub pad_tap: adw::SwitchRow,
    pub pad_click: adw::ComboRow,
    pub pad_edge: adw::ComboRow,
    pub pad_natural: adw::SwitchRow,
    syncing: Rc<Cell<bool>>,
}

/// A slider in a row, from `low` to `high`.
pub fn slider(title: &str, subtitle: &str, low: f64, high: f64, step: f64) -> (adw::ActionRow, gtk::Scale) {
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, low, high, step);
    scale.set_width_request(220);
    scale.set_valign(gtk::Align::Center);
    scale.update_property(&[gtk::accessible::Property::Label(title)]);
    let row = adw::ActionRow::builder().title(title).subtitle(subtitle).activatable_widget(&scale).build();
    row.add_suffix(&scale);
    (row, scale)
}

fn switch(title: &str, subtitle: &str) -> adw::SwitchRow {
    adw::SwitchRow::builder().title(title).subtitle(subtitle).build()
}

fn combo(title: &str, choices: &[&str]) -> adw::ComboRow {
    adw::ComboRow::builder().title(title).model(&gtk::StringList::new(choices)).build()
}

impl Mouse {
    pub fn new(cfg: &Rc<Config>) -> Rc<Mouse> {
        let content = adw::PreferencesPage::new();
        let general = gui::group("General", "");
        let primary = combo("Primary Button", &["Left", "Right"]);
        primary.set_subtitle("The button to select and drag with, on mice and touchpads");
        general.add(&primary);

        let mouse = gui::group("Mouse", "");
        let (speed_row, speed) = slider("Pointer Speed", "", -1.0, 1.0, 0.1);
        let acceleration = switch("Mouse Acceleration", "The pointer goes further when the mouse moves faster");
        let natural = switch("Natural Scrolling", "Scrolling moves the content, not the view");
        mouse.add(&speed_row);
        mouse.add(&acceleration);
        mouse.add(&natural);

        let touchpad = gui::group("Touchpad", "");
        let (pad_speed_row, pad_speed) = slider("Pointer Speed", "", -1.0, 1.0, 0.1);
        let pad_typing = switch("Disable While Typing", "Prevents clicks by accident");
        let pad_tap = switch("Tap to Click", "Quickly touch the touchpad to click");
        let pad_click = combo("Secondary Click", &CLICKS.map(|c| c.1));
        let pad_edge = combo("Scroll Method", &["Two Fingers", "Along the Edge"]);
        let pad_natural = switch("Natural Scrolling", "Scrolling moves the content, not the view");
        touchpad.add(&pad_speed_row);
        for w in [pad_typing.upcast_ref::<gtk::Widget>(), pad_tap.upcast_ref(), pad_click.upcast_ref(), pad_edge.upcast_ref(), pad_natural.upcast_ref()] {
            touchpad.add(w);
        }
        for s in [&speed, &pad_speed] {
            s.add_mark(0.0, gtk::PositionType::Bottom, None);
        }
        for g in [&general, &mouse, &touchpad] {
            content.add(g);
        }

        let page = gui::page("Mouse & Touchpad", &content, None);
        let m = Rc::new(Mouse { cfg: cfg.clone(), page, primary, speed, acceleration, natural, touchpad, pad_speed, pad_typing, pad_tap, pad_click, pad_edge, pad_natural, syncing: Rc::default() });

        let w = Writer::new(cfg);
        let set = |schema: &'static str, key: &'static str| {
            let (w, syncing, page) = (w.clone(), m.syncing.clone(), m.page.downgrade());
            move |value: Variant| {
                if !syncing.get() && !w.set(schema, key, &value) {
                    if let Some(p) = page.upgrade() {
                        gui::toast(&p, "The setting could not be changed");
                    }
                }
            }
        };
        for (row, schema, key) in [
            (&m.natural, MOUSE, "natural-scroll"),
            (&m.pad_typing, TOUCHPAD, "disable-while-typing"),
            (&m.pad_tap, TOUCHPAD, "tap-to-click"),
            (&m.pad_natural, TOUCHPAD, "natural-scroll"),
        ] {
            let set = set(schema, key);
            row.connect_active_notify(move |r| set(r.is_active().to_variant()));
        }
        let left = set(MOUSE, "left-handed");
        m.primary.connect_selected_notify(move |c| left((c.selected() == 1).to_variant()));
        let profile = set(MOUSE, "accel-profile");
        m.acceleration.connect_active_notify(move |r| profile(if r.is_active() { "default" } else { "flat" }.to_variant()));
        let click = set(TOUCHPAD, "click-method");
        m.pad_click.connect_selected_notify(move |c| {
            if let Some((id, _)) = CLICKS.get(c.selected() as usize) {
                click(id.to_variant());
            }
        });
        let (edge, fingers) = (set(TOUCHPAD, "edge-scrolling-enabled"), set(TOUCHPAD, "two-finger-scrolling-enabled"));
        m.pad_edge.connect_selected_notify(move |c| {
            edge((c.selected() == 1).to_variant());
            fingers((c.selected() == 0).to_variant());
        });
        for (scale, schema) in [(&m.speed, MOUSE), (&m.pad_speed, TOUCHPAD)] {
            let (w, syncing) = (w.clone(), m.syncing.clone());
            scale.connect_value_changed(move |s| {
                if !syncing.get() {
                    w.soon(schema, "speed", ((s.value() * 100.0).round() / 100.0).to_variant());
                }
            });
        }
        m
    }

    pub fn refresh(&self) {
        let sys = &*self.cfg.sys;
        let (mouse, pad) = (Values::read(sys, MOUSE), Values::read(sys, TOUCHPAD));
        self.syncing.set(true);
        self.primary.set_selected(mouse.flag("left-handed", false) as u32);
        self.speed.set_value(mouse.speed("speed"));
        self.acceleration.set_active(mouse.text("accel-profile") != "flat");
        self.natural.set_active(mouse.flag("natural-scroll", false));
        self.touchpad.set_visible(has_touchpad(&self.cfg.root));
        self.pad_speed.set_value(pad.speed("speed"));
        self.pad_typing.set_active(pad.flag("disable-while-typing", false));
        self.pad_tap.set_active(pad.flag("tap-to-click", true));
        let click = pad.text("click-method");
        self.pad_click.set_selected(CLICKS.iter().position(|c| c.0 == click).unwrap_or(0) as u32);
        self.pad_edge.set_selected((pad.flag("edge-scrolling-enabled", false) && !pad.flag("two-finger-scrolling-enabled", true)) as u32);
        self.pad_natural.set_active(pad.flag("natural-scroll", false));
        self.syncing.set(false);
    }
}
