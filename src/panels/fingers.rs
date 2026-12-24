//! Fingerprints on the Accounts page, for the person who is logged in: only
//! there when the computer has a reader (see src/fingers.rs).

use crate::fingers::{title, Fingers, Reader, Step, FINGERS};
use crate::gui::{self, Config};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

pub struct Prints {
    me: Weak<Prints>,
    fingers: Fingers,
    pub group: adw::PreferencesGroup,
    pub add: gtk::Button,
    /// finger, its row, and the button that forgets it
    pub rows: RefCell<Vec<(String, adw::ActionRow, gtk::Button)>>,
    reader: RefCell<Option<Reader>>,
    looked: Cell<Option<Instant>>,
    pub dialog: RefCell<Option<Rc<Learn>>>,
}

/// The dialog for a new finger.
pub struct Learn {
    pub dialog: adw::AlertDialog,
    pub which: adw::ComboRow,
    pub bar: gtk::ProgressBar,
    pub say: gtk::Label,
    choices: Vec<&'static str>,
    stop: gio::Cancellable,
}

impl Prints {
    pub fn new(cfg: &Rc<Config>) -> Rc<Prints> {
        let group = gui::group("Fingerprints", "Log in with a finger instead of the password. The password works too, and is still needed to change the system.");
        group.set_visible(false);
        let add = gui::button("Add Finger…", "");
        group.set_header_suffix(Some(&add));
        let p = Rc::new_cyclic(|me| Prints { me: me.clone(), fingers: Fingers { bus: cfg.fingers }, group, add, rows: RefCell::default(), reader: RefCell::default(), looked: Cell::default(), dialog: RefCell::default() });
        let me = p.me.clone();
        p.add.connect_clicked(move |_| {
            if let Some(p) = me.upgrade() {
                p.learn();
            }
        });
        p
    }

    /// The service starts for it, and stops when nobody asks for a while:
    /// not every time the page looks for changes.
    pub fn refresh(&self) {
        if self.looked.get().is_none_or(|l| l.elapsed() > Duration::from_secs(60)) {
            self.look();
        }
    }

    fn look(&self) {
        self.looked.set(Some(Instant::now()));
        let Some(me) = self.me.upgrade() else { return };
        glib::spawn_future_local(async move {
            let reader = me.fingers.reader().await;
            let known = match &reader {
                Some(r) => me.fingers.known(r).await,
                None => Vec::new(),
            };
            me.show(reader, known);
        });
    }

    fn show(&self, reader: Option<Reader>, known: Vec<String>) {
        self.group.set_visible(reader.is_some());
        self.add.set_sensitive(known.len() < FINGERS.len());
        *self.reader.borrow_mut() = reader;
        if self.rows.borrow().iter().map(|r| &r.0).eq(known.iter()) {
            return;
        }
        for (_, row, _) in self.rows.take() {
            self.group.remove(&row);
        }
        for finger in known {
            let row = adw::ActionRow::builder().title(title(&finger)).build();
            let forget = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Remove").valign(gtk::Align::Center).css_classes(["flat"]).build();
            row.add_suffix(&forget);
            let (me, f) = (self.me.clone(), finger.clone());
            forget.connect_clicked(move |b| {
                let Some(p) = me.upgrade() else { return };
                let Some(r) = p.reader.borrow().clone() else { return };
                b.set_sensitive(false);
                let (b, f) = (b.clone(), f.clone());
                glib::spawn_future_local(async move {
                    if let Err(e) = p.fingers.remove(&r, &f).await {
                        gui::toast(&p.group, &format!("The finger was not removed. {e}"));
                    }
                    b.set_sensitive(true);
                    p.look();
                });
            });
            self.group.add(&row);
            self.rows.borrow_mut().push((finger, row, forget));
        }
    }

    fn learn(&self) {
        let Some(reader) = self.reader.borrow().clone() else { return };
        let known: Vec<String> = self.rows.borrow().iter().map(|r| r.0.clone()).collect();
        let choices: Vec<&'static str> = FINGERS.iter().map(|f| f.0).filter(|f| !known.iter().any(|k| k == f)).collect();
        let dialog = adw::AlertDialog::new(Some("Add Finger"), None);
        let which = adw::ComboRow::builder().title("Finger").model(&gtk::StringList::new(&choices.iter().map(|c| title(c)).collect::<Vec<_>>())).build();
        let fields = adw::PreferencesGroup::new();
        fields.add(&which);
        let bar = gtk::ProgressBar::builder().visible(false).build();
        bar.update_property(&[gtk::accessible::Property::Label("How much of the finger is known")]);
        let say = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).label("Everybody whose finger is added here can use this account.").build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.append(&fields);
        content.append(&say);
        content.append(&bar);
        dialog.set_extra_child(Some(&content));
        dialog.add_responses(&[("cancel", "Cancel"), ("start", "Start")]);
        dialog.set_response_appearance("start", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("start"));
        dialog.set_close_response("cancel");
        let l = Rc::new(Learn { dialog, which, bar, say, choices, stop: gio::Cancellable::new() });
        *self.dialog.borrow_mut() = Some(l.clone());
        let me = self.me.clone();
        l.dialog.connect_response(None, move |_, r| {
            let Some(p) = me.upgrade() else { return };
            let Some(l) = p.dialog.borrow_mut().take() else { return };
            // every answer closes a dialog of this kind: the reader's part
            // is shown in a new one
            if r == "start" {
                p.read(&reader, l.choices[l.which.selected() as usize]);
            }
        });
        l.dialog.present(Some(&self.group));
    }

    fn read(&self, reader: &Reader, finger: &'static str) {
        let dialog = adw::AlertDialog::new(Some(title(finger)), None);
        let how = if reader.swipe { "Move the finger over the reader, again and again" } else { "Touch the reader with the finger, again and again" };
        let bar = gtk::ProgressBar::builder().build();
        bar.update_property(&[gtk::accessible::Property::Label("How much of the finger is known")]);
        let say = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).label("Waiting for the reader…").build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.append(&say);
        content.append(&bar);
        dialog.set_extra_child(Some(&content));
        dialog.add_responses(&[("cancel", "Cancel")]);
        dialog.set_close_response("cancel");
        let l = Rc::new(Learn { dialog, which: adw::ComboRow::new(), bar, say, choices: Vec::new(), stop: gio::Cancellable::new() });
        *self.dialog.borrow_mut() = Some(l.clone());
        let (me, stop) = (self.me.clone(), l.stop.clone());
        l.dialog.connect_response(None, move |_, _| {
            stop.cancel();
            if let Some(p) = me.upgrade() {
                p.dialog.borrow_mut().take();
            }
        });
        l.dialog.present(Some(&self.group));

        let (Some(me), r) = (self.me.upgrade(), reader.clone()) else { return };
        glib::spawn_future_local(async move {
            let (seen, stages, ok) = (Cell::new(0), r.stages, Rc::new(Cell::new(false)));
            let (ui, done) = (Rc::downgrade(&l), ok.clone());
            let said = move |s: Step| {
                let Some(l) = ui.upgrade() else { return };
                match s {
                    Step::Good => {
                        seen.set(seen.get() + 1);
                        l.bar.set_fraction((f64::from(seen.get()) / f64::from(stages)).min(1.0));
                        l.say.set_text("Good. Lift the finger and do it again");
                    }
                    Step::Again(why) | Step::Failed(why) => l.say.set_text(why),
                    Step::Done => {
                        l.bar.set_fraction(1.0);
                        l.say.set_text("Done. You can log in with this finger");
                        done.set(true);
                    }
                }
            };
            l.say.set_text(how);
            let end = me.fingers.add(&r, finger, said, l.stop.clone()).await;
            if let Err(e) = end {
                l.say.set_text(&format!("This did not work. {e}"));
            }
            if ok.get() {
                l.dialog.set_response_label("cancel", "Done");
            } else {
                l.dialog.set_response_label("cancel", "Close");
            }
            me.look();
        });
    }
}
