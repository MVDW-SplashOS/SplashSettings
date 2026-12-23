//! splash-users - the root helper of SplashOS Settings' Accounts page (see
//! src/users.rs). Run through pkexec and at boot.

use splash_settings::sys::RealSys;
use splash_settings::users::{run, Users};
use std::path::Path;

fn main() {
    // (removing somebody's files can take a while)
    let sys = RealSys::patient();
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&Users::new(&sys, Path::new("/")), &args, &mut std::io::stdin().lock(), &mut std::io::stderr()));
}
