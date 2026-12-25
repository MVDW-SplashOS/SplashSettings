//! splash-disks - the root helper of SplashOS Settings' Storage page (see
//! src/disks/mover.rs). Run through pkexec, and by systemd at boot.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(splash_settings::disks::mover::main(&args));
}
