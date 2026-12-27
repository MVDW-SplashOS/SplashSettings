//! Accounts › Connected Computers: the other computers of the SplashOS
//! account, straight from this one to them. `splash-link` of SplashLink keeps
//! the connections, and reads the switches here from the file they are in.

use crate::cloud::{Cloud, Part};
use crate::gui;
use adw::prelude::*;
use gtk::{gio, glib};
use splash_link_client::{self as link, Computer, How, Stage, State, Transfer};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

const EXPLAIN: &str = "Computers that are signed in to your account find each other on the same network and over the internet. \
What goes between them is encrypted, and does not go through your account.";

pub struct Moving {
    pub id: String,
    pub row: adw::ActionRow,
    bar: gtk::ProgressBar,
    pub stop: gtk::Button,
}

pub struct Computers {
    me: Weak<Computers>,
    pub open: adw::ActionRow,
    pub dialog: adw::PreferencesDialog,
    list: adw::PreferencesGroup,
    pub rows: RefCell<Vec<(Computer, adw::ActionRow, gtk::Button)>>,
    nobody: adw::ActionRow,
    pub parts: Vec<(Part, adw::SwitchRow)>,
    transfers: adw::PreferencesGroup,
    pub moving: RefCell<Vec<Moving>>,
    watch: RefCell<Option<link::Watch>>,
}

fn about(t: &Transfer) -> String {
    let (to, size) = (&t.computer, |n: u64| glib::format_size(n));
    match (&t.stage, t.sending) {
        (Stage::Waiting, _) => format!("Waiting for {to}"),
        (Stage::Moving, true) => format!("To {to}, {} of {}", size(t.done), size(t.total)),
        (Stage::Moving, false) => format!("From {to}, {} of {}", size(t.done), size(t.total)),
        (Stage::Done, true) => format!("Sent to {to}"),
        (Stage::Done, false) => format!("From {to}, in Downloads"),
        (Stage::Failed(why), _) => why.clone(),
        (Stage::Stopped, _) => "Stopped".into(),
    }
}

impl Computers {
    pub fn new(cloud: &Cloud) -> Rc<Computers> {
        let open = gui::next("Connected Computers", "Send files, and share the clipboard and notifications");
        let list = gui::group("Computers", EXPLAIN);
        let nobody = adw::ActionRow::builder().title("No Other Computers").subtitle("Sign in to your account on another computer with SplashOS").build();
        list.add(&nobody);
        let share = gui::group("Share With Your Computers", "");
        let parts = Part::LINK.into_iter().map(|p| {
            let (title, about) = match p {
                Part::Clipboard => ("Clipboard", "Copy on one, paste on another: text and pictures, but no passwords from Passwords"),
                Part::Notifications => ("Notifications", "Seen on all of them, and dismissed on all of them"),
                _ => ("Files", "Your other computers can send files to Downloads"),
            };
            let row = adw::SwitchRow::builder().title(title).subtitle(about).active(cloud.syncs(p)).build();
            let cloud = cloud.clone();
            row.connect_active_notify(move |row| {
                if row.is_active() != cloud.syncs(p) {
                    if let Err(e) = cloud.set_syncs(p, row.is_active()) {
                        gui::toast(row, &e);
                    }
                }
            });
            share.add(&row);
            (p, row)
        }).collect();
        let transfers = gui::group("Files on Their Way", "");
        transfers.set_visible(false);
        let page = adw::PreferencesPage::new();
        for g in [&list, &transfers, &share] {
            page.add(g);
        }
        let dialog = adw::PreferencesDialog::builder().title("Connected Computers").content_height(560).build();
        dialog.add(&page);

        let c = Rc::new_cyclic(|me: &Weak<Computers>| Computers { me: me.clone(), open, dialog, list, rows: RefCell::default(), nobody, parts, transfers, moving: RefCell::default(), watch: RefCell::default() });
        let me = c.me.clone();
        c.open.connect_activated(move |row| {
            if let Some(c) = me.upgrade() {
                c.dialog.present(Some(row));
                c.follow();
            }
        });
        // nothing to follow when nobody looks
        let me = c.me.clone();
        c.dialog.connect_closed(move |_| {
            if let Some(c) = me.upgrade() {
                c.watch.take();
            }
        });
        c
    }

    fn follow(&self) {
        let me = self.me.clone();
        let look = move || {
            let me = me.clone();
            glib::spawn_future_local(async move {
                let now = link::state().await;
                if let Some(c) = me.upgrade() {
                    c.show(&now);
                }
            });
        };
        look();
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            let w = link::watch(look).await;
            if let Some(c) = me.upgrade().filter(|c| c.dialog.is_mapped()) {
                c.watch.replace(w);
            }
        });
    }

    pub fn show(&self, s: &State) {
        // the same ones: only what is said about them changes
        let same = |a: &[(Computer, adw::ActionRow, gtk::Button)]| a.iter().map(|r| (r.0.id, &r.0.name)).eq(s.computers.iter().map(|c| (c.id, &c.name)));
        if !same(&self.rows.borrow()) {
            for (_, row, _) in self.rows.take() {
                self.list.remove(&row);
            }
            for c in &s.computers {
                let row = adw::ActionRow::builder().title(&c.name).use_markup(false).build();
                row.add_prefix(&gtk::Image::from_icon_name("computer-symbolic"));
                let send = gui::button("Send Files…", "");
                row.add_suffix(&send);
                let (me, id) = (self.me.clone(), c.id);
                send.connect_clicked(move |b| {
                    let (me, b) = (me.clone(), b.clone());
                    glib::spawn_future_local(async move {
                        if let Some(c) = me.upgrade() {
                            c.choose(id, &b).await;
                        }
                    });
                });
                self.list.add(&row);
                self.rows.borrow_mut().push((c.clone(), row, send));
            }
        }
        for (r, c) in self.rows.borrow_mut().iter_mut().zip(&s.computers) {
            r.1.set_subtitle(c.how.text());
            r.0 = c.clone();
        }
        self.nobody.set_visible(s.computers.is_empty());

        if !self.moving.borrow().iter().map(|m| &m.id).eq(s.transfers.iter().map(|t| &t.id)) {
            for m in self.moving.take() {
                self.transfers.remove(&m.row);
            }
            for t in &s.transfers {
                let row = adw::ActionRow::builder().title(&t.title).use_markup(false).build();
                let bar = gtk::ProgressBar::builder().valign(gtk::Align::Center).width_request(100).build();
                row.add_suffix(&bar);
                let stop = gtk::Button::builder().icon_name("process-stop-symbolic").tooltip_text("Stop").valign(gtk::Align::Center).css_classes(["flat"]).build();
                row.add_suffix(&stop);
                let id = t.id.clone();
                stop.connect_clicked(move |b| {
                    b.set_sensitive(false);
                    let id = id.clone();
                    glib::spawn_future_local(async move { link::stop(&id).await });
                });
                self.transfers.add(&row);
                self.moving.borrow_mut().push(Moving { id: t.id.clone(), row, bar, stop });
            }
        }
        for (m, t) in self.moving.borrow().iter().zip(&s.transfers) {
            m.row.set_subtitle(&about(t));
            m.bar.set_visible(t.stage == Stage::Moving);
            m.bar.set_fraction(if t.total > 0 { (t.done as f64 / t.total as f64).clamp(0.0, 1.0) } else { 0.0 });
            m.stop.set_visible(matches!(t.stage, Stage::Waiting | Stage::Moving));
        }
        self.transfers.set_visible(!s.transfers.is_empty());
    }

    async fn choose(&self, to: i64, near: &gtk::Button) {
        let window = near.root().and_downcast::<gtk::Window>();
        // (somebody closed it)
        let Ok(files) = gtk::FileDialog::builder().title("Send Files").accept_label("_Send").build().open_multiple_future(window.as_ref()).await else { return };
        let paths: Vec<PathBuf> = files.iter::<gio::File>().flatten().filter_map(|f| f.path()).collect();
        if paths.is_empty() {
            return;
        }
        let away = self.rows.borrow().iter().any(|r| r.0.id == to && r.0.how == How::Away);
        let said = match link::send(to, &paths).await {
            Ok(_) if away => "They are sent when that computer is connected".into(),
            Ok(_) => return,
            Err(e) => e,
        };
        self.dialog.add_toast(adw::Toast::new(&glib::markup_escape_text(&said)));
    }
}
