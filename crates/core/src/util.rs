//! Validators and formatters.
use std::sync::OnceLock;

use regex::Regex;

use crate::Lang;

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static pattern"))
}

/// Package id of winget/Chocolatey/Store. Cannot start with `-`, so never read as an option.
pub fn valid_package_id(s: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^[A-Za-z0-9\{][A-Za-z0-9._+\-\{\}]{0,199}$").is_match(s)
}

/// Item ids travel between processes; printable, bounded, no control characters.
pub fn valid_item_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && !s.chars().any(|c| c.is_control() || c == '"')
}

pub fn valid_time(s: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^([01]\d|2[0-3]):[0-5]\d$").is_match(s)
}

pub fn format_bytes(bytes: u64, lang: Lang) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let text = if unit == 0 || value >= 100.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    };
    let text = if lang == Lang::De { text.replace('.', ",") } else { text };
    format!("{text} {}", UNITS[unit])
}

/// Numeric comparison of dotted versions ("24.1.10" > "24.1.9"); non digits end a part.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    fn parts(s: &str) -> Vec<u64> {
        s.trim()
            .trim_start_matches(['v', 'V'])
            .split(['.', '-', '_', ' '])
            .map(|p| {
                let digits: String = p.chars().take_while(char::is_ascii_digit).collect();
                digits.parse().unwrap_or(0)
            })
            .collect()
    }
    let (mut a, mut b) = (parts(a), parts(b));
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a.cmp(&b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn package_ids() {
        assert!(valid_package_id("Mozilla.Firefox"));
        assert!(valid_package_id("{1234-AB}"));
        for bad in ["", "-e", "a b", "a&calc", "a\"b", "..\\x"] {
            assert!(!valid_package_id(bad), "{bad}");
        }
    }

    #[test]
    fn versions() {
        assert_eq!(compare_versions("24.1.10", "24.1.9"), Ordering::Greater);
        assert_eq!(compare_versions("v2.0", "2.0.0"), Ordering::Equal);
    }

    #[test]
    fn bytes() {
        assert_eq!(format_bytes(1536, Lang::De), "1,5 KB");
        assert_eq!(format_bytes(0, Lang::En), "0 B");
    }

    #[test]
    fn times() {
        assert!(valid_time("03:59"));
        assert!(!valid_time("24:00"));
    }
}
