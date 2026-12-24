//! Two computers with one SplashOS account, on a real SplashCloud:
//!   SPLASH_CLOUD=http://127.0.0.1:8080 cargo test --test cloud
//! (with SIGN_UP=open; without the variable there is nothing to do)

use gtk::gio::prelude::*;
use gtk::{gio, glib};
use serde_json::json;
use splash_account::sync::There;
use splash_account::{Me, Session, Wrong};
use splash_settings::cloud::{once, wait, Cloud, Part};
use splash_settings::sys::{FakeSys, Out};
use std::cell::RefCell;

const SESSION: &str = "#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tLOGIN_INFO\tme\n";
const LIST: &str = "flatpak list --app --columns=application,name";

struct Computer {
    sys: FakeSys,
    cloud: Cloud,
    said: RefCell<Vec<String>>,
}

impl Computer {
    fn new(dir: &std::path::Path, name: &str, server: &str) -> Computer {
        let sys = FakeSys::new();
        sys.set_env("HOME", &dir.join(name).to_string_lossy());
        sys.set_env("SPLASH_ACCOUNT_SERVER", server);
        sys.on(LIST, Out::ok("org.example.One\tOne\n"));
        let cloud = Cloud::new(&sys);
        Computer { sys, cloud, said: RefCell::default() }
    }

    async fn sync(&self) -> Result<(), Wrong> {
        once(&self.cloud, &self.sys, &|t, b| self.said.borrow_mut().push(format!("{t}: {b}"))).await
    }

    fn google(&self) -> Option<String> {
        std::fs::read_to_string(self.cloud.store.session()).ok()
    }
}

#[test]
fn two_computers() {
    let Ok(server) = std::env::var("SPLASH_CLOUD") else { return };
    std::env::set_var("GSETTINGS_BACKEND", "memory");
    let dir = std::env::temp_dir().join(format!("splash-cloud-{}", std::process::id()));
    let c = glib::MainContext::new();
    c.with_thread_default(|| c.block_on(async {
        let (a, b) = (Computer::new(&dir, "a", &server), Computer::new(&dir, "b", &server));
        // nobody is signed in
        a.sync().await.unwrap();
        assert!(a.cloud.last().is_none());

        let email = format!("two-{}@example.org", glib::real_time());
        let me = |name: &str| Me { name: name.into(), browser: false };
        let sa = Session::create(&server, &email, "Ann", "a long password", &me("Laptop")).await.unwrap().0;
        a.cloud.keep(Some(&sa)).unwrap();
        let mode = { use std::os::unix::fs::PermissionsExt; std::fs::metadata(a.cloud.session_file()).unwrap().permissions().mode() & 0o777 };
        assert_eq!(mode, 0o600);
        std::fs::write(a.cloud.store.session(), SESSION).unwrap();
        a.sync().await.unwrap();
        assert!(a.cloud.last().is_some());

        // a second computer: the Google account is there without signing in to it
        let sb = Session::sign_in(&server, &email, "a long password", &me("Desktop")).await.unwrap();
        b.cloud.keep(Some(&sb)).unwrap();
        b.sync().await.unwrap();
        assert_eq!(b.google().as_deref(), Some(SESSION));
        // renewed there; what is no session is not passed on
        let newer = SESSION.replace("\tme", "\tnewer");
        std::fs::write(b.cloud.store.session(), &newer).unwrap();
        b.sync().await.unwrap();
        a.sync().await.unwrap();
        assert_eq!(a.google(), Some(newer.clone()));
        // not while it is switched off
        a.cloud.set_syncs(Part::Linked, false).unwrap();
        std::fs::remove_file(a.cloud.store.session()).unwrap();
        a.sync().await.unwrap();
        b.sync().await.unwrap();
        assert_eq!(b.google(), Some(newer));
        // signed out on one: on both
        a.cloud.set_syncs(Part::Linked, true).unwrap();
        a.sync().await.unwrap();
        b.sync().await.unwrap();
        assert_eq!(b.google(), None);

        // a setting from elsewhere, and one that makes no sense
        const FACE: &str = "org.gnome.desktop.interface";
        let look = gio::Settings::new(FACE);
        for (key, value) in [("color-scheme", "'prefer-dark'"), ("clock-format", "'13h'")] {
            sb.put(&format!("setting/{FACE}/{key}"), 0, Some(&json!(value))).await.unwrap();
        }
        a.sync().await.unwrap();
        assert_eq!(look.string("color-scheme"), "prefer-dark");
        assert!(look.user_value("clock-format").is_none());
        look.reset("color-scheme");
        a.sync().await.unwrap();
        let names = |items: Vec<splash_account::Item>| items.into_iter().filter_map(|i| i.is).map(|(n, _)| n).filter(|n| n.starts_with("setting/")).collect::<Vec<_>>();
        assert_eq!(names(sb.items(0).await.unwrap().1), [format!("setting/{FACE}/clock-format")]);

        // an app for the laptop, sent from the desktop
        let shelf = sb.shelves().await.unwrap().into_iter().find(|s| s.device.name == "Laptop").unwrap();
        assert_eq!(shelf.apps, [("org.example.One".to_string(), "One".to_string())]);
        for app in ["org.example.Two", "org.example.Gone"] {
            sb.send_app(app, shelf.device.id, "Desktop").await.unwrap();
        }
        a.sys.on("flatpak remotes --columns=name,options", Out::ok("splashos\tsystem\n"));
        a.sys.on("flatpak install --noninteractive -y --system --or-update splashos org.example.Two", Out::ok(""));
        a.sys.on("flatpak install --noninteractive -y --system --or-update splashos org.example.Gone", Out::fail("nothing matches"));
        a.sys.on("flatpak info org.example.Two", Out::ok("\nTwo - The second\n\n  ID: org.example.Two\n"));
        for _ in 0..4 {
            a.sync().await.unwrap();
        }
        let mut said = a.said.take();
        said.sort();
        assert_eq!(said, ["An App Could Not Be Installed: org.example.Gone was sent from Desktop. Try it in the Store.", "Two Is Installed: It was sent from Desktop."]);
        // who sent it sees that it did not work
        let has = |shelf: Vec<splash_account::sync::Shelf>, app: &str| shelf.iter().find(|s| s.device.name == "Laptop").unwrap().has(app);
        assert_eq!(has(sb.shelves().await.unwrap(), "org.example.Gone"), There::Failed);
        assert_eq!(has(sb.shelves().await.unwrap(), "org.example.Two"), There::No);
        // it hears at once that one is sent, and starts the sync; again when that was busy
        const START: &str = "systemctl --user start splash-accounts-sync.service";
        a.sys.on(START, Out::ok(""));
        let mut since = sa.items(0).await.unwrap().0;
        let started = std::time::Instant::now();
        let send = glib::spawn_future_local({ let (sb, id) = (sb.clone(), shelf.device.id); async move {
            glib::timeout_future(std::time::Duration::from_millis(300)).await;
            sb.send_app("org.example.Three", id, "Phone").await.unwrap();
        } });
        assert_eq!(wait(&a.cloud, &a.sys, &mut since).await, Ok(true));
        send.await.unwrap();
        assert!(started.elapsed().as_secs() < 10);
        assert_eq!(a.sys.calls.borrow().iter().filter(|c| *c == START).count(), 2);
        assert_eq!(since, sa.items(0).await.unwrap().0);
        let There::Waiting(s) = has(sb.shelves().await.unwrap(), "org.example.Three") else { panic!("nothing installed it") };
        sb.received(&s).await.unwrap();
        // not from a computer that does not want it
        a.cloud.set_syncs(Part::Apps, false).unwrap();
        assert_eq!(wait(&a.cloud, &a.sys, &mut since).await, Ok(false));
        a.sync().await.unwrap();
        assert!(sb.shelves().await.unwrap().iter().all(|s| s.device.name != "Laptop"));

        // apps are remembered, longer than the computer: a new install gets them back
        a.cloud.set_syncs(Part::Apps, true).unwrap();
        a.sys.first(LIST, Out::ok("org.example.One\tOne\norg.example.Three\tThree\n"));
        a.sync().await.unwrap();
        a.cloud.session().unwrap().sign_out().await.unwrap();
        b.sync().await.unwrap();
        let n = Computer::new(&dir, "new", &server);
        n.sys.first(LIST, Out::ok(""));
        let sn = Session::sign_in(&server, &email, "a long password", &me("New")).await.unwrap();
        n.cloud.keep(Some(&sn)).unwrap();
        n.sync().await.unwrap();
        let m = sn.missing().await.unwrap().unwrap();
        let ids: Vec<&str> = m.apps.iter().map(|a| a.0.as_str()).collect();
        assert_eq!(ids, ["org.example.One", "org.example.Three"]);
        sn.send_apps(&ids, m.device, "").await.unwrap();
        n.sys.on("flatpak remotes --columns=name,options", Out::ok("splashos\tsystem\n"));
        for (id, name) in &m.apps {
            n.sys.on(&format!("flatpak install --noninteractive -y --system --or-update splashos {id}"), Out::ok(""));
            n.sys.on(&format!("flatpak info {id}"), Out::ok(&format!("\n{name} - It\n")));
        }
        n.sync().await.unwrap();
        assert_eq!(n.said.take(), ["Your Apps Are Installed: One, Three"]);
        // removed here: only what no other computer has is forgotten
        n.sys.first(LIST, Out::ok("org.example.One\tOne\norg.example.Three\tThree\n"));
        n.sync().await.unwrap();
        n.sys.first(LIST, Out::ok(""));
        n.sync().await.unwrap();
        let left: Vec<_> = sn.missing().await.unwrap().unwrap().apps.into_iter().map(|a| a.0).collect();
        assert_eq!(left, ["org.example.One"]);
        // the first one was signed out
        a.cloud.keep(None).unwrap();
        a.cloud.keep(Some(&sn)).unwrap();

        sb.delete("a long password").await.unwrap();
        assert_eq!(a.sync().await, Err(Wrong::SignedOut));
        a.cloud.keep(None).unwrap();
        assert!(a.cloud.session().is_none() && a.cloud.last().is_none());
    })).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
