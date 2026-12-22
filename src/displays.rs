//! Monitors, as the splash-displays Wayfire plugin (SplashShell's
//! `plugin/splash-displays.cpp`) knows them: what they are set to, how big
//! they are and where they stand on the desk, in millimetres. The Displays
//! panel edits a [`Setup`] and sends it back.

use serde_json::{json, Value};

const MM_PER_INCH: f64 = 25.4;
/// Two monitors share at least this much of their edge.
const MIN_SHARED: f64 = 0.15;
/// How close an alignment (tops, middles, bottoms) pulls, of the height.
const MAGNET: f64 = 0.08;
/// Fractional scales are multiples of this (wp-fractional-scale-v1).
const SCALE_STEP: f64 = 120.0;

pub const SCALE_MIN: f64 = 0.5;
pub const SCALE_MAX: f64 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Mode {
    pub width: i64,
    pub height: i64,
    /// mHz
    pub refresh: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    fn right(&self) -> f64 {
        self.x + self.w
    }

    fn bottom(&self) -> f64 {
        self.y + self.h
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// More than touching (a tenth of a millimetre is rounding).
    fn overlaps(&self, o: &Rect) -> bool {
        self.right().min(o.right()) - self.x.max(o.x) > 0.1 && self.bottom().min(o.bottom()) - self.y.max(o.y) > 0.1
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub connector: String,
    pub make: String,
    pub model: String,
    pub builtin: bool,
    pub enabled: bool,
    pub mode: Mode,
    pub modes: Vec<Mode>,
    pub native: Mode,
    pub scale: f64,
    /// `normal`, `90`, `180`, `270`, `flipped`, ...
    pub transform: String,
    pub vrr: bool,
    pub vrr_supported: bool,
    /// the diagonal the user set
    pub inches: Option<f64>,
    /// the diagonal the monitor reports
    pub reported: Option<f64>,
    /// what is used when neither is known
    pub assumed: f64,
    /// on the desk, mm
    pub x: f64,
    pub y: f64,
}

impl Monitor {
    pub fn name(&self) -> String {
        if self.builtin {
            "Built-in Display".into()
        } else if !self.model.is_empty() {
            self.model.clone()
        } else if !self.make.is_empty() {
            self.make.clone()
        } else {
            self.connector.clone()
        }
    }

    pub fn diagonal(&self) -> f64 {
        self.inches.or(self.reported).unwrap_or(self.assumed)
    }

    fn sideways(&self) -> bool {
        self.transform.starts_with("90") || self.transform.starts_with("270")
    }

    /// Width and height on the desk, mm. The panel has the shape of its
    /// native mode, whatever mode it shows.
    pub fn size(&self) -> (f64, f64) {
        let (w, h) = (self.native.width as f64, self.native.height as f64);
        let f = self.diagonal() * MM_PER_INCH / w.hypot(h).max(1.0);
        if self.sideways() { (h * f, w * f) } else { (w * f, h * f) }
    }

    pub fn rect(&self) -> Rect {
        let (w, h) = self.size();
        Rect { x: self.x, y: self.y, w, h }
    }

    /// Pixels per inch.
    pub fn density(&self) -> f64 {
        (self.mode.width as f64).hypot(self.mode.height as f64) / self.diagonal().max(1.0)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Setup {
    pub monitors: Vec<Monitor>,
    /// connector
    pub primary: String,
    pub mirror: bool,
    pub match_scale: bool,
    pub natural_pointer: bool,
}

fn mode(v: &Value) -> Option<Mode> {
    Some(Mode { width: v["width"].as_i64()?, height: v["height"].as_i64()?, refresh: v["refresh"].as_i64().unwrap_or(0) })
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().to_string()
}

fn round_scale(s: f64) -> f64 {
    ((s * SCALE_STEP).round() / SCALE_STEP).clamp(SCALE_MIN, SCALE_MAX)
}

impl Setup {
    /// The reply of `splash-displays/get`.
    pub fn parse(v: &Value) -> Option<Setup> {
        let monitors: Vec<Monitor> = v["monitors"]
            .as_array()?
            .iter()
            .filter_map(|m| {
                let current = mode(m)?;
                let mut modes: Vec<Mode> = m["modes"].as_array().into_iter().flatten().filter_map(mode).collect();
                if !modes.contains(&current) {
                    modes.push(current);
                }
                // largest and fastest first
                modes.sort_by(|a, b| (b.width * b.height, b).cmp(&(a.width * a.height, a)));
                modes.dedup();
                Some(Monitor {
                    connector: text(&m["connector"]),
                    make: text(&m["make"]),
                    model: text(&m["model"]),
                    builtin: m["builtin"] == true,
                    enabled: m["enabled"] == true,
                    mode: current,
                    modes,
                    native: mode(&m["native"]).unwrap_or(current),
                    scale: m["scale"].as_f64().unwrap_or(1.0),
                    transform: m["transform"].as_str().unwrap_or("normal").into(),
                    vrr: m["vrr"] == true,
                    vrr_supported: m["vrr_supported"] == true,
                    inches: m["inches"].as_f64(),
                    reported: m["reported_inches"].as_f64(),
                    assumed: m["assumed_inches"].as_f64().unwrap_or(24.0),
                    x: m["x"].as_f64().unwrap_or(0.0),
                    y: m["y"].as_f64().unwrap_or(0.0),
                })
            })
            .collect();
        (!monitors.is_empty()).then(|| Setup {
            monitors,
            primary: text(&v["primary"]),
            mirror: v["mirror"] == true,
            match_scale: v["match_scale"] == true,
            natural_pointer: v["natural_pointer"] == true,
        })
    }

    /// The data of `splash-displays/apply`; with `confirm` it goes back
    /// after that many seconds unless it is confirmed.
    pub fn request(&self, confirm: Option<u32>) -> Value {
        let monitors: Vec<Value> = self
            .monitors
            .iter()
            .map(|m| {
                json!({
                    "connector": m.connector, "enabled": m.enabled,
                    "width": m.mode.width, "height": m.mode.height, "refresh": m.mode.refresh,
                    "scale": m.scale, "transform": m.transform, "vrr": m.vrr,
                    "inches": m.inches, "x": m.x, "y": m.y,
                })
            })
            .collect();
        json!({
            "monitors": monitors, "primary": self.primary, "mirror": self.mirror,
            "match_scale": self.match_scale, "confirm": confirm.unwrap_or(0),
        })
    }

    /// Could going from `live` to this leave the user without a picture?
    /// (Then they have to confirm it.)
    pub fn risky(&self, live: &Setup) -> bool {
        let screen = |s: &Setup| -> Vec<(bool, Mode, u64, String, bool)> {
            s.monitors.iter().map(|m| (m.enabled, m.mode, m.scale.to_bits(), m.transform.clone(), m.vrr)).collect()
        };
        self.mirror != live.mirror || screen(self) != screen(live)
    }

    pub fn enabled(&self) -> Vec<usize> {
        (0..self.monitors.len()).filter(|&i| self.monitors[i].enabled).collect()
    }

    /// The monitor everything else is measured by when things are the same
    /// size everywhere: the coarsest. Its scale counts, the finer ones get a
    /// larger one.
    pub fn reference(&self) -> Option<usize> {
        self.enabled().into_iter().min_by(|&a, &b| self.monitors[a].density().total_cmp(&self.monitors[b].density()))
    }

    /// With "same size", give every monitor the scale at which things are as
    /// big as on the reference.
    pub fn match_scales(&mut self) {
        let Some(r) = self.reference().filter(|_| self.match_scale) else { return };
        let base = self.monitors[r].scale / self.monitors[r].density();
        for i in self.enabled() {
            if i != r {
                self.monitors[i].scale = round_scale(base * self.monitors[i].density());
            }
        }
    }

    /// The primary is a monitor that is on.
    pub fn fix_primary(&mut self) {
        let on = |s: &Setup, c: &str| s.monitors.iter().any(|m| m.enabled && m.connector == c);
        if !on(self, &self.primary) {
            if let Some(m) = self.monitors.iter().find(|m| m.enabled) {
                self.primary = m.connector.clone();
            }
        }
    }

    /// Put monitor `i` where it is, but touching a neighbour and on top of
    /// none; it snaps to equal tops, middles and bottoms.
    pub fn snap(&mut self, i: usize) {
        let others: Vec<Rect> = self.enabled().into_iter().filter(|&j| j != i).map(|j| self.monitors[j].rect()).collect();
        let r = snap(self.monitors[i].rect(), &others);
        (self.monitors[i].x, self.monitors[i].y) = (r.x, r.y);
    }

    /// Close gaps and overlaps after sizes, orientations or the monitors
    /// that are on changed. The primary stays.
    pub fn settle(&mut self) {
        let mut rest = self.enabled();
        let Some(first) = rest.iter().position(|&i| self.monitors[i].connector == self.primary).or((!rest.is_empty()).then_some(0)) else { return };
        let first = rest.remove(first);
        let mut placed = vec![self.monitors[first].rect()];
        while !rest.is_empty() {
            // the one closest to what stands already
            let distance = |i: usize| placed.iter().map(|p| gap(p, &self.monitors[i].rect())).fold(f64::INFINITY, f64::min);
            let next = (0..rest.len()).min_by(|&a, &b| distance(rest[a]).total_cmp(&distance(rest[b]))).expect("not empty");
            let i = rest.remove(next);
            let r = snap(self.monitors[i].rect(), &placed);
            (self.monitors[i].x, self.monitors[i].y) = (r.x, r.y);
            placed.push(r);
        }
    }

    /// Change monitor `i`'s size or orientation: its middle stays, the
    /// others make room.
    pub fn resize(&mut self, i: usize, change: impl FnOnce(&mut Monitor)) {
        let before = self.monitors[i].rect();
        change(&mut self.monitors[i]);
        let after = self.monitors[i].rect();
        let (dx, dy) = (after.w - before.w, after.h - before.h);
        self.monitors[i].x -= dx / 2.0;
        self.monitors[i].y -= dy / 2.0;
        for j in self.enabled().into_iter().filter(|&j| j != i) {
            // what stands beside it moves by what it grew there
            let o = self.monitors[j].rect();
            if o.x >= before.right() - 1.0 {
                self.monitors[j].x += dx / 2.0;
            } else if o.right() <= before.x + 1.0 {
                self.monitors[j].x -= dx / 2.0;
            }
            if o.y >= before.bottom() - 1.0 {
                self.monitors[j].y += dy / 2.0;
            } else if o.bottom() <= before.y + 1.0 {
                self.monitors[j].y -= dy / 2.0;
            }
        }
        self.settle();
    }

    /// Switch monitor `i` on or off (never the last one off). A monitor
    /// that comes on goes to the right end.
    pub fn set_enabled(&mut self, i: usize, on: bool) -> bool {
        if !on && self.enabled() == [i] {
            return false;
        }
        if on && !self.monitors[i].enabled {
            let ends: Vec<Rect> = self.enabled().into_iter().map(|j| self.monitors[j].rect()).collect();
            if let Some(last) = ends.iter().max_by(|a, b| a.right().total_cmp(&b.right())) {
                self.monitors[i].x = last.right();
                self.monitors[i].y = last.y + (last.h - self.monitors[i].rect().h) / 2.0;
            }
        }
        self.monitors[i].enabled = on;
        self.fix_primary();
        self.settle();
        self.match_scales();
        true
    }

    /// Move monitor `i` to a side of the one nearest to it (arrow keys).
    pub fn place(&mut self, i: usize, dx: i32, dy: i32) {
        let r = self.monitors[i].rect();
        let nearest = self.enabled().into_iter().filter(|&j| j != i).map(|j| self.monitors[j].rect()).min_by(|a, b| gap(a, &r).total_cmp(&gap(b, &r)));
        let Some(o) = nearest else { return };
        let (cx, cy) = (o.x + (o.w - r.w) / 2.0, o.y + (o.h - r.h) / 2.0);
        self.monitors[i].x = cx + dx as f64 * (o.w + r.w) / 2.0;
        self.monitors[i].y = cy + dy as f64 * (o.h + r.h) / 2.0;
        self.snap(i);
    }
}

fn gap(a: &Rect, b: &Rect) -> f64 {
    let x = (b.x - a.right()).max(a.x - b.right()).max(0.0);
    let y = (b.y - a.bottom()).max(a.y - b.bottom()).max(0.0);
    x.hypot(y)
}

fn snap(r: Rect, others: &[Rect]) -> Rect {
    // along an edge: keep some of it shared, prefer an alignment
    let along = |at: f64, len: f64, o_at: f64, o_len: f64| {
        let shared = len.min(o_len) * MIN_SHARED;
        let at = at.clamp(o_at - len + shared, o_at + o_len - shared);
        let pull = len.max(o_len) * MAGNET;
        [o_at + (o_len - len) / 2.0, o_at, o_at + o_len - len].into_iter().filter(|a| (a - at).abs() <= pull).min_by(|a, b| (a - at).abs().total_cmp(&(b - at).abs())).unwrap_or(at)
    };
    let mut best: Option<(f64, Rect)> = None;
    for o in others {
        let y = along(r.y, r.h, o.y, o.h);
        let x = along(r.x, r.w, o.x, o.w);
        for c in [
            Rect { x: o.right(), y, ..r },
            Rect { x: o.x - r.w, y, ..r },
            Rect { x, y: o.bottom(), ..r },
            Rect { x, y: o.y - r.h, ..r },
        ] {
            let d = (c.x - r.x).hypot(c.y - r.y);
            if !others.iter().any(|p| p.overlaps(&c)) && best.is_none_or(|(b, _)| d < b) {
                best = Some((d, c));
            }
        }
    }
    best.map(|(_, c)| c).unwrap_or(r)
}

/// The scales on offer for `m`: those that leave room for a window, and the
/// one it has.
pub fn scales(m: &Monitor) -> Vec<f64> {
    let (long, short) = (m.mode.width.max(m.mode.height) as f64, m.mode.width.min(m.mode.height) as f64);
    let mut s: Vec<f64> = [0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0].into_iter().filter(|s| *s == 1.0 || (long / s >= 800.0 && short / s >= 480.0)).collect();
    if !s.iter().any(|x| (x - m.scale).abs() < 0.004) {
        s.push(m.scale);
        s.sort_by(f64::total_cmp);
    }
    s
}

/// The resolutions of `m`, largest first.
pub fn resolutions(m: &Monitor) -> Vec<(i64, i64)> {
    let mut r: Vec<(i64, i64)> = m.modes.iter().map(|m| (m.width, m.height)).collect();
    r.dedup();
    r
}

/// The refresh rates (mHz) at a resolution, fastest first.
pub fn rates(m: &Monitor, (width, height): (i64, i64)) -> Vec<i64> {
    m.modes.iter().filter(|m| (m.width, m.height) == (width, height)).map(|m| m.refresh).collect()
}

/// 27″, 15.6″
pub fn inches(v: f64) -> String {
    let s = format!("{v:.1}");
    format!("{}″", s.strip_suffix(".0").unwrap_or(&s))
}

/// 59.95 Hz, 144 Hz
pub fn hertz(mhz: i64) -> String {
    let s = format!("{:.2}", mhz as f64 / 1000.0);
    format!("{} Hz", s.trim_end_matches('0').trim_end_matches('.'))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The reply for two 27" monitors, 1080p and 1440p, side by side.
    pub fn two_monitors() -> Value {
        json!({
            "result": "ok", "natural_pointer": true, "primary": "DP-1", "mirror": false, "match_scale": false, "pending": false,
            "monitors": [
                {"connector": "DP-1", "make": "Dell Inc.", "model": "U2724D", "serial": "A", "builtin": false, "enabled": true,
                 "width": 2560, "height": 1440, "refresh": 59951, "scale": 1.0, "transform": "normal", "vrr": false, "vrr_supported": true,
                 "native": {"width": 2560, "height": 1440, "refresh": 59951}, "inches": null, "reported_inches": 27.0, "assumed_inches": 27.0,
                 "x": 0.0, "y": 0.0,
                 "modes": [{"width": 2560, "height": 1440, "refresh": 59951}, {"width": 2560, "height": 1440, "refresh": 143998},
                           {"width": 1920, "height": 1080, "refresh": 60000}, {"width": 1920, "height": 1080, "refresh": 60000}]},
                {"connector": "HDMI-A-1", "make": "", "model": "", "serial": "", "builtin": false, "enabled": true,
                 "width": 1920, "height": 1080, "refresh": 60000, "scale": 1.0, "transform": "normal", "vrr": false, "vrr_supported": false,
                 "native": {"width": 1920, "height": 1080, "refresh": 60000}, "inches": null, "reported_inches": null, "assumed_inches": 22.9,
                 "x": 597.7, "y": 24.0,
                 "modes": [{"width": 1920, "height": 1080, "refresh": 60000}]}
            ]
        })
    }

    fn setup() -> Setup {
        let mut s = Setup::parse(&two_monitors()).unwrap();
        s.resize(1, |m| m.inches = Some(27.0));
        s
    }

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 0.6, "{a} != {b}");
    }

    #[test]
    fn parse_and_request() {
        let s = Setup::parse(&two_monitors()).unwrap();
        assert_eq!(s.monitors.len(), 2);
        assert_eq!((s.monitors[0].name(), s.monitors[1].name()), ("U2724D".into(), "HDMI-A-1".into()));
        assert_eq!(resolutions(&s.monitors[0]), [(2560, 1440), (1920, 1080)]);
        assert_eq!(rates(&s.monitors[0], (2560, 1440)), [143998, 59951]);
        let r = s.request(Some(20));
        assert_eq!((r["confirm"].as_i64(), r["primary"].as_str()), (Some(20), Some("DP-1")));
        assert!(r["monitors"][0]["inches"].is_null());
        assert_eq!(r["monitors"][1]["width"], 1920);
        assert!(Setup::parse(&json!({"error": "No such method found!"})).is_none());
        assert!(Setup::parse(&json!({"monitors": []})).is_none());
    }

    #[test]
    fn same_size() {
        let mut s = setup();
        assert_eq!(s.reference(), Some(1), "the 1080p one is the coarsest");
        s.match_scales();
        assert_eq!(s.monitors[0].scale, 1.0, "only when asked to");
        s.match_scale = true;
        s.match_scales();
        assert!((s.monitors[0].scale - 4.0 / 3.0).abs() < 0.001, "{}", s.monitors[0].scale);
        assert_eq!(s.monitors[1].scale, 1.0);
        assert!(scales(&s.monitors[0]).contains(&s.monitors[0].scale));
        // a smaller monitor is finer
        s.resize(1, |m| m.inches = Some(15.0));
        s.monitors[0].scale = 1.0;
        s.match_scales();
        assert_eq!(s.monitors[0].scale, 1.0);
        assert!(s.monitors[1].scale > 1.3);
    }

    #[test]
    fn arrangement() {
        let mut s = setup();
        let (a, b) = (s.monitors[0].rect(), s.monitors[1].rect());
        near(b.x, a.right());
        near(b.y, a.y);
        // dropped below, almost centred
        (s.monitors[1].x, s.monitors[1].y) = (a.x + 12.0, a.y + 300.0);
        s.snap(1);
        near(s.monitors[1].x, a.x);
        near(s.monitors[1].y, a.bottom());
        // dropped far away: back to the edge, still sharing some of it
        (s.monitors[1].x, s.monitors[1].y) = (-900.0, -2000.0);
        s.snap(1);
        let b = s.monitors[1].rect();
        assert!(!b.overlaps(&a) && gap(&a, &b) < 0.1);
        s.place(1, -1, 0);
        near(s.monitors[1].rect().right(), a.x);
        // turned: the middle stays where it was
        s.place(1, 1, 0);
        s.resize(1, |m| m.transform = "90".into());
        let b = s.monitors[1].rect();
        assert!(b.h > b.w);
        near(b.x, s.monitors[0].rect().right());
        near(b.y + b.h / 2.0, a.y + a.h / 2.0);
    }

    #[test]
    fn on_and_off() {
        let mut s = setup();
        assert!(s.set_enabled(0, false));
        assert_eq!(s.primary, "HDMI-A-1");
        assert!(!s.set_enabled(1, false), "one stays on");
        assert!(s.set_enabled(0, true));
        near(s.monitors[0].x, s.monitors[1].rect().right());
    }

    #[test]
    fn risk() {
        let live = setup();
        let mut s = live.clone();
        s.monitors[0].x += 100.0;
        s.monitors[0].inches = Some(24.0);
        s.primary = "HDMI-A-1".into();
        assert!(!s.risky(&live));
        s.monitors[0].scale = 2.0;
        assert!(s.risky(&live));
    }

    #[test]
    fn labels() {
        assert_eq!((inches(27.0), inches(15.6)), ("27″".into(), "15.6″".into()));
        assert_eq!((hertz(59951), hertz(144000), hertz(143998)), ("59.95 Hz".into(), "144 Hz".into(), "144 Hz".into()));
        let mut m = setup().monitors.remove(1);
        assert_eq!(scales(&m), [0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.25]);
        (m.mode.width, m.mode.height) = (640, 480);
        assert_eq!(scales(&m), [0.75, 1.0]);
    }
}
