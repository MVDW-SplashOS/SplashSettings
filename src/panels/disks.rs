//! Disks: every disk with what is on it (crate::disks). A volume opens to
//! mount, rename, check, format or delete it. udisks does the work; what
//! SplashOS runs from is locked.

use crate::disks::arrange::Place;
use crate::disks::mover::{RESULT, SCHEDULED};
use crate::disks::{self, Disk, Format, Part, Role, Step, Volume};
use crate::gui::{self, Config};
use crate::panels::partmap::{room, swatch, PartMap};
use crate::panels::storage::Storage;
use adw::prelude::*;
use gtk::glib::{self, Variant};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

/// How often the page looks whether a disk came, went or was mounted, in
/// seconds.
const LOOK: u32 = 2;
const GB: f64 = 1e9;

type R<T> = Result<T, String>;
type Make = Box<dyn FnOnce(&Disk) -> R<Vec<Step>>>;

pub struct VolumeRow {
    pub volume: Volume,
    pub row: adw::ExpanderRow,
    /// what can be done with it: "mount", "format", ...
    pub actions: Vec<(&'static str, adw::ActionRow)>,
}

pub struct DiskGroup {
    pub disk: Disk,
    pub group: adw::PreferencesGroup,
    pub erase: gtk::Button,
    pub eject: gtk::Button,
    pub volumes: Vec<VolumeRow>,
    pub editor: Option<Rc<Editor>>,
    /// (offset, button) of the free spaces
    pub free: Vec<(u64, gtk::Button)>,
}

/// The map of a disk, and what somebody wants to change on it.
pub struct Editor {
    pub map: PartMap,
    /// what would change
    pub summary: gtk::Label,
    pub undo: gtk::Button,
    pub apply: gtk::Button,
}

/// The dialog for a new volume.
pub struct Form {
    pub dialog: adw::AlertDialog,
    pub kind: adw::ComboRow,
    pub name: adw::EntryRow,
    pub size: adw::SpinRow,
    /// "everything on it may go"
    pub sure: gtk::CheckButton,
    pub problem: gtk::Label,
    pub formats: Vec<Format>,
}

/// The dialog for another size.
pub struct Resize {
    pub dialog: adw::AlertDialog,
    /// in GB
    pub size: adw::SpinRow,
    /// in GB: where it starts, after what is in front of it
    pub before: adw::SpinRow,
    pub note: gtk::Label,
}

/// The bytes for what is in the dialog; none: as it is.
fn wanted(gb: f64, now: u64, (min, max): (u64, u64)) -> Option<u64> {
    // the row shows two digits
    let is = |bytes: u64| (gb - bytes as f64 / GB).abs() < 0.0051;
    match () {
        _ if is(now) => None,
        _ if is(max) => Some(max),
        _ if is(min) => Some(min),
        _ => Some((((gb * GB) as u64 >> 20) << 20).clamp(min, max)),
    }
}

/// What is to be done when the computer starts, or how that went.
pub struct Waiting {
    group: adw::PreferencesGroup,
    pub row: adw::ActionRow,
    pub cancel: gtk::Button,
    pub restart: gtk::Button,
}

/// What a new place means, in words.
fn change(v: &Volume, p: &Place) -> String {
    let mut all = vec![];
    if p.size != v.size {
        all.push(format!("{} → {}", disks::size(v.size), disks::size(p.size)));
    }
    if p.offset != v.offset {
        all.push(format!("starts {} {}", disks::size(p.offset.abs_diff(v.offset)), if p.offset < v.offset { "earlier" } else { "later" }));
    }
    format!("{}: {}", v.title(), all.join(", "))
}

/// What the form is for.
#[derive(Clone)]
enum Job {
    Format(Volume),
    Erase,
    /// offset and size of the free space
    Create(u64, u64),
}

pub struct Disks {
    cfg: Rc<Config>,
    me: Weak<Disks>,
    pub page: adw::NavigationPage,
    content: adw::PreferencesPage,
    /// what is being done
    pub banner: adw::Banner,
    pub groups: RefCell<Vec<DiskGroup>>,
    /// what can go, and the apps: below the disk they are on
    pub storage: Rc<Storage>,
    trouble: RefCell<Option<adw::PreferencesGroup>>,
    shown: RefCell<Option<(R<Vec<Disk>>, bool, [String; 2])>>,
    /// what is wanted but not applied, by disk
    wanted: Rc<RefCell<HashMap<String, Vec<Place>>>>,
    /// the partitions change at the next start, or did not
    pub waiting: RefCell<Option<Waiting>>,
    /// the volumes that are open
    open: Rc<RefCell<HashSet<String>>>,
    pub question: RefCell<Option<adw::AlertDialog>>,
    pub last_form: RefCell<Weak<Form>>,
    pub last_resize: RefCell<Weak<Resize>>,
    pub busy: Cell<bool>,
    stamp: RefCell<String>,
}

/// udisks' words, for people.
fn words(e: &str) -> String {
    let low = e.to_lowercase();
    if low.contains("not authorized") || low.contains("dismissed") {
        "It was not allowed. Nothing more was changed".into()
    } else if low.contains("busy") || low.contains("in use") {
        "It is in use. Close the files and apps that use it and try again".into()
    } else if low.contains("smaller than minimum") || low.contains("no space left") {
        "Its files do not fit in that size. They are all still there".into()
    } else {
        e.trim().lines().last().unwrap_or("It did not work").to_string()
    }
}

fn find<'a>(disk: &'a Disk, path: &str) -> R<&'a Volume> {
    disk.volumes().find(|v| v.path == path).ok_or_else(|| "The volume is gone".to_string())
}

impl Disks {
    pub fn new(cfg: &Rc<Config>) -> Rc<Disks> {
        let content = adw::PreferencesPage::new();
        let banner = adw::Banner::new("");
        let page = gui::page("Storage", &content, Some(banner.upcast_ref()));
        let d = Rc::new_cyclic(|me| Disks {
            cfg: cfg.clone(),
            me: me.clone(),
            page,
            content,
            banner,
            groups: RefCell::default(),
            storage: Storage::new(cfg),
            trouble: RefCell::default(),
            shown: RefCell::default(),
            wanted: Rc::default(),
            waiting: RefCell::default(),
            open: Rc::default(),
            question: RefCell::default(),
            last_form: RefCell::default(),
            last_resize: RefCell::default(),
            busy: Cell::new(false),
            stamp: RefCell::default(),
        });
        let me = d.me.clone();
        *d.storage.changed.borrow_mut() = Box::new(move || {
            if let Some(d) = me.upgrade() {
                d.disks();
            }
        });
        let me = d.me.clone();
        cfg.advanced.follow(move |on| {
            let Some(d) = me.upgrade() else { return };
            d.content.set_description(if on { "" } else { "The disks in and on this computer. The advanced settings show every partition." });
            if d.page.is_mapped() {
                d.refresh();
            }
        });
        let me = d.me.clone();
        glib::timeout_add_seconds_local(LOOK, move || {
            let Some(d) = me.upgrade() else { return glib::ControlFlow::Break };
            if d.page.is_mapped() && !d.busy.get() && disks::stamp(&*d.cfg.sys) != *d.stamp.borrow() {
                d.refresh();
            }
            glib::ControlFlow::Continue
        });
        d
    }

    pub fn refresh(&self) {
        self.disks();
        self.storage.look();
    }

    fn disks(&self) {
        if self.busy.get() {
            return;
        }
        *self.stamp.borrow_mut() = disks::stamp(&*self.cfg.sys);
        let advanced = self.cfg.advanced.on();
        let now = (disks::scan(&*self.cfg.sys).map(|all| all.into_iter().filter(|d| advanced || !d.image).collect::<Vec<_>>()), advanced, [SCHEDULED, RESULT].map(|f| self.cfg.sys.read(f).unwrap_or_default()));
        if self.shown.borrow().as_ref() == Some(&now) {
            return;
        }
        for g in self.groups.borrow_mut().drain(..) {
            self.content.remove(&g.group);
        }
        if let Some(g) = self.trouble.take() {
            self.content.remove(&g);
        }
        if let Some(w) = self.waiting.take() {
            self.content.remove(&w.group);
        }
        let old = self.shown.borrow().as_ref().and_then(|s| s.0.clone().ok()).unwrap_or_default();
        // (another disk by the same name)
        self.wanted.borrow_mut().retain(|path, _| now.0.iter().flatten().any(|d| d.path == *path && old.iter().any(|o| o.same(d))));
        self.wait(&now.2);
        let below = [&self.storage.ideas, &self.storage.apps];
        for g in below.into_iter().filter(|g| g.parent().is_some()) {
            self.content.remove(g);
        }
        let trouble = match &now.0 {
            Err(e) => Some(e.as_str()),
            Ok(all) if all.is_empty() => Some("There are no disks"),
            Ok(_) => None,
        };
        if let Some(t) = trouble {
            let g = gui::group("", t);
            self.content.add(&g);
            self.trouble.replace(Some(g));
        }
        let home = |d: &Disk| d.volumes().find(|v| v.role == Some(Role::Data) && !v.mounts.is_empty()).cloned();
        let mut full = None;
        for d in now.0.iter().flatten() {
            let g = self.group(d, advanced, !now.2[0].is_empty());
            self.content.add(&g.group);
            self.groups.borrow_mut().push(g);
            if let Some(v) = home(d).filter(|_| below[0].parent().is_none()) {
                full = v.left.filter(|_| v.almost_full());
                below.into_iter().for_each(|g| self.content.add(g));
            }
        }
        for g in below.into_iter().filter(|g| g.parent().is_none()) {
            self.content.add(g);
        }
        self.storage.full(full);
        self.shown.replace(Some(now));
    }

    /// What happens at the next start, or went wrong at this one.
    fn wait(&self, [scheduled, result]: &[String; 2]) {
        let failed = !result.is_empty() && result != "ok";
        if scheduled.is_empty() && !failed {
            return;
        }
        let group = adw::PreferencesGroup::new();
        let row = adw::ActionRow::builder().use_markup(false).build();
        let (cancel, restart) = (gui::button("Cancel", ""), gui::button("Restart", "suggested-action"));
        if scheduled.is_empty() {
            row.set_title("The partitions were not changed");
            row.set_subtitle(result);
        } else {
            row.set_title("The partitions change when the computer restarts");
            row.set_subtitle(&scheduled.lines().collect::<Vec<_>>().join(", "));
            row.add_suffix(&cancel);
            row.add_suffix(&restart);
        }
        let me = self.me.clone();
        cancel.connect_clicked(move |_| {
            let Some(p) = me.upgrade() else { return };
            let me = p.me.clone();
            p.cfg.spawn(&["pkexec", "/usr/bin/splash-disks", "cancel"], move |out| {
                let Some(p) = me.upgrade() else { return };
                if !out.ok {
                    gui::toast(&p.page, &words(out.text().trim_start_matches("ERROR ")));
                }
                p.refresh();
            });
        });
        let me = self.me.clone();
        restart.connect_clicked(move |_| {
            if let Some(p) = me.upgrade() {
                p.restart();
            }
        });
        group.add(&row);
        self.content.add(&group);
        self.waiting.replace(Some(Waiting { group, row, cancel, restart }));
    }

    fn restart(&self) {
        let argv: Vec<&str> = self.cfg.reboot.iter().map(String::as_str).collect();
        let me = self.me.clone();
        self.cfg.spawn(&argv, move |out| {
            if let (false, Some(p)) = (out.ok, me.upgrade()) {
                gui::toast(&p.page, "The computer could not be restarted");
            }
        });
    }

    fn group(&self, d: &Disk, advanced: bool, scheduled: bool) -> DiskGroup {
        let mut about = vec![disks::size(d.size), d.kind.to_string()];
        about.extend(advanced.then(|| d.device.clone()));
        about.extend(d.health.as_ref().and_then(|h| h.temperature).filter(|_| advanced).map(|t| format!("{t} °C")));
        about.extend(d.read_only.then(|| "Write protected".to_string()));
        let group = gui::group(&glib::markup_escape_text(&d.name), &glib::markup_escape_text(&about.join(" · ")));

        let erase = gui::button("Erase…", "");
        // simple: not the disks in the computer, unless there is nothing on it
        erase.set_visible(d.locked.is_none() && (advanced || d.removable || d.volumes().next().is_none()));
        let eject = gtk::Button::builder().icon_name("media-eject-symbolic").tooltip_text("Eject").valign(gtk::Align::Center).build();
        eject.set_visible(d.locked.is_none() && d.removable && (d.power_off || d.ejectable));
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.append(&erase);
        buttons.append(&eject);
        group.set_header_suffix(Some(&buttons));
        let (me, disk) = (self.me.clone(), d.clone());
        erase.connect_clicked(move |_| {
            if let Some(p) = me.upgrade() {
                p.form(&disk, Job::Erase);
            }
        });
        let (me, disk) = (self.me.clone(), d.clone());
        eject.connect_clicked(move |_| {
            if let Some(p) = me.upgrade() {
                p.go("Ejecting…", &disk, Box::new(Disk::eject), |p, _| gui::toast(&p.page, "It can be taken out now"));
            }
        });

        if d.health.as_ref().is_some_and(|h| !h.good) {
            let row = adw::ActionRow::builder().title("This disk is failing").subtitle("Copy your files to another disk as soon as you can").build();
            let sign = gtk::Image::from_icon_name("dialog-warning-symbolic");
            sign.add_css_class("warning");
            row.add_prefix(&sign);
            group.add(&row);
        }
        let editor = d.volumes().next().is_some().then(|| self.editor(d, scheduled));
        if let Some((_, row)) = &editor {
            group.add(row);
        } else {
            group.add(&adw::ActionRow::builder().title("Empty").subtitle("Erase it to make a volume for your files").build());
        }
        let order: Vec<Place> = d.places();
        let (mut volumes, mut free) = (vec![], vec![]);
        for p in &d.parts {
            match p {
                Part::Volume(v) if advanced || !v.hidden => {
                    let row = self.volume(d, v, advanced);
                    if let Some(i) = order.iter().position(|p| p.path == v.path) {
                        row.row.add_prefix(&swatch(i));
                    }
                    group.add(&row.row);
                    volumes.push(row);
                }
                Part::Free { offset, size } if advanced => {
                    let row = adw::ActionRow::builder().title("Free Space").subtitle(disks::size(*size)).build();
                    let new = gui::button("New Volume…", "");
                    row.add_suffix(&new);
                    group.add(&row);
                    let (me, disk, job) = (self.me.clone(), d.clone(), Job::Create(*offset, *size));
                    new.connect_clicked(move |_| {
                        if let Some(p) = me.upgrade() {
                            p.form(&disk, job.clone());
                        }
                    });
                    free.push((*offset, new));
                }
                _ => {}
            }
        }
        if let Some((e, _)) = &editor {
            let rows: Vec<(String, glib::WeakRef<adw::ExpanderRow>)> = volumes.iter().map(|v: &VolumeRow| (v.volume.path.clone(), v.row.downgrade())).collect();
            e.map.connect_clicked(move |path| {
                if let Some(row) = rows.iter().find(|r| r.0 == path).and_then(|r| r.1.upgrade()) {
                    row.set_expanded(!row.is_expanded());
                    row.grab_focus();
                }
            });
        }
        DiskGroup { disk: d.clone(), group, erase, eject, volumes, free, editor: editor.map(|e| e.0) }
    }

    /// The map, with what would change below it.
    fn editor(&self, d: &Disk, scheduled: bool) -> (Rc<Editor>, adw::PreferencesRow) {
        let map = PartMap::new(d, scheduled);
        let summary = gtk::Label::builder().wrap(true).xalign(0.0).hexpand(true).valign(gtk::Align::Center).css_classes(["caption"]).build();
        let (undo, apply) = (gui::button("Undo", ""), gui::button("Apply…", "suggested-action"));
        let line = gtk::Box::builder().spacing(6).build();
        line.append(&summary);
        line.append(&undo);
        line.append(&apply);
        let e = Rc::new(Editor { map, summary, undo, apply });
        let can = !scheduled && d.volumes().filter_map(Volume::edit).next().is_some();
        line.set_visible(can);

        let (weak, disk, all) = (Rc::downgrade(&e), d.clone(), self.wanted.clone());
        let show = move || {
            let Some(e) = weak.upgrade() else { return };
            let wanted = e.map.wanted();
            let text: Vec<String> = wanted.iter().filter_map(|p| Some(change(find(&disk, &p.path).ok()?, p))).collect();
            let none = text.is_empty();
            e.undo.set_visible(!none);
            e.apply.set_visible(!none);
            e.summary.set_label(&if none { "Drag the edge of a partition to resize it, or its middle to move it".to_string() } else { text.join("\n") });
            if none {
                e.summary.add_css_class("dim-label");
                all.borrow_mut().remove(&disk.path);
            } else {
                e.summary.remove_css_class("dim-label");
                all.borrow_mut().insert(disk.path.clone(), wanted);
            }
        };
        let before = self.wanted.borrow().get(&d.path).cloned();
        if let Some(w) = before.filter(|_| can) {
            e.map.set_wanted(&w);
        }
        show();
        e.map.connect_changed(show);
        let weak = Rc::downgrade(&e);
        e.undo.connect_clicked(move |_| {
            if let Some(e) = weak.upgrade() {
                e.map.set_wanted(&[]);
            }
        });
        let (me, weak, disk) = (self.me.clone(), Rc::downgrade(&e), d.clone());
        e.apply.connect_clicked(move |_| {
            if let (Some(p), Some(e)) = (me.upgrade(), weak.upgrade()) {
                p.ask_arrange(&disk, e.map.wanted());
            }
        });

        let all = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(14).margin_bottom(14).margin_start(14).margin_end(14).build();
        all.append(&e.map);
        all.append(&line);
        all.append(&figures(d));
        (e.clone(), adw::PreferencesRow::builder().activatable(false).focusable(false).child(&all).build())
    }

    /// The last question before partitions change.
    fn ask_arrange(&self, d: &Disk, wanted: Vec<Place>) {
        let plan = match d.arrange(&wanted) {
            Ok(p) => p,
            Err(e) => return gui::toast(&self.page, &e),
        };
        // (growing where it is can be done while it is used)
        let restart = plan.restart && d.rearrange(&wanted).is_ok_and(|s| s.iter().any(|s| s.method == disks::ARRANGE));
        let mut text: Vec<String> = vec![plan.places.iter().filter_map(|p| Some(change(find(d, &p.path).ok()?, p))).collect::<Vec<_>>().join("\n")];
        if plan.copies > 0 {
            text.push(format!("{} has to be moved, which can take long. When the power fails it goes on at the next start.", disks::size(plan.copies)));
        }
        if restart {
            text.push("SplashOS is using this, so it is done when the computer restarts. The computer cannot be used until it is ready.".into());
        }
        text.push("The files stay, but something can always go wrong: copy what matters to another disk first. Connect the charger.".into());
        let (me, disk) = (self.me.clone(), d.clone());
        self.ask("Change the Partitions?", &text.join("\n\n"), "Change", move || {
            let Some(p) = me.upgrade() else { return };
            let wanted = wanted.clone();
            let me = p.me.clone();
            disks::on_progress(move |percent| {
                if let Some(p) = me.upgrade().filter(|p| p.busy.get()) {
                    p.banner.set_title(&format!("Moving partitions… {percent} %. Keep the computer on"));
                }
            });
            p.go("Changing the partitions… Keep the computer on", &disk, Box::new(move |d| d.rearrange(&wanted)), move |p, replies| {
                if !replies.iter().any(|r| r.get::<(String,)>().is_some_and(|r| r.0 == "SCHEDULED")) {
                    return gui::toast(&p.page, "The partitions were changed");
                }
                let q = adw::AlertDialog::new(Some("Restart Now?"), Some("The partitions change when the computer restarts. Save your work first."));
                q.add_responses(&[("cancel", "Later"), ("ok", "Restart")]);
                q.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
                q.set_close_response("cancel");
                let me = p.me.clone();
                q.connect_response(None, move |_, r| {
                    if let Some(p) = me.upgrade().filter(|_| r == "ok") {
                        p.restart();
                    }
                });
                q.present(Some(&p.page));
                p.question.replace(Some(q));
            });
        });
    }

    fn volume(&self, d: &Disk, v: &Volume, advanced: bool) -> VolumeRow {
        let about = if v.almost_full() { format!("Almost full · {}", v.about()) } else { v.about() };
        let row = adw::ExpanderRow::builder().title(glib::markup_escape_text(&v.title())).subtitle(glib::markup_escape_text(&about)).build();
        row.add_prefix(&gtk::Image::from_icon_name(if d.removable { "drive-removable-media-symbolic" } else { "drive-harddisk-symbolic" }));
        if v.locked.is_some() {
            let lock = gtk::Image::from_icon_name("changes-prevent-symbolic");
            lock.set_tooltip_text(Some("Protected"));
            row.add_suffix(&lock);
        }
        if let Some(full) = v.full() {
            row.add_suffix(&gauge(full, v.almost_full()));
        }
        row.set_expanded(self.open.borrow().contains(&v.path));
        let (open, path) = (self.open.clone(), v.path.clone());
        row.connect_expanded_notify(move |r| {
            if r.is_expanded() {
                open.borrow_mut().insert(path.clone());
            } else {
                open.borrow_mut().remove(&path);
            }
        });
        let info = |title: &str, value: &str| {
            if !value.is_empty() {
                let r = gui::info_row(title, "");
                r.set_use_markup(false);
                r.set_subtitle(value);
                row.add_row(&r);
            }
        };
        info("Protected", v.locked.unwrap_or(""));
        info("Mounted At", &v.mounts.join("\n"));
        if advanced {
            info("Device", &v.device);
            info("Partition Name", &v.part_name);
            info("UUID", &v.uuid);
            info("Size", v.size_problem().filter(|_| !v.movable || !v.resizable).unwrap_or(""));
        }

        let mut actions = vec![];
        let mut action = |id: &'static str, title: &str, about: &str, shown: bool, run: Box<dyn Fn(&Disks, &Disk, &Volume)>| {
            // (`sizes` knows what a locked one can)
            if !shown || (v.locked.is_some() && id != "resize") {
                return;
            }
            let r = adw::ActionRow::builder().title(title).subtitle(about).activatable(true).build();
            if matches!(id, "format" | "delete") {
                r.add_css_class("error");
            }
            let (me, d, v) = (self.me.clone(), d.clone(), v.clone());
            r.connect_activated(move |_| {
                if let Some(p) = me.upgrade() {
                    run(&p, &d, &v);
                }
            });
            row.add_row(&r);
            actions.push((id, r));
        };
        let mounted = !v.mounts.is_empty();
        action("open", "Open in Files", "", mounted, Box::new(|p, _, v| p.open(v)));
        action("unmount", "Unmount", "Before you take it out, or to change it", mounted, Box::new(|p, d, v| p.simple("Unmounting…", d, v, Volume::unmount, "It is not in use any more")));
        action("mount", "Mount", "Makes its files available", v.filesystem && !mounted, Box::new(|p, d, v| p.simple("Mounting…", d, v, Volume::mount, "Its files are in Files now")));
        action("rename", "Rename…", "", v.filesystem, Box::new(|p, d, v| p.ask_name(d, v)));
        action("check", "Check for Errors", "", v.can_check() && advanced, Box::new(|p, d, v| p.check(d, v)));
        let (min, max) = v.sizes().unwrap_or((v.size, v.size));
        let about = match max - v.size {
            _ if v.movable => "With numbers, when dragging is not exact enough".to_string(),
            0 => "Make it smaller, to have room for another volume".to_string(),
            more => format!("There is {} of free space behind it", disks::size(more)),
        };
        let title = if v.movable { "Resize or Move…" } else { "Resize…" };
        action("resize", title, &about, if v.movable { v.edit().is_some() } else { max > v.size || (min < v.size && advanced) }, Box::new(|p, d, v| p.ask_size(d, v)));
        action("format", "Format…", "Deletes everything on it", !v.container, Box::new(|p, d, v| p.form(d, Job::Format(v.clone()))));
        action("delete", "Delete Partition…", "Deletes everything on it and leaves free space", v.partition && advanced, Box::new(|p, d, v| p.ask_delete(d, v)));
        VolumeRow { volume: v.clone(), row, actions }
    }

    // ---- doing something ---------------------------------------------------

    /// Look again, make the steps for what is there now and take them.
    fn go(&self, doing: &str, shown: &Disk, make: Make, done: impl FnOnce(&Disks, Vec<Variant>) + 'static) {
        if self.busy.get() {
            return;
        }
        let steps = disks::scan(&*self.cfg.sys).and_then(|all| {
            let now = all.into_iter().find(|d| d.same(shown)).ok_or("The disk has changed. Look at it again before you try")?;
            make(&now)
        });
        let steps = match steps {
            Ok(s) => s,
            Err(e) => {
                self.refresh();
                return gui::toast(&self.page, &e);
            }
        };
        self.busy.set(true);
        self.content.set_sensitive(false);
        self.banner.set_title(doing);
        self.banner.set_revealed(true);
        let me = self.me.clone();
        disks::run(self.cfg.udisks.clone(), steps, Box::new(move |out| {
            let Some(p) = me.upgrade() else { return };
            p.busy.set(false);
            p.content.set_sensitive(true);
            p.banner.set_revealed(false);
            p.refresh();
            match out {
                Ok(replies) => done(&p, replies),
                Err(e) => gui::toast(&p.page, &words(&e)),
            }
        }));
    }

    fn simple(&self, doing: &str, d: &Disk, v: &Volume, make: fn(&Volume) -> R<Vec<Step>>, said: &'static str) {
        let path = v.path.clone();
        self.go(doing, d, Box::new(move |d| make(find(d, &path)?)), move |p, _| gui::toast(&p.page, said));
    }

    fn open(&self, v: &Volume) {
        let Some(m) = v.mounts.first() else { return };
        let uri = gtk::gio::File::for_path(m).uri();
        if let Err(e) = gtk::gio::AppInfo::launch_default_for_uri(&uri, None::<&gtk::gio::AppLaunchContext>) {
            gui::toast(&self.page, e.message());
        }
    }

    fn check(&self, d: &Disk, v: &Volume) {
        let (path, disk, volume) = (v.path.clone(), d.clone(), v.clone());
        self.go("Checking…", d, Box::new(move |d| find(d, &path)?.check()), move |p, replies| {
            // (the other replies are of mounting)
            if replies.iter().find_map(|r| r.get::<(bool,)>()) != Some((false,)) {
                return gui::toast(&p.page, "There are no errors");
            }
            let me = p.me.clone();
            p.ask("Repair This Volume?", &format!("There are errors on “{}”. Repairing can lose damaged files: copy what matters first, if you can.", volume.title()), "Repair", move || {
                let Some(p) = me.upgrade() else { return };
                let path = volume.path.clone();
                p.go("Repairing…", &disk, Box::new(move |d| find(d, &path)?.repair()), |p, replies| {
                    let good = replies.iter().find_map(|r| r.get::<(bool,)>()) == Some((true,));
                    gui::toast(&p.page, if good { "It was repaired" } else { "It could not be repaired" });
                });
            });
        });
    }

    fn ask(&self, heading: &str, body: &str, ok: &str, then: impl Fn() + 'static) {
        let q = adw::AlertDialog::new(Some(heading), Some(body));
        q.add_responses(&[("cancel", "Cancel"), ("ok", ok)]);
        q.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
        q.set_close_response("cancel");
        q.set_default_response(Some("cancel"));
        q.connect_response(None, move |_, r| {
            if r == "ok" {
                then();
            }
        });
        q.present(Some(&self.page));
        self.question.replace(Some(q));
    }

    fn ask_delete(&self, d: &Disk, v: &Volume) {
        let (me, disk, path) = (self.me.clone(), d.clone(), v.path.clone());
        self.ask(&format!("Delete “{}”?", v.title()), &format!("The partition of {} on {} and everything on it will be gone for good.", disks::size(v.size), d.name), "Delete", move || {
            let Some(p) = me.upgrade() else { return };
            let path = path.clone();
            p.go("Deleting…", &disk, Box::new(move |d| find(d, &path)?.delete()), |p, _| gui::toast(&p.page, "The partition was deleted"));
        });
    }

    fn ask_name(&self, d: &Disk, v: &Volume) {
        let q = adw::AlertDialog::new(Some("Rename Volume"), None);
        q.add_responses(&[("cancel", "Cancel"), ("ok", "Rename")]);
        q.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        q.set_close_response("cancel");
        q.set_default_response(Some("ok"));
        let name = adw::EntryRow::builder().title("Name").text(&v.label).activates_default(true).build();
        let list = adw::PreferencesGroup::new();
        list.add(&name);
        let problem = problem_label();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.append(&list);
        content.append(&problem);
        q.set_extra_child(Some(&content));
        let (weak, fs) = (q.downgrade(), v.fs.clone());
        name.connect_changed(move |n| {
            let Some(q) = weak.upgrade() else { return };
            let wrong = disks::label_problem(&fs, n.text().trim());
            q.set_response_enabled("ok", wrong.is_none());
            problem.set_text(&wrong.unwrap_or_default());
        });
        let (me, disk, path) = (self.me.clone(), d.clone(), v.path.clone());
        q.connect_response(None, move |_, r| {
            let Some(p) = me.upgrade().filter(|_| r == "ok") else { return };
            let (path, name) = (path.clone(), name.text().trim().to_string());
            p.go("Renaming…", &disk, Box::new(move |d| find(d, &path)?.rename(&name)), |p, _| gui::toast(&p.page, "It has its new name"));
        });
        q.present(Some(&self.page));
        self.question.replace(Some(q));
    }

    fn ask_size(&self, d: &Disk, v: &Volume) {
        let edit = v.edit().filter(|_| v.movable);
        let (all, i) = (d.places(), d.places().iter().position(|p| p.path == v.path).unwrap_or(0));
        let (lo, hi) = if edit.is_some() { room(d, &all, i) } else { (v.offset, 0) };
        let Some((min, max)) = edit.map(|e| (e.min, if e.min == e.max { e.max } else { hi.saturating_sub(lo).max(v.size) })).or(v.sizes()) else { return };
        let now = v.size;
        let size = adw::SpinRow::with_range(min as f64 / GB, max as f64 / GB, (max as f64 / GB / 100.0).clamp(0.01, 1.0));
        size.set_title("Size in GB");
        size.set_subtitle(&format!("From {:.2} to {:.2}", min as f64 / GB, max as f64 / GB));
        size.set_digits(2);
        size.set_value(now as f64 / GB);
        size.set_sensitive(min < max);
        let gap = hi.saturating_sub(lo).saturating_sub(min);
        let before = adw::SpinRow::with_range(0.0, gap as f64 / GB, (gap as f64 / GB / 100.0).clamp(0.01, 1.0));
        before.set_title("Free space before it in GB");
        before.set_digits(2);
        before.set_value(v.offset.saturating_sub(lo) as f64 / GB);
        before.set_visible(edit.is_some());
        let list = adw::PreferencesGroup::new();
        list.add(&before);
        list.add(&size);
        let note = problem_label();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.append(&list);
        content.append(&note);
        let dialog = adw::AlertDialog::new(Some(&format!("Resize “{}”?", v.title())), Some(if edit.is_some() { "Nothing changes until you apply it below the map." } else { "Its files stay. Keep the computer on until it is done." }));
        dialog.set_extra_child(Some(&content));
        dialog.add_responses(&[("cancel", "Cancel"), ("ok", if edit.is_some() { "Set" } else { "Resize" })]);
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        let f = Rc::new(Resize { dialog, size, before, note });

        // the place for what is in the dialog
        let (old, movable) = (v.place(), edit.is_some());
        let place = move |f: &Resize| {
            let size = wanted(f.size.value(), now, (min, max)).unwrap_or(now);
            let room = hi.saturating_sub(size) / disks::MIB * disks::MIB;
            let offset = match lo + ((f.before.value() * GB) as u64 >> 20 << 20) {
                o if o.abs_diff(old.offset) < disks::MIN_FREE && old.offset + size <= hi => old.offset,
                o => o.min(room).max(lo),
            };
            Place { path: old.path.clone(), offset, size }
        };
        let (weak, known, at) = (Rc::downgrade(&f), v.used.is_some(), place.clone());
        let (disk, volume) = (d.clone(), v.clone());
        let check = move || {
            let Some(f) = weak.upgrade() else { return };
            if movable {
                let p = at(&f);
                let same = p == volume.place();
                let wrong = disk.arrange(&[p.clone()]).err().filter(|_| !same);
                f.dialog.set_response_enabled("ok", !same && wrong.is_none());
                return f.note.set_text(&wrong.unwrap_or_else(|| if same { format!("It is {} now", disks::size(now)) } else { change(&volume, &p) }));
            }
            let new = wanted(f.size.value(), now, (min, max));
            f.dialog.set_response_enabled("ok", new.is_some());
            f.note.set_text(&match new {
                None => format!("It is {} now", disks::size(now)),
                Some(n) if n > now => format!("{} larger", disks::size(n - now)),
                Some(n) => {
                    let files = if known { "" } else { " Mount it first to see how much is on it: when its files do not fit, nothing is changed." };
                    format!("{} smaller. Copy the files that matter to another disk first.{files}", disks::size(now - n))
                }
            });
        };
        check();
        let c = check.clone();
        f.size.connect_value_notify(move |_| c());
        f.before.connect_value_notify(move |_| check());

        let (me, disk, path) = (self.me.clone(), d.clone(), v.path.clone());
        let keep = RefCell::new(Some(f.clone()));
        f.dialog.connect_response(None, move |_, r| {
            let (Some(p), Some(f)) = (me.upgrade(), keep.take()) else { return };
            if movable && r == "ok" {
                let groups = p.groups.borrow();
                let Some(e) = groups.iter().find(|g| g.disk.path == disk.path).and_then(|g| g.editor.clone()) else { return };
                drop(groups);
                let mut all = e.map.wanted();
                all.retain(|w| w.path != path);
                all.push(place(&f));
                if disk.arrange(&all).is_err() {
                    all = vec![place(&f)];
                }
                return e.map.set_wanted(&all);
            }
            let Some(new) = wanted(f.size.value(), now, (min, max)).filter(|_| r == "ok") else { return };
            let path = path.clone();
            p.go("Resizing… Keep the computer on", &disk, Box::new(move |d| find(d, &path)?.resize(new)), |p, _| gui::toast(&p.page, "It has its new size"));
        });
        f.dialog.present(Some(&self.page));
        self.question.replace(Some(f.dialog.clone()));
        *self.last_resize.borrow_mut() = Rc::downgrade(&f);
    }

    fn form(&self, d: &Disk, job: Job) {
        let (heading, ok, room) = match &job {
            Job::Format(v) => (format!("Format “{}”?", v.title()), "Format", v.size),
            Job::Erase => (format!("Erase “{}”?", d.name), "Erase", d.size),
            Job::Create(_, size) => ("New Volume".to_string(), "Create", *size),
        };
        let body = match &job {
            Job::Format(v) => format!("Everything on this volume of {} will be deleted for good{}.", disks::size(v.size), v.used.map_or(String::new(), |u| format!(": {} of files", disks::size(u)))),
            Job::Erase => {
                let names: Vec<String> = d.volumes().filter(|v| !v.container).map(Volume::title).collect();
                format!("Everything on this disk of {} will be deleted for good{}. It gets one empty volume.", disks::size(d.size), if names.is_empty() { String::new() } else { format!(": {}", names.join(", ")) })
            }
            Job::Create(..) => format!("On {}", d.name),
        };
        let formats = disks::formats(&*self.cfg.sys, room, d.removable);
        let titles: Vec<&str> = formats.iter().map(|f| f.title).collect();
        let kind = adw::ComboRow::builder().title("Type").model(&gtk::StringList::new(&titles)).build();
        let name = adw::EntryRow::builder().title("Name").build();
        let max = room as f64 / GB;
        let size = adw::SpinRow::with_range((max / 100.0).clamp(0.01, 0.1), max, (max / 100.0).clamp(0.01, 10.0));
        size.set_title("Size in GB");
        size.set_digits(2);
        size.set_value(max);
        size.set_visible(matches!(job, Job::Create(..)));
        let fields = adw::PreferencesGroup::new();
        fields.add(&name);
        fields.add(&kind);
        fields.add(&size);
        let sure = gtk::CheckButton::with_label("Everything on it can be deleted");
        sure.set_visible(!matches!(job, Job::Create(..)));
        let problem = problem_label();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.append(&fields);
        content.append(&sure);
        content.append(&problem);
        let dialog = adw::AlertDialog::new(Some(&heading), Some(&body));
        dialog.set_extra_child(Some(&content));
        dialog.add_responses(&[("cancel", "Cancel"), ("ok", ok)]);
        dialog.set_response_appearance("ok", if sure.is_visible() { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
        dialog.set_close_response("cancel");
        let f = Rc::new(Form { dialog, kind, name, size, sure, problem, formats });

        let weak = Rc::downgrade(&f);
        let check = move || {
            let Some(f) = weak.upgrade() else { return };
            let wrong = match f.formats.get(f.kind.selected() as usize) {
                Some(t) => disks::label_problem(t.fs, f.name.text().trim()),
                None => Some("SplashOS cannot format a disk of this size".into()),
            };
            f.dialog.set_response_enabled("ok", wrong.is_none() && (f.sure.is_active() || !f.sure.is_visible()));
            f.problem.set_text(&wrong.unwrap_or_default());
        };
        check();
        let c = check.clone();
        f.name.connect_changed(move |_| c());
        let c = check.clone();
        f.sure.connect_toggled(move |_| c());
        f.kind.connect_selected_notify(move |_| check());

        let (me, disk) = (self.me.clone(), d.clone());
        let keep = RefCell::new(Some(f.clone()));
        f.dialog.connect_response(None, move |_, r| {
            let (Some(p), Some(f)) = (me.upgrade(), keep.take()) else { return };
            let Some(t) = f.formats.get(f.kind.selected() as usize).filter(|_| r == "ok") else { return };
            let (fs, name, wanted) = (t.fs, f.name.text().trim().to_string(), f.size.value());
            let (doing, said) = match &job {
                Job::Format(_) => ("Formatting…", "It was formatted"),
                Job::Erase => ("Erasing…", "The disk was erased"),
                Job::Create(..) => ("Making a new volume…", "The volume is ready"),
            };
            let job = job.clone();
            let make = move |d: &Disk| match job {
                Job::Format(v) => find(d, &v.path)?.format(fs, &name),
                Job::Erase => d.erase(fs, &name),
                Job::Create(offset, room) => {
                    // all of it, not what is left after rounding
                    let size = if wanted >= max - 0.01 { room } else { ((wanted * GB) as u64 >> 20) << 20 };
                    d.create(offset, size, fs, &name)
                }
            };
            p.go(doing, &disk, Box::new(make), move |p, _| gui::toast(&p.page, said));
        });
        f.dialog.present(Some(&self.page));
        self.question.replace(Some(f.dialog.clone()));
        *self.last_form.borrow_mut() = Rc::downgrade(&f);
    }
}

fn problem_label() -> gtk::Label {
    gtk::Label::builder().wrap(true).css_classes(["dim-label", "caption"]).build()
}

/// What a piece of a bar stands for.
#[derive(Clone, Copy, PartialEq)]
enum Ink {
    Used,
    Left,
    Unknown,
    Unassigned,
}

impl Ink {
    fn set(self, w: &gtk::DrawingArea, cr: &gtk::cairo::Context) {
        let c = w.color();
        let (r, g, b) = (c.red().into(), c.green().into(), c.blue().into());
        match self {
            Ink::Used => cr.set_source_rgba(r, g, b, 1.0),
            Ink::Left => cr.set_source_rgba(r, g, b, 0.3),
            // grey: nobody knows how full it is
            Ink::Unknown => cr.set_source_rgba(0.5, 0.5, 0.5, 0.6),
            Ink::Unassigned => cr.set_source_rgba(0.5, 0.5, 0.5, 0.2),
        }
    }
}

/// Everything drawn after it stays within a bar with round ends.
fn round(cr: &gtk::cairo::Context, width: f64, height: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    let r = (height / 2.0).min(width / 2.0);
    cr.new_path();
    cr.arc(r, r, r, FRAC_PI_2, PI + FRAC_PI_2);
    cr.arc(width - r, r, r, -FRAC_PI_2, FRAC_PI_2);
    cr.close_path();
    cr.clip();
}

/// How full a volume is: a bar and the number.
fn gauge(full: f64, almost: bool) -> gtk::Box {
    let full = full.clamp(0.0, 1.0);
    let bar = gtk::DrawingArea::builder().content_width(110).content_height(8).valign(gtk::Align::Center).accessible_role(gtk::AccessibleRole::Presentation).build();
    bar.add_css_class("accent");
    bar.set_draw_func(move |w, cr, width, height| {
        let (width, height) = (f64::from(width), f64::from(height));
        round(cr, width, height);
        for (ink, wide) in [(Ink::Left, width), (Ink::Used, width * full)] {
            match almost {
                // (the theme's colour for warnings is for text: brown as a bar)
                true => cr.set_source_rgba(1.0, 0.47, 0.0, if ink == Ink::Used { 1.0 } else { 0.3 }),
                false => ink.set(w, cr),
            }
            cr.rectangle(0.0, 0.0, wide, height);
            let _ = cr.fill();
        }
    });
    // up, as df does: 100 % is full
    let number = gtk::Label::builder().label(format!("{:.0} %", (full * 100.0).ceil())).width_chars(5).xalign(1.0).css_classes(["numeric"]).build();
    let both = gtk::Box::builder().spacing(6).valign(gtk::Align::Center).build();
    both.append(&bar);
    both.append(&number);
    both
}

/// What there is of everything on a disk.
fn figures(d: &Disk) -> gtk::Box {
    let figures = gtk::Box::builder().spacing(12).homogeneous(true).build();
    for (name, ink, bytes) in figures_of(d) {
        let figure = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let label = |text: &str, class: &str| gtk::Label::builder().label(text).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes([class]).build();
        figure.append(&label(&disks::size(bytes), "heading"));
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        if let Some(ink) = ink {
            let dot = gtk::DrawingArea::builder().content_width(8).content_height(8).valign(gtk::Align::Center).css_classes(["accent"]).accessible_role(gtk::AccessibleRole::Presentation).build();
            dot.set_draw_func(move |w, cr, width, height| {
                round(cr, width.into(), height.into());
                ink.set(w, cr);
                let _ = cr.paint();
            });
            line.append(&dot);
        }
        let name_label = label(name, "caption");
        name_label.add_css_class("dim-label");
        line.append(&name_label);
        figure.append(&line);
        figure.set_tooltip_text(match ink {
            Some(Ink::Unknown) => Some("In volumes that are not mounted, and in SplashOS itself: how full those are cannot be seen"),
            Some(Ink::Unassigned) => Some("In no volume"),
            _ => None,
        });
        figures.append(&figure);
    }
    figures
}

/// The numbers below the bar, without those that are nothing.
fn figures_of(d: &Disk) -> Vec<(&'static str, Option<Ink>, u64)> {
    let s = d.space();
    let known = s.used + s.left > 0;
    let mut all = vec![("Total", None, d.size)];
    all.extend(known.then_some([("Used", Some(Ink::Used), s.used), ("Free", Some(Ink::Left), s.left)]).into_iter().flatten());
    all.extend([("Unknown", Some(Ink::Unknown), s.unknown), ("Unassigned", Some(Ink::Unassigned), s.unassigned)].into_iter().filter(|f| f.2 > 0));
    all
}
