//! os-release fields and version order.

use std::cmp::Ordering;

/// `KEY=value` / `KEY="value"` from os-release
pub fn os_release(text: &str, key: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .map(|v| v.trim().trim_matches('"').to_string())
        .filter(|v| !v.is_empty())
}

/// The numbers in a version, in order: "dev-0.0.1" -> [0, 0, 1],
/// "2026.12" -> [2026, 12].
fn numbers(v: &str) -> Vec<u64> {
    v.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).map(|p| p.parse().unwrap_or(u64::MAX)).collect()
}

/// Version order by their numbers ("0.0.10" > "0.0.9"); missing parts
/// count as 0; equal numbers are equal (a "dev-" prefix does not matter).
pub fn compare(a: &str, b: &str) -> Ordering {
    let (x, y) = (numbers(a), numbers(b));
    for i in 0..x.len().max(y.len()) {
        match x.get(i).unwrap_or(&0).cmp(y.get(i).unwrap_or(&0)) {
            Ordering::Equal => continue,
            o => return o,
        }
    }
    Ordering::Equal
}

/// Is `candidate` newer than `current`?
pub fn newer(candidate: &str, current: &str) -> bool {
    compare(candidate, current) == Ordering::Greater
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields() {
        let t = "NAME=\"SplashOS\"\nVERSION_ID=dev-0.0.1\nEMPTY=\"\"\n";
        assert_eq!(os_release(t, "NAME").as_deref(), Some("SplashOS"));
        assert_eq!(os_release(t, "VERSION_ID").as_deref(), Some("dev-0.0.1"));
        assert_eq!(os_release(t, "EMPTY"), None);
        assert_eq!(os_release(t, "ID"), None);
    }

    #[test]
    fn order() {
        assert!(newer("0.0.2", "dev-0.0.1"));
        assert!(newer("0.0.10", "0.0.9"));
        assert!(newer("1", "0.9.9"));
        assert!(newer("0.1.1", "0.1"));
        assert!(!newer("0.1", "0.1.0"));
        assert!(!newer("dev-0.0.1", "0.0.1"));
        assert!(!newer("0.0.1", "0.0.2"));
        assert_eq!(compare("99999999999999999999999", "1"), Ordering::Greater);
        assert_eq!(compare("", ""), Ordering::Equal);
    }
}
