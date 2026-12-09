//! Sizes as people read them: binary units, like the rest of SplashOS
//! (the installer, lsblk).

pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;
pub const TIB: u64 = 1024 * GIB;

fn trim(v: f64, unit: &str) -> String {
    let s = format!("{v:.1}");
    let s = s.strip_suffix(".0").unwrap_or(&s);
    format!("{s} {unit}")
}

/// 512 MiB, 3.1 GiB, 31 GiB, 1.8 TiB
pub fn human(bytes: u64) -> String {
    let b = bytes as f64;
    if bytes >= TIB {
        trim(b / TIB as f64, "TiB")
    } else if bytes >= 10 * GIB {
        format!("{:.0} GiB", b / GIB as f64)
    } else if bytes >= GIB {
        trim(b / GIB as f64, "GiB")
    } else {
        format!("{:.0} MiB", b / MIB as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(human(512 * MIB), "512 MiB");
        assert_eq!(human(3 * GIB + GIB / 10), "3.1 GiB");
        assert_eq!(human(2 * GIB), "2 GiB");
        assert_eq!(human(31 * GIB), "31 GiB");
        assert_eq!(human(2 * TIB), "2 TiB");
    }
}
