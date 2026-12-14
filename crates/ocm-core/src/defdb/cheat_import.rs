//! FDL cheat-sheet XML importer (`ocm/cheat_import.py`).
//!
//! Collects BMW function names, description-only comments, and value names from contributed
//! and local `<FDL>` cheat-sheet XMLs, validating every entry against the CAFD definition DB.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use regex::Regex;
use rusqlite::Connection;

use crate::config::Paths;

/// One row exported to `workspace\names_cheats.tsv` (8 columns).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CheatRow {
    pub cafd_id: String,
    pub address: String,
    pub start: i64,
    pub end: i64,
    pub mask: String,
    pub value_hex: String,
    pub name: String,
    pub comment: String,
}

/// Per-sheet import counters: `[entries, matched, named, mismatched]`.
pub type SheetStats = BTreeMap<String, [usize; 4]>;

fn hex_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9A-Fa-f]+$").unwrap())
}

fn caps_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*([A-Z][A-Z0-9_]{2,})\b").unwrap())
}

fn camel_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*([A-Za-z]+[a-z][A-Z][A-Za-z0-9_]*)\s*(?:$|\(|-\s)").unwrap()
    })
}

fn val_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\((?:value|wert)\s*:\s*([^)]+)\)").unwrap())
}

fn def_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\(default\s*:\s*([^)]+)\)").unwrap())
}

const NOT_NAMES: &[&str] = &[
    "default", "value", "this", "level", "left", "right", "note", "only", "enable", "disable",
];

/// Normalise a mask for cheat-sheet XMLs (`FF` -> `11111111b`, `[01]+b` -> lowercase).
pub fn norm_mask(m: &str) -> String {
    let s = m.trim();
    if s.len() >= 2
        && (s.ends_with('b') || s.ends_with('B'))
        && s[..s.len() - 1].bytes().all(|b| b == b'0' || b == b'1')
    {
        return s.to_ascii_lowercase();
    }
    if (1..=2).contains(&s.len()) && hex_re().is_match(s) {
        if let Ok(v) = u8::from_str_radix(s, 16) {
            return format!("{v:08b}b");
        }
    }
    s.to_string()
}

/// Contributed `<FDL>` cheat-sheet XMLs under `definitions/` first, then sorted `*.xml`
/// directly inside `src_override` (or `paths.cfg.cheat_sheets_dir`).
pub fn sheet_files(paths: &Paths, src_override: Option<&Path>) -> Vec<PathBuf> {
    let mut files = paths.contributed_xmls("cheatsheet");
    let local_dir: Option<PathBuf> = match src_override {
        // an explicit empty folder means "no local folder" (cheat_import.py "" ignores config.json too)
        Some(p) if p.as_os_str().is_empty() => None,
        Some(p) => Some(p.to_path_buf()),
        None if !paths.cfg.cheat_sheets_dir.is_empty() => {
            Some(PathBuf::from(&paths.cfg.cheat_sheets_dir))
        }
        _ => None,
    };
    if let Some(dir) = local_dir {
        if dir.is_dir() {
            if let Ok(rd) = fs::read_dir(&dir) {
                let mut local: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.is_file()
                            && p.extension()
                                .and_then(|e| e.to_str())
                                .is_some_and(|e| e.eq_ignore_ascii_case("xml"))
                    })
                    .collect();
                local.sort_by(|a, b| a.to_string_lossy().cmp(&b.to_string_lossy()));
                files.extend(local);
            }
        }
    }
    files
}

fn get_attr(e: &BytesStart<'_>, reader: &Reader<&[u8]>, wanted: &str) -> Option<String> {
    for attr_res in e.attributes() {
        if let Ok(attr) = attr_res {
            if attr.key.local_name().as_ref() == wanted.as_bytes() {
                if let Ok(v) = crate::xmlattr::value(&attr, reader.decoder()) {
                    return Some(v.into_owned());
                }
            }
        }
    }
    None
}

fn zfill_upper(s: &str, width: usize) -> String {
    let u = s.to_ascii_uppercase();
    if u.len() >= width {
        u
    } else {
        format!("{u:0>width$}")
    }
}

/// Collect validated name rows from cheat-sheet XMLs against the CAFDs present in `con`.
/// Exact port of `ocm/cheat_import.py::collect`.
pub fn collect(
    con: &Connection,
    files: &[PathBuf],
    out: &mut impl FnMut(&str),
) -> Result<(Vec<CheatRow>, SheetStats)> {
    type FuncKey = (String, String, i64, i64, String);

    let mut known: HashMap<FuncKey, BTreeSet<String>> = HashMap::new();
    let mut defaults: HashMap<FuncKey, BTreeSet<String>> = HashMap::new();
    let mut known_ids: HashSet<String> = HashSet::new();

    {
        let mut stmt = con.prepare(
            "SELECT c.cafd_id, f.address, f.start, f.end, f.mask, v.hex, v.is_default \
             FROM val v JOIN func f ON f.pk=v.func_pk JOIN cafd c ON c.pk=f.cafd_pk",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                r.get::<_, Option<i64>>(6)?.unwrap_or(0),
            ))
        })?;
        for row_res in rows {
            let (cid, addr, st, en, mask, hx, isd) = row_res?;
            known_ids.insert(cid.clone());
            let k = (cid, addr, st, en, mask.to_ascii_lowercase());
            known.entry(k.clone()).or_default().insert(hx.clone());
            if isd != 0 {
                defaults.entry(k).or_default().insert(hx);
            }
        }
    }

    let mut funcs: HashMap<FuncKey, (String, String, String)> = HashMap::new();
    let mut desc_funcs: HashMap<FuncKey, (String, String)> = HashMap::new();
    let mut vals: HashMap<(FuncKey, String), (String, String)> = HashMap::new();
    let mut stats: SheetStats = BTreeMap::new();

    let h_re = hex_re();
    let c_re = caps_re();
    let cm_re = camel_re();
    let v_re = val_re();
    let d_re = def_re();

    for p in files {
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let src = if fname.len() > 4 {
            fname[..fname.len() - 4].to_string()
        } else {
            fname.to_string()
        };
        let raw = match fs::read(p) {
            Ok(b) => b,
            Err(e) => {
                out(&format!("skip {}: {e}", p.display()));
                continue;
            }
        };

        let mut reader = Reader::from_reader(raw.as_slice());
        reader.config_mut().check_end_names = true;

        let mut cafd_stack: Vec<String> = Vec::new();
        let mut code_stack: Vec<String> = Vec::new();
        let mut group_stack: Vec<String> = Vec::new();

        struct PendingFunc {
            start_s: Option<String>,
            end_s: Option<String>,
            mask_s: String,
            cmt: String,
            txt: String,
        }
        let mut cur_fn: Option<PendingFunc> = None;

        let mut process_fn = |cid: &str, desc: &str, addr: &str, pf: PendingFunc| {
            let st_entry = stats.entry(src.clone()).or_insert([0; 4]);
            st_entry[0] += 1;
            let (Some(s_str), Some(e_str)) = (pf.start_s.as_deref(), pf.end_s.as_deref()) else {
                return;
            };
            let (Ok(s), Ok(e)) = (s_str.parse::<i64>(), e_str.parse::<i64>()) else {
                return;
            };
            let k: FuncKey = (
                cid.to_string(),
                addr.to_string(),
                s,
                e,
                norm_mask(&pf.mask_s),
            );
            let Some(known_hexes) = known.get(&k) else {
                if known_ids.contains(cid) {
                    st_entry[3] += 1;
                }
                return;
            };
            st_entry[1] += 1;
            let cmt = pf.cmt.trim();
            let txt = pf.txt.trim();

            let fdl = c_re
                .captures(cmt)
                .or_else(|| cm_re.captures(cmt))
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string());
            if let Some(name) = fdl.filter(|n| !NOT_NAMES.contains(&n.to_ascii_lowercase().as_str()))
            {
                st_entry[2] += 1;
                funcs
                    .entry(k.clone())
                    .or_insert_with(|| (name, desc.to_string(), src.clone()));
            } else if !funcs.contains_key(&k) && !desc.is_empty() {
                desc_funcs
                    .entry(k.clone())
                    .or_insert_with(|| (desc.to_string(), src.clone()));
            }

            let vname = v_re
                .captures(cmt)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().trim().to_string());

            let txt_check = if txt.is_empty() { "x" } else { txt };
            if h_re.is_match(txt_check) {
                let width = known_hexes
                    .iter()
                    .next()
                    .map(|h| h.len())
                    .unwrap_or(txt.len());
                let hx = zfill_upper(txt, width);
                if !known_hexes.contains(&hx) {
                    st_entry[3] += 1;
                    return;
                }
                if let Some(vn) = vname {
                    vals.entry((k, hx)).or_insert_with(|| (vn, src.clone()));
                }
            } else if !txt.is_empty() && known_hexes.len() == 2 {
                if let Some(defs) = defaults.get(&k).filter(|d| d.len() == 1) {
                    if let Some(md) = d_re.captures(cmt) {
                        let def_label = md[1].trim();
                        if def_label != txt {
                            let d_hex = defs.iter().next().unwrap().clone();
                            if let Some(o_hex) = known_hexes.difference(defs).next().cloned() {
                                vals.entry((k.clone(), d_hex))
                                    .or_insert_with(|| (def_label.to_string(), src.clone()));
                                vals.entry((k, o_hex))
                                    .or_insert_with(|| (txt.to_string(), src.clone()));
                            }
                        }
                    }
                }
            }
        };

        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    let tag_b = e.local_name();
                    match tag_b.as_ref() {
                        b"cafd" => {
                            let cid = zfill_upper(
                                &get_attr(&e, &reader, "id").unwrap_or_default(),
                                8,
                            );
                            cafd_stack.push(cid);
                        }
                        b"code" if !cafd_stack.is_empty() => {
                            let desc = get_attr(&e, &reader, "description")
                                .unwrap_or_default()
                                .trim()
                                .to_string();
                            code_stack.push(desc);
                        }
                        b"group" if !code_stack.is_empty() => {
                            let addr = get_attr(&e, &reader, "id")
                                .unwrap_or_default()
                                .to_ascii_uppercase();
                            group_stack.push(addr);
                        }
                        b"function" if !group_stack.is_empty() => {
                            cur_fn = Some(PendingFunc {
                                start_s: get_attr(&e, &reader, "start"),
                                end_s: get_attr(&e, &reader, "end"),
                                mask_s: get_attr(&e, &reader, "mask").unwrap_or_default(),
                                cmt: get_attr(&e, &reader, "comment").unwrap_or_default(),
                                txt: String::new(),
                            });
                        }
                        _ => {}
                    }
                }
                Ok(Event::Empty(e)) => {
                    let tag_b = e.local_name();
                    if tag_b.as_ref() == b"function" && !group_stack.is_empty() {
                        let pf = PendingFunc {
                            start_s: get_attr(&e, &reader, "start"),
                            end_s: get_attr(&e, &reader, "end"),
                            mask_s: get_attr(&e, &reader, "mask").unwrap_or_default(),
                            cmt: get_attr(&e, &reader, "comment").unwrap_or_default(),
                            txt: String::new(),
                        };
                        let cid = cafd_stack.last().unwrap().clone();
                        let desc = code_stack.last().unwrap().clone();
                        let addr = group_stack.last().unwrap().clone();
                        process_fn(&cid, &desc, &addr, pf);
                    }
                }
                Ok(Event::Text(e)) => {
                    if let Some(pf) = cur_fn.as_mut() {
                        if let Ok(s) = e.unescape() {
                            pf.txt.push_str(&s);
                        }
                    }
                }
                Ok(Event::CData(e)) => {
                    if let Some(pf) = cur_fn.as_mut() {
                        pf.txt.push_str(&String::from_utf8_lossy(e.as_ref()));
                    }
                }
                Ok(Event::End(e)) => {
                    let tag_b = e.local_name();
                    match tag_b.as_ref() {
                        b"function" => {
                            if let Some(pf) = cur_fn.take() {
                                if let (Some(cid), Some(desc), Some(addr)) = (
                                    cafd_stack.last().cloned(),
                                    code_stack.last().cloned(),
                                    group_stack.last().cloned(),
                                ) {
                                    process_fn(&cid, &desc, &addr, pf);
                                }
                            }
                        }
                        b"group" => {
                            group_stack.pop();
                        }
                        b"code" => {
                            code_stack.pop();
                        }
                        b"cafd" => {
                            cafd_stack.pop();
                        }
                        _ => {}
                    }
                }
                Ok(Event::Eof) => break,
                Err(e) => {
                    out(&format!("skip {}: {e}", p.display()));
                    break;
                }
                _ => {}
            }
        }
    }

    let mut rows: Vec<CheatRow> = Vec::new();
    for ((cid, addr, s, e, mask), (name, desc, src)) in &funcs {
        let comment = if !desc.is_empty() {
            format!("{desc} [{src}]")
        } else {
            format!("[{src}]")
        };
        rows.push(CheatRow {
            cafd_id: cid.clone(),
            address: addr.clone(),
            start: *s,
            end: *e,
            mask: mask.clone(),
            value_hex: String::new(),
            name: name.clone(),
            comment,
        });
    }
    for (k, (desc, src)) in &desc_funcs {
        if funcs.contains_key(k) || desc.is_empty() {
            continue;
        }
        let (cid, addr, s, e, mask) = k;
        rows.push(CheatRow {
            cafd_id: cid.clone(),
            address: addr.clone(),
            start: *s,
            end: *e,
            mask: mask.clone(),
            value_hex: String::new(),
            name: String::new(),
            comment: format!("{desc} [{src}]"),
        });
    }
    for (((cid, addr, s, e, mask), hx), (lab, src)) in &vals {
        rows.push(CheatRow {
            cafd_id: cid.clone(),
            address: addr.clone(),
            start: *s,
            end: *e,
            mask: mask.clone(),
            value_hex: hx.clone(),
            name: lab.clone(),
            comment: format!("[{src}]"),
        });
    }

    rows.sort();
    Ok((rows, stats))
}

/// Write `rows` to `workspace\names_cheats.tsv` (UTF-8, LF) identically to `ocm/cheat_import.py`.
pub fn write_names_cheats(out_path: &Path, rows: &[CheatRow]) -> Result<()> {
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut buf = String::from(
        "# Generated by tools\\cheat_import.py from E-Sys MAX / community cheat sheets (GPL-3.0). Do not edit:\n\
         # put corrections in names_user.tsv, which wins.\n\
         cafd_id\taddress\tstart\tend\tmask\tvalue_hex\tname\tcomment\n",
    );
    for r in rows {
        buf.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            r.cafd_id, r.address, r.start, r.end, r.mask, r.value_hex, r.name, r.comment
        ));
    }
    fs::write(out_path, buf)
        .with_context(|| format!("failed to write {}", out_path.display()))?;
    Ok(())
}
