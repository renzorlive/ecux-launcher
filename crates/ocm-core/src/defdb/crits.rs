//! FP criteria labelling (`load_crits`) and vehicle FP XML loading (`load_fp`).
//!
//! Direct 1:1 port of `load_tsv_crits`, `ista_typekey_attrs`, `name_typekey_crit`,
//! `load_crits`, and `load_fp` from `ocm/build_defdb.py`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use rusqlite::{Connection, OpenFlags};

use crate::config;
use crate::rules::{CritMap, FpMap, RuleCrit};

use super::BuildArgs;

/// One labelled FP criterion (`crit` table row).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CritRecord {
    pub cat: i64,
    pub fa_codes: String,
    pub selector: String,
    pub label: String,
    pub short: String,
    pub source: String,
}

/// Convert a full `CritRecord` map into the compact [`rules::CritMap`] expected by `crate::rules`.
pub fn to_rule_crits(crits: &HashMap<i64, CritRecord>) -> CritMap {
    crits
        .iter()
        .map(|(&k, v)| {
            (
                k,
                RuleCrit {
                    cat: v.cat,
                    short: v.short.clone(),
                },
            )
        })
        .collect()
}

fn sel_kind(sel: &str) -> &str {
    match sel {
        "W" => "SA",
        "H" => "HO",
        "K" => "E-word",
        "A" => "date",
        "T" => "typekey",
        other => other,
    }
}

const TK_PREFER: &[&str] = &[
    "Development code",
    "Body",
    "Steering",
    "Power train",
    "National-market version",
    "Lebenszyklus",
    "Engine",
    "Engine 8-character",
    "Transmission",
    "Engine fuel type",
    "Hybrid identifier",
    "Engine performance class",
    "Engine displacement",
    "Engine upgrade",
    "Country of assembly",
    "Product line",
    "Electrical range",
    "Sportausführung",
    "Doors",
    "Model series",
    "Basic version",
    "Grundtyp",
    "Control type",
    "Sales designation",
];

fn tk_short(attr: &str) -> &str {
    match attr {
        "Engine" => "eng",
        "Engine 8-character" => "eng8",
        "Transmission" => "gearbox",
        "Development code" => "",
        "Country of assembly" => "plant",
        "Product line" => "PL",
        "Engine performance class" => "power",
        "Engine displacement" => "disp",
        "Engine upgrade" => "engRev",
        "Engine fuel type" => "fuel",
        "Hybrid identifier" => "hyb",
        "Electrical range" => "eRange",
        "National-market version" => "mkt",
        "Power train" => "",
        "Body" => "",
        "Steering" => "",
        "Lebenszyklus" => "",
        "Sales designation" => "model",
        "Model series" => "series",
        "Series group" => "group",
        "Doors" => "doors",
        "Basic version" => "base",
        "Sportausführung" => "sport",
        "Control type" => "ctrl",
        "Grundtyp" => "basetype",
        other => other,
    }
}

/// Load a tab-separated criteria table (`fp_crits_verified.tsv`, `fp_crits_typekey.tsv`,
/// `fp_crits_curated.tsv`). Only inserts criteria with `cat < 128` not already in `crits`.
pub fn load_tsv_crits(path: Option<&Path>, source: &str, crits: &mut HashMap<i64, CritRecord>) {
    let Some(p) = path else {
        return;
    };
    let Ok(content) = fs::read_to_string(p) else {
        return;
    };
    for line in content.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.starts_with('#') || trimmed.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = trimmed.split('\t').collect();
        if f.len() < 3 {
            continue;
        }
        let (Ok(cv), Ok(cat)) = (f[0].parse::<i64>(), f[1].parse::<i64>()) else {
            continue;
        };
        let label = f[2].to_string();
        let short = if source == "curated_unverified" && f.len() > 3 && !f[3].is_empty() {
            f[3].to_string()
        } else {
            label.clone()
        };
        if cat < 128 && !crits.contains_key(&cv) {
            crits.insert(
                cv,
                CritRecord {
                    cat,
                    fa_codes: String::new(),
                    selector: String::new(),
                    label,
                    short,
                    source: source.to_string(),
                },
            );
        }
    }
}

/// Query `{type key: {ISTA attribute: value}}` from ISTA's DiagDocDb (`XEP_VEHICLES`) for `codes`.
pub fn ista_typekey_attrs(
    ista: Option<&Path>,
    codes: &HashSet<String>,
) -> HashMap<String, HashMap<String, String>> {
    let mut out: HashMap<String, HashMap<String, String>> = HashMap::new();
    let Some(p) = ista else {
        return out;
    };
    if !p.exists() || codes.is_empty() {
        return out;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(con) = Connection::open_with_flags(p, flags) else {
        return out;
    };
    let root_id: i64 = match con.query_row(
        "SELECT ID FROM XEP_CHARACTERISTICROOTS WHERE TITLE_ENGB='Model code'",
        [],
        |r| r.get(0),
    ) {
        Ok(id) => id,
        Err(_) => return out,
    };

    let mut sorted_codes: Vec<&str> = codes.iter().map(String::as_str).collect();
    sorted_codes.sort_unstable();

    for chunk in sorted_codes.chunks(400) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let q = format!(
            "SELECT k.NAME, r.TITLE_ENGB, c.NAME FROM XEP_CHARACTERISTICS k \
             JOIN XEP_VEHICLES v ON v.TYPEKEYID = k.ID \
             JOIN XEP_CHARACTERISTICS c ON c.ID = v.CHARACTERISTICID \
             JOIN XEP_CHARACTERISTICROOTS r ON r.ID = c.PARENTID \
             WHERE k.PARENTID = ? AND k.NAME IN ({placeholders})"
        );
        let Ok(mut stmt) = con.prepare(&q) else {
            return HashMap::new();
        };
        let mut params_vec: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
        params_vec.push(&root_id);
        for code in chunk {
            params_vec.push(code);
        }
        let rows = match stmt.query_map(params_vec.as_slice(), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        }) {
            Ok(r) => r,
            Err(_) => return HashMap::new(),
        };
        for row_res in rows {
            let Ok((tk, attr_opt, val_opt)) = row_res else {
                return HashMap::new();
            };
            if let (Some(attr), Some(val)) = (attr_opt, val_opt) {
                out.entry(tk).or_default().insert(attr, val);
            }
        }
    }
    out
}

/// Label for the type keys `t` (of all type keys `u` in this mapping), or `None` if no ISTA
/// attribute cleanly separates them with `<= 6` distinct values.
pub fn name_typekey_crit(
    t: &HashSet<String>,
    u: &HashSet<String>,
    attrs: &HashMap<String, HashMap<String, String>>,
) -> Option<String> {
    if t.is_empty() || t == u {
        return None;
    }
    let prefer_set: HashSet<&str> = TK_PREFER.iter().copied().collect();
    let mut extra_attrs: BTreeSet<&str> = BTreeSet::new();
    for tk in u {
        if let Some(m) = attrs.get(tk) {
            for k in m.keys() {
                if !prefer_set.contains(k.as_str()) {
                    extra_attrs.insert(k.as_str());
                }
            }
        }
    }

    let mut all_attrs: Vec<&str> = Vec::with_capacity(TK_PREFER.len() + extra_attrs.len());
    all_attrs.extend_from_slice(TK_PREFER);
    all_attrs.extend(extra_attrs);

    let mut best: Option<(usize, usize, &str, BTreeSet<String>)> = None;

    for attr in all_attrs {
        let mut inside: BTreeSet<String> = BTreeSet::new();
        let mut missing_inside = false;
        for tk in t {
            match attrs.get(tk).and_then(|m| m.get(attr)) {
                Some(v) => {
                    inside.insert(v.clone());
                }
                None => {
                    missing_inside = true;
                    break;
                }
            }
        }
        if missing_inside {
            continue;
        }
        let mut overlaps = false;
        for tk in u {
            if t.contains(tk) {
                continue;
            }
            if let Some(v) = attrs.get(tk).and_then(|m| m.get(attr)) {
                if inside.contains(v) {
                    overlaps = true;
                    break;
                }
            }
        }
        if overlaps {
            continue;
        }
        let pref_idx = TK_PREFER
            .iter()
            .position(|&p| p == attr)
            .unwrap_or(99);
        let better = match &best {
            None => true,
            Some((b_len, b_pref, b_attr, _)) => {
                (inside.len(), pref_idx, attr) < (*b_len, *b_pref, *b_attr)
            }
        };
        if better {
            best = Some((inside.len(), pref_idx, attr, inside));
        }
    }

    let (count, _, attr, vals) = best?;
    if count > 6 {
        return None;
    }
    if attr == "Engine" && vals.len() == 1 && vals.contains("-") {
        return Some("BEV".to_string());
    }
    let s = tk_short(attr);
    let v: String = vals.into_iter().collect::<Vec<_>>().join("|");
    if s.is_empty() {
        Some(v)
    } else {
        Some(format!("{s}={v}"))
    }
}

fn block_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<fa2fpMapping>(.*?)</fa2fpMapping>").unwrap())
}

fn fa_elem_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<faElement code="([^"]*)" selector="([^"]*)""#).unwrap())
}

fn fp_elem_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<fpElement categoryVal="(\d+)" criteriaVal="(\d+)""#).unwrap())
}

/// Load FP criteria labels in exact `ocm/build_defdb.py::load_crits` layering order:
/// `fafp` (cat < 128 only!) -> `fp_crits_verified.tsv` -> ISTA typekey -> `fp_crits_typekey.tsv`
/// -> `fp_crits_curated.tsv` -> optional `--fpdef` (trailing `?`) -> generic typekey groups (`TK#<n>`).
pub fn load_crits(
    args: &BuildArgs,
    out: &mut impl FnMut(&str),
) -> Result<HashMap<i64, CritRecord>> {
    let mut crits: HashMap<i64, CritRecord> = HashMap::new();
    let mut generic: HashMap<i64, CritRecord> = HashMap::new();
    let mut tk_named: HashMap<i64, CritRecord> = HashMap::new();

    let mut ista_opt = args.ista.clone();

    if let Some(fafp_path) = args.fafp.as_deref().filter(|p| p.exists()) {
        let s = fs::read_to_string(fafp_path)
            .with_context(|| format!("failed to read fafp {}", fafp_path.display()))?;
        let mut by: HashMap<i64, Vec<(String, String, i64)>> = HashMap::new();
        for caps in block_re().captures_iter(&s) {
            let block = &caps[1];
            let Some(fe) = fa_elem_re().captures(block) else {
                continue;
            };
            let code = fe[1].to_string();
            let sel = fe[2].to_string();
            for fp_cap in fp_elem_re().captures_iter(block) {
                let (Ok(cat), Ok(cv)) = (fp_cap[1].parse::<i64>(), fp_cap[2].parse::<i64>()) else {
                    continue;
                };
                by.entry(cv).or_default().push((code.clone(), sel.clone(), cat));
            }
        }

        let mut sa_titles: HashMap<String, Option<String>> = HashMap::new();
        if let Some(ista_p) = ista_opt.clone() {
            let bad = config::ista_db_problem(&ista_p.to_string_lossy());
            if !bad.is_empty() {
                out(&format!(
                    "WARNING: ISTA DiagDocDb {}: {bad}. Using the shipped option titles (data\\sa_titles.tsv) instead; clear Settings > ISTA DiagDocDb to stop this warning.",
                    ista_p.display()
                ));
                ista_opt = None;
            }
        }
        if let Some(ista_p) = ista_opt.clone() {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let read_res: rusqlite::Result<()> = (|| {
                let con = Connection::open_with_flags(&ista_p, flags)?;
                let mut stmt = con.prepare(
                    "SELECT NAME, TITLE_ENGB, TITLE_DEDE FROM XEP_SALAPAS \
                     ORDER BY PRODUCT_TYPE <> 'P', ID",
                )?;
                let rows = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                })?;
                for row in rows {
                    let (name_opt, en_opt, de_opt) = row?;
                    if let Some(name) = name_opt.filter(|n| !n.is_empty()) {
                        sa_titles.entry(name).or_insert_with(|| {
                            en_opt
                                .filter(|s| !s.is_empty())
                                .or_else(|| de_opt.filter(|s| !s.is_empty()))
                        });
                    }
                }
                Ok(())
            })();
            if let Err(e) = read_res {
                out(&format!(
                    "WARNING: ISTA DiagDocDb {} couldn't be read ({e}). Using the shipped option titles instead.",
                    ista_p.display()
                ));
                sa_titles.clear();
                ista_opt = None;
            }
        }

        if sa_titles.is_empty() {
            if let Some(sa_path) = args.sa_titles.as_deref().filter(|p| p.exists()) {
                if let Ok(text) = fs::read_to_string(sa_path) {
                    for line in text.lines() {
                        let trimmed = line.trim_end_matches('\r');
                        if trimmed.starts_with('#') {
                            continue;
                        }
                        let f: Vec<&str> = trimmed.split('\t').collect();
                        if f.len() >= 2 && f[0] != "code" {
                            sa_titles.insert(
                                f[0].to_string(),
                                if f[1].is_empty() {
                                    None
                                } else {
                                    Some(f[1].to_string())
                                },
                            );
                        }
                    }
                }
            }
        }

        let mut all_tk: HashSet<String> = HashSet::new();
        for lst in by.values() {
            for (code, sel, cat) in lst {
                if sel == "T" && *cat < 128 {
                    all_tk.insert(code.clone());
                }
            }
        }
        let tk_attrs = ista_typekey_attrs(ista_opt.as_deref(), &all_tk);
        let tk_universe: HashSet<String> = all_tk
            .iter()
            .filter(|tk| tk_attrs.contains_key(*tk))
            .cloned()
            .collect();

        for (cv, raw_lst) in by {
            // CRITICAL: Rules reference crits as //cat[@val<"128"]; cat>=128 entries reuse the same numbers.
            let lst: Vec<(String, String, i64)> =
                raw_lst.into_iter().filter(|(_, _, cat)| *cat < 128).collect();
            if lst.is_empty() {
                continue;
            }
            let cat = lst[0].2;
            let sels: BTreeSet<&str> = lst.iter().map(|(_, s, _)| s.as_str()).collect();
            let codes: Vec<&str> = lst.iter().map(|(c, _, _)| c.as_str()).collect();

            if sels.len() == 1 && sels.contains("T") {
                let named = if !tk_universe.is_empty() {
                    let t_set: HashSet<String> = codes
                        .iter()
                        .filter(|&&c| tk_universe.contains(c))
                        .map(|&c| c.to_string())
                        .collect();
                    name_typekey_crit(&t_set, &tk_universe, &tk_attrs)
                } else {
                    None
                };
                if let Some(n) = named {
                    tk_named.insert(
                        cv,
                        CritRecord {
                            cat,
                            fa_codes: codes.join(","),
                            selector: "T".to_string(),
                            label: n.clone(),
                            short: n,
                            source: "fafp+ista".to_string(),
                        },
                    );
                } else {
                    let mut sorted_codes: Vec<&str> = codes.clone();
                    sorted_codes.sort_unstable();
                    let sample: Vec<&str> = sorted_codes.into_iter().take(4).collect();
                    generic.insert(
                        cv,
                        CritRecord {
                            cat,
                            fa_codes: codes.join(","),
                            selector: "T".to_string(),
                            label: format!(
                                "typekey group ({} keys e.g. {})",
                                codes.len(),
                                sample.join(",")
                            ),
                            short: format!("TK#{cv}"),
                            source: "fafp".to_string(),
                        },
                    );
                }
                continue;
            }

            let mut parts: Vec<String> = Vec::with_capacity(lst.len());
            let mut shorts: Vec<String> = Vec::with_capacity(lst.len());
            for (code, sel, _) in &lst {
                if sel == "W" {
                    let t = sa_titles
                        .get(code.as_str())
                        .and_then(|o| o.as_deref())
                        .filter(|s| !s.is_empty());
                    if let Some(title) = t {
                        parts.push(format!("SA{code} {title}"));
                    } else {
                        parts.push(format!("SA{code}"));
                    }
                    shorts.push(format!("SA{code}"));
                } else if sel == "A" {
                    let d = if code.len() == 4 {
                        format!("built>={}-{}", &code[2..], &code[..2])
                    } else {
                        format!("date {code}")
                    };
                    parts.push(d.clone());
                    shorts.push(d);
                } else {
                    parts.push(format!("{} {code}", sel_kind(sel)));
                    shorts.push(code.clone());
                }
            }
            let sel_joined: Vec<&str> = sels.into_iter().collect();
            crits.insert(
                cv,
                CritRecord {
                    cat,
                    fa_codes: codes.join(","),
                    selector: sel_joined.join(","),
                    label: parts.join(" / "),
                    short: shorts.join("/"),
                    source: "fafp".to_string(),
                },
            );
        }
    }

    load_tsv_crits(args.verified.as_deref(), "esys_verified", &mut crits);
    for (cv, g) in tk_named {
        crits.entry(cv).or_insert(g);
    }
    load_tsv_crits(args.typekey.as_deref(), "esys_typekey", &mut crits);
    load_tsv_crits(args.curated.as_deref(), "curated_unverified", &mut crits);

    if let Some(fpdef_path) = args.fpdef.as_deref().filter(|p| p.exists()) {
        load_fpdef_xml(fpdef_path, &mut crits)?;
    }

    for (cv, g) in generic {
        crits.entry(cv).or_insert(g);
    }

    Ok(crits)
}

fn load_fpdef_xml(path: &Path, crits: &mut HashMap<i64, CritRecord>) -> Result<()> {
    let raw = fs::read(path)
        .with_context(|| format!("failed to read fpdef {}", path.display()))?;
    let mut reader = Reader::from_reader(raw.as_slice());
    let mut cat_stack: Vec<Option<i64>> = Vec::new();

    let mut handle_crit = |cat_val: i64, cv: i64, lab: String| {
        if cat_val < 128 && !crits.contains_key(&cv) && !lab.is_empty() {
            let short = format!(
                "{}?",
                lab.split(" - ")
                    .next()
                    .unwrap_or("")
                    .split(' ')
                    .next()
                    .unwrap_or("")
            );
            crits.insert(
                cv,
                CritRecord {
                    cat: cat_val,
                    fa_codes: String::new(),
                    selector: String::new(),
                    label: lab,
                    short,
                    source: "curated_unverified".to_string(),
                },
            );
        }
    };

    loop {
        match reader.read_event()? {
            Event::Start(e) => {
                let tag_b = e.local_name();
                let tag = tag_b.as_ref();
                if tag == b"Category" {
                    let mut val: Option<i64> = None;
                    for a in e.attributes().flatten() {
                        if a.key.local_name().as_ref() == b"val" {
                            if let Ok(s) = a.decode_and_unescape_value(reader.decoder()) {
                                val = s.parse::<i64>().ok();
                            }
                        }
                    }
                    cat_stack.push(val);
                } else if tag == b"Crit" {
                    if let Some(Some(cat_val)) = cat_stack.last().copied() {
                        let mut cv: Option<i64> = None;
                        let mut name: Option<String> = None;
                        for a in e.attributes().flatten() {
                            match a.key.local_name().as_ref() {
                                b"val" => {
                                    if let Ok(s) = a.decode_and_unescape_value(reader.decoder()) {
                                        cv = s.parse::<i64>().ok();
                                    }
                                }
                                b"name" => {
                                    if let Ok(s) = a.decode_and_unescape_value(reader.decoder()) {
                                        name = Some(s.into_owned());
                                    }
                                }
                                _ => {}
                            }
                        }
                        if let (Some(cv), Some(lab)) = (cv, name) {
                            handle_crit(cat_val, cv, lab);
                        }
                    }
                }
            }
            Event::Empty(e) => {
                let tag_b = e.local_name();
                if tag_b.as_ref() == b"Crit" {
                    if let Some(Some(cat_val)) = cat_stack.last().copied() {
                        let mut cv: Option<i64> = None;
                        let mut name: Option<String> = None;
                        for a in e.attributes().flatten() {
                            match a.key.local_name().as_ref() {
                                b"val" => {
                                    if let Ok(s) = a.decode_and_unescape_value(reader.decoder()) {
                                        cv = s.parse::<i64>().ok();
                                    }
                                }
                                b"name" => {
                                    if let Ok(s) = a.decode_and_unescape_value(reader.decoder()) {
                                        name = Some(s.into_owned());
                                    }
                                }
                                _ => {}
                            }
                        }
                        if let (Some(cv), Some(lab)) = (cv, name) {
                            handle_crit(cat_val, cv, lab);
                        }
                    }
                }
            }
            Event::End(e) => {
                if e.local_name().as_ref() == b"Category" {
                    cat_stack.pop();
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(())
}

/// Load a vehicle profile (FP) XML (`<cat val><crit val/>` or `<Category val><Crit val/>`)
/// into a [`rules::FpMap`].
pub fn load_fp(path: &Path) -> Result<FpMap> {
    let raw = fs::read(path).with_context(|| format!("failed to read FP {}", path.display()))?;
    let mut reader = Reader::from_reader(raw.as_slice());
    let mut fp: FpMap = HashMap::new();
    let mut cur_cat: Option<i64> = None;
    let mut cat_depth: usize = 0;
    let mut depth: usize = 0;

    let get_val_attr = |e: &quick_xml::events::BytesStart<'_>, r: &Reader<&[u8]>| -> Option<i64> {
        for a in e.attributes().flatten() {
            if a.key.local_name().as_ref() == b"val" {
                if let Ok(s) = a.decode_and_unescape_value(r.decoder()) {
                    return s.parse::<i64>().ok();
                }
            }
        }
        None
    };

    loop {
        match reader.read_event()? {
            Event::Start(e) => {
                depth += 1;
                let tag_b = e.local_name();
                let tag = tag_b.as_ref();
                if tag == b"cat" || tag == b"Category" {
                    if let Some(v) = get_val_attr(&e, &reader) {
                        fp.entry(v).or_default();
                        cur_cat = Some(v);
                        cat_depth = depth;
                    }
                } else if (tag == b"crit" || tag == b"Crit")
                    && cur_cat.is_some()
                    && depth == cat_depth + 1
                {
                    if let Some(v) = get_val_attr(&e, &reader) {
                        fp.entry(cur_cat.unwrap()).or_default().insert(v);
                    }
                }
            }
            Event::Empty(e) => {
                let elem_depth = depth + 1;
                let tag_b = e.local_name();
                let tag = tag_b.as_ref();
                if tag == b"cat" || tag == b"Category" {
                    if let Some(v) = get_val_attr(&e, &reader) {
                        fp.entry(v).or_default();
                    }
                } else if (tag == b"crit" || tag == b"Crit")
                    && cur_cat.is_some()
                    && elem_depth == cat_depth + 1
                {
                    if let Some(v) = get_val_attr(&e, &reader) {
                        fp.entry(cur_cat.unwrap()).or_default().insert(v);
                    }
                }
            }
            Event::End(_) => {
                if cur_cat.is_some() && depth == cat_depth {
                    cur_cat = None;
                }
                depth = depth.saturating_sub(1);
            }
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(fp)
}
