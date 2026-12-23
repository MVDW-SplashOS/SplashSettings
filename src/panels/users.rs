//! The people who can log in, on the Accounts page: adding and removing
//! them, their passwords, and automatic login. What is there is read from
//! /etc; changes go through the root helper (src/users.rs), which asks for
//! an administrator's password.

use crate::gui::{self, Config};
use crate::sys::Out;
use crate::users::{autologin, full_problem, list, name_problem, password_problem, suggest, User, NOT_ASKED};
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

const AUTO: &str = "Without a password when the computer starts. Anybody who turns it on gets into this account.";
const ASK: &str = "Before changes to the system, here and in a terminal";
const NOT_ASK: &str = "Off: every program an administrator runs can change the system";

/// The rows of one account.
pub struct UserRow {
    pub user: User,
    pub row: adw::ExpanderRow,
    pub admin: adw::SwitchRow,
    pub password: gtk::Button,
    pub remove: gtk::Button,
}

pub struct People {
    cfg: Rc<Config>,
    me: Weak<People>,
    pub group: adw::PreferencesGroup,
    pub login: adw::PreferencesGroup,
    pub add: gtk::Button,
    pub auto: adw::ComboRow,
    /// are administrators asked for their password?
    pub ask: adw::SwitchRow,
    pub rows: RefCell<Vec<UserRow>>,
    /// what is shown: the users, who is logged in automatically, and whether
    /// administrators are asked for their password
    shown: RefCell<Option<(Vec<User>, Option<String>, bool)>>,
    /// the rows are being set, nobody is choosing something
    filling: Cell<bool>,
    busy: Cell<bool>,
}

/// The dialog for a new account or a new password.
pub struct Form {
    pub dialog: adw::AlertDialog,
    pub full: adw::EntryRow,
    pub name: adw::EntryRow,
    pub admin: adw::SwitchRow,
    pub password: adw::PasswordEntryRow,
    pub again: adw::PasswordEntryRow,
    pub problem: gtk::Label,
}

impl People {
    pub fn new(cfg: &Rc<Config>) -> Rc<People> {
        let group = gui::group("People", "Everybody with an account has their own files and settings.");
        let add = gui::button("Add Account…", "");
        group.set_header_suffix(Some(&add));
        let login = gui::group("", "");
        let auto = adw::ComboRow::builder().title("Log In Automatically").subtitle(AUTO).build();
        login.add(&auto);
        let ask = adw::SwitchRow::builder().title("Ask for the Administrator Password").subtitle(ASK).active(true).build();
        login.add(&ask);
        let p = Rc::new_cyclic(|me| People { cfg: cfg.clone(), me: me.clone(), group, login, add, auto, ask, rows: RefCell::default(), shown: RefCell::default(), filling: Cell::new(false), busy: Cell::new(false) });
        let me = p.me.clone();
        p.add.connect_clicked(move |_| {
            if let Some(p) = me.upgrade() {
                p.form(None);
            }
        });
        let me = p.me.clone();
        p.auto.connect_selected_notify(move |row| {
            let Some(p) = me.upgrade().filter(|p| !p.filling.get()) else { return };
            let user = (row.selected() as usize).checked_sub(1).and_then(|i| p.rows.borrow().get(i).map(|r| r.user.name.clone()));
            p.change(&["autologin", user.as_deref().unwrap_or("--off")], None, "");
        });
        let me = p.me.clone();
        p.ask.connect_active_notify(move |s| {
            let Some(p) = me.upgrade().filter(|p| !p.filling.get()) else { return };
            if s.is_active() {
                p.change(&["ask", "on"], None, "");
            } else {
                p.ask_no_password();
            }
        });
        p
    }

    pub fn refresh(&self) {
        let read = |f: &str| self.cfg.sys.read(f).unwrap_or_default();
        let now = (list(&read("/etc/passwd"), &read("/etc/group")), autologin(&read("/etc/greetd/config.toml")), !self.cfg.sys.exists(NOT_ASKED));
        if self.shown.borrow().as_ref() == Some(&now) {
            return;
        }
        self.filling.set(true);
        for r in self.rows.take() {
            self.group.remove(&r.row);
        }
        let own = self.cfg.sys.env("USER");
        let admins = now.0.iter().filter(|u| u.admin).count();
        for u in &now.0 {
            let row = self.row(u, own.as_deref() == Some(&u.name), u.admin && admins == 1);
            self.group.add(&row.row);
            self.rows.borrow_mut().push(row);
        }
        let names: Vec<&str> = std::iter::once("Off").chain(now.0.iter().map(User::label)).collect();
        self.auto.set_model(Some(&gtk::StringList::new(&names)));
        let at = now.1.as_ref().and_then(|a| now.0.iter().position(|u| u.name == *a)).map_or(0, |i| i + 1);
        self.auto.set_selected(at as u32);
        self.ask.set_active(now.2);
        self.ask.set_subtitle(if now.2 { ASK } else { NOT_ASK });
        self.filling.set(false);
        self.shown.replace(Some(now));
    }

    fn row(&self, u: &User, own: bool, last_admin: bool) -> UserRow {
        let mut about = vec![u.name.as_str()];
        about.extend(u.admin.then_some("Administrator"));
        about.extend(own.then_some("You"));
        let row = adw::ExpanderRow::builder().title(glib::markup_escape_text(u.label())).subtitle(glib::markup_escape_text(&about.join(" · "))).build();
        row.add_prefix(&adw::Avatar::new(32, Some(u.label()), true));
        let admin = adw::SwitchRow::builder().title("Administrator").subtitle("Can change the system, and other accounts").active(u.admin).sensitive(!last_admin).build();
        if last_admin {
            admin.set_subtitle("The only one: somebody has to be able to change the system");
        }
        let (me, name) = (self.me.clone(), u.name.clone());
        admin.connect_active_notify(move |s| {
            if let Some(p) = me.upgrade().filter(|p| !p.filling.get()) {
                p.change(&["admin", &name, if s.is_active() { "on" } else { "off" }], None, "");
            }
        });
        row.add_row(&admin);
        let action = |title: &str, label: &str, style: &str| {
            let r = adw::ActionRow::builder().title(title).build();
            let b = gui::button(label, style);
            r.add_suffix(&b);
            row.add_row(&r);
            b
        };
        let password = action("Password", "Change…", "");
        let remove = action("Remove This Account", "Remove…", "destructive-action");
        remove.set_sensitive(!own && !last_admin);
        let (me, user) = (self.me.clone(), u.clone());
        password.connect_clicked(move |_| {
            if let Some(p) = me.upgrade() {
                p.form(Some(&user));
            }
        });
        let (me, user) = (self.me.clone(), u.clone());
        remove.connect_clicked(move |_| {
            if let Some(p) = me.upgrade() {
                p.ask_remove(&user);
            }
        });
        UserRow { user: u.clone(), row, admin, password, remove }
    }

    /// Run the helper, then show what is there now (also when it failed: a
    /// switch goes back).
    fn change(&self, args: &[&str], secret: Option<String>, done: &'static str) {
        if self.busy.replace(true) {
            return;
        }
        self.sensitive(false);
        let argv = self.cfg.users.iter().cloned().chain(args.iter().map(|a| a.to_string())).collect();
        let me = self.me.clone();
        let then = move |out: Out| {
            let Some(p) = me.upgrade() else { return };
            p.busy.set(false);
            p.sensitive(true);
            p.shown.take();
            p.refresh();
            if out.ok {
                if !done.is_empty() {
                    gui::toast(&p.group, done);
                }
                return;
            }
            // (pkexec's own words are for a terminal)
            let why = out.stderr.lines().find_map(|l| l.strip_prefix("splash-users: "));
            gui::toast(&p.group, why.unwrap_or("Nothing was changed"));
        };
        (self.cfg.spawn_input)(argv, secret.unwrap_or_default(), Box::new(then));
    }

    fn sensitive(&self, on: bool) {
        self.group.set_sensitive(on);
        self.login.set_sensitive(on);
    }

    /// A new account, or a new password for `user`.
    pub fn form(&self, user: Option<&User>) -> Rc<Form> {
        let new = user.is_none();
        let (heading, ok) = if new { ("Add Account", "Add") } else { ("Change Password", "Change") };
        let body = user.map_or(String::new(), |u| format!("The new password of {}", u.label()));
        let dialog = adw::AlertDialog::new(Some(heading), (!body.is_empty()).then_some(&body));
        let fields = adw::PreferencesGroup::new();
        let full = adw::EntryRow::builder().title("Name").build();
        let name = adw::EntryRow::builder().title("Login Name").build();
        let password = adw::PasswordEntryRow::builder().title("Password").build();
        let again = adw::PasswordEntryRow::builder().title("Password Again").build();
        let admin = adw::SwitchRow::builder().title("Administrator").subtitle("Can change the system").build();
        for (row, shown) in [(full.upcast_ref::<gtk::Widget>(), new), (name.upcast_ref(), new), (password.upcast_ref(), true), (again.upcast_ref(), true), (admin.upcast_ref(), new)] {
            row.set_visible(shown);
            fields.add(row);
        }
        let problem = gtk::Label::builder().wrap(true).css_classes(["dim-label", "caption"]).build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.append(&fields);
        content.append(&problem);
        dialog.set_extra_child(Some(&content));
        dialog.add_responses(&[("cancel", "Cancel"), ("ok", ok)]);
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("ok"));
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        let f = Rc::new(Form { dialog, full, name, admin, password, again, problem });

        let taken: Vec<String> = self.rows.borrow().iter().map(|r| r.user.name.clone()).collect();
        let of = user.map(|u| u.name.clone());
        let check = {
            let f = Rc::downgrade(&f);
            move || {
                let Some(f) = f.upgrade() else { return };
                let (name, pw) = (of.clone().unwrap_or_else(|| f.name.text().into()), f.password.text());
                let wrong = if new && f.full.text().trim().is_empty() {
                    Some("")
                } else {
                    let account = new.then(|| full_problem(f.full.text().trim()).or(name_problem(&name)).or(taken.contains(&name).then_some("This login name is already in use"))).flatten();
                    account.or(password_problem(&name, &pw)).or((pw != f.again.text()).then_some("The passwords are not the same"))
                };
                f.problem.set_text(wrong.unwrap_or(""));
                f.dialog.set_response_enabled("ok", wrong.is_none());
            }
        };
        check();
        // the login name follows the name until it is typed itself
        let suggested = Rc::new(RefCell::new(String::new()));
        let (n, s) = (f.name.clone(), suggested.clone());
        f.full.connect_changed(move |full| {
            if n.text() == *s.borrow() {
                let next = suggest(&full.text());
                s.replace(next.clone());
                n.set_text(&next);
            }
        });
        for e in [f.full.upcast_ref::<gtk::Editable>(), f.name.upcast_ref(), f.password.upcast_ref(), f.again.upcast_ref()] {
            let check = check.clone();
            e.connect_changed(move |_| check());
        }
        let (me, fields, of) = (self.me.clone(), f.clone(), user.map(|u| u.name.clone()));
        let keep = RefCell::new(Some(fields));
        f.dialog.connect_response(None, move |_, r| {
            let (Some(p), Some(f)) = (me.upgrade(), keep.take()) else { return };
            if r != "ok" {
                return;
            }
            let secret = Some(format!("{}\n", f.password.text()));
            match &of {
                Some(name) => p.change(&["password", name], secret, "The password was changed"),
                None => {
                    let (name, full) = (f.name.text(), f.full.text());
                    let mut args = vec!["add", name.as_str(), full.trim()];
                    args.extend(f.admin.is_active().then_some("--admin"));
                    p.change(&args, secret, "The account was added");
                }
            }
        });
        f.dialog.present(Some(&self.group));
        f
    }

    /// Switched off: first say what that means.
    fn ask_no_password(&self) {
        let body = "Administrators, and every program they run, can then change the whole system, other accounts and disks without anybody being asked. This is also so for run0 and sudo in a terminal, and over a remote connection.\n\nLogging in and unlocking the screen still take the password.";
        let d = adw::AlertDialog::new(Some("Stop Asking for the Password?"), Some(body));
        d.add_responses(&[("cancel", "Cancel"), ("off", "Stop Asking")]);
        d.set_response_appearance("off", adw::ResponseAppearance::Destructive);
        d.set_close_response("cancel");
        d.set_default_response(Some("cancel"));
        let me = self.me.clone();
        d.connect_response(None, move |_, r| {
            let Some(p) = me.upgrade() else { return };
            if r == "off" {
                p.change(&["ask", "off"], None, "Administrators are no longer asked for a password");
            } else {
                // the switch goes back
                p.shown.take();
                p.refresh();
            }
        });
        d.present(Some(&self.group));
    }

    fn ask_remove(&self, u: &User) {
        let d = adw::AlertDialog::new(Some(&format!("Remove {}?", u.label())), Some("This account can no longer log in. Its files can stay in the Home folder of the disk, or be deleted for good."));
        d.add_responses(&[("cancel", "Cancel"), ("keep", "Keep Files"), ("delete", "Delete Files")]);
        d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        d.set_close_response("cancel");
        d.set_default_response(Some("cancel"));
        let (me, name) = (self.me.clone(), u.name.clone());
        d.connect_response(None, move |_, r| {
            let Some(p) = me.upgrade() else { return };
            match r {
                "keep" => p.change(&["remove", &name], None, "The account was removed"),
                "delete" => p.change(&["remove", &name, "--delete-files"], None, "The account and its files were removed"),
                _ => {}
            }
        });
        d.present(Some(&self.group));
    }
}
