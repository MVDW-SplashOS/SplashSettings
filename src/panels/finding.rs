//! Search: whether files are found by what is in them, and which. SplashSearch
//! reads what is written here (its client/src/settings.rs) when its service
//! starts; the overview of SplashShell and SplashFiles ask it.

use super::keys::switch;
use crate::gui::{self, Config};
use adw::prelude::*;
use gtk::gio;
use splash_search_client::{home, Settings};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

/// A list of folders, with a button to add one.
pub struct Folders {
    pub group: adw::PreferencesGroup,
    pub add: gtk::Button,
    pub rows: RefCell<Vec<adw::ActionRow>>,
}

impl Folders {
    fn new(title: &str, about: &str) -> Folders {
        let group = gui::group(title, about);
        let add = gtk::Button::builder().icon_name("list-add-symbolic").tooltip_text("Add a Folder").valign(gtk::Align::Center).css_classes(["flat"]).build();
        group.set_header_suffix(Some(&add));
        Folders { group, add, rows: RefCell::default() }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum List {
    Searched,
    LeftOut,
}

pub struct Finding {
    cfg: Rc<Config>,
    me: Weak<Finding>,
    pub page: adw::NavigationPage,
    pub on: adw::SwitchRow,
    pub see: adw::SwitchRow,
    pub searched: Folders,
    pub left_out: Folders,
    pub kept: adw::PreferencesGroup,
    pub forget: gtk::Button,
    syncing: Cell<bool>,
}

impl Finding {
    pub fn new(cfg: &Rc<Config>) -> Rc<Finding> {
        let content = adw::PreferencesPage::new();
        let general = gui::group("", "What is found out about your files stays on this computer.");
        let on = switch("Search in Files", "The overview and Files find files by their name and by what is in them");
        let see = switch("Look at Pictures and Videos", "Finds them by what they show, and by the text in them");
        general.add(&on);
        general.add(&see);
        let searched = Folders::new("Searched Folders", "With all folders in them");
        let left_out = Folders::new("Left Out", "Nothing in these folders is found");
        let kept = gui::group("", "");
        let forget = gui::button("Delete", "destructive-action");
        let row = adw::ActionRow::builder().title("Search Index").subtitle("What was found out so far is kept for when you switch this on again").build();
        row.add_suffix(&forget);
        kept.add(&row);
        for g in [&general, &searched.group, &left_out.group, &kept] {
            content.add(g);
        }
        let page = gui::page("Search", &content, None);
        let f = Rc::new_cyclic(|me| Finding { cfg: cfg.clone(), me: me.clone(), page, on, see, searched, left_out, kept, forget, syncing: Cell::default() });
        for row in [&f.on, &f.see] {
            let me = f.me.clone();
            row.connect_active_notify(move |_| {
                if let Some(f) = me.upgrade().filter(|f| !f.syncing.get()) {
                    f.change(|s| (s.on, s.see) = (f.on.is_active(), f.see.is_active()));
                }
            });
        }
        for list in [List::Searched, List::LeftOut] {
            let me = f.me.clone();
            f.folders(list).add.connect_clicked(move |_| {
                if let Some(f) = me.upgrade() {
                    f.choose(list);
                }
            });
        }
        let me = f.me.clone();
        f.forget.connect_clicked(move |b| {
            let Some(f) = me.upgrade() else { return };
            b.set_sensitive(false);
            let me = me.clone();
            f.cfg.spawn(&["splash-search", "--forget"], move |out| {
                let Some(f) = me.upgrade() else { return };
                f.forget.set_sensitive(true);
                gui::toast(&f.page, if out.ok { "The search index was deleted" } else { "The search index could not be deleted" });
            });
        });
        f
    }

    pub fn folders(&self, list: List) -> &Folders {
        match list {
            List::Searched => &self.searched,
            List::LeftOut => &self.left_out,
        }
    }

    /// Writes it down, and the service begins again with it.
    fn change(&self, what: impl FnOnce(&mut Settings)) {
        let mut s = Settings::load();
        what(&mut s);
        if s.save().is_err() {
            gui::toast(&self.page, "The setting could not be changed");
        } else {
            let me = self.me.clone();
            self.cfg.spawn(&["systemctl", "--user", "restart", "splash-search.service"], move |out| {
                if let Some(f) = me.upgrade().filter(|_| !out.ok) {
                    gui::toast(&f.page, "This is used from the next time you log in");
                }
            });
        }
        self.refresh();
    }

    fn choose(&self, list: List) {
        let title = if list == List::Searched { "Choose a Folder to Search" } else { "Choose a Folder to Leave Out" };
        let dialog = gtk::FileDialog::builder().title(title).modal(true).initial_folder(&gio::File::for_path(home())).build();
        let me = self.me.clone();
        let window = self.page.root().and_downcast::<gtk::Window>();
        dialog.select_folder(window.as_ref(), gio::Cancellable::NONE, move |r| {
            if let (Some(f), Some(path)) = (me.upgrade(), r.ok().and_then(|r| r.path())) {
                f.add(list, path);
            }
        });
    }

    /// A folder is in one of the lists only.
    pub fn add(&self, list: List, path: PathBuf) {
        self.change(|s| {
            s.folders.retain(|p| *p != path);
            s.without.retain(|p| *p != path);
            if list == List::Searched { &mut s.folders } else { &mut s.without }.push(path);
        });
    }

    fn row(&self, list: List, path: &Path) -> adw::ActionRow {
        let is_home = path == home();
        let name = if is_home { "Home".into() } else { path.file_name().unwrap_or(path.as_os_str()).to_string_lossy() };
        let row = adw::ActionRow::builder().use_markup(false).title(name).subtitle(path.to_string_lossy()).build();
        row.add_prefix(&gtk::Image::from_icon_name(if is_home { "user-home-symbolic" } else { "folder-symbolic" }));
        let remove = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Remove from This List").valign(gtk::Align::Center).css_classes(["flat"]).build();
        let (me, path) = (self.me.clone(), path.to_path_buf());
        remove.connect_clicked(move |_| {
            if let Some(f) = me.upgrade() {
                f.change(|s| if list == List::Searched { &mut s.folders } else { &mut s.without }.retain(|p| *p != path));
            }
        });
        row.add_suffix(&remove);
        row
    }

    pub fn refresh(&self) {
        let s = Settings::load();
        self.syncing.set(true);
        self.on.set_active(s.on);
        self.see.set_active(s.see);
        self.syncing.set(false);
        self.see.set_sensitive(s.on);
        self.kept.set_visible(!s.on);
        for (list, paths) in [(List::Searched, &s.folders), (List::LeftOut, &s.without)] {
            let to = self.folders(list);
            super::clear(&to.group, &to.rows);
            to.group.set_sensitive(s.on);
            for p in paths {
                let row = self.row(list, p);
                to.group.add(&row);
                to.rows.borrow_mut().push(row);
            }
        }
        self.searched.group.set_description(Some(if s.folders.is_empty() { "No folder is searched: add one" } else { "With all folders in them" }));
    }
}
