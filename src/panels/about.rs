//! About: the device name and what this computer is.

use crate::gui::{self, info_row, Config};
use crate::devices::{Category, Devices};
use crate::units::human;
use crate::update::running;
use adw::prelude::*;
use std::rc::{Rc, Weak};

/// "Intel(R) Core(TM) i7-1165G7 @ 2.80GHz × 8"
pub fn processor(cpuinfo: &str) -> String {
    let models: Vec<&str> = cpuinfo.lines().filter_map(|l| l.strip_prefix("model name")?.split_once(':').map(|(_, m)| m.trim())).collect();
    match models.first() {
        Some(m) if models.len() > 1 => format!("{m} × {}", models.len()),
        Some(m) => m.to_string(),
        None => "Unknown".into(),
    }
}

/// MemTotal from /proc/meminfo, in bytes
pub fn memory(meminfo: &str) -> Option<u64> {
    let kb: u64 = meminfo.lines().find_map(|l| l.strip_prefix("MemTotal:"))?.split_whitespace().next()?.parse().ok()?;
    Some(kb * 1024)
}

pub struct About {
    cfg: Rc<Config>,
    me: Weak<About>,
    pub page: adw::NavigationPage,
    pub name: adw::EntryRow,
    pub os: adw::ActionRow,
    pub kernel: adw::ActionRow,
    pub cpu: adw::ActionRow,
    pub gpu: adw::ActionRow,
    pub ram: adw::ActionRow,
    pub disk: adw::ActionRow,
}

impl About {
    pub fn new(cfg: &Rc<Config>) -> Rc<About> {
        let content = adw::PreferencesPage::new();
        let logo = gtk::Image::from_icon_name("splashos-logo");
        logo.set_pixel_size(96);
        let top = gui::group("", "");
        top.add(&logo);
        let name = adw::EntryRow::builder().title("Device Name").show_apply_button(true).build();
        let g = gui::group("", "");
        g.add(&name);
        let system = gui::group("System", "");
        let gpu = info_row("Graphics", "");
        let (os, kernel, cpu, ram, disk) = (info_row("Operating System", ""), info_row("Kernel", ""), info_row("Processor", ""), info_row("Memory", ""), info_row("Disk Capacity", ""));
        for r in [&os, &kernel, &cpu, &gpu, &ram, &disk] {
            system.add(r);
        }
        cfg.advanced.only(&kernel);
        content.add(&top);
        content.add(&g);
        content.add(&system);
        let page = gui::page("About", &content, None);
        let a = Rc::new_cyclic(|me| About { cfg: cfg.clone(), me: me.clone(), page, name, os, kernel, cpu, gpu, ram, disk });
        let me = a.me.clone();
        a.name.connect_apply(move |e| {
            let Some(a) = me.upgrade() else { return };
            let out = a.cfg.sys.run("hostnamectl", &["set-hostname", e.text().trim()]);
            if !out.ok {
                gui::toast(&a.page, "The device name could not be changed");
            }
            a.refresh();
        });
        a
    }

    pub fn refresh(&self) {
        let sys = &self.cfg.sys;
        let host = sys.run("hostnamectl", &["hostname"]);
        let host = if host.ok { host.text().to_string() } else { sys.read("/proc/sys/kernel/hostname").unwrap_or_default().trim().to_string() };
        self.name.set_text(&host);
        self.os.set_subtitle(&running(sys.as_ref()).name);
        self.kernel.set_subtitle(sys.read("/proc/sys/kernel/osrelease").unwrap_or_default().trim());
        self.cpu.set_subtitle(&processor(&sys.read("/proc/cpuinfo").unwrap_or_default()));
        let cards: Vec<String> = Devices::new(sys.as_ref(), &self.cfg.root).scan().into_iter().filter(|d| d.category == Category::Display).map(|d| d.name).collect();
        self.gpu.set_visible(!cards.is_empty());
        self.gpu.set_subtitle(&gtk::glib::markup_escape_text(&cards.join(", ")));
        self.ram.set_subtitle(&memory(&sys.read("/proc/meminfo").unwrap_or_default()).map(human).unwrap_or_else(|| "Unknown".into()));
        // the disk SplashOS runs from (its data partition is most of it)
        let root = sys.read("/proc/cmdline").unwrap_or_default();
        let dev = root.split_whitespace().find_map(|w| w.strip_prefix("root=")).map(|r| {
            if let Some(u) = r.strip_prefix("UUID=") {
                sys.run("blkid", &["-U", u]).text().to_string()
            } else {
                r.to_string()
            }
        });
        let size = dev.and_then(|d| {
            let disk = sys.run("lsblk", &["-nro", "PKNAME", &d]).text().lines().next()?.to_string();
            sys.run("lsblk", &["-bdno", "SIZE", &format!("/dev/{disk}")]).text().parse::<u64>().ok()
        });
        self.disk.set_subtitle(&size.map(human).unwrap_or_else(|| "Unknown".into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware() {
        assert_eq!(processor("model name\t: Ryzen 7\nmodel name\t: Ryzen 7\n"), "Ryzen 7 × 2");
        assert_eq!(processor("model name\t: Atom\n"), "Atom");
        assert_eq!(processor(""), "Unknown");
        assert_eq!(memory("MemTotal:       16303592 kB\n"), Some(16303592 * 1024));
        assert_eq!(memory("nothing"), None);
    }
}
