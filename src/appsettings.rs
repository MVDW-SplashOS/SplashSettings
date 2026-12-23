//! Settings of other apps: what an app declares, where Settings finds it,
//! and the file the values go to. The developer manual has the format
//! (manual repo, developer-manual/settings.md); change both together.
//!
//! An app installs `share/splashos/settings/<app id>.json` (for a Flatpak in
//! `/app/share`). Settings writes the user's choices to
//! `splashos/settings/<app id>.json` below the XDG_CONFIG_HOME the app sees
//! itself: `~/.config` for an app of the system, `~/.var/app/<id>/config`
//! for a Flatpak. Only keys the user changed are in that file; the app takes
//! the default from its own declaration for the rest.
//!
//! The declaration comes from the app, so it is checked: unknown types and
//! broken settings are left out (with a note on stderr), texts are never
//! markup, and sizes are capped.

use crate::sys::Sys;
use gtk::{gio, glib};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// The version of the format this Settings understands.
pub const API: i64 = 1;
pub const MAX_FILE_BYTES: u64 = 64 * 1024;
const MAX_TEXT: usize = 300;
const MAX_SETTINGS: usize = 100;
const MAX_CHOICES: usize = 50;
/// The most a "lines" value may hold (the values file is capped too).
pub const MAX_LINES_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub value: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Switch,
    Choice(Vec<Choice>),
    Text,
    /// several lines of text (one string with newlines), edited in a box;
    /// `monospace` for code-like text such as rules
    Lines { monospace: bool, placeholder: String },
    /// text shown as dots; it has no default, and the values file is only
    /// readable by the user
    Password,
    Number { min: f64, max: f64, step: f64, digits: u32 },
    /// a button: activates `action` of the app over D-Bus
    Action { action: String, target: Option<String>, button: String, confirm: Option<String>, destructive: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    /// the key in the values file; empty for an action
    pub key: String,
    pub title: String,
    pub subtitle: String,
    pub kind: Kind,
    pub default: Value,
    /// the row can only be used while every one of these has this value
    pub enabled_when: Vec<(String, Value)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub title: String,
    pub description: String,
    pub settings: Vec<Setting>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Declaration {
    pub groups: Vec<Group>,
    /// an action of the app run after every change, with the key as target
    /// (so an app that is not running hears of it)
    pub changed_action: Option<String>,
    /// what was left out, and why
    pub problems: Vec<String>,
}

/// A text in the user's language: a plain string, or an object of
/// languages (`{"en": "Stop", "nl": "Halte"}`) with "en" as the fallback.
fn text(v: Option<&Value>, langs: &[String]) -> Option<String> {
    let s = match v? {
        Value::String(s) => s.clone(),
        Value::Object(m) => langs
            .iter()
            .find_map(|l| m.get(l))
            .or_else(|| m.get("en"))
            .or_else(|| m.values().next())?
            .as_str()?
            .to_string(),
        _ => return None,
    };
    Some(s.chars().take(MAX_TEXT).collect())
}

fn valid_key(k: &str) -> bool {
    !k.is_empty() && k.len() <= 64 && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.".contains(c))
}

fn number(v: Option<&Value>) -> Option<f64> {
    v?.as_f64().filter(|n| n.is_finite())
}

impl Declaration {
    /// Read a declaration; `langs` are the user's languages, best first
    /// (glib::language_names()).
    pub fn parse(json: &str, langs: &[String]) -> Result<Declaration, String> {
        let root: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let root = root.as_object().ok_or("not a JSON object")?;
        match root.get("api").and_then(Value::as_i64) {
            Some(API) => {}
            Some(n) => return Err(format!("api {n} is not supported (this Settings knows api {API})")),
            None => return Err("\"api\" is missing".into()),
        }
        let mut d = Declaration::default();
        match root.get("changed_action") {
            None => {}
            Some(Value::String(a)) if valid_action(a) => d.changed_action = Some(a.clone()),
            Some(_) => d.problems.push("changed_action is not a valid action name".into()),
        }
        let mut keys: Vec<String> = Vec::new();
        let mut count = 0;
        for (gi, g) in root.get("groups").and_then(Value::as_array).ok_or("\"groups\" is missing")?.iter().enumerate() {
            let mut group = Group {
                title: text(g.get("title"), langs).unwrap_or_default(),
                description: text(g.get("description"), langs).unwrap_or_default(),
                settings: Vec::new(),
            };
            for (si, s) in g.get("settings").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]).iter().enumerate() {
                if count == MAX_SETTINGS {
                    d.problems.push(format!("more than {MAX_SETTINGS} settings: the rest is left out"));
                    break;
                }
                match Setting::parse(s, langs) {
                    Ok(setting) if !setting.key.is_empty() && keys.contains(&setting.key) => {
                        d.problems.push(format!("group {gi}, setting {si}: key \"{}\" is used twice", setting.key))
                    }
                    Ok(setting) => {
                        if !setting.key.is_empty() {
                            keys.push(setting.key.clone());
                        }
                        count += 1;
                        group.settings.push(setting);
                    }
                    Err(e) => d.problems.push(format!("group {gi}, setting {si}: {e}")),
                }
            }
            if !group.settings.is_empty() {
                d.groups.push(group);
            }
        }
        // enabled_when may only name settings that exist
        for g in &mut d.groups {
            for s in &mut g.settings {
                let before = s.enabled_when.len();
                s.enabled_when.retain(|(k, _)| keys.contains(k));
                if s.enabled_when.len() != before {
                    d.problems.push(format!("\"{}\": enabled_when names a setting that does not exist", s.title));
                }
            }
        }
        Ok(d)
    }

    pub fn settings(&self) -> impl Iterator<Item = &Setting> {
        self.groups.iter().flat_map(|g| g.settings.iter())
    }

    pub fn setting(&self, key: &str) -> Option<&Setting> {
        self.settings().find(|s| !s.key.is_empty() && s.key == key)
    }

    /// The value of `key`: the user's when it fits the setting, else the
    /// default.
    pub fn value(&self, key: &str, values: &Map<String, Value>) -> Value {
        let Some(s) = self.setting(key) else { return Value::Null };
        values.get(key).filter(|v| s.accepts(v)).cloned().unwrap_or_else(|| s.default.clone())
    }

    /// May `setting` be changed, given these values?
    pub fn enabled(&self, setting: &Setting, values: &Map<String, Value>) -> bool {
        setting.enabled_when.iter().all(|(k, want)| &self.value(k, values) == want)
    }
}

impl Setting {
    fn parse(s: &Value, langs: &[String]) -> Result<Setting, String> {
        let kind = s.get("type").and_then(Value::as_str).ok_or("\"type\" is missing")?;
        let title = text(s.get("title"), langs).filter(|t| !t.is_empty()).ok_or("\"title\" is missing")?;
        let subtitle = text(s.get("subtitle"), langs).unwrap_or_default();
        let key = match kind {
            "action" => String::new(),
            _ => {
                let k = s.get("key").and_then(Value::as_str).ok_or("\"key\" is missing")?;
                if !valid_key(k) {
                    return Err(format!("key \"{k}\": use a-z, 0-9, - _ . (at most 64)"));
                }
                k.to_string()
            }
        };
        let given = s.get("default");
        let (kind, default) = match kind {
            "switch" => (Kind::Switch, Value::Bool(given.and_then(Value::as_bool).unwrap_or(false))),
            "text" => (Kind::Text, Value::String(given.and_then(Value::as_str).unwrap_or("").to_string())),
            "lines" => {
                let monospace = s.get("monospace").and_then(Value::as_bool).unwrap_or(false);
                let placeholder = text(s.get("placeholder"), langs).unwrap_or_default();
                let default: String = given.and_then(Value::as_str).unwrap_or("").chars().take(MAX_LINES_BYTES / 4).collect();
                (Kind::Lines { monospace, placeholder }, Value::String(default))
            }
            "password" => (Kind::Password, Value::String(String::new())),
            "choice" => {
                let mut choices: Vec<Choice> = Vec::new();
                for c in s.get("choices").and_then(Value::as_array).ok_or("\"choices\" is missing")?.iter().take(MAX_CHOICES) {
                    let value = c.get("value").and_then(Value::as_str).ok_or("a choice without \"value\"")?;
                    let title = text(c.get("title"), langs).unwrap_or_else(|| value.to_string());
                    if choices.iter().any(|x| x.value == value) {
                        return Err(format!("choice \"{value}\" is there twice"));
                    }
                    choices.push(Choice { value: value.into(), title });
                }
                let first = choices.first().ok_or("no choices")?.value.clone();
                let default = given.and_then(Value::as_str).filter(|d| choices.iter().any(|c| c.value == *d)).map_or(first, String::from);
                (Kind::Choice(choices), Value::String(default))
            }
            "number" => {
                let min = number(s.get("min")).unwrap_or(0.0);
                let max = number(s.get("max")).unwrap_or(100.0);
                let step = number(s.get("step")).unwrap_or(1.0);
                if min >= max || step <= 0.0 {
                    return Err("needs min < max and step > 0".into());
                }
                let digits = s.get("digits").and_then(Value::as_u64).unwrap_or(0).min(6) as u32;
                let default = number(given).unwrap_or(min).clamp(min, max);
                (Kind::Number { min, max, step, digits }, json_number(default, digits))
            }
            "action" => {
                let action = s.get("action").and_then(Value::as_str).filter(|a| valid_action(a)).ok_or("\"action\" is missing or not a valid action name")?;
                let target = s.get("target").and_then(Value::as_str).map(String::from);
                let button = text(s.get("button"), langs).filter(|b| !b.is_empty()).unwrap_or_else(|| title.clone());
                let confirm = text(s.get("confirm"), langs).filter(|c| !c.is_empty());
                let destructive = s.get("style").and_then(Value::as_str) == Some("destructive");
                (Kind::Action { action: action.into(), target, button, confirm, destructive }, Value::Null)
            }
            other => return Err(format!("unknown type \"{other}\"")),
        };
        let enabled_when = match s.get("enabled_when") {
            None => Vec::new(),
            Some(Value::Object(m)) => m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            Some(_) => return Err("enabled_when must be an object".into()),
        };
        Ok(Setting { key, title, subtitle, kind, default, enabled_when })
    }

    /// Does `v` fit this setting?
    pub fn accepts(&self, v: &Value) -> bool {
        match (&self.kind, v) {
            (Kind::Switch, Value::Bool(_)) | (Kind::Text | Kind::Password, Value::String(_)) => true,
            (Kind::Lines { .. }, Value::String(s)) => s.len() <= MAX_LINES_BYTES,
            (Kind::Choice(cs), Value::String(s)) => cs.iter().any(|c| &c.value == s),
            (Kind::Number { min, max, .. }, Value::Number(n)) => n.as_f64().is_some_and(|n| (*min..=*max).contains(&n)),
            _ => false,
        }
    }
}

/// GAction names: what g_action_name_is_valid allows.
fn valid_action(a: &str) -> bool {
    !a.is_empty() && a.len() <= 64 && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

/// A number as JSON: whole numbers without ".0" when there are no digits.
pub fn json_number(n: f64, digits: u32) -> Value {
    if digits == 0 && n.fract() == 0.0 && n.abs() < 1e15 {
        Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

// ---------------------------------------------------------------------------
// Values

fn read_small(path: &Path) -> Option<String> {
    if std::fs::metadata(path).ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// The values the user set. A missing or broken file is no values.
pub fn read_values(path: &Path) -> Map<String, Value> {
    read_small(path).and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

/// Set one value, keeping the others. The new file replaces the old one in
/// one step (the app never reads half a file).
pub fn write_value(path: &Path, key: &str, value: Value) -> Result<(), String> {
    let mut values = read_values(path);
    values.insert(key.to_string(), value);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(&Value::Object(values)).map_err(|e| e.to_string())?;
    // only the user reads it: it may hold passwords
    glib::file_set_contents_full(path, format!("{text}\n").as_bytes(), glib::FileSetContentsFlags::CONSISTENT, 0o600)
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Finding the apps

/// The XDG directories, as Settings sees them.
#[derive(Clone, Debug, PartialEq)]
pub struct Dirs {
    pub home: PathBuf,
    pub user_data: PathBuf,
    pub system_data: Vec<PathBuf>,
    pub user_config: PathBuf,
}

impl Dirs {
    pub fn from_sys(sys: &dyn Sys) -> Dirs {
        let home = PathBuf::from(sys.env("HOME").filter(|h| !h.is_empty()).unwrap_or_else(|| "/".into()));
        let xdg = |var: &str, fallback: &str| sys.env(var).filter(|v| v.starts_with('/')).map(PathBuf::from).unwrap_or_else(|| home.join(fallback));
        let system = sys.env("XDG_DATA_DIRS").filter(|v| !v.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        Dirs {
            user_data: xdg("XDG_DATA_HOME", ".local/share"),
            user_config: xdg("XDG_CONFIG_HOME", ".config"),
            system_data: system.split(':').filter(|d| d.starts_with('/')).map(PathBuf::from).collect(),
            home,
        }
    }
}

/// An app that declares settings.
#[derive(Clone, Debug)]
pub struct App {
    /// the desktop file's id, without ".desktop"
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub declaration: PathBuf,
    pub values: PathBuf,
    /// the D-Bus name of the app (its Flatpak id or its desktop id)
    pub bus_name: String,
}

impl App {
    /// The object path a GApplication exports its actions at.
    pub fn object_path(&self) -> String {
        format!("/{}", self.bus_name.replace('.', "/").replace('-', "_"))
    }

    pub fn gicon(&self) -> gio::Icon {
        match self.icon.as_deref() {
            Some(i) if i.starts_with('/') => gio::FileIcon::new(&gio::File::for_path(i)).into(),
            Some(i) => gio::ThemedIcon::new(i).into(),
            None => gio::ThemedIcon::new("application-x-executable").into(),
        }
    }

    pub fn load(&self) -> Result<Declaration, String> {
        let text = read_small(&self.declaration).ok_or_else(|| format!("{}: cannot read it (or larger than 64 KiB)", self.declaration.display()))?;
        let langs: Vec<String> = glib::language_names().iter().map(|l| l.to_string()).collect();
        Declaration::parse(&text, &langs).map_err(|e| format!("{}: {e}", self.declaration.display()))
    }
}

fn folder(share: &Path) -> PathBuf {
    share.join("splashos/settings")
}

/// Where the declaration of `id` can be, best first: the user's own (to try
/// things out), the Flatpak's files (Flatpak only exports the desktop file
/// and icons; the rest is next to the exports), the system's.
pub fn declarations(id: &str, desktop: &Path, flatpak: Option<&str>, dirs: &Dirs) -> Vec<PathBuf> {
    let mut shares = vec![dirs.user_data.clone()];
    if let Some(app) = flatpak {
        if let Some(root) = desktop.ancestors().find(|d| d.ends_with("exports/share")).and_then(|e| e.ancestors().nth(2)) {
            shares.push(root.join("app").join(app).join("current/active/files/share"));
        }
    }
    shares.extend(dirs.system_data.iter().cloned());
    shares.iter().map(|s| folder(s).join(format!("{id}.json"))).collect()
}

/// Where the app keeps the values: below the XDG_CONFIG_HOME it sees.
pub fn values_path(id: &str, flatpak: Option<&str>, dirs: &Dirs) -> PathBuf {
    let config = match flatpak {
        Some(app) => dirs.home.join(".var/app").join(app).join("config"),
        None => dirs.user_config.clone(),
    };
    folder(&config).join(format!("{id}.json"))
}

/// Every installed app with a settings declaration, by name.
pub fn discover(dirs: &Dirs) -> Vec<App> {
    let mut seen: Vec<String> = Vec::new();
    let mut apps = Vec::new();
    for share in std::iter::once(&dirs.user_data).chain(&dirs.system_data) {
        let Ok(entries) = std::fs::read_dir(share.join("applications")) else { continue };
        let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "desktop")).collect();
        files.sort();
        for desktop in files {
            let Some(id) = desktop.file_stem().and_then(|s| s.to_str()).map(String::from) else { continue };
            // the first desktop file of an id hides the others (XDG)
            if seen.contains(&id) {
                continue;
            }
            seen.push(id.clone());
            if let Some(app) = app(&id, &desktop, dirs) {
                apps.push(app);
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

/// A part of the system that declares settings but is no app one can start:
/// it has no desktop file, so its name and icon come from here.
pub fn part(id: &str, name: &str, icon: &str, dirs: &Dirs) -> Option<App> {
    let declaration = declarations(id, Path::new(""), None, dirs).into_iter().find(|p| p.is_file())?;
    Some(App { id: id.into(), name: name.into(), icon: Some(icon.into()), declaration, values: values_path(id, None, dirs), bus_name: id.into() })
}

fn app(id: &str, desktop: &Path, dirs: &Dirs) -> Option<App> {
    let kf = glib::KeyFile::new();
    kf.load_from_file(desktop, glib::KeyFileFlags::NONE).ok()?;
    const G: &str = "Desktop Entry";
    if kf.string(G, "Type").ok()? != "Application" || kf.boolean(G, "Hidden").unwrap_or(false) {
        return None;
    }
    let flatpak = kf.string(G, "X-Flatpak").ok().map(|s| s.to_string()).filter(|a| !a.contains('/') && !a.starts_with('.') && !a.is_empty());
    let declaration = declarations(id, desktop, flatpak.as_deref(), dirs).into_iter().find(|p| p.is_file())?;
    Some(App {
        id: id.to_string(),
        name: kf.locale_string(G, "Name", None).map(|n| n.to_string()).unwrap_or_else(|_| id.to_string()),
        icon: kf.string(G, "Icon").ok().map(|s| s.to_string()),
        declaration,
        values: values_path(id, flatpak.as_deref(), dirs),
        bus_name: flatpak.unwrap_or_else(|| id.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn en() -> Vec<String> {
        vec!["en".into()]
    }

    const TRAM: &str = r#"{
      "api": 1,
      "changed_action": "settings-changed",
      "groups": [
        { "title": {"en": "Departures", "nl": "Vertrek"}, "description": "What the icon shows",
          "settings": [
            { "key": "line", "type": "choice", "title": "Line", "default": "all",
              "choices": [ {"value": "all", "title": {"en": "All lines", "nl": "Alle lijnen"}}, {"value": "12"}, {"value": "3"} ] },
            { "key": "walk", "type": "number", "title": "Minutes to the stop", "min": 0, "max": 30, "default": 5 },
            { "key": "notify", "type": "switch", "title": "Warn me", "default": true },
            { "key": "message", "type": "text", "title": "Message", "default": "Run!", "enabled_when": {"notify": true} },
            { "type": "action", "title": "Departures now", "action": "refresh", "button": "Refresh" }
          ] }
      ]
    }"#;

    #[test]
    fn lines() {
        let d = Declaration::parse(
            r#"{"api": 1, "groups": [{"title": "T", "settings": [
                {"key": "rules", "type": "lines", "title": "Rules", "monospace": true, "placeholder": "One per line", "default": "a\nb"}]}]}"#,
            &en(),
        )
        .unwrap();
        let s = d.setting("rules").unwrap();
        assert_eq!(s.kind, Kind::Lines { monospace: true, placeholder: "One per line".into() });
        assert_eq!(s.default, json!("a\nb"));
        assert!(s.accepts(&json!("x\ny")));
        assert!(!s.accepts(&json!("x".repeat(MAX_LINES_BYTES + 1))));
        assert!(!s.accepts(&json!(3)));
    }

    #[test]
    fn parse_tram() {
        let d = Declaration::parse(TRAM, &en()).unwrap();
        assert_eq!(d.problems, Vec::<String>::new());
        assert_eq!(d.changed_action.as_deref(), Some("settings-changed"));
        let g = &d.groups[0];
        assert_eq!((g.title.as_str(), g.description.as_str(), g.settings.len()), ("Departures", "What the icon shows", 5));
        let Kind::Choice(cs) = &g.settings[0].kind else { panic!() };
        assert_eq!(cs.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["All lines", "12", "3"]);
        assert_eq!(g.settings[1].kind, Kind::Number { min: 0.0, max: 30.0, step: 1.0, digits: 0 });
        assert_eq!(g.settings[1].default, json!(5));
        assert_eq!(g.settings[3].enabled_when, vec![("notify".to_string(), json!(true))]);
        assert_eq!(
            g.settings[4].kind,
            Kind::Action { action: "refresh".into(), target: None, button: "Refresh".into(), confirm: None, destructive: false }
        );
        // a password: no default, kept as text
        let pw = Declaration::parse(r#"{"api": 1, "groups": [{"title": "T", "settings": [{"key": "pw", "type": "password", "title": "Password", "default": "leak"}]}]}"#, &en()).unwrap();
        let p = &pw.groups[0].settings[0];
        assert_eq!((&p.kind, &p.default), (&Kind::Password, &json!("")));
        assert!(p.accepts(&json!("x")) && !p.accepts(&json!(1)));
        // translated
        let nl = Declaration::parse(TRAM, &["nl_NL".into(), "nl".into(), "C".into()]).unwrap();
        assert_eq!(nl.groups[0].title, "Vertrek");
    }

    #[test]
    fn values_fall_back_to_defaults() {
        let d = Declaration::parse(TRAM, &en()).unwrap();
        let mut v = Map::new();
        assert_eq!(d.value("line", &v), json!("all"));
        v.insert("line".into(), json!("12"));
        v.insert("walk".into(), json!(99)); // out of range
        v.insert("notify".into(), json!("yes")); // wrong type
        assert_eq!((d.value("line", &v), d.value("walk", &v), d.value("notify", &v)), (json!("12"), json!(5), json!(true)));
        v.insert("line".into(), json!("7")); // not a choice
        assert_eq!(d.value("line", &v), json!("all"));
        assert_eq!(d.value("nope", &v), Value::Null);
        let message = d.setting("message").unwrap();
        assert!(d.enabled(message, &v));
        v.insert("notify".into(), json!(false));
        assert!(!d.enabled(message, &v));
    }

    #[test]
    fn bad_declarations() {
        assert!(Declaration::parse("[]", &en()).is_err());
        assert!(Declaration::parse(r#"{"groups": []}"#, &en()).unwrap_err().contains("api"));
        assert!(Declaration::parse(r#"{"api": 2, "groups": []}"#, &en()).unwrap_err().contains("api 2"));
        let d = Declaration::parse(
            r#"{"api": 1, "groups": [{"settings": [
                {"key": "a", "type": "slider", "title": "A"},
                {"key": "Bad Key", "type": "switch", "title": "B"},
                {"key": "c", "type": "switch"},
                {"key": "d", "type": "number", "title": "D", "min": 5, "max": 1},
                {"key": "e", "type": "choice", "title": "E", "choices": []},
                {"type": "action", "title": "F", "action": "has space"},
                {"key": "g", "type": "switch", "title": "G"},
                {"key": "g", "type": "text", "title": "G again"},
                {"key": "h", "type": "text", "title": "H", "enabled_when": {"missing": true}}
            ]}]}"#,
            &en(),
        )
        .unwrap();
        assert_eq!(d.settings().map(|s| s.key.as_str()).collect::<Vec<_>>(), ["g", "h"]);
        assert_eq!(d.problems.len(), 8, "{:?}", d.problems);
        assert!(d.setting("h").unwrap().enabled_when.is_empty());
    }

    #[test]
    fn numbers() {
        assert_eq!(json_number(5.0, 0), json!(5));
        assert_eq!(json_number(1.5, 0), json!(1.5));
        assert_eq!(json_number(2.0, 1), json!(2.0));
        let d = Declaration::parse(r#"{"api":1,"groups":[{"settings":[{"key":"z","type":"number","title":"Z","min":0.5,"max":3,"step":0.25,"digits":2,"default":9}]}]}"#, &en()).unwrap();
        assert_eq!(d.settings().next().unwrap().default, json!(3.0));
    }

    #[test]
    fn write_and_read_values() {
        let dir = std::env::temp_dir().join(format!("splash-appsettings-{}", std::process::id()));
        let path = dir.join("splashos/settings/com.example.Tram.json");
        assert!(read_values(&path).is_empty());
        write_value(&path, "line", json!("12")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        write_value(&path, "walk", json!(3)).unwrap();
        assert_eq!(Value::Object(read_values(&path)), json!({"line": "12", "walk": 3}));
        std::fs::write(&path, "{broken").unwrap();
        assert!(read_values(&path).is_empty());
        write_value(&path, "line", json!("3")).unwrap();
        assert_eq!(Value::Object(read_values(&path)), json!({"line": "3"}));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn finds_system_and_flatpak_apps() {
        let root = std::env::temp_dir().join(format!("splash-appsettings-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let w = |rel: &str, body: &str| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        };
        let entry = |name: &str, extra: &str| format!("[Desktop Entry]\nType=Application\nName={name}\nIcon=icon-{name}\n{extra}");
        let decl = r#"{"api": 1, "groups": []}"#;
        // a system app
        w("usr/share/applications/com.splashos.Browser.desktop", &entry("Browser", ""));
        w("usr/share/splashos/settings/com.splashos.Browser.json", decl);
        // a Flatpak: the declaration is in the app's files, next to the exports
        w("flatpak/exports/share/applications/com.example.Tram.desktop", &entry("Tram", "X-Flatpak=com.example.Tram\n"));
        w("flatpak/app/com.example.Tram/current/active/files/share/splashos/settings/com.example.Tram.json", decl);
        // no declaration; hidden
        w("usr/share/applications/org.x.Plain.desktop", &entry("Plain", ""));
        w("usr/share/applications/org.x.Gone.desktop", &entry("Gone", "Hidden=true\n"));
        w("usr/share/splashos/settings/org.x.Gone.json", decl);
        let dirs = Dirs {
            home: root.join("home"),
            user_data: root.join("home/.local/share"),
            system_data: vec![root.join("flatpak/exports/share"), root.join("usr/share")],
            user_config: root.join("home/.config"),
        };
        let apps = discover(&dirs);
        assert_eq!(apps.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Browser", "Tram"]);
        let (b, t) = (&apps[0], &apps[1]);
        assert_eq!(b.values, root.join("home/.config/splashos/settings/com.splashos.Browser.json"));
        assert_eq!(t.values, root.join("home/.var/app/com.example.Tram/config/splashos/settings/com.example.Tram.json"));
        assert_eq!(t.declaration, root.join("flatpak/app/com.example.Tram/current/active/files/share/splashos/settings/com.example.Tram.json"));
        assert_eq!((t.bus_name.as_str(), t.object_path().as_str()), ("com.example.Tram", "/com/example/Tram"));
        assert_eq!(b.icon.as_deref(), Some("icon-Browser"));
        // the user's own declaration comes first
        w("home/.local/share/splashos/settings/com.example.Tram.json", decl);
        assert_eq!(discover(&dirs)[1].declaration, root.join("home/.local/share/splashos/settings/com.example.Tram.json"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn dirs_from_env() {
        let f = crate::sys::FakeSys::new();
        f.set_env("HOME", "/home/u");
        let d = Dirs::from_sys(&f);
        assert_eq!(d.user_data, PathBuf::from("/home/u/.local/share"));
        assert_eq!(d.user_config, PathBuf::from("/home/u/.config"));
        assert_eq!(d.system_data, [PathBuf::from("/usr/local/share"), PathBuf::from("/usr/share")]);
        f.set_env("XDG_CONFIG_HOME", "/c").set_env("XDG_DATA_DIRS", "/a:relative:/b");
        let d = Dirs::from_sys(&f);
        assert_eq!((d.user_config, d.system_data), (PathBuf::from("/c"), vec![PathBuf::from("/a"), PathBuf::from("/b")]));
    }
}
