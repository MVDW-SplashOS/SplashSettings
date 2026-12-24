//! splash-accounts - hands out the accounts of Settings → Accounts over
//! D-Bus (see src/accounts.rs). D-Bus starts it when an app asks.
//! With --sync it makes this computer the same as the SplashOS account
//! (src/cloud.rs), and stops. With --wait it starts that when an app is sent
//! to this computer.

fn main() -> gtk::glib::ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("--sync") => splash_settings::cloud::run(),
        Some("--wait") => splash_settings::cloud::run_wait(),
        _ => splash_settings::accounts::run(),
    }
}
