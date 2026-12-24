//! splash-drivers - the root helper for drivers that are not part of SplashOS
//! (see src/extra.rs). Run through pkexec, by systemd and by modprobe.

use splash_settings::extra::{run, Extras};
use splash_settings::sys::RealSys;
use std::path::Path;

fn main() {
    // compiling takes a while
    let sys = RealSys::patient();
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&Extras::new(&sys, Path::new("/")), &args, &mut std::io::stderr()));
}
