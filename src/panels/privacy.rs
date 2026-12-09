//! Privacy: problem reporting (SplashReport's `splash-report`). The
//! switch runs `pkexec splash-report enable|disable`; "Show What Is Sent"
//! shows `splash-report preview`, the report as it would leave the
//! computer.

use crate::gui::{self, Config};
use crate::update::{kv, parse_kv};
use adw::prelude::*;
use std::cell::Cell;
use std::rc::{Rc, Weak};

pub const EXPLAIN: &str = "Crash reports and error logs help the SplashOS developers fix problems. \
Before a report leaves this computer, your user and computer names, network names, IP and MAC addresses \
and e-mail addresses are removed. Reports cannot be traced back to this computer.";

pub struct Privacy {
    cfg: Rc<Config>,
    me: Weak<Privacy>,
    pub page: adw::NavigationPage,
    pub group: adw::PreferencesGroup,
    pub enabled: adw::SwitchRow,
    pub sent: adw::ActionRow,
    pub show: gtk::Button,
    /// the switch is being set from the system, not by the user
    syncing: Cell<bool>,
}

impl Privacy {
    pub fn new(cfg: &Rc<Config>) -> Rc<Privacy> {
        let content = adw::PreferencesPage::new();
        let group = gui::group("Problem Reporting", EXPLAIN);
        let enabled = adw::SwitchRow::builder().title("Send Problem Reports").subtitle("Automatically, when something goes wrong").build();
        let sent = gui::info_row("Reports Sent", "");
        let show = gui::button("Show What Is Sent", "");
        let row = adw::ActionRow::builder().title("Report Contents").subtitle("What a report from this computer looks like now").build();
        row.add_suffix(&show);
        group.add(&enabled);
        group.add(&sent);
        group.add(&row);
        content.add(&group);
        let page = gui::page("Privacy", &content, None);
        let p = Rc::new_cyclic(|me| Privacy { cfg: cfg.clone(), me: me.clone(), page, group, enabled, sent, show, syncing: Cell::new(false) });
        let me = p.me.clone();
        p.enabled.connect_active_notify(move |s| {
            if let Some(p) = me.upgrade() {
                if !p.syncing.get() {
                    p.switch(s.is_active());
                }
            }
        });
        let me = p.me.clone();
        p.show.connect_clicked(move |_| {
            if let Some(p) = me.upgrade() {
                p.preview();
            }
        });
        p
    }

    pub fn refresh(&self) {
        let out = self.cfg.sys.run("splash-report", &["status"]);
        let p = parse_kv(&out.stdout);
        self.syncing.set(true);
        if !out.ok {
            self.enabled.set_active(false);
            self.enabled.set_sensitive(false);
            self.enabled.set_subtitle("Problem reporting is not installed");
            self.show.set_sensitive(false);
            self.sent.set_subtitle("None");
        } else {
            self.enabled.set_sensitive(true);
            self.enabled.set_subtitle("Automatically, when something goes wrong");
            self.enabled.set_active(kv(&p, "enabled") == "yes");
            self.show.set_sensitive(true);
            let n = kv(&p, "sent");
            let last = kv(&p, "last_sent");
            self.sent.set_subtitle(&match (n, last) {
                ("" | "0", _) => "None".to_string(),
                (n, "") => n.to_string(),
                (n, l) => format!("{n}, the last on {l}"),
            });
        }
        self.syncing.set(false);
    }

    fn switch(&self, on: bool) {
        self.enabled.set_sensitive(false);
        let me = self.me.clone();
        let argv = ["pkexec", "/usr/bin/splash-report", if on { "enable" } else { "disable" }];
        self.cfg.spawn(&argv, move |out| {
            let Some(p) = me.upgrade() else { return };
            if !out.ok {
                gui::toast(&p.page, "Problem reporting was not changed");
            }
            // the system's word, also when the change was refused
            p.refresh();
        });
    }

    fn preview(&self) {
        self.show.set_sensitive(false);
        let me = self.me.clone();
        self.cfg.spawn(&["splash-report", "preview"], move |out| {
            let Some(p) = me.upgrade() else { return };
            p.show.set_sensitive(true);
            let text = if out.ok { out.stdout } else { format!("The report could not be made.\n\n{}", out.stderr) };
            let view = gtk::TextView::builder().editable(false).monospace(true).wrap_mode(gtk::WrapMode::WordChar).build();
            view.buffer().set_text(&text);
            let scroll = gtk::ScrolledWindow::builder().min_content_height(360).min_content_width(560).child(&view).build();
            let dialog = adw::AlertDialog::builder()
                .heading("Report Contents")
                .body("Problems on this computer right now, as they would be sent. Some details are only included when the system sends the report.")
                .extra_child(&scroll)
                .build();
            dialog.add_response("close", "Close");
            dialog.present(Some(&p.page));
        });
    }
}
