//! Contribution validation for `names\*.tsv`, `names\versioned\*.tsv`, `names\cheatsheet\*.tsv`,
//! `definitions\**\*.xml`, and untrimmed / by-index `.tsv.gz` packs.
//!
//! Direct port of `ocm/check_names.py`. Runs without any BMW data.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use walkdir::WalkDir;

use crate::versions;

/// Outcome of running [`check_repo`] or [`check_files`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckResult {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub summary: String,
}

/// Key identifying a name row: `(cafd_id, address, start, end_or_start, mask, value_hex)`.
pub type NameKey = (String, String, String, String, String, String);

/// Recorded version-scoped name entry: `(range, name, where)`.
pub type ScopedEntry = ((Option<i64>, Option<i64>), String, String);

fn is_hex8_upper(s: &str) -> bool {
    s.len() == 8 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
}

fn is_addr_upper(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
}

fn is_mask_bin(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2
        && b.len() <= 65
        && b[b.len() - 1] == b'b'
        && b[..b.len() - 1].iter().all(|&c| c == b'0' || c == b'1')
}

fn is_hexv_upper(s: &str) -> bool {
    !s.is_empty()
        && s.len() % 2 == 0
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_hex_lower_len(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_version_triple(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 11
        && b[3] == b'_'
        && b[7] == b'_'
        && b[0..3].iter().all(|c| c.is_ascii_digit())
        && b[4..7].iter().all(|c| c.is_ascii_digit())
        && b[8..11].iter().all(|c| c.is_ascii_digit())
}

fn is_tsv_gz_id_name(name: &str) -> bool {
    name.len() == 15
        && name.ends_with(".tsv.gz")
        && is_hex8_upper(&name[..8])
}

/// Scan `text` for a 17-character VIN token matching `ocm/check_names.py`'s exact rule:
/// word-bounded 17-char `[A-HJ-NPR-Z0-9]` with at least one non-hex letter (`[G-HJ-NPR-Z]`)
/// and at least 4 ASCII digits.
pub fn has_vin(text: &str) -> Option<String> {
    let mut start: Option<usize> = None;

    let check_token = |tok: &str| -> bool {
        if tok.len() != 17 || !tok.is_ascii() {
            return false;
        }
        let mut has_non_hex_letter = false;
        let mut digits = 0usize;
        for b in tok.bytes() {
            match b {
                b'0'..=b'9' => digits += 1,
                b'A'..=b'F' => {}
                b'G'..=b'H' | b'J'..=b'N' | b'P' | b'R'..=b'Z' => {
                    has_non_hex_letter = true;
                }
                _ => return false,
            }
        }
        has_non_hex_letter && digits >= 4
    };

    for (idx, ch) in text.char_indices() {
        let is_word = ch.is_alphanumeric() || ch == '_';
        if is_word {
            if start.is_none() {
                start = Some(idx);
            }
        } else if let Some(s) = start.take() {
            let tok = &text[s..idx];
            if check_token(tok) {
                return Some(tok.to_string());
            }
        }
    }
    if let Some(s) = start {
        let tok = &text[s..];
        if check_token(tok) {
            return Some(tok.to_string());
        }
    }
    None
}

fn relpath(root: &Path, path: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(root) {
        return rel.to_string_lossy().into_owned();
    }
    path.to_string_lossy().into_owned()
}

fn parent_name(path: &Path) -> String {
    path.parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string()
}

/// Validate a single names TSV file (`names\*.tsv`, `names\versioned\*.tsv`, `names\cheatsheet\*.tsv`).
pub fn check_file(
    root: &Path,
    path: &Path,
    errors: &mut Vec<String>,
    warnings: &mut Vec<String>,
    keys: &mut BTreeMap<NameKey, (String, String)>,
    scoped_keys: &mut BTreeMap<NameKey, Vec<ScopedEntry>>,
) {
    let rel = relpath(root, path);
    let scoped = parent_name(path).eq_ignore_ascii_case("versioned");
    let ncol = if scoped { 9 } else { 8 };

    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) => {
            errors.push(format!("{rel}: could not read file ({e})"));
            return;
        }
    };

    for (idx, raw) in content.lines().enumerate() {
        let ln = idx + 1;
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let raw_cols: Vec<&str> = line.split('\t').collect();
        let where_str = format!("{rel}:{ln}");
        if raw_cols.len() > ncol {
            let suffix = if scoped {
                " versions)"
            } else {
                "); names for some CAFD versions only go in names\\versioned\\ with a 9th column, versions"
            };
            errors.push(format!(
                "{where_str}: {} columns (max {ncol}: cafd_id address start end mask value_hex name comment{suffix}",
                raw_cols.len()
            ));
            continue;
        }
        let mut f: Vec<&str> = raw_cols.into_iter().map(str::trim).collect();
        while f.len() < ncol {
            f.push("");
        }
        let (cid, addr, st, en, mask, vhex, name, cmt) =
            (f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7]);

        let mut rng: Vec<(Option<i64>, Option<i64>)> = Vec::new();
        if scoped {
            let spec = f[8];
            if spec.is_empty() {
                errors.push(format!(
                    "{where_str}: versions is empty: every-version names go in names\\*.tsv (versions: 062-, -052, 052-061, 062_010_106, ...)"
                ));
                continue;
            }
            match versions::ranges(spec) {
                Ok(parsed) => {
                    if parsed.is_empty() {
                        errors.push(format!(
                            "{where_str}: versions is empty: every-version names go in names\\*.tsv (versions: 062-, -052, 052-061, 062_010_106, ...)"
                        ));
                        continue;
                    }
                    rng = parsed;
                }
                Err(e) => {
                    errors.push(format!("{where_str}: versions '{spec}': {e}"));
                    continue;
                }
            }
        }

        if !is_hex8_upper(cid) {
            errors.push(format!(
                "{where_str}: cafd_id '{cid}' must be 8 upper-case hex digits"
            ));
        }
        if !is_addr_upper(addr) {
            errors.push(format!(
                "{where_str}: address '{addr}' must be 4 upper-case hex digits (e.g. 3221)"
            ));
        }
        if name.is_empty() && cmt.is_empty() {
            errors.push(format!("{where_str}: needs a name or a comment"));
        }

        let group_row = st.is_empty() && en.is_empty() && mask.is_empty() && vhex.is_empty();
        if !group_row {
            if !(is_digits(st) && (en.is_empty() || is_digits(en))) {
                errors.push(format!("{where_str}: start/end must be byte numbers"));
            } else if !en.is_empty() {
                let s_num = st.parse::<i64>().unwrap_or(0);
                let e_num = en.parse::<i64>().unwrap_or(0);
                if e_num < s_num {
                    errors.push(format!("{where_str}: end < start"));
                }
            }
            if !is_mask_bin(mask) {
                errors.push(format!(
                    "{where_str}: mask '{mask}' must be binary with a trailing b (e.g. 11111111b)"
                ));
            }
            if !vhex.is_empty() && !is_hexv_upper(vhex) {
                errors.push(format!(
                    "{where_str}: value_hex '{vhex}' must be upper-case hex bytes"
                ));
            }
            if name.is_empty() && !vhex.is_empty() {
                errors.push(format!(
                    "{where_str}: comment-only rows must be function rows (no value_hex)"
                ));
            }
        } else if name.is_empty() {
            errors.push(format!("{where_str}: a group row needs a name"));
        }

        if !name.is_empty() && (name.contains('\t') || name.chars().count() > 120) {
            errors.push(format!("{where_str}: name too long"));
        }
        if !name.is_empty() && cmt.is_empty() && vhex.is_empty() {
            warnings.push(format!(
                "{where_str}: no comment - please say where the name comes from"
            ));
        }

        let key: NameKey = (
            cid.to_string(),
            addr.to_string(),
            st.to_string(),
            if en.is_empty() { st } else { en }.to_string(),
            mask.to_string(),
            vhex.to_string(),
        );

        if !name.is_empty() && scoped {
            for r in rng {
                if let Some(prev_list) = scoped_keys.get(&key) {
                    for (prev_r, prev_name, prev_where) in prev_list {
                        if prev_name != name && versions::overlap(r, *prev_r) {
                            errors.push(format!(
                                "{where_str}: '{name}' conflicts with '{prev_name}' at {prev_where} for {}",
                                versions::text(r.0, r.1)
                            ));
                        }
                    }
                }
                scoped_keys.entry(key.clone()).or_default().push((
                    r,
                    name.to_string(),
                    where_str.clone(),
                ));
            }
            continue;
        }

        if !name.is_empty() {
            let rel_norm = rel.replace('/', "\\");
            let lower = rel_norm.starts_with("names\\legacy_")
                || rel_norm.starts_with("names\\cheatsheet");
            if let Some((prev_name, prev_where)) = keys.get(&key) {
                if prev_name != name && !lower {
                    errors.push(format!(
                        "{where_str}: '{name}' conflicts with '{prev_name}' at {prev_where}"
                    ));
                }
            } else {
                keys.insert(key, (name.to_string(), where_str));
            }
        }
    }
}

/// Validate an untrimmed `.tsv.gz` package file (`bmw/`, `transferred/`, `rejected/`, `raw/`, compat).
pub fn check_untrimmed(
    root: &Path,
    path: &Path,
    errors: &mut Vec<String>,
    _warnings: &mut Vec<String>,
) -> usize {
    let rel = relpath(root, path);
    let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if !is_tsv_gz_id_name(fname) {
        errors.push(format!("{rel}: name it <8 upper-case hex CAFD id>.tsv.gz"));
        return 0;
    }

    let versioned = parent_name(path) == "bmw";
    let kinds: &[&str] = if versioned {
        &["G", "F", "V", "R", "S", "D", "W", "X"]
    } else {
        &["G", "F", "V", "R", "S"]
    };

    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            errors.push(format!("{rel}: not a readable gzip file ({e})"));
            return 0;
        }
    };
    let reader = BufReader::new(GzDecoder::new(file));
    let mut n = 0usize;

    for (idx, line_res) in reader.lines().enumerate() {
        let ln = idx + 1;
        let line = match line_res {
            Ok(l) => l,
            Err(e) => {
                errors.push(format!("{rel}: not a readable gzip file ({e})"));
                return n;
            }
        };
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        n += 1;
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        let mut parts: Vec<&str> = trimmed.split('\t').collect();
        while parts.len() < 9 {
            parts.push("");
        }
        let (kind, addr, h, st, en, mask, vhex, name, vers) = (
            parts[0], parts[1], parts[2], parts[3], parts[4], parts[5], parts[6], parts[7],
            parts[8],
        );
        let where_str = format!("{rel}:{ln}");
        let in_kinds = kinds.contains(&kind);

        if matches!(kind, "D" | "W" | "X")
            && in_kinds
            && (vers.is_empty() || !vers.split(',').all(is_version_triple))
        {
            errors.push(format!(
                "{where_str}: a {kind} row ends in the CAFD versions it holds for (008_010_045,008_010_220)"
            ));
        } else if kind == "D" && in_kinds {
            if !is_addr_upper(addr) || !is_hex_lower_len(h, 16) || !name.is_empty() {
                errors.push(format!(
                    "{where_str}: a D row has a 4-hex address, a layout hash and no name"
                ));
            }
            if errors.len() > 50 {
                break;
            }
            continue;
        } else if !in_kinds || !is_addr_upper(addr) || name.is_empty() {
            errors.push(format!(
                "{where_str}: expected {}, a 4-hex address and a name",
                kinds.join("/")
            ));
        } else if kind == "R" && !is_hex_lower_len(name, 12) {
            errors.push(format!(
                "{where_str}: an R row's name is a 12-digit rule print (ocm\\untrimmed.py rule_print)"
            ));
        } else if kind == "S" && !is_version_triple(name) {
            errors.push(format!(
                "{where_str}: an S row's name is the E-Sys Plus reference version (150_130_000)"
            ));
        } else if matches!(kind, "R" | "S") {
            if kind == "R" && (!is_digits(st) || !is_digits(en) || !is_mask_bin(mask)) {
                errors.push(format!(
                    "{where_str}: start/end must be byte numbers and mask like 00000001b"
                ));
            }
            if errors.len() > 50 {
                break;
            }
            continue;
        } else if !(h == "*" && kind == "G") && !is_hex_lower_len(h, 16) {
            errors.push(format!(
                "{where_str}: layout hash must be 16 lower-case hex digits (see ocm\\untrimmed.py)"
            ));
        } else if kind != "G" && (!is_digits(st) || !is_digits(en) || !is_mask_bin(mask)) {
            errors.push(format!(
                "{where_str}: start/end must be byte numbers and mask like 00000001b"
            ));
        } else if matches!(kind, "V" | "X") && !is_hexv_upper(vhex) {
            errors.push(format!(
                "{where_str}: value_hex must be upper-case hex bytes"
            ));
        }

        if has_vin(name).is_some() {
            errors.push(format!(
                "{where_str}: contains something that looks like a VIN: remove it"
            ));
        }
        if errors.len() > 50 {
            break;
        }
    }
    n
}

/// Validate a `raw/byindex/<CAFD id>.tsv.gz` package file.
pub fn check_byindex(root: &Path, path: &Path, errors: &mut Vec<String>) -> usize {
    let rel = relpath(root, path);
    let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if !is_tsv_gz_id_name(fname) {
        errors.push(format!("{rel}: name it <8 upper-case hex CAFD id>.tsv.gz"));
        return 0;
    }

    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            errors.push(format!("{rel}: not a readable gzip file ({e})"));
            return 0;
        }
    };
    let reader = BufReader::new(GzDecoder::new(file));
    let mut n = 0usize;

    for (idx, line_res) in reader.lines().enumerate() {
        let ln = idx + 1;
        let line = match line_res {
            Ok(l) => l,
            Err(e) => {
                errors.push(format!("{rel}: not a readable gzip file ({e})"));
                return n;
            }
        };
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        n += 1;
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        let mut parts: Vec<&str> = trimmed.split('\t').collect();
        while parts.len() < 6 {
            parts.push("");
        }
        let (kind, addr, ref_ver, fn_idx, vhex, name) =
            (parts[0], parts[1], parts[2], parts[3], parts[4], parts[5]);
        let where_str = format!("{rel}:{ln}");

        if !matches!(kind, "H" | "N" | "P" | "A")
            || !is_addr_upper(addr)
            || !is_version_triple(ref_ver)
        {
            errors.push(format!(
                "{where_str}: expected H/N/P/A, a 4-hex address and a reference like 116_064_000"
            ));
        } else if kind != "H" && !is_digits(fn_idx) {
            errors.push(format!("{where_str}: function_index must be a number"));
        } else if matches!(kind, "P" | "A") && !is_hexv_upper(vhex) {
            errors.push(format!(
                "{where_str}: value_hex must be upper-case hex bytes"
            ));
        } else if kind != "A" && name.is_empty() {
            errors.push(format!("{where_str}: missing name"));
        } else if has_vin(name).is_some() {
            errors.push(format!(
                "{where_str}: contains something that looks like a VIN: remove it"
            ));
        }

        if errors.len() > 50 {
            break;
        }
    }
    n
}

fn collect_attrs(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
) -> std::result::Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for attr_res in e.attributes() {
        let attr = attr_res.map_err(|err| err.to_string())?;
        let key = String::from_utf8_lossy(attr.key.local_name().as_ref()).into_owned();
        let val = attr
            .decode_and_unescape_value(reader.decoder())
            .map_err(|err| err.to_string())?
            .into_owned();
        map.insert(key, val);
    }
    Ok(map)
}

/// Validate a contributed XML file (`CafdDefinition` or `FDL` cheat sheet).
pub fn check_xml(
    root: &Path,
    path: &Path,
    errors: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> usize {
    static DEF_NAME_RE: OnceLock<Regex> = OnceLock::new();
    let def_name_re = DEF_NAME_RE.get_or_init(|| {
        Regex::new(r"(?i)^CAFD_([0-9A-F]{8})(?:_([0-9]{3})_([0-9]{3})_([0-9]{3}))?\.xml$").unwrap()
    });

    let rel = relpath(root, path);
    let raw = match fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            errors.push(format!("{rel}: could not read file ({e})"));
            return 0;
        }
    };
    let text = String::from_utf8_lossy(&raw);
    if text.contains("bmw.com/2005/psdz") {
        errors.push(format!(
            "{rel}: looks like a decrypted psdzdata file (BMW's own file) - only definition XMLs or cheat sheets, please"
        ));
        return 0;
    }
    if let Some(vin) = has_vin(&text) {
        errors.push(format!(
            "{rel}: contains something that looks like a VIN ({}...): remove it",
            &vin[..3]
        ));
    }
    if raw.len() > 10_000_000 {
        warnings.push(format!(
            "{rel}: {} MB - very large for a definition file",
            raw.len() / 1_000_000
        ));
    }

    // Parse XML while verifying well-formedness
    let mut reader = Reader::from_str(&text);
    reader.config_mut().check_end_names = true;

    let mut depth = 0usize;
    let mut root_tag: Option<String> = None;
    let mut root_attrs: BTreeMap<String, String> = BTreeMap::new();
    let mut n = 0usize;

    // Context stacks for CafdDefinition and FDL validation
    let mut cafd_def_group_stack: Vec<String> = Vec::new();
    let mut cafd_def_fn_stack: Vec<String> = Vec::new();
    let mut fdl_cafd_stack: Vec<String> = Vec::new();
    let mut fdl_group_stack: Vec<String> = Vec::new();

    // Defer validation diagnostics until well-formedness is verified, or collect as we go
    let mut local_errors: Vec<String> = Vec::new();
    let mut local_warnings: Vec<String> = Vec::new();

    let handle_elem = |tag: &str,
                           attrs: BTreeMap<String, String>,
                           is_empty: bool,
                           root_tag: &mut Option<String>,
                           root_attrs: &mut BTreeMap<String, String>,
                           n: &mut usize,
                           cafd_def_group_stack: &mut Vec<String>,
                           cafd_def_fn_stack: &mut Vec<String>,
                           fdl_cafd_stack: &mut Vec<String>,
                           fdl_group_stack: &mut Vec<String>,
                           local_errors: &mut Vec<String>,
                           local_warnings: &mut Vec<String>| {
        if root_tag.is_none() {
            *root_tag = Some(tag.to_string());
            *root_attrs = attrs;
            return;
        }
        match root_tag.as_deref() {
            Some("CafdDefinition") => match tag {
                "Group" => {
                    let gid = attrs.get("id").cloned().unwrap_or_default();
                    if !is_addr_upper(&gid.to_uppercase()) {
                        let shown = attrs
                            .get("id")
                            .map(|s| format!("'{s}'"))
                            .unwrap_or_else(|| "'None'".to_string());
                        local_errors.push(format!(
                            "{rel}: Group id {shown} must be 4 hex digits"
                        ));
                    }
                    if !is_empty {
                        cafd_def_group_stack.push(gid);
                    }
                }
                "Function" if !cafd_def_group_stack.is_empty() => {
                    *n += 1;
                    let gid = cafd_def_group_stack.last().map(String::as_str).unwrap_or("");
                    let fname = attrs.get("name").cloned().unwrap_or_default();
                    let st_ok = attrs.get("start").and_then(|s| s.parse::<i64>().ok());
                    let en_ok = match attrs.get("end") {
                        Some(e) => e.parse::<i64>().ok(),
                        None => st_ok,
                    };
                    match (st_ok, en_ok) {
                        (Some(s), Some(e)) if e >= s => {}
                        _ => {
                            local_errors.push(format!(
                                "{rel}: {gid}/{fname}: start/end must be byte numbers"
                            ));
                        }
                    }
                    let mk = attrs.get("mask").map(|s| s.trim()).unwrap_or("");
                    if !mk.is_empty() {
                        let hex2 = (1..=2).contains(&mk.len())
                            && mk.bytes().all(|b| b.is_ascii_hexdigit());
                        if !(is_mask_bin(&mk.to_lowercase()) || hex2) {
                            local_errors.push(format!(
                                "{rel}: {gid}/{fname}: mask '{mk}' (use 11111111b)"
                            ));
                        }
                    }
                    if !is_empty {
                        cafd_def_fn_stack.push(fname);
                    }
                }
                "Value" if !cafd_def_fn_stack.is_empty() => {
                    let gid = cafd_def_group_stack.last().map(String::as_str).unwrap_or("");
                    let fname = cafd_def_fn_stack.last().map(String::as_str).unwrap_or("");
                    let code = attrs
                        .get("code")
                        .map(|s| s.to_uppercase())
                        .unwrap_or_default();
                    if !code.is_empty() && !is_hexv_upper(&code) {
                        local_errors.push(format!(
                            "{rel}: {gid}/{fname}: value code '{code}' is not hex bytes"
                        ));
                    }
                }
                _ => {}
            },
            Some("FDL") => match tag {
                "cafd" => {
                    let cid = attrs.get("id").cloned().unwrap_or_default();
                    let valid = (1..=8).contains(&cid.len())
                        && cid.bytes().all(|b| b.is_ascii_hexdigit());
                    if !valid {
                        local_warnings.push(format!(
                            "{rel}: cafd id '{cid}' is not hex (entry skipped)"
                        ));
                    }
                    if !is_empty {
                        fdl_cafd_stack.push(cid);
                    }
                }
                "group" if !fdl_cafd_stack.is_empty() => {
                    let gid = attrs.get("id").cloned().unwrap_or_default();
                    if !is_empty {
                        fdl_group_stack.push(gid);
                    }
                }
                "function" if !fdl_group_stack.is_empty() => {
                    *n += 1;
                    let start = attrs.get("start").map(String::as_str).unwrap_or("");
                    if !is_digits(start) {
                        let cid = fdl_cafd_stack.last().map(String::as_str).unwrap_or("");
                        let gid = fdl_group_stack.last().map(String::as_str).unwrap_or("");
                        local_warnings.push(format!(
                            "{rel}: cafd {cid} group {gid}: function without start (entry skipped)"
                        ));
                    }
                }
                _ => {}
            },
            _ => {}
        }
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let attrs = match collect_attrs(&e, &reader) {
                    Ok(a) => a,
                    Err(err) => {
                        errors.push(format!("{rel}: not well-formed XML ({err})"));
                        return 0;
                    }
                };
                depth += 1;
                handle_elem(
                    &tag,
                    attrs,
                    false,
                    &mut root_tag,
                    &mut root_attrs,
                    &mut n,
                    &mut cafd_def_group_stack,
                    &mut cafd_def_fn_stack,
                    &mut fdl_cafd_stack,
                    &mut fdl_group_stack,
                    &mut local_errors,
                    &mut local_warnings,
                );
            }
            Ok(Event::Empty(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let attrs = match collect_attrs(&e, &reader) {
                    Ok(a) => a,
                    Err(err) => {
                        errors.push(format!("{rel}: not well-formed XML ({err})"));
                        return 0;
                    }
                };
                handle_elem(
                    &tag,
                    attrs,
                    true,
                    &mut root_tag,
                    &mut root_attrs,
                    &mut n,
                    &mut cafd_def_group_stack,
                    &mut cafd_def_fn_stack,
                    &mut fdl_cafd_stack,
                    &mut fdl_group_stack,
                    &mut local_errors,
                    &mut local_warnings,
                );
            }
            Ok(Event::End(e)) => {
                if depth == 0 {
                    errors.push(format!("{rel}: not well-formed XML (unexpected closing tag)"));
                    return 0;
                }
                depth -= 1;
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                match root_tag.as_deref() {
                    Some("CafdDefinition") => match tag.as_str() {
                        "Group" => {
                            cafd_def_group_stack.pop();
                        }
                        "Function" => {
                            cafd_def_fn_stack.pop();
                        }
                        _ => {}
                    },
                    Some("FDL") => match tag.as_str() {
                        "cafd" => {
                            fdl_cafd_stack.pop();
                        }
                        "group" => {
                            fdl_group_stack.pop();
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                errors.push(format!("{rel}: not well-formed XML ({err})"));
                return 0;
            }
            _ => {}
        }
    }

    if depth != 0 || root_tag.is_none() {
        errors.push(format!("{rel}: not well-formed XML (unclosed or missing root element)"));
        return 0;
    }

    let tag = root_tag.unwrap();
    if tag == "CafdDefinition" {
        let cid = root_attrs
            .get("cafdId")
            .map(|s| s.to_uppercase())
            .unwrap_or_default();
        if !is_hex8_upper(&cid) {
            errors.push(format!("{rel}: cafdId '{cid}' must be 8 hex digits"));
        }
        let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let ver = format!(
            "{}_{}_{}",
            root_attrs.get("mainVersion").map(String::as_str).unwrap_or(""),
            root_attrs.get("subVersion").map(String::as_str).unwrap_or(""),
            root_attrs.get("patchVersion").map(String::as_str).unwrap_or("")
        );
        let name_ok = def_name_re.captures(fname).is_some_and(|m| {
            let file_cid = m.get(1).unwrap().as_str().to_uppercase();
            if file_cid != cid {
                return false;
            }
            if let (Some(a), Some(b), Some(c)) = (m.get(2), m.get(3), m.get(4)) {
                format!("{}_{}_{}", a.as_str(), b.as_str(), c.as_str()) == ver
            } else {
                true
            }
        });
        if !name_ok {
            errors.push(format!(
                "{rel}: name it CAFD_{cid}_{ver}.xml (or CAFD_{cid}.xml for every version) so E-Sys can find it"
            ));
        }
        errors.extend(local_errors);
        warnings.extend(local_warnings);

        let has_source = root_attrs
            .get("source")
            .is_some_and(|s| !s.is_empty());
        let has_author = root_attrs
            .get("author")
            .is_some_and(|s| !s.is_empty());
        if !has_source && !has_author {
            warnings.push(format!(
                "{rel}: add source=\"...\" (or author) on <CafdDefinition> - where do the names come from?"
            ));
        }
        if let Some(vers_attr) = root_attrs.get("versions") {
            if let Err(e) = versions::ranges(vers_attr) {
                errors.push(format!("{rel}: versions=\"{vers_attr}\": {e}"));
            }
        }
    } else if tag == "FDL" {
        errors.extend(local_errors);
        warnings.extend(local_warnings);
    } else {
        errors.push(format!(
            "{rel}: root <{tag}> - expected <CafdDefinition> or <FDL> (cheat sheet)"
        ));
    }

    n
}

/// Report name keys that match no datagroup/function/value in a local SQLite definition DB.
pub fn db_report(
    keys: &BTreeMap<NameKey, (String, String)>,
    db_path: &Path,
) -> Result<Vec<String>> {
    let con = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("failed to open DB {}", db_path.display()))?;

    let mut stmt_dg = con.prepare(
        "SELECT 1 FROM datagroup d JOIN cafd c ON c.pk=d.cafd_pk \
         WHERE c.cafd_id=? AND d.address=? LIMIT 1",
    )?;
    let mut stmt_fn = con.prepare(
        "SELECT 1 FROM func f JOIN cafd c ON c.pk=f.cafd_pk \
         WHERE c.cafd_id=? AND f.address=? AND f.start=? AND f.end=? AND f.mask=? LIMIT 1",
    )?;
    let mut stmt_val = con.prepare(
        "SELECT 1 FROM val v JOIN func f ON f.pk=v.func_pk JOIN cafd c ON c.pk=f.cafd_pk \
         WHERE c.cafd_id=? AND f.address=? AND f.start=? AND f.end=? AND f.mask=? AND v.hex=? LIMIT 1",
    )?;

    let mut miss = Vec::new();
    for ((cid, addr, st, en, mask, vhex), (name, where_str)) in keys {
        let found = if st.is_empty() {
            stmt_dg.exists(rusqlite::params![cid, addr])?
        } else if vhex.is_empty() {
            let s_num: i64 = st.parse().unwrap_or(-1);
            let e_num: i64 = en.parse().unwrap_or(-1);
            stmt_fn.exists(rusqlite::params![cid, addr, s_num, e_num, mask])?
        } else {
            let s_num: i64 = st.parse().unwrap_or(-1);
            let e_num: i64 = en.parse().unwrap_or(-1);
            stmt_val.exists(rusqlite::params![cid, addr, s_num, e_num, mask, vhex])?
        };
        if !found {
            miss.push(format!(
                "{where_str}: '{name}' matches nothing in your DB (other series, or a typo?)"
            ));
        }
    }
    Ok(miss)
}

fn sorted_files_with_suffix(dir: &Path, suffix_lower: &str) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.to_ascii_lowercase().ends_with(suffix_lower))
        })
        .collect();
    out.sort();
    out
}

fn sorted_recursive_xmls(dir: &Path) -> Vec<PathBuf> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut out: Vec<PathBuf> = WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("xml"))
        })
        .collect();
    out.sort();
    out
}

/// Validate an explicit list of contribution files relative to `root`.
pub fn check_files(
    root: &Path,
    files: &[PathBuf],
    db_path: Option<&Path>,
    mut out: impl FnMut(&str),
) -> Result<CheckResult> {
    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut keys: BTreeMap<NameKey, (String, String)> = BTreeMap::new();
    let mut scoped_keys: BTreeMap<NameKey, Vec<ScopedEntry>> = BTreeMap::new();

    let mut n_xml = 0usize;
    let mut n_xml_fn = 0usize;
    let mut n_untr = 0usize;
    let mut n_tsv = 0usize;

    for p in files {
        let lower = p.to_string_lossy().to_ascii_lowercase();
        if lower.ends_with(".tsv.gz") && parent_name(p).eq_ignore_ascii_case("byindex") {
            n_untr += check_byindex(root, p, &mut errors);
        } else if lower.ends_with(".tsv.gz") {
            n_untr += check_untrimmed(root, p, &mut errors, &mut warnings);
        } else if lower.ends_with(".xml") {
            n_xml += 1;
            n_xml_fn += check_xml(root, p, &mut errors, &mut warnings);
        } else {
            if lower.ends_with(".tsv") {
                n_tsv += 1;
            }
            check_file(root, p, &mut errors, &mut warnings, &mut keys, &mut scoped_keys);
        }
    }

    for w in &warnings {
        out(&format!("warning: {w}"));
    }
    for e in &errors {
        out(&format!("ERROR: {e}"));
    }
    if n_untr > 0 {
        out(&format!("untrimmed packages: {n_untr} names"));
    }

    let scoped_count: usize = scoped_keys.values().map(Vec::len).sum();
    let scoped_part = if scoped_count > 0 {
        format!(", {scoped_count} version-scoped")
    } else {
        String::new()
    };
    let summary = format!(
        "{n_tsv} names files ({} names{scoped_part}), {n_xml} definition XMLs ({n_xml_fn} functions): {} errors, {} warnings",
        keys.len(),
        errors.len(),
        warnings.len()
    );
    out(&summary);

    if let Some(db) = db_path {
        if db.exists() {
            let miss = db_report(&keys, db)?;
            for m in &miss {
                out(&format!("not found: {m}"));
            }
            let db_name = db.file_name().and_then(|s| s.to_str()).unwrap_or("");
            out(&format!(
                "{}/{} names match your DB ({db_name})",
                keys.len().saturating_sub(miss.len()),
                keys.len()
            ));
        } else {
            out(&format!("no DB at {}; skipped the DB check", db.display()));
        }
    }

    Ok(CheckResult {
        errors,
        warnings,
        summary,
    })
}

/// Run all contribution checks across a repository root (`names/`, `definitions/`).
pub fn check_repo(
    root: &Path,
    db_path: Option<&Path>,
    out: impl FnMut(&str),
) -> Result<CheckResult> {
    let names = root.join("names");
    let contrib = root.join("definitions");
    let untr = contrib.join("untrimmed");
    let tr = untr.join("transferred");
    let raw = tr.join("raw");

    let mut files: Vec<PathBuf> = Vec::new();
    files.extend(sorted_files_with_suffix(&names, ".tsv"));
    files.extend(sorted_files_with_suffix(&names.join("versioned"), ".tsv"));
    files.extend(sorted_files_with_suffix(&names.join("cheatsheet"), ".tsv"));
    files.extend(sorted_recursive_xmls(&contrib));
    files.extend(sorted_files_with_suffix(&untr, ".tsv.gz"));
    files.extend(sorted_files_with_suffix(&untr.join("bmw"), ".tsv.gz"));
    files.extend(sorted_files_with_suffix(&tr, ".tsv.gz"));
    files.extend(sorted_files_with_suffix(&tr.join("rejected"), ".tsv.gz"));
    files.extend(sorted_files_with_suffix(&raw, ".tsv.gz"));
    files.extend(sorted_files_with_suffix(&raw.join("byindex"), ".tsv.gz"));

    check_files(root, &files, db_path, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::untrimmed;
    use tempfile::TempDir;

    const CID: &str = "000017BE";

    fn check_rows(rel: &str, rows: &[&[&str]]) -> Vec<String> {
        let tmp = TempDir::new().unwrap();
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let mut content = String::new();
        for r in rows {
            content.push_str(&r.join("\t"));
            content.push('\n');
        }
        fs::write(&p, content).unwrap();
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        let mut keys = BTreeMap::new();
        let mut scoped = BTreeMap::new();
        check_file(tmp.path(), &p, &mut errors, &mut warnings, &mut keys, &mut scoped);
        errors
    }

    // Ported from tests/test_check_versioned.py :: Check::test_versioned_rows
    #[test]
    fn test_versioned_rows() {
        let ok = [CID, "3070", "0", "0", "00000001b", "", "A", "src", "-052"];
        let ok2 = [CID, "3070", "0", "0", "00000001b", "", "B", "src", "062-"];
        assert!(check_rows("names/versioned/a.tsv", &[&ok, &ok2]).is_empty());

        let overlap = [CID, "3070", "0", "0", "00000001b", "", "B", "src", "050-060"];
        let errs = check_rows("names/versioned/b.tsv", &[&ok, &overlap]);
        assert!(
            errs.iter().any(|e| e.contains("conflicts")),
            "expected conflict error, got {errs:?}"
        );

        let missing_ver = [CID, "3070", "0", "0", "00000001b", "", "A", "src"];
        let errs_empty = check_rows("names/versioned/c.tsv", &[&missing_ver]);
        assert!(
            errs_empty.iter().any(|e| e.contains("versions is empty")),
            "expected empty versions error, got {errs_empty:?}"
        );

        let bad_ver = [CID, "3070", "0", "0", "00000001b", "", "A", "src", "x1"];
        let errs_bad = check_rows("names/versioned/d.tsv", &[&bad_ver]);
        assert!(
            errs_bad.iter().any(|e| e.contains("versions 'x1'")),
            "expected bad versions error, got {errs_bad:?}"
        );
    }

    // Ported from tests/test_check_versioned.py :: Check::test_top_level_files_keep_8_columns
    #[test]
    fn test_top_level_files_keep_8_columns() {
        let row = [CID, "3070", "0", "0", "00000001b", "", "A", "src", "062-"];
        let errs = check_rows("names/e.tsv", &[&row]);
        assert!(
            errs.iter().any(|e| e.contains("names\\versioned\\")),
            "expected versioned hint error, got {errs:?}"
        );
    }

    // Ported from tests/test_versioned_pack.py :: test_check_names_accepts_versions_in_bmw_only
    #[test]
    fn test_check_untrimmed_versions_in_bmw_only() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let mut pack = untrimmed::PackData::default();
        let h = untrimmed::layout_hash(&[(0, 0, "00000001b"), (0, 0, "00000010b")]);
        let mut g = untrimmed::PackGroup::default();
        g.versions.insert("001_000_001".into());
        g.versions.insert("001_000_005".into());
        g.functions
            .insert((0, 0, "00000010b".into()), "NEW_NAME".into());
        let mut ch = BTreeMap::new();
        ch.insert("OLD_NAME".into(), vec!["001_000_001".into()]);
        ch.insert("NEW_NAME".into(), vec!["001_000_005".into()]);
        g.versioned_functions
            .insert((0, 0, "00000010b".into()), ch);
        pack.groups.insert(("3000".into(), h), g);

        let bmw_path = untrimmed::pack_dir(root).join("00002458.tsv.gz");
        untrimmed::save_pack(&bmw_path, &pack).unwrap();

        let mut errs = Vec::new();
        let mut warns = Vec::new();
        check_untrimmed(root, &bmw_path, &mut errs, &mut warns);
        assert!(errs.is_empty(), "unexpected errors in bmw/: {errs:?}");

        let elsewhere = root.join("elsewhere").join("00002458.tsv.gz");
        fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
        fs::copy(&bmw_path, &elsewhere).unwrap();
        check_untrimmed(root, &elsewhere, &mut errs, &mut warns);
        assert!(!errs.is_empty(), "expected errors outside bmw/");
    }

    #[test]
    fn test_has_vin_and_xml_checks() {
        assert_eq!(
            has_vin("Car WBA5R1C50LFH12345 coding").as_deref(),
            Some("WBA5R1C50LFH12345")
        );
        // German 17-letter identifier without digits is NOT a VIN
        assert!(has_vin("TEMPERATURWARNUNG").is_none());
        // Pure hex (no letter G..=Z) is NOT a VIN
        assert!(has_vin("0123456789ABCDEF0").is_none());
        // Contains forbidden letters I / O / Q -> NOT a VIN
        assert!(has_vin("WBA5I1C50LFH12345").is_none());
        assert!(has_vin("WBA5O1C50LFH12345").is_none());
        assert!(has_vin("WBA5Q1C50LFH12345").is_none());
        // 18 chars -> NOT a VIN
        assert!(has_vin("WBA5R1C50LFH123456").is_none());
        // Only 3 digits -> NOT a VIN
        assert!(has_vin("WBAA1B2C3DEFGHJKL").is_none());

        // Decrypted psdzdata XML rejected
        let tmp = TempDir::new().unwrap();
        let psdz = tmp.path().join("definitions").join("leak.xml");
        fs::create_dir_all(psdz.parent().unwrap()).unwrap();
        fs::write(
            &psdz,
            "<caf xmlns=\"http://bmw.com/2005/psdz.data.caf\"></caf>",
        )
        .unwrap();
        let mut errs = Vec::new();
        let mut warns = Vec::new();
        check_xml(tmp.path(), &psdz, &mut errs, &mut warns);
        assert!(errs.iter().any(|e| e.contains("decrypted psdzdata")));

        // Valid CafdDefinition XML passes
        let def_path = tmp
            .path()
            .join("definitions")
            .join("CAFD_000017BE_001_002_003.xml");
        fs::write(
            &def_path,
            "<CafdDefinition cafdId=\"000017BE\" mainVersion=\"001\" subVersion=\"002\" patchVersion=\"003\" source=\"test\">\
             <Group id=\"3000\"><Function name=\"FOO\" start=\"0\" end=\"0\" mask=\"00000001b\"><Value code=\"01\" label=\"aktiv\"/></Function></Group>\
             </CafdDefinition>",
        )
        .unwrap();
        errs.clear();
        warns.clear();
        let count = check_xml(tmp.path(), &def_path, &mut errs, &mut warns);
        assert_eq!(count, 1);
        assert!(errs.is_empty(), "unexpected xml errors: {errs:?}");
        assert!(warns.is_empty(), "unexpected xml warnings: {warns:?}");
    }

    #[test]
    fn test_cross_file_priority_legacy_and_cheatsheet() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("names/cheatsheet")).unwrap();
        fs::write(
            root.join("names/a_main.tsv"),
            format!("{CID}\t3000\t0\t0\t00000001b\t\tMAIN_NAME\tsrc\n"),
        )
        .unwrap();
        fs::write(
            root.join("names/legacy_old.tsv"),
            format!("{CID}\t3000\t0\t0\t00000001b\t\tLEGACY_NAME\tsrc\n"),
        )
        .unwrap();
        fs::write(
            root.join("names/cheatsheet/sheet.tsv"),
            format!("{CID}\t3000\t0\t0\t00000001b\t\tSHEET_NAME\tsrc\n"),
        )
        .unwrap();

        let res = check_repo(root, None, |_| {}).unwrap();
        assert!(
            res.errors.is_empty(),
            "legacy/cheatsheet should not conflict with main names: {:?}",
            res.errors
        );

        // Two top-level non-legacy files with different names MUST conflict
        fs::write(
            root.join("names/b_other.tsv"),
            format!("{CID}\t3000\t0\t0\t00000001b\t\tOTHER_NAME\tsrc\n"),
        )
        .unwrap();
        let res2 = check_repo(root, None, |_| {}).unwrap();
        assert!(
            res2.errors.iter().any(|e| e.contains("conflicts")),
            "expected conflict error, got {:?}",
            res2.errors
        );
    }

    #[test]
    fn test_smoke_real_repo_check_repo() {
        // crates/ocm-core -> ../.. = repo root (OpenCAFDMap)
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest_dir
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root");
        assert!(
            repo_root.join("names").is_dir() && repo_root.join("definitions").is_dir(),
            "expected real repo root at {}",
            repo_root.display()
        );
        let mut lines = Vec::new();
        let res = check_repo(repo_root, None, |l| lines.push(l.to_string())).unwrap();
        for l in &lines {
            println!("CHECK: {l}");
        }
        assert!(
            res.errors.is_empty(),
            "real repo check_repo reported errors: {:?}",
            res.errors
        );
        assert!(res.summary.contains("0 errors"), "summary: {}", res.summary);
    }

    #[test]
    fn test_db_report_matches_and_misses() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("names")).unwrap();
        fs::write(
            root.join("names/test.tsv"),
            format!(
                "{CID}\t3000\t\t\t\t\tGRP\tsrc\n\
                 {CID}\t3000\t0\t0\t00000001b\t\tFN_OK\tsrc\n\
                 {CID}\t3000\t9\t9\t00000001b\t\tFN_MISS\tsrc\n\
                 {CID}\t3000\t0\t0\t00000001b\t01\tVAL_OK\tsrc\n"
            ),
        )
        .unwrap();

        let db_path = root.join("defs.sqlite");
        {
            let con = Connection::open(&db_path).unwrap();
            con.execute_batch(
                "CREATE TABLE cafd(pk INTEGER PRIMARY KEY, cafd_id TEXT);
                 CREATE TABLE datagroup(pk INTEGER PRIMARY KEY, cafd_pk INT, address TEXT);
                 CREATE TABLE func(pk INTEGER PRIMARY KEY, cafd_pk INT, dg_pk INT, address TEXT, start INT, end INT, mask TEXT);
                 CREATE TABLE val(pk INTEGER PRIMARY KEY, func_pk INT, hex TEXT);
                 INSERT INTO cafd VALUES(1, '000017BE');
                 INSERT INTO datagroup VALUES(1, 1, '3000');
                 INSERT INTO func VALUES(1, 1, 1, '3000', 0, 0, '00000001b');
                 INSERT INTO val VALUES(1, 1, '01');",
            )
            .unwrap();
        }

        let mut lines = Vec::new();
        let res = check_repo(root, Some(&db_path), |l| lines.push(l.to_string())).unwrap();
        assert!(res.errors.is_empty(), "{:?}", res.errors);
        assert!(lines.iter().any(|l| l.contains("not found:") && l.contains("FN_MISS")));
        assert!(lines.iter().any(|l| l.contains("3/4 names match your DB (defs.sqlite)")));
    }
}
