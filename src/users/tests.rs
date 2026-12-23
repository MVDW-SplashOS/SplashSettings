use super::*;
use crate::sys::{FakeSys, Out};

const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\ngreeter:x:997:995:Login:/var/lib/greeter:/usr/sbin/nologin\nsplash:x:1000:1000:SplashOS User,,:/home/splash:/bin/bash\nzoe:x:1001:1001::/home/zoe:/bin/bash\n";
const GROUP: &str = "root:x:0:\nwheel:x:97:splash\nvideo:x:12:splash,zoe\naudio:x:11:splash\nsplash:x:1000:\nzoe:x:1001:\n";
const GREETD: &str = "[terminal]\nvt = 1\n\n[default_session]\ncommand = \"cage\"\nuser = \"greeter\"\n";

struct T(PathBuf, FakeSys);

impl T {
    fn new(name: &str) -> T {
        let d = std::env::temp_dir().join(format!("splash-users-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for p in ["etc/greetd", "var/lib/splashos", "var/home/splash", "run"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        let t = T(d, FakeSys::new());
        t.write("etc/passwd", PASSWD);
        t.write("etc/group", GROUP);
        t.write("etc/shadow", "splash:$y$one:1::::::\nzoe:$y$two:1::::::\n");
        t.write("etc/greetd/config.toml", GREETD);
        t
    }
    fn write(&self, f: &str, text: &str) {
        std::fs::write(self.0.join(f), text).unwrap();
    }
    fn read(&self, f: &str) -> String {
        std::fs::read_to_string(self.0.join(f)).unwrap()
    }
    fn users(&self) -> Users<'_> {
        Users::new(&self.1, &self.0)
    }
    fn saved(&self) -> Value {
        serde_json::from_str(&self.read("var/lib/splashos/users/users.json")).unwrap()
    }
    fn go(&self, args: &[&str], input: &str) -> (i32, String) {
        let mut err = vec![];
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let code = run(&self.users(), &args, &mut input.as_bytes(), &mut err);
        (code, String::from_utf8(err).unwrap())
    }
}

impl Drop for T {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn regular_users() {
    let all = list(PASSWD, GROUP);
    assert_eq!(all, [User { name: "splash".into(), full: "SplashOS User".into(), uid: 1000, admin: true }, User { name: "zoe".into(), full: "".into(), uid: 1001, admin: false }]);
    assert_eq!((all[0].label(), all[1].label()), ("SplashOS User", "zoe"));
    assert!(members("wheels:x:1:a\n", "wheel").is_empty());
}

#[test]
fn greetd_configuration() {
    assert_eq!(autologin(GREETD), None, "the greeter is not an automatic login");
    let on = with_autologin(GREETD, Some("zoe"));
    assert_eq!(autologin(&on).as_deref(), Some("zoe"));
    assert!(on.starts_with(GREETD));
    // another one, twice, off again
    let other = with_autologin(&with_autologin(&on, Some("splash")), Some("splash"));
    assert_eq!((autologin(&other).as_deref(), other.matches("initial_session").count()), (Some("splash"), 1));
    assert_eq!(with_autologin(&other, None), GREETD);
    // in the middle of the file
    let mid = "[initial_session]\nuser = \"a\"\n[default_session]\nuser = \"greeter\"\n";
    assert_eq!((autologin(mid).as_deref(), with_autologin(mid, None).as_str()), (Some("a"), "[default_session]\nuser = \"greeter\"\n"));
}

#[test]
fn names_and_passwords() {
    for good in ["max", "a", "zoe-2", "a_b"] {
        assert_eq!(name_problem(good), None, "{good}");
    }
    for bad in ["", "Max", "2max", "-r", "--off", "a b", "a:b", "../x", "é", &"a".repeat(33)] {
        assert!(name_problem(bad).is_some(), "{bad}");
    }
    assert!(full_problem("Zoë de Wolf").is_none() && full_problem("a:b").is_some() && full_problem("a\nroot").is_some());
    assert!(password_problem("max", "12345678").is_none());
    for bad in ["", "1234567", "with\nnewline", "maximilian"] {
        assert!(password_problem("maximilian", bad).is_some(), "{bad}");
    }
    assert_eq!((suggest("Zoë de Wolf").as_str(), suggest("2Max X").as_str(), suggest("").as_str()), ("zo", "max", ""));
}

#[test]
fn adding() {
    let t = T::new("add");
    assert_eq!(t.go(&["add", "max", "Max W", "--admin"], "password1\n"), (0, String::new()));
    assert!(t.1.ran("groupadd -g 1002 max"));
    // (render is not in this image)
    assert!(t.1.ran("useradd -m -u 1002 -g max -G video,audio,wheel -d /home/max -s /bin/bash -c Max W max"));
    assert_eq!(t.1.inputs.borrow().as_slice(), ["max:password1\n"]);
    assert!(t.1.calls.borrow().iter().all(|c| !c.contains("password1")), "not in the process list");
    use std::os::unix::fs::PermissionsExt;
    let mode = |f: &str| std::fs::metadata(t.0.join(f)).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode("var/lib/splashos/users"), mode("var/lib/splashos/users/users.json")), (0o700, 0o600));
    assert_eq!(t.saved()["users"][0], json!({"name": "splash", "full": "SplashOS User", "uid": 1000, "groups": ["wheel", "video", "audio"], "hash": "$y$one"}));

    for (args, word) in [(["add", "zoe", "Z"], "in use"), (["add", "wheel", "Z"], "in use"), (["add", "root", "Z"], "in use"), (["add", "-r", "Z"], "login name"), (["add", "new", "a:b"], "character")] {
        let (code, e) = t.go(&args, "password1");
        assert!(code == 1 && e.contains(word), "{args:?}: {e}");
    }
    assert!(t.go(&["add", "new", "N"], "short").1.contains("8 characters"));
    // no password: no account
    t.1.first("chpasswd", Out::fail("no"));
    assert_eq!(t.go(&["add", "new", "N"], "password1").0, 1);
    assert!(t.1.ran("userdel new"));
}

#[test]
fn kept_files() {
    let t = T::new("kept");
    // whoever runs the tests owns it
    let me = std::fs::metadata(&t.0).unwrap().uid();
    std::fs::create_dir_all(t.0.join("var/home/old")).unwrap();
    let (code, e) = t.go(&["add", "old", "Old"], "password1");
    if (1000..60000).contains(&me) && ![1000, 1001].contains(&me) {
        assert_eq!(code, 0);
        assert!(t.1.ran(&format!("useradd -M -u {me}")));
    } else {
        // the number is somebody's: not their files
        assert!(code == 1 && e.contains("/home/old"), "{e}");
    }
}

#[test]
fn changing() {
    let t = T::new("change");
    assert_eq!(t.go(&["password", "zoe"], "a new one").0, 0);
    assert_eq!(t.1.inputs.borrow().as_slice(), ["zoe:a new one\n"]);
    assert_eq!(t.go(&["admin", "zoe", "on"], "").0, 0);
    assert!(t.1.ran("gpasswd -a zoe wheel"));
    // the only administrator stays
    assert!(t.go(&["admin", "splash", "off"], "").1.contains("only administrator"));
    assert!(t.go(&["remove", "splash"], "").1.contains("only administrator"));
    for args in [&["password", "root"][..], &["admin", "greeter", "on"], &["remove", "root"], &["autologin", "root"], &["autologin", "nobody"]] {
        assert!(t.go(args, "password1").1.contains("no account"), "{args:?}");
    }
    assert_eq!(t.go(&["autologin", "zoe"], "").0, 0);
    assert_eq!((autologin(&t.read("etc/greetd/config.toml")).as_deref(), &t.saved()["autologin"]), (Some("zoe"), &json!("zoe")));
    // not while they are logged in
    t.1.once("loginctl show-user zoe", Out::ok("active\n"));
    assert!(t.go(&["remove", "zoe"], "").1.contains("logged in") && !t.1.ran("userdel"));
    t.1.on("loginctl show-user zoe", Out::fail("not logged in"));
    assert_eq!(t.go(&["remove", "zoe", "--delete-files"], "").0, 0);
    assert!(t.1.ran("userdel -r zoe"));
    assert_eq!(t.read("etc/greetd/config.toml"), GREETD);
    for bad in [&[][..], &["x"], &["admin", "zoe"], &["admin", "zoe", "maybe"], &["remove"]] {
        assert_eq!(t.go(bad, "").0, 2, "{bad:?}");
    }
}

#[test]
fn boot() {
    let t = T::new("boot");
    // nothing was ever changed
    assert_eq!(t.go(&["apply"], "").0, 0);
    assert!(t.1.calls.borrow().is_empty());
    std::fs::create_dir_all(t.0.join("var/lib/splashos/users")).unwrap();
    let save = |v: Value| t.write("var/lib/splashos/users/users.json", &v.to_string());
    save(json!({"version": 1, "autologin": "splash", "users": [
        {"name": "splash", "full": "Me", "uid": 1000, "groups": ["wheel", "gone"], "hash": "$y$new"},
        {"name": "max", "full": "Max W", "uid": 1005, "groups": ["video"], "hash": "$y$max"}]}));
    std::fs::create_dir_all(t.0.join("var/home/max")).unwrap();
    assert_eq!(t.go(&["apply"], ""), (0, String::new()));
    assert!(t.1.ran("usermod -c Me -G wheel splash"));
    assert!(t.1.ran("groupadd -g 1005 max") && t.1.ran("useradd -M -u 1005 -g max -G video -d /home/max"));
    assert_eq!(t.1.inputs.borrow().as_slice(), ["splash:$y$new\n", "max:$y$max\n"]);
    assert!(t.1.ran("chpasswd -e") && t.1.ran("userdel zoe") && !t.1.ran("userdel splash"));
    assert_eq!(autologin(&t.read("etc/greetd/config.toml")).as_deref(), Some("splash"));

    // damaged: the image's accounts stay, so somebody can log in
    t.1.calls.borrow_mut().clear();
    for bad in [json!({}), json!({"users": []}), json!({"users": [{"name": "root", "uid": 0, "hash": "x"}]}), json!({"users": [{"name": "a:b", "uid": 1003, "hash": "x"}]}), json!({"users": [{"name": "ab", "uid": 1003, "hash": "x\nroot:y"}]})] {
        save(bad);
        assert_eq!(t.go(&["apply"], "").0, 1);
    }
    t.write("var/lib/splashos/users/users.json", "{");
    assert_eq!(t.go(&["apply"], "").0, 1);
    assert!(t.1.calls.borrow().is_empty(), "{:?}", t.1.calls.borrow());
}

#[test]
fn not_asked() {
    use std::os::unix::fs::PermissionsExt;
    let t = T::new("ask");
    let there = |f: &str| t.0.join(f).exists();
    let flag = NOT_ASKED.trim_start_matches('/');
    // nowhere to put the rule: nothing says it worked
    assert!(t.go(&["ask", "off"], "").1.contains("password") && !there(flag));

    std::fs::create_dir_all(t.0.join("etc/polkit-1/rules.d")).unwrap();
    assert_eq!(t.go(&["ask", "off"], ""), (0, String::new()));
    // sudo is not in the image: nothing for it
    assert!(there(flag) && t.read(POLKIT).contains("wheel") && !there("etc/sudoers.d"));

    // the next start has the image's /etc, here with sudo
    std::fs::remove_file(t.0.join(POLKIT)).unwrap();
    std::fs::create_dir_all(t.0.join("etc/sudoers.d")).unwrap();
    assert_eq!(t.go(&["apply"], "").0, 0);
    assert!(there(POLKIT) && t.read(SUDO).ends_with("%wheel ALL=(ALL:ALL) NOPASSWD: ALL\n"));
    let mode = |f: &str| std::fs::metadata(t.0.join(f)).unwrap().permissions().mode() & 0o777;
    // (polkitd is not root, and Settings neither)
    assert_eq!((mode(POLKIT), mode(SUDO), mode(flag)), (0o644, 0o440, 0o644));

    // also with damaged accounts, which are still reported
    std::fs::remove_file(t.0.join(POLKIT)).unwrap();
    std::fs::create_dir_all(t.0.join("var/lib/splashos/users")).unwrap();
    t.write("var/lib/splashos/users/users.json", "{");
    assert_eq!(t.go(&["apply"], "").0, 1);
    assert!(there(POLKIT));
    std::fs::remove_file(t.0.join("var/lib/splashos/users/users.json")).unwrap();

    // asked again, twice is fine, and the next start writes nothing
    for _ in 0..2 {
        assert_eq!(t.go(&["ask", "on"], "").0, 0);
        assert!(!there(POLKIT) && !there(SUDO) && !there(flag));
    }
    assert_eq!(t.go(&["apply"], "").0, 0);
    assert!(!there(POLKIT));
    assert_eq!((t.go(&["ask"], "").0, t.go(&["ask", "maybe"], "").0), (2, 2));
}
