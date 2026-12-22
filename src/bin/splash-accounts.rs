//! splash-accounts - hands out the accounts of Settings → Accounts over
//! D-Bus (see src/accounts.rs). D-Bus starts it when an app asks.

fn main() -> gtk::glib::ExitCode {
    splash_settings::accounts::run()
}
