//! ECU name refresh and the full §7.8 relabelling pipeline.
//!
//! Direct 1:1 port of `refresh_ecus`, `value_label`, `relabel`, `apply_overrides`,
//! `mark_unverified`, `bmw_placeholders`, `apply_untrimmed`, `apply_untrimmed_versions`,
//! `apply_transferred`, `apply_untrimmed_fields`, `apply_esysplus_notes`, `native_names`,
//! and `protect_system` from `ocm/build_defdb.py`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::Result;
use flate2::read::GzDecoder;
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use rusqlite::{params, Connection};

use crate::constants::{
    self, esysplus_name_note, join_comments, mark, source_label, unmark, unverified_note,
    versions_note, POS_MARK, POS_NOTE, TRANSFER_NOTE, UNVERIFIED, VALUES_NOTE,
};
use crate::rules::{self, FpMap};
use crate::untrimmed::{
    self, FieldIndex, GroupKey, PackData, PackGroup, RejectedIndex,
};

use super::crits::{to_rule_crits, CritRecord};
use super::schema::ensure_override_columns;

// ------------------------------------------------------------------ ECU refresh

fn mapping_cafd_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"<processClass>CAFD</processClass>\s*<id>([0-9A-Fa-f]+)</id>").unwrap()
    })
}

fn zfill8_upper(s: &str) -> String {
    let u = s.to_ascii_uppercase();
    if u.len() >= 8 {
        u
    } else {
        format!("{u:0>8}")
    }
}

/// Read `{cafd_id -> {ecu_base_variant}}` from SVT XMLs.
pub fn load_svt_ecus(paths: &[PathBuf]) -> HashMap<String, BTreeSet<String>> {
    let mut m: HashMap<String, BTreeSet<String>> = HashMap::new();
    for p in paths {
        let Ok(raw) = fs::read(p) else {
            continue;
        };
        let mut reader = Reader::from_reader(raw.as_slice());
        let mut cur_base: Option<String> = None;
        let mut in_pi = false;
        let mut cur_field: Option<&'static str> = None;
        let mut cur_text = String::new();
        let mut pi_class = String::new();
        let mut pi_id = String::new();

        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    let tag_b = e.local_name();
                    match tag_b.as_ref() {
                        b"ecu" => {
                            cur_base = None;
                            for a in e.attributes().flatten() {
                                if a.key.local_name().as_ref() == b"baseVariant" {
                                    if let Ok(v) = a.decode_and_unescape_value(reader.decoder()) {
                                        cur_base = Some(v.into_owned());
                                    }
                                }
                            }
                        }
                        b"partIdentification" if cur_base.is_some() => {
                            in_pi = true;
                            pi_class.clear();
                            pi_id.clear();
                        }
                        b"processClass" if in_pi => {
                            cur_field = Some("processClass");
                            cur_text.clear();
                        }
                        b"id" if in_pi => {
                            cur_field = Some("id");
                            cur_text.clear();
                        }
                        _ => {}
                    }
                }
                Ok(Event::Text(e)) => {
                    if cur_field.is_some() {
                        if let Ok(s) = e.unescape() {
                            cur_text.push_str(&s);
                        }
                    }
                }
                Ok(Event::End(e)) => {
                    let tag_b = e.local_name();
                    match tag_b.as_ref() {
                        b"processClass" if cur_field == Some("processClass") => {
                            pi_class = cur_text.clone();
                            cur_field = None;
                        }
                        b"id" if cur_field == Some("id") => {
                            pi_id = cur_text.clone();
                            cur_field = None;
                        }
                        b"partIdentification" if in_pi => {
                            in_pi = false;
                            if pi_class == "CAFD" && !pi_id.is_empty() {
                                if let Some(base) = cur_base.as_deref() {
                                    m.entry(pi_id.to_ascii_uppercase())
                                        .or_default()
                                        .insert(base.to_string());
                                }
                            }
                        }
                        b"ecu" => {
                            cur_base = None;
                        }
                        _ => {}
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }
    m
}

/// Read `{cafd_id -> {ecu_name}}` from `psdzdata\mapping\*_CAFD.xml`.
pub fn load_mapping_ecus(mapping_dir: &Path) -> HashMap<String, BTreeSet<String>> {
    let mut m: HashMap<String, BTreeSet<String>> = HashMap::new();
    let Ok(rd) = fs::read_dir(mapping_dir) else {
        return m;
    };
    let re = mapping_cafd_re();
    let mut paths: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.ends_with("_CAFD.xml"))
        })
        .collect();
    paths.sort();

    for p in paths {
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let ecu = fname[..fname.len() - "_CAFD.xml".len()]
            .replace("__", "_")
            .trim_matches('_')
            .to_string();
        let Ok(s) = fs::read_to_string(&p) else {
            continue;
        };
        let cids: BTreeSet<String> = re
            .captures_iter(&s)
            .map(|c| zfill8_upper(&c[1]))
            .collect();
        for cid in cids {
            m.entry(cid).or_default().insert(ecu.clone());
        }
    }
    m
}

/// Read `(ecu, cafd_id, default_source)` rows from `data\ecu_cafd.tsv` or `data\ecu_extra.tsv`.
pub fn load_ecu_tsv(path: &Path, default_source: &str) -> Vec<(String, String, String)> {
    let mut rows = Vec::new();
    let Ok(text) = fs::read_to_string(path) else {
        return rows;
    };
    for line in text.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = trimmed.split('\t').collect();
        if f.len() < 2 {
            continue;
        }
        rows.push((
            f[0].to_string(),
            zfill8_upper(f[1]),
            default_source.to_string(),
        ));
    }
    rows
}

/// Rebuild `ecu_cafd` and update `cafd.ecu` in exact `ocm/build_defdb.py::refresh_ecus` order:
/// `data\ecu_cafd.tsv` (`svt`) -> `--svt` XMLs (`svt`) -> `psdzdata\mapping\*_CAFD.xml`
/// (`psdz_mapping`) -> `data\ecu_extra.tsv` (`manual`).
pub fn refresh_ecus(
    con: &mut Connection,
    data_dir: &Path,
    svt_paths: &[PathBuf],
    mapping_dir: Option<&Path>,
    out: &mut impl FnMut(&str),
) -> Result<()> {
    let mut rows = load_ecu_tsv(&data_dir.join("ecu_cafd.tsv"), "svt");
    for (cid, ecus) in load_svt_ecus(svt_paths) {
        for e in ecus {
            rows.push((e, cid.clone(), "svt".to_string()));
        }
    }
    if let Some(mdir) = mapping_dir.filter(|d| d.is_dir()) {
        for (cid, ecus) in load_mapping_ecus(mdir) {
            for e in ecus {
                rows.push((e, cid.clone(), "psdz_mapping".to_string()));
            }
        }
    }
    rows.extend(load_ecu_tsv(&data_dir.join("ecu_extra.tsv"), "manual"));

    {
        let tx = con.transaction()?;
        tx.execute("DELETE FROM ecu_cafd", [])?;
        {
            let mut stmt = tx.prepare_cached("INSERT OR IGNORE INTO ecu_cafd VALUES(?,?,?)")?;
            for (ecu, cid, src) in &rows {
                stmt.execute(params![ecu, cid, src])?;
            }
        }
        tx.execute(
            "UPDATE cafd SET ecu=(SELECT group_concat(ecu, ',') FROM (\
             SELECT DISTINCT ecu FROM ecu_cafd e WHERE e.cafd_id=cafd.cafd_id ORDER BY ecu))",
            [],
        )?;
        tx.commit()?;
    }

    let named: i64 = con.query_row(
        "SELECT count(DISTINCT cafd_id) FROM cafd WHERE ecu IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    let total: i64 = con.query_row("SELECT count(DISTINCT cafd_id) FROM cafd", [], |r| r.get(0))?;
    out(&format!("  ECU names for {named}/{total} CAFD ids"));
    Ok(())
}

// ------------------------------------------------------------------ value labels

/// Truncate `s` to at most `n` Unicode characters, appending `…` (`\u{2026}`) when truncated.
pub fn trim_unicode(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
        out.push('\u{2026}');
        out
    }
}

/// Compute the derived value label (`wert_NN [...]`) matching `ocm/build_defdb.py::value_label`.
pub fn value_label(idx: i64, is_default: bool, rd: Option<&str>, series: &str) -> String {
    let tag = format!("wert_{:02}", idx + 1);
    if rd == Some("fixed") {
        return format!("{tag} [fixed]");
    }
    if is_default && matches!(rd, Some("always") | Some("never") | None | Some("")) {
        return format!("{tag} [default]");
    }
    if is_default {
        return format!("{tag} [default; {}]", trim_unicode(rd.unwrap(), 60));
    }
    if matches!(rd, Some("never") | None | Some("")) {
        return format!("{tag} [n/a {series}]");
    }
    if rd == Some("always") {
        return format!("{tag} [always]");
    }
    format!("{tag} [{}]", trim_unicode(rd.unwrap(), 60))
}

// ------------------------------------------------------------------ overrides & placeholders

const PRIO: &str = "CASE o.source WHEN 'local' THEN 0 WHEN 'community' THEN 1 WHEN 'contributed' THEN 2 \
                    WHEN 'sheet' THEN 3 WHEN 'cheatsheet' THEN 4 ELSE 5 END";

const VER_MATCH: &str =
    "(o.ver_min IS NULL OR c.main * 1000000 + c.sub * 1000 + c.patch >= o.ver_min) AND \
     (o.ver_max IS NULL OR c.main * 1000000 + c.sub * 1000 + c.patch <= o.ver_max)";

const SCOPED_FIRST: &str = "(o.ver_min IS NULL AND o.ver_max IS NULL)";

const KEEP_COMMENT: &str =
    "CASE WHEN instr(func.comment, ' | Name from ') > 0 THEN substr(func.comment, 1, \
     instr(func.comment, ' | Name from ') - 1) WHEN func.comment LIKE 'Name from %' THEN NULL \
     ELSE func.comment END";

fn sql_escape(s: &str) -> String {
    s.replace('\'', "''")
}

/// Resolve `name_override` rows onto `datagroup`, `func`, and `val`, then run
/// [`mark_unverified`] and [`bmw_placeholders`]. Exact port of `build_defdb.apply_overrides`.
pub fn apply_overrides(con: &mut Connection, out: &mut impl FnMut(&str)) -> Result<()> {
    ensure_override_columns(con)?;
    let raw_sql = r#"
    UPDATE datagroup SET (name, name_source) = (SELECT o.name, o.source FROM name_override o JOIN cafd c ON c.cafd_id=o.cafd_id
         WHERE c.pk=datagroup.cafd_pk AND o.address=datagroup.address AND o.start IS NULL
         ORDER BY PRIO LIMIT 1)
     WHERE EXISTS (SELECT 1 FROM name_override o JOIN cafd c ON c.cafd_id=o.cafd_id
         WHERE c.pk=datagroup.cafd_pk AND o.address=datagroup.address AND o.start IS NULL);
    -- names and comments resolve separately: a comment-only row (name '') never hides a real name
    UPDATE func SET (name, name_source) = (SELECT o.name, o.source
         FROM name_override o JOIN cafd c ON c.cafd_id=o.cafd_id
         WHERE c.pk=func.cafd_pk AND o.address=func.address AND o.start=func.start AND o.end=func.end
           AND o.mask=func.mask AND o.value_hex IS NULL AND o.name != ''
         ORDER BY PRIO LIMIT 1)
     WHERE EXISTS (SELECT 1 FROM name_override o JOIN cafd c ON c.cafd_id=o.cafd_id
         WHERE c.pk=func.cafd_pk AND o.address=func.address AND o.start=func.start AND o.end=func.end
           AND o.mask=func.mask AND o.value_hex IS NULL AND o.name != '');
    UPDATE func SET comment = (SELECT o.comment
         FROM name_override o JOIN cafd c ON c.cafd_id=o.cafd_id
         WHERE c.pk=func.cafd_pk AND o.address=func.address AND o.start=func.start AND o.end=func.end
           AND o.mask=func.mask AND o.value_hex IS NULL AND coalesce(o.comment, '') != ''
         ORDER BY PRIO LIMIT 1)
     WHERE EXISTS (SELECT 1 FROM name_override o JOIN cafd c ON c.cafd_id=o.cafd_id
         WHERE c.pk=func.cafd_pk AND o.address=func.address AND o.start=func.start AND o.end=func.end
           AND o.mask=func.mask AND o.value_hex IS NULL AND coalesce(o.comment, '') != '');
    UPDATE val SET (label, label_source) = (SELECT
           -- cheat-sheet value names keep the derived rule hint: "wert_02 aktiv [SA5AC]"
           CASE WHEN o.source IN ('cheatsheet', 'sheet') OR (o.source IN ('local', 'community', 'contributed') AND o.name NOT LIKE 'wert%') THEN 'wert_' || printf('%02d', val.idx + 1) || ' ' || o.name ||
                CASE WHEN instr(val.label, '[') > 0 THEN ' ' || substr(val.label, instr(val.label, '[')) ELSE '' END
                ELSE o.name END, o.source FROM name_override o
         JOIN func f ON f.pk=val.func_pk JOIN cafd c ON c.pk=f.cafd_pk
         WHERE c.cafd_id=o.cafd_id AND o.address=f.address AND o.start=f.start AND o.end=f.end
           AND o.mask=f.mask AND o.value_hex=val.hex ORDER BY PRIO LIMIT 1)
     WHERE func_pk IN (SELECT f.pk FROM func f JOIN cafd c ON c.pk=f.cafd_pk JOIN name_override o
         ON o.cafd_id=c.cafd_id AND o.address=f.address AND o.start=f.start AND o.end=f.end AND o.mask=f.mask
         AND o.value_hex IS NOT NULL)
       AND EXISTS (SELECT 1 FROM name_override o JOIN func f ON f.pk=val.func_pk JOIN cafd c ON c.pk=f.cafd_pk
         WHERE c.cafd_id=o.cafd_id AND o.address=f.address AND o.start=f.start AND o.end=f.end
           AND o.mask=f.mask AND o.value_hex=val.hex);
    "#;
    let sql = raw_sql
        .replace("c.cafd_id=o.cafd_id", "c.cafd_id=o.cafd_id AND VER_MATCH")
        .replace("o.cafd_id=c.cafd_id", "o.cafd_id=c.cafd_id AND VER_MATCH")
        .replace("ORDER BY PRIO", "ORDER BY PRIO, SCOPED_FIRST")
        .replace("VER_MATCH", VER_MATCH)
        .replace("SCOPED_FIRST", SCOPED_FIRST)
        .replace("PRIO", PRIO);
    con.execute_batch(&sql)?;
    let n: i64 = con.query_row("SELECT count(*) FROM name_override", [], |r| r.get(0))?;
    out(&format!("  {n} name overrides applied"));
    mark_unverified(con, out)?;
    bmw_placeholders(con, out)?;
    Ok(())
}

/// Mark every override function name not proven for its CAFD version with ` (?)` and a note.
/// Never marks `local`, groups, or values. Exact port of `build_defdb.mark_unverified`.
pub fn mark_unverified(con: &mut Connection, out: &mut impl FnMut(&str)) -> Result<()> {
    let proven = format!(
        "EXISTS (SELECT 1 FROM name_override o JOIN cafd c ON c.cafd_id=o.cafd_id AND {VER_MATCH} \
         WHERE c.pk=func.cafd_pk AND o.address=func.address AND o.start=func.start AND o.end=func.end \
         AND o.mask=func.mask AND o.value_hex IS NULL AND o.name=func.name AND o.source=func.name_source \
         AND NOT {SCOPED_FIRST})"
    );
    let q = format!(
        "SELECT pk, name, name_source, comment FROM func \
         WHERE name_source IN ('community', 'contributed', 'sheet', 'cheatsheet', 'legacy') \
         AND NOT {proven}"
    );
    let rows: Vec<(i64, String, String, Option<String>)> = {
        let mut stmt = con.prepare(&q)?;
        let res = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        res
    };

    let count = rows.len();
    {
        let tx = con.transaction()?;
        {
            let mut upd = tx.prepare_cached("UPDATE func SET name=?, comment=? WHERE pk=?")?;
            for (pk, name, src, cmt) in rows {
                let lbl = source_label(&src).unwrap_or("");
                let note = unverified_note(lbl);
                let new_name = mark(&name);
                let new_cmt = join_comments(&[cmt.as_deref(), Some(&note)]);
                upd.execute(params![new_name, new_cmt, pk])?;
            }
        }
        tx.commit()?;
    }

    out(&format!(
        "  {count} names from names files, definitions and cheat sheets marked unverified{UNVERIFIED}"
    ));
    Ok(())
}

/// Rename remaining `derived` functions to BMW's trimmed convention
/// `<group name or address>_<start>_<end>_<mask as decimal>`.
/// MUST run before `apply_untrimmed`. Exact port of `build_defdb.bmw_placeholders`.
pub fn bmw_placeholders(con: &mut Connection, out: &mut impl FnMut(&str)) -> Result<()> {
    let rows: Vec<(i64, String, Option<String>, i64, i64, Option<String>)> = {
        let mut stmt = con.prepare(
            "SELECT f.pk, f.address, d.name, f.start, f.end, f.mask \
             FROM func f JOIN datagroup d ON d.pk=f.dg_pk WHERE f.name_source='derived'",
        )?;
        let res = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        res
    };

    let count = rows.len();
    {
        let tx = con.transaction()?;
        {
            let mut upd = tx.prepare_cached("UPDATE func SET name=? WHERE pk=?")?;
            for (fpk, addr, gname, st, en, mask) in rows {
                let m = mask.as_deref().unwrap_or("");
                let md = if let Some(bits) = m.strip_suffix('b') {
                    if !bits.is_empty() && bits.bytes().all(|b| b == b'0' || b == b'1') {
                        u128::from_str_radix(bits, 2)
                            .map(|v| v.to_string())
                            .unwrap_or_else(|_| m.to_string())
                    } else {
                        m.to_string()
                    }
                } else {
                    m.to_string()
                };
                let prefix = gname
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(addr.as_str());
                let new_name = format!("{prefix}_{st}_{en}_{md}");
                upd.execute(params![new_name, fpk])?;
            }
        }
        tx.commit()?;
    }

    out(&format!(
        "  {count} functions named <group>_<start>_<end>_<mask>"
    ));
    Ok(())
}

// ------------------------------------------------------------------ untrimmed packs

fn list_tsv_gz_ids(dir: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
            if fname.to_ascii_lowercase().ends_with(".tsv.gz") && fname.len() >= 8 {
                out.insert(fname[..8].to_ascii_uppercase());
            }
        }
    }
    out
}

/// Remove the note `mark_unverified` appended to `comment` when another source replaces it.
pub fn strip_unverified_note(comment: Option<&str>) -> &str {
    let c = comment.unwrap_or("");
    if let Some(idx) = c.find(" | Name from ") {
        &c[..idx]
    } else if c.starts_with("Name from ") {
        ""
    } else {
        c
    }
}

/// Apply BMW untrimmed names (`bmw\`) and realigned E-Sys Plus names (`transferred\`,
/// `transferred\rejected\`) to `con`. Never reads the top-level v2/v3.0.0 compatibility pack.
/// Exact port of `ocm/build_defdb.py::apply_untrimmed`.
pub fn apply_untrimmed(
    con: &mut Connection,
    folder: Option<&Path>,
    out: &mut impl FnMut(&str),
) -> Result<()> {
    let Some(folder) = folder else {
        return Ok(());
    };
    let gdir = folder.join("bmw");
    let tdir = folder.join("transferred");
    let rdir = tdir.join("rejected");

    let g_ids = if gdir.is_dir() {
        list_tsv_gz_ids(&gdir)
    } else {
        BTreeSet::new()
    };
    let t_ids = if tdir.is_dir() {
        list_tsv_gz_ids(&tdir)
    } else {
        BTreeSet::new()
    };
    if g_ids.is_empty() && t_ids.is_empty() {
        return Ok(());
    }

    con.execute_batch(
        "DROP TABLE IF EXISTS temp.dg_hash; DROP TABLE IF EXISTS temp.u_g; \
         DROP TABLE IF EXISTS temp.u_f; DROP TABLE IF EXISTS temp.u_v; \
         CREATE TEMP TABLE dg_hash(dg_pk INTEGER PRIMARY KEY, hash TEXT); \
         CREATE TEMP TABLE u_g(cafd_id TEXT, address TEXT, hash TEXT, name TEXT, t INT); \
         CREATE TEMP TABLE u_f(cafd_id TEXT, address TEXT, hash TEXT, start INT, end INT, mask TEXT, name TEXT, t INT); \
         CREATE TEMP TABLE u_v(cafd_id TEXT, address TEXT, hash TEXT, start INT, end INT, mask TEXT, hex TEXT, name TEXT, t INT);",
    )?;

    let present: BTreeSet<String> = {
        let mut stmt = con.prepare("SELECT DISTINCT cafd_id FROM cafd")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<BTreeSet<_>, _>>()?;
        rows
    };

    let all_pack_ids: BTreeSet<String> = g_ids.union(&t_ids).cloned().collect();
    let ids: Vec<String> = all_pack_ids.intersection(&present).cloned().collect();

    let mut fidx: HashMap<String, FieldIndex> = HashMap::new();
    let mut tidx: HashMap<String, PackData> = HashMap::new();
    let mut vidx: HashMap<String, BTreeMap<GroupKey, PackGroup>> = HashMap::new();
    let mut ridx: HashMap<String, RejectedIndex> = HashMap::new();

    for cid in &ids {
        let rej_path = rdir.join(format!("{cid}.tsv.gz"));
        if let Ok(r) = untrimmed::rejected_index(&rej_path) {
            ridx.insert(cid.clone(), r);
        }

        let g_pack = untrimmed::load_pack(&gdir.join(format!("{cid}.tsv.gz")))?;
        let t_pack = untrimmed::load_pack(&tdir.join(format!("{cid}.tsv.gz")))?;

        // Collect datagroup layouts for this CAFD id before starting write tx
        let mut dg_rows: BTreeMap<i64, Vec<(i64, i64, String)>> = BTreeMap::new();
        {
            let mut stmt = con.prepare(
                "SELECT f.dg_pk, f.start, f.end, f.mask FROM func f JOIN cafd c ON c.pk=f.cafd_pk \
                 WHERE c.cafd_id=? ORDER BY f.dg_pk, f.idx",
            )?;
            let rows = stmt.query_map([cid.as_str()], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                ))
            })?;
            for row_res in rows {
                let (dpk, st, en, mk) = row_res?;
                dg_rows.entry(dpk).or_default().push((st, en, mk));
            }
        }

        {
            let tx = con.transaction()?;
            {
                let mut ins_g = tx.prepare_cached("INSERT INTO u_g VALUES(?,?,?,?,?)")?;
                let mut ins_f = tx.prepare_cached("INSERT INTO u_f VALUES(?,?,?,?,?,?,?,?)")?;
                let mut ins_v = tx.prepare_cached("INSERT INTO u_v VALUES(?,?,?,?,?,?,?,?,?)")?;
                let mut ins_h = tx.prepare_cached("INSERT INTO dg_hash VALUES(?,?)")?;

                // t = 0: BMW's own
                for (a, n) in &g_pack.fallback {
                    ins_g.execute(params![cid, a, "*", n, 0i64])?;
                }
                for ((a, h), g) in &g_pack.groups {
                    if let Some(gn) = g.group_name.as_deref().filter(|s| !s.is_empty()) {
                        ins_g.execute(params![cid, a, h, gn, 0i64])?;
                    }
                    for ((st, en, mk), n) in &g.functions {
                        ins_f.execute(params![cid, a, h, st, en, mk, n, 0i64])?;
                    }
                    for ((st, en, mk, hx), n) in &g.values {
                        ins_v.execute(params![cid, a, h, st, en, mk, hx, n, 0i64])?;
                    }
                }

                // t = 1: transferred (only u_g enters temp SQL tables; F/V handled by apply_transferred)
                for (a, n) in &t_pack.fallback {
                    ins_g.execute(params![cid, a, "*", n, 1i64])?;
                }
                for ((a, h), g) in &t_pack.groups {
                    if let Some(gn) = g.group_name.as_deref().filter(|s| !s.is_empty()) {
                        ins_g.execute(params![cid, a, h, gn, 1i64])?;
                    }
                }

                for (dpk, funcs) in &dg_rows {
                    let refs: Vec<(i64, i64, &str)> = funcs
                        .iter()
                        .map(|(st, en, mk)| (*st, *en, mk.as_str()))
                        .collect();
                    let h = untrimmed::layout_hash(&refs);
                    ins_h.execute(params![dpk, h])?;
                }
            }
            tx.commit()?;
        }

        fidx.insert(cid.clone(), untrimmed::field_index(&g_pack));
        let versioned_groups: BTreeMap<GroupKey, PackGroup> = g_pack
            .groups
            .into_iter()
            .filter(|(_, g)| !g.versioned_functions.is_empty() || !g.versioned_values.is_empty())
            .collect();
        vidx.insert(cid.clone(), versioned_groups);
        tidx.insert(cid.clone(), t_pack);
    }

    let sql = r#"
        CREATE INDEX temp.ix_ug ON u_g(cafd_id, address, hash);
        CREATE INDEX temp.ix_uf ON u_f(cafd_id, address, hash, start, end, mask);
        CREATE INDEX temp.ix_uv ON u_v(cafd_id, address, hash, start, end, mask, hex);
        UPDATE datagroup SET name = coalesce(
              (SELECT u.name FROM u_g u JOIN cafd c ON c.cafd_id=u.cafd_id JOIN dg_hash h ON h.dg_pk=datagroup.pk
               WHERE c.pk=datagroup.cafd_pk AND u.address=datagroup.address AND u.hash=h.hash ORDER BY u.t),
              (SELECT u.name FROM u_g u JOIN cafd c ON c.cafd_id=u.cafd_id
               WHERE c.pk=datagroup.cafd_pk AND u.address=datagroup.address AND u.hash='*' ORDER BY u.t)),
            name_source='untrimmed'
         WHERE coalesce(name_source, '') NOT IN ('local', 'community')
           AND EXISTS (SELECT 1 FROM u_g u JOIN cafd c ON c.cafd_id=u.cafd_id
                       WHERE c.pk=datagroup.cafd_pk AND u.address=datagroup.address);
        -- BMW's own names
        UPDATE func SET name = u.name, name_source = 'untrimmed', comment = @KEEP@
          FROM dg_hash h, cafd c, u_f u
         WHERE h.dg_pk = func.dg_pk AND c.pk = func.cafd_pk AND u.cafd_id = c.cafd_id AND u.address = func.address
           AND u.hash = h.hash AND u.start = func.start AND u.end = func.end AND u.mask = lower(func.mask) AND u.t = 0
           AND func.name_source NOT IN ('local', 'community');
        -- ... where that layout names some of this function's value codes, but not all: the field may be reused
        UPDATE func SET name = name || '@MARK@', comment = coalesce(comment || ' | ', '') || '@VALUES_NOTE@'
         WHERE name_source = 'untrimmed' AND EXISTS (
               SELECT 1 FROM val v, dg_hash h, cafd c, u_f u WHERE v.func_pk = func.pk AND h.dg_pk = func.dg_pk
                  AND c.pk = func.cafd_pk AND u.cafd_id = c.cafd_id AND u.address = func.address AND u.hash = h.hash
                  AND u.start = func.start AND u.end = func.end AND u.mask = lower(func.mask) AND u.t = 0
                  AND EXISTS (SELECT 1 FROM u_v w WHERE w.cafd_id = u.cafd_id AND w.address = u.address
                              AND w.hash = u.hash AND w.start = u.start AND w.end = u.end AND w.mask = u.mask
                              AND w.t = 0)
                  AND NOT EXISTS (SELECT 1 FROM u_v w WHERE w.cafd_id = u.cafd_id AND w.address = u.address
                              AND w.hash = u.hash AND w.start = u.start AND w.end = u.end AND w.mask = u.mask
                              AND w.hex = upper(v.hex) AND w.t = 0));
        -- value names keep the value number and rule hint: "wert_02 nicht_aktiv [SA5AC]"
        UPDATE val SET label = 'wert_' || printf('%02d', val.idx + 1) || ' ' || u.name ||
                 CASE WHEN instr(val.label, '[') > 0 THEN ' ' || substr(val.label, instr(val.label, '[')) ELSE '' END,
               label_source = 'untrimmed'
          FROM func f, dg_hash h, cafd c, u_v u
         WHERE f.pk = val.func_pk AND h.dg_pk = f.dg_pk AND c.pk = f.cafd_pk AND u.cafd_id = c.cafd_id
           AND u.address = f.address AND u.hash = h.hash AND u.start = f.start AND u.end = f.end
           AND u.mask = lower(f.mask) AND u.hex = val.hex AND val.label_source NOT IN ('local', 'community')
           AND u.t = 0;
    "#
    .replace("@KEEP@", KEEP_COMMENT)
    .replace("@MARK@", &sql_escape(UNVERIFIED))
    .replace("@VALUES_NOTE@", &sql_escape(VALUES_NOTE));

    con.execute_batch(&sql)?;

    let nv = apply_untrimmed_versions(con, &vidx)?;
    apply_transferred(con, &tidx)?;
    apply_untrimmed_fields(con, &fidx)?;
    apply_esysplus_notes(con, &ridx)?;

    let mark_esc = sql_escape(UNVERIFIED);
    let n0: i64 = con.query_row(
        "SELECT count(*) FROM datagroup WHERE name_source='untrimmed'",
        [],
        |r| r.get(0),
    )?;
    let n1: i64 = con.query_row(
        "SELECT count(*) FROM func WHERE name_source='untrimmed'",
        [],
        |r| r.get(0),
    )?;
    let n2: i64 = con.query_row(
        "SELECT count(*) FROM val WHERE label_source='untrimmed'",
        [],
        |r| r.get(0),
    )?;
    let nm: i64 = con.query_row(
        &format!(
            "SELECT count(*) FROM func WHERE name_source='untrimmed' AND name LIKE '%{mark_esc}'"
        ),
        [],
        |r| r.get(0),
    )?;
    let tr0: i64 = con.query_row(
        "SELECT count(*) FROM func WHERE name_source='transferred'",
        [],
        |r| r.get(0),
    )?;
    let tr1: i64 = con.query_row(
        "SELECT count(*) FROM val WHERE label_source='transferred'",
        [],
        |r| r.get(0),
    )?;
    let p0: i64 = con.query_row(
        "SELECT count(*) FROM func WHERE name_source='untrimmed-pos'",
        [],
        |r| r.get(0),
    )?;
    let p1: i64 = con.query_row(
        "SELECT count(*) FROM val WHERE label_source='untrimmed-pos'",
        [],
        |r| r.get(0),
    )?;

    let mut msg = format!(
        "  BMW untrimmed names ({} CAFD ids): {n0} groups, {n1} functions",
        ids.len()
    );
    if nm > 0 {
        msg.push_str(&format!(
            " ({nm} marked{UNVERIFIED}: value codes that layout doesn't name)"
        ));
    }
    msg.push_str(&format!(", {n2} values named"));
    if nv.0 > 0 {
        msg.push_str(&format!(
            "; named by CAFD version: {} functions ({} from the nearest packaged version, marked)",
            nv.0, nv.1
        ));
    }
    if p0 > 0 || p1 > 0 {
        msg.push_str(&format!(
            "; by field position (marked{POS_MARK}): {p0} functions, {p1} values"
        ));
    }
    if tr0 > 0 || tr1 > 0 {
        msg.push_str(&format!(
            "; transferred by E-Sys Plus (marked{UNVERIFIED}): {tr0} functions, {tr1} values"
        ));
    }
    out(&msg);
    Ok(())
}

/// Apply BMW per-version `W` / `X` rows from `bmw\` packages.
pub fn apply_untrimmed_versions(
    con: &mut Connection,
    vidx: &HashMap<String, BTreeMap<GroupKey, PackGroup>>,
) -> Result<(usize, usize)> {
    let mut fupd: Vec<(String, Option<String>, i64)> = Vec::new();
    let mut vupd: Vec<(String, i64)> = Vec::new();
    let mut near_n: usize = 0;

    for (cid, groups) in vidx {
        if groups.is_empty() {
            continue;
        }
        let rows: Vec<(
            i64,
            String,
            String,
            i64,
            i64,
            String,
            String,
            Option<String>,
            String,
        )> = {
            let mut stmt = con.prepare(
                "SELECT f.pk, f.address, h.hash, f.start, f.end, f.mask, f.name, f.comment, \
                 CASE WHEN c.version GLOB '[0-9][0-9][0-9]_[0-9][0-9][0-9]_[0-9][0-9][0-9]' THEN c.version \
                 ELSE printf('%03d_%03d_%03d', c.main, c.sub, c.patch) END \
                 FROM func f JOIN cafd c ON c.pk=f.cafd_pk \
                 JOIN dg_hash h ON h.dg_pk=f.dg_pk WHERE c.cafd_id=? AND f.name_source='untrimmed'",
            )?;
            let res = stmt
                .query_map([cid.as_str()], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, String>(8)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            res
        };

        let mut val_stmt = con.prepare(
            "SELECT pk, idx, upper(hex), label FROM val WHERE func_pk=? AND label_source='untrimmed'",
        )?;

        for (fpk, addr, h, st, en, mk, name, cmt, ver) in rows {
            let Some(g) = groups.get(&(addr, h)) else {
                continue;
            };
            let k = (st, en, untrimmed::norm_mask(&mk));
            let has_w = g.versioned_functions.get(&k).is_some_and(|m| !m.is_empty());
            let has_x = g
                .versioned_values
                .keys()
                .any(|(xs, xe, xm, _)| *xs == k.0 && *xe == k.1 && *xm == k.2);
            if !has_w && !has_x {
                continue;
            }
            if let Some(w_choices) = g.versioned_functions.get(&k).filter(|m| !m.is_empty()) {
                let (n, proven, near) =
                    untrimmed::pick(w_choices, g.functions.get(&k).map(String::as_str), &ver);
                let marked = name.ends_with(UNVERIFIED.trim());
                if !proven {
                    near_n += 1;
                    let note = versions_note(near.as_deref());
                    let new_cmt = join_comments(&[cmt.as_deref(), Some(&note)]);
                    fupd.push((mark(&n), Some(new_cmt), fpk));
                } else if n != unmark(&name) {
                    let final_name = if marked { mark(&n) } else { n };
                    fupd.push((final_name, cmt, fpk));
                }
            }
            let vrows: Vec<(i64, i64, String, Option<String>)> = val_stmt
                .query_map([fpk], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(3)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for (vpk, vi, hx, label) in vrows {
                let kv = (k.0, k.1, k.2.clone(), hx);
                let Some(x_choices) = g.versioned_values.get(&kv).filter(|m| !m.is_empty()) else {
                    continue;
                };
                let (vn, _, _) =
                    untrimmed::pick(x_choices, g.values.get(&kv).map(String::as_str), &ver);
                let hint = label
                    .as_deref()
                    .and_then(|l| l.find('[').map(|i| &l[i..]))
                    .unwrap_or("");
                let new_label = if hint.is_empty() {
                    format!("wert_{:02} {vn}", vi + 1)
                } else {
                    format!("wert_{:02} {vn} {hint}", vi + 1)
                };
                vupd.push((new_label, vpk));
            }
        }
    }

    let nf = fupd.len();
    {
        let tx = con.transaction()?;
        {
            let mut uf = tx.prepare_cached("UPDATE func SET name=?, comment=? WHERE pk=?")?;
            for (n, c, pk) in fupd {
                uf.execute(params![n, c, pk])?;
            }
            let mut uv = tx.prepare_cached("UPDATE val SET label=? WHERE pk=?")?;
            for (l, pk) in vupd {
                uv.execute(params![l, pk])?;
            }
        }
        tx.commit()?;
    }

    Ok((nf, near_n))
}

/// Apply realigned E-Sys Plus names (`definitions\untrimmed\transferred\`), always marked ` (?)`.
pub fn apply_transferred(con: &mut Connection, tidx: &HashMap<String, PackData>) -> Result<()> {
    let mut fupd: Vec<(String, String, i64)> = Vec::new();
    let mut vupd: Vec<(String, i64)> = Vec::new();
    let like_pat = format!("%{UNVERIFIED}");

    for (cid, pack) in tidx {
        if pack.groups.is_empty() {
            continue;
        }
        let idx = untrimmed::transfer_index(pack);

        let hashes: HashMap<i64, String> = {
            let mut stmt = con.prepare(
                "SELECT f.pk, h.hash FROM func f JOIN cafd c ON c.pk=f.cafd_pk \
                 JOIN dg_hash h ON h.dg_pk=f.dg_pk WHERE c.cafd_id=?",
            )?;
            let res = stmt
                .query_map([cid.as_str()], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })?
                .collect::<std::result::Result<HashMap<_, _>, _>>()?;
            res
        };

        let dg_fn_count: HashMap<i64, usize> = {
            let mut stmt = con.prepare(
                "SELECT f.dg_pk, count(*) FROM func f JOIN cafd c ON c.pk=f.cafd_pk \
                 WHERE c.cafd_id=? GROUP BY f.dg_pk",
            )?;
            let res = stmt
                .query_map([cid.as_str()], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as usize))
                })?
                .collect::<std::result::Result<HashMap<_, _>, _>>()?;
            res
        };

        let mut vals_by_fn: HashMap<i64, Vec<(i64, i64, String, Option<String>, Option<String>)>> =
            HashMap::new();
        {
            let mut stmt = con.prepare(
                "SELECT v.func_pk, v.pk, v.idx, upper(v.hex), v.label, v.label_source \
                 FROM val v JOIN func f ON f.pk=v.func_pk JOIN cafd c ON c.pk=f.cafd_pk \
                 WHERE c.cafd_id=? AND v.hex IS NOT NULL",
            )?;
            let rows = stmt.query_map([cid.as_str()], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })?;
            for row_res in rows {
                let (fpk, vpk, vi, hx, label, lsrc) = row_res?;
                vals_by_fn
                    .entry(fpk)
                    .or_default()
                    .push((vpk, vi, hx, label, lsrc));
            }
        }

        let funcs: Vec<(
            i64,
            i64,
            String,
            i64,
            i64,
            String,
            String,
            Option<String>,
        )> = {
            let mut stmt = con.prepare(
                "SELECT f.pk, f.dg_pk, f.address, f.start, f.end, f.mask, f.name_source, f.comment \
                 FROM func f JOIN cafd c ON c.pk=f.cafd_pk \
                 WHERE c.cafd_id=? AND (f.name_source='derived' OR \
                 (f.name_source IN ('contributed', 'sheet', 'cheatsheet', 'legacy') AND f.name LIKE ?))",
            )?;
            let res = stmt
                .query_map(params![cid.as_str(), like_pat.as_str()], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(7)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            res
        };

        for (fpk, dg_pk, addr, st, en, mk, _src, cmt) in funcs {
            let mk_norm = untrimmed::norm_mask(&mk);
            let k = (st, en, mk_norm.clone());
            let v = vals_by_fn.get(&fpk).map(Vec::as_slice).unwrap_or(&[]);
            let hexes: HashSet<String> = v.iter().map(|x| x.2.clone()).collect();

            let matched: Option<(String, HashMap<String, String>)> =
                if let Some(g) = hashes
                    .get(&fpk)
                    .and_then(|h| pack.groups.get(&(addr.clone(), h.clone())))
                {
                    if let Some(fn_name) = g.functions.get(&k) {
                        let single_fn_group =
                            dg_fn_count.get(&dg_pk).copied() == Some(1) && g.functions.len() == 1;
                        let all_codes_named = hexes
                            .iter()
                            .all(|hx| g.values.contains_key(&(st, en, mk_norm.clone(), hx.clone())));
                        if all_codes_named || single_fn_group {
                            let vnames: HashMap<String, String> = hexes
                                .iter()
                                .filter_map(|hx| {
                                    g.values
                                        .get(&(st, en, mk_norm.clone(), hx.clone()))
                                        .map(|vn| (hx.clone(), vn.clone()))
                                })
                                .collect();
                            Some((fn_name.clone(), vnames))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else if idx.contains_key(&(addr.clone(), st, en, mk_norm.clone())) {
                    untrimmed::transfer_match(&idx, &addr, st, en, &mk, &hexes)
                } else {
                    None
                };

            let Some((n, vnames)) = matched else {
                continue;
            };
            // Preserve comment-only override notes (e.g. cheat sheet descriptions) even when
            // the function itself was still `derived`; strip only any unverified-source boilerplate.
            let keep = strip_unverified_note(cmt.as_deref());
            let new_cmt = join_comments(&[Some(keep), Some(TRANSFER_NOTE)]);
            fupd.push((mark(&n), new_cmt, fpk));

            for (vpk, vi, hx, label, lsrc) in v {
                if !matches!(lsrc.as_deref(), Some("local") | Some("community")) {
                    if let Some(vn) = vnames.get(hx) {
                        let hint = label
                            .as_deref()
                            .and_then(|l| l.find('[').map(|i| &l[i..]))
                            .unwrap_or("");
                        let new_lab = if hint.is_empty() {
                            format!("wert_{:02} {vn}", vi + 1)
                        } else {
                            format!("wert_{:02} {vn} {hint}", vi + 1)
                        };
                        vupd.push((new_lab, *vpk));
                    }
                }
            }
        }
    }

    let tx = con.transaction()?;
    {
        let mut uf = tx.prepare_cached(
            "UPDATE func SET name=?, name_source='transferred', comment=? WHERE pk=?",
        )?;
        for (n, c, pk) in fupd {
            uf.execute(params![n, c, pk])?;
        }
        let mut uv =
            tx.prepare_cached("UPDATE val SET label=?, label_source='transferred' WHERE pk=?")?;
        for (l, pk) in vupd {
            uv.execute(params![l, pk])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Field-position fallback for unpackaged layouts (issue #8), borrowing from BMW's own names only.
pub fn apply_untrimmed_fields(
    con: &mut Connection,
    fidx: &HashMap<String, FieldIndex>,
) -> Result<()> {
    let mut fupd: Vec<(String, String, i64)> = Vec::new();
    let mut vupd: Vec<(String, i64)> = Vec::new();

    for (cid, idx) in fidx {
        if idx.is_empty() {
            continue;
        }
        let funcs: Vec<(
            i64,
            String,
            i64,
            i64,
            String,
            String,
            String,
            Option<String>,
        )> = {
            let mut stmt = con.prepare(
                "SELECT f.pk, f.address, f.start, f.end, f.mask, f.name, f.name_source, f.comment \
                 FROM func f JOIN cafd c ON c.pk=f.cafd_pk \
                 WHERE c.cafd_id=? AND f.name_source != 'untrimmed'",
            )?;
            let res = stmt
                .query_map([cid.as_str()], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(7)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            res
        };

        let mut val_stmt =
            con.prepare("SELECT pk, idx, upper(hex), label, label_source FROM val WHERE func_pk=?")?;

        for (fpk, addr, st, en, mk, fname, src, cmt) in funcs {
            let mk_norm = untrimmed::norm_mask(&mk);
            if !idx.contains_key(&(addr.clone(), st, en, mk_norm)) {
                continue;
            }
            let vals: Vec<(i64, i64, Option<String>, Option<String>, Option<String>)> = val_stmt
                .query_map([fpk], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let codes: HashSet<String> = vals
                .iter()
                .filter_map(|v| v.2.as_deref().filter(|s| !s.is_empty()).map(ToString::to_string))
                .collect();
            let Some((name, vnames)) = untrimmed::field_match(idx, &addr, st, en, &mk, &codes)
            else {
                continue;
            };
            if src == "derived" {
                let new_cmt = join_comments(&[cmt.as_deref(), Some(POS_NOTE)]);
                fupd.push((format!("{name}{POS_MARK}"), new_cmt, fpk));
            } else if unmark(&fname).to_lowercase() != name.trim().to_lowercase() {
                continue;
            }
            for (vpk, vi, hx_opt, label, lsrc) in vals {
                if lsrc.as_deref() == Some("derived") {
                    if let Some(hx) = hx_opt.as_deref() {
                        if let Some(vn) = vnames.get(hx) {
                            let hint = label
                                .as_deref()
                                .and_then(|l| l.find('[').map(|i| &l[i..]))
                                .unwrap_or("");
                            let new_lab = if hint.is_empty() {
                                format!("wert_{:02} {vn}", vi + 1)
                            } else {
                                format!("wert_{:02} {vn} {hint}", vi + 1)
                            };
                            vupd.push((new_lab, vpk));
                        }
                    }
                }
            }
        }
    }

    let tx = con.transaction()?;
    {
        let mut uf = tx.prepare_cached(
            "UPDATE func SET name=?, name_source='untrimmed-pos', comment=? WHERE pk=?",
        )?;
        for (n, c, pk) in fupd {
            uf.execute(params![n, c, pk])?;
        }
        let mut uv =
            tx.prepare_cached("UPDATE val SET label=?, label_source='untrimmed-pos' WHERE pk=?")?;
        for (l, pk) in vupd {
            uv.execute(params![l, pk])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Append `E-Sys Plus's reference names this field <X>` comments onto BMW-named fields where
/// `vet` rejected E-Sys Plus's alternative name.
pub fn apply_esysplus_notes(
    con: &mut Connection,
    ridx: &HashMap<String, RejectedIndex>,
) -> Result<usize> {
    let mut upd: Vec<(String, i64)> = Vec::new();
    for (cid, rej) in ridx {
        if rej.is_empty() {
            continue;
        }
        let rows: Vec<(i64, String, String, i64, i64, String, Option<String>)> = {
            let mut stmt = con.prepare(
                "SELECT f.pk, f.address, f.name, f.start, f.end, f.mask, f.comment FROM func f \
                 JOIN cafd c ON c.pk=f.cafd_pk \
                 WHERE c.cafd_id=? AND f.name_source IN ('untrimmed', 'untrimmed-pos')",
            )?;
            let res = stmt
                .query_map([cid.as_str()], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(6)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            res
        };
        for (fpk, addr, name, st, en, mk, cmt) in rows {
            if let Some(other) = untrimmed::esysplus_name(rej, &addr, st, en, &mk, &name) {
                let note = esysplus_name_note(&other);
                if !cmt.as_deref().unwrap_or("").contains(&note) {
                    let new_cmt = join_comments(&[cmt.as_deref(), Some(&note)]);
                    upd.push((new_cmt, fpk));
                }
            }
        }
    }

    let count = upd.len();
    {
        let tx = con.transaction()?;
        {
            let mut stmt = tx.prepare_cached("UPDATE func SET comment=? WHERE pk=?")?;
            for (c, pk) in upd {
                stmt.execute(params![c, pk])?;
            }
        }
        tx.commit()?;
    }
    Ok(count)
}

// ------------------------------------------------------------------ native names & SYSTEM protection

fn native_dg_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<(?:\w+:)?datagroup\b[^>]*>").unwrap())
}

fn dg_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let needle = format!("{attr}=\"");
    let mut search_from = 0;
    while let Some(pos) = tag[search_from..].find(&needle) {
        let abs = search_from + pos;
        if abs > 0 && tag.as_bytes()[abs - 1].is_ascii_whitespace() {
            let val_start = abs + needle.len();
            if let Some(end) = tag[val_start..].find('"') {
                return Some(&tag[val_start..val_start + end]);
            }
        }
        search_from = abs + 1;
    }
    None
}

const SYSTEM_NAMES: &[&str] = &["TL_ID", "CAF_ID", "SIGNATURE"];

/// Read native (SYSTEM) datagroup names from decrypted `.xml.gz` cache into `native_name` once
/// and re-apply to unnamed datagroups and derived functions. Handles arbitrary attribute order.
pub fn native_names(
    con: &mut Connection,
    cache: Option<&Path>,
    out: &mut impl FnMut(&str),
) -> Result<()> {
    con.execute(
        "CREATE TABLE IF NOT EXISTS native_name(cafd_pk INT, address TEXT, name TEXT)",
        [],
    )?;
    let has_any: bool = con
        .query_row("SELECT 1 FROM native_name LIMIT 1", [], |_| Ok(true))
        .unwrap_or(false);
    if !has_any {
        if let Some(cache_dir) = cache.filter(|d| d.is_dir()) {
            let cafds: Vec<(i64, Option<String>)> = {
                let mut stmt = con.prepare("SELECT pk, src FROM cafd")?;
                let res = stmt
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                res
            };
            let re = native_dg_re();
            let mut rows: Vec<(i64, String, String)> = Vec::new();
            for (cpk, src_opt) in cafds {
                let Some(src) = src_opt.filter(|s| !s.is_empty()) else {
                    continue;
                };
                let p = cache_dir.join(&src);
                if !p.exists() {
                    continue;
                }
                let Ok(file) = File::open(&p) else {
                    continue;
                };
                let mut dec = GzDecoder::new(BufReader::new(file));
                let mut bytes = Vec::new();
                if dec.read_to_end(&mut bytes).is_err() {
                    continue;
                }
                let s = String::from_utf8_lossy(&bytes);
                for m in re.find_iter(&s) {
                    let tag = m.as_str();
                    let a = dg_attr(tag, "address");
                    let n = dg_attr(tag, "name");
                    if let (Some(addr), Some(name)) = (a, n) {
                        if !addr.is_empty() && name != "." && !name.is_empty() {
                            rows.push((cpk, addr.to_ascii_uppercase(), name.to_string()));
                        }
                    }
                }
            }
            let count = rows.len();
            {
                let tx = con.transaction()?;
                {
                    let mut stmt = tx.prepare_cached("INSERT INTO native_name VALUES(?,?,?)")?;
                    for (cpk, addr, name) in rows {
                        stmt.execute(params![cpk, addr, name])?;
                    }
                }
                tx.commit()?;
            }
            out(&format!(
                "  {count} native datagroup names read from the cache"
            ));
        }
    }

    con.execute_batch(
        "UPDATE datagroup SET (name, name_source) = (SELECT n.name, 'native' FROM native_name n \
           WHERE n.cafd_pk=datagroup.cafd_pk AND n.address=datagroup.address) \
         WHERE name IS NULL AND EXISTS (SELECT 1 FROM native_name n \
           WHERE n.cafd_pk=datagroup.cafd_pk AND n.address=datagroup.address); \
         UPDATE func SET (name, name_source) = (SELECT d.name, 'native' FROM datagroup d WHERE d.pk=func.dg_pk) \
         WHERE name_source='derived' AND dg_pk IN (SELECT pk FROM datagroup WHERE name_source='native');",
    )?;
    Ok(())
}

/// Ensure SYSTEM datagroups (`TL_ID`, `CAF_ID`, `SIGNATURE`) and their functions keep native names,
/// and strip SYSTEM names from USER groups. Exact port of `build_defdb.protect_system`.
pub fn protect_system(con: &mut Connection, out: &mut impl FnMut(&str)) -> Result<()> {
    let sysg = "(SELECT pk FROM datagroup WHERE upper(coalesce(dg_class, ''))='SYSTEM')";
    let known = "EXISTS (SELECT 1 FROM native_name n WHERE n.cafd_pk=datagroup.cafd_pk AND n.address=datagroup.address)";

    let mut n: usize = con.query_row(
        &format!(
            "SELECT count(*) FROM datagroup WHERE pk IN {sysg} AND {known} AND coalesce(name, '') != \
             (SELECT n.name FROM native_name n WHERE n.cafd_pk=datagroup.cafd_pk AND n.address=datagroup.address)"
        ),
        [],
        |r| r.get::<_, i64>(0),
    )? as usize;

    con.execute(
        &format!(
            "UPDATE datagroup SET (name, name_source) = (SELECT n.name, 'native' FROM native_name n \
               WHERE n.cafd_pk=datagroup.cafd_pk AND n.address=datagroup.address) \
             WHERE pk IN {sysg} AND {known} AND coalesce(name_source, '') != 'native'"
        ),
        [],
    )?;
    n += con.execute(
        &format!(
            "UPDATE datagroup SET name=NULL, name_source=NULL \
             WHERE pk IN {sysg} AND NOT {known} AND name IS NOT NULL"
        ),
        [],
    )?;
    con.execute(
        &format!(
            "UPDATE func SET (name, name_source, comment) = (SELECT d.name, 'native', NULL FROM datagroup d \
               WHERE d.pk=func.dg_pk) \
             WHERE dg_pk IN {sysg} AND dg_pk IN (SELECT pk FROM datagroup WHERE name_source='native') \
               AND coalesce(name_source, '') != 'native'"
        ),
        [],
    )?;
    con.execute(
        &format!(
            "UPDATE func SET name = address || '_B' || start || CASE WHEN end != start THEN '-' || end ELSE '' \
               END || '_' || mask_hex, name_source='derived', comment=NULL \
             WHERE dg_pk IN {sysg} AND dg_pk NOT IN (SELECT pk FROM datagroup WHERE name_source='native') \
               AND name_source != 'derived'"
        ),
        [],
    )?;
    let reserved = SYSTEM_NAMES
        .iter()
        .map(|s| format!("'{s}'"))
        .collect::<Vec<_>>()
        .join(",");
    n += con.execute(
        &format!(
            "UPDATE datagroup SET name=NULL, name_source=NULL \
             WHERE pk NOT IN {sysg} AND upper(name) IN ({reserved}) \
               AND coalesce(name_source, '') != 'native'"
        ),
        [],
    )?;
    if n > 0 {
        out(&format!(
            "  {n} SYSTEM / USER datagroup names put back to the CAF's own"
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ main relabel pipeline (§7.8)

/// Execute the complete §7.8 relabelling pipeline in exact order:
/// 1. Populate `crit`, render `rule.readable`/`rule.crits`, simplify rules under `ctx`.
/// 2. Compute `val.label`/`val.used`, derived `func.name`, clear `datagroup.name`, compute `func.hint`.
/// 3. `apply_overrides` -> `mark_unverified` -> `bmw_placeholders`.
/// 4. `apply_untrimmed` (`bmw\` + `transferred\` + `W/X` + field fallback + E-Sys Plus notes).
/// 5. `native_names`.
/// 6. `protect_system`.
pub fn relabel(
    con: &mut Connection,
    crits: &HashMap<i64, CritRecord>,
    series: &str,
    ctx: Option<&FpMap>,
    cache: Option<&Path>,
    untrimmed_root: Option<&Path>,
    out: &mut impl FnMut(&str),
) -> Result<()> {
    let rule_crits = to_rule_crits(crits);

    // Step 1: populate crit table and render rules
    {
        let tx = con.transaction()?;
        tx.execute("DELETE FROM crit", [])?;
        {
            let mut stmt = tx.prepare_cached("INSERT INTO crit VALUES(?,?,?,?,?,?,?)")?;
            for (&k, v) in crits {
                stmt.execute(params![
                    k, v.cat, v.fa_codes, v.selector, v.label, v.short, v.source
                ])?;
            }
        }
        tx.commit()?;
    }

    let raw_rules: Vec<(i64, String)> = {
        let mut stmt = con.prepare("SELECT id, raw FROM rule")?;
        let res = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        res
    };

    let mut rules_map: HashMap<i64, (Option<String>, Vec<i64>)> =
        HashMap::with_capacity(raw_rules.len());
    let mut full_updates: Vec<(Option<String>, String, i64)> = Vec::with_capacity(raw_rules.len());
    for (rid, raw) in raw_rules {
        let rd = rules::readable(Some(&raw), &rule_crits);
        let c_refs = rules::crit_refs(Some(&raw));
        let crits_csv = c_refs
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        full_updates.push((rd.clone(), crits_csv, rid));
        if ctx.is_some() {
            rules_map.insert(rid, rules::simplified(Some(&raw), &rule_crits, ctx));
        } else {
            rules_map.insert(rid, (rd, c_refs));
        }
    }

    {
        let tx = con.transaction()?;
        {
            let mut stmt = tx.prepare_cached("UPDATE rule SET readable=?, crits=? WHERE id=?")?;
            for (rd, crits_csv, rid) in full_updates {
                stmt.execute(params![rd, crits_csv, rid])?;
            }
        }
        tx.commit()?;
    }
    out(&format!("  {} rules rendered", rules_map.len()));

    // Step 2: value labels + function hints (top-4 criteria matching Python Counter.most_common(4))
    let label_series = if ctx.is_some() { "here" } else { series };
    let val_rows: Vec<(i64, i64, i64, i64, Option<i64>)> = {
        let mut stmt = con.prepare(
            "SELECT pk, func_pk, idx, is_default, rule_id FROM val ORDER BY func_pk, idx",
        )?;
        let res = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(4)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        res
    };

    let mut upd_val: Vec<(String, i64, i64)> = Vec::with_capacity(val_rows.len().min(200_000));
    let mut upd_func: Vec<(String, i64)> = Vec::new();
    let mut cur_f: Option<i64> = None;
    // (crit_id -> (count, first_seen_seq)) to preserve Python Counter insertion-order tie-breaking
    let mut cnt: HashMap<i64, (usize, usize)> = HashMap::new();
    let mut seq: usize = 0;

    let flush_fn = |cur_f: Option<i64>,
                    cnt: &HashMap<i64, (usize, usize)>,
                    upd_func: &mut Vec<(String, i64)>| {
        if let Some(fpk) = cur_f {
            let mut items: Vec<(i64, usize, usize)> =
                cnt.iter().map(|(&c, &(n, s))| (c, n, s)).collect();
            items.sort_by_key(|&(_, n, s)| (Reverse(n), s));
            let tops: Vec<String> = items
                .into_iter()
                .take(4)
                .map(|(c, _, _)| match crits.get(&c) {
                    Some(rec) => rec.short.clone(),
                    None => format!("#{c}"),
                })
                .collect();
            upd_func.push((tops.join(","), fpk));
        }
    };

    let flush_vals = |con: &mut Connection, buf: &mut Vec<(String, i64, i64)>| -> Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let tx = con.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "UPDATE val SET label=?, label_source='derived', used=? WHERE pk=?",
            )?;
            for (lab, used, vpk) in buf.drain(..) {
                stmt.execute(params![lab, used, vpk])?;
            }
        }
        tx.commit()?;
        Ok(())
    };

    for (vpk, fpk, idx, is_def_i, rid_opt) in val_rows {
        if cur_f != Some(fpk) {
            flush_fn(cur_f, &cnt, &mut upd_func);
            cur_f = Some(fpk);
            cnt.clear();
            seq = 0;
        }
        let is_def = is_def_i != 0;
        let (rd_opt, cl_slice): (Option<&str>, &[i64]) = match rid_opt.and_then(|r| rules_map.get(&r))
        {
            Some((rd, cl)) => (rd.as_deref(), cl.as_slice()),
            None => (None, &[]),
        };
        let mut seen_this_val: HashSet<i64> = HashSet::new();
        for &c in cl_slice {
            if seen_this_val.insert(c) {
                let entry = cnt.entry(c).or_insert_with(|| {
                    let s = seq;
                    seq += 1;
                    (0, s)
                });
                entry.0 += 1;
            }
        }
        let lab = value_label(idx, is_def, rd_opt, label_series);
        let used = i64::from(is_def || !matches!(rd_opt, None | Some("never") | Some("")));
        upd_val.push((lab, used, vpk));
        if upd_val.len() >= 200_000 {
            flush_vals(con, &mut upd_val)?;
        }
    }
    flush_fn(cur_f, &cnt, &mut upd_func);
    flush_vals(con, &mut upd_val)?;

    con.execute_batch(
        "UPDATE func SET name = address || '_B' || start || CASE WHEN end != start THEN '-' || end ELSE '' END \
           || '_' || mask_hex, name_source='derived', comment=NULL; \
         UPDATE datagroup SET name=NULL, name_source=NULL;",
    )?;

    let n_hinted = upd_func.len();
    {
        let tx = con.transaction()?;
        {
            let mut stmt = tx.prepare_cached("UPDATE func SET hint=? WHERE pk=?")?;
            for (hint, fpk) in upd_func {
                stmt.execute(params![hint, fpk])?;
            }
        }
        tx.commit()?;
    }
    out(&format!("  {n_hinted} functions hinted"));

    // Step 3: overrides -> mark_unverified -> bmw_placeholders
    apply_overrides(con, out)?;
    // Step 4: untrimmed packs (bmw + transferred + W/X + field fallback + E-Sys Plus notes)
    apply_untrimmed(con, untrimmed_root, out)?;
    // Step 5: native datagroup names from decrypted cache
    native_names(con, cache, out)?;
    // Step 6: protect SYSTEM datagroups and remove SYSTEM names from USER groups
    protect_system(con, out)?;

    let _ = constants::UNVERIFIED;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defdb::schema;
    use crate::untrimmed::{PackData, PackGroup};

    #[test]
    fn test_apply_transferred_single_function_group_preserves_comment_and_extra_values() {
        let mut con = Connection::open_in_memory().unwrap();
        con.execute_batch(schema::SCHEMA).unwrap();
        con.execute_batch(
            "CREATE TEMP TABLE dg_hash(dg_pk INTEGER PRIMARY KEY, hash TEXT);
             INSERT INTO cafd VALUES(1, '000043AF', 16, 20, 0, '016_020_000', 'G020', 'FLM2', 'cafd.xml.gz');
             INSERT INTO datagroup VALUES(1, 1, '3003', 'USER', 252, NULL, 'Lmm1', 'untrimmed');
             INSERT INTO func VALUES(1, 1, 1, '3003', 0, 0, 251, 252, '11111111b', 'FF',
                 'Lmm1_0_251_255', 'derived', 'G20,LCI', 'Welcome light 1/3 [FLM2_Sheet]', 'AA');
             INSERT INTO val VALUES(1, 1, 0, 'AA', 1, NULL, 'wert_01 [default]', 'derived', 1);
             INSERT INTO val VALUES(2, 1, 1, 'BB', 0, NULL, 'wert_02 [LCI]', 'derived', 1);",
        )
        .unwrap();

        let h = untrimmed::layout_hash(&[(0, 251, "11111111b")]);
        con.execute("INSERT INTO dg_hash VALUES(1, ?)", [&h])
            .unwrap();

        let mut g = PackGroup::default();
        g.group_name = Some("Lmm1".into());
        g.functions
            .insert((0, 251, "11111111b".into()), "Lmm1_Data".into());
        // Reference only knows code AA, not newer code BB
        g.values
            .insert((0, 251, "11111111b".into(), "AA".into()), "Wert_1".into());

        let mut pack = PackData::default();
        pack.groups.insert(("3003".into(), h), g);
        let mut tidx = HashMap::new();
        tidx.insert("000043AF".to_string(), pack);

        apply_transferred(&mut con, &tidx).unwrap();

        let (name, src, cmt): (String, String, String) = con
            .query_row(
                "SELECT name, name_source, comment FROM func WHERE pk=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(name, "Lmm1_Data (?)");
        assert_eq!(src, "transferred");
        assert!(cmt.starts_with("Welcome light 1/3 [FLM2_Sheet] | "));
        assert!(cmt.contains(TRANSFER_NOTE));

        let v1: String = con
            .query_row("SELECT label FROM val WHERE pk=1", [], |r| r.get(0))
            .unwrap();
        let v2: String = con
            .query_row("SELECT label FROM val WHERE pk=2", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v1, "wert_01 Wert_1 [default]");
        assert_eq!(v2, "wert_02 [LCI]");
    }
}
