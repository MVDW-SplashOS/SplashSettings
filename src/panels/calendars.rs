//! Signing in to the calendars of an online account. The calendars are kept
//! the same by the service of Calendar; what it needs is in SplashKit's
//! `splash-dav`.
//!
//! Apple and Nextcloud are CalDAV servers. Google and Microsoft let only apps
//! that are registered with them change a calendar; anyone can read one by
//! the address they give out for that.

use crate::gui;
use crate::online::{Account, Calendars};
use adw::prelude::*;
use gtk::{gio, glib};
use splash_dav::{How, Link, Login};
use std::rc::Rc;

const KEPT: &str = "It is kept on this computer in a file that only you can read, but not encrypted.";

struct Words {
    about: &'static str,
    /// where to get what is asked
    page: Option<(&'static str, &'static str)>,
    note: &'static str,
}

fn words(company: &str) -> Words {
    match company {
        "apple" => Words {
            about: "Apple wants a password just for this computer. Make one on your account page, under Sign-In and Security, App-Specific Passwords, and fill it in here.",
            page: Some(("Open Your Apple Account", "https://account.apple.com/account/manage")),
            note: "Your own Apple password does not work here. On the same page you can take this one away again.",
        },
        "google" => Words {
            about: "In Google Calendar's settings, choose your calendar, and copy the “Secret address in iCal format” from Integrate Calendar.",
            page: Some(("Open Google Calendar's Settings", "https://calendar.google.com/calendar/r/settings")),
            note: "You can see this calendar here, and change it at Google. Who has the address can see it too, so keep it to yourself. At work or school it may be switched off.",
        },
        "microsoft" => Words {
            about: "In Outlook's settings, under Calendar, Shared Calendars, publish your calendar with all details, and copy the ICS link.",
            page: Some(("Open Outlook's Settings", "https://outlook.live.com/calendar/0/options/calendar/SharedCalendars")),
            note: "You can see this calendar here, and change it at Microsoft. Who has the link can see it too, so keep it to yourself. At work or school it may be switched off.",
        },
        _ => Words {
            about: "Sign in to your server. With two-step login, make an app password there: Settings, Security.",
            page: None,
            note: "",
        },
    }
}

/// Nextcloud's calendars, from the address of its files or its front page.
pub fn server(text: &str) -> Option<String> {
    let t = text.trim().trim_end_matches('/');
    let t = if t.contains("://") { t.to_string() } else { format!("https://{t}") };
    let front = t.split("/remote.php").next().unwrap_or(&t).trim_end_matches("/index.php").trim_end_matches('/');
    splash_dav::link(front).map(|f| format!("{f}/remote.php/dav/"))
}

/// Does it work? Then keep it.
pub async fn keep(a: &Account, how: How) -> Result<(), String> {
    if let How::CalDav(l) = &how {
        if splash_dav::calendars(l).await?.is_empty() {
            return Err("There are no calendars in this account".into());
        }
    }
    splash_dav::put(splash_dav::Account { id: a.id.clone(), name: a.title(), how, on: true }).map_err(|e| e.to_string())
}

/// One more calendar of an account, by its address.
async fn add_link(a: &Account, text: &str) -> Result<(), String> {
    let url = splash_dav::link(text).ok_or("Paste the whole address, which starts with https://")?;
    let mut links = match a.calendar.as_ref().map(|c| &c.how) {
        Some(How::Links(l)) => l.clone(),
        _ => Vec::new(),
    };
    if links.iter().any(|l| l.url == url) {
        return Err("This calendar is here already".into());
    }
    let content = splash_dav::linked(&url).await?;
    let name = splash_dav::name(&content).unwrap_or_else(|| format!("Calendar {}", links.len() + 1));
    links.push(Link { url, name });
    keep(a, How::Links(links)).await
}

/// The dialog. `done` hears that it is linked. `known`: server and user.
pub fn link(parent: &impl IsA<gtk::Widget>, account: &Account, known: (String, String), done: Rc<dyn Fn()>) -> adw::Dialog {
    let c = account.company();
    let w = words(c.id);
    let page = adw::PreferencesPage::new();
    let group = gui::group("", w.about);
    let problem = gtk::Label::builder().wrap(true).css_classes(["error"]).build();
    let entry = |title: &str, text: &str| {
        let e = adw::EntryRow::builder().title(title).text(text).build();
        group.add(&e);
        e
    };
    let secret = |title: &str| {
        let e = adw::PasswordEntryRow::builder().title(title).build();
        group.add(&e);
        e.upcast::<adw::EntryRow>()
    };
    let links = c.calendar == Some(Calendars::Links);
    let rows = match (links, c.id) {
        (true, _) => vec![entry("Address of the Calendar", "")],
        (_, "apple") => vec![entry("Apple Account Email", &known.1), secret("App-Specific Password")],
        _ => vec![entry("Address", &known.0), entry("User Name", &known.1), secret("Password")],
    };
    let top = gui::group("", "");
    top.add(&problem);
    top.set_visible(false);
    page.add(&top);
    if let Some((label, url)) = w.page {
        let b = adw::ActionRow::builder().title(label).activatable(true).build();
        b.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        b.connect_activated(move |b| gtk::UriLauncher::new(url).launch(b.root().and_downcast::<gtk::Window>().as_ref(), gio::Cancellable::NONE, |_| {}));
        let g = gui::group("", w.about);
        group.set_description(None);
        g.add(&b);
        page.add(&g);
    }
    page.add(&group);
    let go = gui::button(if links { "Add" } else { "Sign In" }, "suggested-action");
    go.add_css_class("pill");
    go.set_halign(gtk::Align::Center);
    let below = gui::group("", "");
    below.add(&go);
    let note = [w.note, KEPT].iter().filter(|n| !n.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
    below.add(&gtk::Label::builder().label(note).wrap(true).justify(gtk::Justification::Center).margin_top(18).css_classes(["caption", "dim-label"]).build());
    page.add(&below);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    let dialog = adw::Dialog::builder().title("Calendar").content_width(440).content_height(540).child(&view).build();

    let check = {
        let (rows, go) = (rows.iter().map(|r| r.downgrade()).collect::<Vec<_>>(), go.downgrade());
        Rc::new(move || if let Some(go) = go.upgrade() {
            go.set_sensitive(rows.iter().filter_map(|r| r.upgrade()).all(|r| !r.text().trim().is_empty()));
        })
    };
    check();
    for r in &rows {
        let (check, go) = (check.clone(), go.downgrade());
        r.connect_changed(move |_| check());
        r.connect_entry_activated(move |_| if let Some(b) = go.upgrade().filter(|b| b.is_sensitive()) {
            b.emit_clicked();
        });
    }
    let (account, d) = (account.clone(), dialog.downgrade());
    go.connect_clicked(move |go| {
        let text: Vec<String> = rows.iter().map(|r| r.text().to_string()).collect();
        let (go, group, problem, account, done, d) = (go.clone(), group.clone(), (top.clone(), problem.clone()), account.clone(), done.clone(), d.clone());
        glib::spawn_future_local(async move {
            go.set_sensitive(false);
            group.set_sensitive(false);
            let login = |url: String, user: &str, pass: &str| How::CalDav(Login { url, user: user.trim().into(), pass: pass.trim().into() });
            let r = match &text[..] {
                [address] => add_link(&account, address).await,
                [user, pass] => keep(&account, login("https://caldav.icloud.com/".into(), user, pass)).await,
                [address, user, pass] => match server(address) {
                    Some(url) => keep(&account, login(url, user, pass)).await,
                    None => Err("This is not the address of a server".into()),
                },
                _ => Ok(()),
            };
            go.set_sensitive(true);
            group.set_sensitive(true);
            problem.0.set_visible(r.is_err());
            match r {
                // closed in the meantime: it is linked anyway
                Ok(()) => {
                    if let Some(d) = d.upgrade() {
                        d.close();
                    }
                    done();
                }
                Err(e) => problem.1.set_label(&e),
            }
        });
    });
    dialog.present(Some(parent));
    dialog
}

#[cfg(test)]
mod tests {
    #[test]
    fn servers() {
        for (a, b) in [("cloud.example.org", "https://cloud.example.org"), ("https://h/nc/index.php/", "https://h/nc"), ("http://h:80/remote.php/dav/files/me", "http://h:80")] {
            assert_eq!(super::server(a), Some(format!("{b}/remote.php/dav/")));
        }
        assert!(super::server("").is_none() && super::server("a b").is_none());
    }
}
