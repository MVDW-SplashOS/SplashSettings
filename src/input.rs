//! Keyboard, mouse and touchpad: GNOME's own keys (gsettings), which
//! SplashShell hands to Wayfire (its src/input.rs), the keyboard layouts
//! there are (XKB's list), and Wayfire's shortcuts in words.

use crate::gui::Config;
use crate::sys::Sys;
use gtk::glib::{self, variant::ToVariant, Variant, VariantTy};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

pub const SOURCES: &str = "org.gnome.desktop.input-sources";
pub const KEYBOARD: &str = "org.gnome.desktop.peripherals.keyboard";
pub const MOUSE: &str = "org.gnome.desktop.peripherals.mouse";
pub const TOUCHPAD: &str = "org.gnome.desktop.peripherals.touchpad";
/// XKB has no room for more at once.
pub const MAX_LAYOUTS: usize = 4;

/// ("xkb", "us+dvorak"); other kinds (ibus) are kept, not shown as layouts
pub type Source = (String, String);

// ---- gsettings ------------------------------------------------------------------

/// The keys of a schema (or "schema:/path/") and their values.
pub struct Values(HashMap<String, String>);

impl Values {
    pub fn read(sys: &dyn Sys, schema: &str) -> Values {
        let out = sys.run("gsettings", &["list-recursively", schema]);
        let name = schema.split(':').next().unwrap_or(schema);
        Values(out.stdout.lines().filter_map(|l| l.strip_prefix(name)?.trim_start().split_once(' ')).map(|(k, v)| (k.into(), v.trim().into())).collect())
    }

    fn get<T: glib::variant::FromVariant + glib::variant::StaticVariantType>(&self, key: &str) -> Option<T> {
        Variant::parse(Some(&T::static_variant_type()), self.0.get(key)?).ok()?.get()
    }

    pub fn has(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    pub fn value(&self, key: &str, kind: &VariantTy) -> Option<Variant> {
        Variant::parse(Some(kind), self.0.get(key)?).ok()
    }

    pub fn flag(&self, key: &str, default: bool) -> bool {
        self.get(key).unwrap_or(default)
    }

    pub fn text(&self, key: &str) -> String {
        self.get(key).unwrap_or_default()
    }

    pub fn speed(&self, key: &str) -> f64 {
        self.get(key).unwrap_or(0.0)
    }

    pub fn number(&self, key: &str, default: u32) -> u32 {
        self.get(key).unwrap_or(default)
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        self.get(key).unwrap_or_default()
    }

    pub fn sources(&self) -> Vec<Source> {
        self.get("sources").unwrap_or_default()
    }
}

/// Changes to the keys. A slider says so many times a second: only where it
/// comes to rest is written.
pub struct Writer {
    cfg: Rc<Config>,
    waiting: Rc<RefCell<HashMap<(String, String), glib::SourceId>>>,
}

impl Writer {
    pub fn new(cfg: &Rc<Config>) -> Rc<Writer> {
        Rc::new(Writer { cfg: cfg.clone(), waiting: Rc::default() })
    }

    /// Did it work?
    pub fn set(&self, schema: &str, key: &str, value: &Variant) -> bool {
        self.cfg.sys.run("gsettings", &["set", schema, key, &value.print(false)]).ok
    }

    pub fn soon(&self, schema: &str, key: &str, value: Variant) {
        let id = (schema.to_string(), key.to_string());
        let (cfg, waiting, i) = (self.cfg.clone(), self.waiting.clone(), id.clone());
        let source = glib::timeout_add_local_once(Duration::from_millis(150), move || {
            waiting.borrow_mut().remove(&i);
            cfg.sys.run("gsettings", &["set", &i.0, &i.1, &value.print(false)]);
        });
        if let Some(old) = self.waiting.borrow_mut().insert(id, source) {
            old.remove();
        }
    }
}

pub fn sources_value(sources: &[Source]) -> Variant {
    if sources.is_empty() {
        return Variant::parse(Some(VariantTy::new("a(ss)").expect("a type")), "[]").expect("an empty list");
    }
    sources.to_vec().to_variant()
}

// ---- layouts --------------------------------------------------------------------

/// Every layout and variant: ("us+dvorak", "English (Dvorak)"), by name.
pub fn parse_layouts(lst: &str) -> Vec<(String, String)> {
    let mut section = "";
    let mut all = Vec::new();
    for line in lst.lines() {
        if let Some(s) = line.strip_prefix('!') {
            section = s.trim();
            continue;
        }
        let Some((id, name)) = line.trim().split_once(char::is_whitespace) else { continue };
        let name = name.trim();
        match section {
            // ("custom" is a place for one's own file, which is not there)
            "layout" if id != "custom" => all.push((id.to_string(), name.to_string())),
            "variant" => {
                if let Some((layout, name)) = name.split_once(": ") {
                    all.push((format!("{layout}+{id}"), name.to_string()));
                }
            }
            _ => {}
        }
    }
    all.sort_by_key(|(_, name)| name.to_lowercase());
    all
}

pub fn read_layouts(sys: &dyn Sys) -> Vec<(String, String)> {
    parse_layouts(&sys.read("/usr/share/X11/xkb/rules/evdev.lst").unwrap_or_default())
}

/// "us,fr" and "dvorak," → ["us+dvorak", "fr"]
pub fn pair(layouts: &str, variants: &str) -> Vec<String> {
    let mut variants = variants.split(',');
    let of = |l: &str, v: &str| if v.is_empty() { l.to_string() } else { format!("{l}+{v}") };
    layouts.split(',').map(|l| (l, variants.next().unwrap_or(""))).filter(|(l, _)| !l.is_empty()).map(|(l, v)| of(l, v)).collect()
}

/// The other way around, for localectl.
pub fn unpair(ids: &[String]) -> (String, String) {
    let split: Vec<(&str, &str)> = ids.iter().map(|i| i.split_once('+').unwrap_or((i, ""))).collect();
    let join = |v: Vec<&str>| if v.iter().all(|v| v.is_empty()) { String::new() } else { v.join(",") };
    (join(split.iter().map(|s| s.0).collect()), join(split.iter().map(|s| s.1).collect()))
}

/// The layouts of the login screen (what systemd-localed wrote).
pub fn login_layouts(conf: &str) -> Vec<String> {
    let option = |name: &str| {
        conf.lines().find_map(|l| {
            let mut quoted = l.trim().strip_prefix("Option")?.split('"');
            (quoted.nth(1)? == name).then(|| quoted.nth(1).unwrap_or("").to_string())
        })
    };
    let ids = pair(&option("XkbLayout").unwrap_or_default(), &option("XkbVariant").unwrap_or_default());
    if ids.is_empty() { vec!["us".into()] } else { ids }
}

// ---- touchpad -------------------------------------------------------------------

/// Is there one? (udev's own notes about the input devices)
pub fn has_touchpad(root: &std::path::Path) -> bool {
    let Ok(dir) = std::fs::read_dir(root.join("run/udev/data")) else { return false };
    dir.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("c13:"))
        .any(|e| std::fs::read_to_string(e.path()).is_ok_and(|s| s.lines().any(|l| l == "E:ID_INPUT_TOUCHPAD=1")))
}

// ---- shortcuts ------------------------------------------------------------------

/// What Wayfire's options do, in groups.
pub const SHORTCUTS: [(&str, &[(&str, &str)]); 6] = [
    (
        "Desktop",
        &[
            ("command/always_binding_overview", "Show the Overview"),
            ("command/always_binding_apps", "Show All Apps"),
            ("command/always_binding_run", "Search"),
            ("command/always_binding_quick_settings", "Open Quick Settings"),
            ("command/always_binding_calendar", "Open the Calendar and Notifications"),
            ("command/always_binding_passwords", "Fill In a Password"),
            ("command/always_binding_dash_1", "Open the First App of the Dash"),
            ("command/always_binding_terminal", "Open a Terminal"),
        ],
    ),
    (
        "Windows",
        &[
            ("switcher/next_view", "Switch Windows"),
            ("switcher/prev_view", "Switch Windows Backwards"),
            ("core/close_top_view", "Close Window"),
            ("wm-actions/toggle_maximize", "Maximize or Restore Window"),
            ("wm-actions/minimize", "Minimize Window"),
            ("wm-actions/toggle_fullscreen", "Fullscreen"),
            ("grid/slot_l", "Tile Window to the Left"),
            ("grid/slot_r", "Tile Window to the Right"),
            ("grid/restore", "Restore Window"),
        ],
    ),
    // only listed while Desktop > Tile Windows is on
    (
        "Tiling",
        &[
            ("splash-tiling/focus_left", "Go to the Window on the Left"),
            ("splash-tiling/focus_right", "Go to the Window on the Right"),
            ("splash-tiling/focus_up", "Go to the Window Above"),
            ("splash-tiling/focus_down", "Go to the Window Below"),
            ("splash-tiling/move_left", "Change Places with the Window on the Left"),
            ("splash-tiling/move_right", "Change Places with the Window on the Right"),
            ("splash-tiling/move_up", "Change Places with the Window Above"),
            ("splash-tiling/move_down", "Change Places with the Window Below"),
            ("splash-tiling/toggle", "Let a Window Float, or Tile It"),
        ],
    ),
    (
        "Workspaces",
        &[
            ("vswitch/binding_left", "Previous Workspace"),
            ("vswitch/binding_right", "Next Workspace"),
            ("vswitch/with_win_left", "Move Window to the Previous Workspace"),
            ("vswitch/with_win_right", "Move Window to the Next Workspace"),
        ],
    ),
    (
        "Screenshots",
        &[
            ("command/always_binding_screenshot", "Take a Screenshot"),
            ("command/always_binding_screenshot_screen", "Screenshot of the Screen"),
            ("command/always_binding_screenshot_window", "Screenshot of the Window"),
            ("command/always_binding_record", "Record the Screen"),
        ],
    ),
    (
        "Typing",
        &[
            ("splash-windows/copy", "Copy"),
            ("splash-windows/cut", "Cut"),
            ("splash-windows/paste", "Paste"),
            ("input/xkb_options", "Switch Keyboard Layout"),
        ],
    ),
];

fn key(name: &str) -> Option<String> {
    let k = name.strip_prefix("KEY_")?;
    Some(match k {
        "SYSRQ" => "Print".into(),
        "LEFT" | "RIGHT" | "UP" | "DOWN" | "TAB" | "HOME" | "END" | "DELETE" | "INSERT" => format!("{}{}", &k[..1], k[1..].to_lowercase()),
        "PAGEUP" => "Page_Up".into(),
        "PAGEDOWN" => "Page_Down".into(),
        "SPACE" => "space".into(),
        "ENTER" => "Return".into(),
        "ESC" => "Escape".into(),
        _ if k.len() == 1 => k.to_lowercase(),
        _ if k.strip_prefix('F').is_some_and(|n| n.parse::<u8>().is_ok()) => k.into(),
        _ => return None,
    })
}

/// "<super> KEY_Q | <alt> KEY_F4" → "<Super>q <Alt>F4", for GtkShortcutLabel;
/// gestures and corners are left out.
pub fn accelerators(binding: &str) -> Vec<String> {
    let one = |b: &str| -> Option<String> {
        let (mut mods, mut last) = (Vec::new(), None);
        for w in b.split_whitespace() {
            match w {
                "<super>" => mods.push("Super"),
                "<alt>" => mods.push("Alt"),
                "<ctrl>" => mods.push("Control"),
                "<shift>" => mods.push("Shift"),
                _ if last.is_none() => last = Some(key(w)?),
                _ => return None,
            }
        }
        match (last, mods.as_slice()) {
            (Some(k), _) => Some(format!("{}{k}", mods.iter().map(|m| format!("<{m}>")).collect::<String>())),
            (None, ["Super"]) => Some("Super_L".into()),
            _ => None,
        }
    };
    binding.split('|').filter_map(one).collect()
}

/// The shortcuts as they are now: group → (title, accelerators).
pub fn shortcuts(wayfire: &crate::wayfire::Call) -> Vec<(&'static str, Vec<(&'static str, Vec<String>)>)> {
    let ask = |option: &str| wayfire("wayfire/get-config-option", serde_json::json!({ "option": option }))?["value"].as_str().map(String::from);
    let keys = |option: &str| match (option, ask(option)) {
        ("input/xkb_options", Some(o)) => if o.split(',').any(|o| o == "grp:win_space_toggle") { vec!["<Super>space".to_string()] } else { Vec::new() },
        (_, b) => accelerators(&b.unwrap_or_default()),
    };
    let tiling = ask("splash-tiling/enabled").as_deref() == Some("true");
    SHORTCUTS
        .iter()
        .filter(|(group, _)| *group != "Tiling" || tiling)
        .map(|(group, all)| (*group, all.iter().map(|(o, title)| (*title, keys(o))).filter(|(_, k)| !k.is_empty()).collect::<Vec<_>>()))
        .filter(|(_, all)| !all.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::{FakeSys, Out};

    #[test]
    fn layouts() {
        let lst = "! model\n  pc105  Generic\n! layout\n  us              English (US)\n  be              Belgian\n  custom          A user-defined custom Layout\n\n! variant\n  dvorak          us: English (Dvorak)\n  odd\n! option\n  grp  Switching\n";
        let all = parse_layouts(lst);
        let ids: Vec<(&str, &str)> = all.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(ids, [("be", "Belgian"), ("us+dvorak", "English (Dvorak)"), ("us", "English (US)")]);
        let two = pair("us,fr", "dvorak,");
        assert_eq!(two, ["us+dvorak", "fr"]);
        assert_eq!(unpair(&two), ("us,fr".into(), "dvorak,".into()));
        assert_eq!(unpair(&["us".into(), "fr".into()]), ("us,fr".into(), String::new()));
        assert!(pair("", "").is_empty());
        assert_eq!(login_layouts("Section \"InputClass\"\n  Option \"XkbLayout\" \"us,be\"\n  Option \"XkbVariant\" \",nodeadkeys\"\n"), ["us", "be+nodeadkeys"]);
        assert_eq!(login_layouts(""), ["us"]);
    }

    #[test]
    fn values() {
        let sys = FakeSys::new();
        sys.on(&format!("gsettings list-recursively {SOURCES}"), Out::ok(&format!("{SOURCES} sources [('xkb', 'us'), ('xkb', 'be')]\n{SOURCES} xkb-options @as []\n{SOURCES} n uint32 7\n{SOURCES} speed -0.5\n{SOURCES} odd (\n")));
        let v = Values::read(&sys, SOURCES);
        assert_eq!(v.sources(), [("xkb".to_string(), "us".to_string()), ("xkb".to_string(), "be".to_string())]);
        assert_eq!((v.list("xkb-options").len(), v.number("n", 1), v.speed("speed"), v.flag("odd", true)), (0, 7, -0.5, true));
        assert_eq!(sources_value(&v.sources()).print(false), "[('xkb', 'us'), ('xkb', 'be')]");
        assert_eq!(sources_value(&[]).print(false), "[]");
    }

    #[test]
    fn keys() {
        assert_eq!(accelerators("<super> KEY_Q | <alt> KEY_F4"), ["<Super>q", "<Alt>F4"]);
        assert_eq!(accelerators("<super> | hotspot top-left 1x1 0"), ["Super_L"]);
        assert_eq!(accelerators("<shift> KEY_SYSRQ"), ["<Shift>Print"]);
        assert_eq!(accelerators("<alt> <ctrl> KEY_PAGEUP"), ["<Alt><Control>Page_Up"]);
        assert!(accelerators("none").is_empty() && accelerators("").is_empty() && accelerators("<super> BTN_LEFT").is_empty() && accelerators("swipe up 3").is_empty());
    }
}
