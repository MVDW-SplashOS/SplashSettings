//! A disk as a map: every partition with its name, how large it is and how
//! much of it is in use. A partition can be dragged to another place, and
//! its edges to another size; that is only a wish until somebody applies it.

use crate::disks::arrange::Place;
use crate::disks::{self, Disk, Volume, MIB, MIN_FREE};
use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use std::cell::{Cell, RefCell};

const HEIGHT: i32 = 84;
/// Small ones can be seen and taken too.
const LEAST: f64 = 26.0;
/// How near to an edge is on it, and how near to a neighbour is against it.
const EDGE: f64 = 8.0;
const NEAR: f64 = 6.0;

/// Which part of a partition is dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Grip {
    Start,
    All,
    End,
}

/// The colour of the partition with this number in the row.
pub fn colour(i: usize) -> gdk::RGBA {
    const ALL: [(u8, u8, u8); 8] = [(53, 132, 228), (46, 194, 126), (145, 65, 172), (230, 97, 0), (33, 144, 164), (213, 97, 153), (200, 136, 0), (111, 131, 150)];
    let (r, g, b) = ALL[i % ALL.len()];
    gdk::RGBA::new(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 1.0)
}

/// Where a disk's bytes are on a map of this width: every partition has a
/// least width, the rest is shared by size. So an edge follows the pointer.
#[derive(Clone, Copy, Debug)]
pub struct Scale {
    per_byte: f64,
    least: f64,
}

impl Scale {
    pub fn new(width: f64, size: u64, count: usize) -> Scale {
        let least = LEAST.min(width / 2.0 / count.max(1) as f64);
        Scale { per_byte: (width - least * count as f64).max(1.0) / size.max(1) as f64, least }
    }

    /// The start and the end of partition `i`.
    fn of(&self, i: usize, p: &Place) -> (f64, f64) {
        (p.offset as f64 * self.per_byte + self.least * i as f64, p.end() as f64 * self.per_byte + self.least * (i + 1) as f64)
    }

    fn bytes(&self, pixels: f64) -> f64 {
        pixels / self.per_byte
    }
}

fn volume<'a>(d: &'a Disk, path: &str) -> Option<&'a Volume> {
    d.volumes().find(|v| v.path == path)
}

/// From where to where partition `i` can be: up to its neighbours.
pub fn room(d: &Disk, all: &[Place], i: usize) -> (u64, u64) {
    let (first, last) = d.span();
    let lo = if i == 0 { first } else { all[i - 1].end().div_ceil(MIB) * MIB };
    let hi = all.get(i + 1).map_or(last, |n| n.offset / MIB * MIB);
    (lo, hi)
}

/// Partition `i` of `all`, that was at `was` when it was taken, after its grip
/// went `by` bytes. `near`: how close to something it goes against it.
pub fn dragged(d: &Disk, all: &[Place], i: usize, was: &Place, grip: Grip, by: f64, near: f64) -> Option<Place> {
    let v = volume(d, &was.path)?;
    let edit = v.edit()?;
    let (lo, hi) = room(d, all, i);
    let near = near.max(MIN_FREE as f64);
    // against a neighbour, or as it is on the disk; else on a whole MiB
    let snap = |to: f64, places: &[u64]| {
        let best = places.iter().copied().min_by(|a, b| (*a as f64 - to).abs().total_cmp(&(*b as f64 - to).abs()));
        best.filter(|b| (*b as f64 - to).abs() < near).unwrap_or((to.max(0.0) / MIB as f64).round() as u64 * MIB)
    };
    let whole = |size: u64| if size == v.size { size } else { size / MIB * MIB };
    let mut p = was.clone();
    match grip {
        Grip::All | Grip::Start if !edit.moves => return None,
        Grip::All => {
            let most = (hi.checked_sub(p.size)? / MIB * MIB).max(lo.min(v.offset));
            p.offset = snap(was.offset as f64 + by, &[lo, most, v.offset]).clamp(lo.min(most), most);
        }
        Grip::Start | Grip::End if edit.min == edit.max => return None,
        Grip::Start => {
            let end = was.end();
            p.offset = snap(was.offset as f64 + by, &[lo, v.offset]).min(end.checked_sub(edit.min)? / MIB * MIB).max(lo.min(v.offset));
            p.size = end - p.offset;
        }
        Grip::End => {
            let end = snap(was.end() as f64 + by, &[hi, v.offset + v.size]).clamp(was.offset, hi.max(was.end()));
            p.size = whole((end - was.offset).max(edit.min));
        }
    }
    // so little is not worth it, and only slow
    if p.offset != v.offset && p.offset.abs_diff(v.offset) < MIN_FREE {
        return Some(was.clone());
    }
    Some(p)
}

type Change = Box<dyn Fn()>;
type Click = Box<dyn Fn(&str)>;

struct Drag {
    i: usize,
    grip: Grip,
    was: Place,
    all: Vec<Place>,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PartMap {
        pub disk: RefCell<Option<Disk>>,
        /// where they are, or should be
        pub places: RefCell<Vec<Place>>,
        pub(super) drag: RefCell<Option<Drag>>,
        /// the one below the pointer
        pub hover: Cell<Option<usize>>,
        pub locked: Cell<bool>,
        pub changed: RefCell<Option<Change>>,
        pub clicked: RefCell<Option<Click>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PartMap {
        const NAME: &'static str = "SplashPartMap";
        type Type = super::PartMap;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("partmap");
            klass.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for PartMap {}

    impl WidgetImpl for PartMap {
        fn measure(&self, orientation: gtk::Orientation, _for: i32) -> (i32, i32, i32, i32) {
            match orientation {
                gtk::Orientation::Horizontal => (120, 400, -1, -1),
                _ => (HEIGHT, HEIGHT, -1, -1),
            }
        }

        fn snapshot(&self, s: &gtk::Snapshot) {
            self.obj().draw(s);
        }
    }
}

glib::wrapper! {
    pub struct PartMap(ObjectSubclass<imp::PartMap>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PartMap {
    /// `locked`: only to look at.
    pub fn new(disk: &Disk, locked: bool) -> PartMap {
        let m: PartMap = glib::Object::builder().property("hexpand", true).build();
        let i = m.imp();
        i.places.replace(all_places(disk));
        i.disk.replace(Some(disk.clone()));
        i.locked.set(locked);
        let text: Vec<String> = disk.volumes().filter(|v| !v.container).map(|v| format!("{}, {}", v.title(), v.about())).collect();
        m.update_property(&[gtk::accessible::Property::Label(&text.join("; "))]);
        m.listen();
        m
    }

    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.imp().changed.replace(Some(Box::new(f)));
    }

    /// A partition was clicked: its object.
    pub fn connect_clicked(&self, f: impl Fn(&str) + 'static) {
        self.imp().clicked.replace(Some(Box::new(f)));
    }

    /// The ones that should be elsewhere or have another size.
    pub fn wanted(&self) -> Vec<Place> {
        let d = self.imp().disk.borrow();
        let now = d.as_ref().map(all_places).unwrap_or_default();
        self.imp().places.borrow().iter().filter(|p| !now.contains(p)).cloned().collect()
    }

    /// Those places, or how it is when they do not fit any more.
    pub fn set_wanted(&self, wanted: &[Place]) {
        let i = self.imp();
        let Some(d) = i.disk.borrow().clone() else { return };
        let mut all = all_places(&d);
        if wanted.is_empty() || d.arrange(wanted).is_ok() {
            for p in all.iter_mut() {
                if let Some(w) = wanted.iter().find(|w| w.path == p.path) {
                    *p = w.clone();
                }
            }
        }
        self.put(all);
    }

    fn put(&self, all: Vec<Place>) {
        if *self.imp().places.borrow() == all {
            return;
        }
        self.imp().places.replace(all);
        self.queue_draw();
        if let Some(f) = &*self.imp().changed.borrow() {
            f();
        }
    }

    fn scale(&self) -> Scale {
        let i = self.imp();
        let size = i.disk.borrow().as_ref().map_or(1, |d| d.size);
        Scale::new(f64::from(self.width()), size, i.places.borrow().len())
    }

    /// What is at `x`: the partition, and what of it.
    pub fn grip_at(&self, x: f64) -> Option<(usize, Option<Grip>)> {
        let (i, scale) = (self.imp(), self.scale());
        let all = i.places.borrow();
        let (n, from, to) = all.iter().enumerate().map(|(n, p)| (n, scale.of(n, p))).find(|(_, (a, b))| (*a..*b).contains(&x)).map(|(n, (a, b))| (n, a, b))?;
        let d = i.disk.borrow();
        let Some(edit) = d.as_ref().filter(|_| !i.locked.get()).and_then(|d| volume(d, &all[n].path)).and_then(Volume::edit) else { return Some((n, None)) };
        let edge = EDGE.min((to - from) / 4.0);
        let resizes = edit.min != edit.max;
        Some((n, match () {
            _ if resizes && to - x <= edge => Some(Grip::End),
            _ if resizes && edit.moves && x - from <= edge => Some(Grip::Start),
            _ if edit.moves => Some(Grip::All),
            _ => None,
        }))
    }

    pub fn begin(&self, x: f64) -> bool {
        let Some((i, Some(grip))) = self.grip_at(x) else { return false };
        let all = self.imp().places.borrow().clone();
        self.imp().drag.replace(Some(Drag { i, grip, was: all[i].clone(), all }));
        true
    }

    /// `dx` pixels from where it began.
    pub fn update(&self, dx: f64) {
        let imp = self.imp();
        let scale = self.scale();
        let new = {
            let (d, drag) = (imp.disk.borrow(), imp.drag.borrow());
            let (Some(d), Some(g)) = (d.as_ref(), drag.as_ref()) else { return };
            dragged(d, &g.all, g.i, &g.was, g.grip, scale.bytes(dx), scale.bytes(NEAR)).map(|p| {
                let mut all = g.all.clone();
                all[g.i] = p;
                all
            })
        };
        if let Some(all) = new {
            self.put(all);
        }
    }

    pub fn end(&self) {
        self.imp().drag.replace(None);
        self.queue_draw();
    }

    /// The middle and the edges of a partition on the map, for the tests.
    pub fn spot(&self, path: &str) -> Option<(f64, f64)> {
        let all = self.imp().places.borrow();
        let i = all.iter().position(|p| p.path == path)?;
        Some(self.scale().of(i, &all[i]))
    }

    fn listen(&self) {
        let motion = gtk::EventControllerMotion::new();
        let m = self.downgrade();
        motion.connect_motion(move |_, x, _| {
            let Some(m) = m.upgrade().filter(|m| m.imp().drag.borrow().is_none()) else { return };
            let at = m.grip_at(x);
            m.set_cursor_from_name(match at {
                Some((_, Some(Grip::All))) => Some("grab"),
                Some((_, Some(_))) => Some("col-resize"),
                _ => None,
            });
            let tip = m.tip(x);
            if m.tooltip_text().as_deref() != tip.as_deref() {
                m.set_tooltip_text(tip.as_deref());
            }
            if m.imp().hover.replace(at.map(|a| a.0)) != at.map(|a| a.0) {
                m.queue_draw();
            }
        });
        let m = self.downgrade();
        motion.connect_leave(move |_| {
            let Some(m) = m.upgrade() else { return };
            m.imp().hover.set(None);
            m.queue_draw();
        });
        self.add_controller(motion);

        let drag = gtk::GestureDrag::new();
        let m = self.downgrade();
        drag.connect_drag_begin(move |g, x, _| {
            let Some(m) = m.upgrade() else { return };
            if m.begin(x) {
                // (else the page scrolls with it on a touch screen)
                g.set_state(gtk::EventSequenceState::Claimed);
                let all = m.imp().drag.borrow().as_ref().is_some_and(|d| d.grip == Grip::All);
                m.set_cursor_from_name(Some(if all { "grabbing" } else { "col-resize" }));
            }
        });
        let m = self.downgrade();
        drag.connect_drag_update(move |_, dx, _| {
            if let Some(m) = m.upgrade() {
                m.update(dx);
            }
        });
        let m = self.downgrade();
        drag.connect_drag_end(move |g, dx, _| {
            let Some(m) = m.upgrade() else { return };
            m.end();
            m.set_cursor_from_name(None);
            // it was only a click
            let path = g.start_point().filter(|_| dx.abs() < 3.0).and_then(|(x, _)| m.grip_at(x)).map(|(i, _)| m.imp().places.borrow()[i].path.clone());
            if let (Some(path), Some(f)) = (path, &*m.imp().clicked.borrow()) {
                f(&path);
            };
        });
        self.add_controller(drag);
    }

    fn tip(&self, x: f64) -> Option<String> {
        let (i, scale) = (self.imp(), self.scale());
        let (all, d) = (i.places.borrow(), i.disk.borrow());
        let d = d.as_ref()?;
        if let Some((n, _)) = self.grip_at(x) {
            let v = volume(d, &all[n].path)?;
            let lock = v.locked.filter(|_| v.edit().is_none()).map_or(String::new(), |l| format!("\nProtected. {l}"));
            return Some(format!("{}\n{}{lock}", v.title(), v.about()));
        }
        let before = all.iter().enumerate().rev().find(|(n, p)| scale.of(*n, p).1 <= x).map_or(0, |(_, p)| p.end());
        let after = all.iter().enumerate().find(|(n, p)| scale.of(*n, p).0 >= x).map_or(d.size, |(_, p)| p.offset);
        Some(format!("Free space\n{}", disks::size(after.saturating_sub(before))))
    }

    fn draw(&self, s: &gtk::Snapshot) {
        let i = self.imp();
        let (d, all) = (i.disk.borrow(), i.places.borrow());
        let Some(d) = d.as_ref() else { return };
        let (scale, height) = (self.scale(), self.height() as f32);
        let ink = self.color();
        let faint = |c: &gdk::RGBA, a: f32| gdk::RGBA::new(c.red(), c.green(), c.blue(), a);
        let block = |from: f64, to: f64| {
            let r = graphene::Rect::new(from as f32 + 1.0, 0.0, ((to - from) as f32 - 2.0).max(1.0), height);
            gsk::RoundedRect::from_rect(r, 7.0f32.min(r.width() / 2.0))
        };
        let text = |lines: &[(String, bool)], from: f64, to: f64| {
            let wide = to - from - 20.0;
            if wide < 34.0 {
                return;
            }
            let layouts: Vec<pango::Layout> = lines.iter().map(|(t, strong)| {
                let l = self.create_pango_layout(Some(t));
                let a = pango::AttrList::new();
                a.insert(pango::AttrFloat::new_scale(if *strong { 0.95 } else { 0.82 }));
                a.insert(pango::AttrInt::new_weight(if *strong { pango::Weight::Bold } else { pango::Weight::Normal }));
                l.set_attributes(Some(&a));
                l.set_width((wide * f64::from(pango::SCALE)) as i32);
                l.set_ellipsize(pango::EllipsizeMode::End);
                l
            }).collect();
            let tall: i32 = layouts.iter().map(|l| l.pixel_size().1).sum();
            let mut y = (height - tall as f32) / 2.0;
            for l in layouts {
                s.save();
                s.translate(&graphene::Point::new(from as f32 + 11.0, y));
                s.append_layout(&l, &ink);
                s.restore();
                y += l.pixel_size().1 as f32;
            }
        };

        // the room between them
        let mut gaps = vec![];
        let (mut at, mut x) = (0, 0.0);
        for (n, p) in all.iter().enumerate() {
            let (from, to) = scale.of(n, p);
            gaps.push((x, from, p.offset.saturating_sub(at)));
            (at, x) = (p.end(), to);
        }
        gaps.push((x, f64::from(self.width()), d.size.saturating_sub(at)));
        for (from, to, size) in gaps.into_iter().filter(|g| g.2 >= MIN_FREE && g.1 - g.0 > 3.0) {
            let b = block(from, to);
            s.append_color(&faint(&ink, 0.04), b.bounds());
            s.append_border(&b, &[1.0; 4], &[faint(&ink, 0.25); 4]);
            text(&[("Free space".into(), false), (disks::size(size), false)], from, to);
        }

        let dragged = i.drag.borrow().as_ref().map(|g| g.i);
        for (n, p) in all.iter().enumerate() {
            let Some(v) = volume(d, &p.path) else { continue };
            let (from, to) = scale.of(n, p);
            let (b, c) = (block(from, to), colour(n));
            let r = *b.bounds();
            s.push_rounded_clip(&b);
            s.append_color(&faint(&c, 0.18), &r);
            if let Some(used) = v.used {
                let share = (used as f64 / p.size.max(1) as f64).clamp(0.0, 1.0) as f32;
                s.append_color(&faint(&c, 0.5), &graphene::Rect::new(r.x(), r.y(), (r.width() * share).max(2.0), r.height()));
            }
            s.pop();
            let active = dragged == Some(n) || (dragged.is_none() && i.hover.get() == Some(n));
            let moved = p.offset != v.offset || p.size != v.size;
            s.append_border(&b, &[if active || moved { 2.5 } else { 1.5 }; 4], &[c; 4]);
            let room = match v.used {
                Some(u) => format!("{} of {} used", disks::size(u), disks::size(p.size)),
                None => disks::size(p.size),
            };
            let lock = v.edit().is_none().then_some("Protected").or(v.mounts.is_empty().then_some("Not mounted").filter(|_| v.filesystem));
            let mut lines = vec![(v.title(), true), (room, false)];
            lines.extend(lock.map(|l| (l.to_string(), false)));
            text(&lines, from, to);
            // what can be taken
            let edit = v.edit().filter(|_| active && !i.locked.get());
            if let Some(e) = edit.filter(|e| e.min != e.max && to - from > 20.0) {
                for x in [e.moves.then_some(from + 5.0), Some(to - 5.0)].into_iter().flatten() {
                    let bar = gsk::RoundedRect::from_rect(graphene::Rect::new(x as f32 - 1.5, height / 2.0 - 12.0, 3.0, 24.0), 1.5);
                    s.push_rounded_clip(&bar);
                    s.append_color(&ink, bar.bounds());
                    s.pop();
                }
            }
        }
    }
}

/// (a file system all over a disk is one place)
fn all_places(d: &Disk) -> Vec<Place> {
    let parts = d.places();
    if !parts.is_empty() {
        return parts;
    }
    d.volumes().map(|v| Place { path: v.path.clone(), offset: 0, size: d.size }).collect()
}

/// A square in the colour of the map, for a row about the same partition.
pub fn swatch(i: usize) -> gtk::DrawingArea {
    let a = gtk::DrawingArea::builder().content_width(14).content_height(14).valign(gtk::Align::Center).accessible_role(gtk::AccessibleRole::Presentation).build();
    a.set_draw_func(move |_, cr, w, h| {
        let c = colour(i);
        cr.set_source_rgb(c.red().into(), c.green().into(), c.blue().into());
        cr.arc(f64::from(w) / 2.0, f64::from(h) / 2.0, f64::from(w.min(h)) / 2.0, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    });
    a
}
