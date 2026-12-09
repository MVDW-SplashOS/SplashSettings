//! splash-update - the root helper of SplashOS Settings' updater (see
//! src/helper.rs). Run through pkexec.

use splash_settings::helper::{run, Helper, MOUNT_DIR, STORE};
use splash_settings::sys::RealSys;
use std::path::Path;

fn main() {
    let sys = RealSys::default();
    let mut h = Helper::new(&sys, Path::new(STORE), Path::new(MOUNT_DIR));
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&mut h, &args, &mut std::io::stdout()));
}
