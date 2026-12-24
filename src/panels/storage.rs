//! Below the disks on the Storage page: what can go, and what the apps take.

use crate::disks::size;
use crate::gui::{self, Config};
use crate::storage::{ideas, App, Idea, Report};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

const STORE: &str = "splash-store";
/// Apps that are shown at first.
const FEW: usize = 5;
/// Seconds between two looks while the Store works.
const LOOK: u32 = 2;
/// The Store may have other work first, or a large download.
const LEAVES: Duration = Duration::from_secs(90);
const COMES: Duration = Duration::from_secs(3600);

/// The keys of what is no app.
const UNUSED: &str = "*unused";
const TRASH: &str = "*trash";

struct Work {
    name: String,
    /// the app is offloaded after it
    away: bool,
    until: Instant,
}

pub struct Storage {
    cfg: Rc<Config>,
    me: Weak<Storage>,
    pub ideas: adw::PreferencesGroup,
    pub apps: adw::PreferencesGroup,
    /// their rows, by the id of the app (or UNUSED, TRASH), with the button
    pub idea_rows: RefCell<Vec<(String, adw::ActionRow, gtk::Button)>>,
    pub app_rows: RefCell<Vec<(String, adw::ActionRow, Option<gtk::Button>)>>,
    pub more: adw::ActionRow,
    all: Cell<bool>,
    report: RefCell<Option<Report>>,
    trash: Cell<u64>,
    /// what is left on the disk with the files and apps, when that is little
    little: Cell<Option<u64>>,
    working: RefCell<HashMap<String, Work>>,
    looking: Cell<bool>,
    again: Cell<bool>,
    pub question: RefCell<Option<adw::AlertDialog>>,
    /// something went: the disks are to be read again
    pub changed: RefCell<Box<dyn Fn()>>,
}

impl Storage {
    pub fn new(cfg: &Rc<Config>) -> Rc<Storage> {
        let more = adw::ActionRow::builder().activatable(true).build();
        more.add_suffix(&gtk::Image::from_icon_name("pan-down-symbolic"));
        let apps = gui::group("Apps", "");
        let s = Rc::new_cyclic(|me| Storage {
            cfg: cfg.clone(),
            me: me.clone(),
            ideas: gui::group("Free Up Space", ""),
            apps,
            idea_rows: RefCell::default(),
            app_rows: RefCell::default(),
            more,
            all: Cell::new(false),
            report: RefCell::default(),
            trash: Cell::new(0),
            little: Cell::new(None),
            working: RefCell::default(),
            looking: Cell::new(false),
            again: Cell::new(false),
            question: RefCell::default(),
            changed: RefCell::new(Box::new(|| ())),
        });
        s.ideas.set_visible(false);
        s.apps.set_visible(false);
        let me = s.me.clone();
        s.more.connect_activated(move |_| {
            if let Some(s) = me.upgrade() {
                s.all.set(true);
                s.fill();
            }
        });
        s
    }

    fn trash_dir(&self) -> Option<String> {
        let env = |k: &str| self.cfg.sys.env(k).filter(|v| v.starts_with('/'));
        env("XDG_DATA_HOME").or_else(|| Some(env("HOME")? + "/.local/share")).map(|d| d + "/Trash/files")
    }

    /// `little`: what is left, when that is not much.
    pub fn full(&self, little: Option<u64>) {
        if self.little.replace(little) != little {
            self.fill();
        }
    }

    /// Asks the Store what there is.
    pub fn look(&self) {
        if self.looking.replace(true) {
            // what changed since it started is not in it
            return self.again.set(true);
        }
        let me = self.me.clone();
        self.cfg.spawn(&[STORE, "--storage"], move |out| {
            let Some(s) = me.upgrade() else { return };
            let report = if out.ok { Report::parse(&out.stdout) } else { None };
            let done = move |s: &Storage, trash: u64| {
                s.looking.set(false);
                let new = *s.report.borrow() != report || s.trash.get() != trash;
                s.trash.set(trash);
                if new {
                    s.report.replace(report);
                }
                let ended = s.settle();
                if new || ended {
                    s.fill();
                }
                if ended {
                    (s.changed.borrow())();
                }
                if s.again.take() {
                    s.look();
                }
            };
            let Some(dir) = s.trash_dir() else { return done(&s, 0) };
            let me = s.me.clone();
            s.cfg.spawn(&["du", "-s", "-B1", "--", &dir], move |out| {
                if let Some(s) = me.upgrade() {
                    done(&s, out.stdout.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0));
                }
            });
        });
    }

    /// Takes what is done, or takes too long, off the list of work.
    fn settle(&self) -> bool {
        let report = self.report.borrow();
        let (mut any, mut late) = (false, Vec::new());
        self.working.borrow_mut().retain(|id, w| {
            // (these say themselves when they are done)
            if id.starts_with('*') {
                return true;
            }
            let there = report.as_ref().and_then(|r| r.app(id)).map(|a| a.away);
            let stays = there != Some(w.away) && Instant::now() < w.until;
            if !stays && there != Some(w.away) {
                late.push(format!("{} could not be {}. The Store may know why", w.name, if w.away { "offloaded" } else { "downloaded" }));
            }
            any |= !stays;
            stays
        });
        late.iter().for_each(|t| gui::toast(&self.apps, t));
        any
    }

    /// Has the Store take an app away or bring it back, and looks until it has.
    fn move_app(&self, a: &App) {
        let away = !a.away;
        let work = Work { name: a.name.clone(), away, until: Instant::now() + if away { LEAVES } else { COMES } };
        if self.working.borrow_mut().insert(a.id.clone(), work).is_some() {
            return;
        }
        self.fill();
        // it ends at once when the Store is open: that one does it then
        let (me, id) = (self.me.clone(), a.id.clone());
        self.cfg.spawn(&[STORE, if away { "--offload" } else { "--restore" }, &a.id], move |out| {
            let Some(s) = me.upgrade() else { return };
            if !out.ok {
                if let Some(w) = s.working.borrow_mut().get_mut(&id) {
                    w.until = Instant::now();
                }
            }
            s.look();
        });
        let (me, id) = (self.me.clone(), a.id.clone());
        glib::timeout_add_seconds_local(LOOK, move || {
            let Some(s) = me.upgrade().filter(|s| s.working.borrow().contains_key(&id)) else { return glib::ControlFlow::Break };
            s.look();
            glib::ControlFlow::Continue
        });
    }

    /// A command that is done when it ends.
    fn tidy(&self, key: &'static str, argv: &[&str], done: &'static str) {
        self.working.borrow_mut().insert(key.into(), Work { name: String::new(), away: true, until: Instant::now() + COMES });
        self.fill();
        let me = self.me.clone();
        self.cfg.spawn(argv, move |out| {
            let Some(s) = me.upgrade() else { return };
            s.working.borrow_mut().remove(key);
            s.fill();
            gui::toast(&s.ideas, if out.ok { done } else { "It did not work. Nothing more was removed" });
            s.look();
            (s.changed.borrow())();
        });
    }

    fn ask_trash(&self) {
        let q = adw::AlertDialog::new(Some("Empty the Trash?"), Some(&format!("The {} in it will be deleted for good, also what is in the trash of other disks.", size(self.trash.get()))));
        q.add_responses(&[("cancel", "Cancel"), ("ok", "Empty Trash")]);
        q.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
        q.set_close_response("cancel");
        q.set_default_response(Some("cancel"));
        let me = self.me.clone();
        q.connect_response(Some("ok"), move |_, _| {
            if let Some(s) = me.upgrade() {
                s.tidy(TRASH, &["gio", "trash", "--empty"], "The trash is empty");
            }
        });
        q.present(Some(&self.ideas));
        self.question.replace(Some(q));
    }

    fn icon(a: &App) -> gtk::Image {
        let icon = match &a.icon {
            Some(f) => gio::FileIcon::new(&gio::File::for_path(f)).upcast::<gio::Icon>(),
            None => gio::ThemedIcon::new("application-x-executable").upcast(),
        };
        gtk::Image::builder().gicon(&icon).pixel_size(32).build()
    }

    /// The button at the end of a row, or that it is being done.
    fn button(&self, row: &adw::ActionRow, key: &str, label: &str, run: impl Fn(&Storage) + 'static) -> gtk::Button {
        let busy = self.working.borrow().contains_key(key);
        if busy {
            row.add_suffix(&gtk::Spinner::builder().spinning(true).valign(gtk::Align::Center).build());
        }
        let b = gui::button(label, "");
        b.set_sensitive(!busy);
        let me = self.me.clone();
        b.connect_clicked(move |_| {
            if let Some(s) = me.upgrade() {
                run(&s);
            }
        });
        row.add_suffix(&b);
        b
    }

    fn fill(&self) {
        // (the button with the focus may be on a row that goes)
        for (_, r, _) in self.idea_rows.borrow_mut().drain(..) {
            self.ideas.remove(&r);
        }
        for (_, r, _) in self.app_rows.borrow_mut().drain(..) {
            self.apps.remove(&r);
        }
        if self.more.parent().is_some() {
            self.apps.remove(&self.more);
        }
        let report = self.report.borrow().clone();
        let little = self.little.get();
        let known = report.clone().unwrap_or_default();
        let line = |title: &str, about: &str, icon: gtk::Image| {
            let r = adw::ActionRow::builder().title(glib::markup_escape_text(title)).subtitle(glib::markup_escape_text(about)).build();
            r.add_prefix(&icon);
            r
        };
        let sign = |name: &str| gtk::Image::builder().icon_name(name).pixel_size(24).margin_start(4).margin_end(4).build();

        let all = ideas(&known, self.trash.get(), little.is_some());
        self.ideas.set_visible(!all.is_empty());
        self.ideas.set_description(little.map(|l| format!("Only {} is left for your files and apps. These free up the most.", size(l))).as_deref());
        for i in all {
            let frees = size(i.frees());
            let (key, row, button) = match i {
                Idea::Unused(_) => {
                    let r = line("Leftovers of Apps", &format!("{frees} · Parts that no app needs any more"), sign("application-x-addon-symbolic"));
                    let b = self.button(&r, UNUSED, "Remove", |s| s.tidy(UNUSED, &[STORE, "--clean"], "The leftovers are gone"));
                    (UNUSED.to_string(), r, b)
                }
                Idea::Trash(_) => {
                    let r = line("Trash", &format!("{frees} · Files you deleted"), sign("user-trash-symbolic"));
                    let b = self.button(&r, TRASH, "Empty…", Storage::ask_trash);
                    (TRASH.to_string(), r, b)
                }
                Idea::Offload(a) => {
                    let r = line(&format!("Offload {}", a.name), &format!("{frees} · Its icon and data stay"), Storage::icon(&a));
                    let app = a.clone();
                    let b = self.button(&r, &a.id, "Offload", move |s| s.move_app(&app));
                    (a.id, r, b)
                }
            };
            self.ideas.add(&row);
            self.idea_rows.borrow_mut().push((key, row, button));
        }

        self.apps.set_visible(!known.apps.is_empty());
        let movable = known.apps.iter().any(|a| a.away || a.can_offload);
        self.apps.set_description(movable.then_some("Offloading takes an app away and keeps its icon and data. Press the icon to download it again."));
        let shown = if self.all.get() || known.apps.len() <= FEW + 1 { known.apps.len() } else { FEW };
        for a in &known.apps[..shown] {
            let data = (a.data > 0).then(|| format!("{} of data", size(a.data)));
            let about = if a.away { vec![format!("Offloaded, {} saved", size(a.size))] } else { vec![size(a.size)] };
            let row = line(&a.name, &about.into_iter().chain(data).collect::<Vec<_>>().join(" · "), Storage::icon(a));
            let app = a.clone();
            let button = (a.away || a.can_offload).then(|| self.button(&row, &a.id, if a.away { "Download" } else { "Offload" }, move |s| s.move_app(&app)));
            self.apps.add(&row);
            self.app_rows.borrow_mut().push((a.id.clone(), row, button));
        }
        if shown < known.apps.len() {
            self.more.set_title(&format!("Show All {} Apps", known.apps.len()));
            self.apps.add(&self.more);
        }
    }
}
