//! splash-settings - the window: a sidebar of panels (libadwaita
//! NavigationSplitView), each panel a preferences page.
//!
//! Everything a panel asks of the system goes through [`Config`]: quick
//! queries through `sys` (a [`Sys`]), slow commands (connecting to Wi-Fi,
//! the root helper, ...) through `spawn`, which runs them off the main
//! thread. Tests replace both.

use crate::panels::{self, Panel};
use crate::search;
use crate::sys::{Out, RealSys, Sys};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub const APP_ID: &str = "com.splashos.Settings";

/// Runs a command line off the main thread, then calls back on it.
pub type Spawn = Rc<dyn Fn(Vec<String>, Box<dyn FnOnce(Out)>)>;

/// The same with text for its stdin (a password: not in the process list).
pub type SpawnInput = Rc<dyn Fn(Vec<String>, String, Box<dyn FnOnce(Out)>)>;

pub struct Config {
    pub sys: Rc<dyn Sys>,
    pub spawn: Spawn,
    pub spawn_input: SpawnInput,
    /// the update helper, as root (pkexec splash-update)
    pub helper: Vec<String>,
    /// the download tool (curl compatible: -fL -C - -o FILE URL)
    pub curl: String,
    /// restart command
    pub reboot: Vec<String>,
    /// where downloads go before they are handed to the helper
    pub cache: PathBuf,
    /// runs an action of another app (its settings' buttons)
    pub activate: panels::apps::Activate,
    /// calls the compositor (the Displays panel)
    pub wayfire: crate::wayfire::Call,
    /// calls udisks (the Disks panel)
    pub udisks: crate::disks::Call,
    /// simple or advanced view
    pub advanced: crate::advanced::Advanced,
    /// the root helper of the Devices panel
    pub devices: Vec<String>,
    /// what installs drivers, as root (pkexec splash-drivers)
    pub drivers: Vec<String>,
    /// the program behind the Registry page
    pub registry: Vec<String>,
    /// the root helper for the accounts
    pub users: Vec<String>,
    /// where the service for fingerprints is
    pub fingers: gio::BusType,
    /// where /sys, /proc and /var are ("/")
    pub root: PathBuf,
}

/// The real spawner: a worker thread runs the command, the main loop gets
/// the result.
pub fn real_spawn() -> Spawn {
    Rc::new(|argv: Vec<String>, done: Box<dyn FnOnce(Out)>| {
        glib::spawn_future_local(async move {
            let out = gio::spawn_blocking(move || {
                let args: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
                // not on the main thread: somebody may be typing a password
                RealSys::patient().run(&argv[0], &args)
            })
            .await
            .unwrap_or_else(|_| Out::fail("the command crashed"));
            done(out);
        });
    })
}

pub fn real_spawn_input() -> SpawnInput {
    Rc::new(|argv, input, done| {
        glib::spawn_future_local(async move {
            let out = gio::spawn_blocking(move || {
                let args: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
                RealSys::patient().run_input(&argv[0], &args, &input)
            })
            .await
            .unwrap_or_else(|_| Out::fail("the command crashed"));
            done(out);
        });
    })
}

fn words(s: &str) -> Vec<String> {
    s.split_whitespace().map(String::from).collect()
}

impl Config {
    /// The session's configuration; development overrides come from the
    /// environment (see the README).
    pub fn from_env(sys: Rc<dyn Sys>, spawn: Spawn) -> Config {
        let helper = words(&sys.env("SPLASH_SETTINGS_HELPER").unwrap_or_else(|| "pkexec /usr/bin/splash-update".into()));
        let devices = words(&sys.env("SPLASH_SETTINGS_DEVICES").unwrap_or_else(|| "pkexec /usr/bin/splash-devices".into()));
        let root = sys.env("SPLASH_SETTINGS_ROOT").unwrap_or_else(|| "/".into()).into();
        let drivers = words(&sys.env("SPLASH_SETTINGS_DRIVERS").unwrap_or_else(|| "pkexec /usr/bin/splash-drivers".into()));
        let users = words(&sys.env("SPLASH_SETTINGS_USERS").unwrap_or_else(|| "pkexec /usr/bin/splash-users".into()));
        let registry = words(&sys.env("SPLASH_SETTINGS_REGISTRY").unwrap_or_else(|| "registry".into()));
        let curl = sys.env("SPLASH_SETTINGS_CURL").unwrap_or_else(|| "curl".into());
        let reboot = words(&sys.env("SPLASH_SETTINGS_REBOOT").unwrap_or_else(|| "systemctl reboot".into()));
        let cache = sys
            .env("XDG_CACHE_HOME")
            .filter(|c| !c.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(sys.env("HOME").unwrap_or_else(|| "/tmp".into())).join(".cache"))
            .join("splashos-updates");
        let advanced = crate::advanced::Advanced::from_sys(&*sys);
        Config { sys, spawn, spawn_input: real_spawn_input(), helper, curl, reboot, cache, activate: panels::apps::real_activate(), wayfire: crate::wayfire::real(), udisks: crate::disks::real(), advanced, devices, drivers, registry, users, fingers: gio::BusType::System, root }
    }

    pub fn spawn(&self, argv: &[&str], done: impl FnOnce(Out) + 'static) {
        (self.spawn)(argv.iter().map(|s| s.to_string()).collect(), Box::new(done));
    }

    /// The root helper with `args`.
    pub fn helper(&self, args: &[&str], done: impl FnOnce(Out) + 'static) {
        let mut argv: Vec<&str> = self.helper.iter().map(String::as_str).collect();
        argv.extend_from_slice(args);
        self.spawn(&argv, done);
    }
}

pub struct Window {
    pub window: adw::ApplicationWindow,
    pub split: adw::NavigationSplitView,
    pub sidebar: gtk::ListBox,
    pub advanced: gtk::Switch,
    pub search: gtk::SearchEntry,
    pub search_bar: gtk::SearchBar,
    pub results: gtk::ListBox,
    /// the sidebar: "panels", or "results" or "none" of a search
    pub side: gtk::Stack,
    found: RefCell<Vec<search::Found>>,
    pub panels: Vec<Panel>,
}

impl Window {
    /// Show panel `id` (as a click on its sidebar row does).
    pub fn show(&self, id: &str) -> bool {
        // was a page of its own
        let id = if id == "drivers" { "devices" } else { id };
        let Some(i) = self.panels.iter().position(|p| p.id == id) else { return false };
        let row = self.sidebar.row_at_index(i as i32).expect("one row per panel");
        self.sidebar.select_row(Some(&row));
        true
    }

    /// The sidebar for what is typed in the search.
    fn look(&self) {
        let query = self.search.text();
        let mut found = if self.search_bar.is_search_mode() { search::find(&self.panels, &query) } else { Vec::new() };
        found.retain(|f| self.advanced.is_active() || !panels::is_advanced(&self.panels[f.panel].id));
        self.results.remove_all();
        for f in &found {
            self.results.append(&search::line(&self.panels[f.panel], f));
        }
        self.side.set_visible_child_name(match (query.trim().is_empty() || !self.search_bar.is_search_mode(), found.is_empty()) {
            (true, _) => "panels",
            (_, true) => "none",
            _ => "results",
        });
        *self.found.borrow_mut() = found;
    }

    /// Goes to result `i`.
    fn go(&self, i: usize) {
        let (id, row) = match self.found.borrow().get(i) {
            Some(f) => (self.panels[f.panel].id.clone(), f.row.clone()),
            None => return,
        };
        self.show(&id);
        // also when it was the one selected already, in a narrow window
        self.split.set_show_content(true);
        if let Some(r) = row {
            search::point_at(&r);
        }
    }

    pub fn panel(&self, id: &str) -> &Panel {
        self.panels.iter().find(|p| p.id == id).expect("known panel")
    }
}

/// `splash-settings [panel]`: the quick settings' shortcuts pass a panel,
/// `app/<app id>` is the settings of an app. With Settings already running
/// the panel is shown there.
///
/// Other apps (Flatpaks too, with `--talk-name=com.splashos.Settings`)
/// open a panel over D-Bus: the action `show-panel` with the panel's id,
/// through org.freedesktop.Application.ActivateAction. Settings is D-Bus
/// activatable for that (data/com.splashos.Settings.service).
pub fn run(cfg: impl Fn() -> Config + 'static) -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let service = args.iter().any(|a| a == "--gapplication-service");
    let panel = args.iter().skip(1).find(|a| !a.starts_with("--")).cloned();
    let app = adw::Application::builder().application_id(APP_ID).build();

    // the window, while there is one
    let current: Rc<RefCell<std::rc::Weak<Window>>> = Rc::default();
    let cfg = Rc::new(cfg);
    let window = {
        let current = current.clone();
        move |app: &adw::Application| -> Rc<Window> {
            if let Some(w) = current.borrow().upgrade() {
                return w;
            }
            let w = build(app, Rc::new(cfg()));
            *current.borrow_mut() = Rc::downgrade(&w);
            w
        }
    };
    let show_panel = gio::SimpleAction::new("show-panel", Some(glib::VariantTy::STRING));
    let open = window.clone();
    show_panel.connect_activate(glib::clone!(#[weak] app, move |_, id| {
        let w = open(&app);
        if let Some(id) = id.and_then(|v| v.get::<String>()) {
            if !w.show(&id) {
                eprintln!("splash-settings: no panel {id}");
            }
        }
        w.window.present();
    }));
    app.add_action(&show_panel);
    app.connect_activate(move |app| window(app).window.present());

    // passwords are asked for in the window
    let a = app.clone();
    app.connect_startup(move |_| {
        let app = a.downgrade();
        glib::spawn_future_local(async move {
            let over = move || app.upgrade()?.active_window().and_upcast::<gtk::Widget>();
            if let Err(e) = crate::polkit::serve(over).await {
                eprintln!("splash-settings: cannot ask for passwords: {e}");
            }
        });
    });

    if !service {
        if let Err(e) = app.register(None::<&gio::Cancellable>) {
            eprintln!("splash-settings: {e}");
            return glib::ExitCode::FAILURE;
        }
    }
    match panel {
        // Settings runs already: show the panel there
        Some(id) if app.is_remote() => {
            app.activate_action("show-panel", Some(&id.to_variant()));
            if let Some(c) = app.dbus_connection() {
                let _ = c.flush_sync(None::<&gio::Cancellable>);
            }
            // without dropping `app`: GApplication warns when a registered
            // application goes away without having run
            std::process::exit(0);
        }
        Some(id) => {
            // not at startup: register() has been through that already
            let id = RefCell::new(Some(id));
            app.connect_activate(move |app| {
                if let Some(id) = id.take() {
                    app.activate_action("show-panel", Some(&id.to_variant()));
                }
            });
        }
        None => {}
    }
    let a = app.clone();
    glib::unix_signal_add_local(libc::SIGTERM, move || {
        a.quit();
        glib::ControlFlow::Break
    });
    let pass: Vec<&str> = args.iter().take(1).map(String::as_str).chain(service.then_some("--gapplication-service")).collect();
    app.run_with_args(&pass)
}

pub fn build(app: &adw::Application, cfg: Rc<Config>) -> Rc<Window> {
    let window = adw::ApplicationWindow::builder().application(app).title("Settings").default_width(980).default_height(680).build();
    let panels = panels::all(&cfg, &window);

    let sidebar = gtk::ListBox::new();
    sidebar.add_css_class("navigation-sidebar");
    for p in &panels {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.set_margin_top(6);
        row.set_margin_bottom(6);
        row.set_margin_start(6);
        row.append(&gtk::Image::from_gicon(&p.icon));
        let label = gtk::Label::new(Some(&p.title));
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_xalign(0.0);
        row.append(&label);
        sidebar.append(&row);
    }
    // (`before` is the one shown before it: a hidden one never has the heading)
    let categories: Vec<&str> = panels.iter().map(|p| panels::category(&p.id)).collect();
    sidebar.set_header_func(move |row, before| {
        let of = |r: &gtk::ListBoxRow| categories.get(r.index() as usize).copied().unwrap_or("");
        let name = of(row);
        if name.is_empty() || before.is_some_and(|b| of(b) == name) {
            return row.set_header(None::<&gtk::Widget>);
        }
        let heading = gtk::Label::builder().label(name).xalign(0.0).margin_top(18).margin_bottom(6).margin_start(12).accessible_role(gtk::AccessibleRole::Heading).build();
        heading.add_css_class("caption-heading");
        heading.add_css_class("dim-label");
        row.set_header(Some(&heading));
    });
    let side_view = adw::ToolbarView::new();
    let side_header = adw::HeaderBar::new();
    side_header.set_title_widget(Some(&adw::WindowTitle::new("Settings", "")));
    let find = gtk::ToggleButton::builder().icon_name("edit-find-symbolic").tooltip_text("Search").build();
    side_header.pack_start(&find);
    side_view.add_top_bar(&side_header);
    let entry = gtk::SearchEntry::builder().placeholder_text("Search settings").hexpand(true).build();
    let search_bar = gtk::SearchBar::builder().child(&entry).build();
    search_bar.connect_entry(&entry);
    // typing anywhere in the window searches, as in GNOME's Settings
    search_bar.set_key_capture_widget(Some(&window));
    find.bind_property("active", &search_bar, "search-mode-enabled").bidirectional().sync_create().build();
    side_view.add_top_bar(&search_bar);
    let keys = gtk::ShortcutController::new();
    keys.set_scope(gtk::ShortcutScope::Global);
    let (bar, e) = (search_bar.downgrade(), entry.downgrade());
    keys.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("<Control>f"),
        Some(gtk::CallbackAction::new(move |_, _| {
            if let (Some(bar), Some(e)) = (bar.upgrade(), e.upgrade()) {
                bar.set_search_mode(true);
                e.grab_focus();
            }
            glib::Propagation::Stop
        })),
    ));
    window.add_controller(keys);
    let results = gtk::ListBox::new();
    search::down_to(&entry, &results);
    results.add_css_class("navigation-sidebar");
    results.set_selection_mode(gtk::SelectionMode::None);
    results.update_property(&[gtk::accessible::Property::Label("Search Results")]);
    let scroller = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&sidebar).build();
    let side = gtk::Stack::new();
    side.add_named(&scroller, Some("panels"));
    side.add_named(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&results).build(), Some("results"));
    let nothing = adw::StatusPage::builder().icon_name("edit-find-symbolic").title("No Results Found").description("Try a different search").build();
    nothing.add_css_class("compact");
    side.add_named(&nothing, Some("none"));
    side_view.set_content(Some(&side));
    let advanced = gtk::Switch::builder().active(cfg.advanced.on()).valign(gtk::Align::Center).build();
    let label = gtk::Label::builder().label("_Advanced Settings").use_underline(true).mnemonic_widget(&advanced).hexpand(true).xalign(0.0).build();
    let bar = gtk::Box::builder().spacing(12).margin_top(12).margin_bottom(12).margin_start(18).margin_end(18).build();
    bar.append(&label);
    bar.append(&advanced);
    side_view.add_bottom_bar(&bar);
    let c = cfg.clone();
    advanced.connect_active_notify(move |s| c.advanced.set(s.is_active()));

    let split = adw::NavigationSplitView::new();
    split.set_sidebar(Some(&adw::NavigationPage::new(&side_view, "Settings")));
    split.set_min_sidebar_width(220.0);
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&split));
    window.set_content(Some(&toasts));

    // narrow windows: sidebar and content become a stack
    let bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 620.0, adw::LengthUnit::Sp));
    bp.add_setter(&split, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(bp);

    let w = Rc::new(Window { window, split, sidebar, advanced, search: entry, search_bar, results, side, found: RefCell::default(), panels });
    let weak = Rc::downgrade(&w);
    w.sidebar.connect_row_selected(move |_, row| {
        let (Some(w), Some(row)) = (weak.upgrade(), row) else { return };
        let p = &w.panels[row.index() as usize];
        // row-selected also fires for the row that is already selected, and
        // libadwaita warns when the shown page is set again
        if w.split.content().as_ref() != Some(&p.page) {
            w.split.set_content(Some(&p.page));
        }
        w.split.set_show_content(true);
        (p.refresh)();
        // in sight, also when the window has yet to be laid out
        row.add_tick_callback(|row, _| {
            if row.height() == 0 {
                return glib::ControlFlow::Continue;
            }
            if let Some(v) = row.ancestor(gtk::Viewport::static_type()).and_downcast::<gtk::Viewport>().filter(|_| row.is_selected()) {
                v.scroll_to(row, None);
            }
            glib::ControlFlow::Break
        });
    });
    let weak = Rc::downgrade(&w);
    w.search.connect_search_changed(move |_| {
        if let Some(w) = weak.upgrade() {
            w.look();
        }
    });
    let weak = Rc::downgrade(&w);
    w.search_bar.connect_search_mode_enabled_notify(move |_| {
        if let Some(w) = weak.upgrade() {
            w.look();
        }
    });
    let weak = Rc::downgrade(&w);
    w.search.connect_activate(move |_| {
        if let Some(w) = weak.upgrade() {
            // Enter can be faster than the search
            w.look();
            w.go(0);
        }
    });
    let weak = Rc::downgrade(&w);
    w.results.connect_row_activated(move |_, r| {
        if let Some(w) = weak.upgrade() {
            w.go(r.index() as usize);
        }
    });
    for (i, _) in w.panels.iter().enumerate().filter(|(_, p)| panels::is_advanced(&p.id)) {
        let weak = Rc::downgrade(&w);
        cfg.advanced.follow(move |on| {
            let Some(w) = weak.upgrade() else { return };
            let Some(row) = w.sidebar.row_at_index(i as i32) else { return };
            row.set_visible(on);
            if !on && row.is_selected() {
                w.show(panels::DEFAULT);
            }
        });
    }
    w.show(panels::DEFAULT);
    // the panels' callbacks only hold weak references: the window keeps
    // the state alive until it is destroyed
    let keep = RefCell::new(Some(w.clone()));
    w.window.connect_destroy(move |_| drop(keep.take()));
    w
}

/// A preferences page in a navigation page with a header bar: what every
/// panel shows.
pub fn page(title: &str, content: &adw::PreferencesPage, top: Option<&gtk::Widget>) -> adw::NavigationPage {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    if let Some(t) = top {
        view.add_top_bar(t);
    }
    view.set_content(Some(content));
    adw::NavigationPage::new(&view, title)
}

pub fn group(title: &str, description: &str) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder().title(title).build();
    if !description.is_empty() {
        g.set_description(Some(description));
    }
    g
}

/// A row showing `value` on its right (about pages).
pub fn info_row(title: &str, value: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).subtitle(value).subtitle_selectable(true).build();
    row.add_css_class("property");
    row
}

/// A row that goes somewhere.
pub fn next(title: &str, about: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).subtitle(about).activatable(true).build();
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row
}

/// How long ago that was.
pub fn ago(t: i64) -> String {
    match (glib::real_time() / 1_000_000 - t).max(0) / 60 {
        0..=1 => "Just now".into(),
        m @ 2..=59 => format!("{m} minutes ago"),
        60..=119 => "An hour ago".into(),
        m @ 120..=2879 => format!("{} hours ago", m / 60),
        m => format!("{} days ago", m / 1440),
    }
}

/// The logo of a company, from its file. Some have another one for the dark
/// style.
pub fn logo(light: &'static [u8], dark: Option<&'static [u8]>) -> gtk::Image {
    let image = gtk::Image::builder().pixel_size(24).build();
    let show = move |i: &gtk::Image, is_dark: bool| i.set_from_gicon(&gio::BytesIcon::new(&glib::Bytes::from_static(dark.filter(|_| is_dark).unwrap_or(light))));
    let style = adw::StyleManager::default();
    show(&image, style.is_dark());
    if dark.is_some() {
        let i = image.downgrade();
        style.connect_dark_notify(move |s| if let Some(i) = i.upgrade() {
            show(&i, s.is_dark());
        });
    }
    image
}

pub fn button(label: &str, style: &str) -> gtk::Button {
    let b = gtk::Button::with_label(label);
    b.set_valign(gtk::Align::Center);
    if !style.is_empty() {
        b.add_css_class(style);
    }
    b
}

/// The toast overlay of the window, for one-line feedback.
pub fn toast(widget: &impl IsA<gtk::Widget>, text: &str) {
    if let Some(o) = widget.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
        o.add_toast(adw::Toast::new(&glib::markup_escape_text(text)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::FakeSys;

    #[test]
    fn config_from_env() {
        let f = Rc::new(FakeSys::new());
        let c = Config::from_env(f.clone(), real_spawn());
        assert_eq!(c.helper, ["pkexec", "/usr/bin/splash-update"]);
        assert_eq!(c.devices, ["pkexec", "/usr/bin/splash-devices"]);
        assert_eq!((c.curl.as_str(), c.reboot.clone()), ("curl", vec!["systemctl".to_string(), "reboot".to_string()]));
        assert_eq!(c.cache, PathBuf::from("/tmp/.cache/splashos-updates"));
        f.set_env("HOME", "/home/u");
        assert_eq!(Config::from_env(f.clone(), real_spawn()).cache, PathBuf::from("/home/u/.cache/splashos-updates"));
        f.set_env("XDG_CACHE_HOME", "/c");
        f.set_env("SPLASH_SETTINGS_HELPER", "sudo -n ./splash-update");
        f.set_env("SPLASH_SETTINGS_CURL", "./fake-curl");
        f.set_env("SPLASH_SETTINGS_REBOOT", "echo reboot");
        let c = Config::from_env(f, real_spawn());
        assert_eq!(c.cache, PathBuf::from("/c/splashos-updates"));
        assert_eq!(c.helper, ["sudo", "-n", "./splash-update"]);
        assert_eq!(c.curl, "./fake-curl");
        assert_eq!(c.reboot, ["echo", "reboot"]);
    }
}
