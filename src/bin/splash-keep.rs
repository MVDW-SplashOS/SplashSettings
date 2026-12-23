//! splash-keep - system settings that survive a restart (see src/keep.rs).

use splash_settings::keep::{run, Keep};
use splash_settings::sys::RealSys;
use std::path::Path;

fn main() {
    let sys = RealSys::patient();
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&Keep::new(&sys, Path::new("/")), &args));
}
