//! `splash-users` - who can log in to this computer. The root half of
//! Settings → Accounts (pkexec, data/com.splashos.users.policy).
//!
//! ```text
//! splash-users add NAME FULL-NAME [--admin]     the password is read from stdin
//! splash-users password NAME                    likewise
//! splash-users admin NAME on|off
//! splash-users remove NAME [--delete-files]
//! splash-users autologin NAME|--off
//! splash-users ask on|off                       for an administrator's password?
//! splash-users apply                            at boot (splash-users.service)
//! ```
//!
//! /etc is a volatile overlay: what the account tools change there is gone
//! after a restart. After every change the regular accounts are written to
//! /var/lib/splashos/users/users.json (root only: it has the password
//! hashes), and `apply` puts them back before anybody can log in.
//!
//! Automatic login is greetd's `[initial_session]`: only the first session
//! after the start; logging out shows the login screen.
//!
//! `ask off`: administrators change the system without their password. Most
//! of SplashOS asks through polkit (Settings, pkexec, run0, udisks), so that
//! is a rule for polkit; sudo is not in the image, but gets its own when
//! somebody added it. Logging in and unlocking still take the password.

use crate::sys::Sys;
use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: splash-users add NAME FULL-NAME [--admin] | password NAME | admin NAME on|off | remove NAME [--delete-files] | autologin NAME|--off | ask on|off | apply";
pub const MIN_PASSWORD: usize = 8;
const ADMINS: &str = "wheel";
/// what a desktop user of the image is in (not `input`: it lets a user read
/// what others type)
const GROUPS: [&str; 3] = ["video", "audio", "render"];
/// what the login screen starts too
const SESSION: &str = "/usr/bin/splash-session";

/// There: administrators are not asked for a password. Everybody can read
/// that it is there; Settings shows it.
pub const NOT_ASKED: &str = "/var/lib/splashos/no-admin-password";
/// Before the rules of the image: polkit takes the first answer.
const POLKIT: &str = "etc/polkit-1/rules.d/10-splashos-no-admin-password.rules";
const POLKIT_RULE: &str = r#"// Written by Settings > Accounts: do not ask administrators for a password.
polkit.addRule(function(action, subject) {
    if (subject.isInGroup("wheel")) {
        return polkit.Result.YES;
    }
    return polkit.Result.NOT_HANDLED;
});
"#;
/// (sudo skips names with a dot)
const SUDO: &str = "etc/sudoers.d/splashos-no-admin-password";
const SUDO_RULE: &str = "# Written by Settings > Accounts: do not ask administrators for a password.\n%wheel ALL=(ALL:ALL) NOPASSWD: ALL\n";

type R<T> = Result<T, String>;

/// A person's account in /etc/passwd.
#[derive(Clone, Debug, PartialEq)]
pub struct User {
    pub name: String,
    pub full: String,
    pub uid: u32,
    pub admin: bool,
}

impl User {
    pub fn label(&self) -> &str {
        if self.full.is_empty() { &self.name } else { &self.full }
    }
}

/// The regular users, as the login screen lists them.
pub fn list(passwd: &str, group: &str) -> Vec<User> {
    let admins = members(group, ADMINS);
    let mut all: Vec<User> = passwd
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            let uid: u32 = f.get(2)?.parse().ok()?;
            let shell = f.get(6)?;
            if !(1000..60000).contains(&uid) || shell.ends_with("nologin") || shell.ends_with("false") {
                return None;
            }
            Some(User { name: f[0].into(), full: f[4].split(',').next().unwrap_or("").trim().into(), uid, admin: admins.contains(&f[0]) })
        })
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

fn members<'a>(group: &'a str, name: &str) -> Vec<&'a str> {
    group.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(':')?.rsplit(':').next()).map_or(vec![], |m| m.split(',').filter(|m| !m.is_empty()).collect())
}

/// Who is logged in at the start, from greetd's configuration.
pub fn autologin(config: &str) -> Option<String> {
    let mut inside = false;
    config.lines().map(str::trim).find_map(|l| {
        if l.starts_with('[') {
            inside = l == "[initial_session]";
        }
        let v = l.strip_prefix("user").filter(|_| inside)?.trim_start().strip_prefix('=')?;
        Some(v.trim().trim_matches('"').to_string())
    })
}

/// greetd's configuration with this automatic login, the rest unchanged.
fn with_autologin(config: &str, user: Option<&str>) -> String {
    let mut inside = false;
    let kept: Vec<&str> = config
        .lines()
        .filter(|l| {
            if l.trim_start().starts_with('[') {
                inside = l.trim() == "[initial_session]";
            }
            !inside
        })
        .collect();
    let mut text = kept.join("\n").trim_end().to_string() + "\n";
    if let Some(u) = user {
        text += &format!("\n[initial_session]\ncommand = \"{SESSION}\"\nuser = \"{u}\"\n");
    }
    text
}

/// Why this cannot be a login name.
pub fn name_problem(name: &str) -> Option<&'static str> {
    let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
    if name.is_empty() || name.len() > 32 {
        Some("The login name must have 1 to 32 characters")
    } else if !name.chars().all(ok) || !name.starts_with(|c: char| c.is_ascii_lowercase()) {
        Some("The login name can only have small letters, digits, - and _, and starts with a letter")
    } else {
        None
    }
}

pub fn full_problem(full: &str) -> Option<&'static str> {
    (full.len() > 100 || full.chars().any(|c| c.is_control() || matches!(c, ':' | ',' | '=' | '"' | '\\'))).then_some("The name has a character that cannot be used")
}

pub fn password_problem(name: &str, password: &str) -> Option<&'static str> {
    if password.chars().count() < MIN_PASSWORD {
        Some("The password must have at least 8 characters")
    } else if password.len() > 256 || password.chars().any(char::is_control) {
        Some("This password cannot be used")
    } else if password == name {
        Some("The password cannot be the login name")
    } else {
        None
    }
}

/// A login name from a full name: its first word, without what a login
/// name cannot have.
pub fn suggest(full: &str) -> String {
    let first = full.split_whitespace().next().unwrap_or("").to_lowercase();
    let name: String = first.chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).take(32).collect();
    name.trim_start_matches(|c: char| c.is_ascii_digit()).to_string()
}

// ---------------------------------------------------------------------------
// The helper

pub struct Users<'a> {
    pub sys: &'a dyn Sys,
    pub root: PathBuf,
}

fn io<T>(r: std::io::Result<T>, what: &str) -> R<T> {
    r.map_err(|e| format!("{what}: {e}"))
}

/// A new file in the place of `path`, complete or not at all.
fn replace(path: &Path, text: &str, mode: u32) -> std::io::Result<()> {
    let part = path.with_extension("part");
    let _ = std::fs::remove_file(&part);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&part)?;
    f.write_all(text.as_bytes())?;
    f.set_permissions(std::fs::Permissions::from_mode(mode))?;
    f.sync_all()?;
    std::fs::rename(&part, path)
}

impl<'a> Users<'a> {
    pub fn new(sys: &'a dyn Sys, root: &Path) -> Users<'a> {
        Users { sys, root: root.into() }
    }

    fn state(&self) -> PathBuf {
        self.root.join("var/lib/splashos/users/users.json")
    }

    fn greetd(&self) -> PathBuf {
        self.root.join("etc/greetd/config.toml")
    }

    fn home(&self, name: &str) -> PathBuf {
        self.root.join("var/home").join(name)
    }

    fn etc(&self, file: &str) -> R<String> {
        io(std::fs::read_to_string(self.root.join("etc").join(file)), &format!("Could not read /etc/{file}"))
    }

    pub fn list(&self) -> R<Vec<User>> {
        Ok(list(&self.etc("passwd")?, &self.etc("group")?))
    }

    fn find(&self, name: &str) -> R<User> {
        self.list()?.into_iter().find(|u| u.name == name).ok_or_else(|| format!("There is no account {name}"))
    }

    fn tool(&self, cmd: &str, args: &[&str]) -> R<()> {
        let out = self.sys.run(cmd, args);
        if out.ok { Ok(()) } else { Err(format!("{cmd}: {}", out.stderr.trim())) }
    }

    /// chpasswd reads "name:password" from stdin: not in the process list.
    fn chpasswd(&self, args: &[&str], name: &str, secret: &str) -> R<()> {
        let out = self.sys.run_input("chpasswd", args, &format!("{name}:{secret}\n"));
        if out.ok { Ok(()) } else { Err(format!("Could not set the password: {}", out.stderr.trim())) }
    }

    fn there(&self, groups: impl IntoIterator<Item = String>) -> R<String> {
        let all = self.etc("group")?;
        Ok(groups.into_iter().filter(|g| all.lines().any(|l| l.split(':').next() == Some(g))).collect::<Vec<_>>().join(","))
    }

    fn saved(&self) -> R<Option<Value>> {
        match std::fs::read_to_string(self.state()) {
            Ok(t) => serde_json::from_str(&t).map(Some).map_err(|e| format!("The saved accounts cannot be read: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("The saved accounts cannot be read: {e}")),
        }
    }

    /// Remember the accounts as they are now.
    fn save(&self) -> R<()> {
        let (group, shadow) = (self.etc("group")?, self.etc("shadow")?);
        let users: Vec<Value> = self
            .list()?
            .iter()
            .map(|u| {
                let hash = shadow.lines().find_map(|l| l.strip_prefix(&u.name)?.strip_prefix(':')?.split(':').next()).unwrap_or("!");
                let groups: Vec<&str> = group.lines().filter(|l| l.rsplit(':').next().is_some_and(|m| m.split(',').any(|m| m == u.name))).filter_map(|l| l.split(':').next()).collect();
                json!({"name": u.name, "full": u.full, "uid": u.uid, "groups": groups, "hash": hash})
            })
            .collect();
        let dir = self.state();
        let dir = dir.parent().expect("a file in a folder");
        io(std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir), "Could not save the accounts")?;
        let auto = autologin(&self.etc("greetd/config.toml")?);
        let text = serde_json::to_string_pretty(&json!({"version": 1, "users": users, "autologin": auto})).expect("JSON");
        io(replace(&self.state(), &text, 0o600), "Could not save the accounts")
    }

    fn set_autologin(&self, user: Option<&str>) -> R<()> {
        let now = self.etc("greetd/config.toml")?;
        io(replace(&self.greetd(), &with_autologin(&now, user), 0o644), "Could not change the login screen's settings")
    }

    pub fn add(&self, name: &str, full: &str, admin: bool, password: &str) -> R<()> {
        if let Some(p) = name_problem(name).or(full_problem(full)).or(password_problem(name, password)) {
            return Err(p.into());
        }
        let taken = |t: &str| t.lines().any(|l| l.split(':').next() == Some(name));
        if taken(&self.etc("passwd")?) || taken(&self.etc("group")?) {
            return Err(format!("The login name {name} is already in use"));
        }
        // files that were kept belong to their number: whoever comes back
        // gets it again, and nobody else does
        let homes: Vec<(String, u32)> = std::fs::read_dir(self.root.join("var/home")).into_iter().flatten().flatten().filter_map(|e| Some((e.file_name().into_string().ok()?, e.metadata().ok()?.uid()))).collect();
        let used: Vec<u32> = self.etc("passwd")?.lines().chain(self.etc("group")?.lines()).filter_map(|l| l.split(':').nth(2)?.parse().ok()).collect();
        let kept = homes.iter().find(|(n, _)| n == name).map(|(_, id)| *id);
        let id = match kept {
            Some(id) if (1000..60000).contains(&id) && !used.contains(&id) => id,
            Some(_) => return Err(format!("There is already a folder /home/{name} of somebody else")),
            None => (1000..60000).find(|i| !used.contains(i) && homes.iter().all(|(_, h)| h != i)).ok_or("There are too many accounts")?,
        };
        let groups = GROUPS.iter().copied().chain(admin.then_some(ADMINS)).map(String::from);
        self.create(name, full, id, &self.there(groups)?)?;
        if let Err(e) = self.chpasswd(&[], name, password).and_then(|()| self.save()) {
            // not half an account
            let _ = self.tool("userdel", &[name]);
            return Err(e);
        }
        Ok(())
    }

    fn create(&self, name: &str, full: &str, id: u32, groups: &str) -> R<()> {
        let id = id.to_string();
        let home = format!("/home/{name}");
        let make = if self.home(name).exists() { "-M" } else { "-m" };
        if !self.etc("group")?.lines().any(|l| l.split(':').next() == Some(name)) {
            self.tool("groupadd", &["-g", &id, name])?;
        }
        self.tool("useradd", &[make, "-u", &id, "-g", name, "-G", groups, "-d", &home, "-s", "/bin/bash", "-c", full, name])?;
        if make == "-m" {
            self.tool("chmod", &["700", &home])?;
        }
        Ok(())
    }

    pub fn password(&self, name: &str, password: &str) -> R<()> {
        self.find(name)?;
        if let Some(p) = password_problem(name, password) {
            return Err(p.into());
        }
        self.chpasswd(&[], name, password)?;
        self.save()
    }

    /// Somebody has to be able to administer the computer.
    fn not_last(&self, name: &str) -> R<()> {
        if self.list()?.iter().any(|u| u.admin && u.name != name) { Ok(()) } else { Err("This is the only administrator".into()) }
    }

    pub fn admin(&self, name: &str, on: bool) -> R<()> {
        let u = self.find(name)?;
        if u.admin != on {
            if !on {
                self.not_last(name)?;
            }
            self.tool("gpasswd", &[if on { "-a" } else { "-d" }, name, ADMINS])?;
        }
        self.save()
    }

    pub fn remove(&self, name: &str, files: bool) -> R<()> {
        self.find(name)?;
        self.not_last(name)?;
        let state = self.sys.run("loginctl", &["show-user", name, "--property=State", "--value"]);
        if state.ok && matches!(state.text(), "active" | "online") {
            return Err("This account is logged in. Log it out first".into());
        }
        let args = ["-r", name];
        self.tool("userdel", &args[usize::from(!files)..])?;
        // the next one with this name is somebody else
        let _ = std::fs::remove_dir_all(self.root.join("var/lib/fprint").join(name));
        if autologin(&self.etc("greetd/config.toml")?).as_deref() == Some(name) {
            self.set_autologin(None)?;
        }
        self.save()
    }

    pub fn autologin(&self, name: Option<&str>) -> R<()> {
        if let Some(n) = name {
            self.find(n)?;
        }
        self.set_autologin(name)?;
        self.save()
    }

    /// Do administrators have to type their password?
    pub fn ask(&self, on: bool) -> R<()> {
        let flag = self.root.join(NOT_ASKED.trim_start_matches('/'));
        let gone = |p: &Path| match std::fs::remove_file(p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Could not change who is asked for a password: {e}")),
            _ => Ok(()),
        };
        if on {
            // all of it, also when one fails; and what Settings shows last
            let rules = [POLKIT, SUDO].map(|f| gone(&self.root.join(f)));
            rules.into_iter().collect::<R<Vec<()>>>()?;
            return gone(&flag);
        }
        self.do_not_ask()?;
        io(replace(&flag, "", 0o644), "Could not save who is asked for a password")
    }

    /// The rules, for as long as this /etc lasts.
    fn do_not_ask(&self) -> R<()> {
        let what = "Could not change who is asked for a password";
        io(replace(&self.root.join(POLKIT), POLKIT_RULE, 0o644), what)?;
        let sudo = self.root.join(SUDO);
        if sudo.parent().is_some_and(Path::is_dir) {
            io(replace(&sudo, SUDO_RULE, 0o440), what)?;
        }
        Ok(())
    }

    /// What Settings changed into /etc, at boot.
    pub fn apply(&self) -> R<()> {
        let asked = if self.root.join(NOT_ASKED.trim_start_matches('/')).exists() { self.do_not_ask() } else { Ok(()) };
        // (damaged accounts do not change who is asked, nor the other way around)
        match (self.apply_accounts(), asked) {
            (Err(a), Err(b)) => Err(format!("{a}; {b}")),
            (a, b) => a.and(b),
        }
    }

    /// The saved accounts into /etc. One that fails does not stop the others.
    fn apply_accounts(&self) -> R<()> {
        let Some(saved) = self.saved()? else { return Ok(()) };
        let users = saved["users"].as_array().filter(|u| !u.is_empty()).ok_or("There are no saved accounts")?;
        let mut failed = vec![];
        for u in users {
            if let Err(e) = self.apply_one(u) {
                failed.push(e);
            }
        }
        // removed in Settings, still in the image; only when somebody is left
        if failed.is_empty() {
            for u in self.list()?.iter().filter(|u| users.iter().all(|s| s["name"] != *u.name)) {
                failed.extend(self.tool("userdel", &[&u.name]).err());
            }
        }
        let auto = saved["autologin"].as_str().filter(|n| self.find(n).is_ok());
        failed.extend(self.set_autologin(auto).err());
        if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
    }

    fn apply_one(&self, u: &Value) -> R<()> {
        let bad = || "A saved account is damaged".to_string();
        let (name, full, hash) = (u["name"].as_str().ok_or_else(bad)?, u["full"].as_str().unwrap_or(""), u["hash"].as_str().ok_or_else(bad)?);
        let id = u["uid"].as_u64().and_then(|i| u32::try_from(i).ok()).filter(|i| (1000..60000).contains(i)).ok_or_else(bad)?;
        if name_problem(name).is_some() || full_problem(full).is_some() || hash.contains([':', '\n']) {
            return Err(bad());
        }
        let groups = self.there(u["groups"].as_array().into_iter().flatten().filter_map(|g| Some(g.as_str()?.to_string())))?;
        if self.find(name).is_ok() {
            self.tool("usermod", &["-c", full, "-G", &groups, name])?;
        } else {
            self.create(name, full, id, &groups)?;
        }
        self.chpasswd(&["-e"], name, hash)
    }
}

/// One change at a time.
fn lock(root: &Path) -> R<std::fs::File> {
    use std::os::fd::AsRawFd;
    let f = io(std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(root.join("run/splash-users.lock")), "Could not lock the accounts")?;
    // SAFETY: a valid file descriptor, open until the caller drops it
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err("Could not lock the accounts".into());
    }
    Ok(f)
}

pub fn run(users: &Users, args: &[String], input: &mut dyn std::io::BufRead, err: &mut dyn Write) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut secret = || -> R<String> {
        let mut l = String::new();
        io(std::io::Read::read_to_string(&mut std::io::Read::take(&mut *input, 4096), &mut l), "Could not read the password")?;
        Ok(l.strip_suffix('\n').unwrap_or(&l).to_string())
    };
    let _lock = match lock(&users.root) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(err, "splash-users: {e}");
            return 1;
        }
    };
    let done = match args[..] {
        ["add", name, full] => secret().and_then(|p| users.add(name, full, false, &p)),
        ["add", name, full, "--admin"] => secret().and_then(|p| users.add(name, full, true, &p)),
        ["password", name] => secret().and_then(|p| users.password(name, &p)),
        ["admin", name, on @ ("on" | "off")] => users.admin(name, on == "on"),
        ["remove", name] => users.remove(name, false),
        ["remove", name, "--delete-files"] => users.remove(name, true),
        ["autologin", "--off"] => users.autologin(None),
        ["autologin", name] => users.autologin(Some(name)),
        ["ask", on @ ("on" | "off")] => users.ask(on == "on"),
        ["apply"] => users.apply(),
        _ => {
            let _ = writeln!(err, "{USAGE}");
            return 2;
        }
    };
    match done {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "splash-users: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests;
