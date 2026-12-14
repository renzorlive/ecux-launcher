//! Read-only CLI queries, FA/FP rule prediction, S-record NCD decoding, and vehicle comparisons.
//!
//! Direct 1:1 port of `ocm/defdb.py`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::{bail, Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use rusqlite::{params, Connection, OpenFlags};

use crate::bimmercode;
use crate::rules::{self, FaAttrs, FpMap};

pub use super::crits::load_fp;

/// Open an existing definition DB read-only.
pub fn open_ro(path: &Path) -> Result<Connection> {
    if !path.exists() {
        bail!("DB not found: {} (run build_defdb)", path.display());
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(path, flags)
        .with_context(|| format!("failed to open DB {}", path.display()))
}

/// Extract `colourCode` / `fabricCode` attributes from an E-Sys FA XML.
pub fn load_fa(path: &Path) -> Result<FaAttrs> {
    static COLOUR_RE: OnceLock<Regex> = OnceLock::new();
    static FABRIC_RE: OnceLock<Regex> = OnceLock::new();

    let text = fs::read_to_string(path)
        .with_context(|| format!("failed to read FA {}", path.display()))?;
    let mut out: FaAttrs = HashMap::new();
    if let Some(caps) = COLOUR_RE
        .get_or_init(|| Regex::new(r#"colourCode="([^"]*)""#).unwrap())
        .captures(&text)
    {
        out.insert("colourCode".to_string(), caps[1].to_string());
    }
    if let Some(caps) = FABRIC_RE
        .get_or_init(|| Regex::new(r#"fabricCode="([^"]*)""#).unwrap())
        .captures(&text)
    {
        out.insert("fabricCode".to_string(), caps[1].to_string());
    }
    Ok(out)
}

/// Result of [`predict`]: which `condParam` value the FA/FP would code for a function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prediction {
    pub idx: Option<i64>,
    pub hex: Option<String>,
    pub label: Option<String>,
    pub how: &'static str,
}

/// Predict the value the FA/FP would code: first matching non-default rule, else default, else fixed.
pub fn predict(
    con: &Connection,
    func_pk: i64,
    fp: &FpMap,
    fa: Option<&FaAttrs>,
) -> Result<Prediction> {
    let mut stmt = con.prepare(
        "SELECT v.idx, v.hex, v.is_default, r.raw, v.label \
         FROM val v LEFT JOIN rule r ON r.id=v.rule_id \
         WHERE v.func_pk=? ORDER BY v.idx",
    )?;
    let rows = stmt.query_map([func_pk], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<i64>>(2)?.unwrap_or(0) != 0,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
        ))
    })?;

    let mut default: Option<Prediction> = None;
    let mut fixed: Option<Prediction> = None;

    for row_res in rows {
        let (idx, hx, is_def, raw, label) = row_res?;
        if raw.as_deref() == Some(rules::FIXED) && fixed.is_none() {
            fixed = Some(Prediction {
                idx: Some(idx),
                hex: hx.clone(),
                label: label.clone(),
                how: "fixed",
            });
        }
        if is_def && default.is_none() {
            default = Some(Prediction {
                idx: Some(idx),
                hex: hx.clone(),
                label: label.clone(),
                how: "default",
            });
        }
        if !is_def && rules::eval_rule(raw.as_deref(), fp, fa) == Some(true) {
            return Ok(Prediction {
                idx: Some(idx),
                hex: hx,
                label,
                how: "rule",
            });
        }
    }

    Ok(default.or(fixed).unwrap_or(Prediction {
        idx: None,
        hex: None,
        label: None,
        how: "none",
    }))
}

/// Decode an S-record `.ncd` file into `(cafd_id, version, {group_addr_hex -> bytes})`.
pub fn read_ncd(path: &Path) -> Result<(Option<String>, Option<String>, BTreeMap<String, Vec<u8>>)> {
    let raw = fs::read(path).with_context(|| format!("failed to read NCD {}", path.display()))?;
    let text = String::from_utf8_lossy(&raw);
    let mut groups: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut cid: Option<String> = None;
    let mut ver: Option<String> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if !line.starts_with('S') || line.len() < 4 {
            continue;
        }
        let typ = line.as_bytes()[1];
        let Ok(cnt) = usize::from_str_radix(&line[2..4], 16) else {
            continue;
        };
        let end_idx = 4 + cnt * 2;
        if end_idx > line.len() {
            continue;
        }
        let Ok(body) = hex::decode(&line[4..end_idx]) else {
            continue;
        };
        if typ == b'0' {
            if body.len() >= 3 {
                let hdr = &body[2..body.len() - 1];
                if hdr.len() >= 7 {
                    cid = Some(hex::encode_upper(&hdr[..4]));
                    ver = Some(format!("{:03}_{:03}_{:03}", hdr[4], hdr[5], hdr[6]));
                }
            }
            continue;
        }
        let alen: usize = match typ {
            b'1' => 2,
            b'2' => 3,
            b'3' => 4,
            _ => continue,
        };
        if body.len() <= alen {
            continue;
        }
        let mut addr: u32 = 0;
        for &b in &body[..alen] {
            addr = (addr << 8) | u32::from(b);
        }
        let data = &body[alen..body.len() - 1];
        let g = format!("{:04X}", addr >> 8);
        let off = (addr & 0xFF) as usize;
        let buf = groups.entry(g).or_default();
        if buf.len() < off + data.len() {
            buf.resize(off + data.len(), 0);
        }
        buf[off..off + data.len()].copy_from_slice(data);
    }

    Ok((cid, ver, groups))
}

/// Extract a parameter value as uppercase hex from `buf` at `[start..=end]` with bitmask `mask`.
pub fn extract(buf: Option<&[u8]>, start: usize, end: usize, mask: &str) -> Option<String> {
    bimmercode::extract(buf?, start, end, mask)
}

fn zfill8_upper(s: &str) -> String {
    let u = s.to_ascii_uppercase();
    if u.len() >= 8 {
        u
    } else {
        format!("{u:0>8}")
    }
}

/// Resolve `"latest"` or `None` to the newest CAFD version in `con`.
pub fn resolve_version(con: &Connection, cid: &str, ver: Option<&str>) -> Result<String> {
    if let Some(v) = ver {
        if !v.is_empty() && v != "latest" {
            return Ok(v.to_string());
        }
    }
    let res: rusqlite::Result<String> = con.query_row(
        "SELECT version FROM cafd WHERE cafd_id=? ORDER BY main DESC, sub DESC, patch DESC LIMIT 1",
        [cid],
        |r| r.get(0),
    );
    match res {
        Ok(v) => Ok(v),
        Err(_) => bail!("CAFD {cid} not in DB"),
    }
}

/// Extract `[(ecu_base_variant, cafd_id, version)]` from an SVT XML file.
pub fn svt_cafds(path: &Path) -> Result<Vec<(Option<String>, String, String)>> {
    let raw = fs::read(path).with_context(|| format!("failed to read SVT {}", path.display()))?;
    let mut reader = Reader::from_reader(raw.as_slice());
    let mut out = Vec::new();

    let mut cur_base: Option<String> = None;
    let mut in_pi = false;
    let mut cur_field: Option<&'static str> = None;
    let mut cur_text = String::new();
    let mut pi_class = String::new();
    let mut pi_id = String::new();
    let mut pi_main = String::new();
    let mut pi_sub = String::new();
    let mut pi_patch = String::new();

    loop {
        match reader.read_event()? {
            Event::Start(e) => {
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
                    b"partIdentification" => {
                        in_pi = true;
                        pi_class.clear();
                        pi_id.clear();
                        pi_main.clear();
                        pi_sub.clear();
                        pi_patch.clear();
                    }
                    b"processClass" if in_pi => {
                        cur_field = Some("processClass");
                        cur_text.clear();
                    }
                    b"id" if in_pi => {
                        cur_field = Some("id");
                        cur_text.clear();
                    }
                    b"mainVersion" if in_pi => {
                        cur_field = Some("mainVersion");
                        cur_text.clear();
                    }
                    b"subVersion" if in_pi => {
                        cur_field = Some("subVersion");
                        cur_text.clear();
                    }
                    b"patchVersion" if in_pi => {
                        cur_field = Some("patchVersion");
                        cur_text.clear();
                    }
                    _ => {}
                }
            }
            Event::Text(e) => {
                if cur_field.is_some() {
                    if let Ok(s) = e.unescape() {
                        cur_text.push_str(&s);
                    }
                }
            }
            Event::End(e) => {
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
                    b"mainVersion" if cur_field == Some("mainVersion") => {
                        pi_main = cur_text.clone();
                        cur_field = None;
                    }
                    b"subVersion" if cur_field == Some("subVersion") => {
                        pi_sub = cur_text.clone();
                        cur_field = None;
                    }
                    b"patchVersion" if cur_field == Some("patchVersion") => {
                        pi_patch = cur_text.clone();
                        cur_field = None;
                    }
                    b"partIdentification" if in_pi => {
                        in_pi = false;
                        if pi_class == "CAFD" && !pi_id.is_empty() {
                            let mv: i64 = pi_main.trim().parse().unwrap_or(0);
                            let sv: i64 = pi_sub.trim().parse().unwrap_or(0);
                            let pv: i64 = pi_patch.trim().parse().unwrap_or(0);
                            out.push((
                                cur_base.clone(),
                                pi_id.to_ascii_uppercase(),
                                format!("{mv:03}_{sv:03}_{pv:03}"),
                            ));
                        }
                    }
                    b"ecu" => cur_base = None,
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

fn trim_hex(h: Option<&str>, n: usize) -> String {
    let s = h.unwrap_or("?");
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(n).collect();
        out.push('\u{2026}');
        out
    }
}

/// List CAFD ids, version counts, latest version, and ECU names (`defdb.py ids`).
pub fn cmd_ids(con: &Connection, out: &mut impl FnMut(&str)) -> Result<()> {
    let mut stmt = con.prepare(
        "SELECT cafd_id, count(*), max(printf('%03d_%03d_%03d',main,sub,patch)), max(ecu) \
         FROM cafd GROUP BY cafd_id ORDER BY cafd_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    })?;
    for row_res in rows {
        let (cid, n, latest, ecu) = row_res?;
        out(&format!(
            "{cid}  versions={n:3}  latest={latest}  ecu={}",
            ecu.as_deref().unwrap_or("-")
        ));
    }
    Ok(())
}

/// Show datagroups, functions, and values for a CAFD version (`defdb.py show`).
pub fn cmd_show(
    con: &Connection,
    cafd: &str,
    version: Option<&str>,
    group: Option<&str>,
    show_rules: bool,
    out: &mut impl FnMut(&str),
) -> Result<()> {
    let cid = zfill8_upper(cafd);
    let ver = resolve_version(con, &cid, version)?;
    let mut q = String::from(
        "SELECT address, group_name, start, end, mask, func_name, hint, idx, hex, label, rule \
         FROM v_values WHERE cafd_id=? AND version=?",
    );
    let group_up = group.map(|g| g.to_ascii_uppercase());
    if group_up.is_some() {
        q.push_str(" AND address=?");
    }
    q.push_str(" ORDER BY func_pk, idx");

    let mut stmt = con.prepare(&q)?;
    let mut sql_params: Vec<&dyn rusqlite::ToSql> = vec![&cid, &ver];
    if let Some(ref g) = group_up {
        sql_params.push(g);
    }

    let mut last_g: Option<String> = None;
    let mut last_f: Option<(String, i64, i64, String, String)> = None;

    let rows = stmt.query_map(sql_params.as_slice(), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, Option<String>>(4)?.unwrap_or_default(),
            r.get::<_, Option<String>>(5)?.unwrap_or_default(),
            r.get::<_, Option<String>>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, Option<String>>(8)?.unwrap_or_default(),
            r.get::<_, Option<String>>(9)?.unwrap_or_default(),
            r.get::<_, Option<String>>(10)?,
        ))
    })?;

    for row_res in rows {
        let (addr, gname, st, en, mask, fname, hint, _idx, hx, label, rule) = row_res?;
        if last_g.as_deref() != Some(addr.as_str()) {
            out(&format!("\n[{addr}] {}", gname.as_deref().unwrap_or("")));
            last_g = Some(addr.clone());
        }
        let key = (addr.clone(), st, en, mask.clone(), fname.clone());
        if last_f.as_ref() != Some(&key) {
            let range_s = if en != st {
                format!("{st}-{en}")
            } else {
                format!("{st}")
            };
            let hint_s = hint
                .as_deref()
                .filter(|h| !h.is_empty())
                .map(|h| format!("<- {h}"))
                .unwrap_or_default();
            out(&format!(
                "  {fname:<28} byte {range_s} mask {mask}  {hint_s}"
            ));
            last_f = Some(key);
        }
        if show_rules {
            out(&format!(
                "      {hx:<10} {label}  :: {}",
                rule.as_deref().unwrap_or("None")
            ));
        } else {
            out(&format!("      {hx:<10} {label}"));
        }
    }
    Ok(())
}

/// Search `v_values` by text across rule, label, func_name, hint, or group_name (`defdb.py search`).
pub fn cmd_search(
    con: &Connection,
    text: &str,
    cafd: Option<&str>,
    version: Option<&str>,
    limit: usize,
    out: &mut impl FnMut(&str),
) -> Result<()> {
    let like = format!("%{text}%");
    let mut q = String::from(
        "SELECT cafd_id, version, ecu, address, func_name, hint, hex, label, rule FROM v_values \
         WHERE (rule LIKE ? OR label LIKE ? OR func_name LIKE ? OR hint LIKE ? OR group_name LIKE ?)",
    );
    let mut args_owned: Vec<String> = vec![
        like.clone(),
        like.clone(),
        like.clone(),
        like.clone(),
        like,
    ];

    if let Some(c) = cafd {
        let cid = zfill8_upper(c);
        q.push_str(" AND cafd_id=?");
        args_owned.push(cid.clone());
        if let Some(v) = version {
            let resolved = resolve_version(con, &cid, Some(v))?;
            q.push_str(" AND version=?");
            args_owned.push(resolved);
        }
    } else {
        q.push_str(
            " AND (cafd_id, version) IN (SELECT cafd_id, max(printf('%03d_%03d_%03d',main,sub,patch)) \
             FROM cafd GROUP BY cafd_id)",
        );
    }
    q.push_str(" LIMIT ?");

    let limit_i = limit as i64;
    let mut sql_params: Vec<&dyn rusqlite::ToSql> =
        args_owned.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
    sql_params.push(&limit_i);

    let mut stmt = con.prepare(&q)?;
    let rows = stmt.query_map(sql_params.as_slice(), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?.unwrap_or_default(),
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?.unwrap_or_default(),
            r.get::<_, Option<String>>(7)?.unwrap_or_default(),
            r.get::<_, Option<String>>(8)?,
        ))
    })?;
    for row_res in rows {
        let (cid, ver, ecu, _addr, fname, _hint, hx, label, rule) = row_res?;
        out(&format!(
            "{cid}_{ver} {:<10} {fname:<26} {hx:<8} {label}  :: {}",
            ecu.as_deref().unwrap_or(""),
            rule.as_deref().unwrap_or("None")
        ));
    }
    Ok(())
}

/// Evaluate what the vehicle FA/FP would code for a CAFD version (`defdb.py eval`).
pub fn cmd_eval(
    con: &Connection,
    fp_path: &Path,
    fa_path: Option<&Path>,
    cafd: &str,
    version: Option<&str>,
    out: &mut impl FnMut(&str),
) -> Result<()> {
    let fp = load_fp(fp_path)?;
    let fa = match fa_path {
        Some(p) => Some(load_fa(p)?),
        None => None,
    };
    let cid = zfill8_upper(cafd);
    let ver = resolve_version(con, &cid, version)?;

    let mut stmt = con.prepare(
        "SELECT f.pk, f.address, f.name, f.start, f.end, f.mask \
         FROM func f JOIN cafd c ON c.pk=f.cafd_pk \
         WHERE c.cafd_id=? AND c.version=? ORDER BY f.pk",
    )?;
    let funcs: Vec<(i64, String, String)> = stmt
        .query_map(params![cid, ver], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    for (fpk, addr, name) in funcs {
        let p = predict(con, fpk, &fp, fa.as_ref())?;
        out(&format!(
            "{addr} {name:<28} -> {:<10} {} ({})",
            p.hex.as_deref().unwrap_or("?"),
            p.label.as_deref().unwrap_or(""),
            p.how
        ));
    }
    Ok(())
}

/// Decode an NCD and optionally diff every function against what the vehicle FA/FP would code
/// (`defdb.py diff-ncd`).
pub fn cmd_diff_ncd(
    con: &Connection,
    ncd_path: &Path,
    fp_path: Option<&Path>,
    fa_path: Option<&Path>,
    cafd_override: Option<&str>,
    version_override: Option<&str>,
    out: &mut impl FnMut(&str),
) -> Result<()> {
    let (ncd_cid, ncd_ver, groups) = read_ncd(ncd_path)?;
    let cid = zfill8_upper(cafd_override.or(ncd_cid.as_deref()).unwrap_or(""));
    let ver = version_override
        .map(ToString::to_string)
        .or(ncd_ver)
        .unwrap_or_default();

    let fp = match fp_path {
        Some(p) => Some(load_fp(p)?),
        None => None,
    };
    let fa = match fa_path {
        Some(p) => Some(load_fa(p)?),
        None => None,
    };

    let funcs: Vec<(i64, String, String, i64, i64, String)> = {
        let mut stmt = con.prepare(
            "SELECT f.pk, f.address, f.name, f.start, f.end, f.mask \
             FROM func f JOIN cafd c ON c.pk=f.cafd_pk \
             WHERE c.cafd_id=? AND c.version=? ORDER BY f.pk",
        )?;
        let res = stmt
            .query_map(params![cid, ver], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        res
    };
    if funcs.is_empty() {
        bail!("CAFD {cid}_{ver} not in DB");
    }

    let mut lab_stmt =
        con.prepare("SELECT label FROM val WHERE func_pk=? AND hex=? ORDER BY idx LIMIT 1")?;

    let (mut n, mut same, mut unknown) = (0usize, 0usize, 0usize);
    for (fpk, addr, name, st, en, mask) in funcs {
        let actual = extract(
            groups.get(&addr).map(Vec::as_slice),
            st.max(0) as usize,
            en.max(0) as usize,
            &mask,
        );
        let lab: Option<String> = actual.as_deref().and_then(|hx| {
            lab_stmt
                .query_row(params![fpk, hx], |r| r.get::<_, String>(0))
                .ok()
        });
        let Some(ref fp_map) = fp else {
            out(&format!(
                "{addr} {name:<28} = {:<10} {}",
                actual.as_deref().unwrap_or("?"),
                lab.as_deref().unwrap_or("(custom value)")
            ));
            continue;
        };
        let p = predict(con, fpk, fp_map, fa.as_ref())?;
        n += 1;
        let (Some(ref hx), Some(ref act)) = (p.hex, actual) else {
            unknown += 1;
            continue;
        };
        if hx == act {
            same += 1;
        } else {
            out(&format!(
                "DIFF {addr} {name:<28} coded={act:<8} {}   FA-would-code={hx} {} ({})",
                lab.as_deref().unwrap_or("(custom)"),
                p.label.as_deref().unwrap_or(""),
                p.how
            ));
        }
    }

    if fp.is_some() {
        out(&format!(
            "\n{cid}_{ver}: {same}/{n} functions match FA coding, {} differ, {unknown} n/a",
            n - same - unknown
        ));
    }
    Ok(())
}

/// Compare factory coding of vehicle A vs vehicle B (`defdb.py compare`).
#[allow(clippy::too_many_arguments)]
pub fn svt_compare(
    con: &Connection,
    fp_a_path: &Path,
    fp_b_path: &Path,
    fa_a_path: Option<&Path>,
    fa_b_path: Option<&Path>,
    svt_path: Option<&Path>,
    cafd_csv: Option<&str>,
    out: &mut impl FnMut(&str),
) -> Result<usize> {
    let fa = load_fp(fp_a_path)?;
    let fb = load_fp(fp_b_path)?;
    let faa = match fa_a_path {
        Some(p) => Some(load_fa(p)?),
        None => None,
    };
    let fab = match fa_b_path {
        Some(p) => Some(load_fa(p)?),
        None => None,
    };

    let mut targets: Vec<(Option<String>, String, Option<String>)> = Vec::new();
    if let Some(svt) = svt_path {
        for (ecu, cid, ver) in svt_cafds(svt)? {
            targets.push((ecu, cid, Some(ver)));
        }
    }
    if let Some(csv) = cafd_csv {
        let ids: HashSet<String> = csv
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(zfill8_upper)
            .collect();
        let filtered: Vec<_> = targets
            .iter()
            .filter(|t| ids.contains(&t.1))
            .cloned()
            .collect();
        if filtered.is_empty() {
            let mut sorted_ids: Vec<String> = ids.into_iter().collect();
            sorted_ids.sort();
            targets = sorted_ids.into_iter().map(|i| (None, i, None)).collect();
        } else {
            targets = filtered;
        }
    }
    if targets.is_empty() {
        bail!("give --svt and/or --cafd");
    }

    let mut total = 0usize;
    let mut rule_stmt = con.prepare(
        "SELECT r.readable FROM val v JOIN func f ON f.pk=v.func_pk JOIN cafd c ON c.pk=f.cafd_pk \
         LEFT JOIN rule r ON r.id=v.rule_id \
         WHERE c.cafd_id=? AND c.version=? AND f.name=? AND v.idx=?",
    )?;

    for (ecu, cid, ver_opt) in targets {
        let have = if let Some(ref ver) = ver_opt {
            con.query_row(
                "SELECT 1 FROM cafd WHERE cafd_id=? AND version=?",
                params![cid, ver],
                |_| Ok(true),
            )
            .unwrap_or(false)
        } else {
            false
        };
        let v = if have {
            ver_opt.clone()
        } else if con
            .query_row("SELECT 1 FROM cafd WHERE cafd_id=?", [&cid], |_| Ok(true))
            .unwrap_or(false)
        {
            Some(resolve_version(con, &cid, None)?)
        } else {
            None
        };
        let Some(v) = v else {
            continue;
        };

        let funcs: Vec<(i64, String, String, Option<String>)> = {
            let mut stmt = con.prepare(
                "SELECT f.pk, f.address, f.name, f.hint FROM func f JOIN cafd c ON c.pk=f.cafd_pk \
                 WHERE c.cafd_id=? AND c.version=? ORDER BY f.pk",
            )?;
            let res = stmt
                .query_map(params![cid, v], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(3)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            res
        };

        let mut rows = Vec::new();
        for (fpk, addr, name, hint) in funcs {
            let pa = predict(con, fpk, &fa, faa.as_ref())?;
            let pb = predict(con, fpk, &fb, fab.as_ref())?;
            if pa.hex != pb.hex {
                rows.push((addr, name, hint, pa, pb));
            }
        }
        if !rows.is_empty() {
            let note = if have || ver_opt.is_none() {
                String::new()
            } else {
                format!(
                    " (SVT version {} not in DB, using latest)",
                    ver_opt.as_deref().unwrap_or("")
                )
            };
            out(&format!(
                "\n== {} CAFD_{cid}_{v}{note}: {} functions differ",
                ecu.as_deref().unwrap_or(""),
                rows.len()
            ));
            for (_addr, name, _hint, pa, pb) in &rows {
                let mut fmt_side = |p: &Prediction| -> String {
                    let r: Option<String> = p.idx.and_then(|idx| {
                        rule_stmt
                            .query_row(params![cid, v, name, idx], |row| {
                                row.get::<_, Option<String>>(0)
                            })
                            .ok()
                            .flatten()
                    });
                    let tag = match p.idx {
                        Some(i) => format!("wert_{:02}", i + 1),
                        None => "?".to_string(),
                    };
                    let rule_str = r.as_deref().filter(|s| !s.is_empty()).unwrap_or("default");
                    format!("{tag} ({}) :: {rule_str}", p.how)
                };
                out(&format!(
                    "  {name:<24} A={} {}\n  {:<24} B={} {}",
                    trim_hex(pa.hex.as_deref(), 16),
                    fmt_side(pa),
                    "",
                    trim_hex(pb.hex.as_deref(), 16),
                    fmt_side(pb)
                ));
            }
            total += rows.len();
        }
    }

    out(&format!(
        "\n{total} functions differ between A ({}) and B ({})",
        fp_a_path.display(),
        fp_b_path.display()
    ));
    Ok(total)
}
