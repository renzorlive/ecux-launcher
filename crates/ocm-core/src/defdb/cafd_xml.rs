//! Decrypted psdzdata CAFD `.xml.gz` discovery, XML parsing, and SQLite ingestion.
//!
//! Direct 1:1 port of `cache_files`, `mask_to_hex`, `parse_cafd`, and `ingest` from
//! `ocm/build_defdb.py`.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use regex::Regex;
use rusqlite::{params, Connection};

use crate::rules;

/// One parsed `<condParam>` value entry: `(idx, hex, is_default, raw_rule)`.
pub type ParsedValue = (i64, String, bool, Option<String>);

/// One parsed `<function>` inside a `<datagroup>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFunction {
    pub idx: i64,
    pub start: i64,
    pub end: i64,
    pub size: String,
    pub mask: String,
    pub mask_hex: String,
    pub vals: Vec<ParsedValue>,
    pub default_hex: Option<String>,
}

/// One parsed `<datagroup>` inside `<data>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDatagroup {
    pub address: String,
    pub dg_class: Option<String>,
    pub units: Option<String>,
    pub active_raw: Option<String>,
    pub funcs: Vec<ParsedFunction>,
}

fn file_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)cafd_([0-9A-F]{8})_(\d{3})_(\d{3})_(\d{3})\.xml\.gz$").unwrap()
    })
}

/// Convert a binary mask string (e.g. `"00001111b"`) into uppercase zero-padded hex (`"0F"`),
/// leaving non-binary masks unchanged. Exact port of `build_defdb.mask_to_hex`.
pub fn mask_to_hex(mask: &str) -> String {
    let m = mask.trim();
    if let Some(bits) = m.strip_suffix('b') {
        if !bits.is_empty() && bits.bytes().all(|b| b == b'0' || b == b'1') {
            let width = (bits.len() + 3) / 4;
            if let Ok(val) = u128::from_str_radix(bits, 2) {
                return format!("{val:0width$X}");
            }
            // Fallback for >128-bit masks: process 4 bits at a time from the MSB side.
            let pad = width * 4 - bits.len();
            let mut padded = String::with_capacity(width * 4);
            for _ in 0..pad {
                padded.push('0');
            }
            padded.push_str(bits);
            let mut hex_out = String::with_capacity(width);
            for chunk in padded.as_bytes().chunks(4) {
                let mut nibble = 0u8;
                for &b in chunk {
                    nibble = (nibble << 1) | (b - b'0');
                }
                hex_out.push(char::from(if nibble < 10 {
                    b'0' + nibble
                } else {
                    b'A' + (nibble - 10)
                }));
            }
            return hex_out;
        }
    }
    m.to_string()
}

/// Return `(cafd_id, main, sub, patch, path)` of every decrypted CAFD `.xml.gz` in `folder`,
/// sorted by `(cafd_id, main, sub, patch, path)`.
pub fn cache_files(folder: &Path) -> Vec<(String, i64, i64, i64, PathBuf)> {
    let Ok(rd) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let re = file_re();
    let mut files = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !fname.to_ascii_lowercase().starts_with("cafd_") {
            continue;
        }
        if let Some(caps) = re.captures(fname) {
            let cid = caps[1].to_ascii_uppercase();
            let mv = caps[2].parse::<i64>().unwrap_or(0);
            let sv = caps[3].parse::<i64>().unwrap_or(0);
            let pv = caps[4].parse::<i64>().unwrap_or(0);
            files.push((cid, mv, sv, pv, path));
        }
    }
    files.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
            .then_with(|| a.4.to_string_lossy().cmp(&b.4.to_string_lossy()))
    });
    files
}

/// Unescape common XML / HTML character references (matching Python's `html.unescape` on XPath rules).
pub fn html_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(rel_semi) = bytes[i + 1..].iter().position(|&b| b == b';') {
                let end = i + 1 + rel_semi;
                let ent = &s[i + 1..end];
                let decoded = match ent {
                    "lt" | "LT" => Some('<'),
                    "gt" | "GT" => Some('>'),
                    "amp" | "AMP" => Some('&'),
                    "quot" | "QUOT" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some('\u{00A0}'),
                    _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                        u32::from_str_radix(&ent[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    _ if ent.starts_with('#') => {
                        ent[1..].parse::<u32>().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn get_attr(e: &BytesStart<'_>, reader: &Reader<&[u8]>, wanted: &str) -> Option<String> {
    for attr_res in e.attributes() {
        if let Ok(attr) = attr_res {
            let key = attr.key.local_name();
            if key.as_ref() == wanted.as_bytes() {
                if let Ok(v) = attr.decode_and_unescape_value(reader.decoder()) {
                    return Some(v.into_owned());
                }
            }
        }
    }
    None
}

/// Parse a decrypted CAFD `.xml.gz` for `series` (handles both namespaced
/// `http://bmw.com/2005/psdz.data.caf` and non-namespaced elements via local-name matching).
pub fn parse_cafd(path: &Path, series: &str) -> Result<Vec<ParsedDatagroup>> {
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let mut decoder = GzDecoder::new(BufReader::new(file));
    let mut xml_bytes = Vec::new();
    decoder
        .read_to_end(&mut xml_bytes)
        .with_context(|| format!("failed to decompress {}", path.display()))?;
    parse_cafd_bytes(&xml_bytes, series)
        .with_context(|| format!("failed to parse XML in {}", path.display()))
}

/// Parse a decrypted CAFD XML byte slice for `series`.
pub fn parse_cafd_bytes(xml_bytes: &[u8], series: &str) -> Result<Vec<ParsedDatagroup>> {
    let mut reader = Reader::from_reader(xml_bytes);
    reader.config_mut().check_end_names = true;

    let mut out: Vec<ParsedDatagroup> = Vec::new();

    // Depth tracking:
    // depth 1 = root (<caf>)
    // depth 2 = <data> (we only process the first <data> child of root, matching root.find("c:data"))
    let mut depth: usize = 0;
    let mut in_data = false;
    let mut saw_data = false;

    // Active datagroup state (depth 3)
    let mut cur_dg: Option<ParsedDatagroup> = None;
    let mut in_act = false;
    let mut act_has_bool = false;
    let mut act_matched = false;
    let mut act_capturing = false;
    let mut act_text = String::new();

    // Active function state (depth 4)
    struct FuncBuilder {
        idx: i64,
        start: Option<i64>,
        end: Option<i64>,
        size: String,
        mask: String,
        vals: Vec<ParsedValue>,
    }
    let mut cur_fn: Option<FuncBuilder> = None;
    let mut in_storage_info = false;
    let mut si_field: Option<&'static str> = None;
    let mut si_text = String::new();

    // Active condParam state (depth 5)
    struct CondParamBuilder {
        idx: i64,
        unit_vals: Vec<(i64, String)>,
        has_bool: bool,
        matched: bool,
        raw: Option<String>,
        is_default: bool,
    }
    let mut cur_cp: Option<CondParamBuilder> = None;
    let mut in_values = false;
    let mut capturing_unit_val = false;
    let mut cur_uv_pos: i64 = 0;
    let mut cur_uv_text = String::new();

    let mut capturing_cp_bool = false;
    let mut cur_cp_bool_is_def = false;
    let mut cur_cp_bool_text = String::new();

    let finish_fn = |fb: FuncBuilder| -> ParsedFunction {
        let start = fb.start.unwrap_or(0);
        let end = fb.end.unwrap_or(start);
        let mask = fb.mask.trim().to_string();
        let mask_hex = mask_to_hex(&mask);
        let default_hex = fb
            .vals
            .iter()
            .find(|(_, _, is_def, _)| *is_def)
            .map(|(_, hx, _, _)| hx.clone());
        ParsedFunction {
            idx: fb.idx,
            start,
            end,
            size: fb.size,
            mask,
            mask_hex,
            vals: fb.vals,
            default_hex,
        }
    };

    let finish_cp = |mut cp: CondParamBuilder| -> ParsedValue {
        cp.unit_vals.sort_by_key(|(pos, _)| *pos);
        let hx: String = cp.unit_vals.into_iter().map(|(_, t)| t).collect();
        let (raw, is_def) = if !cp.has_bool {
            (Some(rules::FIXED.to_string()), false)
        } else if cp.matched {
            (cp.raw, cp.is_default)
        } else {
            (None, false)
        };
        (cp.idx, hx, is_def, raw)
    };

    loop {
        match reader.read_event()? {
            Event::Start(e) => {
                depth += 1;
                let tag_bytes = e.local_name();
                let tag = tag_bytes.as_ref();

                if depth == 2 && !saw_data && tag == b"data" {
                    in_data = true;
                    saw_data = true;
                } else if in_data {
                    if depth == 3 && tag == b"datagroup" {
                        let address = get_attr(&e, &reader, "address")
                            .unwrap_or_default()
                            .to_ascii_uppercase();
                        let dg_class = get_attr(&e, &reader, "datagroupClass");
                        let units = get_attr(&e, &reader, "units");
                        cur_dg = Some(ParsedDatagroup {
                            address,
                            dg_class,
                            units,
                            active_raw: None,
                            funcs: Vec::new(),
                        });
                    } else if depth == 4 && cur_dg.is_some() {
                        if tag == b"activatingCondition" {
                            in_act = true;
                            act_has_bool = false;
                            act_matched = false;
                        } else if tag == b"function" {
                            let idx = cur_dg.as_ref().unwrap().funcs.len() as i64;
                            cur_fn = Some(FuncBuilder {
                                idx,
                                start: None,
                                end: None,
                                size: String::new(),
                                mask: String::new(),
                                vals: Vec::new(),
                            });
                        }
                    } else if depth == 5 {
                        if in_act && tag == b"boolExpression" {
                            act_has_bool = true;
                            if !act_matched
                                && get_attr(&e, &reader, "mainSeries").as_deref() == Some(series)
                            {
                                act_capturing = true;
                                act_text.clear();
                            }
                        } else if let Some(fb) = cur_fn.as_mut() {
                            if tag == b"storageInfo" {
                                in_storage_info = true;
                            } else if tag == b"condParam" {
                                let vi = fb.vals.len() as i64;
                                cur_cp = Some(CondParamBuilder {
                                    idx: vi,
                                    unit_vals: Vec::new(),
                                    has_bool: false,
                                    matched: false,
                                    raw: None,
                                    is_default: false,
                                });
                            }
                        }
                    } else if depth == 6 {
                        if in_storage_info {
                            si_field = match tag {
                                b"start" => Some("start"),
                                b"end" => Some("end"),
                                b"size" => Some("size"),
                                b"mask" => Some("mask"),
                                _ => None,
                            };
                            if si_field.is_some() {
                                si_text.clear();
                            }
                        } else if let Some(cp) = cur_cp.as_mut() {
                            if tag == b"values" {
                                in_values = true;
                            } else if tag == b"bool" {
                                cp.has_bool = true;
                                if !cp.matched
                                    && get_attr(&e, &reader, "mainSeries").as_deref()
                                        == Some(series)
                                {
                                    capturing_cp_bool = true;
                                    cur_cp_bool_is_def = get_attr(&e, &reader, "isDefault")
                                        .as_deref()
                                        == Some("true");
                                    cur_cp_bool_text.clear();
                                }
                            }
                        }
                    } else if depth == 7 && in_values && tag == b"unitVal" {
                        cur_uv_pos = get_attr(&e, &reader, "position")
                            .and_then(|s| s.parse::<i64>().ok())
                            .unwrap_or(0);
                        cur_uv_text.clear();
                        capturing_unit_val = true;
                    }
                }
            }
            Event::Empty(e) => {
                let elem_depth = depth + 1;
                let tag_bytes = e.local_name();
                let tag = tag_bytes.as_ref();

                if elem_depth == 2 && !saw_data && tag == b"data" {
                    saw_data = true;
                } else if in_data {
                    if elem_depth == 3 && tag == b"datagroup" {
                        let address = get_attr(&e, &reader, "address")
                            .unwrap_or_default()
                            .to_ascii_uppercase();
                        let dg_class = get_attr(&e, &reader, "datagroupClass");
                        let units = get_attr(&e, &reader, "units");
                        out.push(ParsedDatagroup {
                            address,
                            dg_class,
                            units,
                            active_raw: None,
                            funcs: Vec::new(),
                        });
                    } else if elem_depth == 4 && cur_dg.is_some() {
                        if tag == b"activatingCondition" {
                            // Empty activatingCondition -> no boolExpression -> FIXED -> "true()"
                            if let Some(dg) = cur_dg.as_mut() {
                                if dg.active_raw.is_none() {
                                    dg.active_raw = Some("true()".to_string());
                                }
                            }
                        } else if tag == b"function" {
                            let idx = cur_dg.as_ref().unwrap().funcs.len() as i64;
                            cur_dg.as_mut().unwrap().funcs.push(finish_fn(FuncBuilder {
                                idx,
                                start: None,
                                end: None,
                                size: String::new(),
                                mask: String::new(),
                                vals: Vec::new(),
                            }));
                        }
                    } else if elem_depth == 5 {
                        if in_act && tag == b"boolExpression" {
                            act_has_bool = true;
                            if !act_matched
                                && get_attr(&e, &reader, "mainSeries").as_deref() == Some(series)
                            {
                                act_matched = true;
                                if let Some(dg) = cur_dg.as_mut() {
                                    dg.active_raw = Some(String::new());
                                }
                            }
                        } else if let Some(fb) = cur_fn.as_mut() {
                            if tag == b"condParam" {
                                let vi = fb.vals.len() as i64;
                                fb.vals.push((vi, String::new(), false, Some(rules::FIXED.to_string())));
                            }
                        }
                    } else if elem_depth == 6 {
                        if let Some(cp) = cur_cp.as_mut() {
                            if tag == b"bool" {
                                cp.has_bool = true;
                                if !cp.matched
                                    && get_attr(&e, &reader, "mainSeries").as_deref()
                                        == Some(series)
                                {
                                    cp.matched = true;
                                    cp.raw = Some(String::new());
                                    cp.is_default = get_attr(&e, &reader, "isDefault")
                                        .as_deref()
                                        == Some("true");
                                }
                            }
                        }
                    } else if elem_depth == 7 && in_values && tag == b"unitVal" {
                        let pos = get_attr(&e, &reader, "position")
                            .and_then(|s| s.parse::<i64>().ok())
                            .unwrap_or(0);
                        if let Some(cp) = cur_cp.as_mut() {
                            cp.unit_vals.push((pos, String::new()));
                        }
                    }
                }
            }
            Event::Text(e) => {
                if act_capturing || si_field.is_some() || capturing_cp_bool || capturing_unit_val {
                    let s = e.unescape()?;
                    if act_capturing {
                        act_text.push_str(&s);
                    } else if si_field.is_some() {
                        si_text.push_str(&s);
                    } else if capturing_cp_bool {
                        cur_cp_bool_text.push_str(&s);
                    } else if capturing_unit_val {
                        cur_uv_text.push_str(&s);
                    }
                }
            }
            Event::CData(e) => {
                if act_capturing || si_field.is_some() || capturing_cp_bool || capturing_unit_val {
                    let s = String::from_utf8_lossy(e.as_ref());
                    if act_capturing {
                        act_text.push_str(&s);
                    } else if si_field.is_some() {
                        si_text.push_str(&s);
                    } else if capturing_cp_bool {
                        cur_cp_bool_text.push_str(&s);
                    } else if capturing_unit_val {
                        cur_uv_text.push_str(&s);
                    }
                }
            }
            Event::End(_) => {
                if in_data {
                    if depth == 7 && capturing_unit_val {
                        if let Some(cp) = cur_cp.as_mut() {
                            cp.unit_vals
                                .push((cur_uv_pos, cur_uv_text.trim().to_ascii_uppercase()));
                        }
                        capturing_unit_val = false;
                        cur_uv_text.clear();
                    } else if depth == 6 {
                        if let Some(field) = si_field.take() {
                            if let Some(fb) = cur_fn.as_mut() {
                                match field {
                                    "start" => {
                                        if let Ok(v) = si_text.trim().parse::<i64>() {
                                            fb.start = Some(v);
                                        }
                                    }
                                    "end" => {
                                        if let Ok(v) = si_text.trim().parse::<i64>() {
                                            fb.end = Some(v);
                                        }
                                    }
                                    "size" => fb.size = si_text.clone(),
                                    "mask" => fb.mask = si_text.clone(),
                                    _ => {}
                                }
                            }
                            si_text.clear();
                        } else if in_values {
                            in_values = false;
                        } else if capturing_cp_bool {
                            if let Some(cp) = cur_cp.as_mut() {
                                cp.matched = true;
                                cp.raw =
                                    Some(html_unescape(&cur_cp_bool_text).trim().to_string());
                                cp.is_default = cur_cp_bool_is_def;
                            }
                            capturing_cp_bool = false;
                            cur_cp_bool_text.clear();
                        }
                    } else if depth == 5 {
                        if act_capturing {
                            act_matched = true;
                            if let Some(dg) = cur_dg.as_mut() {
                                dg.active_raw =
                                    Some(html_unescape(&act_text).trim().to_string());
                            }
                            act_capturing = false;
                            act_text.clear();
                        } else if in_storage_info {
                            in_storage_info = false;
                        } else if let Some(cp) = cur_cp.take() {
                            if let Some(fb) = cur_fn.as_mut() {
                                fb.vals.push(finish_cp(cp));
                            }
                        }
                    } else if depth == 4 {
                        if in_act {
                            if !act_has_bool {
                                if let Some(dg) = cur_dg.as_mut() {
                                    dg.active_raw = Some("true()".to_string());
                                }
                            }
                            in_act = false;
                        } else if let Some(fb) = cur_fn.take() {
                            if let Some(dg) = cur_dg.as_mut() {
                                dg.funcs.push(finish_fn(fb));
                            }
                        }
                    } else if depth == 3 {
                        if let Some(dg) = cur_dg.take() {
                            out.push(dg);
                        }
                    } else if depth == 2 {
                        in_data = false;
                    }
                }
                depth = depth.saturating_sub(1);
            }
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(out)
}

/// Insert parsed CAFDs (`cache_files` rows) into a DB created with `schema::SCHEMA`.
/// Interns distinct rules in `rule`, commits every 200 files, and skips parse errors with a warning.
pub fn ingest(
    con: &mut Connection,
    files: &[(String, i64, i64, i64, PathBuf)],
    series: &str,
    progress: bool,
    out: &mut impl FnMut(&str),
) -> Result<()> {
    let mut rule_ids: HashMap<String, i64> = {
        let mut stmt = con.prepare("SELECT raw, id FROM rule")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut m = HashMap::new();
        for row in rows {
            let (raw, id) = row?;
            m.insert(raw, id);
        }
        m
    };

    let mut idx = 0usize;
    while idx < files.len() {
        let chunk_end = (idx + 200).min(files.len());
        let tx = con.transaction()?;
        {
            let mut stmt_rule = tx.prepare_cached("INSERT INTO rule(id, raw) VALUES(?,?)")?;
            let mut stmt_cafd = tx.prepare_cached(
                "INSERT INTO cafd(cafd_id,main,sub,patch,version,series,ecu,src) VALUES(?,?,?,?,?,?,?,?)",
            )?;
            let mut stmt_dg = tx.prepare_cached(
                "INSERT INTO datagroup(cafd_pk,address,dg_class,units,active_rule) VALUES(?,?,?,?,?)",
            )?;
            let mut stmt_fn = tx.prepare_cached(
                "INSERT INTO func(cafd_pk,dg_pk,address,idx,start,end,size,mask,mask_hex,default_hex) VALUES(?,?,?,?,?,?,?,?,?,?)",
            )?;
            let mut stmt_val = tx.prepare_cached(
                "INSERT INTO val(func_pk,idx,hex,is_default,rule_id) VALUES(?,?,?,?,?)",
            )?;

            let mut intern_rule = |raw: Option<&str>| -> Result<Option<i64>> {
                let Some(r) = raw else {
                    return Ok(None);
                };
                if let Some(&id) = rule_ids.get(r) {
                    return Ok(Some(id));
                }
                let id = (rule_ids.len() + 1) as i64;
                stmt_rule.execute(params![id, r])?;
                rule_ids.insert(r.to_string(), id);
                Ok(Some(id))
            };

            for (cid, mv, sv, pv, path) in &files[idx..chunk_end] {
                let ver = format!("{mv:03}_{sv:03}_{pv:03}");
                let src_name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                stmt_cafd.execute(params![
                    cid,
                    mv,
                    sv,
                    pv,
                    ver,
                    series,
                    Option::<&str>::None,
                    src_name
                ])?;
                let cpk = tx.last_insert_rowid();

                let dgs = match parse_cafd(path, series) {
                    Ok(d) => d,
                    Err(e) => {
                        eprintln!("  parse error {}: {e}", path.display());
                        continue;
                    }
                };

                for dg in dgs {
                    let act_rid = intern_rule(dg.active_raw.as_deref())?;
                    stmt_dg.execute(params![
                        cpk,
                        dg.address,
                        dg.dg_class,
                        dg.units,
                        act_rid
                    ])?;
                    let dpk = tx.last_insert_rowid();

                    for f in dg.funcs {
                        stmt_fn.execute(params![
                            cpk,
                            dpk,
                            dg.address,
                            f.idx,
                            f.start,
                            f.end,
                            f.size,
                            f.mask,
                            f.mask_hex,
                            f.default_hex
                        ])?;
                        let fpk = tx.last_insert_rowid();

                        for (vi, hx, is_def, raw) in f.vals {
                            let v_rid = intern_rule(raw.as_deref())?;
                            stmt_val.execute(params![fpk, vi, hx, i64::from(is_def), v_rid])?;
                        }
                    }
                }
            }
        }
        tx.commit()?;
        if progress && chunk_end % 200 == 0 {
            out(&format!("  {chunk_end}/{}", files.len()));
        }
        idx = chunk_end;
    }

    Ok(())
}
