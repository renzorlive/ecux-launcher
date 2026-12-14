//! Decode BimmerCode backups into change timelines, `bimmercode_changes.tsv` review sheets,
//! `my_names.tsv` name imports, and E-Sys Motorola S-record `.ncd` files.
//!
//! Port of `ocm/cod_import.py`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use rusqlite::Connection;

use super::bc_tool::{ecu_name, label_for, Backup};
use super::extract;

/// Columns of `bimmercode_changes.tsv` (must match `ocm/cod_import.py::SHEET_COLS`).
pub const SHEET_COLS: &[&str] = &[
    "when",
    "ecu",
    "cafd_id",
    "address",
    "start",
    "end",
    "mask",
    "old_hex",
    "new_hex",
    "old_label",
    "new_label",
    "bimmercode_option",
    "old_state",
    "new_state",
];

/// Format one Motorola S-record line (`S0`, `S2`, `S3`, etc.) with 1's-complement checksum.
pub fn srecord(typ: char, addr_bytes: &[u8], data: &[u8]) -> String {
    let mut body = Vec::with_capacity(addr_bytes.len() + data.len());
    body.extend_from_slice(addr_bytes);
    body.extend_from_slice(data);
    let cnt = body.len() + 1;
    let sum: usize = cnt + body.iter().map(|&b| b as usize).sum::<usize>();
    let chk = (!sum) & 0xFF;
    format!("S{typ}{cnt:02X}{}{chk:02X}", hex::encode_upper(&body))
}

/// Export a backup as an E-Sys Motorola S-record `.ncd` file inside `out_dir`.
///
/// Writes:
/// - `S0` header containing 4-byte CAFD ID + 3 version bytes (`main`, `sub`, `patch`)
/// - `S2` (24-bit address) or `S3` (32-bit address when `(group << 8) + off > 0xFFFFFF`) records
///   in 32-byte chunks, each with a Motorola S-record checksum.
///
/// Returns the written filename (e.g. `CAFD_00001EF6_006_064_013_0F2330_1786000000.ncd`).
pub fn write_ncd(backup: &Backup, out_dir: impl AsRef<Path>) -> Result<String> {
    let out_dir = out_dir.as_ref();
    fs::create_dir_all(out_dir)?;

    let ver_parts: Vec<u8> = backup
        .ver()
        .split('_')
        .map(|p| {
            p.parse::<u8>()
                .with_context(|| format!("invalid version byte {p:?} in {}", backup.ver()))
        })
        .collect::<Result<Vec<_>>>()?;
    if ver_parts.len() != 3 {
        bail!("expected 3 version components in {}", backup.ver());
    }
    let cafd_bytes = hex::decode(backup.cafd())
        .with_context(|| format!("invalid CAFD hex {}", backup.cafd()))?;
    if cafd_bytes.len() != 4 {
        bail!("expected 4-byte CAFD id, got {}", backup.cafd());
    }

    let mut hdr = Vec::with_capacity(7);
    hdr.extend_from_slice(&cafd_bytes);
    hdr.extend_from_slice(&ver_parts);
    let mut lines = vec![srecord('0', &[0x00, 0x00], &hdr)];

    for (g, buf) in backup.blocks() {
        let group_num =
            u32::from_str_radix(&g, 16).with_context(|| format!("invalid block address {g:?}"))?;
        let base = group_num << 8;
        for (idx, chunk) in buf.chunks(32).enumerate() {
            let off = (idx * 32) as u32;
            let addr = base + off;
            if addr <= 0xFF_FFFF {
                let be = addr.to_be_bytes();
                lines.push(srecord('2', &be[1..4], chunk));
            } else {
                let be = addr.to_be_bytes();
                lines.push(srecord('3', &be, chunk));
            }
        }
    }

    let name = format!(
        "CAFD_{}_{}_{}_{}.ncd",
        backup.cafd(),
        backup.ver(),
        backup.ecu_id(),
        backup.ts()
    );
    let mut content = lines.join("\n");
    content.push('\n');
    fs::write(out_dir.join(&name), content)?;
    Ok(name)
}

/// One decoded USER function value from a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFunc {
    pub pk: i64,
    pub addr: String,
    pub name: String,
    pub hex: Option<String>,
    pub start: usize,
    pub end: usize,
    pub mask: String,
}

/// Decode all USER datagroup functions of `backup` (excluding SYSTEM signature blocks).
/// Returns `Ok(None)` if none of the backup's CAFD versions are in the definition DB.
pub fn decode_user_functions(
    con: &Connection,
    backup: &Backup,
) -> Result<Option<BTreeMap<i64, DecodedFunc>>> {
    let blocks = backup.blocks();
    let mut stmt = con.prepare(
        "SELECT f.pk, f.address, f.name, f.start, f.end, f.mask \
         FROM func f \
         JOIN cafd k ON k.pk = f.cafd_pk \
         JOIN datagroup d ON d.pk = f.dg_pk \
         WHERE k.cafd_id = ?1 AND k.version = ?2 \
           AND coalesce(d.dg_class, 'USER') != 'SYSTEM' \
         ORDER BY f.pk",
    )?;

    let mut out = BTreeMap::new();
    for (cid, ver) in backup.cafds() {
        let rows = stmt
            .query_map([cid.as_str(), ver.as_str()], |r| {
                let start: i64 = r.get(3)?;
                let end: i64 = r.get(4)?;
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    start.max(0) as usize,
                    end.max(0) as usize,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        for (pk, addr, name, start, end, mask) in rows {
            if let Some(buf) = blocks.get(&addr) {
                let hx = extract(buf, start, end, &mask);
                out.insert(
                    pk,
                    DecodedFunc {
                        pk,
                        addr,
                        name,
                        hex: hx,
                        start,
                        end,
                        mask,
                    },
                );
            }
        }
    }

    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

/// One change between consecutive backups in a timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineChange {
    pub func_pk: i64,
    pub addr: String,
    pub name: String,
    pub start: usize,
    pub end: usize,
    pub mask: String,
    pub old_hex: Option<String>,
    pub new_hex: Option<String>,
    pub old_label: String,
    pub new_label: String,
}

/// One backup step in an ECU timeline.
#[derive(Debug, Clone)]
pub struct TimelineStep {
    pub path: String,
    pub when: String,
    pub ts: i64,
    pub in_db: bool,
    pub is_first: bool,
    pub changes: Vec<TimelineChange>,
}

/// Timeline of backups for one `(ecu_id, diag, cafd, ver)` group.
#[derive(Debug, Clone)]
pub struct TimelineGroup {
    pub ecu_id: String,
    pub diag: Option<u32>,
    pub ecu_name: String,
    pub cafd: String,
    pub ver: String,
    pub steps: Vec<TimelineStep>,
}

/// Row written to `bimmercode_changes.tsv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetRow {
    pub when: String,
    pub ecu: String,
    pub cafd_id: String,
    pub address: String,
    pub start: usize,
    pub end: usize,
    pub mask: String,
    pub old_hex: String,
    pub new_hex: String,
    pub old_label: String,
    pub new_label: String,
    pub bimmercode_option: String,
    pub old_state: String,
    pub new_state: String,
}

impl SheetRow {
    pub fn to_tsv_line(&self) -> String {
        [
            self.when.as_str(),
            self.ecu.as_str(),
            self.cafd_id.as_str(),
            self.address.as_str(),
            &self.start.to_string(),
            &self.end.to_string(),
            self.mask.as_str(),
            self.old_hex.as_str(),
            self.new_hex.as_str(),
            self.old_label.as_str(),
            self.new_label.as_str(),
            self.bimmercode_option.as_str(),
            self.old_state.as_str(),
            self.new_state.as_str(),
        ]
        .join("\t")
    }
}

/// Complete timeline report plus flattened sheet rows.
#[derive(Debug, Clone)]
pub struct TimelineReport {
    pub groups: Vec<TimelineGroup>,
    pub sheet_rows: Vec<SheetRow>,
}

/// Build a chronological change timeline across `backups`, grouped by `(ecu_id, diag, cafd, ver)`.
pub fn build_timeline(con: &Connection, backups: &[Backup]) -> Result<TimelineReport> {
    let mut grouped: BTreeMap<(u32, String, Option<u32>, String, String), Vec<&Backup>> =
        BTreeMap::new();
    for b in backups {
        let key = (
            b.diag().unwrap_or(u32::MAX),
            b.ecu_id().to_string(),
            b.diag(),
            b.cafd().to_string(),
            b.ver().to_string(),
        );
        grouped.entry(key).or_default().push(b);
    }

    let mut groups = Vec::new();
    let mut sheet_rows = Vec::new();

    for ((_, ecu_id, diag, cafd, ver), mut lst) in grouped {
        lst.sort_by_key(|b| b.ts());
        let ecu = ecu_name(Some(con), lst[0]);
        let mut prev: Option<BTreeMap<i64, DecodedFunc>> = None;
        let mut steps = Vec::new();

        for b in lst {
            let when = b.when();
            let fname = b
                .path()
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("?")
                .to_string();
            let Some(cur) = decode_user_functions(con, b)? else {
                steps.push(TimelineStep {
                    path: fname,
                    when,
                    ts: b.ts(),
                    in_db: false,
                    is_first: prev.is_none(),
                    changes: Vec::new(),
                });
                continue;
            };

            if let Some(prev_map) = &prev {
                let mut changes = Vec::new();
                for (fpk, cur_f) in &cur {
                    if let Some(prev_f) = prev_map.get(fpk) {
                        if prev_f.hex != cur_f.hex {
                            let old_label = match &prev_f.hex {
                                Some(h) => label_for(con, *fpk, h)?,
                                None => "(custom value)".to_string(),
                            };
                            let new_label = match &cur_f.hex {
                                Some(h) => label_for(con, *fpk, h)?,
                                None => "(custom value)".to_string(),
                            };
                            sheet_rows.push(SheetRow {
                                when: when.clone(),
                                ecu: ecu.clone(),
                                cafd_id: cafd.clone(),
                                address: cur_f.addr.clone(),
                                start: cur_f.start,
                                end: cur_f.end,
                                mask: cur_f.mask.clone(),
                                old_hex: prev_f.hex.clone().unwrap_or_default(),
                                new_hex: cur_f.hex.clone().unwrap_or_default(),
                                old_label: old_label.clone(),
                                new_label: new_label.clone(),
                                bimmercode_option: String::new(),
                                old_state: String::new(),
                                new_state: String::new(),
                            });
                            changes.push(TimelineChange {
                                func_pk: *fpk,
                                addr: cur_f.addr.clone(),
                                name: cur_f.name.clone(),
                                start: cur_f.start,
                                end: cur_f.end,
                                mask: cur_f.mask.clone(),
                                old_hex: prev_f.hex.clone(),
                                new_hex: cur_f.hex.clone(),
                                old_label,
                                new_label,
                            });
                        }
                    }
                }
                steps.push(TimelineStep {
                    path: fname,
                    when,
                    ts: b.ts(),
                    in_db: true,
                    is_first: false,
                    changes,
                });
            } else {
                steps.push(TimelineStep {
                    path: fname,
                    when,
                    ts: b.ts(),
                    in_db: true,
                    is_first: true,
                    changes: Vec::new(),
                });
            }
            prev = Some(cur);
        }

        groups.push(TimelineGroup {
            ecu_id,
            diag,
            ecu_name: ecu,
            cafd,
            ver,
            steps,
        });
    }

    Ok(TimelineReport { groups, sheet_rows })
}

/// Write `bimmercode_changes.tsv`, refusing to overwrite an existing file so user notes are never
/// lost.
pub fn write_sheet(sheet_path: impl AsRef<Path>, rows: &[SheetRow]) -> Result<()> {
    let sheet_path = sheet_path.as_ref();
    if sheet_path.exists() {
        bail!(
            "{} exists; not overwriting your notes (delete it to regenerate)",
            sheet_path.display()
        );
    }
    if let Some(parent) = sheet_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = String::from(
        "# Fill in bimmercode_option (and optionally old_state / new_state, e.g. 'not active' / 'active')\n\
         # for each change you recognise, then run: apply\n",
    );
    out.push_str(&SHEET_COLS.join("\t"));
    out.push('\n');
    for r in rows {
        out.push_str(&r.to_tsv_line());
        out.push('\n');
    }
    fs::write(sheet_path, out)?;
    Ok(())
}

/// Apply filled-in rows from `bimmercode_changes.tsv` into `my_names.tsv`, deduplicating lines
/// already present. Returns the number of newly appended lines.
pub fn apply_sheet(sheet_path: impl AsRef<Path>, names_path: impl AsRef<Path>) -> Result<usize> {
    let sheet_path = sheet_path.as_ref();
    let names_path = names_path.as_ref();
    let raw = fs::read_to_string(sheet_path)
        .with_context(|| format!("failed to read sheet {}", sheet_path.display()))?;

    let lines: Vec<Vec<&str>> = raw
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| l.trim_end_matches('\r').split('\t').collect())
        .collect();
    if lines.is_empty() {
        return Ok(0);
    }

    let hdr = &lines[0];
    let ix: HashMap<&str, usize> = hdr.iter().enumerate().map(|(i, &k)| (k, i)).collect();
    let col = |name: &str| -> Result<usize> {
        ix.get(name)
            .copied()
            .ok_or_else(|| anyhow!("sheet missing required column '{name}'"))
    };

    let c_when = col("when")?;
    let c_cafd = col("cafd_id")?;
    let c_addr = col("address")?;
    let c_start = col("start")?;
    let c_end = col("end")?;
    let c_mask = col("mask")?;
    let c_old_hex = col("old_hex")?;
    let c_new_hex = col("new_hex")?;
    let c_opt = col("bimmercode_option")?;
    let c_old_st = col("old_state")?;
    let c_new_st = col("new_state")?;

    let existing = if names_path.exists() {
        fs::read_to_string(names_path)?
    } else {
        String::new()
    };

    let mut out = Vec::new();
    let mut seen: HashSet<(String, String, String, String, String)> = HashSet::new();

    for r in &lines[1..] {
        let get = |i: usize| -> &str { r.get(i).copied().unwrap_or("") };
        let opt = get(c_opt).trim();
        if opt.is_empty() {
            continue;
        }
        let key = (
            get(c_cafd).to_string(),
            get(c_addr).to_string(),
            get(c_start).to_string(),
            get(c_end).to_string(),
            get(c_mask).to_string(),
        );
        let base = format!("{}\t{}\t{}\t{}\t{}", key.0, key.1, key.2, key.3, key.4);
        if seen.insert(key) {
            out.push(format!(
                "{base}\t\tBC: {opt}\tfrom BimmerCode backup diff {}",
                get(c_when)
            ));
        }
        for (hx_col, st_col) in [(c_old_hex, c_old_st), (c_new_hex, c_new_st)] {
            let st = get(st_col).trim();
            let hx = get(hx_col);
            if !st.is_empty() && !hx.is_empty() {
                out.push(format!("{base}\t{hx}\t{st}\tBimmerCode state"));
            }
        }
    }

    let new_lines: Vec<String> = out
        .into_iter()
        .filter(|l| !existing.contains(l.as_str()))
        .collect();

    if !new_lines.is_empty() {
        if let Some(parent) = names_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(names_path)
            .with_context(|| format!("failed to open {}", names_path.display()))?;
        writeln!(f, "# --- imported from bimmercode_changes.tsv ---")?;
        for l in &new_lines {
            writeln!(f, "{l}")?;
        }
    }
    Ok(new_lines.len())
}

/// Abbreviate long hex strings for display (`len > n` -> `first n chars + '…'`).
pub fn short_hex(h: Option<&str>, n: usize) -> String {
    let s = h.unwrap_or("?");
    if s.len() <= n {
        s.to_string()
    } else {
        format!("{}\u{2026}", &s[..n])
    }
}
