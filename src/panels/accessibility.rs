//! Accessibility: seeing and reading better. The keys are GNOME's; GTK,
//! SplashAdwaita and SplashShell follow them.

use super::keys::{combo, switch, Keys};
use crate::gui::{self, Config};
use adw::prelude::*;
use std::rc::Rc;

const INTERFACE: &str = "org.gnome.desktop.interface";
const A11Y: &str = "org.gnome.desktop.a11y.interface";

pub struct Accessibility {
    keys: Rc<Keys>,
    pub page: adw::NavigationPage,
    pub text: adw::ComboRow,
    pub cursor: adw::ComboRow,
    pub contrast: adw::SwitchRow,
}

impl Accessibility {
    pub fn new(cfg: &Rc<Config>) -> Rc<Accessibility> {
        let keys = Keys::new(cfg);
        let content = adw::PreferencesPage::new();
        let seeing = gui::group("Seeing", "");
        let text = combo("Text Size", "In apps and on the desktop");
        keys.combo(&text, INTERFACE, "text-scaling-factor", &[(1.0.to_variant(), "Normal"), (1.25.to_variant(), "Large"), (1.5.to_variant(), "Larger"), (2.0.to_variant(), "Largest")]);
        let cursor = combo("Pointer Size", "");
        keys.combo(&cursor, INTERFACE, "cursor-size", &[(24.to_variant(), "Normal"), (32.to_variant(), "Medium"), (48.to_variant(), "Large"), (64.to_variant(), "Larger"), (96.to_variant(), "Largest")]);
        let contrast = switch("High Contrast", "Clearer borders, and more difference between text and background");
        keys.switch(&contrast, A11Y, "high-contrast", true);
        let shapes = switch("Shapes on Switches", "Shows whether a switch is on without relying on color");
        keys.switch(&shapes, A11Y, "show-status-shapes", true);
        let bars = switch("Always Show Scrollbars", "Also when the pointer is somewhere else");
        keys.switch(&bars, INTERFACE, "overlay-scrolling", false);
        for w in [text.upcast_ref::<gtk::Widget>(), cursor.upcast_ref(), contrast.upcast_ref(), shapes.upcast_ref(), bars.upcast_ref()] {
            seeing.add(w);
        }
        let motion = gui::group("Movement", "");
        let still = switch("Reduced Animations", "Windows, menus and workspaces change at once");
        keys.switch(&still, INTERFACE, "enable-animations", false);
        let blink = switch("Blinking Text Cursor", "The line that shows where you type");
        keys.switch(&blink, INTERFACE, "cursor-blink", true);
        motion.add(&still);
        motion.add(&blink);
        content.add(&seeing);
        content.add(&motion);
        Rc::new(Accessibility { keys, page: gui::page("Accessibility", &content, None), text, cursor, contrast })
    }

    pub fn refresh(&self) {
        self.keys.refresh();
    }
}
