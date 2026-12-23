//! Asking for a password. polkit wants an "authentication agent" that shows
//! the question; the SplashOS desktop has none, so Settings is one, for
//! what Settings itself asks for (udisks, pkexec).
//!
//! The password goes to polkit's own setuid helper, which checks it and
//! tells polkit; nothing here decides anything.

use adw::prelude::*;
use gtk::glib::{self, Variant};
use gtk::gio;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const NAME: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY: &str = "/org/freedesktop/PolicyKit1/Authority";
const OBJECT: &str = "/com/splashos/Settings/AuthenticationAgent";
const HELPER: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";
const TRIES: usize = 3;
const XML: &str = r#"<node><interface name="org.freedesktop.PolicyKit1.AuthenticationAgent">
<method name="BeginAuthentication"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{ss}" direction="in"/><arg type="s" direction="in"/><arg type="a(sa{sv})" direction="in"/></method>
<method name="CancelAuthentication"><arg type="s" direction="in"/></method>
</interface></node>"#;

/// Field 22 of /proc/PID/stat; the name before it can have spaces and ).
fn start_time(stat: &str) -> Option<u64> {
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

/// Whose password: one's own when that will do.
fn who(identities: &Variant, own: u32) -> Option<u32> {
    let uids: Vec<u32> = identities
        .iter()
        .filter(|i| i.child_value(0).str() == Some("unix-user"))
        .filter_map(|i| glib::VariantDict::new(Some(&i.child_value(1))).lookup::<u32>("uid").ok().flatten())
        .collect();
    uids.iter().find(|u| **u == own).or(uids.first()).copied()
}

/// (login name, name for people)
fn user(passwd: &str, uid: u32) -> Option<(String, String)> {
    passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.get(2)?.parse() == Ok(uid)).then(|| {
            let full = f.get(4).and_then(|g| g.split(',').next()).unwrap_or("").trim();
            (f[0].to_string(), if full.is_empty() { f[0] } else { full }.to_string())
        })
    })
}

/// The dialog. None: cancelled.
pub struct Question {
    pub dialog: adw::AlertDialog,
    pub password: adw::PasswordEntryRow,
}

impl Question {
    pub fn new(message: &str, name: &str, wrong: bool) -> Question {
        let dialog = adw::AlertDialog::new(Some("Password Needed"), Some(message));
        let password = adw::PasswordEntryRow::builder().title(format!("Password of {}", glib::markup_escape_text(name))).activates_default(true).build();
        let list = adw::PreferencesGroup::new();
        list.add(&password);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.append(&list);
        if wrong {
            content.append(&gtk::Label::builder().label("That was not right. Try again").css_classes(["error"]).build());
        }
        dialog.set_extra_child(Some(&content));
        dialog.add_responses(&[("cancel", "Cancel"), ("ok", "Continue")]);
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("ok"));
        dialog.set_focus(Some(&password));
        Question { dialog, password }
    }

    pub async fn answer(self, over: &gtk::Widget) -> Option<String> {
        let said = self.dialog.clone().choose_future(over).await;
        let text = self.password.text().to_string();
        self.password.set_text("");
        (said == "ok").then_some(text)
    }
}

/// Lets polkit's helper check the password; true: polkit knows now.
async fn check(helper: &str, login: &str, cookie: &str, password: &str) -> Result<bool, glib::Error> {
    // a line each: anything else would be read as the next answer
    if [cookie, password].iter().any(|s| s.contains(['\n', '\0'])) {
        return Ok(false);
    }
    let argv = [helper, login].map(std::ffi::OsStr::new);
    let child = gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE)?;
    let (out, _) = child.communicate_utf8_future(Some(format!("{cookie}\n{password}\n"))).await?;
    Ok(child.is_successful() && out.is_some_and(|o| o.lines().any(|l| l == "SUCCESS")))
}

type Open = Rc<RefCell<HashMap<String, adw::AlertDialog>>>;

/// Err: the name of a polkit error, and why.
async fn begin(over: Option<gtk::Widget>, args: &Variant, open: &Open) -> Result<(), (&'static str, String)> {
    let failed = |why: &str| ("org.freedesktop.PolicyKit1.Error.Failed", why.to_string());
    let text = |i: usize| args.child_value(i).str().unwrap_or("").to_string();
    let (message, cookie) = (text(1), text(4));
    let over = over.ok_or_else(|| failed("there is no window to ask in"))?;
    // SAFETY: getuid has no preconditions and cannot fail
    let uid = who(&args.child_value(5), unsafe { libc::getuid() }).ok_or_else(|| failed("nobody can allow it"))?;
    let (login, name) = std::fs::read_to_string("/etc/passwd").ok().and_then(|p| user(&p, uid)).ok_or_else(|| failed("nobody can allow it"))?;
    for n in 0..TRIES {
        let q = Question::new(&message, &name, n > 0);
        open.borrow_mut().insert(cookie.clone(), q.dialog.clone());
        let password = q.answer(&over).await;
        open.borrow_mut().remove(&cookie);
        let Some(password) = password else { return Err(("org.freedesktop.PolicyKit1.Error.Cancelled", "cancelled".into())) };
        if check(HELPER, &login, &cookie, &password).await.map_err(|e| failed(e.message()))? {
            return Ok(());
        }
    }
    Err(failed("the password was not right"))
}

/// Be the agent of this process until it ends. `over` gives the window to
/// ask in.
pub async fn serve(over: impl Fn() -> Option<gtk::Widget> + 'static) -> Result<(), glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::System).await?;
    let node = gio::DBusNodeInfo::for_xml(XML)?;
    let info = node.lookup_interface("org.freedesktop.PolicyKit1.AuthenticationAgent").expect("it is in the XML");
    let (open, over) = (Open::default(), Rc::new(over));
    bus.register_object(OBJECT, &info)
        .method_call(move |bus, sender, _, _, method, args, call| {
            let (bus, sender, method, open, over) = (bus.clone(), sender.unwrap_or("").to_string(), method.to_string(), open.clone(), over.clone());
            glib::spawn_future_local(async move {
                // only polkit may make this window ask for a password
                let owner = bus.call_future(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetNameOwner", Some(&(NAME,).to_variant()), None, gio::DBusCallFlags::NONE, -1).await;
                if owner.ok().and_then(|o| o.get::<(String,)>()).is_none_or(|o| o.0 != sender) {
                    return call.return_dbus_error("org.freedesktop.DBus.Error.AccessDenied", "only polkit may ask");
                }
                if method == "CancelAuthentication" {
                    let dialog = args.child_value(0).str().and_then(|c| open.borrow().get(c).cloned());
                    if let Some(d) = dialog {
                        d.force_close();
                    }
                    return call.return_value(None);
                }
                match begin(over(), &args, &open).await {
                    Ok(()) => call.return_value(None),
                    Err((kind, why)) => call.return_dbus_error(kind, &why),
                }
            });
        })
        .build()?;

    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let subject = glib::VariantDict::new(None);
    subject.insert("pid", std::process::id());
    subject.insert("start-time", start_time(&stat).unwrap_or(0));
    // SAFETY: as above
    subject.insert("uid", unsafe { libc::getuid() } as i32);
    let subject = Variant::tuple_from_iter(["unix-process".to_variant(), subject.end()]);
    let locale = std::env::var("LANG").unwrap_or_else(|_| "C".into());
    let params = Variant::tuple_from_iter([subject, locale.to_variant(), OBJECT.to_variant()]);
    bus.call_future(Some(NAME), AUTHORITY, "org.freedesktop.PolicyKit1.Authority", "RegisterAuthenticationAgent", Some(&params), None, gio::DBusCallFlags::NONE, -1).await?;
    // polkit forgets the agent when its connection closes, and it does with
    // the last reference
    std::mem::forget(bus);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn this_process() {
        assert_eq!(start_time("12 (a b) c) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 777 20"), Some(777));
        assert!(start_time(&std::fs::read_to_string("/proc/self/stat").unwrap()).is_some_and(|t| t > 0));
    }

    #[test]
    fn whose_password() {
        let id = |kind: &str, uid: u32| {
            let d = glib::VariantDict::new(None);
            d.insert("uid", uid);
            Variant::tuple_from_iter([kind.to_variant(), d.end()])
        };
        let all = Variant::array_from_iter_with_type(glib::VariantTy::new("(sa{sv})").unwrap(), [id("unix-group", 5), id("unix-user", 1001), id("unix-user", 1000)]);
        assert_eq!((who(&all, 1000), who(&all, 7)), (Some(1000), Some(1001)));
        let passwd = "root:x:0:0::/root:/bin/sh\nmax:x:1000:1000:Max W,,:/home/max:/bin/sh\n";
        assert_eq!(user(passwd, 1000), Some(("max".into(), "Max W".into())));
        assert_eq!(user(passwd, 0), Some(("root".into(), "root".into())));
        assert_eq!(user(passwd, 5), None);
    }

    #[test]
    fn the_helper() {
        let f = std::env::temp_dir().join(format!("splash-polkit-helper-{}", std::process::id()));
        std::fs::write(&f, "#!/bin/sh\nread -r c; echo 'PAM_PROMPT_ECHO_OFF password:'; read -r p\n[ \"$1/$c/$p\" = 'max/cookie/a b\\c' ] && echo SUCCESS && exit 0\necho FAILURE; exit 1\n").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        let run = |password: &str| glib::MainContext::new().block_on(check(f.to_str().unwrap(), "max", "cookie", password)).unwrap();
        assert!(run("a b\\c"));
        assert!(!run("wrong") && !run("a b\\c\nx"));
        std::fs::remove_file(&f).unwrap();
    }
}
