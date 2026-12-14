//! Unified BimmerCode Backup Editor engine (`iOS .cod` and `Android .dat`).
//!
//! Decoupled from `crate::config`: callers pass an explicit [`BcPaths`] struct (and callbacks for
//! decrypting/building definitions in [`ensure_defs`]).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{Local, TimeZone};
use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use super::bc_android::{is_dat_path, Dat};
use super::bplist_patch::{cod_filename_regex, Cod};
use super::{extract, insert, parse_bin_mask};

/// Explicit workspace paths for the BimmerCode Backup Editor (decoupled from `crate::config`).
#[derive(Debug, Clone)]
pub struct BcPaths {
    /// `<workspace>/bimmercode`
    pub ws: PathBuf,
    /// `<ws>/originals` — read-only copies of user backups (never modified by edits).
    pub orig: PathBuf,
    /// `<ws>/decoded` — readable `.txt` + raw `.json` dumps.
    pub dec: PathBuf,
    /// `<ws>/out` — newly written edited backups.
    pub out: PathBuf,
    /// `<ws>/edits` — TSV edit scripts for batch apply.
    pub edits: PathBuf,
    /// `<workspace>/cafd_defs_backups.sqlite`
    pub db: PathBuf,
    /// `<db>.json` — mtime/version staleness stamp.
    pub stamp: PathBuf,
    /// `<workspace>/cafd_cache/backups` — decrypted CAFD XML `.xml.gz` cache.
    pub bcache: PathBuf,
    /// Optional source folder where BimmerCode backups are imported from.
    pub src: Option<PathBuf>,
    /// Optional psdzdata root (contains `swe/cafd/cafd_<id>.caf.<ver>`).
    pub psdzdata: Option<PathBuf>,
    /// Optional decrypted FA->FP XML path.
    pub fafp: Option<PathBuf>,
    /// Configured ISTA DB path string (tracked in stamp).
    pub ista_db: String,
    /// Configured series/context string (tracked in stamp).
    pub context: String,
    /// Input files/directories whose newest mtime invalidates the backup DB stamp.
    pub inputs: Vec<PathBuf>,
    /// Optional `docs/EXAMPLE_edits.tsv` template path.
    pub example_edits: Option<PathBuf>,
}

impl BcPaths {
    /// Construct standard `BcPaths` rooted under `workspace`.
    pub fn new(workspace: impl AsRef<Path>) -> Self {
        let workspace = workspace.as_ref();
        let ws = workspace.join("bimmercode");
        let db = workspace.join("cafd_defs_backups.sqlite");
        let stamp = PathBuf::from(format!("{}.json", db.display()));
        Self {
            orig: ws.join("originals"),
            dec: ws.join("decoded"),
            out: ws.join("out"),
            edits: ws.join("edits"),
            ws,
            db,
            stamp,
            bcache: workspace.join("cafd_cache").join("backups"),
            src: None,
            psdzdata: None,
            fafp: None,
            ista_db: String::new(),
            context: String::new(),
            inputs: Vec::new(),
            example_edits: None,
        }
    }
}

/// Platform of a BimmerCode backup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Ios,
    Android,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Ios => "iOS",
            Platform::Android => "Android",
        }
    }
}

/// Unified BimmerCode backup supporting both iOS `.cod` and Android `.dat`.
#[derive(Debug, Clone)]
pub enum Backup {
    Ios(Cod),
    Android(Dat),
}

impl Backup {
    /// Open either an Android `.dat` or iOS `.cod` backup based on file extension.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if is_dat_path(path) {
            Ok(Backup::Android(Dat::open(path)?))
        } else {
            Ok(Backup::Ios(Cod::open(path)?))
        }
    }

    pub fn platform(&self) -> Platform {
        match self {
            Backup::Ios(_) => Platform::Ios,
            Backup::Android(_) => Platform::Android,
        }
    }

    pub fn platform_str(&self) -> &'static str {
        self.platform().as_str()
    }

    pub fn path(&self) -> &Path {
        match self {
            Backup::Ios(c) => &c.path,
            Backup::Android(d) => &d.path,
        }
    }

    pub fn vin(&self) -> &str {
        match self {
            Backup::Ios(c) => &c.vin,
            Backup::Android(d) => &d.vin,
        }
    }

    pub fn ecu_id(&self) -> &str {
        match self {
            Backup::Ios(c) => &c.ecu_id,
            Backup::Android(d) => &d.ecu_id,
        }
    }

    pub fn diag(&self) -> Option<u32> {
        match self {
            Backup::Ios(c) => Some(c.diag),
            Backup::Android(d) => d.diag,
        }
    }

    pub fn cafd(&self) -> &str {
        match self {
            Backup::Ios(c) => &c.cafd,
            Backup::Android(d) => &d.cafd,
        }
    }

    pub fn ver(&self) -> &str {
        match self {
            Backup::Ios(c) => &c.ver,
            Backup::Android(d) => &d.ver,
        }
    }

    pub fn cafds(&self) -> &[(String, String)] {
        match self {
            Backup::Ios(c) => &c.cafds,
            Backup::Android(d) => &d.cafds,
        }
    }

    pub fn ts(&self) -> i64 {
        match self {
            Backup::Ios(c) => c.ts,
            Backup::Android(d) => d.ts,
        }
    }

    pub fn when(&self) -> String {
        match self {
            Backup::Ios(c) => c.when(),
            Backup::Android(d) => d.when(),
        }
    }

    pub fn has_block(&self, addr: &str) -> bool {
        match self {
            Backup::Ios(c) => c.has_block(addr),
            Backup::Android(d) => d.has_block(addr),
        }
    }

    pub fn blocks(&self) -> BTreeMap<String, Vec<u8>> {
        match self {
            Backup::Ios(c) => c.blocks(),
            Backup::Android(d) => d.blocks(),
        }
    }

    /// Write a byte-exact in-place patched copy of this backup to `out_path`.
    pub fn save_as(
        &self,
        out_path: impl AsRef<Path>,
        blocks: &BTreeMap<String, Vec<u8>>,
    ) -> Result<()> {
        match self {
            Backup::Ios(c) => c.save_as(out_path, blocks),
            Backup::Android(d) => d.save_as(out_path, blocks),
        }
    }
}

/// Open a BimmerCode backup (iOS `.cod` or Android `.dat`).
pub fn open_backup(path: impl AsRef<Path>) -> Result<Backup> {
    Backup::open(path)
}

/// List backup files (`*.cod`, `*.dat`) in `folder`.
///
/// When `include_out_subdirs` is `true`, also includes `*/*.dat` (one subdirectory deep, matching
/// how Android edits are saved in `out/<timestamp>/<file>.dat`).
pub fn backup_files(folder: impl AsRef<Path>, include_out_subdirs: bool) -> Vec<PathBuf> {
    let folder = folder.as_ref();
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(folder) else {
        return out;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() {
            if is_backup_file(&p) {
                out.push(p);
            }
        } else if include_out_subdirs && p.is_dir() {
            if let Ok(sub_entries) = fs::read_dir(&p) {
                for sub in sub_entries.flatten() {
                    let sp = sub.path();
                    if sp.is_file() && is_dat_path(&sp) {
                        out.push(sp);
                    }
                }
            }
        }
    }
    out.sort();
    out
}

fn is_backup_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cod") || e.eq_ignore_ascii_case("dat"))
}

/// Format diagnostic address as `"0x63"` or `"-"` when absent (Android).
pub fn diag_txt(backup: &Backup) -> String {
    match backup.diag() {
        Some(d) => format!("0x{d:02X}"),
        None => "-".to_string(),
    }
}

/// Return `true` if `backup` lives inside `paths.out`.
pub fn is_out(paths: &BcPaths, backup: &Backup) -> bool {
    is_inside_dir(backup.path(), &paths.out)
}

fn is_inside_dir(path: &Path, dir: &Path) -> bool {
    let norm_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let norm_dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    norm_path.starts_with(&norm_dir)
}

/// Summary row for listing backups.
#[derive(Debug, Clone)]
pub struct BackupSummary {
    pub path: PathBuf,
    pub is_out: bool,
    pub platform: Platform,
    pub diag: Option<u32>,
    pub ecu: String,
    pub cafd: String,
    pub ver: String,
    pub ts: i64,
    pub when: String,
}

/// Open every readable backup in `originals/` and `out/`.
pub fn all_backups(paths: &BcPaths) -> Vec<Backup> {
    let mut files = backup_files(&paths.orig, false);
    files.extend(backup_files(&paths.out, true));
    files
        .into_iter()
        .filter_map(|p| open_backup(&p).ok())
        .collect()
}

/// List all backups in `originals/` and `out/`, sorted by `(diag, ts)`.
pub fn list_backups(con: Option<&Connection>, paths: &BcPaths) -> Vec<BackupSummary> {
    let mut backups = all_backups(paths);
    backups.sort_by_key(|b| (b.diag().unwrap_or(999), b.ts()));
    backups
        .into_iter()
        .map(|b| BackupSummary {
            is_out: is_out(paths, &b),
            ecu: ecu_name(con, &b),
            diag: b.diag(),
            platform: b.platform(),
            cafd: b.cafd().to_string(),
            ver: b.ver().to_string(),
            ts: b.ts(),
            when: b.when(),
            path: b.path().to_path_buf(),
        })
        .collect()
}

// ------------------------------------------------------------------ DB schema & queries

/// Function definition row joined with its datagroup and CAFD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuncRow {
    pub pk: i64,
    pub addr: String,
    pub group: String,
    pub dg_class: String,
    pub name: String,
    pub start: usize,
    pub end: usize,
    pub mask: String,
    pub comment: String,
    pub hint: String,
    pub cafd: String,
}

/// Value option row for a function (`val` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValRow {
    pub idx: i64,
    pub hex: String,
    pub label: String,
    pub is_default: bool,
}

/// Open the backup definition SQLite DB in read-only mode.
pub fn open_db_ro(db_path: impl AsRef<Path>) -> Result<Connection> {
    let db_path = db_path.as_ref();
    Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("failed to open definition DB {}", db_path.display()))
}

/// Return `true` if editing `f` must be refused (SYSTEM / signature datagroup or protected
/// `TL_ID` / `CAF_ID` / `SIGNATURE` entry).
pub fn is_protected_func(f: &FuncRow) -> bool {
    if f.dg_class.eq_ignore_ascii_case("SYSTEM") {
        return true;
    }
    let name_up = f.name.to_ascii_uppercase();
    let grp_up = f.group.to_ascii_uppercase();
    matches!(name_up.as_str(), "TL_ID" | "CAF_ID" | "SIGNATURE")
        || matches!(grp_up.as_str(), "TL_ID" | "CAF_ID" | "SIGNATURE")
}

/// Functions of every CAFD listed in `backup`, restricted to datagroups the backup holds.
/// Also returns any `(cafd_id_ver)` strings missing from the definition DB.
pub fn functions_with_missing(
    con: &Connection,
    backup: &Backup,
) -> Result<(Vec<FuncRow>, Vec<String>)> {
    let mut out = Vec::new();
    let mut missing = Vec::new();
    let mut stmt = con.prepare(
        "SELECT f.pk, f.address, coalesce(d.name, ''), coalesce(d.dg_class, ''), \
         f.name, f.start, f.end, f.mask, coalesce(f.comment, ''), coalesce(f.hint, '') \
         FROM func f \
         JOIN datagroup d ON d.pk = f.dg_pk \
         JOIN cafd c ON c.pk = f.cafd_pk \
         WHERE c.cafd_id = ?1 AND c.version = ?2 \
         ORDER BY f.pk",
    )?;

    for (cid, ver) in backup.cafds() {
        let cafd_tag = format!("{cid}_{ver}");
        let rows = stmt
            .query_map([cid.as_str(), ver.as_str()], |r| {
                let start: i64 = r.get(5)?;
                let end: i64 = r.get(6)?;
                Ok(FuncRow {
                    pk: r.get(0)?,
                    addr: r.get(1)?,
                    group: r.get(2)?,
                    dg_class: r.get(3)?,
                    name: r.get(4)?,
                    start: start.max(0) as usize,
                    end: end.max(0) as usize,
                    mask: r.get(7)?,
                    comment: r.get(8)?,
                    hint: r.get(9)?,
                    cafd: cafd_tag.clone(),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        if rows.is_empty() {
            missing.push(cafd_tag);
            continue;
        }
        for row in rows {
            if backup.has_block(&row.addr) {
                out.push(row);
            }
        }
    }

    if out.is_empty() {
        bail!(
            "none of this backup's CAFDs are in the definition DB: {}",
            missing.join(", ")
        );
    }

    out.sort_by(|a, b| {
        a.addr
            .cmp(&b.addr)
            .then_with(|| a.start.cmp(&b.start))
            .then_with(|| a.pk.cmp(&b.pk))
    });
    Ok((out, missing))
}

/// Functions of every CAFD listed in `backup`, restricted to datagroups the backup holds.
pub fn functions(con: &Connection, backup: &Backup) -> Result<Vec<FuncRow>> {
    Ok(functions_with_missing(con, backup)?.0)
}

/// Every listed value option for function `fpk`, ordered by `idx`.
pub fn values(con: &Connection, fpk: i64) -> Result<Vec<ValRow>> {
    let mut stmt = con.prepare(
        "SELECT idx, hex, coalesce(label, ''), coalesce(is_default, 0) \
         FROM val WHERE func_pk = ?1 ORDER BY idx",
    )?;
    let rows = stmt
        .query_map([fpk], |r| {
            let is_def: i64 = r.get(3)?;
            Ok(ValRow {
                idx: r.get(0)?,
                hex: r.get(1)?,
                label: r.get(2)?,
                is_default: is_def != 0,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Look up the display label for hex value `hx` of function `fpk`.
pub fn label_for(con: &Connection, fpk: i64, hx: &str) -> Result<String> {
    let mut stmt = con.prepare(
        "SELECT label FROM val WHERE func_pk = ?1 AND hex = ?2 ORDER BY idx LIMIT 1",
    )?;
    let mut rows = stmt.query(rusqlite::params![fpk, hx])?;
    if let Some(row) = rows.next()? {
        let lab: Option<String> = row.get(0)?;
        if let Some(s) = lab {
            return Ok(s);
        }
    }
    Ok("(custom value)".to_string())
}

/// Resolve the ECU name for a backup from the definition DB, falling back to diagnostic address
/// or BimmerCode ECU id.
pub fn ecu_name(con: Option<&Connection>, backup: &Backup) -> String {
    if let Some(con) = con {
        if let Ok(mut stmt) = con.prepare("SELECT ecu FROM cafd WHERE cafd_id = ?1 LIMIT 1") {
            if let Ok(mut rows) = stmt.query([backup.cafd()]) {
                if let Ok(Some(row)) = rows.next() {
                    if let Ok(Some(ecu)) = row.get::<_, Option<String>>(0) {
                        if let Some(first) = ecu.split(',').next() {
                            if !first.is_empty() {
                                return first.to_string();
                            }
                        }
                    }
                }
            }
        }
    }
    match backup.diag() {
        Some(d) => format!("diag_0x{d:02X}"),
        None => format!("ECU {}", backup.ecu_id()),
    }
}

// ------------------------------------------------------------------ resolving user input

/// Resolve a backup specification: `"latest:<ECU/diag/ecu_id/cafd>"`, direct path, or unique
/// substring match in `originals/` and `out/`.
pub fn find_backup(
    paths: &BcPaths,
    spec: &str,
    con: Option<&Connection>,
) -> Result<Backup> {
    if let Some(rest) = spec.strip_prefix("latest:").or_else(|| {
        if spec.len() >= 7 && spec[..7].eq_ignore_ascii_case("latest:") {
            Some(&spec[7..])
        } else {
            None
        }
    }) {
        let key = rest.to_ascii_uppercase();
        let mut cand = Vec::new();
        for p in backup_files(&paths.orig, false) {
            if let Ok(b) = open_backup(&p) {
                let names = [
                    ecu_name(con, &b).to_ascii_uppercase(),
                    diag_txt(&b).to_ascii_uppercase(),
                    b.ecu_id().to_ascii_uppercase(),
                    b.cafd().to_ascii_uppercase(),
                ];
                if names.iter().any(|n| n == &key || n.starts_with(&key)) {
                    cand.push(b);
                }
            }
        }
        return cand
            .into_iter()
            .max_by_key(|b| b.ts())
            .ok_or_else(|| anyhow!("no backup for {spec}"));
    }

    let direct = Path::new(spec);
    if direct.is_file() {
        return open_backup(direct);
    }

    let low = spec.to_ascii_lowercase();
    let mut files = backup_files(&paths.orig, false);
    files.extend(backup_files(&paths.out, true));
    let hits: Vec<PathBuf> = files
        .into_iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().contains(&low))
        })
        .collect();

    if hits.len() != 1 {
        let detail = if hits.is_empty() {
            String::new()
        } else {
            let names: Vec<String> = hits
                .iter()
                .take(8)
                .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
                .collect();
            format!(": {}", names.join(", "))
        };
        bail!("'{spec}' matches {} backups{detail}", hits.len());
    }
    open_backup(&hits[0])
}

fn raw_func_spec_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^([0-9A-Fa-f]{4}):(\d+):(\d+):([01]+b)$").expect("valid func spec regex")
    })
}

/// Resolve a parameter spec: `"3221:9:9:11111111b"`, `"group/name"`, or `"name"`.
pub fn find_func<'a>(fs: &'a [FuncRow], spec: &str) -> Result<&'a FuncRow> {
    let trimmed = spec.trim();
    let hits: Vec<&FuncRow> = if let Some(caps) = raw_func_spec_regex().captures(trimmed) {
        let addr = caps[1].to_ascii_uppercase();
        let st: usize = caps[2].parse()?;
        let en: usize = caps[3].parse()?;
        let mask = &caps[4];
        fs.iter()
            .filter(|f| f.addr == addr && f.start == st && f.end == en && f.mask == mask)
            .collect()
    } else {
        let (grp, nm) = match trimmed.rsplit_once('/') {
            Some((g, n)) => (Some(g.to_ascii_uppercase()), n),
            None => (None, trimmed),
        };
        fs.iter()
            .filter(|f| {
                f.name.eq_ignore_ascii_case(nm)
                    && match &grp {
                        None => true,
                        Some(g) => g == &f.addr || g == &f.group.to_ascii_uppercase(),
                    }
            })
            .collect()
    };

    if hits.len() != 1 {
        let needle = trimmed.rsplit('/').next().unwrap_or(trimmed).to_ascii_lowercase();
        let alts: Vec<String> = fs
            .iter()
            .filter(|f| f.name.to_ascii_lowercase().contains(&needle))
            .take(10)
            .map(|f| format!("{}/{}", f.addr, f.name))
            .collect();
        let suffix = if alts.is_empty() {
            String::new()
        } else {
            format!("; similar: {}", alts.join(", "))
        };
        bail!(
            "parameter '{spec}' matches {} functions{suffix}",
            hits.len()
        );
    }
    Ok(hits[0])
}

/// Extract hex digits from a pasted value, or `None` if it isn't hex.
///
/// Matches `bc_tool.py::pasted_hex`:
/// - `"01000F"` / `"0x01000F"`: digits as given.
/// - `"01, 00, 0F"` / `"0x01 0x0 0F"` (space/comma/semicolon/newline separated): one byte per
///   item (1-2 hex digits each, 1-digit padded to 2); items longer than 2 digits are refused.
pub fn pasted_hex(s: &str) -> Option<String> {
    static SEP_RE: OnceLock<Regex> = OnceLock::new();
    let sep_re = SEP_RE.get_or_init(|| Regex::new(r"[\s,;]+").unwrap());

    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if sep_re.is_match(s) {
        let mut out = String::new();
        let mut count = 0usize;
        for tok in sep_re.split(s).filter(|t| !t.is_empty()) {
            let t = tok
                .strip_prefix("0x")
                .or_else(|| tok.strip_prefix("0X"))
                .unwrap_or(tok);
            if t.is_empty() || t.len() > 2 || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            if t.len() == 1 {
                out.push('0');
            }
            out.push_str(t);
            count += 1;
        }
        return if count > 0 { Some(out) } else { None };
    }
    let clean = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if !clean.is_empty() && clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(clean.to_string())
    } else {
        None
    }
}

/// Resolve a user value specification (hex, `Werte=...`, `wert_NN`, or label) to `(HEX, is_known)`.
pub fn resolve_value(con: &Connection, f: &FuncRow, spec: &str) -> Result<(String, bool)> {
    static WERTE_PREFIX: OnceLock<Regex> = OnceLock::new();
    static WERT_LABEL_PREFIX: OnceLock<Regex> = OnceLock::new();
    let werte_re =
        WERTE_PREFIX.get_or_init(|| Regex::new(r"(?i)^\s*(?:werte|values?)\s*[=:]\s*").unwrap());
    let wert_lab_re = WERT_LABEL_PREFIX.get_or_init(|| Regex::new(r"^wert_\d+\s*").unwrap());

    let vals = values(con, f.pk)?;
    let s = werte_re.replace(spec.trim(), "");
    let s = s.as_ref();
    let nbytes = f.end - f.start + 1;

    if let Some(h) = pasted_hex(s) {
        let hx = if nbytes > 1 {
            if h.len() != 2 * nbytes {
                let extra = if h.len() > 2 * nbytes {
                    &h[2 * nbytes..]
                } else {
                    ""
                };
                let hint = if !extra.is_empty()
                    && extra.len() % 2 == 0
                    && extra.bytes().all(|b| b == b'0')
                {
                    format!(
                        " The {} extra byte(s) at the end are all 00 (a template for a longer layout?) - remove them if the rest is right.",
                        extra.len() / 2
                    )
                } else {
                    String::new()
                };
                let got_bytes = h.len() as f64 / 2.0;
                bail!(
                    "{} is {nbytes} bytes; the pasted value has {got_bytes} bytes. Nothing staged.{hint}",
                    f.name
                );
            }
            h.to_ascii_uppercase()
        } else if h.len() <= 2 {
            format!("{:0>2}", h.to_ascii_uppercase())
        } else {
            bail!("{} is a single byte/bit field; '{spec}' is too long", f.name);
        };
        let known = vals.iter().any(|v| v.hex == hx);
        return Ok((hx, known));
    }

    let low = s.to_ascii_lowercase();
    for v in &vals {
        if low == format!("wert_{:02}", v.idx + 1) {
            return Ok((v.hex.clone(), true));
        }
    }

    let mut exact: Vec<&ValRow> = vals
        .iter()
        .filter(|v| {
            let stripped = wert_lab_re.replace(&v.label, "");
            let base = stripped.split(" [").next().unwrap_or("").trim();
            base.to_ascii_lowercase() == low
        })
        .collect();
    if exact.is_empty() {
        exact = vals
            .iter()
            .filter(|v| v.label.to_ascii_lowercase().contains(&low))
            .collect();
    }
    let unique_hex: HashSet<&str> = exact.iter().map(|v| v.hex.as_str()).collect();
    if unique_hex.len() == 1 {
        return Ok((exact[0].hex.clone(), true));
    }
    let opts: Vec<String> = vals.iter().map(|v| format!("{}={}", v.hex, v.label)).collect();
    bail!(
        "value '{spec}' for {} is ambiguous or unknown. Options: {}",
        f.name,
        opts.join("; ")
    )
}

// ------------------------------------------------------------------ editing & verification

/// Record of one applied parameter edit.
#[derive(Debug, Clone)]
pub struct ChangeRecord {
    pub func: FuncRow,
    pub old_hex: String,
    pub new_hex: String,
    pub old_label: String,
    pub new_label: String,
}

/// Output of [`write_new`].
#[derive(Debug, Clone)]
pub struct WriteResult {
    pub path: PathBuf,
    pub log_path: PathBuf,
    pub changes: Vec<ChangeRecord>,
}

/// Apply `changes` (`(FuncRow, new_hex)`) to `backup`, write a new backup under `paths.out`,
/// verify EVERY function of the written backup (deleting the file if any unintended non-overlapping
/// function changed), and write the companion `.txt` change log.
///
/// Refuses editing any `SYSTEM` / `TL_ID` / `CAF_ID` / `SIGNATURE` function and never writes
/// into `paths.orig`.
pub fn write_new(
    paths: &BcPaths,
    con: &Connection,
    backup: &Backup,
    changes: &[(FuncRow, String)],
    note: &str,
) -> Result<WriteResult> {
    let mut blocks = backup.blocks();
    let mut log = Vec::with_capacity(changes.len());

    for (f, hx) in changes {
        if is_protected_func(f) {
            bail!(
                "{}/{} is in the SYSTEM (signature) block - refusing to edit",
                f.addr,
                f.name
            );
        }
        let buf = blocks
            .get_mut(&f.addr)
            .ok_or_else(|| anyhow!("backup does not contain block {}", f.addr))?;
        let old = extract(buf, f.start, f.end, &f.mask).unwrap_or_default();
        insert(buf, f.start, f.end, &f.mask, hx)?;
        let new = extract(buf, f.start, f.end, &f.mask)
            .ok_or_else(|| anyhow!("failed to re-extract {}/{} after insert", f.addr, f.name))?;
        let expected_hex = if f.start == f.end && hx.trim().len() == 1 {
            format!("0{}", hx.trim().to_ascii_uppercase())
        } else {
            hx.trim().to_ascii_uppercase()
        };
        if new != expected_hex {
            bail!(
                "post-insert mismatch for {}/{}: expected {expected_hex}, got {new}",
                f.addr,
                f.name
            );
        }
        let old_label = label_for(con, f.pk, &old)?;
        let new_label = label_for(con, f.pk, &new)?;
        log.push(ChangeRecord {
            func: f.clone(),
            old_hex: old,
            new_hex: new,
            old_label,
            new_label,
        });
    }

    fs::create_dir_all(&paths.out)
        .with_context(|| format!("failed to create out dir {}", paths.out.display()))?;

    let mut ts = Local::now().timestamp();
    let out_path = match backup.platform() {
        Platform::Android => {
            let fname = backup
                .path()
                .file_name()
                .ok_or_else(|| anyhow!("backup path has no filename"))?;
            let make_path = |t: i64| -> PathBuf {
                let stamp = Local
                    .timestamp_opt(t, 0)
                    .single()
                    .map(|dt| dt.format("%Y%m%d-%H%M%S").to_string())
                    .unwrap_or_else(|| t.to_string());
                paths.out.join(stamp).join(fname)
            };
            let mut candidate = make_path(ts);
            while candidate.exists() {
                ts += 1;
                candidate = make_path(ts);
            }
            if let Some(parent) = candidate.parent() {
                fs::create_dir_all(parent)?;
            }
            candidate
        }
        Platform::Ios => {
            let (ecu_id, vin) = backup
                .path()
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|name| cod_filename_regex().captures(name))
                .and_then(|caps| {
                    Some((
                        caps.name("ecu")?.as_str().to_string(),
                        caps.name("vin")?.as_str().to_string(),
                    ))
                })
                .unwrap_or_else(|| (backup.ecu_id().to_string(), backup.vin().to_string()));
            let mut candidate = paths.out.join(format!("{ecu_id}-{vin}-{ts}.cod"));
            while candidate.exists() {
                ts += 1;
                candidate = paths.out.join(format!("{ecu_id}-{vin}-{ts}.cod"));
            }
            candidate
        }
    };

    if is_inside_dir(&out_path, &paths.orig) {
        bail!(
            "refusing to write into originals directory: {}",
            out_path.display()
        );
    }

    // Re-open fresh from source so nothing leaks between runs.
    open_backup(backup.path())?.save_as(&out_path, &blocks)?;

    // Post-write full verification across EVERY function in the backup.
    verify_written_backup(con, backup, &out_path, &log)?;

    // Companion .txt change log next to the new backup.
    let log_path = PathBuf::from(format!("{}.txt", out_path.display()));
    let basename = backup
        .path()
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("?");
    let mut txt = format!("source: {basename} ({})\nnote: {note}\n", backup.when());
    for c in &log {
        txt.push_str(&format!(
            "{}/{}: {} {} -> {} {}\n",
            c.func.addr, c.func.name, c.old_hex, c.old_label, c.new_hex, c.new_label
        ));
    }
    fs::write(&log_path, txt)
        .with_context(|| format!("failed to write change log {}", log_path.display()))?;

    Ok(WriteResult {
        path: out_path,
        log_path,
        changes: log,
    })
}

/// Re-open `out_path` and verify EVERY function of `source_backup`.
///
/// If any non-edited function (whose byte/bit range does not overlap an edited function) changed
/// value, `out_path` is DELETED and an error is returned.
pub fn verify_written_backup(
    con: &Connection,
    source_backup: &Backup,
    out_path: &Path,
    applied: &[ChangeRecord],
) -> Result<()> {
    let fs_rows = functions(con, source_backup)?;
    let before = source_backup.blocks();
    let after = match open_backup(out_path) {
        Ok(b) => b.blocks(),
        Err(e) => {
            let _ = fs::remove_file(out_path);
            bail!("verification failed: could not re-open written backup: {e}");
        }
    };

    let changed: HashSet<(&str, usize, usize, &str)> = applied
        .iter()
        .map(|c| {
            (
                c.func.addr.as_str(),
                c.func.start,
                c.func.end,
                c.func.mask.as_str(),
            )
        })
        .collect();

    for f in &fs_rows {
        let key = (f.addr.as_str(), f.start, f.end, f.mask.as_str());
        let b = before
            .get(&f.addr)
            .and_then(|buf| extract(buf, f.start, f.end, &f.mask));
        let n = after
            .get(&f.addr)
            .and_then(|buf| extract(buf, f.start, f.end, &f.mask));
        if b != n && !changed.contains(&key) {
            let overlaps = applied.iter().any(|c| funcs_overlap(f, &c.func));
            if !overlaps {
                let _ = fs::remove_file(out_path);
                bail!(
                    "verification failed: {}/{} changed unexpectedly",
                    f.addr,
                    f.name
                );
            }
        }
    }
    Ok(())
}

/// Return `true` if functions `a` and `b` overlap in byte/bit storage within the same datagroup.
pub fn funcs_overlap(a: &FuncRow, b: &FuncRow) -> bool {
    if a.addr != b.addr {
        return false;
    }
    if !(a.start <= b.end && b.start <= a.end) {
        return false;
    }
    // If both are single-byte fields at the same byte with binary masks, check actual bit overlap!
    if a.start == a.end && b.start == b.end && a.start == b.start {
        if let (Some(ma), Some(mb)) = (parse_bin_mask(&a.mask), parse_bin_mask(&b.mask)) {
            return (ma & mb) != 0;
        }
    }
    true
}

/// Parse an edits TSV / `param = value` file into resolved `(FuncRow, hex)` pairs.
pub fn parse_edits_tsv(
    con: &Connection,
    fs_rows: &[FuncRow],
    content: &str,
    allow_custom: bool,
) -> Result<Vec<(FuncRow, String)>> {
    let mut changes = Vec::new();
    for (idx, raw_line) in content.lines().enumerate() {
        let ln = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let parts: Option<(&str, &str)> = line
            .split_once('\t')
            .or_else(|| line.split_once('='))
            .map(|(l, r)| (l.trim(), r.trim()));
        let (param, val) =
            parts.ok_or_else(|| anyhow!("line {ln}: expected 'param = value'"))?;
        if param.is_empty() || val.is_empty() {
            bail!("line {ln}: expected 'param = value'");
        }
        let f = find_func(fs_rows, param)?;
        let (hx, known) = resolve_value(con, f, val)?;
        if !known && !allow_custom {
            bail!(
                "line {ln}: {hx} is not a listed value of {} (use allow_custom)",
                f.name
            );
        }
        changes.push((f.clone(), hx));
    }
    Ok(changes)
}

// ------------------------------------------------------------------ decode, import, check, diff

/// Decode one backup into `<folder>/<base>.json` and `<folder>/<base>.txt`.
pub fn decode_one(con: &Connection, backup: &Backup, folder: impl AsRef<Path>) -> Result<String> {
    let folder = folder.as_ref();
    fs::create_dir_all(folder)?;
    let fs_rows = functions(con, backup)?;
    let blocks = backup.blocks();
    let fname = backup
        .path()
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("backup");
    let base = backup
        .path()
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("backup")
        .to_string();
    let ecu = ecu_name(Some(con), backup);
    let diag = diag_txt(backup);

    let json_val = serde_json::json!({
        "file": fname,
        "platform": backup.platform_str(),
        "vin": backup.vin(),
        "ecu": ecu,
        "diag": diag,
        "cafd": backup.cafd(),
        "version": backup.ver(),
        "cafds": backup.cafds().iter().map(|(c, v)| format!("{c}_{v}")).collect::<Vec<_>>(),
        "date": backup.when(),
        "blocks": blocks.iter().map(|(g, b)| (g.clone(), hex::encode_upper(b))).collect::<BTreeMap<_, _>>(),
    });
    fs::write(
        folder.join(format!("{base}.json")),
        serde_json::to_string_pretty(&json_val)?,
    )?;

    let cafd_list: Vec<String> = backup
        .cafds()
        .iter()
        .map(|(c, v)| format!("{c}_{v}"))
        .collect();
    let mut txt = format!(
        "{ecu} diag {diag}  {}  {}  ({})\nCAFDs: {}\n",
        backup.when(),
        backup.vin(),
        backup.platform_str(),
        cafd_list.join(", ")
    );
    let mut grp: Option<&str> = None;
    for f in &fs_rows {
        if grp != Some(f.addr.as_str()) {
            grp = Some(f.addr.as_str());
            let sys_note = if f.dg_class == "SYSTEM" {
                "  (SYSTEM - signature, not editable)"
            } else {
                ""
            };
            txt.push_str(&format!(
                "\n[{}] {}  (CAFD {}){sys_note}\n",
                f.addr, f.group, f.cafd
            ));
        }
        let hx = blocks
            .get(&f.addr)
            .and_then(|buf| extract(buf, f.start, f.end, &f.mask));
        let lab = match &hx {
            Some(h) => label_for(con, f.pk, h)?,
            None => "?".to_string(),
        };
        let hx_disp = hx.as_deref().unwrap_or("?");
        let hx_short = &hx_disp[..hx_disp.len().min(24)];
        txt.push_str(&format!("  {:<40} = {:<24} {lab}\n", f.name, hx_short));
    }
    fs::write(folder.join(format!("{base}.txt")), txt)?;
    Ok(base)
}

/// Ensure workspace directories exist (`originals`, `decoded`, `out`, `edits`) and copy
/// `EXAMPLE_edits.tsv` if configured.
pub fn ensure_workspace(paths: &BcPaths) -> Result<()> {
    for d in [&paths.orig, &paths.dec, &paths.out, &paths.edits] {
        fs::create_dir_all(d)?;
    }
    if let Some(ex) = &paths.example_edits {
        let dst = paths.edits.join("EXAMPLE.tsv");
        if ex.exists() && !dst.exists() {
            fs::copy(ex, dst)?;
        }
    }
    Ok(())
}

/// Copy new backups from `src` into `paths.orig` without overwriting existing files.
/// Returns the number of newly copied files.
pub fn import_from_source(paths: &BcPaths, src_override: Option<&Path>) -> Result<usize> {
    let src = src_override
        .or(paths.src.as_deref())
        .ok_or_else(|| anyhow!("BimmerCode backups folder not set"))?;
    if !src.is_dir() {
        bail!("BimmerCode backups folder missing: {}", src.display());
    }
    fs::create_dir_all(&paths.orig)?;
    let mut copied = 0usize;
    for p in backup_files(src, false) {
        if let Some(fname) = p.file_name() {
            let dst = paths.orig.join(fname);
            if !dst.exists() {
                fs::copy(&p, &dst)?;
                copied += 1;
            }
        }
    }
    Ok(copied)
}

/// Compare SHA-256 of every backup in `paths.orig` against the same filename in `src`.
/// Returns filenames that differ (empty list means all originals are intact).
pub fn check_originals(paths: &BcPaths, src_override: Option<&Path>) -> Result<Vec<String>> {
    let src = src_override
        .or(paths.src.as_deref())
        .ok_or_else(|| anyhow!("BimmerCode backups folder not set: nothing to compare with"))?;
    if !src.is_dir() {
        bail!("BimmerCode backups folder missing: {}", src.display());
    }
    let mut modified = Vec::new();
    for p in backup_files(&paths.orig, false) {
        let Some(fname) = p.file_name() else { continue };
        let s = src.join(fname);
        if s.exists() {
            let h1 = Sha256::digest(fs::read(&p)?);
            let h2 = Sha256::digest(fs::read(&s)?);
            if h1 != h2 {
                modified.push(fname.to_string_lossy().into_owned());
            }
        }
    }
    Ok(modified)
}

/// One parameter-level difference between two backups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffEntry {
    pub func: FuncRow,
    pub old_hex: Option<String>,
    pub new_hex: Option<String>,
    pub old_label: String,
    pub new_label: String,
    pub is_system: bool,
}

/// Compute parameter-level differences between two backups sharing the same CAFD set.
pub fn diff_backups(con: &Connection, a: &Backup, b: &Backup) -> Result<Vec<DiffEntry>> {
    let mut ca = a.cafds().to_vec();
    let mut cb = b.cafds().to_vec();
    ca.sort();
    cb.sort();
    if ca != cb {
        bail!("different CAFD sets: {ca:?} vs {cb:?}");
    }
    let bx = a.blocks();
    let by = b.blocks();
    let mut diffs = Vec::new();
    for f in functions(con, a)? {
        let vx = bx
            .get(&f.addr)
            .and_then(|buf| extract(buf, f.start, f.end, &f.mask));
        let vy = by
            .get(&f.addr)
            .and_then(|buf| extract(buf, f.start, f.end, &f.mask));
        if vx != vy {
            let old_label = match &vx {
                Some(h) => label_for(con, f.pk, h)?,
                None => "?".to_string(),
            };
            let new_label = match &vy {
                Some(h) => label_for(con, f.pk, h)?,
                None => "?".to_string(),
            };
            let is_system = is_protected_func(&f);
            diffs.push(DiffEntry {
                func: f,
                old_hex: vx,
                new_hex: vy,
                old_label,
                new_label,
                is_system,
            });
        }
    }
    Ok(diffs)
}

// ------------------------------------------------------------------ definitions stamp & ensure_defs

/// Staleness stamp stored in `<db>.json` (compatible with Python `bc_tool.py`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BcStamp {
    pub inputs: i64,
    pub versions: Vec<String>,
    pub ista_db: String,
    pub context: String,
    pub fafp: String,
}

/// Status of the backup-scoped definition DB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefsStatus {
    /// CAFD versions present in `psdzdata/swe/cafd` but not yet decrypted in `bcache`.
    pub missing: BTreeSet<(String, String)>,
    /// CAFD versions required by backups that are not found in `psdzdata/swe/cafd`.
    pub absent: BTreeSet<(String, String)>,
    /// True if `missing` is non-empty, `db` does not exist, or `<db>.json` stamp is stale.
    pub stale: bool,
}

/// `(cafd_id, version)` of every CAFD listed by backups in `originals/` and `out/`.
pub fn needed_versions(paths: &BcPaths) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let mut files = backup_files(&paths.orig, false);
    files.extend(backup_files(&paths.out, true));
    for p in files {
        if let Ok(b) = open_backup(&p) {
            for cv in b.cafds() {
                out.insert(cv.clone());
            }
        }
    }
    out
}

fn cached_cafd_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^cafd_([0-9A-F]{8})_(\d{3}_\d{3}_\d{3})\.xml\.gz$")
            .expect("valid cached cafd regex")
    })
}

/// `(cafd_id, version)` of every decrypted CAFD currently in `paths.bcache`.
pub fn cached_versions(paths: &BcPaths) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let Ok(entries) = fs::read_dir(&paths.bcache) else {
        return out;
    };
    let re = cached_cafd_regex();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        if let Some(caps) = re.captures(name_str) {
            out.insert((caps[1].to_ascii_uppercase(), caps[2].to_string()));
        }
    }
    out
}

/// Newest modification time (Unix seconds) across a list of files and directories.
pub fn newest_mtime(paths: &[PathBuf]) -> i64 {
    let mut newest: i64 = 0;
    for p in paths {
        if p.is_dir() {
            for entry in WalkDir::new(p).into_iter().flatten() {
                if entry.file_type().is_file() {
                    if let Some(t) = file_mtime_secs(entry.path()) {
                        newest = newest.max(t);
                    }
                }
            }
        } else if p.exists() {
            if let Some(t) = file_mtime_secs(p) {
                newest = newest.max(t);
            }
        }
    }
    newest
}

fn file_mtime_secs(path: &Path) -> Option<i64> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(dur.as_secs() as i64)
}

/// Compute the expected [`BcStamp`] for the current inputs and cached CAFD versions.
pub fn compute_stamp(paths: &BcPaths, have: &BTreeSet<(String, String)>) -> BcStamp {
    let mut versions: Vec<String> = have.iter().map(|(c, v)| format!("{c}_{v}")).collect();
    versions.sort();
    let fafp = paths
        .fafp
        .as_ref()
        .filter(|p| p.exists())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    BcStamp {
        inputs: newest_mtime(&paths.inputs),
        versions,
        ista_db: paths.ista_db.clone(),
        context: paths.context.clone(),
        fafp,
    }
}

/// Inspect which CAFD versions need decrypting, which are absent from psdzdata, and whether
/// the backup definition DB is stale.
pub fn defs_status(paths: &BcPaths) -> DefsStatus {
    let need = needed_versions(paths);
    let have = cached_versions(paths);
    let cafd_root = paths
        .psdzdata
        .as_ref()
        .map(|p| p.join("swe").join("cafd"));

    let mut missing = BTreeSet::new();
    let mut absent = BTreeSet::new();
    for (c, v) in need.difference(&have) {
        let in_psdz = cafd_root.as_ref().is_some_and(|root| {
            root.join(format!("cafd_{}.caf.{v}", c.to_ascii_lowercase()))
                .exists()
        });
        if in_psdz {
            missing.insert((c.clone(), v.clone()));
        } else {
            absent.insert((c.clone(), v.clone()));
        }
    }

    let old: Option<BcStamp> = fs::read_to_string(&paths.stamp)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let expected = compute_stamp(paths, &have);
    let stale = !missing.is_empty() || !paths.db.exists() || old.as_ref() != Some(&expected);

    DefsStatus {
        missing,
        absent,
        stale,
    }
}

/// Ensure the backup definition DB is up to date using caller-provided callbacks for decrypting
/// missing CAFDs and building the SQLite DB into a temporary path.
///
/// Returns the set of `(cafd_id, version)` pairs that are not present in `psdzdata` (non-fatal
/// as long as at least one CAFD version is cached).
pub fn ensure_defs<FD, FB, FL>(
    paths: &BcPaths,
    mut decrypt_missing: FD,
    mut build_db: FB,
    mut log: FL,
) -> Result<BTreeSet<(String, String)>>
where
    FD: FnMut(&BTreeSet<(String, String)>, &Path) -> Result<()>,
    FB: FnMut(&Path, &Path) -> Result<()>,
    FL: FnMut(&str),
{
    let status = defs_status(paths);
    if !status.stale {
        return Ok(status.absent);
    }

    if status.missing.is_empty() && cached_versions(paths).is_empty() {
        if !status.absent.is_empty() {
            let list: Vec<String> = status
                .absent
                .iter()
                .map(|(c, v)| format!("{c}_{v}"))
                .collect();
            bail!(
                "None of your backups' CAFDs are in your psdzdata: {}",
                list.join(", ")
            );
        }
        return Ok(status.absent);
    }

    if !status.missing.is_empty() {
        log(&format!(
            "Decrypting {} CAFD version(s) from your psdzdata ...",
            status.missing.len()
        ));
        fs::create_dir_all(&paths.bcache)?;
        decrypt_missing(&status.missing, &paths.bcache)?;
    }

    let have = cached_versions(paths);
    if have.is_empty() {
        let suffix = if status.absent.is_empty() {
            ".".to_string()
        } else {
            let list: Vec<String> = status
                .absent
                .iter()
                .map(|(c, v)| format!("{c}_{v}"))
                .collect();
            format!(": {}", list.join(", "))
        };
        bail!("None of your backups' CAFDs are in your psdzdata{suffix}");
    }

    log(&format!(
        "Building definitions for {} CAFD version(s) ...",
        have.len()
    ));
    let tmp_db = PathBuf::from(format!("{}.tmp", paths.db.display()));
    if tmp_db.exists() {
        let _ = fs::remove_file(&tmp_db);
    }
    if let Some(parent) = paths.db.parent() {
        fs::create_dir_all(parent)?;
    }
    build_db(&paths.bcache, &tmp_db)?;

    if let Err(e) = fs::rename(&tmp_db, &paths.db) {
        let _ = fs::remove_file(&tmp_db);
        bail!(
            "{} is in use or could not be replaced ({e}): close other Backup Editor windows and try again",
            paths.db.display()
        );
    }

    let stamp = compute_stamp(paths, &have);
    fs::write(&paths.stamp, serde_json::to_string(&stamp)?)?;
    log("Definitions ready.");
    Ok(status.absent)
}
