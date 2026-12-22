//! splash-devices - the root helper of SplashOS Settings' Devices page (see
//! src/devices.rs). Run through pkexec, at boot and by udev.

use splash_settings::devices::{run, Devices};
use splash_settings::sys::RealSys;
use std::path::Path;

fn main() {
    let sys = RealSys::default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&Devices::new(&sys, Path::new("/")), &args, &mut std::io::stderr()));
}
