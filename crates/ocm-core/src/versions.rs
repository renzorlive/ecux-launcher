//! CAFD version ranges for version-scoped names (`names/versioned/*.tsv` and `versions="..."`
//! on contributed definitions).
//!
//! Direct port of `ocm/versions.py`.

use std::sync::OnceLock;

use regex::Regex;

/// Encode a `(main, sub, patch)` CAFD version triple into a comparable integer key.
pub fn key(main: i64, sub: i64, patch: i64) -> i64 {
    main * 1_000_000 + sub * 1_000 + patch
}

fn bound(text: &str, upper: bool) -> Result<i64, String> {
    static PART: OnceLock<Regex> = OnceLock::new();
    let re = PART.get_or_init(|| Regex::new(r"^[0-9]{1,3}(?:[_.][0-9]{1,3}){0,2}$").unwrap());
    if !re.is_match(text) {
        return Err(format!(
            "'{text}' is not a CAFD version (062, 062_010, 062_010_106)"
        ));
    }
    let mut nums: Vec<i64> = text
        .split(['_', '.'])
        .map(|x| x.parse::<i64>().unwrap())
        .collect();
    let fill = if upper { 999 } else { 0 };
    while nums.len() < 3 {
        nums.push(fill);
    }
    Ok(key(nums[0], nums[1], nums[2]))
}

/// Parse a comma-separated CAFD version range spec into `(lo, hi)` key pairs (`None` = open end).
///
/// An empty or whitespace-only spec returns `vec![(None, None)]` (every version).
pub fn ranges(spec: &str) -> Result<Vec<(Option<i64>, Option<i64>)>, String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Ok(vec![(None, None)]);
    }
    let mut out = Vec::new();
    for raw_item in spec.split(',') {
        let item = raw_item.trim();
        if item.is_empty() {
            return Err("empty item in the version list".to_string());
        }
        let dash_count = item.matches('-').count();
        if dash_count > 1 {
            return Err(format!("'{item}': one '-' per range"));
        }
        let (lo, hi) = if let Some((lo_raw, hi_raw)) = item.split_once('-') {
            let lo_s = lo_raw.trim();
            let hi_s = hi_raw.trim();
            if lo_s.is_empty() && hi_s.is_empty() {
                return Err(format!("'{item}': give at least one end"));
            }
            let lo = if lo_s.is_empty() {
                None
            } else {
                Some(bound(lo_s, false)?)
            };
            let hi = if hi_s.is_empty() {
                None
            } else {
                Some(bound(hi_s, true)?)
            };
            (lo, hi)
        } else {
            (Some(bound(item, false)?), Some(bound(item, true)?))
        };
        if let (Some(l), Some(h)) = (lo, hi) {
            if l > h {
                return Err(format!("'{item}': the range ends before it starts"));
            }
        }
        out.push((lo, hi));
    }
    Ok(out)
}

/// Return whether two `(lo, hi)` version ranges share at least one CAFD version.
pub fn overlap(a: (Option<i64>, Option<i64>), b: (Option<i64>, Option<i64>)) -> bool {
    const MIN_SENTINEL: i64 = -1;
    const MAX_SENTINEL: i64 = 1_000_000_000_000;
    let lo = a
        .0
        .unwrap_or(MIN_SENTINEL)
        .max(b.0.unwrap_or(MIN_SENTINEL))
        .max(MIN_SENTINEL);
    let hi = a
        .1
        .unwrap_or(MAX_SENTINEL)
        .min(b.1.unwrap_or(MAX_SENTINEL))
        .min(MAX_SENTINEL);
    lo <= hi
}

fn fmt_key(k: i64) -> String {
    format!(
        "{:03}_{:03}_{:03}",
        k.div_euclid(1_000_000),
        k.div_euclid(1_000).rem_euclid(1_000),
        k.rem_euclid(1_000)
    )
}

/// Format `(lo, hi)` as human-readable `'062_000_000-'` style text for diagnostic messages.
pub fn text(lo: Option<i64>, hi: Option<i64>) -> String {
    if lo.is_none() && hi.is_none() {
        return "every version".to_string();
    }
    let mut out = String::new();
    if let Some(l) = lo {
        out.push_str(&fmt_key(l));
    }
    if lo != hi {
        out.push('-');
    }
    if let Some(h) = hi {
        if lo != hi {
            out.push_str(&fmt_key(h));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from tests/test_versioned_names.py :: Ranges
    #[test]
    fn test_syntax() {
        assert_eq!(ranges("").unwrap(), vec![(None, None)]);
        assert_eq!(ranges("062-").unwrap(), vec![(Some(62_000_000), None)]);
        assert_eq!(ranges("-052").unwrap(), vec![(None, Some(52_999_999))]);
        assert_eq!(
            ranges("052-061").unwrap(),
            vec![(Some(52_000_000), Some(61_999_999))]
        );
        assert_eq!(
            ranges("062_010_106").unwrap(),
            vec![(Some(62_010_106), Some(62_010_106))]
        );
        assert_eq!(
            ranges("62.10.106-").unwrap(),
            vec![(Some(62_010_106), None)]
        );
        assert_eq!(
            ranges("062").unwrap(),
            vec![(Some(62_000_000), Some(62_999_999))]
        );
        assert_eq!(
            ranges("-040, 062-").unwrap(),
            vec![(None, Some(40_999_999)), (Some(62_000_000), None)]
        );
    }

    #[test]
    fn test_errors() {
        for bad in [
            "-",
            "062--070",
            "abc",
            "070-062",
            "062,",
            "1234",
            "062_010_106_001",
        ] {
            assert!(ranges(bad).is_err(), "expected error for '{bad}'");
        }
    }

    #[test]
    fn test_overlap_and_text() {
        assert!(overlap((None, Some(52_999_999)), (Some(52_000_000), None)));
        assert!(!overlap((None, Some(52_999_999)), (Some(62_000_000), None)));
        assert_eq!(text(Some(62_000_000), None), "062_000_000-");
        assert_eq!(text(None, Some(52_999_999)), "-052_999_999");
        assert_eq!(text(Some(62_010_106), Some(62_010_106)), "062_010_106");
        assert_eq!(
            text(Some(52_000_000), Some(61_999_999)),
            "052_000_000-061_999_999"
        );
        assert_eq!(text(None, None), "every version");
    }

    #[test]
    fn test_key() {
        assert_eq!(key(62, 10, 106), 62_010_106);
        assert_eq!(key(0, 0, 0), 0);
    }
}
