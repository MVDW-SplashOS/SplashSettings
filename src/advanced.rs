//! The "Advanced Settings" switch below the sidebar. Off (the default) the
//! pages show what everybody understands; on, everything.

use crate::appsettings::{read_values, values_path, write_value, Dirs};
use crate::sys::Sys;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

const APP: &str = "com.splashos.Settings";
const KEY: &str = "advanced";

pub struct Advanced {
    on: Cell<bool>,
    /// where the choice is kept, next to the settings of apps
    path: PathBuf,
    changed: RefCell<Vec<Box<dyn Fn(bool)>>>,
}

impl Advanced {
    pub fn from_sys(sys: &dyn Sys) -> Advanced {
        Advanced::load(&values_path(APP, None, &Dirs::from_sys(sys)))
    }

    pub fn load(path: &Path) -> Advanced {
        let on = read_values(path).get(KEY).and_then(|v| v.as_bool()).unwrap_or(false);
        Advanced { on: Cell::new(on), path: path.into(), changed: RefCell::default() }
    }

    pub fn on(&self) -> bool {
        self.on.get()
    }

    pub fn set(&self, on: bool) {
        if self.on.replace(on) == on {
            return;
        }
        if let Err(e) = write_value(&self.path, KEY, on.into()) {
            eprintln!("splash-settings: the view is not remembered: {e}");
        }
        for f in self.changed.borrow().iter() {
            f(on);
        }
    }

    /// Calls `f` now and when it changes.
    pub fn follow(&self, f: impl Fn(bool) + 'static) {
        f(self.on.get());
        self.changed.borrow_mut().push(Box::new(f));
    }

    /// `widget` is only there in the advanced view.
    pub fn only(&self, widget: &impl gtk::prelude::IsA<gtk::Widget>) {
        use gtk::prelude::*;
        let weak = widget.upcast_ref::<gtk::Widget>().downgrade();
        self.follow(move |on| {
            if let Some(w) = weak.upgrade() {
                w.set_visible(on);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn remembered() {
        let dir = std::env::temp_dir().join(format!("splash-advanced-{}", std::process::id()));
        let path = dir.join("a/b.json");
        let a = Advanced::load(&path);
        assert!(!a.on(), "simple at first");
        let seen: Rc<RefCell<Vec<bool>>> = Rc::default();
        let s = seen.clone();
        a.follow(move |on| s.borrow_mut().push(on));
        a.set(true);
        a.set(true);
        assert_eq!(*seen.borrow(), [false, true]);
        assert!(Advanced::load(&path).on());
        a.set(false);
        assert!(!Advanced::load(&path).on());
        let _ = std::fs::remove_dir_all(dir);
    }
}
