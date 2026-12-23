//! System Update: SplashOS image updates (see src/update.rs for the flow).
//!
//! check the channel → download the image (curl, resumable, into the
//! user's cache) → `splash-update stage` (pkexec) queues it → restart: the
//! Splash Boot Manager installs it before SplashOS starts. A system image
//! can also be picked from a file (an update on a USB stick, or the
//! LiveOS/squashfs.img of a newer SplashOS ISO).

use crate::gui::{self, Config};
use crate::sys::Out;
use crate::units::human;
use crate::update::{channel, running, Manifest, Status};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Loading,
    /// no update channel configured: only "from a file"
    NoChannel,
    Idle,
    Checking,
    UpToDate,
    /// the server answers, but has no image for this version
    NonePublished,
    /// no usable answer from the server
    CheckFailed(String),
    Available(Manifest),
    Downloading(Manifest),
    Staging,
    /// queued for the next start: its name
    Queued(String),
    Error(String),
}

/// What a failed helper run means for the user.
pub fn helper_error(out: &Out) -> String {
    if let Some(e) = out.stdout.lines().find_map(|l| l.strip_prefix("ERROR ")) {
        return e.to_string();
    }
    // pkexec: 126 = not authorized / dismissed, 127 = no agent or helper
    if out.stderr.contains("Not authorized") || out.stderr.contains("dismissed") || out.stderr.contains("authentication agent") {
        "Only administrators can install updates".into()
    } else {
        "The update helper is not available".into()
    }
}

pub struct Updates {
    cfg: Rc<Config>,
    window: adw::ApplicationWindow,
    me: Weak<Updates>,
    pub page: adw::NavigationPage,
    pub banner: adw::Banner,
    pub current: adw::ActionRow,
    pub state: adw::ActionRow,
    pub action: gtk::Button,
    pub cancel: gtk::Button,
    pub progress: gtk::ProgressBar,
    pub notes: gtk::Label,
    pub from_file: gtk::Button,
    pub file_group: adw::PreferencesGroup,
    pub phase: RefCell<Phase>,
    pub status: RefCell<Status>,
    download: RefCell<Option<gio::Subprocess>>,
}

impl Updates {
    pub fn new(cfg: &Rc<Config>, window: &adw::ApplicationWindow) -> Rc<Updates> {
        let content = adw::PreferencesPage::new();
        let banner = adw::Banner::builder().button_label("Dismiss").build();
        let sys_group = gui::group("This Computer", "");
        let current = adw::ActionRow::builder().title("SplashOS").build();
        current.add_prefix(&gtk::Image::from_icon_name("computer-symbolic"));
        sys_group.add(&current);

        let up = gui::group("Updates", "SplashOS updates replace the whole system image. Your files, settings and apps are kept.");
        let state = adw::ActionRow::builder().title("Updates").build();
        let action = gui::button("Check for Updates", "suggested-action");
        let cancel = gui::button("Cancel", "");
        state.add_suffix(&cancel);
        state.add_suffix(&action);
        let progress = gtk::ProgressBar::builder().margin_top(12).margin_bottom(12).margin_start(12).margin_end(12).build();
        progress.set_show_text(true);
        let notes = gtk::Label::builder().wrap(true).xalign(0.0).margin_top(12).css_classes(["dim-label"]).build();
        up.add(&state);
        up.add(&progress);
        up.add(&notes);

        let file_group = gui::group("Install from a File", "A SplashOS system image (.sqfs), for example from a USB stick or a newer SplashOS ISO (LiveOS/squashfs.img).");
        let from_file = gui::button("Choose System Image…", "");
        let file_row = adw::ActionRow::builder().title("System Image").build();
        file_row.add_suffix(&from_file);
        file_group.add(&file_row);
        content.add(&sys_group);
        content.add(&up);
        cfg.advanced.only(&file_group);
        content.add(&file_group);
        let page = gui::page("System Update", &content, Some(banner.upcast_ref()));

        let u = Rc::new_cyclic(|me| Updates {
            cfg: cfg.clone(),
            window: window.clone(),
            me: me.clone(),
            page,
            banner,
            current,
            state,
            action,
            cancel,
            progress,
            notes,
            from_file,
            file_group,
            phase: RefCell::new(Phase::Loading),
            status: RefCell::new(Status::default()),
            download: RefCell::new(None),
        });
        let me = u.me.clone();
        u.action.connect_clicked(move |_| {
            if let Some(u) = me.upgrade() {
                u.act();
            }
        });
        let me = u.me.clone();
        u.cancel.connect_clicked(move |_| {
            if let Some(u) = me.upgrade() {
                u.cancel_clicked();
            }
        });
        let me = u.me.clone();
        u.banner.connect_button_clicked(move |b| {
            let Some(u) = me.upgrade() else { return };
            b.set_revealed(false);
            let me = u.me.clone();
            u.cfg.helper(&["dismiss"], move |_| {
                if let Some(u) = me.upgrade() {
                    u.refresh();
                }
            });
        });
        let me = u.me.clone();
        u.from_file.connect_clicked(move |_| {
            let Some(u) = me.upgrade() else { return };
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("SplashOS system images"));
            for p in ["*.sqfs", "*.squashfs", "squashfs.img"] {
                filter.add_pattern(p);
            }
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let dialog = gtk::FileDialog::builder().title("Choose a SplashOS System Image").filters(&filters).modal(true).build();
            let me = u.me.clone();
            dialog.open(Some(&u.window), None::<&gio::Cancellable>, move |r| {
                if let (Some(u), Ok(f)) = (me.upgrade(), r) {
                    if let Some(p) = f.path() {
                        u.stage_file(&p);
                    }
                }
            });
        });
        u.render();
        u
    }

    pub fn set(&self, p: Phase) {
        *self.phase.borrow_mut() = p;
        self.render();
    }

    fn busy(&self) -> bool {
        matches!(*self.phase.borrow(), Phase::Downloading(_) | Phase::Staging | Phase::Checking)
    }

    pub fn render(&self) {
        let phase = self.phase.borrow().clone();
        let (title, subtitle, action, cancel): (String, String, Option<&str>, Option<&str>) = match &phase {
            Phase::Loading => ("Updates".into(), "Looking for updates…".into(), None, None),
            Phase::NoChannel => ("No update server is set up".into(), "Install updates from a system image file below.".into(), None, None),
            Phase::Idle => ("Updates".into(), String::new(), Some("Check for Updates"), None),
            Phase::Checking => ("Checking for updates…".into(), String::new(), None, None),
            Phase::UpToDate => ("SplashOS is up to date".into(), String::new(), Some("Check Again"), None),
            Phase::NonePublished => ("No updates yet".into(), "Nothing has been published for this version of SplashOS.".into(), Some("Check Again"), None),
            Phase::CheckFailed(e) => ("Could not check for updates".into(), e.clone(), Some("Try Again"), None),
            Phase::Available(m) => {
                let d = m.download_for(&self.current());
                let size = match (&d.from, d.size, m.size) {
                    (Some(_), p, full) if p > 0 && full > 0 => format!("Download {} instead of {}", human(p), human(full)),
                    (_, n, _) if n > 0 => format!("Download {}", human(n)),
                    _ => String::new(),
                };
                (format!("{} is available", m.title()), size, Some("Download & Install"), None)
            }
            Phase::Downloading(m) => (format!("Downloading {}", m.title()), String::new(), None, Some("Cancel")),
            Phase::Staging => ("Preparing the update…".into(), "Checking the system image".into(), None, None),
            Phase::Queued(name) => (format!("{name} is ready to install"), "It is installed when you restart. This takes a few minutes; do not turn off the computer.".into(), Some("Restart Now"), Some("Cancel Update")),
            Phase::Error(e) => ("The update could not be installed".into(), e.clone(), Some("Try Again"), None),
        };
        self.state.set_title(&title);
        self.state.set_subtitle(&subtitle);
        self.action.set_visible(action.is_some());
        self.action.set_label(action.unwrap_or(""));
        self.cancel.set_visible(cancel.is_some());
        self.cancel.set_label(cancel.unwrap_or(""));
        self.progress.set_visible(matches!(phase, Phase::Downloading(_) | Phase::Staging));
        let notes = match &phase {
            Phase::Available(m) | Phase::Downloading(m) => m.notes.clone(),
            _ => String::new(),
        };
        self.notes.set_visible(!notes.is_empty());
        self.notes.set_text(&notes);
        self.from_file.set_sensitive(!matches!(phase, Phase::Downloading(_) | Phase::Staging));
    }

    pub fn refresh(&self) {
        if self.busy() {
            return;
        }
        let r = running(self.cfg.sys.as_ref());
        self.current.set_title(&r.name);
        self.current.set_subtitle(&if r.version.is_empty() { String::new() } else { format!("Version {}", r.version) });
        self.set(Phase::Loading);
        let me = self.me.clone();
        self.cfg.helper(&["status"], move |out| {
            let Some(u) = me.upgrade() else { return };
            let s = if out.ok { Status::parse(&out.stdout) } else { Status::default() };
            match &s.result {
                Some((false, _, msg)) => {
                    u.banner.set_title(&format!("The last update could not be installed: {msg}"));
                    u.banner.set_revealed(true);
                }
                _ => u.banner.set_revealed(false),
            }
            if let Some((true, v, _)) = &s.result {
                u.current.set_subtitle(&format!("Version {} · updated to {v}", s.current));
            }
            let queued = s.pending.as_ref().map(|_| s.pending_name.clone());
            *u.status.borrow_mut() = s;
            if let Some(name) = queued {
                u.set(Phase::Queued(name));
            } else if channel(u.cfg.sys.as_ref()).is_none() {
                u.set(Phase::NoChannel);
            } else {
                u.check();
            }
        });
    }

    fn act(&self) {
        let phase = self.phase.borrow().clone();
        match phase {
            Phase::Available(m) => self.download(m),
            Phase::Queued(_) => {
                let argv: Vec<&str> = self.cfg.reboot.iter().map(String::as_str).collect();
                let me = self.me.clone();
                self.cfg.spawn(&argv, move |out| {
                    if let (Some(u), false) = (me.upgrade(), out.ok) {
                        gui::toast(&u.page, "Could not restart the computer");
                    }
                });
            }
            Phase::Error(_) => self.refresh(),
            _ => self.check(),
        }
    }

    fn cancel_clicked(&self) {
        let phase = self.phase.borrow().clone();
        match phase {
            Phase::Downloading(m) => {
                if let Some(p) = self.download.borrow_mut().take() {
                    p.force_exit();
                }
                self.set(Phase::Available(m));
            }
            Phase::Queued(_) => {
                let me = self.me.clone();
                self.cfg.helper(&["cancel"], move |out| {
                    let Some(u) = me.upgrade() else { return };
                    if out.ok {
                        u.refresh();
                    } else {
                        u.set(Phase::Error(helper_error(&out)));
                    }
                });
            }
            _ => {}
        }
    }

    pub fn check(&self) {
        let Some(url) = channel(self.cfg.sys.as_ref()) else {
            self.set(Phase::NoChannel);
            return;
        };
        self.set(Phase::Checking);
        let me = self.me.clone();
        let url2 = url.clone();
        self.cfg.spawn(&[&self.cfg.curl, "-fsSL", "--max-time", "30", &url], move |out| {
            let Some(u) = me.upgrade() else { return };
            let current = u.current();
            u.set(match out.ok.then(|| Manifest::parse(&out.stdout, &url2)) {
                // curl -f: "The requested URL returned error: 404"
                None if out.stderr.trim_end().ends_with("error: 404") => Phase::NonePublished,
                None => Phase::CheckFailed("Could not reach the update server".into()),
                Some(Err(e)) => Phase::CheckFailed(e),
                Some(Ok(m)) if m.is_newer_than(&current) => Phase::Available(m),
                Some(Ok(_)) => Phase::UpToDate,
            });
        });
    }

    /// The running image version (as the helper reported it).
    fn current(&self) -> String {
        let c = self.status.borrow().current.clone();
        if c.is_empty() {
            running(self.cfg.sys.as_ref()).version
        } else {
            c
        }
    }

    fn download(&self, m: Manifest) {
        let d = m.download_for(&self.current());
        if let Err(e) = std::fs::create_dir_all(&self.cfg.cache) {
            self.set(Phase::Error(format!("Could not create {}: {e}", self.cfg.cache.display())));
            return;
        }
        let file = self.cfg.cache.join(&d.file);
        if file.is_file() {
            self.stage(&file, Some(&d.sha256));
            return;
        }
        let part = self.cfg.cache.join(format!("{}.part", d.file));
        let argv = [self.cfg.curl.as_str(), "-fL", "--retry", "3", "-C", "-", "-o", &part.to_string_lossy(), &d.url].map(String::from);
        let argv: Vec<&std::ffi::OsStr> = argv.iter().map(std::ffi::OsStr::new).collect();
        let proc = match gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE) {
            Ok(p) => p,
            Err(e) => {
                self.set(Phase::Error(format!("Could not start the download: {}", e.message())));
                return;
            }
        };
        self.set(Phase::Downloading(m.clone()));
        self.download.replace(Some(proc.clone()));
        let (me, part2, size) = (self.me.clone(), part.clone(), d.size);
        glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
            let Some(u) = me.upgrade() else { return glib::ControlFlow::Break };
            if !matches!(*u.phase.borrow(), Phase::Downloading(_)) {
                return glib::ControlFlow::Break;
            }
            let have = std::fs::metadata(&part2).map(|m| m.len()).unwrap_or(0);
            if size > 0 {
                u.progress.set_fraction((have as f64 / size as f64).min(1.0));
                u.progress.set_text(Some(&format!("{} of {}", human(have), human(size))));
            } else {
                u.progress.pulse();
                u.progress.set_text(Some(&human(have)));
            }
            glib::ControlFlow::Continue
        });
        let me = self.me.clone();
        proc.wait_check_async(None::<&gio::Cancellable>, move |r| {
            let Some(u) = me.upgrade() else { return };
            u.download.replace(None);
            if !matches!(*u.phase.borrow(), Phase::Downloading(_)) {
                return; // cancelled
            }
            match r.and_then(|_| std::fs::rename(&part, &file).map_err(|e| glib::Error::new(gio::IOErrorEnum::Failed, &e.to_string()))) {
                Ok(()) => u.stage(&file, Some(&d.sha256)),
                Err(_) => u.set(Phase::Error("The download failed. Check the internet connection and try again.".into())),
            }
        });
    }

    /// Hand an image to the helper (moved when it is our download).
    pub fn stage(&self, file: &Path, sha256: Option<&str>) {
        self.set(Phase::Staging);
        self.progress.set_text(None);
        self.progress.pulse();
        let me = self.me.clone();
        let pulse = glib::timeout_add_local(std::time::Duration::from_millis(200), move || {
            let Some(u) = me.upgrade() else { return glib::ControlFlow::Break };
            u.progress.pulse();
            glib::ControlFlow::Continue
        });
        let mut args = vec!["stage".to_string()];
        if let Some(s) = sha256 {
            args.extend(["--sha256".into(), s.into(), "--move".into()]);
        }
        args.push(file.to_string_lossy().into_owned());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let me = self.me.clone();
        let pulse = RefCell::new(Some(pulse));
        self.cfg.helper(&args, move |out| {
            if let Some(p) = pulse.take() {
                p.remove();
            }
            let Some(u) = me.upgrade() else { return };
            if out.ok {
                u.set(Phase::Loading);
                u.refresh();
            } else {
                u.set(Phase::Error(helper_error(&out)));
            }
        });
    }

    /// "Install from a file": an image the user picked (copied, not moved).
    pub fn stage_file(&self, file: &PathBuf) {
        self.stage(file, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_errors() {
        assert_eq!(helper_error(&Out { ok: false, stdout: "ERROR The download is damaged\n".into(), stderr: String::new() }), "The download is damaged");
        for e in ["Error executing command as another user: Not authorized", "Request dismissed", "No authentication agent found."] {
            assert_eq!(helper_error(&Out::fail(e)), "Only administrators can install updates");
        }
        assert_eq!(helper_error(&Out::fail("No such file or directory")), "The update helper is not available");
    }
}
