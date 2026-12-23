//! What `registry --json` says (<https://github.com/MVDW-SplashOS/registry>):
//! the settings of the system, the kernel and the desktop in one tree. The
//! page is `panels/registry.rs`.

use serde_json::Value as Json;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Folder {
    pub name: String,
    pub path: String,
    pub description: String,
    /// there are folders in it
    pub folders: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    Text,
    Bool,
    Integer,
    Number,
    Choice,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Value {
    pub name: String,
    pub path: String,
    pub kind: Kind,
    /// None: not set, or (when it is not writable) it cannot be read
    pub value: Option<String>,
    pub default: Option<String>,
    pub example: Option<String>,
    pub changed: bool,
    pub description: String,
    pub choices: Vec<String>,
    /// nothing but the choices
    pub strict: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub writable: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub path: String,
    pub name: String,
    pub description: String,
    pub source: String,
    pub documentation: String,
    pub effect: String,
    pub readonly: String,
    pub locked: bool,
    pub extensible: bool,
    pub folders: Vec<Folder>,
    pub values: Vec<Value>,
}

fn text(j: &Json, key: &str) -> String {
    j[key].as_str().unwrap_or("").into()
}

fn all<T>(j: &Json, one: fn(&Json) -> T) -> Vec<T> {
    j.as_array().into_iter().flatten().map(one).collect()
}

impl Folder {
    fn read(j: &Json) -> Folder {
        Folder { name: text(j, "name"), path: text(j, "path"), description: text(j, "description"), folders: j["folders"] == true }
    }
}

impl Value {
    fn read(j: &Json) -> Value {
        let some = |key: &str| j[key].as_str().map(String::from);
        Value {
            name: text(j, "name"),
            path: text(j, "path"),
            kind: match j["kind"].as_str() {
                Some("bool") => Kind::Bool,
                Some("integer") => Kind::Integer,
                Some("number") => Kind::Number,
                Some("choice") => Kind::Choice,
                _ => Kind::Text,
            },
            value: some("value"),
            default: some("default"),
            example: some("example"),
            changed: j["changed"] == true,
            description: text(j, "description"),
            choices: j["choices"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(String::from)).collect(),
            strict: j["strict"] == true,
            min: j["min"].as_f64(),
            max: j["max"].as_f64(),
            writable: j["writable"] == true,
        }
    }

    /// A switch is enough for it: is it on?
    pub fn switch(&self) -> Option<bool> {
        match (self.kind, self.strict, &self.choices[..]) {
            (Kind::Bool, true, [on, _]) => Some(self.value.as_ref() == Some(on)),
            _ => None,
        }
    }

    /// The value for people.
    pub fn shown(&self) -> String {
        match &self.value {
            Some(v) if v.is_empty() => "Empty".into(),
            Some(v) => v.clone(),
            None if self.writable => "Not set".into(),
            None => "Cannot be read".into(),
        }
    }
}

pub fn listing(json: &str) -> Option<Listing> {
    let j: Json = serde_json::from_str(json).ok()?;
    j["path"].as_str()?;
    Some(Listing {
        path: text(&j, "path"),
        name: text(&j, "name"),
        description: text(&j, "description"),
        source: text(&j, "source"),
        documentation: text(&j, "documentation"),
        effect: text(&j, "effect"),
        readonly: text(&j, "readonly"),
        locked: j["locked"] == true,
        extensible: j["extensible"] == true,
        folders: all(&j["folders"], Folder::read),
        values: all(&j["values"], Value::read),
    })
}

/// Of `search`: what was found, and whether there is more.
pub fn found(json: &str) -> Option<(Listing, bool)> {
    let j: Json = serde_json::from_str(json).ok()?;
    j["values"].as_array()?;
    Some((Listing { folders: all(&j["folders"], Folder::read), values: all(&j["values"], Value::read), ..Listing::default() }, j["more"] == true))
}

/// Of `changes`.
pub fn values(json: &str) -> Option<Vec<Value>> {
    let j: Json = serde_json::from_str(json).ok()?;
    j.as_array()?;
    Some(all(&j, Value::read))
}

pub fn value(json: &str) -> Option<Value> {
    let j: Json = serde_json::from_str(json).ok()?;
    j["path"].as_str()?;
    Some(Value::read(&j))
}

/// The folder that `path` is in.
pub fn parent(path: &str) -> &str {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some((p, _)) if !p.is_empty() => p,
        _ => "/",
    }
}

/// Is `path` this folder, or in it?
pub fn within(path: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// A path as somebody types it.
pub fn typed(text: &str) -> String {
    format!("/{}", text.split('/').map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/"))
}

/// The path of `name` in a folder.
pub fn child(folder: &str, name: &str) -> String {
    format!("{}/{}", folder.trim_end_matches('/'), name.replace('%', "%25").replace('/', "%2F").replace('#', "%23"))
}

/// The words for people of what `registry` said on stderr.
pub fn problem(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().filter_map(|l| l.strip_prefix("registry: ")).collect();
    match lines.last() {
        Some(l) => l.to_string(),
        // pkexec: closed, or a wrong password
        None if stderr.contains("Not authorized") || stderr.contains("dismissed") => "Nothing was changed".into(),
        None if stderr.contains("No such file") => "The program “registry” is not installed".into(),
        None => "It did not work".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading() {
        let l = listing(r#"{"path":"/a","name":"a","locked":false,"extensible":true,"folders":[{"name":"b","path":"/a/b","folders":true}],"values":[
            {"name":"S","path":"/a/S","kind":"bool","value":"no","default":"yes","changed":true,"choices":["yes","no"],"strict":true,"min":null,"max":null,"writable":true},
            {"name":"T","path":"/a/T","kind":"bool","value":null,"example":"on","changed":false,"choices":["on","off"],"strict":false,"writable":true}]}"#).unwrap();
        assert!(l.extensible && l.folders[0].folders && l.values[0].changed);
        assert_eq!((l.values[0].switch(), l.values[1].switch()), (Some(false), None));
        assert_eq!((l.values[0].shown().as_str(), l.values[1].shown().as_str()), ("no", "Not set"));
        assert!(listing("[]").is_none() && listing("x").is_none() && found("{}").is_none() && values("{}").is_none() && value("[]").is_none());
        assert_eq!(values("[]").unwrap(), []);
    }

    #[test]
    fn paths() {
        assert_eq!((parent("/a/b"), parent("/a"), parent("/")), ("/a", "/", "/"));
        assert!(within("/a/b", "/a") && within("/a", "/a") && within("/a", "/") && !within("/ab", "/a"));
        assert_eq!((typed(" kernel/vm/ "), typed("")), ("/kernel/vm".into(), "/".into()));
        assert_eq!((child("/", "a"), child("/a", "b/c#%")), ("/a".into(), "/a/b%2Fc%23%25".into()));
        assert_eq!(problem("GLib: x\nregistry: vm is no number\n"), "vm is no number");
        assert_eq!(problem("No such file or directory (os error 2)"), "The program “registry” is not installed");
        assert_eq!(problem("Error executing command as another user: Request dismissed\n"), "Nothing was changed");
    }
}
