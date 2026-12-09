//! splash-settings - SplashOS Settings (see src/gui.rs).

use splash_settings::gui::{self, real_spawn, Config};
use splash_settings::sys::RealSys;
use std::rc::Rc;

fn main() -> gtk::glib::ExitCode {
    gui::run(|| Config::from_env(Rc::new(RealSys::default()), real_spawn()))
}
