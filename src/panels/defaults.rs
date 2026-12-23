//! Default Apps: which app opens web pages, music and so on (the user's
//! mimeapps.list, through GIO, which every app asks).

use super::keys::combo;
use crate::gui;
use adw::prelude::*;
use gtk::gio;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// (title, icon, what it opens; an app has to open the first)
const KINDS: [(&str, &str, &[&str]); 9] = [
    ("Web", "web-browser-symbolic", &["x-scheme-handler/http", "x-scheme-handler/https", "text/html", "application/xhtml+xml"]),
    ("Mail", "mail-unread-symbolic", &["x-scheme-handler/mailto"]),
    ("Calendar", "x-office-calendar-symbolic", &["text/calendar"]),
    ("Music", "audio-x-generic-symbolic", &["audio/mpeg", "audio/flac", "audio/ogg", "audio/x-vorbis+ogg", "audio/x-opus+ogg", "audio/mp4", "audio/aac", "audio/x-wav"]),
    ("Video", "video-x-generic-symbolic", &["video/mp4", "video/webm", "video/x-matroska", "video/mpeg", "video/quicktime", "video/x-msvideo", "video/ogg"]),
    ("Photos", "image-x-generic-symbolic", &["image/jpeg", "image/png", "image/gif", "image/webp", "image/avif", "image/heif", "image/bmp", "image/tiff", "image/svg+xml"]),
    ("Documents", "x-office-document-symbolic", &["application/pdf"]),
    ("Text", "text-x-generic-symbolic", &["text/plain"]),
    ("Files", "system-file-manager-symbolic", &["inode/directory"]),
];

pub struct Defaults {
    me: Weak<Defaults>,
    pub page: adw::NavigationPage,
    /// one for each of [`KINDS`]
    pub rows: Vec<adw::ComboRow>,
    apps: RefCell<Vec<Vec<gio::AppInfo>>>,
    syncing: Cell<bool>,
}

impl Defaults {
    pub fn new() -> Rc<Defaults> {
        let content = adw::PreferencesPage::new();
        let group = gui::group("", "What opens links and files. Files can choose another app for one type of file.");
        let rows: Vec<adw::ComboRow> = KINDS
            .iter()
            .map(|(title, icon, _)| {
                let r = combo(title, "");
                r.add_prefix(&gtk::Image::from_icon_name(icon));
                group.add(&r);
                r
            })
            .collect();
        content.add(&group);
        let page = gui::page("Default Apps", &content, None);
        let d = Rc::new_cyclic(|me| Defaults { me: me.clone(), page, rows, apps: RefCell::default(), syncing: Cell::default() });
        for (i, r) in d.rows.iter().enumerate() {
            let me = d.me.clone();
            r.connect_selected_notify(move |r| {
                if let Some(d) = me.upgrade().filter(|d| !d.syncing.get()) {
                    d.change(i, r.selected() as usize);
                }
            });
        }
        d
    }

    fn change(&self, kind: usize, app: usize) {
        let app = self.apps.borrow().get(kind).and_then(|a| a.get(app)).cloned();
        let Some(app) = app else { return };
        let types = KINDS[kind].2;
        // only what it can open, the first is sure
        let mut opens = types.iter().enumerate().filter(|(i, t)| *i == 0 || gio::AppInfo::all_for_type(t).iter().any(|a| a.equal(&app)));
        if let Some(e) = opens.find_map(|(_, t)| app.set_as_default_for_type(t).err()) {
            eprintln!("splash-settings: default app: {e}");
            gui::toast(&self.page, "The app could not be made the default");
        }
    }

    pub fn refresh(&self) {
        self.syncing.set(true);
        let mut all = Vec::new();
        for (row, (_, _, types)) in self.rows.iter().zip(KINDS) {
            let mut apps: Vec<gio::AppInfo> = gio::AppInfo::all_for_type(types[0]).into_iter().filter(|a| a.should_show()).collect();
            let now = gio::AppInfo::default_for_type(types[0], false);
            // (also one that is not in the menus)
            if let Some(n) = now.as_ref().filter(|n| !apps.iter().any(|a| a.equal(*n))) {
                apps.insert(0, n.clone());
            }
            let names: Vec<String> = apps.iter().map(|a| a.display_name().to_string()).collect();
            row.set_model(Some(&gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>())));
            let at = now.and_then(|n| apps.iter().position(|a| a.equal(&n)));
            row.set_selected(at.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
            row.set_sensitive(!apps.is_empty());
            row.set_subtitle(if apps.is_empty() { "No app that can do this is installed" } else { "" });
            all.push(apps);
        }
        *self.apps.borrow_mut() = all;
        self.syncing.set(false);
    }
}
