//! Vehicle chassis, CAFD/FP main series, and E-Sys connection targets loaded from `data/fa`.
//!
//! Direct port of `ocm/esys_targets.py` plus the `MAIN_SERIES` / `series_label` / `series_code`
//! helpers from `openlauncher.py`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::OnceLock;

use flate2::read::GzDecoder;
use regex::Regex;

/// Main series codes shown in OpenLauncher Settings (other codes are still accepted).
pub const MAIN_SERIES: &[&str] = &[
    "G001", "G005", "G007", "G008", "G011", "G015", "G020", "G029", "G030", "G038", "G042",
    "G060", "G070", "J029", "U006", "F001", "F010", "F015", "F020", "F025", "F030", "F040",
    "F045", "F056", "I001", "I020",
];

fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.as_bytes();
    let mut bi = b.as_bytes();
    loop {
        // Non-digit segment (matches Python re.split(r"(\d+)", s) even positions)
        let a_non = ai.iter().position(|c| c.is_ascii_digit()).unwrap_or(ai.len());
        let b_non = bi.iter().position(|c| c.is_ascii_digit()).unwrap_or(bi.len());
        match ai[..a_non].cmp(&bi[..b_non]) {
            Ordering::Equal => {}
            ord => return ord,
        }
        ai = &ai[a_non..];
        bi = &bi[b_non..];

        match (ai.is_empty(), bi.is_empty()) {
            (true, true) => return a.cmp(b),
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            (false, false) => {}
        }

        // Digit segment (matches Python re.split(r"(\d+)", s) odd positions)
        let a_dig = ai.iter().position(|c| !c.is_ascii_digit()).unwrap_or(ai.len());
        let b_dig = bi.iter().position(|c| !c.is_ascii_digit()).unwrap_or(bi.len());
        let a_num: u64 = std::str::from_utf8(&ai[..a_dig])
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let b_num: u64 = std::str::from_utf8(&bi[..b_dig])
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        match a_num.cmp(&b_num) {
            Ordering::Equal => {}
            ord => return ord,
        }
        ai = &ai[a_dig..];
        bi = &bi[b_dig..];
    }
}

fn targets_shipped(fa_dir: &Path) -> HashSet<String> {
    static KIS_RE: OnceLock<Regex> = OnceLock::new();
    let p = fa_dir.join("SOURCES.txt");
    let Ok(text) = fs::read_to_string(&p) else {
        return HashSet::new();
    };
    let re = KIS_RE.get_or_init(|| Regex::new(r"^KIS (\S+) ").unwrap());
    text.lines()
        .filter_map(|line| re.captures(line).and_then(|c| c.get(1)))
        .map(|m| m.as_str().to_string())
        .collect()
}

/// Format an E-Sys target with the alias E-Sys's target list displays (e.g. `"F020"` -> `"F020 (F20)"`).
pub fn target_label(target: &str) -> String {
    let alias = match target {
        "F010" => Some("F10"),
        "F020" => Some("F20"),
        "F025" => Some("F25"),
        _ => None,
    };
    match alias {
        Some(a) => format!("{target} ({a})"),
        None => target.to_string(),
    }
}

/// Extract the upper-cased main series code from a combo box label (`"F030   F30 F31..."` -> `"F030"`).
pub fn series_code(text: &str) -> String {
    text.trim()
        .split(' ')
        .next()
        .unwrap_or("")
        .to_uppercase()
}

/// Lookup tables mapping between chassis codes, CAFD/FP main series, and E-Sys connection targets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetTables {
    pub target_chassis: BTreeMap<String, Vec<String>>,
    pub chassis_target: BTreeMap<String, String>,
    pub series_chassis: BTreeMap<String, Vec<String>>,
    pub chassis_series: BTreeMap<String, String>,
}

impl TargetTables {
    /// Load target/series tables from `fa_dir` (`typekeys.tsv.gz` + `SOURCES.txt`).
    /// Returns empty tables when `typekeys.tsv.gz` is missing.
    pub fn load(fa_dir: &Path) -> Self {
        let p = fa_dir.join("typekeys.tsv.gz");
        let Ok(file) = File::open(&p) else {
            return Self::default();
        };
        let shipped = targets_shipped(fa_dir);
        let reader = BufReader::new(GzDecoder::new(file));
        let mut lines = reader.lines();
        let Some(Ok(header_line)) = lines.next() else {
            return Self::default();
        };
        let headers: Vec<&str> = header_line
            .trim_end_matches(['\r', '\n'])
            .split('\t')
            .collect();
        let idx_series = headers.iter().position(|&h| h == "series");
        let idx_kis = headers.iter().position(|&h| h == "kis_group");
        let idx_main = headers.iter().position(|&h| h == "main_series");

        // Preserve first-seen insertion order per chassis to match Python Counter.most_common(1) tie-breaking.
        let mut groups: HashMap<String, Vec<(String, usize)>> = HashMap::new();
        let mut series: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

        for line in lines.flatten() {
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                continue;
            }
            let cols: Vec<&str> = trimmed.split('\t').collect();
            let ch = idx_series
                .and_then(|i| cols.get(i))
                .map(|s| s.trim())
                .unwrap_or("");
            if ch.is_empty() {
                continue;
            }
            if let Some(kis) = idx_kis.and_then(|i| cols.get(i)).copied() {
                if shipped.contains(kis) {
                    let counts = groups.entry(ch.to_string()).or_default();
                    if let Some((_, c)) = counts.iter_mut().find(|(g, _)| g == kis) {
                        *c += 1;
                    } else {
                        counts.push((kis.to_string(), 1));
                    }
                }
            }
            if let Some(ms) = idx_main.and_then(|i| cols.get(i)).map(|s| s.trim()) {
                if !ms.is_empty() {
                    series
                        .entry(ms.to_string())
                        .or_default()
                        .insert(ch.to_string());
                }
            }
        }

        let mut chassis_target: BTreeMap<String, String> = BTreeMap::new();
        let mut target_chassis_raw: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (ch, counts) in groups {
            if let Some((best_target, _)) = counts
                .into_iter()
                .reduce(|best, cur| if cur.1 > best.1 { cur } else { best })
            {
                target_chassis_raw
                    .entry(best_target.clone())
                    .or_default()
                    .push(ch.clone());
                chassis_target.insert(ch, best_target);
            }
        }

        let mut target_chassis: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (t, mut chs) in target_chassis_raw {
            chs.sort_by(|a, b| natural_cmp(a, b));
            target_chassis.insert(t, chs);
        }

        let mut series_chassis: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut chassis_series: BTreeMap<String, String> = BTreeMap::new();
        for (ms, ch_set) in series {
            let mut chs: Vec<String> = ch_set.into_iter().collect();
            chs.sort_by(|a, b| natural_cmp(a, b));
            for ch in &chs {
                chassis_series.insert(ch.clone(), ms.clone());
            }
            series_chassis.insert(ms, chs);
        }

        Self {
            target_chassis,
            chassis_target,
            series_chassis,
            chassis_series,
        }
    }

    /// Settings chassis lookup explaining both BMW codes (main series and E-Sys connection target).
    pub fn explain(&self, chassis: &str) -> String {
        let mut parts = Vec::new();
        if let Some(ms) = self.chassis_series.get(chassis) {
            parts.push(format!("Main series (setting above): {ms}"));
        }
        if let Some(t) = self.chassis_target.get(chassis) {
            parts.push(format!(
                "E-Sys connection target: {}, the start of the car's I-step",
                target_label(t)
            ));
        }
        if parts.is_empty() {
            "Not in psdzdata's tables".to_string()
        } else {
            parts.join("   \u{00b7}   ")
        }
    }

    /// Format a target code with its E-Sys display alias (delegates to [`target_label`]).
    pub fn target_label(target: &str) -> String {
        target_label(target)
    }

    /// Format a main series dropdown label: `'F030'` -> `'F030   F30 F31 ...'`.
    pub fn series_label(&self, code: &str) -> String {
        match self.series_chassis.get(code) {
            Some(chs) if !chs.is_empty() => format!("{code}   {}", chs.join(" ")),
            _ => code.to_string(),
        }
    }

    /// Parse a main series code from a dropdown label (delegates to [`series_code`]).
    pub fn series_code(text: &str) -> String {
        series_code(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn repo_fa_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("data")
            .join("fa")
    }

    // Ported from tests/test_esys_targets.py :: ConnectionTargets
    #[test]
    fn real_data_fa_tables_match_esys_targets_tests() {
        let fa_dir = repo_fa_dir();
        if !fa_dir.join("typekeys.tsv.gz").is_file() {
            return;
        }
        let t = TargetTables::load(&fa_dir);
        assert!(!t.chassis_target.is_empty());

        // test_f8x_connect_as_f020_but_are_main_series_f030
        for chassis in ["F20", "F30", "F36", "F80", "F82", "F83", "F87"] {
            assert_eq!(
                t.chassis_target.get(chassis).map(String::as_str),
                Some("F020"),
                "chassis {chassis}"
            );
        }
        for chassis in ["F80", "F82", "F83"] {
            assert!(t.series_chassis["F030"].iter().any(|c| c == chassis));
        }
        assert!(t.series_chassis["F020"].iter().any(|c| c == "F87"));
        assert_eq!(target_label("F020"), "F020 (F20)");

        // test_lookup_names_both_codes
        let f82 = t.explain("F82");
        let g20 = t.explain("G20");
        assert!(f82.contains("Main series (setting above): F030"), "{f82}");
        assert!(f82.contains("E-Sys connection target: F020 (F20)"), "{f82}");
        assert!(g20.contains("Main series (setting above): G020"), "{g20}");
        assert!(g20.contains("E-Sys connection target: S18A"), "{g20}");
        assert_eq!(t.chassis_series.get("F87").map(String::as_str), Some("F020"));
        assert_eq!(t.explain("XYZ"), "Not in psdzdata's tables");

        // test_targets_span_main_series
        for (chassis, target) in [
            ("F15", "F025"),
            ("F45", "F056"),
            ("F97", "S15A"),
            ("G08", "S15C"),
            ("G06", "S18A"),
            ("G82", "S18A"),
            ("G87", "S18A"),
            ("G70", "G070"),
        ] {
            assert_eq!(
                t.chassis_target.get(chassis).map(String::as_str),
                Some(target),
                "chassis {chassis}"
            );
        }

        // test_only_targets_psdzdata_ships
        for chassis in ["E90", "R56", "F88"] {
            assert!(!t.chassis_target.contains_key(chassis));
        }
        assert_eq!(t.chassis_target.get("K18").map(String::as_str), Some("K001"));

        // test_every_chassis_has_one_target
        let total: usize = t.target_chassis.values().map(Vec::len).sum();
        assert_eq!(t.chassis_target.len(), total);
    }

    #[test]
    fn synthetic_tables_and_helpers() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();

        // Missing folder returns empty tables
        assert!(TargetTables::load(dir).chassis_target.is_empty());

        fs::write(
            dir.join("SOURCES.txt"),
            "FA tables\nKIS F020 1.11.251\nKIS S18A 0.35.75\n",
        )
        .unwrap();

        let tsv = "typekey\tmain_series\tseries\tkis_group\n\
                   3R91\tF030\tF82\tF020\n\
                   3R92\tF030\tF30\tF020\n\
                   3R93\tF030\tF3\tF020\n\
                   5U71\tG020\tG20\tS18A\n\
                   AA11\tE090\tE90\tE089\n";
        let gz_file = File::create(dir.join("typekeys.tsv.gz")).unwrap();
        let mut enc = GzEncoder::new(gz_file, Compression::default());
        enc.write_all(tsv.as_bytes()).unwrap();
        enc.finish().unwrap();

        let t = TargetTables::load(dir);
        // Natural sort puts F3 before F30 before F82
        assert_eq!(t.series_chassis["F030"], vec!["F3", "F30", "F82"]);
        assert_eq!(t.series_label("F030"), "F030   F3 F30 F82");
        assert_eq!(t.series_label("UNKNOWN"), "UNKNOWN");
        assert_eq!(series_code("F030   F3 F30 F82"), "F030");
        assert_eq!(series_code("  g020  "), "G020");
        assert_eq!(target_label("F010"), "F010 (F10)");
        assert_eq!(target_label("F025"), "F025 (F25)");
        assert_eq!(target_label("S18A"), "S18A");
        assert!(!t.chassis_target.contains_key("E90"));
        assert!(MAIN_SERIES.contains(&"G020"));
        assert_eq!(MAIN_SERIES.len(), 26);
    }
}
