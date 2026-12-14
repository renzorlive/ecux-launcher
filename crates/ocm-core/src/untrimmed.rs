//! Untrimmed names, packed by datagroup layout.
//!
//! Direct port of `ocm/untrimmed.py`: layout hashes, field/transfer/rejected indexes,
//! versioned BMW name selection (`pick`), deterministic `.tsv.gz` I/O, and maintainer
//! packing/realign/vet/compat/stats pipelines.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use md5::{Digest, Md5};
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use walkdir::WalkDir;

pub use crate::constants::{
    esysplus_name_note, mark, unmark, versions_note, DIFFERS, ESYSPLUS_NAME_NOTE_PREFIX, POS_MARK,
    POS_NOTE, TRANSFER_NOTE, UNVERIFIED, VALUES_NOTE, VERSIONS_NOTE_PREFIX,
};

/// Maximum number of value codes for a function to be treated as a flag / reserved bit.
pub const FLAG_CODES: usize = 2;

/// Minimum share of evidence functions that must fit a candidate layout for `realign()`.
pub const REF_FIT: f64 = 0.95;

/// Header line for untrimmed package `.tsv.gz` files (`bmw/`, `transferred/`, `raw/`, compat).
pub const HEADER: &str = "# kind\taddress\tlayout_hash\tstart\tend\tmask\tvalue_hex\tname\n";

/// Header line for `transferred/rejected/<id>.tsv.gz`.
pub const REJECTED_HEADER: &str =
    "# kind\taddress\tlayout_hash\tstart\tend\tmask\tvalue_hex\tname\treason\n";

/// Header line for `transferred/raw/byindex/<id>.tsv.gz`.
pub const BYINDEX_HEADER: &str = "# kind\taddress\treference\tfunction_index\tvalue_hex\tname\n";

/// Field identity within a datagroup: `(start, end, norm_mask)`.
pub type FieldKey = (i64, i64, String);

/// Value identity within a datagroup: `(start, end, norm_mask, value_hex)`.
pub type ValueKey = (i64, i64, String, String);

/// Group layout identity: `(address, layout_hash)`.
pub type GroupKey = (String, String);

/// One field's layout tuple in `cache_layouts`: `(field_key, value_codes, rule_prints)`.
pub type LayoutFunc = (FieldKey, BTreeSet<String>, BTreeSet<String>);

/// Layouts for a single CAFD id: `address -> layout_hash -> ordered functions`.
/// Layouts per address in first-seen order (DB order, then version order), like Python's dict: `realign` picks the
/// first of equally good reference layouts, so the order is part of the result.
pub type CafdLayouts = HashMap<String, indexmap::IndexMap<String, Vec<LayoutFunc>>>;

/// Row tuple for `transferred/rejected/<id>.tsv.gz`:
/// `(kind, addr, hash, start, end, mask, value_hex, name, reason)`.
pub type RejectedRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
);

// ------------------------------------------------------------------ directory helpers

pub fn compat_dir(root: &Path) -> PathBuf {
    root.join("definitions").join("untrimmed")
}

pub fn pack_dir(root: &Path) -> PathBuf {
    compat_dir(root).join("bmw")
}

pub fn transferred_dir(root: &Path) -> PathBuf {
    compat_dir(root).join("transferred")
}

pub fn rejected_dir(root: &Path) -> PathBuf {
    transferred_dir(root).join("rejected")
}

pub fn raw_dir(root: &Path) -> PathBuf {
    transferred_dir(root).join("raw")
}

pub fn byindex_dir(root: &Path) -> PathBuf {
    raw_dir(root).join("byindex")
}

// ------------------------------------------------------------------ helpers & hashing

/// Normalise a bitmask string identically to `ocm/untrimmed.py::norm_mask` and `agent.js`.
///
/// - `[01]+b` (case-insensitive) -> lowercase
/// - 1-2 hex digits -> 8-bit binary + `'b'` (`"FF"` -> `"11111111b"`)
/// - anything else -> lowercase
pub fn norm_mask(m: &str) -> String {
    let s = m.trim();
    if s.len() >= 2
        && (s.ends_with('b') || s.ends_with('B'))
        && s[..s.len() - 1].bytes().all(|b| b == b'0' || b == b'1')
    {
        return s.to_ascii_lowercase();
    }
    if (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        if let Ok(v) = u8::from_str_radix(s, 16) {
            return format!("{v:08b}b");
        }
    }
    s.to_lowercase()
}

/// Compute a datagroup layout hash: `";"`-joined `"{start}:{end}:{norm_mask(mask)}"`,
/// MD5 of ASCII bytes, first 16 lowercase hex chars.
pub fn layout_hash(funcs: &[(i64, i64, &str)]) -> String {
    let mut s = String::new();
    for (idx, (st, en, mk)) in funcs.iter().enumerate() {
        if idx > 0 {
            s.push(';');
        }
        s.push_str(&format!("{st}:{en}:{}", norm_mask(mk)));
    }
    let digest = Md5::digest(s.as_bytes());
    hex::encode(digest)[..16].to_string()
}

fn layout_hash_owned(funcs: &[FieldKey]) -> String {
    let refs: Vec<(i64, i64, &str)> = funcs
        .iter()
        .map(|(st, en, mk)| (*st, *en, mk.as_str()))
        .collect();
    layout_hash(&refs)
}

/// Compute the coding-rule fingerprint of one function:
/// sorted `[(value_hex, rule_text)]` formatted as `"{HEX}={rule}"` joined by `";"`,
/// MD5 of UTF-8 bytes, first 12 lowercase hex chars.
pub fn rule_print(pairs: &[(String, String)]) -> String {
    let mut sorted: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(h, r)| (h.as_str(), r.as_str()))
        .collect();
    sorted.sort_unstable();
    let mut s = String::new();
    for (idx, (h, r)) in sorted.iter().enumerate() {
        if idx > 0 {
            s.push(';');
        }
        s.push_str(&h.to_uppercase());
        s.push('=');
        s.push_str(r);
    }
    let digest = Md5::digest(s.as_bytes());
    hex::encode(digest)[..12].to_string()
}

/// Exact port of `ocm/untrimmed.py::placeholder()`.
pub fn is_placeholder(name: &str) -> bool {
    let n = name.trim();
    if n.is_empty()
        || matches!(n, "." | "UNKNOWN" | "value" | "custom_wert")
        || n.starts_with("UnknowParam")
        || n.ends_with(POS_MARK.trim())
    {
        return true;
    }
    if let Some(rest) = n.strip_prefix("wert_") {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
    }
    if let Some(rest) = n.strip_prefix("Group_") {
        if rest.len() == 4 && rest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return true;
        }
    }
    false
}

/// Strip `wert_NN` prefix and `[hint]` suffix from a value label, returning `""` for placeholders.
pub fn value_name(label: &str) -> String {
    static WERT_RE: OnceLock<Regex> = OnceLock::new();
    let re = WERT_RE.get_or_init(|| {
        Regex::new(r"^\*?\s*wert_[0-9]+\s*(.*?)\s*(?:\[[^\]]*\])?$").unwrap()
    });
    let n = if let Some(caps) = re.captures(label) {
        caps.get(1).map_or("", |m| m.as_str()).trim()
    } else {
        label.trim()
    };
    if is_placeholder(n) {
        String::new()
    } else {
        n.to_string()
    }
}

fn is_version_str(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 11
        && b[3] == b'_'
        && b[7] == b'_'
        && b[0..3].iter().all(|c| c.is_ascii_digit())
        && b[4..7].iter().all(|c| c.is_ascii_digit())
        && b[8..11].iter().all(|c| c.is_ascii_digit())
}

/// Encode `'008_010_220'` -> `8_010_220`.
pub fn vkey(ver: &str) -> i64 {
    let mut parts = ver.split('_').map(|x| x.parse::<i64>().unwrap_or(0));
    let a = parts.next().unwrap_or(0);
    let b = parts.next().unwrap_or(0);
    let c = parts.next().unwrap_or(0);
    crate::versions::key(a, b, c)
}

/// Parse a comma-separated list of `mmm_sss_ppp` CAFD versions.
pub fn parse_versions(text: &str) -> BTreeSet<String> {
    text.split(',')
        .map(str::trim)
        .filter(|v| is_version_str(v))
        .map(ToString::to_string)
        .collect()
}

fn vtext<'a>(vers: impl IntoIterator<Item = &'a String>) -> String {
    let mut v: Vec<&'a String> = vers.into_iter().collect();
    v.sort_by(|a, b| vkey(a).cmp(&vkey(b)).then_with(|| a.cmp(b)));
    v.dedup();
    v.into_iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(",")
}

fn merge_version_vec(target: &mut Vec<String>, new_vers: impl IntoIterator<Item = String>) {
    let mut set: BTreeSet<String> = target.drain(..).collect();
    set.extend(new_vers);
    let mut v: Vec<String> = set.into_iter().collect();
    v.sort_by(|a, b| vkey(a).cmp(&vkey(b)).then_with(|| a.cmp(b)));
    *target = v;
}

fn clean_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ------------------------------------------------------------------ pack data structures

/// One packaged datagroup layout (`(address, layout_hash)`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackGroup {
    /// Group name (`G` row).
    pub group_name: Option<String>,
    /// Function names (`F` rows): `(start, end, mask) -> name`.
    pub functions: BTreeMap<FieldKey, String>,
    /// Value names (`V` rows): `(start, end, mask, value_hex) -> name`.
    pub values: BTreeMap<ValueKey, String>,
    /// Coding-rule prints (`R` rows): `(start, end, mask) -> set of rule prints`.
    pub rules: BTreeMap<FieldKey, BTreeSet<String>>,
    /// E-Sys Plus reference version (`S` row).
    pub reference: Option<String>,
    /// CAFD versions this layout was packed from (`D` rows, `bmw/` only).
    pub versions: BTreeSet<String>,
    /// Version-specific function names (`W` rows, `bmw/` only): `field_key -> {name -> versions}`.
    pub versioned_functions: BTreeMap<FieldKey, BTreeMap<String, Vec<String>>>,
    /// Version-specific value names (`X` rows, `bmw/` only): `value_key -> {name -> versions}`.
    pub versioned_values: BTreeMap<ValueKey, BTreeMap<String, Vec<String>>>,
}

/// Contents of one `<CAFD_ID>.tsv.gz` package file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackData {
    /// `(address, layout_hash) -> PackGroup`.
    pub groups: BTreeMap<GroupKey, PackGroup>,
    /// `address -> group_name` for `G` rows with `layout_hash == "*"`.
    pub fallback: BTreeMap<String, String>,
}

/// One candidate entry in [`FieldIndex`] (from BMW's own untrimmed pack).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldEntry {
    pub name: String,
    pub values: HashMap<String, String>,
}

/// Field-position fallback index: `(address, start, end, mask) -> candidates`.
pub type FieldIndex = HashMap<(String, i64, i64, String), Vec<FieldEntry>>;

/// One candidate entry in [`TransferIndex`] (from realigned E-Sys Plus pack).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferEntry {
    pub name: String,
    pub values: HashMap<String, String>,
    pub rules: HashSet<String>,
}

/// Transferred field-match index: `(address, start, end, mask) -> candidates`.
pub type TransferIndex = HashMap<(String, i64, i64, String), Vec<TransferEntry>>;

/// Index of E-Sys Plus names rejected because BMW's own name differs:
/// `(address, (start, end, norm_mask)) -> {bmw_name_upper -> esysplus_name}`.
pub type RejectedIndex = HashMap<(String, FieldKey), HashMap<String, String>>;

/// One entry in `raw/byindex/<id>.tsv.gz`: E-Sys Plus's reference read by function index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ByIndexEntry {
    pub group_name: Option<String>,
    pub func_names: BTreeMap<usize, String>,
    pub param_names: BTreeMap<usize, BTreeMap<String, String>>,
    pub absent: BTreeMap<usize, BTreeSet<String>>,
}

/// Contents of `raw/byindex/<id>.tsv.gz`: `(address, reference) -> ByIndexEntry`.
pub type ByIndexData = BTreeMap<(String, String), ByIndexEntry>;

// ------------------------------------------------------------------ versioned name selection

/// Select the name for CAFD `version` (`mmm_sss_ppp`) from a `W`/`X` choices map and `F`/`V` default.
///
/// Returns `(chosen_name, proven, near_version)`:
/// - `choices` empty -> `(default, true, None)`
/// - `version` listed under a choice (checked in sorted name order) -> `(name, true, None)`
/// - `default` not in `choices`, or no choice carries any versions -> `(default, false, None)`
/// - otherwise -> nearest listed version's name (`|vkey diff|`, older version wins ties, then
///   version string, then name) with `proven = false` and `near_version = Some(near)`.
pub fn pick(
    choices: &BTreeMap<String, Vec<String>>,
    default: Option<&str>,
    version: &str,
) -> (String, bool, Option<String>) {
    if choices.is_empty() {
        return (default.unwrap_or("").to_string(), true, None);
    }
    for (n, vs) in choices {
        if vs.iter().any(|v| v == version) {
            return (n.clone(), true, None);
        }
    }
    let default_outside = default.is_some_and(|d| !choices.contains_key(d));
    let any_versions = choices.values().any(|vs| !vs.is_empty());
    if default_outside || !any_versions {
        return (default.unwrap_or("").to_string(), false, None);
    }
    let k = vkey(version);
    let mut best: Option<(i64, bool, &str, &str)> = None;
    for (n, vs) in choices {
        for v in vs {
            let vk = vkey(v);
            let cand = ((vk - k).abs(), vk > k, v.as_str(), n.as_str());
            if best.is_none_or(|b| cand < b) {
                best = Some(cand);
            }
        }
    }
    let (_, _, near, n) = best.expect("any_versions was true");
    (n.to_string(), false, Some(near.to_string()))
}

// ------------------------------------------------------------------ field / transfer / rejected indexes

/// Build a [`FieldIndex`] from a BMW untrimmed [`PackData`].
///
/// `W` rows contribute all their names so fields renamed across versions never falsely agree.
pub fn field_index(pack: &PackData) -> FieldIndex {
    let mut idx: FieldIndex = HashMap::new();
    for ((addr, _h), g) in &pack.groups {
        let mut vals_owned: HashMap<FieldKey, HashMap<String, String>> = HashMap::new();
        for ((st, en, mk, vh), vn) in &g.values {
            vals_owned
                .entry((*st, *en, mk.clone()))
                .or_default()
                .insert(vh.to_uppercase(), vn.clone());
        }
        for (k, n) in &g.functions {
            let vmap = vals_owned.get(k).cloned().unwrap_or_default();
            let full_key = (addr.clone(), k.0, k.1, k.2.clone());
            idx.entry(full_key.clone()).or_default().push(FieldEntry {
                name: n.clone(),
                values: vmap.clone(),
            });
            if let Some(w_choices) = g.versioned_functions.get(k) {
                for other in w_choices.keys() {
                    if other != n {
                        idx.entry(full_key.clone()).or_default().push(FieldEntry {
                            name: other.clone(),
                            values: vmap.clone(),
                        });
                    }
                }
            }
        }
    }
    idx
}

/// Match a function by exact field position against BMW's untrimmed index.
///
/// Candidate layouts are those naming NO value code outside `codes`. All candidates must agree
/// on the function name; value names are kept only where all candidates agree.
pub fn field_match(
    idx: &FieldIndex,
    addr: &str,
    start: i64,
    end: i64,
    mask: &str,
    codes: &HashSet<String>,
) -> Option<(String, HashMap<String, String>)> {
    let hexes: HashSet<String> = codes.iter().map(|h| h.to_uppercase()).collect();
    let entries = idx.get(&(addr.to_string(), start, end, norm_mask(mask)))?;
    let cand: Vec<&FieldEntry> = entries
        .iter()
        .filter(|e| e.values.keys().all(|vh| hexes.contains(vh)))
        .collect();
    if cand.is_empty() {
        return None;
    }
    let first_name = &cand[0].name;
    if cand.iter().any(|e| &e.name != first_name) {
        return None;
    }
    let mut vals: HashMap<String, String> = HashMap::new();
    let mut clash: HashSet<String> = HashSet::new();
    for e in &cand {
        for (vh, vn) in &e.values {
            match vals.get(vh) {
                Some(existing) if existing != vn => {
                    clash.insert(vh.clone());
                }
                None => {
                    vals.insert(vh.clone(), vn.clone());
                }
                _ => {}
            }
        }
    }
    for c in &clash {
        vals.remove(c);
    }
    Some((first_name.clone(), vals))
}

/// Build a [`TransferIndex`] from a realigned transferred [`PackData`].
pub fn transfer_index(pack: &PackData) -> TransferIndex {
    let mut idx: TransferIndex = HashMap::new();
    for ((addr, _h), g) in &pack.groups {
        let mut vals_owned: HashMap<FieldKey, HashMap<String, String>> = HashMap::new();
        for ((st, en, mk, vh), vn) in &g.values {
            vals_owned
                .entry((*st, *en, mk.clone()))
                .or_default()
                .insert(vh.to_uppercase(), vn.clone());
        }
        for (k, n) in &g.functions {
            let vmap = vals_owned.get(k).cloned().unwrap_or_default();
            let rules: HashSet<String> = g
                .rules
                .get(k)
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default();
            idx.entry((addr.clone(), k.0, k.1, k.2.clone()))
                .or_default()
                .push(TransferEntry {
                    name: n.clone(),
                    values: vmap,
                    rules,
                });
        }
    }
    idx
}

/// Match a function by exact field against realigned transferred packs (without rule print:
/// requires `codes.len() > FLAG_CODES`).
pub fn transfer_match(
    idx: &TransferIndex,
    addr: &str,
    start: i64,
    end: i64,
    mask: &str,
    codes: &HashSet<String>,
) -> Option<(String, HashMap<String, String>)> {
    transfer_match_with_rule(idx, addr, start, end, mask, codes, None)
}

/// Match a function by exact field against realigned transferred packs, optionally supplying
/// a coding-rule print `rprint` for functions with `<= FLAG_CODES` value codes.
pub fn transfer_match_with_rule(
    idx: &TransferIndex,
    addr: &str,
    start: i64,
    end: i64,
    mask: &str,
    codes: &HashSet<String>,
    rprint: Option<&str>,
) -> Option<(String, HashMap<String, String>)> {
    let hexes: HashSet<String> = codes.iter().map(|h| h.to_uppercase()).collect();
    let entries = idx.get(&(addr.to_string(), start, end, norm_mask(mask)))?;
    let cand: Vec<&TransferEntry> = entries
        .iter()
        .filter(|e| {
            hexes.iter().all(|h| e.values.contains_key(h))
                && (hexes.len() > FLAG_CODES || rprint.is_some_and(|rp| e.rules.contains(rp)))
        })
        .collect();
    if cand.is_empty() {
        return None;
    }
    let first_upper = cand[0].name.to_uppercase();
    if cand.iter().any(|e| e.name.to_uppercase() != first_upper) {
        return None;
    }
    let mut vals: HashMap<String, String> = HashMap::new();
    for e in &cand {
        for x in &hexes {
            if let Some(vn) = e.values.get(x) {
                vals.entry(x.clone()).or_insert_with(|| vn.clone());
            }
        }
    }
    Some((cand[0].name.clone(), vals))
}

/// Load a rejected-names index from `transferred/rejected/<id>.tsv.gz`.
///
/// Only `F` rows whose rejection reason starts with [`DIFFERS`] are indexed.
pub fn rejected_index(path: &Path) -> Result<RejectedIndex> {
    let mut out: RejectedIndex = HashMap::new();
    for (kind, a, _h, st, en, mk, _vh, name, reason) in load_rejected(path)? {
        if kind == "F"
            && !st.is_empty()
            && !en.is_empty()
            && st.bytes().all(|b| b.is_ascii_digit())
            && en.bytes().all(|b| b.is_ascii_digit())
        {
            if let Some(rest) = reason.strip_prefix(DIFFERS) {
                let s: i64 = st.parse()?;
                let e: i64 = en.parse()?;
                let slot = out.entry((a, (s, e, norm_mask(&mk)))).or_default();
                for own in rest.split(" / ") {
                    slot.entry(own.trim().to_uppercase())
                        .or_insert_with(|| name.clone());
                }
            }
        }
    }
    Ok(out)
}

/// Look up E-Sys Plus's rejected alternative name for a BMW-named field.
pub fn esysplus_name(
    rej: &RejectedIndex,
    addr: &str,
    start: i64,
    end: i64,
    mask: &str,
    bmw_name: &str,
) -> Option<String> {
    rej.get(&(addr.to_string(), (start, end, norm_mask(mask))))?
        .get(&unmark(bmw_name).to_uppercase())
        .cloned()
}

// ------------------------------------------------------------------ .tsv.gz reading & writing

fn write_deterministic_gz(path: &Path, payload: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let file =
        File::create(path).with_context(|| format!("failed to create {}", path.display()))?;
    // Same bytes as Python's gzip.GzipFile(path, "wb", compresslevel=9, mtime=0): the header carries the file name
    // without ".gz" (FNAME) and flate2 runs on zlib (feature "zlib" in Cargo.toml), so a Rust re-pack changes no
    // sha256 in definitions.json unless the rows change.
    let fname = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let fname = fname.strip_suffix(".gz").unwrap_or(&fname).to_string();
    let mut gz = GzBuilder::new()
        .filename(fname.into_bytes())
        .mtime(0)
        .write(file, Compression::best());
    gz.write_all(payload)?;
    gz.finish()?;
    Ok(())
}

/// Read an untrimmed package `.tsv.gz` file (`G`/`F`/`V`/`R`/`S`/`D`/`W`/`X` rows + 9th column).
///
/// Returns an empty [`PackData`] if `path` does not exist.
pub fn load_pack(path: &Path) -> Result<PackData> {
    let mut data = PackData::default();
    if !path.exists() {
        return Ok(data);
    }
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let reader = BufReader::new(GzDecoder::new(file));
    for line_res in reader.lines() {
        let line = line_res.with_context(|| format!("failed to read {}", path.display()))?;
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let mut parts = line.trim_end_matches(&['\r', '\n'][..]).split('\t');
        let kind = parts.next().unwrap_or("");
        let addr = parts.next().unwrap_or("");
        let h = parts.next().unwrap_or("");
        let st = parts.next().unwrap_or("");
        let en = parts.next().unwrap_or("");
        let mk = parts.next().unwrap_or("");
        let vh = parts.next().unwrap_or("");
        let name = parts.next().unwrap_or("");
        let vers = parts.next().unwrap_or("");

        match kind {
            "G" => {
                if h == "*" {
                    data.fallback.insert(addr.to_string(), name.to_string());
                } else {
                    data.groups
                        .entry((addr.to_string(), h.to_string()))
                        .or_default()
                        .group_name = Some(name.to_string());
                }
            }
            "F" => {
                let s: i64 = st.parse().with_context(|| format!("bad start '{st}'"))?;
                let e: i64 = en.parse().with_context(|| format!("bad end '{en}'"))?;
                data.groups
                    .entry((addr.to_string(), h.to_string()))
                    .or_default()
                    .functions
                    .insert((s, e, mk.to_string()), name.to_string());
            }
            "V" => {
                let s: i64 = st.parse().with_context(|| format!("bad start '{st}'"))?;
                let e: i64 = en.parse().with_context(|| format!("bad end '{en}'"))?;
                data.groups
                    .entry((addr.to_string(), h.to_string()))
                    .or_default()
                    .values
                    .insert((s, e, mk.to_string(), vh.to_string()), name.to_string());
            }
            "R" => {
                let s: i64 = st.parse().with_context(|| format!("bad start '{st}'"))?;
                let e: i64 = en.parse().with_context(|| format!("bad end '{en}'"))?;
                data.groups
                    .entry((addr.to_string(), h.to_string()))
                    .or_default()
                    .rules
                    .entry((s, e, mk.to_string()))
                    .or_default()
                    .insert(name.to_string());
            }
            "S" => {
                data.groups
                    .entry((addr.to_string(), h.to_string()))
                    .or_default()
                    .reference = Some(name.to_string());
            }
            "D" => {
                data.groups
                    .entry((addr.to_string(), h.to_string()))
                    .or_default()
                    .versions
                    .extend(parse_versions(vers));
            }
            "W" => {
                let s: i64 = st.parse().with_context(|| format!("bad start '{st}'"))?;
                let e: i64 = en.parse().with_context(|| format!("bad end '{en}'"))?;
                let slot = data
                    .groups
                    .entry((addr.to_string(), h.to_string()))
                    .or_default()
                    .versioned_functions
                    .entry((s, e, mk.to_string()))
                    .or_default()
                    .entry(name.to_string())
                    .or_default();
                merge_version_vec(slot, parse_versions(vers));
            }
            "X" => {
                let s: i64 = st.parse().with_context(|| format!("bad start '{st}'"))?;
                let e: i64 = en.parse().with_context(|| format!("bad end '{en}'"))?;
                let slot = data
                    .groups
                    .entry((addr.to_string(), h.to_string()))
                    .or_default()
                    .versioned_values
                    .entry((s, e, mk.to_string(), vh.to_string()))
                    .or_default()
                    .entry(name.to_string())
                    .or_default();
                merge_version_vec(slot, parse_versions(vers));
            }
            _ => {}
        }
    }
    Ok(data)
}

/// Write a [`PackData`] deterministically to `path` (`mtime=0`, `Compression::best()`, sorted rows).
pub fn save_pack(path: &Path, pack: &PackData) -> Result<usize> {
    let mut rows: Vec<String> = Vec::new();
    for (a, n) in &pack.fallback {
        rows.push(format!("G\t{a}\t*\t\t\t\t\t{n}"));
    }
    for ((a, h), g) in &pack.groups {
        if let Some(s) = g.reference.as_deref().filter(|s| !s.is_empty()) {
            rows.push(format!("S\t{a}\t{h}\t\t\t\t\t{s}"));
        }
        if let Some(gn) = g.group_name.as_deref().filter(|s| !s.is_empty()) {
            rows.push(format!("G\t{a}\t{h}\t\t\t\t\t{gn}"));
        }
        if !g.versions.is_empty() {
            rows.push(format!("D\t{a}\t{h}\t\t\t\t\t\t{}", vtext(&g.versions)));
        }
        for ((st, en, mk), n) in &g.functions {
            rows.push(format!("F\t{a}\t{h}\t{st}\t{en}\t{mk}\t\t{n}"));
        }
        for ((st, en, mk), ch) in &g.versioned_functions {
            for (n, vs) in ch {
                if !vs.is_empty() {
                    rows.push(format!("W\t{a}\t{h}\t{st}\t{en}\t{mk}\t\t{n}\t{}", vtext(vs)));
                }
            }
        }
        for ((st, en, mk, vh), n) in &g.values {
            rows.push(format!("V\t{a}\t{h}\t{st}\t{en}\t{mk}\t{vh}\t{n}"));
        }
        for ((st, en, mk, vh), ch) in &g.versioned_values {
            for (n, vs) in ch {
                if !vs.is_empty() {
                    rows.push(format!(
                        "X\t{a}\t{h}\t{st}\t{en}\t{mk}\t{vh}\t{n}\t{}",
                        vtext(vs)
                    ));
                }
            }
        }
        for ((st, en, mk), ps) in &g.rules {
            for p in ps {
                rows.push(format!("R\t{a}\t{h}\t{st}\t{en}\t{mk}\t\t{p}"));
            }
        }
    }
    let mut content = String::from(HEADER);
    content.push_str(&rows.join("\n"));
    content.push('\n');
    write_deterministic_gz(path, content.as_bytes())?;
    Ok(rows.len())
}

/// Load all `.tsv.gz` packs from `dir`, optionally filtering by uppercase CAFD ids.
pub fn load_dir_packs(
    dir: &Path,
    ids: Option<&HashSet<String>>,
) -> Result<HashMap<String, PackData>> {
    let mut out = HashMap::new();
    if !dir.is_dir() {
        return Ok(out);
    }
    let filter: Option<HashSet<String>> =
        ids.map(|s| s.iter().map(|i| i.to_uppercase()).collect());
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.to_ascii_lowercase().ends_with(".tsv.gz"))
        })
        .collect();
    paths.sort();
    for p in paths {
        let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let cid = fname[..fname.len() - ".tsv.gz".len()].to_uppercase();
        if let Some(ref f) = filter {
            if !f.contains(&cid) {
                continue;
            }
        }
        let pack = load_pack(&p)?;
        out.insert(cid, pack);
    }
    Ok(out)
}

/// Load rejected rows from `transferred/rejected/<id>.tsv.gz`.
pub fn load_rejected(path: &Path) -> Result<Vec<RejectedRow>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let reader = BufReader::new(GzDecoder::new(file));
    let mut out = Vec::new();
    for line_res in reader.lines() {
        let line = line_res.with_context(|| format!("failed to read {}", path.display()))?;
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let mut parts = line.trim_end_matches(&['\r', '\n'][..]).split('\t');
        let next = |p: &mut std::str::Split<'_, char>| p.next().unwrap_or("").to_string();
        out.push((
            next(&mut parts),
            next(&mut parts),
            next(&mut parts),
            next(&mut parts),
            next(&mut parts),
            next(&mut parts),
            next(&mut parts),
            next(&mut parts),
            next(&mut parts),
        ));
    }
    Ok(out)
}

/// Write rejected rows deterministically to `path`, removing the file if `rows` is empty.
pub fn save_rejected(path: &Path, rows: &[RejectedRow]) -> Result<usize> {
    if rows.is_empty() {
        if path.exists() {
            fs::remove_file(path)
                .with_context(|| format!("failed to remove {}", path.display()))?;
        }
        return Ok(0);
    }
    let mut sorted = rows.to_vec();
    sorted.sort();
    let lines: Vec<String> = sorted
        .iter()
        .map(|(k, a, h, st, en, mk, vh, name, reason)| {
            format!("{k}\t{a}\t{h}\t{st}\t{en}\t{mk}\t{vh}\t{name}\t{reason}")
        })
        .collect();
    let mut content = String::from(REJECTED_HEADER);
    content.push_str(&lines.join("\n"));
    content.push('\n');
    write_deterministic_gz(path, content.as_bytes())?;
    Ok(rows.len())
}

/// Load `raw/byindex/<id>.tsv.gz`.
pub fn load_index(path: &Path) -> Result<ByIndexData> {
    let mut out: ByIndexData = BTreeMap::new();
    if !path.exists() {
        return Ok(out);
    }
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let reader = BufReader::new(GzDecoder::new(file));
    for line_res in reader.lines() {
        let line = line_res.with_context(|| format!("failed to read {}", path.display()))?;
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let mut parts = line.trim_end_matches(&['\r', '\n'][..]).split('\t');
        let kind = parts.next().unwrap_or("");
        let a = parts.next().unwrap_or("");
        let ref_ver = parts.next().unwrap_or("");
        let idx = parts.next().unwrap_or("");
        let vh = parts.next().unwrap_or("");
        let name = parts.next().unwrap_or("");
        let e = out
            .entry((a.to_string(), ref_ver.to_string()))
            .or_default();
        match kind {
            "H" => e.group_name = Some(name.to_string()),
            "N" => {
                let i: usize = idx.parse().with_context(|| format!("bad func index '{idx}'"))?;
                e.func_names.insert(i, name.to_string());
            }
            "P" => {
                let i: usize = idx.parse().with_context(|| format!("bad func index '{idx}'"))?;
                e.param_names
                    .entry(i)
                    .or_default()
                    .insert(vh.to_string(), name.to_string());
            }
            "A" => {
                let i: usize = idx.parse().with_context(|| format!("bad func index '{idx}'"))?;
                e.absent.entry(i).or_default().insert(vh.to_string());
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Write `raw/byindex/<id>.tsv.gz` deterministically.
pub fn save_index(path: &Path, data: &ByIndexData) -> Result<usize> {
    let mut rows: Vec<String> = Vec::new();
    for ((a, ref_ver), e) in data {
        if let Some(h) = e.group_name.as_deref().filter(|s| !s.is_empty()) {
            rows.push(format!("H\t{a}\t{ref_ver}\t\t\t{h}"));
        }
        for (i, n) in &e.func_names {
            rows.push(format!("N\t{a}\t{ref_ver}\t{i}\t\t{n}"));
        }
        for (i, vs) in &e.param_names {
            for (vh, n) in vs {
                rows.push(format!("P\t{a}\t{ref_ver}\t{i}\t{vh}\t{n}"));
            }
        }
        for (i, vs) in &e.absent {
            for vh in vs {
                rows.push(format!("A\t{a}\t{ref_ver}\t{i}\t{vh}\t"));
            }
        }
    }
    let mut content = String::from(BYINDEX_HEADER);
    content.push_str(&rows.join("\n"));
    content.push('\n');
    write_deterministic_gz(path, content.as_bytes())?;
    Ok(rows.len())
}

// ------------------------------------------------------------------ merge

fn by_version_fn(g: &PackGroup, k: &FieldKey) -> BTreeMap<String, BTreeSet<String>> {
    if let Some(ch) = g.versioned_functions.get(k).filter(|m| !m.is_empty()) {
        return ch
            .iter()
            .map(|(n, vs)| (n.clone(), vs.iter().cloned().collect()))
            .collect();
    }
    let mut out = BTreeMap::new();
    if let Some(n) = g.functions.get(k) {
        out.insert(n.clone(), g.versions.clone());
    }
    out
}

fn by_version_val(g: &PackGroup, k: &ValueKey) -> BTreeMap<String, BTreeSet<String>> {
    if let Some(ch) = g.versioned_values.get(k).filter(|m| !m.is_empty()) {
        return ch
            .iter()
            .map(|(n, vs)| (n.clone(), vs.iter().cloned().collect()))
            .collect();
    }
    let mut out = BTreeMap::new();
    if let Some(n) = g.values.get(k) {
        out.insert(n.clone(), g.versions.clone());
    }
    out
}

fn set_to_sorted_vec(set: &BTreeSet<String>) -> Vec<String> {
    let mut v: Vec<String> = set.iter().cloned().collect();
    v.sort_by(|a, b| vkey(a).cmp(&vkey(b)).then_with(|| a.cmp(b)));
    v
}

/// Merge `found` groups into `<folder>/<CID>.tsv.gz`, preserving existing `F`/`V` defaults
/// and recording `W`/`X` versioned rows wherever versions disagree.
pub fn merge_pack(cid: &str, found: &BTreeMap<GroupKey, PackGroup>, folder: &Path) -> Result<usize> {
    let path = folder.join(format!("{}.tsv.gz", cid.to_uppercase()));
    let mut pack = load_pack(&path)?;
    let mut votes: HashMap<String, BTreeMap<String, usize>> = HashMap::new();

    for ((a, h), g) in found {
        let tgt = pack.groups.entry((a.clone(), h.clone())).or_default();
        if let Some(gn) = g.group_name.as_deref().filter(|s| !s.is_empty()) {
            if tgt.group_name.as_deref().is_none_or(str::is_empty) {
                tgt.group_name = Some(gn.to_string());
            }
            *votes
                .entry(a.clone())
                .or_default()
                .entry(gn.to_string())
                .or_insert(0) += 1;
        }
        if tgt.reference.as_deref().is_none_or(str::is_empty) {
            if let Some(s) = g.reference.as_deref().filter(|s| !s.is_empty()) {
                tgt.reference = Some(s.to_string());
            }
        }

        // Functions (F / W)
        let f_keys: BTreeSet<FieldKey> = g
            .functions
            .keys()
            .chain(g.versioned_functions.keys())
            .cloned()
            .collect();
        for k in f_keys {
            let mut both = by_version_fn(tgt, &k);
            for (n, vs) in by_version_fn(g, &k) {
                both.entry(n).or_default().extend(vs);
            }
            if both.len() > 1 {
                let kept: BTreeMap<String, Vec<String>> = both
                    .into_iter()
                    .filter(|(_, vs)| !vs.is_empty())
                    .map(|(n, vs)| (n, set_to_sorted_vec(&vs)))
                    .collect();
                tgt.versioned_functions.insert(k.clone(), kept);
            } else if tgt.versioned_functions.contains_key(&k) {
                let kept: BTreeMap<String, Vec<String>> = both
                    .into_iter()
                    .map(|(n, vs)| (n, set_to_sorted_vec(&vs)))
                    .collect();
                tgt.versioned_functions.insert(k.clone(), kept);
            }
            if let Some(fn_name) = g.functions.get(&k) {
                tgt.functions
                    .entry(k)
                    .or_insert_with(|| fn_name.clone());
            }
        }

        // Values (V / X)
        let v_keys: BTreeSet<ValueKey> = g
            .values
            .keys()
            .chain(g.versioned_values.keys())
            .cloned()
            .collect();
        for k in v_keys {
            let mut both = by_version_val(tgt, &k);
            for (n, vs) in by_version_val(g, &k) {
                both.entry(n).or_default().extend(vs);
            }
            if both.len() > 1 {
                let kept: BTreeMap<String, Vec<String>> = both
                    .into_iter()
                    .filter(|(_, vs)| !vs.is_empty())
                    .map(|(n, vs)| (n, set_to_sorted_vec(&vs)))
                    .collect();
                tgt.versioned_values.insert(k.clone(), kept);
            } else if tgt.versioned_values.contains_key(&k) {
                let kept: BTreeMap<String, Vec<String>> = both
                    .into_iter()
                    .map(|(n, vs)| (n, set_to_sorted_vec(&vs)))
                    .collect();
                tgt.versioned_values.insert(k.clone(), kept);
            }
            if let Some(vn) = g.values.get(&k) {
                tgt.values.entry(k).or_insert_with(|| vn.clone());
            }
        }

        tgt.versions.extend(g.versions.iter().cloned());
        for (k, ps) in &g.rules {
            tgt.rules
                .entry(k.clone())
                .or_default()
                .extend(ps.iter().cloned());
        }
    }

    for (a, counts) in votes {
        if let Some((top_name, _)) = counts
            .into_iter()
            .max_by(|(n1, c1), (n2, c2)| c1.cmp(c2).then_with(|| n2.cmp(n1)))
        {
            pack.fallback.entry(a).or_insert(top_name);
        }
    }

    save_pack(&path, &pack)
}

// ------------------------------------------------------------------ vetting & compat

fn not_a_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(UNBELEGT|RESERVE[DN]?|RESERVIERT|FREI|NICHT_BELEGT|NOT_USED|UNUSED|PADDING\w*)(_?[0-9]+)?$",
        )
        .unwrap()
    })
}

/// Field shape `(extra_bytes, mask_bit_count)`.
pub fn shape(st: i64, en: i64, mask: &str) -> (i64, usize) {
    (
        en - st,
        norm_mask(mask).bytes().filter(|&b| b == b'1').count(),
    )
}

fn own_names(g: &PackGroup, k: &FieldKey) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(n) = g.functions.get(k) {
        out.insert(n.to_uppercase(), n.clone());
    }
    if let Some(w) = g.versioned_functions.get(k) {
        for n in w.keys() {
            out.insert(n.to_uppercase(), n.clone());
        }
    }
    out
}

/// Check transferred function rows against BMW's own package and against duplicates in one layout.
///
/// Returns `(bad, same)` where:
/// - `bad`: `(address, layout_hash, field_key) -> rejection reason`
/// - `same`: `(address, layout_hash, field_key)` already named identically by BMW's own package
pub fn vet_rows(
    bmw: &PackData,
    transferred: &PackData,
) -> (
    BTreeMap<(String, String, FieldKey), String>,
    BTreeSet<(String, String, FieldKey)>,
) {
    let mut anchor: HashMap<(String, String), BTreeSet<(i64, usize)>> = HashMap::new();
    for ((a, _h), g) in &bmw.groups {
        for k in g.functions.keys() {
            for nu in own_names(g, k).into_keys() {
                anchor
                    .entry((a.clone(), nu))
                    .or_default()
                    .insert(shape(k.0, k.1, &k.2));
            }
        }
    }

    let mut bad: BTreeMap<(String, String, FieldKey), String> = BTreeMap::new();
    let mut same: BTreeSet<(String, String, FieldKey)> = BTreeSet::new();
    let reserved_re = not_a_name_re();

    for ((a, h), g) in &transferred.groups {
        let bg = bmw.groups.get(&(a.clone(), h.clone()));
        let mut dup: HashMap<String, usize> = HashMap::new();
        for n in g.functions.values() {
            *dup.entry(n.to_uppercase()).or_insert(0) += 1;
        }
        for (k, n) in &g.functions {
            let key = (a.clone(), h.clone(), k.clone());
            let nu = n.to_uppercase();
            let own = bg
                .filter(|b| b.functions.contains_key(k))
                .map(|b| own_names(b, k))
                .unwrap_or_default();
            if !own.is_empty() {
                if own.contains_key(&nu) {
                    same.insert(key);
                } else {
                    let mut vals: Vec<&str> = own.values().map(String::as_str).collect();
                    vals.sort_unstable();
                    bad.insert(key, format!("{DIFFERS}{}", vals.join(" / ")));
                }
            } else if reserved_re.is_match(n) {
                continue;
            } else if let Some(shapes) = anchor.get(&(a.clone(), nu.clone())).filter(|s| !s.is_empty()) {
                let sh = shape(k.0, k.1, &k.2);
                if !shapes.contains(&sh) {
                    let desc: Vec<String> = shapes
                        .iter()
                        .map(|&(x, b)| {
                            if x == 0 {
                                format!("{b} bits")
                            } else {
                                format!("{} bytes", x + 1)
                            }
                        })
                        .collect();
                    bad.insert(
                        key,
                        format!("BMW's own {n} is a field of another size ({})", desc.join(", ")),
                    );
                }
            } else if dup.get(&nu).copied().unwrap_or(0) > 1 {
                bad.insert(
                    key,
                    "the reference names more than one field of this layout so".to_string(),
                );
            }
        }
    }

    (bad, same)
}

/// Re-sort one CAFD id's transferred + rejected rows into kept and rejected, then update compat.
pub fn vet_cid(root: &Path, cid: &str) -> Result<(usize, usize)> {
    let cid_u = cid.to_uppercase();
    let bmw = load_pack(&pack_dir(root).join(format!("{cid_u}.tsv.gz")))?;
    let tpath = transferred_dir(root).join(format!("{cid_u}.tsv.gz"));
    let rpath = rejected_dir(root).join(format!("{cid_u}.tsv.gz"));
    let mut pool = load_pack(&tpath)?;

    for (kind, a, h, st, en, mk, vh, name, _reason) in load_rejected(&rpath)? {
        let g = pool.groups.entry((a, h)).or_default();
        match kind.as_str() {
            "G" => {
                if g.group_name.as_deref().is_none_or(str::is_empty) && !name.is_empty() {
                    g.group_name = Some(name);
                }
            }
            "F" => {
                if let (Ok(s), Ok(e)) = (st.parse::<i64>(), en.parse::<i64>()) {
                    g.functions.entry((s, e, mk)).or_insert(name);
                }
            }
            "V" => {
                if let (Ok(s), Ok(e)) = (st.parse::<i64>(), en.parse::<i64>()) {
                    g.values.entry((s, e, mk, vh)).or_insert(name);
                }
            }
            "R" => {
                if let (Ok(s), Ok(e)) = (st.parse::<i64>(), en.parse::<i64>()) {
                    g.rules.entry((s, e, mk)).or_default().insert(name);
                }
            }
            _ => {}
        }
    }

    let (bad, same) = vet_rows(&bmw, &pool);
    let mut keep = PackData {
        groups: BTreeMap::new(),
        fallback: pool.fallback,
    };
    let mut rej: Vec<RejectedRow> = Vec::new();

    for ((a, h), g) in pool.groups {
        let mut e = PackGroup {
            group_name: g.group_name,
            reference: g.reference,
            ..Default::default()
        };
        for (k, n) in g.functions {
            let key = (a.clone(), h.clone(), k.clone());
            if let Some(reason) = bad.get(&key) {
                rej.push((
                    "F".to_string(),
                    a.clone(),
                    h.clone(),
                    k.0.to_string(),
                    k.1.to_string(),
                    k.2.clone(),
                    String::new(),
                    n,
                    reason.clone(),
                ));
                if let Some(ps) = g.rules.get(&k) {
                    for p in ps {
                        rej.push((
                            "R".to_string(),
                            a.clone(),
                            h.clone(),
                            k.0.to_string(),
                            k.1.to_string(),
                            k.2.clone(),
                            String::new(),
                            p.clone(),
                            "its function was rejected".to_string(),
                        ));
                    }
                }
            } else if !same.contains(&key) {
                if let Some(ps) = g.rules.get(&k) {
                    e.rules.insert(k.clone(), ps.clone());
                }
                e.functions.insert(k, n);
            }
        }
        for ((st, en, mk, vh), n) in g.values {
            let k = (st, en, mk.clone());
            let key = (a.clone(), h.clone(), k);
            if bad.contains_key(&key) {
                rej.push((
                    "V".to_string(),
                    a.clone(),
                    h.clone(),
                    st.to_string(),
                    en.to_string(),
                    mk,
                    vh,
                    n,
                    "its function was rejected".to_string(),
                ));
            } else if !same.contains(&key) {
                e.values.insert((st, en, mk, vh), n);
            }
        }
        if e.group_name.is_some() || !e.functions.is_empty() || !e.values.is_empty() {
            keep.groups.insert((a, h), e);
        }
    }

    let kept_f: usize = keep.groups.values().map(|e| e.functions.len()).sum();
    let rej_f: usize = rej.iter().filter(|r| r.0 == "F").count();

    if !keep.groups.is_empty() || !keep.fallback.is_empty() {
        save_pack(&tpath, &keep)?;
    } else if tpath.exists() {
        fs::remove_file(&tpath)?;
    }
    save_rejected(&rpath, &rej)?;
    compat_cid(root, &cid_u)?;
    Ok((kept_f, rej_f))
}

/// Write `definitions/untrimmed/<CID>.tsv.gz` compatibility pack (v2 / v3.0.0: G/F/V only,
/// BMW's own winning over transferred).
pub fn compat_cid(root: &Path, cid: &str) -> Result<usize> {
    let cid_u = cid.to_uppercase();
    let bmw = load_pack(&pack_dir(root).join(format!("{cid_u}.tsv.gz")))?;
    let tr = load_pack(&transferred_dir(root).join(format!("{cid_u}.tsv.gz")))?;

    let mut out = PackData::default();
    for src in [&bmw, &tr] {
        for (key, e) in &src.groups {
            let o = out.groups.entry(key.clone()).or_default();
            if o.group_name.as_deref().is_none_or(str::is_empty) {
                o.group_name = e.group_name.clone();
            }
            for (k, n) in &e.functions {
                o.functions.entry(k.clone()).or_insert_with(|| n.clone());
            }
            for (k, n) in &e.values {
                o.values.entry(k.clone()).or_insert_with(|| n.clone());
            }
        }
    }
    out.groups
        .retain(|_, e| e.group_name.is_some() || !e.functions.is_empty() || !e.values.is_empty());

    let mut fb = tr.fallback;
    for (a, n) in bmw.fallback {
        fb.insert(a, n);
    }
    out.fallback = fb;

    let path = compat_dir(root).join(format!("{cid_u}.tsv.gz"));
    if !out.groups.is_empty() || !out.fallback.is_empty() {
        save_pack(&path, &out)
    } else {
        if path.exists() {
            fs::remove_file(&path)?;
        }
        Ok(0)
    }
}

fn collect_tsv_gz_ids(dirs: &[PathBuf]) -> Vec<String> {
    let mut ids: BTreeSet<String> = BTreeSet::new();
    for d in dirs {
        let Ok(rd) = fs::read_dir(d) else {
            continue;
        };
        for entry in rd.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.is_file() {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    if name.to_ascii_lowercase().ends_with(".tsv.gz") && name.len() >= 8 {
                        ids.insert(name[..8].to_uppercase());
                    }
                }
            }
        }
    }
    ids.into_iter().collect()
}

/// Re-vet transferred names against BMW's own packages.
pub fn vet(
    root: &Path,
    ids: Option<&HashSet<String>>,
    mut out: impl FnMut(&str),
) -> Result<()> {
    let id_list: Vec<String> = match ids {
        Some(set) => {
            let mut v: Vec<String> = set.iter().map(|s| s.to_uppercase()).collect();
            v.sort();
            v
        }
        None => collect_tsv_gz_ids(&[transferred_dir(root), rejected_dir(root)]),
    };
    let mut kept = 0usize;
    let mut rejected = 0usize;
    for cid in &id_list {
        let (k, r) = vet_cid(root, cid)?;
        kept += k;
        rejected += r;
    }
    out(&format!(
        "vetted transferred names of {} CAFD ids: {kept} function names kept (shown as unverified), {rejected} rejected",
        id_list.len()
    ));
    Ok(())
}

/// Rewrite the top-level compatibility pack (`definitions/untrimmed/<id>.tsv.gz`).
pub fn compat(
    root: &Path,
    ids: Option<&HashSet<String>>,
    mut out: impl FnMut(&str),
) -> Result<()> {
    let id_list: Vec<String> = match ids {
        Some(set) => {
            let mut v: Vec<String> = set.iter().map(|s| s.to_uppercase()).collect();
            v.sort();
            v
        }
        None => collect_tsv_gz_ids(&[pack_dir(root), transferred_dir(root)]),
    };
    let mut rows = 0usize;
    for cid in &id_list {
        rows += compat_cid(root, cid)?;
    }
    out(&format!(
        "compatibility pack for v2 / v3.0.0: {} CAFD ids, {rows} rows -> {}",
        id_list.len(),
        compat_dir(root).display()
    ));
    Ok(())
}

// ------------------------------------------------------------------ realign

/// Are the fields around function `t` of layout `t_seq`, up to the nearest multi-value field
/// on each side (or the group's edge), the same and in the same order as around `r` of `r_seq`?
pub fn same_neighbourhood(
    t_seq: &[LayoutFunc],
    t: usize,
    r_seq: &[LayoutFunc],
    r: usize,
) -> bool {
    fn bounds(seq: &[LayoutFunc], i: usize) -> (isize, isize) {
        let mut lo = -1isize;
        for j in (0..i).rev() {
            if seq[j].1.len() > FLAG_CODES {
                lo = j as isize;
                break;
            }
        }
        let mut hi = seq.len() as isize;
        for (j, item) in seq.iter().enumerate().skip(i + 1) {
            if item.1.len() > FLAG_CODES {
                hi = j as isize;
                break;
            }
        }
        (lo, hi)
    }
    let (tl, th) = bounds(t_seq, t);
    let (rl, rh) = bounds(r_seq, r);
    if (t as isize - tl) != (r as isize - rl) {
        return false;
    }
    let t_start = tl.max(0) as usize;
    let t_end = (th + 1).min(t_seq.len() as isize) as usize;
    let r_start = rl.max(0) as usize;
    let r_end = (rh + 1).min(r_seq.len() as isize) as usize;
    let ts = &t_seq[t_start..t_end];
    let rs = &r_seq[r_start..r_end];
    if ts.len() != rs.len() {
        return false;
    }
    ts.iter()
        .zip(rs.iter())
        .all(|(a, b)| a.0 == b.0 && a.1 == b.1)
}

/// Read every layout of `ids` from definition SQLite DBs.
/// Per CAFD id: `(address, layout hash) -> value codes of every version` of each one-function layout.
pub type OneFnCodes = HashMap<(String, String), Vec<BTreeSet<String>>>;

pub fn cache_layouts(dbs: &[PathBuf], ids: &[String]) -> Result<HashMap<String, CafdLayouts>> {
    Ok(cache_layouts_one_fn(dbs, ids)?.0)
}

/// [`cache_layouts`] plus, for one-function layouts, the value codes of every version (Python
/// `cache_layouts(dbs, ids, one_fn)`).
pub fn cache_layouts_one_fn(
    dbs: &[PathBuf],
    ids: &[String],
) -> Result<(HashMap<String, CafdLayouts>, HashMap<String, OneFnCodes>)> {
    let mut out: HashMap<String, CafdLayouts> = HashMap::new();
    let mut one_fn: HashMap<String, OneFnCodes> = HashMap::new();
    let mut unique_ids: Vec<String> = ids
        .iter()
        .map(|s| s.to_uppercase())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    unique_ids.sort();

    for db in dbs {
        let con = Connection::open_with_flags(
            db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("failed to open DB {}", db.display()))?;

        for chunk in unique_ids.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let params: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|s| s as &dyn rusqlite::ToSql).collect();

            let mut vals: HashMap<i64, Vec<(String, String)>> = HashMap::new();
            {
                let sql = format!(
                    "SELECT v.func_pk, upper(v.hex), coalesce(r.raw, '') \
                     FROM val v JOIN func f ON f.pk=v.func_pk \
                     JOIN cafd c ON c.pk=f.cafd_pk \
                     LEFT JOIN rule r ON r.id=v.rule_id \
                     WHERE c.cafd_id IN ({placeholders}) AND v.hex IS NOT NULL"
                );
                let mut stmt = con.prepare(&sql)?;
                let rows = stmt.query_map(params.as_slice(), |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })?;
                for row in rows {
                    let (fpk, hx, raw) = row?;
                    vals.entry(fpk).or_default().push((hx, raw));
                }
            }

            let mut cur: Option<(String, String, i64)> = None;
            let mut fs_buf: Vec<(FieldKey, BTreeSet<String>, String)> = Vec::new();

            let flush = |cur: &Option<(String, String, i64)>,
                         fs_buf: &Vec<(FieldKey, BTreeSet<String>, String)>,
                         out: &mut HashMap<String, CafdLayouts>,
                         one_fn: &mut HashMap<String, OneFnCodes>| {
                let Some((cid, addr, _dpk)) = cur else {
                    return;
                };
                let keys: Vec<FieldKey> = fs_buf.iter().map(|f| f.0.clone()).collect();
                let h = layout_hash_owned(&keys);
                if fs_buf.len() == 1 {
                    one_fn
                        .entry(cid.clone())
                        .or_default()
                        .entry((addr.clone(), h.clone()))
                        .or_default()
                        .push(fs_buf[0].1.clone());
                }
                let have = out
                    .entry(cid.clone())
                    .or_default()
                    .entry(addr.clone())
                    .or_default();
                if let Some(existing) = have.get_mut(&h) {
                    for (ex, (_, _, p)) in existing.iter_mut().zip(fs_buf.iter()) {
                        ex.2.insert(p.clone());
                    }
                } else {
                    let built: Vec<LayoutFunc> = fs_buf
                        .iter()
                        .map(|(k, cs, p)| {
                            let mut ps = BTreeSet::new();
                            ps.insert(p.clone());
                            (k.clone(), cs.clone(), ps)
                        })
                        .collect();
                    have.insert(h, built);
                }
            };

            let sql = format!(
                "SELECT f.pk, f.dg_pk, c.cafd_id, f.address, f.start, f.end, f.mask \
                 FROM func f JOIN cafd c ON c.pk=f.cafd_pk \
                 WHERE c.cafd_id IN ({placeholders}) ORDER BY f.dg_pk, f.idx"
            );
            let mut stmt = con.prepare(&sql)?;
            let rows = stmt.query_map(params.as_slice(), |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })?;
            for row in rows {
                let (fpk, dpk, cid, addr, st, en, mk) = row?;
                if cur.as_ref().is_none_or(|c| c.2 != dpk) {
                    flush(&cur, &fs_buf, &mut out, &mut one_fn);
                    cur = Some((cid.to_uppercase(), addr.to_uppercase(), dpk));
                    fs_buf.clear();
                }
                let v = vals.get(&fpk).map(Vec::as_slice).unwrap_or(&[]);
                let cs: BTreeSet<String> = v.iter().map(|(x, _)| x.clone()).collect();
                let rp = rule_print(v);
                fs_buf.push(((st, en, norm_mask(&mk)), cs, rp));
            }
            flush(&cur, &fs_buf, &mut out, &mut one_fn);
        }
    }

    Ok((out, one_fn))
}

/// Realign one CAFD id from `raw/` + `raw/byindex/` onto `layouts` and write `transferred/<CID>.tsv.gz`.
pub fn realign_cid(
    root: &Path,
    cid: &str,
    layouts: &CafdLayouts,
    out_log: &mut impl FnMut(&str),
) -> Result<BTreeMap<&'static str, usize>> {
    realign_cid_one_fn(root, cid, layouts, &OneFnCodes::new(), out_log)
}

/// [`realign_cid`] with the value codes of every version of the one-function layouts ([`cache_layouts_one_fn`]).
pub fn realign_cid_one_fn(
    root: &Path,
    cid: &str,
    layouts: &CafdLayouts,
    one_fn: &OneFnCodes,
    out_log: &mut impl FnMut(&str),
) -> Result<BTreeMap<&'static str, usize>> {
    let cid_u = cid.to_uppercase();
    let raw = load_pack(&raw_dir(root).join(format!("{cid_u}.tsv.gz")))?;
    let byidx = load_index(&byindex_dir(root).join(format!("{cid_u}.tsv.gz")))?;

    let mut out_pack = PackData {
        groups: BTreeMap::new(),
        fallback: raw.fallback,
    };
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();

    type RefField = (String, HashMap<String, String>, BTreeSet<String>, usize);
    type RefEntry = (String, String, HashMap<FieldKey, RefField>, Option<String>);
    let mut refs: BTreeMap<String, Vec<RefEntry>> = BTreeMap::new();

    let mut buckets: BTreeMap<(String, String), Vec<(String, &PackGroup)>> = BTreeMap::new();
    for ((a, h), e) in &raw.groups {
        if layouts.get(a).is_some_and(|m| m.contains_key(h)) {
            let ref_str = e
                .reference
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("?");
            buckets
                .entry((a.clone(), ref_str.to_string()))
                .or_default()
                .push((h.clone(), e));
        } else if !e.functions.is_empty() {
            *counts
                .entry("raw layouts not in the definition DBs")
                .or_insert(0) += 1;
        }
    }
    for ((a, ref_ver), x) in &byidx {
        if layouts.contains_key(a) {
            buckets.entry((a.clone(), ref_ver.clone())).or_default();
        } else if !x.func_names.is_empty() {
            *counts
                .entry("referenced groups not in the definition DBs")
                .or_insert(0) += 1;
        }
    }

    for ((a, ref_ver), items) in buckets {
        let mut names: HashMap<usize, BTreeMap<String, usize>> = HashMap::new();
        let mut vals: HashMap<usize, HashMap<String, Option<String>>> = HashMap::new();
        let mut absent: HashMap<usize, HashSet<String>> = HashMap::new();
        let mut gname: BTreeMap<String, usize> = BTreeMap::new();

        if let Some(x) = byidx.get(&(a.clone(), ref_ver.clone())) {
            if let Some(h_name) = x.group_name.as_deref().filter(|s| !s.is_empty()) {
                *gname.entry(h_name.to_string()).or_insert(0) += 1;
            }
            for (&i, nm) in &x.func_names {
                *names.entry(i).or_default().entry(nm.clone()).or_insert(0) += 1;
            }
            for (&i, vs) in &x.param_names {
                let slot = vals.entry(i).or_default();
                for (vh, vn) in vs {
                    slot.insert(vh.clone(), Some(vn.clone()));
                }
            }
            for (&i, vs) in &x.absent {
                // Issue #7 / PR #20 fix: only count '.' codes as absent when the reference names
                // at least one value of function #i.
                if x.param_names.get(&i).is_some_and(|m| !m.is_empty()) {
                    absent.entry(i).or_default().extend(vs.iter().cloned());
                }
            }
        }

        let addr_layouts = &layouts[&a];
        for (h, e) in items {
            if let Some(gn) = e.group_name.as_deref().filter(|s| !s.is_empty()) {
                *gname.entry(gn.to_string()).or_insert(0) += 1;
            }
            for (i, (k, cs, _ps)) in addr_layouts[&h].iter().enumerate() {
                if let Some(fn_name) = e.functions.get(k) {
                    *names
                        .entry(i)
                        .or_default()
                        .entry(fn_name.clone())
                        .or_insert(0) += 1;
                }
                let mut named: HashSet<&String> = HashSet::new();
                for x in cs {
                    let vk = (k.0, k.1, k.2.clone(), x.clone());
                    if let Some(vn) = e.values.get(&vk).filter(|s| !s.is_empty()) {
                        named.insert(x);
                        let slot = vals.entry(i).or_default();
                        match slot.get(x) {
                            None => {
                                slot.insert(x.clone(), Some(vn.clone()));
                            }
                            Some(Some(existing)) if existing == vn => {}
                            _ => {
                                slot.insert(x.clone(), None);
                            }
                        }
                    }
                }
                if !named.is_empty() {
                    let abs = absent.entry(i).or_default();
                    for x in cs {
                        if !named.contains(x) {
                            abs.insert(x.clone());
                        }
                    }
                }
            }
        }

        if names.is_empty() {
            continue;
        }

        let size = names.keys().copied().max().unwrap() + 1;
        let mut best: Option<((f64, bool), String)> = None;
        for (h, fs) in addr_layouts {
            if fs.len() < size {
                continue;
            }
            let ev: Vec<usize> = (0..fs.len())
                .filter(|i| {
                    vals.get(i).is_some_and(|m| !m.is_empty())
                        || absent.get(i).is_some_and(|s| !s.is_empty())
                })
                .collect();
            if ev.is_empty() {
                if addr_layouts.len() == 1 && fs.len() == size {
                    best = Some(((1.0, true), h.clone()));
                }
                continue;
            }
            let fit = ev
                .iter()
                .filter(|&&i| {
                    let vals_ok = vals
                        .get(&i)
                        .is_none_or(|m| m.keys().all(|k| fs[i].1.contains(k)));
                    let abs_ok = absent
                        .get(&i)
                        .is_none_or(|s| s.iter().all(|k| !fs[i].1.contains(k)));
                    vals_ok && abs_ok
                })
                .count();
            let score = (fit as f64 / ev.len() as f64, fs.len() == size);
            let better = match &best {
                None => true,
                Some((prev, _)) => score.0 > prev.0 || (score.0 == prev.0 && score.1 && !prev.1),
            };
            if better {
                best = Some((score, h.clone()));
            }
        }

        let best_fit_h = best.map(|((fit, _), h)| (fit, h));
        match best_fit_h {
            Some((fit, best_h)) if fit >= REF_FIT => {
                let mut field_map: HashMap<FieldKey, RefField> = HashMap::new();
                for (i, (k, cs, ps)) in addr_layouts[&best_h].iter().enumerate() {
                    let single_name = names
                        .get(&i)
                        .filter(|m| m.len() == 1)
                        .and_then(|m| m.keys().next())
                        .cloned();
                    let Some(fn_name) = single_name else {
                        continue;
                    };
                    let mut vmap = HashMap::new();
                    let mut all_named = true;
                    for x in cs {
                        if let Some(vn) = vals
                            .get(&i)
                            .and_then(|m| m.get(x))
                            .and_then(|o| o.as_deref())
                            .filter(|s| !s.is_empty())
                        {
                            vmap.insert(x.clone(), vn.to_string());
                        } else {
                            all_named = false;
                            break;
                        }
                    }
                    if all_named {
                        field_map.insert(k.clone(), (fn_name, vmap, ps.clone(), i));
                    }
                }
                let best_gname = gname
                    .into_iter()
                    .max_by(|(n1, c1), (n2, c2)| c1.cmp(c2).then_with(|| n2.cmp(n1)))
                    .map(|(n, _)| n);
                refs.entry(a.clone())
                    .or_default()
                    .push((best_h, ref_ver, field_map, best_gname));
                *counts.entry("groups realigned").or_insert(0) += 1;
            }
            Some((fit, _)) if fit >= 0.8 => {
                *counts
                    .entry("groups dropped just under REF_FIT (best fit 0.80-0.95)")
                    .or_insert(0) += 1;
                out_log(&format!(
                    "  {cid_u} {a} reference {ref_ver}: best fit {fit:.3} < {REF_FIT}, dropped"
                ));
            }
            _ => {
                *counts
                    .entry("groups whose reference layout isn't in the definition DBs")
                    .or_insert(0) += 1;
            }
        }
    }

    for (a, rl) in &refs {
        let addr_layouts = &layouts[a];
        for (h, t_layout) in addr_layouts {
            let e = out_pack
                .groups
                .entry((a.clone(), h.clone()))
                .or_default();
            for (href, ref_ver, _field, gn) in rl {
                if e.group_name.is_none() {
                    e.group_name = gn.clone();
                }
                if h == href && e.reference.is_none() && ref_ver != "?" {
                    e.reference = Some(ref_ver.clone());
                }
            }
            for (t, (k, cs, ps)) in t_layout.iter().enumerate() {
                let mut got: BTreeSet<(String, Vec<(String, String)>)> = BTreeSet::new();
                for (href, _ref_ver, field, _g) in rl {
                    let Some((cname, cvals, cprints, r_idx)) = field.get(k) else {
                        continue;
                    };
                    if !cs.iter().all(|x| cvals.contains_key(x)) {
                        continue;
                    }
                    if cs.len() <= FLAG_CODES {
                        let shared_rule = ps.iter().any(|p| cprints.contains(p));
                        if !(shared_rule
                            && same_neighbourhood(t_layout, t, &addr_layouts[href], *r_idx))
                        {
                            continue;
                        }
                    }
                    let vs: Vec<(String, String)> = cs
                        .iter()
                        .map(|x| (x.clone(), cvals[x].clone()))
                        .collect();
                    got.insert((cname.clone(), vs));
                }
                let unique_upper: HashSet<String> =
                    got.iter().map(|(n, _)| n.to_uppercase()).collect();
                if unique_upper.len() != 1 {
                    if !got.is_empty() {
                        *counts
                            .entry("functions two references name differently")
                            .or_insert(0) += 1;
                    }
                    continue;
                }
                let (name, vs) = got.into_iter().next().unwrap();
                e.functions.insert(k.clone(), name);
                for (x, vn) in vs {
                    e.values.insert((k.0, k.1, k.2.clone(), x), vn);
                }
                *counts.entry("layout functions named").or_insert(0) += 1;
            }
        }
    }

    // One-function groups (2026-12-14, same as ocm/untrimmed.py): E-Sys Plus names function 0 by index and can't
    // shift a name inside a group with one function. Such a layout gets the reference's name when every version of it
    // in the DBs has at least one value code the reference names (E-Sys Plus names values by value). Measured against
    // BMW's own names: 779 layouts, 0 wrong. Or, without a shared value, when the reference's field has this field's
    // shape: one function, and every value it names is exactly as long as this field (59 layouts, 0 wrong;
    // 000043AF Lmm1 016_020_000). Only fields longer than one byte (data tables): a one-byte value such as 00 matches
    // any setting, and a reused address then borrowed another group's names (00003860 3002-3004 got TL_ID / CAF_ID /
    // SIGNATURE). apply_transferred and the agent take a packaged layout's name in such a group.
    const SYSTEM_NAMES: [&str; 3] = ["TL_ID", "CAF_ID", "SIGNATURE"];
    type OneFnCand = (String, Vec<(String, String)>, String);
    let mut cand: BTreeMap<(String, String), BTreeSet<OneFnCand>> = BTreeMap::new();
    if !one_fn.is_empty() {
        for ((a, _ref), x) in &byidx {
            let Some(addr_layouts) = layouts.get(a) else {
                continue;
            };
            if x.func_names.len() != 1 {
                continue;
            }
            let Some(fname) = x.func_names.get(&0) else {
                continue;
            };
            if is_placeholder(fname) {
                continue;
            }
            let gname_u = x.group_name.clone().unwrap_or_default().to_uppercase();
            if SYSTEM_NAMES.contains(&fname.to_uppercase().as_str()) || SYSTEM_NAMES.contains(&gname_u.as_str()) {
                continue;
            }
            let vnames: BTreeMap<&String, &String> = x
                .param_names
                .get(&0)
                .map(|m| m.iter().filter(|(_, n)| !n.is_empty()).collect())
                .unwrap_or_default();
            let lengths: BTreeSet<usize> = vnames.keys().map(|c| c.len() / 2).collect();
            for (h, fs) in addr_layouts {
                if fs.len() != 1 || fs[0].0 .1 <= fs[0].0 .0 {
                    continue;
                }
                let Some(vcs) = one_fn.get(&(a.clone(), h.clone())) else {
                    continue;
                };
                if vcs.is_empty() {
                    continue;
                }
                let size = (fs[0].0 .1 - fs[0].0 .0 + 1) as usize;
                let same_shape = lengths.len() == 1 && lengths.contains(&size);
                if !same_shape && !vcs.iter().all(|cs| cs.iter().any(|c| vnames.contains_key(c))) {
                    continue;
                }
                let codes: BTreeSet<&String> = vcs.iter().flatten().collect();
                let vs: Vec<(String, String)> = codes
                    .iter()
                    .filter_map(|c| vnames.get(*c).map(|n| ((*c).clone(), (*n).clone())))
                    .collect();
                cand.entry((a.clone(), h.clone())).or_default().insert((
                    fname.clone(),
                    vs,
                    x.group_name.clone().unwrap_or_default(),
                ));
            }
        }
    }
    for ((a, h), got) in cand {
        let names: HashSet<String> = got.iter().map(|g| g.0.to_uppercase()).collect();
        if names.len() != 1 {
            *counts
                .entry("one-function layouts two references name differently")
                .or_insert(0) += 1;
            continue;
        }
        let k = layouts[&a][&h][0].0.clone();
        let e = out_pack.groups.entry((a.clone(), h.clone())).or_default();
        if e.functions.contains_key(&k) {
            continue;
        }
        // references may name different presets: keep the value names they don't contradict each other on
        let mut vals: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for g in &got {
            for (x, vn) in &g.1 {
                vals.entry(x.clone()).or_default().insert(vn.clone());
            }
        }
        let (fname, _vs, gname) = got.into_iter().next().unwrap();
        e.functions.insert(k.clone(), fname);
        for (x, vns) in vals {
            if vns.len() == 1 {
                e.values.insert((k.0, k.1, k.2.clone(), x), vns.into_iter().next().unwrap());
            }
        }
        if e.group_name.is_none() && !gname.is_empty() {
            e.group_name = Some(gname);
        }
        *counts
            .entry("one-function layouts named by value evidence")
            .or_insert(0) += 1;
    }

    out_pack
        .groups
        .retain(|_, e| e.group_name.is_some() || !e.functions.is_empty());

    let tpath = transferred_dir(root).join(format!("{cid_u}.tsv.gz"));
    if !out_pack.groups.is_empty() || !out_pack.fallback.is_empty() {
        save_pack(&tpath, &out_pack)?;
    } else if tpath.exists() {
        fs::remove_file(&tpath)?;
    }
    save_rejected(&rejected_dir(root).join(format!("{cid_u}.tsv.gz")), &[])?;
    Ok(counts)
}

/// Realign E-Sys Plus names from `raw/` + `raw/byindex/` onto every layout in `dbs`, then vet.
pub fn realign(
    root: &Path,
    dbs: &[PathBuf],
    ids: Option<&HashSet<String>>,
    mut out: impl FnMut(&str),
) -> Result<()> {
    let id_list: Vec<String> = match ids {
        Some(set) => {
            let mut v: Vec<String> = set.iter().map(|s| s.to_uppercase()).collect();
            v.sort();
            v
        }
        None => collect_tsv_gz_ids(&[raw_dir(root), byindex_dir(root)]),
    };
    let (layouts, one_fn) = cache_layouts_one_fn(dbs, &id_list)?;
    let empty_layouts = CafdLayouts::new();
    let empty_one_fn = OneFnCodes::new();
    let mut total: BTreeMap<&'static str, usize> = BTreeMap::new();
    for cid in &id_list {
        let lay = layouts.get(cid).unwrap_or(&empty_layouts);
        let ofn = one_fn.get(cid).unwrap_or(&empty_one_fn);
        let c = realign_cid_one_fn(root, cid, lay, ofn, &mut out)?;
        for (k, v) in c {
            *total.entry(k).or_insert(0) += v;
        }
        vet_cid(root, cid)?;
    }
    let summary: Vec<String> = total.iter().map(|(k, v)| format!("{v} {k}")).collect();
    out(&format!(
        "realigned E-Sys Plus names of {} CAFD ids: {}",
        id_list.len(),
        summary.join(", ")
    ));
    Ok(())
}

// ------------------------------------------------------------------ packers

fn attr_val(
    e: &quick_xml::events::BytesStart<'_>,
    reader: &Reader<&[u8]>,
    name: &[u8],
) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.local_name().as_ref() == name {
            if let Ok(v) = crate::xmlattr::value(&attr, reader.decoder()) {
                return Some(v.into_owned());
            }
        }
    }
    None
}

/// Extract `'008_010_220'` from `'cafd_00003e52.caf.008_010_220.xml'` or `'00003E52_008_010_220.xml'`.
pub fn caf_version(path: &Path) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)[._]([0-9]{1,3})[._]([0-9]{1,3})[._]([0-9]{1,3})\.xml$").unwrap()
    });
    let fname = path.file_name()?.to_str()?;
    let caps = re.captures(fname)?;
    let a: u32 = caps.get(1)?.as_str().parse().ok()?;
    let b: u32 = caps.get(2)?.as_str().parse().ok()?;
    let c: u32 = caps.get(3)?.as_str().parse().ok()?;
    Some(format!("{a:03}_{b:03}_{c:03}"))
}

#[derive(Default)]
struct RawCafEntry {
    group_name: Option<String>,
    versions: BTreeSet<String>,
    functions: BTreeMap<FieldKey, BTreeMap<String, BTreeSet<String>>>,
    values: BTreeMap<ValueKey, BTreeMap<String, BTreeSet<String>>>,
}

fn caf_entry_to_pack_group(e: RawCafEntry) -> PackGroup {
    let mut out = PackGroup {
        group_name: e.group_name,
        versions: e.versions,
        ..Default::default()
    };
    let newest = |vs: &BTreeSet<String>| vs.iter().map(|v| vkey(v)).max().unwrap_or(-1);

    for (k, names) in e.functions {
        if let Some((best_n, _)) = names
            .iter()
            .max_by_key(|(n, vs)| (newest(vs), Reverse(n.as_str())))
        {
            out.functions.insert(k.clone(), best_n.clone());
        }
        if names.len() > 1 {
            let map: BTreeMap<String, Vec<String>> = names
                .into_iter()
                .map(|(n, vs)| (n, set_to_sorted_vec(&vs)))
                .collect();
            out.versioned_functions.insert(k, map);
        }
    }
    for (k, names) in e.values {
        if let Some((best_n, _)) = names
            .iter()
            .max_by_key(|(n, vs)| (newest(vs), Reverse(n.as_str())))
        {
            out.values.insert(k.clone(), best_n.clone());
        }
        if names.len() > 1 {
            let map: BTreeMap<String, Vec<String>> = names
                .into_iter()
                .map(|(n, vs)| (n, set_to_sorted_vec(&vs)))
                .collect();
            out.versioned_values.insert(k, map);
        }
    }
    out
}

#[derive(Default)]
struct ParsedCafFn {
    name: String,
    start: i64,
    end: Option<i64>,
    mask: String,
    cond_params: Vec<(String, Vec<(i64, String)>)>,
}

struct ParsedCafDg {
    address: String,
    name: String,
    funcs: Vec<ParsedCafFn>,
}

fn parse_caf_xml(bytes: &[u8]) -> Result<Vec<ParsedCafDg>> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut dgs: Vec<ParsedCafDg> = Vec::new();
    let mut in_data = false;
    let mut cur_dg: Option<ParsedCafDg> = None;
    let mut cur_fn: Option<ParsedCafFn> = None;
    let mut in_storage = false;
    let mut cur_cp: Option<(String, Vec<(i64, String)>)> = None;
    let mut in_values = false;
    let mut cur_unit_pos: Option<i64> = None;
    let mut text_target: Option<&'static str> = None;
    let mut text_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let ln = e.local_name();
                match ln.as_ref() {
                    b"data" => in_data = true,
                    b"datagroup" if in_data => {
                        let addr = attr_val(&e, &reader, b"address")
                            .unwrap_or_default()
                            .to_uppercase();
                        let name = attr_val(&e, &reader, b"name").unwrap_or_default();
                        cur_dg = Some(ParsedCafDg {
                            address: addr,
                            name,
                            funcs: Vec::new(),
                        });
                    }
                    b"function" if cur_dg.is_some() => {
                        let name = attr_val(&e, &reader, b"name").unwrap_or_default();
                        cur_fn = Some(ParsedCafFn {
                            name,
                            ..Default::default()
                        });
                    }
                    b"storageInfo" if cur_fn.is_some() => in_storage = true,
                    b"start" if in_storage => {
                        text_target = Some("start");
                        text_buf.clear();
                    }
                    b"end" if in_storage => {
                        text_target = Some("end");
                        text_buf.clear();
                    }
                    b"mask" if in_storage => {
                        text_target = Some("mask");
                        text_buf.clear();
                    }
                    b"condParam" if cur_fn.is_some() => {
                        cur_cp = Some((String::new(), Vec::new()));
                    }
                    b"paramName" if cur_cp.is_some() => {
                        text_target = Some("paramName");
                        text_buf.clear();
                    }
                    b"values" if cur_cp.is_some() => in_values = true,
                    b"unitVal" if in_values => {
                        let pos = attr_val(&e, &reader, b"position")
                            .and_then(|v| v.parse::<i64>().ok())
                            .unwrap_or(0);
                        cur_unit_pos = Some(pos);
                        text_target = Some("unitVal");
                        text_buf.clear();
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let ln = e.local_name();
                match ln.as_ref() {
                    b"datagroup" if in_data => {
                        let addr = attr_val(&e, &reader, b"address")
                            .unwrap_or_default()
                            .to_uppercase();
                        let name = attr_val(&e, &reader, b"name").unwrap_or_default();
                        dgs.push(ParsedCafDg {
                            address: addr,
                            name,
                            funcs: Vec::new(),
                        });
                    }
                    b"function" if cur_dg.is_some() => {
                        let name = attr_val(&e, &reader, b"name").unwrap_or_default();
                        if let Some(dg) = cur_dg.as_mut() {
                            dg.funcs.push(ParsedCafFn {
                                name,
                                ..Default::default()
                            });
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(t)) if text_target.is_some() => {
                text_buf.push_str(&t.unescape()?);
            }
            Ok(Event::CData(c)) if text_target.is_some() => {
                text_buf.push_str(&String::from_utf8_lossy(c.as_ref()));
            }
            Ok(Event::End(e)) => {
                let ln = e.local_name();
                match ln.as_ref() {
                    b"data" => in_data = false,
                    b"datagroup" => {
                        if let Some(dg) = cur_dg.take() {
                            dgs.push(dg);
                        }
                    }
                    b"function" => {
                        if let (Some(dg), Some(f)) = (cur_dg.as_mut(), cur_fn.take()) {
                            dg.funcs.push(f);
                        }
                        in_storage = false;
                    }
                    b"storageInfo" => in_storage = false,
                    b"start" if text_target == Some("start") => {
                        if let Some(f) = cur_fn.as_mut() {
                            f.start = text_buf.trim().parse::<i64>().unwrap_or(0);
                        }
                        text_target = None;
                    }
                    b"end" if text_target == Some("end") => {
                        if let Some(f) = cur_fn.as_mut() {
                            if let Ok(v) = text_buf.trim().parse::<i64>() {
                                f.end = Some(v);
                            }
                        }
                        text_target = None;
                    }
                    b"mask" if text_target == Some("mask") => {
                        if let Some(f) = cur_fn.as_mut() {
                            f.mask = text_buf.trim().to_string();
                        }
                        text_target = None;
                    }
                    b"paramName" if text_target == Some("paramName") => {
                        if let Some((pname, _)) = cur_cp.as_mut() {
                            *pname = text_buf.clone();
                        }
                        text_target = None;
                    }
                    b"unitVal" if text_target == Some("unitVal") => {
                        if let (Some((_, uvs)), Some(pos)) = (cur_cp.as_mut(), cur_unit_pos.take()) {
                            uvs.push((pos, text_buf.trim().to_uppercase()));
                        }
                        text_target = None;
                    }
                    b"values" => in_values = false,
                    b"condParam" => {
                        if let (Some(f), Some(cp)) = (cur_fn.as_mut(), cur_cp.take()) {
                            f.cond_params.push(cp);
                        }
                        in_values = false;
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(err.into()),
            _ => {}
        }
    }
    Ok(dgs)
}

/// Pack decrypted untrimmed psdzdata CAFDs (`<caf>` XML) into `definitions/untrimmed/bmw/`.
pub fn pack_caf(root: &Path, folder: &Path, mut out: impl FnMut(&str)) -> Result<()> {
    static CAF_FILE_RE: OnceLock<Regex> = OnceLock::new();
    let caf_re = CAF_FILE_RE.get_or_init(|| Regex::new(r"^(?:cafd_)?([0-9A-Fa-f]{8})[._]").unwrap());

    let mut xml_files: Vec<PathBuf> = fs::read_dir(folder)
        .with_context(|| format!("failed to read {}", folder.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("xml"))
        })
        .collect();
    xml_files.sort();

    let mut seen_names: BTreeMap<String, BTreeMap<GroupKey, RawCafEntry>> = BTreeMap::new();
    let mut n = 0usize;

    for p in xml_files {
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let Some(caps) = caf_re.captures(fname) else {
            continue;
        };
        let cid = caps.get(1).unwrap().as_str().to_uppercase();
        let bytes = match fs::read(&p) {
            Ok(b) => b,
            Err(e) => {
                out(&format!("  skipped {fname}: {e}"));
                continue;
            }
        };
        let dgs = match parse_caf_xml(&bytes) {
            Ok(d) => d,
            Err(e) => {
                out(&format!("  skipped {fname}: {e}"));
                continue;
            }
        };
        n += 1;
        let ver = caf_version(&p);

        for dg in dgs {
            let triples: Vec<(i64, i64, &str)> = dg
                .funcs
                .iter()
                .map(|f| (f.start, f.end.unwrap_or(f.start), f.mask.as_str()))
                .collect();
            let h = layout_hash(&triples);
            let e = seen_names
                .entry(cid.clone())
                .or_default()
                .entry((dg.address.clone(), h))
                .or_default();
            if let Some(ref v) = ver {
                e.versions.insert(v.clone());
            }
            let gname = clean_ws(&dg.name);
            if !is_placeholder(&gname) {
                e.group_name = Some(gname);
            }
            for f in dg.funcs {
                let st = f.start;
                let en = f.end.unwrap_or(st);
                let k = (st, en, norm_mask(&f.mask));
                let fname_clean = clean_ws(&f.name);
                if !is_placeholder(&fname_clean) {
                    let vset = e
                        .functions
                        .entry(k.clone())
                        .or_default()
                        .entry(fname_clean)
                        .or_default();
                    if let Some(ref v) = ver {
                        vset.insert(v.clone());
                    }
                }
                let mut seen_hx: HashSet<String> = HashSet::new();
                for (pname_raw, mut uvs) in f.cond_params {
                    uvs.sort_by_key(|(pos, _)| *pos);
                    let hx: String = uvs.into_iter().map(|(_, s)| s).collect();
                    let pname = clean_ws(&pname_raw);
                    if !hx.is_empty() && !seen_hx.contains(&hx) && !is_placeholder(&pname) {
                        seen_hx.insert(hx.clone());
                        let vset = e
                            .values
                            .entry((k.0, k.1, k.2.clone(), hx))
                            .or_default()
                            .entry(pname)
                            .or_default();
                        if let Some(ref v) = ver {
                            vset.insert(v.clone());
                        }
                    }
                }
            }
        }
    }

    let pdir = pack_dir(root);
    let mut total = 0usize;
    let mut per_ids: BTreeSet<String> = BTreeSet::new();
    for (cid, found_raw) in seen_names {
        let found: BTreeMap<GroupKey, PackGroup> = found_raw
            .into_iter()
            .map(|(k, e)| (k, caf_entry_to_pack_group(e)))
            .collect();
        total += merge_pack(&cid, &found, &pdir)?;
        per_ids.insert(cid);
    }

    out(&format!(
        "{n} CAFDs, {} CAFD ids from {} -> {} ({total} rows)",
        per_ids.len(),
        folder.display(),
        pdir.display()
    ));

    let again: HashSet<String> = per_ids
        .iter()
        .filter(|c| {
            transferred_dir(root).join(format!("{c}.tsv.gz")).exists()
                || rejected_dir(root).join(format!("{c}.tsv.gz")).exists()
        })
        .cloned()
        .collect();
    if !again.is_empty() {
        vet(root, Some(&again), &mut out)?;
    }
    let rest: HashSet<String> = per_ids.into_iter().filter(|c| !again.contains(c)).collect();
    if !rest.is_empty() {
        compat(root, Some(&rest), &mut out)?;
    }
    Ok(())
}

/// Pack E-Sys 3.35.3 `CafdDefinition` XML dumps (`CAFD_<id>_<ver>.xml`) into `transferred/raw/`.
pub fn pack_dumps(root: &Path, folder: &Path, mut out: impl FnMut(&str)) -> Result<()> {
    static REF_RE: OnceLock<Regex> = OnceLock::new();
    let ref_re = REF_RE
        .get_or_init(|| Regex::new(r"Reference[:_]CAF_[0-9A-Fa-f]{8}_([0-9]{3}_[0-9]{3}_[0-9]{3})").unwrap());

    let mut xml_files: Vec<PathBuf> = fs::read_dir(folder)
        .with_context(|| format!("failed to read {}", folder.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            if !p.is_file() {
                return false;
            }
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                return false;
            };
            name.starts_with("CAFD_")
                && name.to_ascii_lowercase().ends_with(".xml")
                && name.matches('_').count() >= 4
        })
        .collect();
    xml_files.sort();

    let mut per: BTreeMap<String, BTreeMap<GroupKey, PackGroup>> = BTreeMap::new();

    for p in xml_files {
        let bytes = fs::read(&p).with_context(|| format!("failed to read {}", p.display()))?;
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let mut reader = Reader::from_reader(bytes.as_slice());
        reader.config_mut().trim_text(false);

        let mut cid = if fname.len() >= 13 {
            fname[5..13].to_uppercase()
        } else {
            String::new()
        };
        let mut ref_ver: Option<String> = None;

        struct DumpFn {
            start: i64,
            end: i64,
            mask: String,
            name: String,
            vals: Vec<(String, String)>,
        }
        let mut cur_group: Option<(String, String, Vec<DumpFn>)> = None;
        let mut cur_fn: Option<DumpFn> = None;

        let finish_group = |per: &mut BTreeMap<String, BTreeMap<GroupKey, PackGroup>>,
                            cid: &str,
                            ref_ver: &Option<String>,
                            (addr, gname, fns): (String, String, Vec<DumpFn>)| {
            let triples: Vec<(i64, i64, &str)> = fns
                .iter()
                .map(|f| (f.start, f.end, f.mask.as_str()))
                .collect();
            let h = layout_hash(&triples);
            let e = per
                .entry(cid.to_string())
                .or_default()
                .entry((addr, h))
                .or_default();
            if e.reference.is_none() {
                e.reference = ref_ver.clone();
            }
            if !is_placeholder(&gname) {
                e.group_name = Some(gname);
            }
            for f in fns {
                let k = (f.start, f.end, norm_mask(&f.mask));
                if !is_placeholder(&f.name) {
                    e.functions.insert(k.clone(), f.name);
                }
                for (code, label) in f.vals {
                    if !is_placeholder(&label) {
                        e.values.insert((k.0, k.1, k.2.clone(), code), label);
                    }
                }
            }
        };

        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => match e.local_name().as_ref() {
                    b"CafdDefinition" => {
                        if let Some(c) = attr_val(&e, &reader, b"cafdId").filter(|s| !s.is_empty()) {
                            cid = c.to_uppercase();
                        }
                        if let Some(ecu) = attr_val(&e, &reader, b"ecu") {
                            if let Some(caps) = ref_re.captures(&ecu) {
                                ref_ver = Some(caps.get(1).unwrap().as_str().to_string());
                            }
                        }
                    }
                    b"Group" => {
                        let addr = attr_val(&e, &reader, b"id")
                            .unwrap_or_default()
                            .to_uppercase();
                        let gname = attr_val(&e, &reader, b"name").unwrap_or_default();
                        cur_group = Some((addr, gname, Vec::new()));
                    }
                    b"Function" if cur_group.is_some() => {
                        let st = attr_val(&e, &reader, b"start")
                            .and_then(|v| v.parse::<i64>().ok())
                            .unwrap_or(0);
                        let en = attr_val(&e, &reader, b"end")
                            .and_then(|v| v.parse::<i64>().ok())
                            .unwrap_or(st);
                        let mk = attr_val(&e, &reader, b"mask").unwrap_or_default();
                        let nm = attr_val(&e, &reader, b"name").unwrap_or_default();
                        cur_fn = Some(DumpFn {
                            start: st,
                            end: en,
                            mask: mk,
                            name: nm,
                            vals: Vec::new(),
                        });
                    }
                    b"Value" if cur_fn.is_some() => {
                        let label = attr_val(&e, &reader, b"label").unwrap_or_default();
                        let code = attr_val(&e, &reader, b"code")
                            .unwrap_or_default()
                            .to_uppercase();
                        if let Some(f) = cur_fn.as_mut() {
                            f.vals.push((code, label));
                        }
                    }
                    _ => {}
                },
                Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                    b"Group" => {
                        let addr = attr_val(&e, &reader, b"id")
                            .unwrap_or_default()
                            .to_uppercase();
                        let gname = attr_val(&e, &reader, b"name").unwrap_or_default();
                        finish_group(&mut per, &cid, &ref_ver, (addr, gname, Vec::new()));
                    }
                    b"Function" if cur_group.is_some() => {
                        let st = attr_val(&e, &reader, b"start")
                            .and_then(|v| v.parse::<i64>().ok())
                            .unwrap_or(0);
                        let en = attr_val(&e, &reader, b"end")
                            .and_then(|v| v.parse::<i64>().ok())
                            .unwrap_or(st);
                        let mk = attr_val(&e, &reader, b"mask").unwrap_or_default();
                        let nm = attr_val(&e, &reader, b"name").unwrap_or_default();
                        if let Some((_, _, fns)) = cur_group.as_mut() {
                            fns.push(DumpFn {
                                start: st,
                                end: en,
                                mask: mk,
                                name: nm,
                                vals: Vec::new(),
                            });
                        }
                    }
                    b"Value" if cur_fn.is_some() => {
                        let label = attr_val(&e, &reader, b"label").unwrap_or_default();
                        let code = attr_val(&e, &reader, b"code")
                            .unwrap_or_default()
                            .to_uppercase();
                        if let Some(f) = cur_fn.as_mut() {
                            f.vals.push((code, label));
                        }
                    }
                    _ => {}
                },
                Ok(Event::End(e)) => match e.local_name().as_ref() {
                    b"Function" => {
                        if let (Some((_, _, fns)), Some(f)) = (cur_group.as_mut(), cur_fn.take()) {
                            fns.push(f);
                        }
                    }
                    b"Group" => {
                        if let Some(g) = cur_group.take() {
                            finish_group(&mut per, &cid, &ref_ver, g);
                        }
                    }
                    _ => {}
                },
                Ok(Event::Eof) => break,
                Err(err) => return Err(err).with_context(|| format!("failed to parse {}", p.display())),
                _ => {}
            }
        }
    }

    let rdir = raw_dir(root);
    let mut total = 0usize;
    let mut cids: Vec<String> = Vec::new();
    for (cid, found) in &per {
        total += merge_pack(cid, found, &rdir)?;
        cids.push(cid.clone());
    }
    out(&format!(
        "{} CAFD ids from {} -> {} ({total} rows)",
        per.len(),
        folder.display(),
        rdir.display()
    ));
    out(&format!(
        "Now run: python ocm\\untrimmed.py realign <definition DBs with every version of these CAFDs> {}",
        cids.join(" ")
    ));
    Ok(())
}

/// Pack E-Sys Plus reference reads by function index (`.tsv` files) into `transferred/raw/byindex/`.
pub fn pack_esysplus(root: &Path, folder: &Path, mut out: impl FnMut(&str)) -> Result<()> {
    static FILE_RE: OnceLock<Regex> = OnceLock::new();
    let file_re = FILE_RE.get_or_init(|| {
        Regex::new(r"Reference_CAF_([0-9A-Fa-f]{8})_([0-9]{3}_[0-9]{3}_[0-9]{3})\)").unwrap()
    });

    let mut tsv_files: Vec<PathBuf> = WalkDir::new(folder)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().ends_with(".tsv") && file_re.is_match(n))
        })
        .collect();
    tsv_files.sort();

    let mut per: BTreeMap<String, ByIndexData> = BTreeMap::new();
    let mut ambiguous: HashMap<(String, String, String), HashSet<(usize, String)>> = HashMap::new();
    let mut files = 0usize;
    let mut clash = 0usize;

    for p in tsv_files {
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let Some(caps) = file_re.captures(fname) else {
            continue;
        };
        files += 1;
        let cid = caps.get(1).unwrap().as_str().to_uppercase();
        let ref_ver = caps.get(2).unwrap().as_str().to_string();
        let raw_bytes = fs::read(&p).with_context(|| format!("failed to read {}", p.display()))?;
        let text = String::from_utf8_lossy(&raw_bytes);

        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 7
                || parts[2].is_empty()
                || !parts[2].bytes().all(|b| b.is_ascii_digit())
            {
                continue;
            }
            let a = parts[0].to_uppercase();
            let gname = parts[1];
            let i: usize = parts[2].parse().unwrap();
            let fname_col = parts[3];
            let pname = parts[5];
            let vh = parts[6].replace(' ', "").to_uppercase();

            let e = per
                .entry(cid.clone())
                .or_default()
                .entry((a.clone(), ref_ver.clone()))
                .or_default();

            if !gname.is_empty() && !is_placeholder(gname) && e.group_name.is_none() {
                e.group_name = Some(gname.to_string());
            }
            if !fname_col.is_empty() && !is_placeholder(fname_col) {
                match e.func_names.get(&i) {
                    None => {
                        e.func_names.insert(i, fname_col.to_string());
                    }
                    Some(existing) if existing != fname_col => {
                        clash += 1;
                    }
                    _ => {}
                }
            }
            if vh.is_empty() {
                continue;
            }
            if is_placeholder(pname) {
                e.absent.entry(i).or_default().insert(vh);
            } else {
                let pmap = e.param_names.entry(i).or_default();
                match pmap.get(&vh) {
                    None => {
                        pmap.insert(vh, pname.to_string());
                    }
                    Some(existing) if existing != pname => {
                        ambiguous
                            .entry((cid.clone(), a, ref_ver.clone()))
                            .or_default()
                            .insert((i, vh));
                    }
                    _ => {}
                }
            }
        }
    }

    for ((cid, a, ref_ver), iv) in ambiguous {
        if let Some(e) = per.get_mut(&cid).and_then(|m| m.get_mut(&(a, ref_ver))) {
            for (i, vh) in iv {
                if let Some(pmap) = e.param_names.get_mut(&i) {
                    pmap.remove(&vh);
                }
                clash += 1;
            }
        }
    }

    let bdir = byindex_dir(root);
    let mut total = 0usize;
    for (cid, found) in &per {
        let p = bdir.join(format!("{cid}.tsv.gz"));
        let mut have = load_index(&p)?;
        for (k, e) in found {
            let h = have.entry(k.clone()).or_default();
            if h.group_name.is_none() {
                h.group_name = e.group_name.clone();
            }
            for (&i, nm) in &e.func_names {
                h.func_names.entry(i).or_insert_with(|| nm.clone());
            }
            for (&i, vs) in &e.param_names {
                let slot = h.param_names.entry(i).or_default();
                for (vh, nm) in vs {
                    slot.entry(vh.clone()).or_insert_with(|| nm.clone());
                }
            }
            for (&i, vs) in &e.absent {
                h.absent
                    .entry(i)
                    .or_default()
                    .extend(vs.iter().cloned());
            }
        }
        for e in have.values_mut() {
            let idx_keys: Vec<usize> = e.absent.keys().copied().collect();
            for i in idx_keys {
                if let Some(pmap) = e.param_names.get(&i) {
                    if let Some(aset) = e.absent.get_mut(&i) {
                        aset.retain(|vh| !pmap.contains_key(vh));
                    }
                }
            }
        }
        total += save_index(&p, &have)?;
    }

    out(&format!(
        "{files} E-Sys Plus files, {} CAFD ids -> {} ({total} rows; {clash} values with two names dropped)",
        per.len(),
        bdir.display()
    ));
    out("Now run: python ocm\\untrimmed.py realign <definition DBs with every version of these CAFDs>");
    Ok(())
}

/// Pack names already stored in a definition SQLite DB into `transferred/raw/`.
pub fn pack_db(
    root: &Path,
    db_path: &Path,
    sources: Option<&[String]>,
    mut out: impl FnMut(&str),
) -> Result<()> {
    let default_sources = vec!["untrimmed".to_string(), "fwl".to_string()];
    let srcs: &[String] = match sources {
        Some(s) if !s.is_empty() => s,
        _ => &default_sources,
    };

    let con = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("failed to open DB {}", db_path.display()))?;

    let src_placeholders = vec!["?"; srcs.len()].join(",");
    let mut per: BTreeMap<String, BTreeMap<GroupKey, PackGroup>> = BTreeMap::new();

    let cids: Vec<String> = {
        let mut stmt = con.prepare("SELECT DISTINCT cafd_id FROM cafd ORDER BY cafd_id")?;
        let res = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        res
    };

    for cid in cids {
        let cpks: Vec<i64> = {
            let mut stmt = con.prepare("SELECT pk FROM cafd WHERE cafd_id=?")?;
            let res = stmt
                .query_map([&cid], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            res
        };
        for cpk in cpks {
            let mut fl: BTreeMap<(i64, String), Vec<FieldKey>> = BTreeMap::new();
            {
                let mut stmt = con.prepare(
                    "SELECT d.pk, d.address, f.start, f.end, f.mask \
                     FROM func f JOIN datagroup d ON d.pk=f.dg_pk \
                     WHERE f.cafd_pk=? ORDER BY d.address, f.idx",
                )?;
                let rows = stmt.query_map([cpk], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })?;
                for row in rows {
                    let (dpk, addr, st, en, mk) = row?;
                    fl.entry((dpk, addr)).or_default().push((st, en, mk));
                }
            }
            let hashes: HashMap<i64, GroupKey> = fl
                .into_iter()
                .map(|((dpk, addr), list)| (dpk, (addr, layout_hash_owned(&list))))
                .collect();

            let mut params: Vec<rusqlite::types::Value> = Vec::with_capacity(1 + srcs.len());
            params.push(rusqlite::types::Value::Integer(cpk));
            for s in srcs {
                params.push(rusqlite::types::Value::Text(s.clone()));
            }
            let param_refs: Vec<&dyn rusqlite::ToSql> =
                params.iter().map(|v| v as &dyn rusqlite::ToSql).collect();

            // Groups
            {
                let sql = format!(
                    "SELECT pk, name FROM datagroup WHERE cafd_pk=? AND name_source IN ({src_placeholders})"
                );
                let mut stmt = con.prepare(&sql)?;
                let rows = stmt.query_map(param_refs.as_slice(), |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
                })?;
                for row in rows {
                    let (dpk, name_opt) = row?;
                    if let (Some(gk), Some(name)) = (hashes.get(&dpk), name_opt) {
                        if !is_placeholder(&name) {
                            per.entry(cid.clone())
                                .or_default()
                                .entry(gk.clone())
                                .or_default()
                                .group_name = Some(name);
                        }
                    }
                }
            }

            // Functions
            {
                let sql = format!(
                    "SELECT dg_pk, start, end, mask, name FROM func WHERE cafd_pk=? AND name_source IN ({src_placeholders})"
                );
                let mut stmt = con.prepare(&sql)?;
                let rows = stmt.query_map(param_refs.as_slice(), |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                })?;
                for row in rows {
                    let (dpk, st, en, mk, name_opt) = row?;
                    if let (Some(gk), Some(name)) = (hashes.get(&dpk), name_opt) {
                        if !is_placeholder(&name) {
                            per.entry(cid.clone())
                                .or_default()
                                .entry(gk.clone())
                                .or_default()
                                .functions
                                .entry((st, en, norm_mask(&mk)))
                                .or_insert(name);
                        }
                    }
                }
            }

            // Values
            {
                let sql = format!(
                    "SELECT f.dg_pk, f.start, f.end, f.mask, v.hex, v.label \
                     FROM val v JOIN func f ON f.pk=v.func_pk \
                     WHERE f.cafd_pk=? AND v.label_source IN ({src_placeholders})"
                );
                let mut stmt = con.prepare(&sql)?;
                let rows = stmt.query_map(param_refs.as_slice(), |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                    ))
                })?;
                for row in rows {
                    let (dpk, st, en, mk, hx_opt, label_opt) = row?;
                    if let (Some(gk), Some(hx), Some(label)) = (hashes.get(&dpk), hx_opt, label_opt) {
                        let vn = value_name(&label);
                        if !vn.is_empty() {
                            per.entry(cid.clone())
                                .or_default()
                                .entry(gk.clone())
                                .or_default()
                                .values
                                .entry((st, en, norm_mask(&mk), hx.to_uppercase()))
                                .or_insert(vn);
                        }
                    }
                }
            }
        }
    }

    let rdir = raw_dir(root);
    let mut total = 0usize;
    for (cid, found) in &per {
        total += merge_pack(cid, found, &rdir)?;
    }
    out(&format!(
        "{} CAFD ids from {} -> {} ({total} rows); now run realign",
        per.len(),
        db_path.display(),
        rdir.display()
    ));
    Ok(())
}

/// Print statistics for all five untrimmed package directories.
pub fn stats(root: &Path, mut out: impl FnMut(&str)) -> Result<()> {
    let folders = [
        ("BMW's own names", pack_dir(root)),
        ("E-Sys Plus as dumped (raw, not applied)", raw_dir(root)),
        ("transferred, realigned (unverified)", transferred_dir(root)),
        ("rejected", rejected_dir(root)),
        ("compatibility pack for v2 / v3.0.0", compat_dir(root)),
    ];
    for (label, folder) in folders {
        let mut files: Vec<PathBuf> = if folder.is_dir() {
            fs::read_dir(&folder)?
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.to_ascii_lowercase().ends_with(".tsv.gz"))
                })
                .collect()
        } else {
            Vec::new()
        };
        files.sort();
        let mut cg = 0usize;
        let mut cf = 0usize;
        let mut cv = 0usize;
        let mut size = 0u64;
        for p in &files {
            size += fs::metadata(p)?.len();
            let file = File::open(p)?;
            let reader = BufReader::new(GzDecoder::new(file));
            for line in reader.lines() {
                let line = line?;
                if line.starts_with('#') {
                    continue;
                }
                match line.as_bytes().first() {
                    Some(b'G') => cg += 1,
                    Some(b'F') => cf += 1,
                    Some(b'V') => cv += 1,
                    _ => {}
                }
            }
        }
        out(&format!(
            "{label}: {} CAFD ids, {cg} group / {cf} function / {cv} value names, {:.1} MB",
            files.len(),
            size as f64 / 1e6
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use tempfile::TempDir;

    fn set_of(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    fn bset_of(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    fn caf_xml(funcs: &[(i64, i64, &str, &str, &[(&str, &str)])], group: &str) -> String {
        let mut out = format!(
            "<caf xmlns=\"http://bmw.com/2005/psdz.data.caf\"><data><datagroup address=\"3000\" name=\"{group}\">"
        );
        for (st, en, mk, name, vals) in funcs {
            out.push_str(&format!(
                "<function name=\"{name}\"><storageInfo><start>{st}</start><end>{en}</end><mask>{mk}</mask></storageInfo>"
            ));
            for (hx, vn) in *vals {
                out.push_str(&format!(
                    "<condParam><paramName>{vn}</paramName><values><unitVal position=\"0\">{hx}</unitVal></values></condParam>"
                ));
            }
            out.push_str("</function>");
        }
        out.push_str("</datagroup></data></caf>");
        out
    }

    #[test]
    fn norm_mask_layout_hash_rule_print_placeholder() {
        assert_eq!(norm_mask("FF"), "11111111b");
        assert_eq!(norm_mask("0f"), "00001111b");
        assert_eq!(norm_mask("1"), "00000001b");
        assert_eq!(norm_mask("00001111B"), "00001111b");
        assert_eq!(norm_mask(" 0101b "), "0101b");
        assert_eq!(norm_mask("OTHER"), "other");

        // Layout hash deterministic and matches norm_mask & Python golden vector
        let h1 = layout_hash(&[(0, 0, "00000001b"), (1, 1, "FF")]);
        let h2 = layout_hash(&[(0, 0, "01"), (1, 1, "11111111B")]);
        assert_eq!(h1, "cf0017be6ba5eab7");
        assert_eq!(h1, h2);

        // rule_print matches Python golden vector
        let rp1 = rule_print(&[
            ("01".into(), "true()".into()),
            ("00".into(), "false()".into()),
        ]);
        let rp2 = rule_print(&[
            ("00".into(), "false()".into()),
            ("01".into(), "true()".into()),
        ]);
        assert_eq!(rp1, "529cf587efd5");
        assert_eq!(rp1, rp2);

        // placeholders
        assert!(is_placeholder(""));
        assert!(is_placeholder(" . "));
        assert!(is_placeholder("UNKNOWN"));
        assert!(is_placeholder("value"));
        assert!(is_placeholder("custom_wert"));
        assert!(is_placeholder("UnknowParam_12"));
        assert!(is_placeholder("Allrad (?)"));
        assert!(is_placeholder("wert_01"));
        assert!(is_placeholder("Group_3000"));
        assert!(!is_placeholder("Allrad"));
        assert!(!is_placeholder("Group_30000"));

        // value_name
        assert_eq!(value_name("wert_02 nicht_aktiv [n/a here]"), "nicht_aktiv");
        assert_eq!(value_name("* wert_01 aktiv [default]"), "aktiv");
        assert_eq!(value_name("wert_01 [default]"), "");
        assert_eq!(value_name("aktiv"), "aktiv");
        assert_eq!(value_name("UNKNOWN"), "");
    }

    // Ported from tests/test_versioned_pack.py :: test_pick
    #[test]
    fn test_pick() {
        let mut ch: BTreeMap<String, Vec<String>> = BTreeMap::new();
        ch.insert(
            "OLD".into(),
            vec!["001_000_001".into(), "001_000_002".into()],
        );
        ch.insert("NEW".into(), vec!["001_000_005".into()]);

        assert_eq!(
            pick(&ch, Some("NEW"), "001_000_002"),
            ("OLD".into(), true, None)
        );
        assert_eq!(
            pick(&ch, Some("NEW"), "001_000_004"),
            ("NEW".into(), false, Some("001_000_005".into()))
        );
        assert_eq!(
            pick(&ch, Some("NEW"), "001_000_003"),
            ("OLD".into(), false, Some("001_000_002".into()))
        );
        assert_eq!(
            pick(&ch, Some("LEGACY"), "001_000_003"),
            ("LEGACY".into(), false, None)
        );
        assert_eq!(
            pick(&BTreeMap::new(), Some("NEW"), "001_000_003"),
            ("NEW".into(), true, None)
        );

        // Exact equidistant tie: older wins
        let mut tie: BTreeMap<String, Vec<String>> = BTreeMap::new();
        tie.insert("OLDER".into(), vec!["001_000_002".into()]);
        tie.insert("NEWER".into(), vec!["001_000_004".into()]);
        assert_eq!(
            pick(&tie, Some("NEWER"), "001_000_003"),
            ("OLDER".into(), false, Some("001_000_002".into()))
        );
    }

    // Ported from tests/test_realign_byindex.py :: ByIndexWithoutValueNames
    #[test]
    fn test_realign_byindex_without_value_names() {
        const CID: &str = "00002660";
        let ref_spec: Vec<(FieldKey, Vec<&str>, &str, Vec<(&str, &str)>)> = vec![
            (
                (0, 0, "00000001b".into()),
                vec!["00", "01"],
                "ALPINA_ENABLE",
                vec![("00", "nicht_aktiv"), ("01", "aktiv")],
            ),
            (
                (1, 1, "11111111b".into()),
                vec!["00", "0A"],
                "TIMEOUT_A",
                vec![],
            ),
            (
                (2, 2, "11111111b".into()),
                vec!["00", "14"],
                "TIMEOUT_B",
                vec![],
            ),
            (
                (3, 3, "11111111b".into()),
                vec!["06"],
                "DELAY_C",
                vec![],
            ),
            (
                (4, 4, "00000111b".into()),
                vec!["00", "01", "02"],
                "ECO_MODE",
                vec![("00", "aus"), ("01", "eco"), ("02", "spa")],
            ),
        ];

        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let src = root.join("esysplus").join(CID);
        fs::create_dir_all(&src).unwrap();

        let mut rows = vec![
            "GROUP_ADDR_HEX\tGROUP_NAME\tFUNC_INDEX\tFUNC_NAME\tPARAM_INDEX\tPARAM_NAME\tPARAM_VALUE"
                .to_string(),
        ];
        for (i, (_k, codes, name, vals)) in ref_spec.iter().enumerate() {
            let vmap: HashMap<&str, &str> = vals.iter().copied().collect();
            for (pi, x) in codes.iter().enumerate() {
                let vn = vmap.get(x).copied().unwrap_or(".");
                rows.push(format!(
                    "3000\tAnzeige_Konfiguration\t{i}\t{name}\t{pi}\t{vn}\t{x}"
                ));
            }
        }
        let tsv_path = src.join(format!(
            "DKOMBI2 (Reference_CAF_{CID}_116_117_000)_{CID}_006_007_006.tsv"
        ));
        fs::write(&tsv_path, rows.join("\n") + "\n").unwrap();

        pack_esysplus(root, &root.join("esysplus"), |_| {}).unwrap();

        let keys: Vec<FieldKey> = ref_spec.iter().map(|(k, _, _, _)| k.clone()).collect();
        let h = layout_hash_owned(&keys);
        let funcs: Vec<LayoutFunc> = ref_spec
            .iter()
            .map(|(k, codes, _, _)| {
                let pairs: Vec<(String, String)> =
                    codes.iter().map(|c| ((*c).to_string(), String::new())).collect();
                let mut ps = BTreeSet::new();
                ps.insert(rule_print(&pairs));
                (k.clone(), bset_of(codes), ps)
            })
            .collect();
        let mut layouts: CafdLayouts = HashMap::new();
        layouts
            .entry("3000".into())
            .or_default()
            .insert(h.clone(), funcs);

        // 1. Functions without value names don't count as missing codes
        let idx = load_index(&byindex_dir(root).join(format!("{CID}.tsv.gz"))).unwrap();
        assert_eq!(
            idx[&("3000".into(), "116_117_000".into())].absent[&1],
            bset_of(&["00", "0A"])
        );
        let n = realign_cid(root, CID, &layouts, &mut |_| {}).unwrap();
        assert_eq!(n.get("groups realigned").copied(), Some(1));
        let g = load_pack(&transferred_dir(root).join(format!("{CID}.tsv.gz"))).unwrap();
        let e = &g.groups[&("3000".into(), h.clone())];
        assert_eq!(e.reference.as_deref(), Some("116_117_000"));
        assert_eq!(
            e.functions.get(&(0, 0, "00000001b".into())).map(String::as_str),
            Some("ALPINA_ENABLE")
        );
        assert_eq!(
            e.values
                .get(&(0, 0, "00000001b".into(), "01".into()))
                .map(String::as_str),
            Some("aktiv")
        );
        assert_eq!(
            e.functions.get(&(4, 4, "00000111b".into())).map(String::as_str),
            Some("ECO_MODE")
        );
        assert!(!e.functions.contains_key(&(1, 1, "11111111b".into())));

        // 2. Named values still rule out a layout
        let modified = fs::read_to_string(&tsv_path)
            .unwrap()
            .replace("\tspa\t02", "\t.\t02");
        fs::write(&tsv_path, modified).unwrap();
        fs::remove_file(byindex_dir(root).join(format!("{CID}.tsv.gz"))).unwrap();
        pack_esysplus(root, &root.join("esysplus"), |_| {}).unwrap();

        let idx2 = load_index(&byindex_dir(root).join(format!("{CID}.tsv.gz"))).unwrap();
        assert_eq!(
            idx2[&("3000".into(), "116_117_000".into())].absent[&4],
            bset_of(&["02"])
        );
        let n2 = realign_cid(root, CID, &layouts, &mut |_| {}).unwrap();
        assert_eq!(n2.get("groups realigned").copied().unwrap_or(0), 0);
    }

    // Ported from tests/test_untrimmed.py :: FieldMatch, Vet, Realign, Compat, EsysPlusNameNote
    #[test]
    fn test_field_match_and_vet_and_compat_and_rejected() {
        const CID: &str = "00002458";
        let mut pack = PackData::default();
        let h = layout_hash(&[
            (3, 3, "00000001b"),
            (3, 3, "00000010b"),
            (3, 3, "11111100b"),
            (4, 4, "00000001b"),
            (4, 4, "11111110b"),
        ]);
        let mut g = PackGroup {
            group_name: Some("Applikation".into()),
            ..Default::default()
        };
        g.functions
            .insert((3, 3, "00000001b".into()), "Sportschalter".into());
        g.values.insert(
            (3, 3, "00000001b".into(), "00".into()),
            "nicht aktiv".into(),
        );
        g.values
            .insert((3, 3, "00000001b".into(), "01".into()), "aktiv".into());
        g.functions
            .insert((3, 3, "00000010b".into()), "Allrad".into());
        g.values.insert(
            (3, 3, "00000010b".into(), "00".into()),
            "nicht_aktiv".into(),
        );
        g.values
            .insert((3, 3, "00000010b".into(), "01".into()), "aktiv".into());
        g.functions
            .insert((3, 3, "11111100b".into()), "UNBELEGT".into());
        g.values
            .insert((3, 3, "11111100b".into(), "00".into()), "initwert".into());
        g.functions
            .insert((4, 4, "00000001b".into()), "AGS_US".into());
        g.values.insert(
            (4, 4, "00000001b".into(), "00".into()),
            "nicht_aktiv".into(),
        );
        g.values
            .insert((4, 4, "00000001b".into(), "01".into()), "aktiv".into());
        g.functions
            .insert((4, 4, "11111110b".into()), "UNBELEGT".into());
        g.values
            .insert((4, 4, "11111110b".into(), "00".into()), "initwert".into());
        pack.groups.insert(("3000".into(), h.clone()), g);
        pack.fallback.insert("3000".into(), "Applikation".into());

        let idx = field_index(&pack);
        let m = field_match(&idx, "3000", 4, 4, "00000001b", &set_of(&["00", "01"])).unwrap();
        assert_eq!(m.0, "AGS_US");
        assert_eq!(m.1["00"], "nicht_aktiv");
        assert_eq!(m.1["01"], "aktiv");

        // Split fields don't match
        assert!(field_match(&idx, "3000", 4, 4, "00000010b", &set_of(&["00", "01"])).is_none());
        // Value codes the function lacks reject a layout
        assert!(field_match(&idx, "3000", 3, 3, "00000010b", &set_of(&["00"])).is_none());
        // Fewer packaged value codes allowed
        assert_eq!(
            field_match(&idx, "3000", 4, 4, "11111110b", &set_of(&["00", "01"]))
                .unwrap()
                .0,
            "UNBELEGT"
        );

        // Vet rules
        let mut tr = PackData::default();
        let h2 = layout_hash(&[(3, 3, "00000001b"), (3, 3, "00000110b")]);
        let mut tg = PackGroup::default();
        tg.functions
            .insert((3, 3, "00000001b".into()), "Sportschalter".into());
        tg.functions
            .insert((3, 3, "00000110b".into()), "Allrad".into()); // 2 bits vs BMW 1 bit
        tg.functions
            .insert((3, 3, "00001000b".into()), "DUP".into());
        tg.functions
            .insert((3, 3, "00010000b".into()), "DUP".into());
        tg.functions
            .insert((3, 3, "00100000b".into()), "UNBELEGT".into());
        tg.functions
            .insert((3, 3, "11000000b".into()), "UNBELEGT".into());
        tr.groups.insert(("3000".into(), h2.clone()), tg);

        let (bad, same) = vet_rows(&pack, &tr);
        assert!(same.is_empty());
        assert!(!bad.contains_key(&("3000".into(), h2.clone(), (3, 3, "00000001b".into()))));
        assert!(bad[&("3000".into(), h2.clone(), (3, 3, "00000110b".into()))]
            .contains("another size"));
        assert!(bad[&("3000".into(), h2.clone(), (3, 3, "00001000b".into()))]
            .contains("more than one field"));
        assert!(!bad.contains_key(&("3000".into(), h2.clone(), (3, 3, "00100000b".into()))));

        // Rejected index & esysplus_name
        let tmp = TempDir::new().unwrap();
        let rpath = rejected_dir(tmp.path()).join(format!("{CID}.tsv.gz"));
        save_rejected(
            &rpath,
            &[
                (
                    "F".into(),
                    "3000".into(),
                    h.clone(),
                    "4".into(),
                    "4".into(),
                    "00000001b".into(),
                    "".into(),
                    "US_GEARBOX_SWITCH".into(),
                    format!("{DIFFERS}AGS_US"),
                ),
                (
                    "F".into(),
                    "3000".into(),
                    h.clone(),
                    "3".into(),
                    "3".into(),
                    "00000001b".into(),
                    "".into(),
                    "OTHER_SIZE".into(),
                    "BMW's own X is a field of another size".into(),
                ),
            ],
        )
        .unwrap();
        let rej = rejected_index(&rpath).unwrap();
        assert_eq!(
            esysplus_name(&rej, "3000", 4, 4, "00000001b", "AGS_US (?)").as_deref(),
            Some("US_GEARBOX_SWITCH")
        );
        assert!(esysplus_name(&rej, "3000", 3, 3, "00000001b", "Sportschalter").is_none());

        // Compat merge: BMW wins, G/F/V only
        save_pack(&pack_dir(tmp.path()).join(format!("{CID}.tsv.gz")), &pack).unwrap();
        let mut tr2 = PackData::default();
        let mut tg2 = PackGroup {
            reference: Some("116_064_000".into()),
            ..Default::default()
        };
        tg2.functions
            .insert((3, 3, "00000001b".into()), "OTHER".into());
        tg2.functions
            .insert((5, 5, "00000001b".into()), "NEW_FEATURE".into());
        tg2.rules
            .entry((5, 5, "00000001b".into()))
            .or_default()
            .insert("abc".into());
        tr2.groups.insert(("3000".into(), h.clone()), tg2);
        tr2.fallback.insert("3001".into(), "Fallback".into());
        save_pack(
            &transferred_dir(tmp.path()).join(format!("{CID}.tsv.gz")),
            &tr2,
        )
        .unwrap();

        compat_cid(tmp.path(), CID).unwrap();
        let compat_path = compat_dir(tmp.path()).join(format!("{CID}.tsv.gz"));
        let merged = load_pack(&compat_path).unwrap();
        assert_eq!(
            merged.groups[&("3000".into(), h.clone())].functions[&(3, 3, "00000001b".into())],
            "Sportschalter"
        );
        assert_eq!(
            merged.groups[&("3000".into(), h)].functions[&(5, 5, "00000001b".into())],
            "NEW_FEATURE"
        );
        assert_eq!(merged.fallback["3000"], "Applikation");
        assert_eq!(merged.fallback["3001"], "Fallback");

        let mut raw_text = String::new();
        GzDecoder::new(File::open(&compat_path).unwrap())
            .read_to_string(&mut raw_text)
            .unwrap();
        assert!(!raw_text
            .lines()
            .any(|l| l.starts_with("R\t") || l.starts_with("S\t")));
    }

    // Ported from tests/test_versioned_pack.py :: VersionedBmwNames
    #[test]
    fn test_pack_caf_versioned_w_x_and_field_conflict() {
        const CID: &str = "00002458";
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let src = root.join("caf_src");
        fs::create_dir_all(&src).unwrap();

        let write_caf = |ver: &str, flag_name: &str, off: &str| {
            let p = src.join(format!("cafd_{}.caf.{ver}.xml", CID.to_lowercase()));
            let xml = caf_xml(
                &[
                    (
                        0,
                        0,
                        "00000001b",
                        "SAME_NAME",
                        &[("00", "nicht_aktiv"), ("01", "aktiv")],
                    ),
                    (
                        0,
                        0,
                        "00000010b",
                        flag_name,
                        &[("00", off), ("01", "aktiv")],
                    ),
                ],
                "Applikation",
            );
            fs::write(p, xml).unwrap();
        };

        write_caf("001_000_001", "OLD_NAME", "aus");
        write_caf("001_000_002", "OLD_NAME", "aus");
        write_caf("001_000_005", "NEW_NAME", "nicht_aktiv");

        pack_caf(root, &src, |_| {}).unwrap();
        let pack = load_pack(&pack_dir(root).join(format!("{CID}.tsv.gz"))).unwrap();
        let h = layout_hash(&[(0, 0, "00000001b"), (0, 0, "00000010b")]);
        let g = &pack.groups[&("3000".into(), h.clone())];
        let k: FieldKey = (0, 0, "00000010b".into());

        assert_eq!(g.versions, bset_of(&["001_000_001", "001_000_002", "001_000_005"]));
        assert_eq!(g.functions[&k], "NEW_NAME");
        assert_eq!(
            g.versioned_functions[&k]["OLD_NAME"],
            vec!["001_000_001".to_string(), "001_000_002".to_string()]
        );
        assert_eq!(
            g.versioned_functions[&k]["NEW_NAME"],
            vec!["001_000_005".to_string()]
        );
        assert!(!g.versioned_functions.contains_key(&(0, 0, "00000001b".into())));

        // Conflicting W field lends nothing by field_match
        let fidx = field_index(&pack);
        assert!(field_match(&fidx, "3000", 0, 0, "00000010b", &set_of(&["00", "01"])).is_none());
        assert_eq!(
            field_match(&fidx, "3000", 0, 0, "00000001b", &set_of(&["00", "01"]))
                .unwrap()
                .0,
            "SAME_NAME"
        );

        // Vet accepts any of BMW's W names, and lists all on conflict
        let mut tpack = PackData::default();
        let mut tg = PackGroup::default();
        tg.functions.insert(k.clone(), "OLD_NAME".into());
        tpack.groups.insert(("3000".into(), h.clone()), tg);
        let (bad, same) = vet_rows(&pack, &tpack);
        assert!(bad.is_empty());
        assert!(same.contains(&("3000".into(), h.clone(), k.clone())));

        tpack
            .groups
            .get_mut(&("3000".into(), h.clone()))
            .unwrap()
            .functions
            .insert(k.clone(), "THIRD_NAME".into());
        let (bad2, _) = vet_rows(&pack, &tpack);
        assert!(bad2[&("3000".into(), h, k)].contains("NEW_NAME / OLD_NAME"));
    }

    // Ported from tests/test_untrimmed.py :: Realign::test_names_go_back_on_their_fields
    #[test]
    fn test_realign_neighbourhood_and_transfer_match() {
        const CID: &str = "00002458";
        let ref_lay: Vec<(FieldKey, Vec<&str>, &str)> = vec![
            ((0, 0, "00000001b".into()), vec!["00", "01"], "A_FLAG"),
            ((1, 1, "00011111b".into()), vec!["00", "03", "06"], "SPEED_MIN"),
            ((2, 2, "00111111b".into()), vec!["00", "05", "08"], "SPEED_MAX"),
            ((3, 3, "00000001b".into()), vec!["00", "01"], "B_FLAG"),
        ];
        let new_lay: Vec<(FieldKey, Vec<&str>)> = vec![
            ((0, 0, "00000001b".into()), vec!["00", "01"]),
            ((0, 0, "00001110b".into()), vec!["00", "01", "02"]),
            ((1, 1, "00011111b".into()), vec!["00", "03", "06"]),
            ((2, 2, "00111111b".into()), vec!["00", "05", "08"]),
            ((3, 3, "00000001b".into()), vec!["00", "01"]),
        ];
        let vals_for = |name: &str| -> HashMap<&str, &str> {
            match name {
                "A_FLAG" | "B_FLAG" => [("00", "nicht_aktiv"), ("01", "aktiv")].into(),
                "SPEED_MIN" => [("00", "aus"), ("03", "3_kmh"), ("06", "6_kmh")].into(),
                "SPEED_MAX" => [("00", "aus"), ("05", "5_kmh"), ("08", "8_kmh")].into(),
                _ => HashMap::new(),
            }
        };

        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let names: Vec<&str> = ref_lay.iter().map(|(_, _, n)| *n).collect();

        let ref_keys: Vec<FieldKey> = ref_lay.iter().map(|(k, _, _)| k.clone()).collect();
        let new_keys: Vec<FieldKey> = new_lay.iter().map(|(k, _)| k.clone()).collect();
        let ref_h = layout_hash_owned(&ref_keys);
        let new_h = layout_hash_owned(&new_keys);

        let mut raw = PackData::default();
        for (h, lay) in [
            (
                ref_h.clone(),
                ref_lay
                    .iter()
                    .map(|(k, c, _)| (k.clone(), c.clone()))
                    .collect::<Vec<_>>(),
            ),
            (new_h.clone(), new_lay.clone()),
        ] {
            let mut e = PackGroup {
                reference: Some("150_130_000".into()),
                ..Default::default()
            };
            for (i, (k, codes)) in lay.iter().enumerate() {
                if i < names.len() {
                    let nm = names[i];
                    e.functions.insert(k.clone(), nm.to_string());
                    let vm = vals_for(nm);
                    for x in codes {
                        if let Some(vn) = vm.get(x) {
                            e.values
                                .insert((k.0, k.1, k.2.clone(), (*x).to_string()), (*vn).to_string());
                        }
                    }
                }
            }
            raw.groups.insert(("3000".into(), h), e);
        }
        save_pack(&raw_dir(root).join(format!("{CID}.tsv.gz")), &raw).unwrap();

        let make_lf = |lay: &[(FieldKey, Vec<&str>)]| -> Vec<LayoutFunc> {
            lay.iter()
                .map(|(k, codes)| {
                    let pairs: Vec<(String, String)> = codes
                        .iter()
                        .map(|c| ((*c).to_string(), String::new()))
                        .collect();
                    let mut ps = BTreeSet::new();
                    ps.insert(rule_print(&pairs));
                    (k.clone(), bset_of(codes), ps)
                })
                .collect()
        };
        let mut layouts: CafdLayouts = HashMap::new();
        layouts.entry("3000".into()).or_default().insert(
            ref_h.clone(),
            make_lf(
                &ref_lay
                    .iter()
                    .map(|(k, c, _)| (k.clone(), c.clone()))
                    .collect::<Vec<_>>(),
            ),
        );
        layouts
            .entry("3000".into())
            .or_default()
            .insert(new_h.clone(), make_lf(&new_lay));

        realign_cid(root, CID, &layouts, &mut |_| {}).unwrap();
        let g = load_pack(&transferred_dir(root).join(format!("{CID}.tsv.gz"))).unwrap();
        let r_entry = &g.groups[&("3000".into(), ref_h)];
        let n_entry = &g.groups[&("3000".into(), new_h)];
        assert_eq!(r_entry.reference.as_deref(), Some("150_130_000"));
        assert_eq!(r_entry.functions.len(), 4);
        assert_eq!(n_entry.functions.len(), 3);
        assert_eq!(
            n_entry.functions[&(1, 1, "00011111b".into())],
            "SPEED_MIN"
        );
        assert_eq!(
            n_entry.functions[&(2, 2, "00111111b".into())],
            "SPEED_MAX"
        );
        assert_eq!(n_entry.functions[&(3, 3, "00000001b".into())], "B_FLAG");
        assert!(!n_entry.functions.contains_key(&(0, 0, "00000001b".into())));
        assert_eq!(
            n_entry.values[&(1, 1, "00011111b".into(), "03".into())],
            "3_kmh"
        );

        let tidx = transfer_index(&g);
        assert_eq!(
            transfer_match(&tidx, "3000", 1, 1, "00011111b", &set_of(&["00", "03", "06"]))
                .unwrap()
                .0,
            "SPEED_MIN"
        );
        assert!(
            transfer_match(&tidx, "3000", 0, 0, "00001110b", &set_of(&["00", "01", "02"])).is_none()
        );
        // Flag (<= 2 codes) never matches without rule print
        assert!(
            transfer_match(&tidx, "3000", 3, 3, "00000001b", &set_of(&["00", "01"])).is_none()
        );
    }

    #[test]
    fn test_pack_dumps_pack_db_realign_and_load_dir_packs() {
        const CID: &str = "00002458";
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();

        // 1. pack_dumps
        let dumps = root.join("dumps");
        fs::create_dir_all(&dumps).unwrap();
        fs::write(
            dumps.join(format!("CAFD_{CID}_008_000_001.xml")),
            format!(
                "<CafdDefinition cafdId=\"{CID}\" ecu=\"EGS (Reference:CAF_{CID}_150_130_000)\">\
                 <Group id=\"3000\" name=\"Applikation\">\
                 <Function name=\"SPEED_MIN\" start=\"1\" end=\"1\" mask=\"00011111b\">\
                   <Value code=\"00\" label=\"aus\"/>\
                   <Value code=\"03\" label=\"3_kmh\"/>\
                   <Value code=\"06\" label=\"6_kmh\"/>\
                 </Function>\
                 </Group></CafdDefinition>"
            ),
        )
        .unwrap();
        pack_dumps(root, &dumps, |_| {}).unwrap();

        let raw_packs = load_dir_packs(&raw_dir(root), Some(&set_of(&[CID]))).unwrap();
        assert_eq!(raw_packs.len(), 1);
        let h = layout_hash(&[(1, 1, "00011111b")]);
        assert_eq!(
            raw_packs[CID].groups[&("3000".into(), h.clone())].reference.as_deref(),
            Some("150_130_000")
        );

        // 2. Build a minimal definition DB and run full realign() + pack_db()
        let db_path = root.join("defs.sqlite");
        {
            let con = Connection::open(&db_path).unwrap();
            con.execute_batch(
                "CREATE TABLE cafd(pk INTEGER PRIMARY KEY, cafd_id TEXT, version TEXT);
                 CREATE TABLE datagroup(pk INTEGER PRIMARY KEY, cafd_pk INT, address TEXT, name TEXT, name_source TEXT);
                 CREATE TABLE func(pk INTEGER PRIMARY KEY, cafd_pk INT, dg_pk INT, address TEXT, idx INT, start INT, end INT, mask TEXT, name TEXT, name_source TEXT);
                 CREATE TABLE rule(id INTEGER PRIMARY KEY, raw TEXT);
                 CREATE TABLE val(pk INTEGER PRIMARY KEY, func_pk INT, idx INT, hex TEXT, rule_id INT, label TEXT, label_source TEXT);
                 INSERT INTO cafd VALUES(1, '00002458', '008_000_001');
                 INSERT INTO datagroup VALUES(1, 1, '3000', 'Applikation', 'untrimmed');
                 INSERT INTO func VALUES(1, 1, 1, '3000', 0, 1, 1, '00011111b', 'SPEED_MIN', 'untrimmed');
                 INSERT INTO val VALUES(1, 1, 0, '00', NULL, 'wert_01 aus [default]', 'untrimmed');
                 INSERT INTO val VALUES(2, 1, 1, '03', NULL, 'wert_02 3_kmh [SA123]', 'untrimmed');
                 INSERT INTO val VALUES(3, 1, 2, '06', NULL, 'wert_03 6_kmh [SA456]', 'untrimmed');",
            )
            .unwrap();
        }

        realign(root, &[db_path.clone()], Some(&set_of(&[CID])), |_| {}).unwrap();
        let tr = load_pack(&transferred_dir(root).join(format!("{CID}.tsv.gz"))).unwrap();
        assert_eq!(
            tr.groups[&("3000".into(), h.clone())].functions[&(1, 1, "00011111b".into())],
            "SPEED_MIN"
        );
        // Compat pack should have been generated by vet inside realign
        assert!(compat_dir(root).join(format!("{CID}.tsv.gz")).is_file());

        // pack_db into a fresh root
        let tmp2 = TempDir::new().unwrap();
        pack_db(tmp2.path(), &db_path, None, |_| {}).unwrap();
        let raw2 = load_pack(&raw_dir(tmp2.path()).join(format!("{CID}.tsv.gz"))).unwrap();
        assert_eq!(
            raw2.groups[&("3000".into(), h.clone())].values[&(1, 1, "00011111b".into(), "03".into())],
            "3_kmh"
        );
    }

    #[test]
    fn test_smoke_real_repo_stats() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest_dir.parent().and_then(|p| p.parent()).unwrap();
        let mut lines = Vec::new();
        stats(repo_root, |l| lines.push(l.to_string())).unwrap();
        assert_eq!(lines.len(), 5);
        for l in &lines {
            println!("STATS: {l}");
        }
        assert!(lines[0].starts_with("BMW's own names: "));
    }

    /// Regression (rust-test 8b4048f): when a one-function reference doesn't fit any layout (here E-Sys Plus names
    /// codes 2B/2D that the only layout lacks, and that layout has 00/01 the reference shows without names), realign
    /// names nothing. 8b4048f fell back to "the only single-function layout at the address" and wrote MAX_MUX onto
    /// 000026F7 group 3004 of 049_008_008, where the field is COD_OBD_ON.
    #[test]
    fn test_realign_single_function_reference_that_does_not_fit_names_nothing() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        const CID: &str = "000026F7";

        let mut byidx: ByIndexData = BTreeMap::new();
        let mut e = ByIndexEntry::default();
        e.group_name = Some("OBD_MULTIPLEXER".into());
        e.func_names.insert(0, "MAX_MUX".into());
        e.param_names.entry(0).or_default().insert("2B".into(), "default".into());
        e.param_names.entry(0).or_default().insert("2D".into(), "45".into());
        e.absent.entry(0).or_default().extend(["00".into(), "01".into(), "29".into(), "2E".into()]);
        byidx.insert(("3004".into(), "064_115_000".into()), e);
        save_index(&byindex_dir(root).join(format!("{CID}.tsv.gz")), &byidx).unwrap();

        let db_path = root.join("defs.sqlite");
        {
            let con = Connection::open(&db_path).unwrap();
            con.execute_batch(
                "CREATE TABLE cafd(pk INTEGER PRIMARY KEY, cafd_id TEXT, version TEXT);
                 CREATE TABLE datagroup(pk INTEGER PRIMARY KEY, cafd_pk INT, address TEXT, name TEXT, name_source TEXT);
                 CREATE TABLE func(pk INTEGER PRIMARY KEY, cafd_pk INT, dg_pk INT, address TEXT, idx INT, start INT, end INT, mask TEXT, name TEXT, name_source TEXT);
                 CREATE TABLE rule(id INTEGER PRIMARY KEY, raw TEXT);
                 CREATE TABLE val(pk INTEGER PRIMARY KEY, func_pk INT, idx INT, hex TEXT, rule_id INT, label TEXT, label_source TEXT);
                 INSERT INTO cafd VALUES(1, '000026F7', '049_008_008');
                 INSERT INTO datagroup VALUES(1, 1, '3004', NULL, NULL);
                 INSERT INTO func VALUES(1, 1, 1, '3004', 0, 0, 0, '11111111b', '3004_0_0_255', 'derived');
                 INSERT INTO val VALUES(1, 1, 0, '00', NULL, 'wert_01', 'derived');
                 INSERT INTO val VALUES(2, 1, 1, '01', NULL, 'wert_02', 'derived');",
            )
            .unwrap();
        }

        realign(root, &[db_path], Some(&set_of(&[CID])), |_| {}).unwrap();
        let tr = load_pack(&transferred_dir(root).join(format!("{CID}.tsv.gz"))).unwrap();
        assert!(
            tr.groups.values().all(|g| g.functions.is_empty()),
            "no function may be named from a reference that doesn't fit"
        );
    }

    /// Regression (Rust port H2): when two layouts fit a reference equally well, realign takes the first one in DB
    /// order, like Python's insertion-ordered dict, not the lowest hash (the BTreeMap order dropped or moved names in
    /// 000017BC 3131, 0000570F 3091 and 000040F8 3001).
    #[test]
    fn test_realign_tie_takes_first_layout_in_db_order() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        const CID: &str = "0000AAAA";
        let la = [(0i64, 0i64, "11111111b"), (1, 1, "11111111b")];
        let lb = [(0i64, 0i64, "11111111b"), (1, 1, "00000001b")];
        let (ha, hb) = (layout_hash(&la), layout_hash(&lb));
        // insert the layout whose hash sorts LAST first, so DB order and hash order disagree
        let (first, second, h_first) = if ha > hb { (la, lb, ha) } else { (lb, la, hb) };

        let mut byidx: ByIndexData = BTreeMap::new();
        let mut e = ByIndexEntry::default();
        e.func_names.insert(0, "FOO".into());
        for (hx, n) in [("00", "aus"), ("01", "ein"), ("02", "auto")] {
            e.param_names.entry(0).or_default().insert(hx.into(), n.into());
        }
        byidx.insert(("3000".into(), "010_000_000".into()), e);
        save_index(&byindex_dir(root).join(format!("{CID}.tsv.gz")), &byidx).unwrap();

        let db_path = root.join("defs.sqlite");
        {
            let con = Connection::open(&db_path).unwrap();
            con.execute_batch(
                "CREATE TABLE cafd(pk INTEGER PRIMARY KEY, cafd_id TEXT, version TEXT);
                 CREATE TABLE datagroup(pk INTEGER PRIMARY KEY, cafd_pk INT, address TEXT, name TEXT, name_source TEXT);
                 CREATE TABLE func(pk INTEGER PRIMARY KEY, cafd_pk INT, dg_pk INT, address TEXT, idx INT, start INT, end INT, mask TEXT, name TEXT, name_source TEXT);
                 CREATE TABLE rule(id INTEGER PRIMARY KEY, raw TEXT);
                 CREATE TABLE val(pk INTEGER PRIMARY KEY, func_pk INT, idx INT, hex TEXT, rule_id INT, label TEXT, label_source TEXT);
                 INSERT INTO cafd VALUES(1, '0000AAAA', '001_000_000');
                 INSERT INTO cafd VALUES(2, '0000AAAA', '002_000_000');
                 INSERT INTO datagroup VALUES(1, 1, '3000', NULL, NULL);
                 INSERT INTO datagroup VALUES(2, 2, '3000', NULL, NULL);",
            )
            .unwrap();
            let mut fpk = 0;
            for (dg, lay) in [(1, first), (2, second)] {
                for (i, (st, en, m)) in lay.iter().enumerate() {
                    fpk += 1;
                    con.execute(
                        "INSERT INTO func VALUES(?, ?, ?, '3000', ?, ?, ?, ?, 'x', 'derived')",
                        rusqlite::params![fpk, dg, dg, i as i64, st, en, m],
                    )
                    .unwrap();
                    for (vi, hx) in ["00", "01", "02"].iter().enumerate() {
                        con.execute(
                            "INSERT INTO val(func_pk, idx, hex, rule_id, label, label_source) VALUES(?, ?, ?, NULL, 'w', 'derived')",
                            rusqlite::params![fpk, vi as i64, hx],
                        )
                        .unwrap();
                    }
                }
            }
        }

        realign(root, &[db_path], Some(&set_of(&[CID])), |_| {}).unwrap();
        let tr = load_pack(&transferred_dir(root).join(format!("{CID}.tsv.gz"))).unwrap();
        let refs: Vec<&String> = tr
            .groups
            .iter()
            .filter(|(_, g)| g.reference.as_deref() == Some("010_000_000"))
            .map(|((_, h), _)| h)
            .collect();
        assert_eq!(refs, vec![&h_first], "the reference belongs to the first layout in DB order");
    }

    /// One-function groups get E-Sys Plus's name when every version shows a value the reference names (2026-12-14).
    /// Mirrors tests/test_one_function_groups.py Realign.
    fn one_fn_realign(
        cid: &str,
        byidx_rows: &[(usize, &str, &str, &str)],
        nfuncs_in_ref: usize,
        versions: &[&[&str]],
        k: FieldKey,
    ) -> (BTreeMap<&'static str, usize>, Option<PackGroup>) {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let mut byidx: ByIndexData = BTreeMap::new();
        let mut e = ByIndexEntry::default();
        e.group_name = Some("G3004".into());
        for (i, fname, code, vn) in byidx_rows {
            e.func_names.insert(*i, fname.to_string());
            if vn.is_empty() {
                e.absent.entry(*i).or_default().insert(code.to_string());
            } else {
                e.param_names.entry(*i).or_default().insert(code.to_string(), vn.to_string());
            }
        }
        assert_eq!(e.func_names.len(), nfuncs_in_ref);
        byidx.insert(("3004".into(), "120_068_000".into()), e);
        save_index(&byindex_dir(root).join(format!("{cid}.tsv.gz")), &byidx).unwrap();
        let h = layout_hash(&[(k.0, k.1, k.2.as_str())]);
        let mut layouts: CafdLayouts = HashMap::new();
        layouts
            .entry("3004".into())
            .or_default()
            .insert(h.clone(), vec![(k.clone(), bset_of(versions[0]), BTreeSet::new())]);
        let mut one_fn = OneFnCodes::new();
        one_fn.insert(("3004".into(), h.clone()), versions.iter().map(|v| bset_of(v)).collect());
        let n = realign_cid_one_fn(root, cid, &layouts, &one_fn, &mut |_| {}).unwrap();
        let tr = load_pack(&transferred_dir(root).join(format!("{cid}.tsv.gz"))).unwrap();
        (n, tr.groups.get(&("3004".to_string(), h)).cloned())
    }

    #[test]
    fn test_one_function_data_table_with_a_named_value_in_every_version_is_named() {
        let k: FieldKey = (0, 251, "11111111b".into());
        let (n, g) = one_fn_realign(
            "000043AF",
            &[(0, "Lmm2_Data", "AA", "Wert_1"), (0, "Lmm2_Data", "BB", "")],
            1,
            &[&["AA", "BB"], &["AA", "CC"]],
            k.clone(),
        );
        assert_eq!(n.get("one-function layouts named by value evidence"), Some(&1));
        let g = g.unwrap();
        assert_eq!(g.functions[&k], "Lmm2_Data");
        assert_eq!(g.values.len(), 1);
        assert_eq!(g.values[&(0, 251, "11111111b".into(), "AA".into())], "Wert_1");
        assert_eq!(g.group_name.as_deref(), Some("G3004"));
    }

    #[test]
    fn test_one_function_data_table_of_the_references_shape_is_named_without_a_shared_value() {
        // 000043AF 016_020_000 Lmm1: other presets than the reference's, same one 252-byte function
        let k: FieldKey = (0, 251, "11111111b".into());
        let (ab, cd, v1, v2) = ("AB".repeat(252), "CD".repeat(252), "01".repeat(252), "02".repeat(252));
        let (n, g) = one_fn_realign(
            "000043AF",
            &[(0, "Lmm1_Data", ab.as_str(), "Wert_1"), (0, "Lmm1_Data", cd.as_str(), "Wert_2")],
            1,
            &[&[v1.as_str()], &[v2.as_str()]],
            k.clone(),
        );
        assert_eq!(n.get("one-function layouts named by value evidence"), Some(&1));
        assert_eq!(g.unwrap().functions[&k], "Lmm1_Data");
    }

    #[test]
    fn test_one_function_two_references_with_the_same_name_but_other_presets_agree() {
        // 000017BC 3042: both references say CAH_SMO_DYN_PARAM_DATA, each names its own presets
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let k: FieldKey = (0, 251, "11111111b".into());
        let (ab, cd, v01) = ("AB".repeat(252), "CD".repeat(252), "01".repeat(252));
        let mut byidx: ByIndexData = BTreeMap::new();
        for (r, own, own_name, shared_name) in
            [("120_068_000", &ab, "Wert_1", "Wert_9"), ("130_001_000", &cd, "Wert_2", "Wert_8")]
        {
            let mut e = ByIndexEntry::default();
            e.group_name = Some("Lmm1".into());
            e.func_names.insert(0, "Lmm1_Data".into());
            let p = e.param_names.entry(0).or_default();
            p.insert(own.clone(), own_name.into());
            p.insert(v01.clone(), shared_name.into());
            byidx.insert(("3003".into(), r.into()), e);
        }
        save_index(&byindex_dir(root).join("000043AF.tsv.gz"), &byidx).unwrap();
        let h = layout_hash(&[(0, 251, "11111111b")]);
        let mut layouts: CafdLayouts = HashMap::new();
        layouts.entry("3003".into()).or_default().insert(h.clone(), vec![(k.clone(), bset_of(&[&v01]), BTreeSet::new())]);
        let mut one_fn = OneFnCodes::new();
        one_fn.insert(("3003".into(), h.clone()), vec![bset_of(&[&v01])]);
        let n = realign_cid_one_fn(root, "000043AF", &layouts, &one_fn, &mut |_| {}).unwrap();
        assert_eq!(n.get("one-function layouts named by value evidence"), Some(&1));
        let g = &load_pack(&transferred_dir(root).join("000043AF.tsv.gz")).unwrap().groups[&("3003".to_string(), h)];
        assert_eq!(g.functions[&k], "Lmm1_Data");
        assert!(!g.values.contains_key(&(0, 251, "11111111b".into(), v01.clone()))); // Wert_9 vs Wert_8
    }

    #[test]
    fn test_one_function_data_table_of_another_length_is_not_named_by_shape() {
        let k: FieldKey = (0, 251, "11111111b".into());
        let (ab, v1) = ("AB".repeat(200), "01".repeat(252));
        let (n, _g) =
            one_fn_realign("000043AF", &[(0, "Lmm1_Data", ab.as_str(), "Wert_1")], 1, &[&[v1.as_str()]], k);
        assert_eq!(n.get("one-function layouts named by value evidence"), None);
    }

    #[test]
    fn test_one_function_version_without_a_named_value_keeps_the_layout_unnamed() {
        // 000026F7 group 3004: the same one-byte layout is 00/01 in 049_x and 2B/2D/2E in 051_x
        let k: FieldKey = (0, 0, "11111111b".into());
        let (n, g) = one_fn_realign(
            "000026F7",
            &[(0, "MAX_MUX", "2B", "default"), (0, "MAX_MUX", "2D", "45"), (0, "MAX_MUX", "2E", "")],
            1,
            &[&["00", "01"], &["29"], &["2B", "2D", "2E"]],
            k.clone(),
        );
        assert_eq!(n.get("one-function layouts named by value evidence"), None);
        assert!(g.is_none_or(|g| !g.functions.contains_key(&k)));
    }

    #[test]
    fn test_one_function_one_byte_fields_are_left_alone() {
        // 00 or 01 matches any one-byte setting: a reused address borrowed another group's name that way
        let k: FieldKey = (0, 0, "11111111b".into());
        let (n, g) = one_fn_realign(
            "00003860",
            &[(0, "SIGNATURE_X", "00", "Wert_1"), (0, "SIGNATURE_X", "01", "")],
            1,
            &[&["00", "01"], &["00"]],
            k.clone(),
        );
        assert_eq!(n.get("one-function layouts named by value evidence"), None);
        assert!(g.is_none_or(|g| !g.functions.contains_key(&k)));
    }

    #[test]
    fn test_one_function_reference_with_more_functions_there_is_not_used() {
        let k: FieldKey = (0, 251, "11111111b".into());
        let (n, g) = one_fn_realign(
            "000043AF",
            &[(0, "Lmm2_Data", "AA", "Wert_1"), (1, "Lmm2_Extra", "01", "Wert_1")],
            2,
            &[&["AA"], &["AA", "CC"]],
            k.clone(),
        );
        assert_eq!(n.get("one-function layouts named by value evidence"), None);
        assert!(g.is_none_or(|g| !g.functions.contains_key(&k)));
    }
}
