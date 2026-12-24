//! The online accounts of Settings → Accounts: one for each company and
//! person ("Google", "Google Work"), whatever it is used for.
//!
//! What an account has is kept where the apps look for it: files in
//! `splash-remote`'s list, with the account's id beside them, calendars in
//! `splash-dav`'s (Calendar's service keeps them the same), and YouTube as
//! the session of src/accounts.rs. Media has one session at a time; those of
//! other accounts wait beside it. `online.json` only has the names.

use crate::accounts::Store;
use crate::appsettings::{read_values, write_value};
use serde_json::{json, Value};
use splash_remote::Remote;
use std::path::PathBuf;

pub struct Company {
    pub id: &'static str,
    pub label: &'static str,
    /// its services with files, by the names of splash-remote
    pub files: &'static [&'static str],
    pub youtube: bool,
    pub calendar: Option<Calendars>,
}

/// How to get at the calendars of a company.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Calendars {
    /// both ways
    CalDav,
    /// only to read, by an address for each
    Links,
}

const fn files(id: &'static str, label: &'static str, files: &'static [&'static str], calendar: Option<Calendars>) -> Company {
    Company { id, label, files, youtube: false, calendar }
}

pub const COMPANIES: [Company; 8] = [
    Company { id: "google", label: "Google", files: &["drive"], youtube: true, calendar: Some(Calendars::Links) },
    files("apple", "Apple", &["iclouddrive"], Some(Calendars::CalDav)),
    files("microsoft", "Microsoft", &["onedrive"], Some(Calendars::Links)),
    files("dropbox", "Dropbox", &["dropbox"], None),
    files("mega", "MEGA", &["mega"], None),
    files("pcloud", "pCloud", &["pcloud"], None),
    files("box", "Box", &["box"], None),
    files("nextcloud", "Nextcloud", &["nextcloud"], Some(Calendars::CalDav)),
];

/// "Nextcloud" says nothing in the account of that name.
pub fn files_label(kind: &str) -> &'static str {
    if kind == "nextcloud" { "Files" } else { splash_remote::kind(kind).label }
}

pub fn company(id: &str) -> Option<&'static Company> {
    COMPANIES.iter().find(|c| c.id == id)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum YouTube {
    Out,
    /// signed in, and Media does not use it
    Off,
    On,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub id: String,
    pub company: &'static str,
    /// "Work"; the first one mostly has none
    pub name: String,
    pub youtube: YouTube,
    pub files: Vec<Remote>,
    pub calendar: Option<splash_dav::Account>,
}

impl Account {
    pub fn company(&self) -> &'static Company {
        company(self.company).unwrap_or(&COMPANIES[0])
    }

    pub fn title(&self) -> String {
        format!("{} {}", self.company().label, self.name).trim_end().into()
    }

    /// What it is used for.
    pub fn about(&self) -> String {
        let on: Vec<&str> = (self.youtube == YouTube::On).then_some("YouTube").into_iter().chain(self.files.iter().filter(|r| r.shown).map(|r| files_label(r.kind.id))).chain(self.calendar.as_ref().filter(|c| c.on).map(|_| "Calendar")).collect();
        if on.is_empty() { "Signed in, nothing is switched on".into() } else { on.join(", ") }
    }
}

const ACCOUNTS: &str = "accounts";
const YOUTUBE: &str = "youtube";

fn list_file(store: &Store) -> PathBuf {
    store.0.join("online.json")
}

/// Where the session of an account waits that Media does not use.
pub fn waiting(store: &Store, id: &str) -> PathBuf {
    store.0.join(format!("youtube-{id}.cookies"))
}

/// Ids, companies and names, in the order they were added.
fn names(store: &Store) -> Vec<(String, &'static str, String)> {
    let all = read_values(&list_file(store));
    let of = |v: &Value| {
        let id = v["id"].as_str().filter(|id| id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))?;
        Some((id.to_string(), company(v["company"].as_str()?)?.id, v["name"].as_str().unwrap_or("").to_string()))
    };
    all.get(ACCOUNTS).and_then(Value::as_array).into_iter().flatten().filter_map(of).collect()
}

fn keep_names(store: &Store, names: &[(String, &'static str, String)]) -> Result<(), String> {
    write_value(&list_file(store), ACCOUNTS, names.iter().map(|(id, c, n)| json!({"id": id, "company": c, "name": n})).collect())
}

/// Whose session Media has. One that nobody claimed came from before there
/// were more accounts, or from another device.
fn owner(store: &Store) -> Option<String> {
    let id = read_values(&list_file(store)).get(YOUTUBE).and_then(Value::as_str).filter(|id| !id.is_empty()).unwrap_or("google").to_string();
    store.session().is_file().then_some(id)
}

/// The accounts that are signed in to something.
pub fn accounts(store: &Store, remotes: Vec<Remote>, calendars: Vec<splash_dav::Account>) -> Vec<Account> {
    let new = |id: &str, company: &'static str, name: &str| {
        let youtube = if waiting(store, id).is_file() { YouTube::Off } else { YouTube::Out };
        Account { id: id.into(), company, name: name.into(), youtube, files: Vec::new(), calendar: None }
    };
    let mut all: Vec<Account> = names(store).iter().map(|(id, c, name)| new(id, c, name)).collect();
    if !all.iter().any(|a| a.id == "google") {
        all.push(new("google", "google", ""));
    }
    for r in remotes {
        let Some(c) = COMPANIES.iter().find(|c| c.files.contains(&r.kind.id)) else { continue };
        let free = |a: &Account| a.company == c.id && a.files.iter().all(|f| f.kind.id != r.kind.id);
        // without an id: linked by hand, or before there were ids
        let own = all.iter().position(|a| a.id == r.account && a.company == c.id).or_else(|| all.iter().position(|a| r.account.is_empty() && a.id == c.id && free(a)));
        match own {
            Some(i) => all[i].files.push(r),
            None => {
                let first = !all.iter().any(|a| a.id == c.id);
                let name = r.name.strip_prefix(r.kind.label).unwrap_or(&r.name).trim().to_string();
                let mut a = if first { new(c.id, c.id, &name) } else { new(&format!("file:{}", r.name), c.id, &name) };
                a.files.push(r);
                all.push(a);
            }
        }
    }
    for c in calendars {
        if let Some(a) = all.iter_mut().find(|a| a.id == c.id) {
            a.calendar = Some(c);
        } else if let Some(k) = COMPANIES.iter().find(|k| c.name.starts_with(k.label)) {
            // its name was forgotten
            let mut a = new(&c.id, k.id, c.name[k.label.len()..].trim());
            a.calendar = Some(c);
            all.push(a);
        }
    }
    if let Some(id) = owner(store) {
        let i = all.iter().position(|a| a.id == id).or(all.iter().position(|a| a.id == "google"));
        all[i.unwrap_or(0)].youtube = YouTube::On;
    }
    all.retain(|a| a.youtube != YouTube::Out || !a.files.is_empty() || a.calendar.is_some());
    all.sort_by_key(|a| COMPANIES.iter().position(|c| c.id == a.company));
    all
}

/// A place for one more account; its id. It is there once something of it is
/// signed in.
pub fn add(store: &Store, here: &[Account], c: &Company, name: &str) -> Result<String, String> {
    let mut names = names(store);
    // (one that is not here can still be signing in)
    let taken = |id: &str| here.iter().any(|a| a.id == id) || names.iter().any(|n| n.0 == id);
    let id = std::iter::once(c.id.to_string()).chain((2..).map(|i| format!("{}-{i}", c.id))).find(|id| !taken(id)).unwrap_or_default();
    names.push((id.clone(), c.id, name.trim().into()));
    keep_names(store, &names)?;
    Ok(id)
}

/// Forgets the names of accounts that were signed out or came to nothing. Only
/// while nobody is signing in.
pub fn tidy(store: &Store, here: &[Account]) -> Result<(), String> {
    let all = names(store);
    let left: Vec<_> = all.iter().filter(|(id, ..)| here.iter().any(|a| a.id == *id)).cloned().collect();
    if left.len() == all.len() { Ok(()) } else { keep_names(store, &left) }
}

fn moved(from: PathBuf, to: PathBuf) -> Result<(), String> {
    std::fs::rename(from, to).map_err(|e| e.to_string())
}

/// Media uses the session of this account, which is waiting, or none.
pub fn use_youtube(store: &Store, id: &str, on: bool) -> Result<(), String> {
    let was = owner(store);
    if !on && was.as_deref() != Some(id) {
        return Ok(());
    }
    if on && !waiting(store, id).is_file() {
        return if was.as_deref() == Some(id) { Ok(()) } else { Err("Nobody is signed in".into()) };
    }
    if let Some(was) = was.filter(|w| w != id || !on) {
        moved(store.session(), waiting(store, &was))?;
    }
    if on {
        write_value(&list_file(store), YOUTUBE, id.into())?;
        moved(waiting(store, id), store.session())?;
    }
    Ok(())
}

/// Signs out of YouTube.
pub fn forget_youtube(store: &Store, id: &str) -> Result<(), String> {
    let mut files = vec![waiting(store, id)];
    if owner(store).as_deref() == Some(id) {
        files.push(store.session());
        // the next one is somebody else's
        write_value(&list_file(store), YOUTUBE, "".into())?;
    }
    for f in files {
        match std::fs::remove_file(f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(name: &str, kind: &str, account: &str, shown: bool) -> Remote {
        Remote::new(name, splash_remote::kind(kind), account, shown)
    }

    #[test]
    fn who_has_what() {
        let dir = std::env::temp_dir().join(format!("splash-online-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = Store(dir.clone());
        let see = |r: Vec<Remote>| accounts(&s, r, vec![]).iter().map(|a| format!("{}|{}|{:?}|{}", a.id, a.title(), a.youtube, a.about())).collect::<Vec<_>>();
        assert!(see(vec![]).is_empty());

        // from before: a session, and files without an id
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(s.session(), "one").unwrap();
        let old = vec![remote("Dropbox", "dropbox", "", true), remote("Google Drive", "drive", "", false), remote("Dropbox 2", "dropbox", "", false), remote("me@nas", "ssh", "", true)];
        assert_eq!(see(old), ["google|Google|On|YouTube", "dropbox|Dropbox|Out|Dropbox", "file:Dropbox 2|Dropbox 2|Out|Signed in, nothing is switched on"]);

        // a second one: Media has one at a time, the other stays signed in
        let g = company("google").unwrap();
        let id = add(&s, &accounts(&s, vec![], vec![]), g, " Work ").unwrap();
        assert_eq!((id.as_str(), see(vec![]).len()), ("google-2", 1));
        std::fs::write(waiting(&s, &id), "two").unwrap();
        assert_eq!(see(vec![]), ["google-2|Google Work|Off|Signed in, nothing is switched on", "google|Google|On|YouTube"]);
        use_youtube(&s, &id, true).unwrap();
        let read = || std::fs::read_to_string(s.session()).unwrap();
        assert_eq!((read().as_str(), std::fs::read_to_string(waiting(&s, "google")).unwrap().as_str()), ("two", "one"));
        let r = || vec![remote("Google Drive Work", "drive", "google-2", true), remote("Google Drive", "drive", "google", true)];
        assert_eq!(see(r()), ["google-2|Google Work|On|YouTube, Google Drive", "google|Google|Off|Google Drive"]);
        use_youtube(&s, &id, true).unwrap();
        use_youtube(&s, "google", false).unwrap();
        assert_eq!(read(), "two");
        use_youtube(&s, &id, false).unwrap();
        assert!(!s.session().exists());
        use_youtube(&s, "google", true).unwrap();
        assert_eq!(read(), "one");

        // calendars: with the others, and on their own
        let cal = |id: &str, name: &str, on| splash_dav::Account { id: id.into(), name: name.into(), how: splash_dav::How::Links(vec![]), on };
        let all = accounts(&s, vec![], vec![cal("google", "Google", true), cal("apple-3", "Apple Home", false)]);
        assert_eq!(all.iter().map(|a| format!("{}|{}", a.title(), a.about())).collect::<Vec<_>>()[1..], ["Google|YouTube, Calendar", "Apple Home|Signed in, nothing is switched on"]);

        // out: only that one, and its place is free again
        forget_youtube(&s, &id).unwrap();
        assert_eq!((see(vec![]), read().as_str()), (vec!["google|Google|On|YouTube".to_string()], "one"));
        assert!(use_youtube(&s, &id, true).is_err());
        assert_eq!(add(&s, &accounts(&s, vec![], vec![]), g, "Other").unwrap(), "google-3");
        tidy(&s, &accounts(&s, vec![], vec![])).unwrap();
        assert_eq!(add(&s, &accounts(&s, vec![], vec![]), g, "Other").unwrap(), "google-2");
        assert_eq!(names(&s).len(), 1);
        assert_eq!(add(&s, &[], company("apple").unwrap(), "").unwrap(), "apple");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
