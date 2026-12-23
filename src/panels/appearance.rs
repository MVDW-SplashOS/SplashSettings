//! Appearance: light/dark style and the accent color, the GNOME desktop
//! interface keys libadwaita apps (and SplashShell) follow. And two switches
//! for less work: no animations (also one of those keys) and no glass or blur
//! (a key of SplashAdwaita). SplashShell tells Wayfire about both.

use crate::gui::{self, Config};
use adw::prelude::*;
use std::rc::{Rc, Weak};

const BACKGROUND: &str = "org.gnome.desktop.background";
const SCHEMA: &str = "org.gnome.desktop.interface";
/// SplashAdwaita's own schema
const SPLASH: &str = "com.splashos.desktop";
pub const ACCENTS: [(&str, &str); 9] = [
    ("blue", "#3584e4"),
    ("teal", "#2190a4"),
    ("green", "#3a944a"),
    ("yellow", "#c88800"),
    ("orange", "#ed5b00"),
    ("red", "#e62d42"),
    ("pink", "#d56199"),
    ("purple", "#9141ac"),
    ("slate", "#6f8396"),
];

/// "No accent color": SplashOS adds it to the schema.
const NONE: &str = "none";

/// `gsettings get` prints 'value'
pub fn unquote(s: &str) -> String {
    s.trim().trim_matches('\'').to_string()
}

pub struct Appearance {
    cfg: Rc<Config>,
    me: Weak<Appearance>,
    pub page: adw::NavigationPage,
    pub light: gtk::ToggleButton,
    pub dark: gtk::ToggleButton,
    pub accent_group: adw::PreferencesGroup,
    pub colored: adw::SwitchRow,
    pub swatches: gtk::Box,
    pub accents: Vec<gtk::ToggleButton>,
    pub daily: adw::SwitchRow,
    pub wall: adw::ActionRow,
    /// the picture that was chosen last
    own: std::cell::RefCell<String>,
    pub less_motion: adw::SwitchRow,
    pub less_graphics: adw::SwitchRow,
    /// the color to go back to when accent colors are switched on again
    last: std::cell::Cell<usize>,
    syncing: std::cell::Cell<bool>,
}

fn style_button(label: &str, dark: bool) -> gtk::ToggleButton {
    let preview = gtk::Box::new(gtk::Orientation::Vertical, 0);
    preview.set_size_request(160, 100);
    preview.add_css_class(if dark { "style-preview-dark" } else { "style-preview-light" });
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.append(&preview);
    column.append(&gtk::Label::new(Some(label)));
    let b = gtk::ToggleButton::builder().child(&column).build();
    b.add_css_class("flat");
    b
}

const CSS: &str = "
.style-preview-light { background: #f7f7f8; border-radius: 18px; border: 1px solid alpha(#18181b, 0.15); }
.style-preview-dark { background: #1e1e21; border-radius: 18px; border: 1px solid alpha(white, 0.1); }
.accent-swatch { min-width: 30px; min-height: 30px; padding: 0; border-radius: 999px; }
.accent-swatch:checked { outline: 3px solid alpha(currentColor, 0.6); outline-offset: 2px; }
";

impl Appearance {
    pub fn new(cfg: &Rc<Config>) -> Rc<Appearance> {
        let content = adw::PreferencesPage::new();
        let style = gui::group("Style", "");
        let light = style_button("Default", false);
        let dark = style_button("Dark", true);
        dark.set_group(Some(&light));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 24);
        row.set_halign(gtk::Align::Center);
        row.append(&light);
        row.append(&dark);
        style.add(&row);
        let accent_group = gui::group("Accent Color", "");
        let swatches = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        swatches.set_halign(gtk::Align::Center);
        swatches.set_margin_top(18);
        let colored = adw::SwitchRow::builder().title("Use an Accent Color").subtitle("For buttons, switches and selections; otherwise they are gray").build();
        let mut css = String::from(CSS);
        let mut accents: Vec<gtk::ToggleButton> = Vec::new();
        for (name, color) in ACCENTS {
            let b = gtk::ToggleButton::new();
            b.add_css_class("accent-swatch");
            b.add_css_class(&format!("accent-{name}"));
            b.set_tooltip_text(Some(&format!("{}{}", name[..1].to_uppercase(), &name[1..])));
            if let Some(first) = accents.first() {
                b.set_group(Some(first));
            }
            css += &format!(".accent-{name} {{ background: {color}; }}\n");
            swatches.append(&b);
            accents.push(b);
        }
        accent_group.add(&colored);
        accent_group.add(&swatches);
        content.add(&style);
        content.add(&accent_group);
        let walls = gui::group("Wallpaper", "");
        let daily = adw::SwitchRow::builder().title("Picture of the Day").subtitle("Another landscape every day, from Bing").build();
        let wall = adw::ActionRow::builder().title("Your Own Picture").use_markup(false).build();
        let choose = gui::button("Choose…", "");
        wall.add_suffix(&choose);
        wall.set_activatable_widget(Some(&choose));
        walls.add(&daily);
        walls.add(&wall);
        content.add(&walls);
        let effects = gui::group("Effects", "");
        let less_motion = adw::SwitchRow::builder().title("Reduced Animations").subtitle("Windows, menus and workspaces change at once").build();
        let less_graphics = adw::SwitchRow::builder().title("Reduced Graphics").subtitle("Solid colors instead of blurred glass, faster on computers without a graphics card").build();
        effects.add(&less_motion);
        effects.add(&less_graphics);
        content.add(&effects);
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&css);
        if let Some(d) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&d, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        let page = gui::page("Appearance", &content, None);
        let a = Rc::new_cyclic(|me| Appearance { cfg: cfg.clone(), me: me.clone(), page, light, dark, accent_group, colored, swatches, accents, daily, wall, own: Default::default(), less_motion, less_graphics, last: Default::default(), syncing: Default::default() });
        for (b, value) in [(&a.light, "default"), (&a.dark, "prefer-dark")] {
            let me = a.me.clone();
            b.connect_toggled(move |b| {
                let Some(a) = me.upgrade() else { return };
                if b.is_active() && !a.syncing.get() {
                    a.cfg.sys.run("gsettings", &["set", SCHEMA, "color-scheme", value]);
                }
            });
        }
        let me = a.me.clone();
        a.colored.connect_active_notify(move |s| {
            let Some(a) = me.upgrade() else { return };
            a.swatches.set_visible(s.is_active());
            if !a.syncing.get() {
                let name = if s.is_active() { ACCENTS[a.last.get()].0 } else { NONE };
                a.cfg.sys.run("gsettings", &["set", SCHEMA, "accent-color", name]);
            }
        });
        let me = a.me.clone();
        a.daily.connect_active_notify(move |s| {
            let Some(a) = me.upgrade().filter(|a| !a.syncing.get()) else { return };
            let own = a.own.borrow().clone();
            match (s.is_active(), own.is_empty()) {
                (true, _) => a.set_wallpaper(None),
                (_, false) => a.set_wallpaper(Some(&own)),
                // none yet
                _ => a.choose_wallpaper(),
            }
        });
        let me = a.me.clone();
        choose.connect_clicked(move |_| {
            if let Some(a) = me.upgrade() {
                a.choose_wallpaper();
            }
        });
        // the desktop's key says whether there are animations
        for (row, schema, key, when_on) in [(&a.less_motion, SCHEMA, "enable-animations", false), (&a.less_graphics, SPLASH, "reduced-graphics", true)] {
            let me = a.me.clone();
            row.connect_active_notify(move |s| {
                let Some(a) = me.upgrade() else { return };
                if !a.syncing.get() {
                    a.cfg.sys.run("gsettings", &["set", schema, key, if s.is_active() == when_on { "true" } else { "false" }]);
                }
            });
        }
        for (i, (b, (name, _))) in a.accents.iter().zip(ACCENTS).enumerate() {
            let me = a.me.clone();
            b.connect_toggled(move |b| {
                let Some(a) = me.upgrade() else { return };
                if b.is_active() {
                    a.last.set(i);
                }
                if b.is_active() && !a.syncing.get() {
                    a.cfg.sys.run("gsettings", &["set", SCHEMA, "accent-color", name]);
                }
            });
        }
        a
    }

    /// None: the picture of the day (SplashShell takes the key's default for
    /// that).
    pub fn set_wallpaper(&self, uri: Option<&str>) {
        for key in ["picture-uri", "picture-uri-dark"] {
            let out = match uri {
                Some(u) => self.cfg.sys.run("gsettings", &["set", BACKGROUND, key, &u.to_variant().print(false)]),
                None => self.cfg.sys.run("gsettings", &["reset", BACKGROUND, key]),
            };
            if !out.ok {
                gui::toast(&self.page, "The wallpaper could not be changed");
                break;
            }
        }
        self.show_wallpaper();
    }

    fn choose_wallpaper(&self) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Pictures"));
        filter.add_pixbuf_formats();
        let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder().title("Choose a Wallpaper").filters(&filters).modal(true).build();
        if let Some(p) = gtk::glib::user_special_dir(gtk::glib::UserDirectory::Pictures) {
            dialog.set_initial_folder(Some(&gtk::gio::File::for_path(p)));
        }
        let me = self.me.clone();
        let window = self.page.root().and_downcast::<gtk::Window>();
        dialog.open(window.as_ref(), None::<&gtk::gio::Cancellable>, move |r| {
            let Some(a) = me.upgrade() else { return };
            match r {
                Ok(file) => a.set_wallpaper(Some(&file.uri())),
                // changed their mind: the switch as it was
                Err(_) => a.show_wallpaper(),
            }
        });
    }

    fn show_wallpaper(&self) {
        // what was chosen: gsettings cannot tell a choice from the default,
        // but the default is GNOME's own picture
        let uri = unquote(&self.cfg.sys.run("gsettings", &["get", BACKGROUND, "picture-uri"]).stdout);
        let own = uri.starts_with("file:") && !uri.contains("/share/backgrounds/gnome/");
        if own {
            *self.own.borrow_mut() = uri.clone();
        }
        let name = gtk::gio::File::for_uri(&self.own.borrow()).basename().map(|b| b.to_string_lossy().into_owned());
        self.wall.set_subtitle(&name.filter(|_| !self.own.borrow().is_empty()).unwrap_or_default());
        let before = self.syncing.replace(true);
        self.daily.set_active(!own);
        self.syncing.set(before);
    }

    pub fn refresh(&self) {
        self.show_wallpaper();
        let sys = &self.cfg.sys;
        self.syncing.set(true);
        let scheme = unquote(&sys.run("gsettings", &["get", SCHEMA, "color-scheme"]).stdout);
        if scheme == "prefer-dark" { &self.dark } else { &self.light }.set_active(true);
        let accent = sys.run("gsettings", &["get", SCHEMA, "accent-color"]);
        // older desktop schemas have no accent colors
        self.accent_group.set_visible(accent.ok);
        // a schema without "none" cannot switch them off
        self.colored.set_visible(sys.run("gsettings", &["range", SCHEMA, "accent-color"]).stdout.lines().any(|l| unquote(l) == NONE));
        let accent = unquote(&accent.stdout);
        self.colored.set_active(accent != NONE);
        self.swatches.set_visible(accent != NONE);
        // something is checked also when the colors come back
        self.accents[self.last.get()].set_active(true);
        if let Some(i) = ACCENTS.iter().position(|(n, _)| *n == accent) {
            self.accents[i].set_active(true);
        }
        self.less_motion.set_active(sys.run("gsettings", &["get", SCHEMA, "enable-animations"]).stdout.trim() == "false");
        let graphics = sys.run("gsettings", &["get", SPLASH, "reduced-graphics"]);
        // a SplashAdwaita that has no such key
        self.less_graphics.set_visible(graphics.ok);
        self.less_graphics.set_active(graphics.stdout.trim() == "true");
        self.syncing.set(false);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn unquote() {
        assert_eq!(super::unquote("'prefer-dark'\n"), "prefer-dark");
    }
}
