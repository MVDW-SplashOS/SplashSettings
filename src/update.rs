//! System updates: what the Updates panel and the `splash-update` root
//! helper share.
//!
//! SplashOS is an image. An update is a whole new root image (a squashfs:
//! the same file the live ISO carries as LiveOS/squashfs.img). The running
//! system cannot replace itself, so an update is *queued* and the Splash
//! Boot Manager installs it at the next power-on, before SplashOS boots
//! (SplashBootManager src/update.rs):
//!
//! 1. Settings downloads the image (as the user, into ~/.cache) or the user
//!    picks one from a file
//! 2. `pkexec splash-update stage --sha256 … FILE` checks it is a SplashOS
//!    image, moves it to persistent storage (the data partition, else the
//!    boot manager partition) and writes the queue file on the boot
//!    manager partition: `splashos/update/pending` ([`Pending`])
//! 3. restart: the boot manager verifies, unpacks, swaps the root, installs
//!    the kernel + boot entries, writes `splashos/update/result`
//!
//! The update server (SplashBuilder's mkupdate.sh publishes it):
//!
//! ```text
//! <server>/<VERSION_ID>/latest.json                        the manifest
//! <server>/<VERSION_ID>/<IMAGE_VERSION>/splashos.sqfs       full image
//! <server>/<VERSION_ID>/<IMAGE_VERSION>/from-<OLD>.patch    patch from each of
//!                                                           the 2 previous images
//! ```
//!
//! VERSION_ID is the distro version (dev-0.0.1), IMAGE_VERSION the image
//! build (20261209.1); both come from os-release. A patch holds only the
//! files that changed (+ a list of removed ones): when the running image is
//! one a patch starts from, only the patch is downloaded.
//!
//! /etc/splashos/update.conf (or /usr/share/splashos/update.conf):
//!
//! ```text
//! server=https://syspkg.splashos.com/update      (the default)
//! channel=https://…/latest.json                  (a manifest URL, overrides server)
//! ```

use crate::osrelease::{newer, os_release};
use crate::sys::Sys;

pub const PENDING: &str = "splashos/update/pending";
pub const RESULT: &str = "splashos/update/result";
pub const CONFIGS: [&str; 2] = ["/etc/splashos/update.conf", "/usr/share/splashos/update.conf"];

/// `key=value` lines; `#` comments and blank lines skipped.
pub fn parse_kv(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

pub fn kv<'a>(pairs: &'a [(String, String)], key: &str) -> &'a str {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).unwrap_or("")
}

pub const SERVER: &str = "https://syspkg.splashos.com/update";

fn config(sys: &dyn Sys, key: &str) -> Option<String> {
    CONFIGS.iter().find_map(|c| {
        let text = sys.read(c)?;
        let v = kv(&parse_kv(&text), key).to_string();
        (!v.is_empty()).then_some(v)
    })
}

/// The manifest URL: `channel=`, else `<server>/<VERSION_ID>/latest.json`
/// (no update channel without a distro version; `server=none` turns
/// updates from a server off).
pub fn channel(sys: &dyn Sys) -> Option<String> {
    if let Some(c) = config(sys, "channel") {
        return Some(c);
    }
    let server = config(sys, "server").unwrap_or_else(|| SERVER.into());
    let distro = running(sys).distro;
    (server != "none" && !distro.is_empty()).then(|| format!("{}/{distro}/latest.json", server.trim_end_matches('/')))
}

/// `url` relative to the manifest at `base` (absolute URLs stay).
pub fn resolve(base: &str, url: &str) -> String {
    if url.contains("://") || base.is_empty() {
        return url.to_string();
    }
    let dir = base.rsplit_once('/').map(|(d, _)| d).unwrap_or(base);
    format!("{dir}/{}", url.trim_start_matches('/'))
}

/// A patch from an older image to the manifest's.
#[derive(Debug, Clone, PartialEq)]
pub struct Patch {
    /// the IMAGE_VERSION it applies to
    pub from: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

/// What the channel offers.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// IMAGE_VERSION of the new image
    pub version: String,
    pub name: String,
    /// the full root image (squashfs)
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub notes: String,
    pub patches: Vec<Patch>,
}

/// What gets downloaded: the full image, or a patch from `from`.
#[derive(Debug, Clone, PartialEq)]
pub struct Download {
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub from: Option<String>,
    pub file: String,
}

impl Manifest {
    /// Parse a manifest fetched from `base` (relative URLs resolve against it).
    pub fn parse(json: &str, base: &str) -> Result<Manifest, String> {
        let v: serde_json::Value = serde_json::from_str(json).map_err(|_| "The update server sent an unreadable answer".to_string())?;
        let s = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
        let size = |v: &serde_json::Value| v.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
        let patches = v
            .get("patches")
            .and_then(|p| p.as_array())
            .map(|a| a.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|p| Patch { from: s(p, "from"), url: resolve(base, &s(p, "url")), sha256: s(p, "sha256").to_ascii_lowercase(), size: size(p) })
            .filter(|p| !p.from.is_empty() && !p.url.is_empty() && is_sha256(&p.sha256))
            .collect();
        let url = s(&v, "url");
        let m = Manifest {
            version: s(&v, "version"),
            name: s(&v, "name"),
            url: if url.is_empty() { url } else { resolve(base, &url) },
            sha256: s(&v, "sha256").to_ascii_lowercase(),
            size: size(&v),
            notes: s(&v, "notes"),
            patches,
        };
        if m.version.is_empty() || m.url.is_empty() || !is_sha256(&m.sha256) {
            return Err("The update server's answer is incomplete".into());
        }
        Ok(m)
    }

    /// The patch from the running image `current` when there is one, else
    /// the full image.
    pub fn download_for(&self, current: &str) -> Download {
        match self.patches.iter().find(|p| p.from == current) {
            Some(p) => Download { url: p.url.clone(), sha256: p.sha256.clone(), size: p.size, from: Some(p.from.clone()), file: patch_name(&self.version) },
            None => Download { url: self.url.clone(), sha256: self.sha256.clone(), size: self.size, from: None, file: image_name(&self.version) },
        }
    }

    pub fn title(&self) -> String {
        if self.name.is_empty() {
            format!("SplashOS {}", self.version)
        } else {
            self.name.clone()
        }
    }

    /// Is this newer than the running `current` version?
    pub fn is_newer_than(&self, current: &str) -> bool {
        newer(&self.version, current)
    }

    /// File name of the download, from the version (safe characters only).
    pub fn file_name(&self) -> String {
        image_name(&self.version)
    }
}

pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn safe(version: &str) -> String {
    version.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect()
}

/// `splashos-<version>.sqfs` with anything but [A-Za-z0-9._-] replaced
pub fn image_name(version: &str) -> String {
    format!("splashos-{}.sqfs", safe(version))
}

/// `splashos-<version>.patch`
pub fn patch_name(version: &str) -> String {
    format!("splashos-{}.patch", safe(version))
}

/// The queue file on the boot manager partition (the format the boot
/// manager reads).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pending {
    pub version: String,
    pub name: String,
    pub image_uuid: String,
    pub image_fstype: String,
    /// relative to the root of the file system `image_uuid`
    pub image_path: String,
    pub sha256: String,
    pub size: u64,
    /// a patch: the IMAGE_VERSION it applies to (None: a full image)
    pub from: Option<String>,
}

impl Pending {
    pub fn to_text(&self) -> String {
        let kind = match &self.from {
            Some(f) => format!("kind=patch\nfrom={f}\n"),
            None => "kind=full\n".into(),
        };
        format!(
            "# SplashOS update queued by splash-update; the Splash Boot Manager installs it\n# at the next start (SplashBootManager src/update.rs)\nversion={}\nname={}\n{kind}image_uuid={}\nimage_fstype={}\nimage_path={}\nsha256={}\nsize={}\n",
            self.version, self.name, self.image_uuid, self.image_fstype, self.image_path, self.sha256, self.size
        )
    }

    pub fn parse(text: &str) -> Option<Pending> {
        let p = parse_kv(text);
        let q = Pending {
            version: kv(&p, "version").into(),
            name: kv(&p, "name").into(),
            image_uuid: kv(&p, "image_uuid").into(),
            image_fstype: kv(&p, "image_fstype").into(),
            image_path: kv(&p, "image_path").into(),
            sha256: kv(&p, "sha256").into(),
            size: kv(&p, "size").parse().unwrap_or(0),
            from: (kv(&p, "kind") == "patch").then(|| kv(&p, "from").to_string()),
        };
        (!q.version.is_empty()).then_some(q)
    }
}

/// `splash-update status`, as the panel reads it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub current: String,
    pub current_name: String,
    /// version queued for the next start
    pub pending: Option<String>,
    pub pending_name: String,
    /// the boot manager's report on the last update: (ok, version, message)
    pub result: Option<(bool, String, String)>,
}

impl Status {
    pub fn to_text(&self) -> String {
        let mut t = format!("current={}\ncurrent_name={}\n", self.current, self.current_name);
        if let Some(p) = &self.pending {
            t += &format!("pending={p}\npending_name={}\n", self.pending_name);
        }
        if let Some((ok, v, m)) = &self.result {
            t += &format!("result={}\nresult_version={v}\nresult_message={m}\n", if *ok { "ok" } else { "failed" });
        }
        t
    }

    pub fn parse(text: &str) -> Status {
        let p = parse_kv(text);
        let some = |k: &str| Some(kv(&p, k).to_string()).filter(|v| !v.is_empty());
        Status {
            current: kv(&p, "current").into(),
            current_name: kv(&p, "current_name").into(),
            pending: some("pending"),
            pending_name: kv(&p, "pending_name").into(),
            result: some("result").map(|r| (r == "ok", kv(&p, "result_version").into(), kv(&p, "result_message").into())),
        }
    }
}

/// The running system, from os-release.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Running {
    /// IMAGE_VERSION (the image build updates are about), VERSION_ID when
    /// the image has none
    pub version: String,
    pub name: String,
    /// VERSION_ID: the distro version (the update server's directory)
    pub distro: String,
}

pub fn running(sys: &dyn Sys) -> Running {
    let osr = sys.read("/etc/os-release").or_else(|| sys.read("/usr/lib/os-release")).unwrap_or_default();
    let distro = os_release(&osr, "VERSION_ID").unwrap_or_default();
    Running {
        version: os_release(&osr, "IMAGE_VERSION").unwrap_or_else(|| distro.clone()),
        name: os_release(&osr, "PRETTY_NAME").unwrap_or_else(|| "SplashOS".into()),
        distro,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::FakeSys;

    const SUM: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn channel_config() {
        let f = FakeSys::new();
        assert_eq!(channel(&f), None, "no distro version: nowhere to look");
        f.file("/etc/os-release", "VERSION_ID=dev-0.0.1\nIMAGE_VERSION=20261209.1\n");
        assert_eq!(channel(&f).as_deref(), Some("https://syspkg.splashos.com/update/dev-0.0.1/latest.json"));
        f.file(CONFIGS[1], "server=https://mirror/update/\n");
        assert_eq!(channel(&f).as_deref(), Some("https://mirror/update/dev-0.0.1/latest.json"));
        f.file(CONFIGS[0], "server=none\n");
        assert_eq!(channel(&f), None);
        f.file(CONFIGS[0], "# local override\nchannel = https://mine/beta.json\n");
        assert_eq!(channel(&f).as_deref(), Some("https://mine/beta.json"));
        f.file(CONFIGS[0], "channel=\n");
        assert_eq!(channel(&f).as_deref(), Some("https://mirror/update/dev-0.0.1/latest.json"));
        assert_eq!(resolve("https://s/u/d/latest.json", "20261209.1/splashos.sqfs"), "https://s/u/d/20261209.1/splashos.sqfs");
        assert_eq!(resolve("https://s/u/d/latest.json", "/x"), "https://s/u/d/x");
        assert_eq!(resolve("https://s/latest.json", "https://cdn/x"), "https://cdn/x");
        assert_eq!(resolve("", "x"), "x");
        assert_eq!(resolve("latest.json", "x"), "latest.json/x");
    }

    #[test]
    fn manifest() {
        let base = "https://syspkg.splashos.com/update/dev-0.0.1/latest.json";
        let m = Manifest::parse(
            &format!(
                r#"{{"version": "20261209.1", "name": "SplashOS DEV-0.0.1 (Kokomi) 20261209.1", "url": "20261209.1/splashos.sqfs", "sha256": "{}", "size": 3000000000, "notes": "Faster boot",
                  "patches": [{{"from": "20261201.1", "url": "20261209.1/from-20261201.1.patch", "sha256": "{SUM}", "size": 200000000}},
                              {{"from": "20261125.1", "url": "20261209.1/from-20261125.1.patch", "sha256": "{SUM}"}},
                              {{"from": "", "url": "x", "sha256": "{SUM}"}}, {{"from": "1", "url": "x", "sha256": "bad"}}]}}"#,
                SUM.to_uppercase()
            ),
            base,
        )
        .unwrap();
        assert_eq!(m.sha256, SUM);
        assert_eq!(m.url, "https://syspkg.splashos.com/update/dev-0.0.1/20261209.1/splashos.sqfs");
        assert_eq!(m.patches.len(), 2);
        assert_eq!(m.title(), "SplashOS DEV-0.0.1 (Kokomi) 20261209.1");
        assert_eq!(m.file_name(), "splashos-20261209.1.sqfs");
        assert!(m.is_newer_than("20261201.1"));
        assert!(m.is_newer_than("dev-0.0.1"), "systems from before image versions get the update");
        assert!(!m.is_newer_than("20261209.1"));
        assert_eq!(
            m.download_for("20261201.1"),
            Download {
                url: "https://syspkg.splashos.com/update/dev-0.0.1/20261209.1/from-20261201.1.patch".into(),
                sha256: SUM.into(),
                size: 200000000,
                from: Some("20261201.1".into()),
                file: "splashos-20261209.1.patch".into(),
            }
        );
        let full = m.download_for("20261001.1");
        assert_eq!((full.from, full.size, full.file.as_str()), (None, 3000000000, "splashos-20261209.1.sqfs"));
        let bare = Manifest::parse(&format!(r#"{{"version": "1", "url": "https://u", "sha256": "{SUM}", "patches": 5}}"#), "").unwrap();
        assert_eq!((bare.title().as_str(), bare.size, bare.notes.as_str(), bare.patches.len()), ("SplashOS 1", 0, "", 0));
        assert_eq!(Manifest::parse("<html>", base).unwrap_err(), "The update server sent an unreadable answer");
        assert_eq!(Manifest::parse(r#"{"version": "1", "url": "u", "sha256": "x"}"#, base).unwrap_err(), "The update server's answer is incomplete");
        assert!(Manifest::parse(&format!(r#"{{"url": "u", "sha256": "{SUM}"}}"#), base).is_err());
        assert!(Manifest::parse(&format!(r#"{{"version": "1", "sha256": "{SUM}"}}"#), base).is_err());
        assert_eq!(image_name("1.0/../x y"), "splashos-1.0_.._x_y.sqfs");
        assert_eq!(patch_name("2"), "splashos-2.patch");
        assert!(!is_sha256(&"g".repeat(64)));
    }

    #[test]
    fn queue_and_status_round_trip() {
        let p = Pending {
            version: "0.0.2".into(),
            name: "SplashOS 0.0.2".into(),
            image_uuid: "u".into(),
            image_fstype: "btrfs".into(),
            image_path: "lib/splashos/updates/splashos-0.0.2.sqfs".into(),
            sha256: SUM.into(),
            size: 7,
            from: None,
        };
        assert!(p.to_text().starts_with("# SplashOS update queued"));
        assert!(p.to_text().contains("kind=full\n"));
        assert_eq!(Pending::parse(&p.to_text()), Some(p.clone()));
        let patch = Pending { from: Some("20261201.1".into()), ..p };
        assert!(patch.to_text().contains("kind=patch\nfrom=20261201.1\n"));
        assert_eq!(Pending::parse(&patch.to_text()), Some(patch));
        assert_eq!(Pending::parse("# nothing\n"), None);
        assert_eq!(Pending::parse("version=1\nsize=x\n").unwrap().size, 0);

        let s = Status {
            current: "0.0.1".into(),
            current_name: "SplashOS 0.0.1".into(),
            pending: Some("0.0.2".into()),
            pending_name: "SplashOS 0.0.2".into(),
            result: Some((false, "0.0.2".into(), "the update is damaged".into())),
        };
        assert_eq!(Status::parse(&s.to_text()), s);
        let ok = Status { result: Some((true, "1".into(), "Updated".into())), ..Default::default() };
        assert_eq!(Status::parse(&ok.to_text()), ok);
        assert_eq!(Status::parse("current=1\n"), Status { current: "1".into(), ..Default::default() });
    }

    #[test]
    fn running_system() {
        let f = FakeSys::new();
        let r = |v: &str, n: &str, d: &str| Running { version: v.into(), name: n.into(), distro: d.into() };
        assert_eq!(running(&f), r("", "SplashOS", ""));
        f.file("/usr/lib/os-release", "VERSION_ID=1\n");
        assert_eq!(running(&f), r("1", "SplashOS", "1"));
        f.file("/etc/os-release", "VERSION_ID=\"dev-0.0.1\"\nIMAGE_VERSION=20261209.1\nPRETTY_NAME=\"SplashOS DEV-0.0.1 (Kokomi)\"\n");
        assert_eq!(running(&f), r("20261209.1", "SplashOS DEV-0.0.1 (Kokomi)", "dev-0.0.1"));
    }
}
