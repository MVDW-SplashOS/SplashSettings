//! Keyboard: the layouts to type with, also on the login screen, keys for
//! special characters, repeating keys, and what the shortcuts are
//! (crate::input).

use super::mouse::slider;
use crate::appsettings;
use crate::gui::{self, Config};
use crate::input::{self, Source, Values, Writer, KEYBOARD, MAX_LAYOUTS, SOURCES};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// Followed by SplashShell (its src/copykeys.rs), in its own settings.
const COPY_PASTE: &str = "copy-paste-keys";
const COPY_KEYS: [(&str, &str); 2] = [("super", "Super+C and Super+V"), ("ctrl", "Ctrl+C and Ctrl+V")];
const LOGIN_CONF: &str = "/etc/X11/xorg.conf.d/00-keyboard.conf";
const ALTERNATE: [(&str, &str); 6] =
    [("", "Layout Default"), ("lv3:ralt_switch", "Right Alt"), ("lv3:lalt_switch", "Left Alt"), ("lv3:rwin_switch", "Right Super"), ("lv3:menu_switch", "Menu"), ("lv3:switch", "Right Ctrl")];
const COMPOSE: [(&str, &str); 6] =
    [("", "None"), ("compose:ralt", "Right Alt"), ("compose:rctrl", "Right Ctrl"), ("compose:rwin", "Right Super"), ("compose:menu", "Menu"), ("compose:caps", "Caps Lock")];

pub struct Keyboard {
    cfg: Rc<Config>,
    me: Weak<Keyboard>,
    writer: Rc<Writer>,
    pub page: adw::NavigationPage,
    pub group: adw::PreferencesGroup,
    pub rows: RefCell<Vec<adw::ActionRow>>,
    pub add: adw::ActionRow,
    pub login: adw::ActionRow,
    pub same: gtk::Button,
    pub alternate: adw::ComboRow,
    pub compose: adw::ComboRow,
    pub repeat: adw::SwitchRow,
    pub speed: gtk::Scale,
    pub delay: gtk::Scale,
    pub copy: adw::ComboRow,
    pub shortcuts: adw::ActionRow,
    pub sources: RefCell<Vec<Source>>,
    xkb: RefCell<Vec<String>>,
    /// all there are: (id, name)
    pub layouts: RefCell<Vec<(String, String)>>,
    /// the open "Add a Keyboard Layout", its search and its list
    pub picker: RefCell<Option<(adw::Dialog, gtk::SearchEntry, gtk::ListBox)>>,
    syncing: Cell<bool>,
}

/// `options` with the one of `kind` ("lv3:") replaced.
fn with_option(options: &[String], kind: &str, option: &str) -> Vec<String> {
    let mut all: Vec<String> = options.iter().filter(|o| !o.starts_with(kind)).cloned().collect();
    if !option.is_empty() {
        all.push(option.into());
    }
    all
}

impl Keyboard {
    pub fn new(cfg: &Rc<Config>) -> Rc<Keyboard> {
        let content = adw::PreferencesPage::new();
        let group = gui::group("Keyboard Layouts", "");
        let add = adw::ActionRow::builder().title("Add Keyboard Layout…").activatable(true).build();
        add.add_prefix(&gtk::Image::from_icon_name("list-add-symbolic"));
        group.add(&add);

        let login_group = gui::group("", "");
        let login = adw::ActionRow::builder().title("Login Screen").use_markup(false).build();
        let same = gui::button("Use Same Layouts", "");
        login.add_suffix(&same);
        login_group.add(&login);

        let special = gui::group("Special Characters", "");
        let combo = |title: &str, subtitle: &str, all: &[(&str, &str)]| {
            let names: Vec<&str> = all.iter().map(|a| a.1).collect();
            adw::ComboRow::builder().title(title).subtitle(subtitle).model(&gtk::StringList::new(&names)).build()
        };
        let alternate = combo("Alternate Characters Key", "Hold it down for the extra characters of a key", &ALTERNATE);
        let compose = combo("Compose Key", "Press it, then two keys that make a character: ' and e for é", &COMPOSE);
        special.add(&alternate);
        special.add(&compose);

        let typing = gui::group("Typing", "");
        let repeat = adw::SwitchRow::builder().title("Repeat Keys").subtitle("A key that is held down is typed again and again").build();
        let (speed_row, speed) = slider("Speed", "", 5.0, 80.0, 5.0);
        let (delay_row, delay) = slider("Delay", "", 100.0, 1500.0, 50.0);
        typing.add(&repeat);
        typing.add(&speed_row);
        typing.add(&delay_row);
        for r in [&speed_row, &delay_row] {
            repeat.bind_property("active", r, "sensitive").sync_create().build();
        }

        let keys = gui::group("", "");
        let shortcuts = adw::ActionRow::builder().title("Keyboard Shortcuts").activatable(true).build();
        shortcuts.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let copy = combo("Copy and Paste", "", &COPY_KEYS);
        keys.add(&copy);
        keys.add(&shortcuts);

        for g in [&group, &login_group, &special, &typing, &keys] {
            content.add(g);
        }
        let page = gui::page("Keyboard", &content, None);
        let k = Rc::new_cyclic(|me| Keyboard {
            cfg: cfg.clone(),
            me: me.clone(),
            writer: Writer::new(cfg),
            page,
            group,
            rows: RefCell::default(),
            add,
            login,
            same,
            alternate,
            compose,
            repeat,
            speed,
            delay,
            copy,
            shortcuts,
            sources: RefCell::default(),
            xkb: RefCell::default(),
            layouts: RefCell::default(),
            picker: RefCell::default(),
            syncing: Cell::default(),
        });

        let me = k.me.clone();
        let on = move |f: fn(&Keyboard)| {
            let me = me.clone();
            move || {
                if let Some(k) = me.upgrade().filter(|k| !k.syncing.get()) {
                    f(&k);
                }
            }
        };
        let f = on(Keyboard::pick);
        k.add.connect_activated(move |_| f());
        let f = on(Keyboard::show_shortcuts);
        k.shortcuts.connect_activated(move |_| f());
        let f = on(Keyboard::use_for_login);
        k.same.connect_clicked(move |_| f());
        let f = on(|k| k.write(KEYBOARD, "repeat", k.repeat.is_active().to_variant()));
        k.repeat.connect_active_notify(move |_| f());
        // characters a second; the key has the time between two
        let f = on(|k| k.writer.soon(KEYBOARD, "repeat-interval", ((1000.0 / k.speed.value()).round() as u32).to_variant()));
        k.speed.connect_value_changed(move |_| f());
        let f = on(|k| k.writer.soon(KEYBOARD, "delay", (k.delay.value().round() as u32).to_variant()));
        k.delay.connect_value_changed(move |_| f());
        let f = on(|k| k.option("lv3:", ALTERNATE[k.alternate.selected() as usize % ALTERNATE.len()].0));
        k.alternate.connect_selected_notify(move |_| f());
        let f = on(|k| k.option("compose:", COMPOSE[k.compose.selected() as usize % COMPOSE.len()].0));
        k.compose.connect_selected_notify(move |_| f());
        let f = on(|k| {
            let value = COPY_KEYS[k.copy.selected() as usize % COPY_KEYS.len()].0;
            if let Err(e) = appsettings::write_value(&k.shell_settings(), COPY_PASTE, value.into()) {
                eprintln!("splash-settings: {COPY_PASTE}: {e}");
                gui::toast(&k.page, "The setting could not be changed");
            }
            k.explain_copy();
        });
        k.copy.connect_selected_notify(move |_| f());
        k
    }

    fn write(&self, schema: &str, key: &str, value: glib::Variant) {
        if !self.writer.set(schema, key, &value) {
            gui::toast(&self.page, "The setting could not be changed");
        }
    }

    fn shell_settings(&self) -> std::path::PathBuf {
        appsettings::values_path("com.splashos.Shell", None, &appsettings::Dirs::from_sys(&*self.cfg.sys))
    }

    fn explain_copy(&self) {
        self.copy.set_subtitle(if self.copy.selected() == 0 { "Super+X cuts. The Ctrl keys of apps work too." } else { "With Shift in a terminal" });
    }

    fn option(&self, kind: &str, option: &str) {
        let all = with_option(&self.xkb.borrow(), kind, option);
        let value = if all.is_empty() { glib::Variant::parse(Some(glib::VariantTy::STRING_ARRAY), "[]").expect("an empty list") } else { all.to_variant() };
        self.write(SOURCES, "xkb-options", value);
        *self.xkb.borrow_mut() = all;
    }

    fn name(&self, id: &str) -> String {
        self.layouts.borrow().iter().find(|l| l.0 == id).map_or(id.to_string(), |l| l.1.clone())
    }

    /// The layouts in use, without other input methods.
    fn ids(&self) -> Vec<String> {
        self.sources.borrow().iter().filter(|s| s.0 == "xkb").map(|s| s.1.clone()).collect()
    }

    fn change(&self, sources: Vec<Source>) {
        self.write(SOURCES, "sources", input::sources_value(&sources));
        *self.sources.borrow_mut() = sources;
        // not from inside a signal of a row that goes away
        let me = self.me.clone();
        glib::idle_add_local_once(move || {
            if let Some(k) = me.upgrade() {
                k.refresh();
            }
        });
    }

    /// Moves layout `i` to place `to`.
    pub fn move_to(&self, i: usize, to: usize) {
        let mut all = self.sources.borrow().clone();
        if i < all.len() && to < all.len() {
            let s = all.remove(i);
            all.insert(to, s);
            self.change(all);
        }
    }

    pub fn remove(&self, i: usize) {
        let mut all = self.sources.borrow().clone();
        if i < all.len() && all.len() > 1 {
            all.remove(i);
            self.change(all);
        }
    }

    pub fn add_layout(&self, id: &str) {
        let mut all = self.sources.borrow().clone();
        if !all.iter().any(|s| s.1 == id) && self.ids().len() < MAX_LAYOUTS {
            all.push(("xkb".into(), id.into()));
            self.change(all);
        }
    }

    fn row(&self, i: usize, source: &Source, count: usize) -> adw::ActionRow {
        let name = self.name(&source.1);
        let row = adw::ActionRow::builder().title(&name).use_markup(false).build();
        if count < 2 {
            return row;
        }
        let actions = gio::SimpleActionGroup::new();
        let action = |id: &str, enabled: bool, f: Box<dyn Fn(&Keyboard)>| {
            let a = gio::SimpleAction::new(id, None);
            a.set_enabled(enabled);
            let me = self.me.clone();
            a.connect_activate(move |_, _| {
                if let Some(k) = me.upgrade() {
                    f(&k);
                }
            });
            actions.add_action(&a);
        };
        action("up", i > 0, Box::new(move |k| k.move_to(i, i - 1)));
        action("down", i + 1 < count, Box::new(move |k| k.move_to(i, i + 1)));
        action("remove", true, Box::new(move |k| k.remove(i)));
        row.insert_action_group("layout", Some(&actions));
        let (menu, order, last) = (gio::Menu::new(), gio::Menu::new(), gio::Menu::new());
        order.append(Some("Move _Up"), Some("layout.up"));
        order.append(Some("Move _Down"), Some("layout.down"));
        last.append(Some("_Remove"), Some("layout.remove"));
        menu.append_section(None, &order);
        menu.append_section(None, &last);
        let more = gtk::MenuButton::builder().icon_name("view-more-symbolic").menu_model(&menu).valign(gtk::Align::Center).tooltip_text("More Options").build();
        more.add_css_class("flat");
        more.update_property(&[gtk::accessible::Property::Label(&format!("More Options for {name}"))]);
        row.add_suffix(&more);
        row
    }

    fn login_ids(&self) -> Vec<String> {
        input::login_layouts(&self.cfg.sys.read(LOGIN_CONF).unwrap_or_default())
    }

    fn use_for_login(&self) {
        let (layouts, variants) = input::unpair(&self.ids());
        let options = if layouts.contains(',') { "grp:win_space_toggle" } else { "" };
        self.same.set_sensitive(false);
        let me = self.me.clone();
        self.cfg.spawn(&["localectl", "--no-ask-password", "set-x11-keymap", &layouts, "", &variants, options], move |out| {
            let Some(k) = me.upgrade() else { return };
            if !out.ok {
                gui::toast(&k.page, "Only administrators can change the login screen");
            }
            k.refresh();
        });
    }

    /// Chooses a layout to add.
    fn pick(&self) {
        let search = gtk::SearchEntry::builder().placeholder_text("Search languages and layouts").hexpand(true).build();
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        list.set_valign(gtk::Align::Start);
        let used = self.ids();
        let offered: Vec<(String, String)> = self.layouts.borrow().iter().filter(|l| !used.contains(&l.0)).cloned().collect();
        for (_, name) in &offered {
            list.append(&adw::ActionRow::builder().title(name).use_markup(false).activatable(true).build());
        }
        let clamp = adw::Clamp::builder().child(&list).margin_top(12).margin_bottom(24).margin_start(12).margin_end(12).build();
        let none = adw::StatusPage::builder().icon_name("edit-find-symbolic").title("No Results Found").description("Try a different search").build();
        let stack = gtk::Stack::new();
        stack.add_named(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).build(), Some("list"));
        stack.add_named(&none, Some("none"));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        let bar = adw::Clamp::builder().child(&search).margin_start(12).margin_end(12).margin_bottom(6).build();
        view.add_top_bar(&bar);
        view.set_content(Some(&stack));
        let dialog = adw::Dialog::builder().title("Add Keyboard Layout").child(&view).content_width(420).content_height(560).build();

        let names: Rc<Vec<String>> = Rc::new(offered.iter().map(|l| l.1.to_lowercase()).collect());
        let s = search.downgrade();
        let n = names.clone();
        let fits = move |i: usize| {
            let text = s.upgrade().map_or(String::new(), |s| s.text().to_lowercase());
            text.split_whitespace().all(|w| n[i].contains(w))
        };
        let f = fits.clone();
        list.set_filter_func(move |r| f(r.index() as usize));
        let l = list.downgrade();
        search.connect_search_changed(move |_| {
            if let Some(l) = l.upgrade() {
                l.invalidate_filter();
                stack.set_visible_child_name(if (0..names.len()).any(&fits) { "list" } else { "none" });
            }
        });
        let (me, d) = (self.me.clone(), dialog.downgrade());
        list.connect_row_activated(move |_, r| {
            if let (Some(k), Some(d)) = (me.upgrade(), d.upgrade()) {
                k.add_layout(&offered[r.index() as usize].0);
                d.close();
            }
        });
        let d = dialog.downgrade();
        search.connect_stop_search(move |_| {
            if let Some(d) = d.upgrade() {
                d.close();
            }
        });
        let me = self.me.clone();
        dialog.connect_closed(move |_| {
            if let Some(k) = me.upgrade() {
                k.picker.take();
            }
        });
        crate::search::down_to(&search, &list);
        dialog.set_focus(Some(&search));
        dialog.present(Some(&self.page));
        *self.picker.borrow_mut() = Some((dialog, search, list));
    }

    fn show_shortcuts(&self) {
        let content = adw::PreferencesPage::new();
        let all = input::shortcuts(&self.cfg.wayfire);
        if all.is_empty() {
            content.add(&gui::group("", "The desktop does not answer. Its shortcuts can be seen in a SplashOS session."));
        }
        for (title, rows) in all {
            let g = gui::group(title, "");
            for (title, keys) in rows {
                let row = adw::ActionRow::builder().title(title).build();
                row.add_suffix(&gtk::ShortcutLabel::builder().accelerator(keys.join(" ")).valign(gtk::Align::Center).build());
                g.add(&row);
            }
            content.add(&g);
        }
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&content));
        adw::Dialog::builder().title("Keyboard Shortcuts").child(&view).content_width(560).content_height(600).build().present(Some(&self.page));
    }

    pub fn refresh(&self) {
        let sys = &*self.cfg.sys;
        if self.layouts.borrow().is_empty() {
            *self.layouts.borrow_mut() = input::read_layouts(sys);
        }
        let (chosen, keys) = (Values::read(sys, SOURCES), Values::read(sys, KEYBOARD));
        self.syncing.set(true);
        let mut sources = chosen.sources();
        if !sources.iter().any(|s| s.0 == "xkb") {
            // nothing chosen yet: what Wayfire has
            let ask = |option: &str| (self.cfg.wayfire)("wayfire/get-config-option", serde_json::json!({ "option": option })).and_then(|r| r["value"].as_str().map(String::from)).unwrap_or_default();
            let mut now = input::pair(&ask("input/xkb_layout"), &ask("input/xkb_variant"));
            if now.is_empty() {
                now.push("us".into());
            }
            sources.splice(0..0, now.into_iter().map(|id| ("xkb".to_string(), id)));
        }
        super::clear(&self.group, &self.rows);
        self.group.remove(&self.add);
        for (i, s) in sources.iter().enumerate() {
            let row = self.row(i, s, sources.len());
            self.group.add(&row);
            self.rows.borrow_mut().push(row);
        }
        self.group.add(&self.add);
        *self.sources.borrow_mut() = sources;
        let ids = self.ids();
        self.group.set_description((ids.len() > 1).then_some("Press Super+Space to switch to the next one"));
        let full = ids.len() >= MAX_LAYOUTS;
        self.add.set_sensitive(!full);
        self.add.set_subtitle(if full { "Four is the most a keyboard can have at once" } else { "" });

        let login = self.login_ids();
        self.login.set_subtitle(&login.iter().map(|l| self.name(l)).collect::<Vec<_>>().join(", "));
        self.same.set_visible(login != ids);
        self.same.set_sensitive(true);

        *self.xkb.borrow_mut() = chosen.list("xkb-options");
        let xkb = self.xkb.borrow().clone();
        let at = |all: &[(&str, &str)]| all.iter().position(|a| xkb.iter().any(|o| o == a.0)).unwrap_or(0) as u32;
        self.alternate.set_selected(at(&ALTERNATE));
        self.compose.set_selected(at(&COMPOSE));
        let copy = appsettings::read_values(&self.shell_settings());
        self.copy.set_selected(COPY_KEYS.iter().position(|c| copy.get(COPY_PASTE).and_then(|v| v.as_str()) == Some(c.0)).unwrap_or(0) as u32);
        self.explain_copy();
        self.repeat.set_active(keys.flag("repeat", true));
        self.speed.set_value(1000.0 / f64::from(keys.number("repeat-interval", 25).max(1)));
        self.delay.set_value(f64::from(keys.number("delay", 400)));
        self.syncing.set(false);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn options() {
        let all = ["compose:ralt".to_string(), "caps:none".to_string()];
        assert_eq!(super::with_option(&all, "compose:", "compose:menu"), ["caps:none", "compose:menu"]);
        assert_eq!(super::with_option(&all, "compose:", ""), ["caps:none"]);
        assert_eq!(super::with_option(&[], "lv3:", "lv3:switch"), ["lv3:switch"]);
    }
}
