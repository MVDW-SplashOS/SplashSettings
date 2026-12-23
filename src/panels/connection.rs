//! The details of a connection: its addresses, and choosing them by hand
//! (NetworkManager's IPv4 settings).

use super::terse;
use crate::gui::{self, info_row, Config};
use adw::prelude::*;
use std::net::Ipv4Addr;
use std::rc::Rc;

/// `nmcli -t` lines "name:value" with this name; "IP4.DNS" is all of
/// "IP4.DNS[1]", "IP4.DNS[2]".
fn values(text: &str, name: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let (key, value) = l.split_once(':')?;
            (key.split('[').next() == Some(name)).then(|| terse(value).join(":"))
        })
        .filter(|v| !v.is_empty() && v != "--")
        .collect()
}

/// What `nmcli connection modify` gets. Err: what is wrong.
pub fn arguments(manual: bool, address: &str, gateway: &str, dns: &str) -> Result<Vec<String>, &'static str> {
    let ip = |s: &str| s.parse::<Ipv4Addr>().is_ok();
    let (address, gateway) = (address.trim(), gateway.trim());
    let servers: Vec<&str> = dns.split([',', ' ']).filter(|s| !s.is_empty()).collect();
    if !servers.iter().all(|s| ip(s)) {
        return Err("A DNS server is an address such as 9.9.9.9");
    }
    let mut address = address.to_string();
    if manual {
        if !address.contains('/') {
            address += "/24";
        }
        let good = address.split_once('/').is_some_and(|(a, n)| ip(a) && n.parse::<u8>().is_ok_and(|n| (1..=32).contains(&n)));
        if !good {
            return Err("The address has to be like 192.168.1.20/24");
        }
        if !gateway.is_empty() && !ip(gateway) {
            return Err("The gateway has to be like 192.168.1.1");
        }
    }
    let (method, address, gateway) = if manual { ("manual", address.as_str(), gateway) } else { ("auto", "", "") };
    let dns = servers.join(",");
    let only_these = if dns.is_empty() { "no" } else { "yes" };
    let all = ["ipv4.method", method, "ipv4.addresses", address, "ipv4.gateway", gateway, "ipv4.dns", &dns, "ipv4.ignore-auto-dns", only_these];
    Ok(all.iter().map(|s| s.to_string()).collect())
}

pub struct Connection {
    pub dialog: adw::Dialog,
    pub method: adw::ComboRow,
    pub address: adw::EntryRow,
    pub gateway: adw::EntryRow,
    pub dns: adw::EntryRow,
    pub apply: gtk::Button,
    pub banner: adw::Banner,
}

/// Shows connection `name` on `device`; `done` runs when it was changed.
pub fn show(cfg: &Rc<Config>, over: &impl IsA<gtk::Widget>, device: &str, name: &str, done: impl Fn(Result<(), String>) + 'static) -> Rc<Connection> {
    let now = cfg.sys.run("nmcli", &["-t", "-f", "GENERAL.HWADDR,IP4,IP6", "device", "show", device]).stdout;
    let set = cfg.sys.run("nmcli", &["-t", "-f", "ipv4", "connection", "show", "id", name]).stdout;
    let content = adw::PreferencesPage::new();
    let info = gui::group("", "");
    for (title, key) in [("IPv4 Address", "IP4.ADDRESS"), ("IPv6 Address", "IP6.ADDRESS"), ("Gateway", "IP4.GATEWAY"), ("DNS", "IP4.DNS"), ("Hardware Address", "GENERAL.HWADDR")] {
        let v = values(&now, key);
        if !v.is_empty() {
            info.add(&info_row(title, &gtk::glib::markup_escape_text(&v.join("\n"))));
        }
    }
    let form = gui::group("IPv4", "");
    let first = |key: &str| values(&set, key).join(", ");
    let method = adw::ComboRow::builder().title("Addresses").model(&gtk::StringList::new(&["Automatic", "Manual"])).build();
    method.set_selected((first("ipv4.method") == "manual") as u32);
    let entry = |title: &str, text: String| adw::EntryRow::builder().title(title).text(text).build();
    let address = entry("Address, such as 192.168.1.20/24", first("ipv4.addresses"));
    let gateway = entry("Gateway", first("ipv4.gateway"));
    let dns = entry("DNS Servers (empty: automatic)", first("ipv4.dns"));
    form.add(&method);
    for e in [&address, &gateway] {
        method.bind_property("selected", e, "visible").transform_to(|_, s: u32| Some(s == 1)).sync_create().build();
        form.add(e);
    }
    form.add(&dns);
    content.add(&info);
    content.add(&form);

    let (cancel, apply) = (gtk::Button::with_label("Cancel"), gtk::Button::with_label("Apply"));
    apply.add_css_class("suggested-action");
    let header = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).build();
    header.pack_start(&cancel);
    header.pack_end(&apply);
    let banner = adw::Banner::new("");
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.add_top_bar(&banner);
    view.set_content(Some(&content));
    let dialog = adw::Dialog::builder().title(name).child(&view).content_width(460).content_height(620).build();
    let c = Rc::new(Connection { dialog, method, address, gateway, dns, apply, banner });

    let d = c.dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(d) = d.upgrade() {
            d.close();
        }
    });
    let (weak, cfg, name, done) = (Rc::downgrade(&c), cfg.clone(), name.to_string(), Rc::new(done));
    c.apply.connect_clicked(move |_| {
        let Some(c) = weak.upgrade() else { return };
        let args = match arguments(c.method.selected() == 1, &c.address.text(), &c.gateway.text(), &c.dns.text()) {
            Ok(a) => a,
            Err(e) => {
                c.banner.set_title(e);
                c.banner.set_revealed(true);
                return;
            }
        };
        let mut argv = vec!["nmcli", "connection", "modify", "id", &name];
        argv.extend(args.iter().map(String::as_str));
        let (cfg2, name, done) = (cfg.clone(), name.clone(), done.clone());
        cfg.spawn(&argv, move |out| {
            if !out.ok {
                return done(Err(out.stderr));
            }
            // it counts from the next time it connects: now
            cfg2.spawn(&["nmcli", "connection", "up", "id", &name], move |out| done(if out.ok { Ok(()) } else { Err(out.stderr) }));
        });
        c.dialog.close();
    });
    c.dialog.present(Some(over));
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading() {
        let t = "GENERAL.HWADDR:52\\:54\\:00\nIP4.ADDRESS[1]:10.0.2.15/24\nIP4.DNS[1]:10.0.2.3\nIP4.DNS[2]:9.9.9.9\nIP4.GATEWAY:--\n";
        assert_eq!(values(t, "GENERAL.HWADDR"), ["52:54:00"]);
        assert_eq!(values(t, "IP4.DNS"), ["10.0.2.3", "9.9.9.9"]);
        assert!(values(t, "IP4.GATEWAY").is_empty());
    }

    #[test]
    fn writing() {
        let a = arguments(true, "10.0.0.5", "10.0.0.1", "9.9.9.9, 1.1.1.1").unwrap().join(" ");
        assert_eq!(a, "ipv4.method manual ipv4.addresses 10.0.0.5/24 ipv4.gateway 10.0.0.1 ipv4.dns 9.9.9.9,1.1.1.1 ipv4.ignore-auto-dns yes");
        assert_eq!(arguments(false, "x", "y", "").unwrap(), ["ipv4.method", "auto", "ipv4.addresses", "", "ipv4.gateway", "", "ipv4.dns", "", "ipv4.ignore-auto-dns", "no"]);
        for (address, gateway, dns) in [("", "", ""), ("10.0.0.5/40", "", ""), ("10.0.0.5", "me", ""), ("10.0.0.5", "", "x")] {
            assert!(arguments(true, address, gateway, dns).is_err());
        }
    }
}
