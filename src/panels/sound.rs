//! Sound: PipeWire through pactl (pipewire-pulse): output / input device,
//! volume, mute.

use crate::gui::{self, Config};
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub name: String,
    pub description: String,
    /// percent, the loudest channel
    pub volume: u32,
    pub mute: bool,
}

/// What PipeWire offers as "Dummy Output" when there is no sound card.
const DUMMY: &str = "auto_null";

/// `pactl -f json list sinks|sources` (monitor sources and the dummy output
/// left out)
pub fn parse_nodes(json: &str) -> Vec<Node> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v.as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|n| n.get("monitor_of_sink").and_then(|m| m.as_str()).is_none_or(|m| m == "n/a"))
        .filter_map(|n| {
            let name = n.get("name")?.as_str().filter(|n| *n != DUMMY)?.to_string();
            let volume = n
                .get("volume")
                .and_then(|v| v.as_object())
                .map(|o| o.values().filter_map(|c| c.get("value_percent")?.as_str()?.trim_end_matches('%').parse::<u32>().ok()).max().unwrap_or(0))
                .unwrap_or(0);
            Some(Node {
                description: n.get("description").and_then(|d| d.as_str()).unwrap_or(&name).to_string(),
                mute: n.get("mute").and_then(|m| m.as_bool()).unwrap_or(false),
                name,
                volume,
            })
        })
        .collect()
}

/// One direction (output or input): device chooser, volume, mute.
pub struct Side {
    pub kind: &'static str, // "sink" / "source"
    pub group: adw::PreferencesGroup,
    pub device: adw::ComboRow,
    pub volume: gtk::Scale,
    pub mute: gtk::ToggleButton,
    pub nodes: RefCell<Vec<Node>>,
}

pub struct Sound {
    cfg: Rc<Config>,
    me: Weak<Sound>,
    pub page: adw::NavigationPage,
    pub output: Side,
    pub input: Side,
    pub unavailable: adw::PreferencesGroup,
    syncing: std::cell::Cell<bool>,
}

fn side(kind: &'static str, title: &str) -> Side {
    let group = gui::group(title, "");
    let device = adw::ComboRow::builder().title(if kind == "sink" { "Output Device" } else { "Input Device" }).build();
    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    volume.set_hexpand(true);
    volume.set_valign(gtk::Align::Center);
    let mute = gtk::ToggleButton::builder().icon_name(if kind == "sink" { "audio-volume-muted-symbolic" } else { "microphone-disabled-symbolic" }).valign(gtk::Align::Center).tooltip_text("Mute").build();
    mute.add_css_class("flat");
    let row = adw::ActionRow::builder().title("Volume").build();
    row.add_suffix(&volume);
    row.add_suffix(&mute);
    group.add(&device);
    group.add(&row);
    Side { kind, group, device, volume, mute, nodes: RefCell::new(Vec::new()) }
}

impl Sound {
    pub fn new(cfg: &Rc<Config>) -> Rc<Sound> {
        let content = adw::PreferencesPage::new();
        let output = side("sink", "Output");
        let input = side("source", "Input");
        let unavailable = gui::group("", "The sound system is not running.");
        content.add(&unavailable);
        content.add(&output.group);
        content.add(&input.group);
        let page = gui::page("Sound", &content, None);
        let s = Rc::new_cyclic(|me| Sound { cfg: cfg.clone(), me: me.clone(), page, output, input, unavailable, syncing: Default::default() });
        for which in [true, false] {
            let side = if which { &s.output } else { &s.input };
            let me = s.me.clone();
            side.device.connect_selected_notify(move |c| {
                let Some(s) = me.upgrade() else { return };
                let side = if which { &s.output } else { &s.input };
                let name = side.nodes.borrow().get(c.selected() as usize).map(|n| n.name.clone());
                if let (false, Some(name)) = (s.syncing.get(), name) {
                    s.cfg.sys.run("pactl", &[&format!("set-default-{}", side.kind), &name]);
                    // replacing the combo's model inside its own notify crashes libadwaita
                    let me = s.me.clone();
                    gtk::glib::idle_add_local_once(move || {
                        if let Some(s) = me.upgrade() {
                            s.refresh();
                        }
                    });
                }
            });
            let me = s.me.clone();
            side.volume.connect_value_changed(move |v| {
                let Some(s) = me.upgrade() else { return };
                let side = if which { &s.output } else { &s.input };
                if !s.syncing.get() {
                    let target = format!("@DEFAULT_{}@", side.kind.to_uppercase());
                    s.cfg.sys.run("pactl", &[&format!("set-{}-volume", side.kind), &target, &format!("{}%", v.value().round() as u32)]);
                }
            });
            let me = s.me.clone();
            side.mute.connect_toggled(move |m| {
                let Some(s) = me.upgrade() else { return };
                let side = if which { &s.output } else { &s.input };
                if !s.syncing.get() {
                    let target = format!("@DEFAULT_{}@", side.kind.to_uppercase());
                    s.cfg.sys.run("pactl", &[&format!("set-{}-mute", side.kind), &target, if m.is_active() { "1" } else { "0" }]);
                }
            });
        }
        s
    }

    pub fn refresh(&self) {
        let sys = &self.cfg.sys;
        let running = sys.run("pactl", &["info"]).ok;
        self.unavailable.set_visible(!running);
        self.syncing.set(true);
        for side in [&self.output, &self.input] {
            side.group.set_visible(running);
            if !running {
                continue;
            }
            let nodes = parse_nodes(&sys.run("pactl", &["-f", "json", "list", &format!("{}s", side.kind)]).stdout);
            let default = sys.run("pactl", &[&format!("get-default-{}", side.kind)]).text().to_string();
            let names: Vec<&str> = nodes.iter().map(|n| n.description.as_str()).collect();
            side.device.set_model(Some(&gtk::StringList::new(&names)));
            let current = nodes.iter().position(|n| n.name == default);
            side.device.set_selected(current.map(|i| i as u32).unwrap_or(gtk::INVALID_LIST_POSITION));
            let node = current.map(|i| nodes[i].clone());
            side.volume.set_sensitive(node.is_some());
            side.mute.set_sensitive(node.is_some());
            side.volume.set_value(node.as_ref().map(|n| n.volume as f64).unwrap_or(0.0));
            side.mute.set_active(node.as_ref().is_some_and(|n| n.mute));
            side.group.set_description(nodes.is_empty().then_some(if side.kind == "sink" { "No sound card or other output was found, so nothing can be heard." } else { "No devices" }));
            *side.nodes.borrow_mut() = nodes;
        }
        self.syncing.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes() {
        let json = r#"[
          {"name": "alsa_output.pci", "description": "Speakers", "mute": false,
           "volume": {"front-left": {"value_percent": "64%"}, "front-right": {"value_percent": "70%"}}},
          {"name": "hdmi", "mute": true, "volume": {}},
          {"name": "alsa_output.pci.monitor", "description": "Monitor of Speakers", "monitor_of_sink": "alsa_output.pci"},
          {"name": "mic", "description": "Microphone", "monitor_of_sink": "n/a", "volume": {"mono": {"value_percent": "x"}}},
          {"name": "auto_null", "description": "Dummy Output"},
          {"description": "nameless"}
        ]"#;
        let n = parse_nodes(json);
        assert_eq!(n.len(), 3);
        assert_eq!(n[0], Node { name: "alsa_output.pci".into(), description: "Speakers".into(), volume: 70, mute: false });
        assert_eq!(n[1], Node { name: "hdmi".into(), description: "hdmi".into(), volume: 0, mute: true });
        assert_eq!(n[2].volume, 0);
        assert!(parse_nodes("not json").is_empty());
        assert!(parse_nodes("{}").is_empty());
    }
}
