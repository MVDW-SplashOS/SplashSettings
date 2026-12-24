//! What the apps take, and what can go when a disk is full (the lower half of
//! the Storage page). The Store knows the apps: `splash-store --storage`.

use serde_json::Value;

/// Not worth a suggestion.
const LITTLE: u64 = 50_000_000;
/// Apps that are suggested when the disk is almost full.
const MOST: usize = 3;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    /// a file
    pub icon: Option<String>,
    pub size: u64,
    /// its settings and files, which stay when it is offloaded
    pub data: u64,
    pub can_offload: bool,
    /// it is offloaded: `size` is what that saves
    pub away: bool,
}

impl App {
    /// What it takes now.
    pub fn takes(&self) -> u64 {
        self.data + if self.away { 0 } else { self.size }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// the largest first, then the offloaded ones
    pub apps: Vec<App>,
    /// parts of apps that are not here any more: bytes
    pub unused: u64,
}

impl Report {
    /// None: a Store that cannot tell yet.
    pub fn parse(json: &str) -> Option<Report> {
        let v: Value = serde_json::from_str(json).ok()?;
        let read = |key: &str, away: bool| -> Option<Vec<App>> {
            let app = |a: &Value| {
                let text = |k: &str| a[k].as_str().map(String::from);
                let id = text("id").filter(|i| !i.is_empty() && !i.starts_with('-'))?;
                Some(App { name: text("name").unwrap_or(id.clone()), id, icon: text("icon"), size: a["size"].as_u64()?, data: a["data"].as_u64().unwrap_or(0), can_offload: a["offload"] == true, away })
            };
            Some(v[key].as_array()?.iter().filter_map(app).collect())
        };
        let mut apps = read("apps", false)?;
        apps.extend(read("offloaded", true)?);
        apps.sort_by_key(|a| (a.away, std::cmp::Reverse(a.takes())));
        Some(Report { apps, unused: v["unused"]["size"].as_u64().unwrap_or(0) })
    }

    pub fn app(&self, id: &str) -> Option<&App> {
        self.apps.iter().find(|a| a.id == id)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Idea {
    /// parts no app needs any more
    Unused(u64),
    Trash(u64),
    Offload(App),
}

impl Idea {
    pub fn frees(&self) -> u64 {
        match self {
            Idea::Unused(n) | Idea::Trash(n) => *n,
            Idea::Offload(a) => a.size,
        }
    }
}

/// What to do about it, the most first. Apps only when it is needed.
pub fn ideas(r: &Report, trash: u64, almost_full: bool) -> Vec<Idea> {
    let mut all = vec![Idea::Unused(r.unused), Idea::Trash(trash)];
    if almost_full {
        let mut apps: Vec<&App> = r.apps.iter().filter(|a| a.can_offload && !a.away).collect();
        apps.sort_by_key(|a| std::cmp::Reverse(a.size));
        all.extend(apps.into_iter().take(MOST).cloned().map(Idea::Offload));
    }
    all.retain(|i| i.frees() >= LITTLE);
    all.sort_by_key(|i| std::cmp::Reverse(i.frees()));
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1_000_000;

    fn report() -> Report {
        let app = |id: &str, size: u64, data: u64, offload: bool| serde_json::json!({"id": id, "name": id, "icon": null, "size": size * MB, "data": data * MB, "offload": offload});
        let json = serde_json::json!({
            "apps": [app("a.Small", 10, 0, true), app("a.Game", 3000, 1, true), app("a.Tool", 4000, 0, false), app("a.Mail", 200, 5000, true), app("a.Draw", 400, 0, true), app("a.Film", 300, 0, true), app("--bad", 1, 1, true)],
            "offloaded": [app("a.Away", 9000, 20, false)],
            "unused": {"count": 2, "size": 1000 * MB},
        });
        Report::parse(&json.to_string()).unwrap()
    }

    #[test]
    fn what_takes_the_most() {
        let r = report();
        let ids: Vec<&str> = r.apps.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["a.Mail", "a.Tool", "a.Game", "a.Draw", "a.Film", "a.Small", "a.Away"], "with its data; what is offloaded last");
        assert_eq!(r.app("a.Away").unwrap().takes(), 20 * MB);
        assert_eq!(r.unused, 1000 * MB);
        for old in ["", "{}", "Unknown option --storage"] {
            assert_eq!(Report::parse(old), None);
        }
    }

    #[test]
    fn what_to_do() {
        let r = report();
        assert_eq!(ideas(&r, 60 * MB, false), [Idea::Unused(1000 * MB), Idea::Trash(60 * MB)], "no apps while there is room");
        let full: Vec<u64> = ideas(&r, MB, true).iter().map(|i| i.frees() / MB).collect();
        // not the tool, which cannot come back; the data of the mail stays
        assert_eq!(full, [3000, 1000, 400, 300]);
        assert!(ideas(&Report::default(), 0, true).is_empty());
    }
}
