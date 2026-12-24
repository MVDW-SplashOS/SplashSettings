//! splash-accounts - hands out the accounts of Settings → Accounts over
//! D-Bus (see src/accounts.rs). D-Bus starts it when an app asks.
//! With --sync it makes this computer the same as the SplashOS account
//! (src/cloud.rs), and stops.

fn main() -> gtk::glib::ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--sync") {
        return splash_settings::cloud::run();
    }
    splash_settings::accounts::run()
}
