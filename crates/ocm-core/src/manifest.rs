//! Definitions manifest (`definitions.json`) hashing, scanning, bumping, and verification.
//!
//! Direct port of `ocm/defs_manifest.py`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

/// The only folders included in `definitions.json` and ever written by the definitions updater.
pub const FOLDERS: &[&str] = &["names", "definitions", "data"];

fn default_version() -> String {
    "0".to_string()
}

/// Parsed contents of `definitions.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            version: default_version(),
            date: String::new(),
            files: BTreeMap::new(),
        }
    }
}

/// Compute lowercase hex SHA-256 of an in-memory byte slice.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Compute lowercase hex SHA-256 of a file on disk using streaming reads.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file
            .read(&mut buf)
            .with_context(|| format!("failed to read {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Scan `FOLDERS` under `root` and return `{posix relative path: sha256}` in sorted order.
pub fn scan(root: &Path) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for folder in FOLDERS {
        let dir = root.join(folder);
        if !dir.exists() {
            continue;
        }
        for entry in WalkDir::new(&dir) {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if path.to_string_lossy().contains("__pycache__") {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .with_context(|| format!("path {} is not under {}", path.display(), root.display()))?;
            let posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.insert(posix, sha256_file(path)?);
        }
    }
    Ok(out)
}

/// Load a manifest from `path`, falling back to `Manifest::default()` (`version: "0"`, empty files)
/// on I/O or JSON errors.
pub fn load(path: &Path) -> Manifest {
    let Ok(raw) = fs::read_to_string(path) else {
        return Manifest::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Compute the next `YYYY.MM.DD.N` version string using UTC date, never going backwards.
pub fn next_version(old: &str, today_utc: Option<&str>) -> String {
    let today = match today_utc {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => Utc::now().format("%Y.%m.%d").to_string(),
    };
    let parts: Vec<&str> = old.split('.').collect();
    if parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        let date_part = format!("{}.{}.{}", parts[0], parts[1], parts[2]);
        if date_part.as_str() >= today.as_str() {
            if let Ok(n) = parts[3].parse::<u64>() {
                return format!("{date_part}.{}", n + 1);
            }
        }
    }
    format!("{today}.1")
}

fn serialize_manifest(m: &Manifest) -> Result<String> {
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    m.serialize(&mut ser)?;
    buf.push(b'\n');
    Ok(String::from_utf8(buf)?)
}

/// Recompute `definitions.json` under `root`; returns `Ok(true)` if anything changed and it was written,
/// or `Ok(false)` if unchanged.
pub fn bump(root: &Path) -> Result<bool> {
    let path = root.join("definitions.json");
    let cur = load(&path);
    let files = scan(root)?;
    if files == cur.files {
        return Ok(false);
    }
    let new = Manifest {
        version: next_version(&cur.version, None),
        date: Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        files,
    };
    let text = serialize_manifest(&new)?;
    fs::write(&path, text).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(true)
}

/// Verify that `definitions.json` under `root` matches the current files in `FOLDERS`.
/// Returns the manifest version on match, or an error if out of date.
pub fn check(root: &Path) -> Result<String> {
    let path = root.join("definitions.json");
    let cur = load(&path);
    let files = scan(root)?;
    if cur.files != files {
        bail!(
            "definitions.json ({}) does not match the files: run --bump",
            cur.version
        );
    }
    Ok(cur.version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    // Ported from tests/test_defs_manifest.py :: NextVersion
    #[test]
    fn test_new_day_starts_at_1() {
        assert_eq!(
            next_version("2026.12.09.3", Some("2026.12.10")),
            "2026.12.10.1"
        );
    }

    #[test]
    fn test_same_day_counts_up() {
        assert_eq!(
            next_version("2026.12.10.1", Some("2026.12.10")),
            "2026.12.10.2"
        );
    }

    #[test]
    fn test_never_goes_back_when_clock_is_behind() {
        assert_eq!(
            next_version("2026.12.10.1", Some("2026.12.09")),
            "2026.12.10.2"
        );
    }

    #[test]
    fn test_no_or_odd_version() {
        assert_eq!(next_version("", Some("2026.12.10")), "2026.12.10.1");
        assert_eq!(next_version("dev", Some("2026.12.10")), "2026.12.10.1");
        assert_eq!(next_version("0", Some("2026.12.10")), "2026.12.10.1");
    }

    #[test]
    fn scan_bump_and_check_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();

        fs::create_dir_all(root.join("names/versioned")).unwrap();
        fs::create_dir_all(root.join("definitions/__pycache__")).unwrap();
        fs::create_dir_all(root.join("data")).unwrap();
        fs::create_dir_all(root.join("other")).unwrap();

        fs::write(root.join("names/a.tsv"), "hello\n").unwrap();
        fs::write(root.join("names/versioned/b.tsv"), "world\n").unwrap();
        fs::write(root.join("definitions/__pycache__/skip.pyc"), "ignored").unwrap();
        fs::write(root.join("data/c.txt"), "data").unwrap();
        fs::write(root.join("other/ignored.txt"), "not scanned").unwrap();

        let scanned = scan(root).unwrap();
        assert_eq!(scanned.len(), 3);
        assert_eq!(scanned["names/a.tsv"], sha256_bytes(b"hello\n"));
        assert_eq!(scanned["names/versioned/b.tsv"], sha256_bytes(b"world\n"));
        assert_eq!(scanned["data/c.txt"], sha256_bytes(b"data"));

        // Before bump, check fails
        assert!(check(root).is_err());

        // First bump writes definitions.json
        assert!(bump(root).unwrap());
        let ver1 = check(root).unwrap();
        assert!(ver1.ends_with(".1"));

        // Second bump with no changes returns false
        assert!(!bump(root).unwrap());

        // Modify a file -> check fails, bump increments version
        fs::write(root.join("data/c.txt"), "data2").unwrap();
        assert!(check(root).is_err());
        assert!(bump(root).unwrap());
        let ver2 = check(root).unwrap();
        assert!(ver2.ends_with(".2"));

        // File ends with LF and uses 1-space indent
        let raw = fs::read_to_string(root.join("definitions.json")).unwrap();
        assert!(raw.ends_with('\n'));
        assert!(raw.contains("\n \"version\": "));
    }

    #[test]
    fn load_missing_or_corrupt_returns_default() {
        let tmp = TempDir::new().unwrap();
        let missing = load(&tmp.path().join("nope.json"));
        assert_eq!(missing.version, "0");
        assert!(missing.files.is_empty());

        let bad_path = tmp.path().join("bad.json");
        fs::write(&bad_path, "{not valid json").unwrap();
        let bad = load(&bad_path);
        assert_eq!(bad.version, "0");
        assert!(bad.files.is_empty());
    }

    #[test]
    fn repo_definitions_json_matches_scan() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        if !repo_root.join("definitions.json").is_file() {
            return;
        }
        let ver = check(&repo_root).expect("repo definitions.json should match scan()");
        assert!(!ver.is_empty());
        assert_ne!(ver, "0");
    }
}
