//! Searching the settings: the pages, what is on them, and other words people
//! use for them.

use crate::panels::Panel;
use adw::prelude::*;
use gtk::glib;

pub struct Found {
    /// the place of its panel
    pub panel: usize,
    pub title: String,
    /// None: the page itself
    pub row: Option<gtk::Widget>,
}

/// Words for a page that are not on it, or only at times.
fn keywords(id: &str) -> &'static str {
    match id {
        "network" => "internet wireless wlan ethernet wired cable connection password hidden ip address dns",
        "bluetooth" => "wireless headphones pair devices",
        "displays" => "monitor screen resolution refresh rate scale orientation rotate primary mirror arrangement size",
        "sound" => "audio volume speakers headphones microphone mute output input",
        "mouse" => "pointer cursor speed acceleration scrolling touchpad trackpad tap click left-handed",
        "keyboard" => "layout language input typing keys shortcuts hotkeys repeat compose accents copy paste cut super command control",
        "appearance" => "wallpaper background picture theme dark light style accent color animations effects transparency blur",
        "power" => "battery sleep suspend screen blank turn off button percentage saving energy",
        "notifications" => "do not disturb banners alerts apps",
        "defaults" => "browser web mail music video photos pdf open with files",
        "accessibility" => "a11y large text contrast zoom pointer cursor size scrollbars animations vision",
        "desktop" => "icons trash drives home tiling windows side by side split buttons minimize maximize",
        "accounts" => "users people password administrator login google apple microsoft youtube online drive dropbox onedrive icloud mega pcloud box nextcloud cloud files sync send transfer computers clipboard nearby sudo run0 root polkit",
        "devices" => "hardware drivers firmware usb webcam camera printer graphics",
        "disks" => "disks drives hard disk ssd partitions volumes format usb stick free space full size eject offload clean up cleanup trash apps",
        "datetime" => "clock 24-hour am pm seconds weekday time zone timezone ntp",
        "updates" => "upgrade version software",
        "privacy" => "problem reports telemetry",
        "search" => "find files folders index indexing ai pictures photos videos documents content overview",
        "registry" => "regedit configuration files kernel parameters sysctl gsettings dconf advanced tweak",
        "about" => "system information device name hostname version kernel processor memory graphics card",
        _ => "",
    }
}

fn plain(text: &str, markup: bool) -> String {
    let parsed = if markup { gtk::pango::parse_markup(text, '\0').ok().map(|p| p.1.to_string()) } else { None };
    parsed.unwrap_or_else(|| text.to_string())
}

/// The visible rows below `w`, with their titles.
fn rows(w: &gtk::Widget, out: &mut Vec<(String, gtk::Widget)>) {
    if !w.get_visible() {
        return;
    }
    if let Some(r) = w.downcast_ref::<adw::PreferencesRow>() {
        let title = plain(&r.title(), r.uses_markup());
        if !title.is_empty() && !out.iter().any(|o| o.0 == title) {
            out.push((title, w.clone()));
        }
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        rows(&x, out);
        c = x.next_sibling();
    }
}

/// Does every word of `query` start or appear in `text`? Lower is better.
fn rank(title: &str, more: &str, query: &str) -> Option<u8> {
    let (title, more, query) = (title.to_lowercase(), more.to_lowercase(), query.trim().to_lowercase());
    if query.is_empty() {
        return None;
    }
    if title.starts_with(&query) {
        return Some(0);
    }
    if title.split_whitespace().any(|w| w.starts_with(&query)) {
        return Some(1);
    }
    if query.split_whitespace().all(|w| title.contains(w)) {
        return Some(2);
    }
    // other words only from their start: "in" is not in "administrator"
    query.split_whitespace().all(|q| title.contains(q) || more.split_whitespace().any(|m| m.starts_with(q))).then_some(3)
}

/// Pages with the words in their name, then what fits best, as in the sidebar.
pub fn find(panels: &[Panel], query: &str) -> Vec<Found> {
    let mut found: Vec<(u8, bool, Found)> = Vec::new();
    for (i, p) in panels.iter().enumerate() {
        if let Some(r) = rank(&p.title, keywords(&p.id), query) {
            found.push((r, false, Found { panel: i, title: p.title.clone(), row: None }));
        }
        let mut on_it = Vec::new();
        rows(p.page.upcast_ref(), &mut on_it);
        for (title, w) in on_it {
            if let Some(r) = rank(&title, &p.title, query).filter(|_| title != p.title) {
                found.push((r, true, Found { panel: i, title, row: Some(w) }));
            }
        }
    }
    found.sort_by_key(|(r, row, _)| (*row || *r > 2, *r, *row));
    found.into_iter().map(|f| f.2).collect()
}

/// A line of the results.
pub fn line(panel: &Panel, found: &Found) -> gtk::Widget {
    let row = gtk::Box::builder().spacing(12).margin_top(6).margin_bottom(6).margin_start(6).build();
    row.append(&gtk::Image::from_gicon(&panel.icon));
    let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let label = |text: &str| gtk::Label::builder().label(text).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
    words.append(&label(&found.title));
    if found.row.is_some() {
        let page = label(&panel.title);
        page.add_css_class("caption");
        page.add_css_class("dim-label");
        words.append(&page);
    }
    row.append(&words);
    row.upcast()
}

/// The Down key goes from the search to the first of what it found.
pub fn down_to(entry: &gtk::SearchEntry, list: &gtk::ListBox) {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let list = list.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        let first = list.upgrade().filter(|_| key == gtk::gdk::Key::Down).and_then(|l| (0..).map_while(|i| l.row_at_index(i)).find(|r| r.is_mapped() && r.is_child_visible()));
        let Some(row) = first else { return glib::Propagation::Proceed };
        row.grab_focus();
        if let Some(w) = row.root().and_downcast::<gtk::Window>() {
            w.set_focus_visible(true);
        }
        glib::Propagation::Stop
    });
    entry.add_controller(keys);
}

/// Brings a row that was found into view, with the focus on it.
pub fn point_at(row: &gtk::Widget) {
    let row = row.downgrade();
    // when its page is there
    glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
        let Some(row) = row.upgrade() else { return };
        // (a row without a control does not take the focus)
        if !row.child_focus(gtk::DirectionType::TabForward) && !row.grab_focus() {
            return;
        }
        if let Some(w) = row.root().and_downcast::<gtk::Window>() {
            w.set_focus_visible(true);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks() {
        assert_eq!(rank("Time Zone", "Date & Time", "time z"), Some(0));
        assert_eq!(rank("Time Zone", "Date & Time", "zone"), Some(1));
        assert_eq!(rank("Time Zone", "Date & Time", "zone tim"), Some(2));
        assert_eq!(rank("Displays", keywords("displays"), "Monitor"), Some(3));
        assert_eq!(rank("Accounts", keywords("accounts"), "strator"), None);
        assert_eq!(rank("Displays", "", "  "), None);
        assert_eq!(plain("A &amp; B", true), "A & B");
        assert_eq!(plain("A & B", true), "A & B", "not markup after all");
    }
}
