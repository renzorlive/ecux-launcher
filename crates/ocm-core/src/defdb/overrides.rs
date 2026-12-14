//! Name override loaders (`names\*.tsv`, `names\versioned\*.tsv`, `names\cheatsheet\*.tsv`,
//! `my_names.tsv`, `names_cheats.tsv`, and contributed `<CafdDefinition>` XMLs).
//!
//! Direct 1:1 port of `load_user_names`, `load_definition_xmls`, `load_all_names`,
//! `with_versions`, `norm_mask`, `PLACEHOLDER_FN`, and `WERT` from `ocm/build_defdb.py`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use regex::Regex;
use rusqlite::{params, Connection};

use crate::versions;

use super::schema::OVERRIDE_INSERT;
use super::BuildArgs;

/// One 11-column row for the `name_override` SQLite table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverrideRow {
    pub cafd_id: String,
    pub address: String,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub mask: Option<String>,
    pub value_hex: Option<String>,
    pub name: String,
    pub comment: Option<String>,
    pub source: String,
    pub ver_min: Option<i64>,
    pub ver_max: Option<i64>,
}

/// Regex identifying placeholder function/group names that contributed XMLs must skip.
pub fn placeholder_fn_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(\.|Group_[0-9A-F]+|[0-9A-F]{4}_B\d.*|.*_Byte_\d+(_\d+)?|.+_\d+_\d+_\d+)$",
        )
        .unwrap()
    })
}

/// Regex stripping `wert_NN` prefix and `[hint]` suffix from a `<Value label="...">`.
pub fn wert_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^wert_\d+(?:\s+(.*?))?(?:\s*\[[^\]]*\])?$").unwrap())
}

/// Normalise a mask for contributed `<CafdDefinition>` XMLs (`FF` -> `11111111b`, `[01]+b` -> lowercase).
/// Exact port of `build_defdb.norm_mask`.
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
    s.to_string()
}

fn zfill8_upper(s: &str) -> String {
    let u = s.to_ascii_uppercase();
    if u.len() >= 8 {
        u
    } else {
        format!("{u:0>8}")
    }
}

/// Expand a base 9-field row by a `versions` spec into 11-column [`OverrideRow`]s.
/// Invalid specs log to stderr and return no rows.
#[allow(clippy::too_many_arguments)]
pub fn with_versions(
    cafd_id: String,
    address: String,
    start: Option<i64>,
    end: Option<i64>,
    mask: Option<String>,
    value_hex: Option<String>,
    name: String,
    comment: Option<String>,
    source: String,
    spec: &str,
    where_str: &str,
) -> Vec<OverrideRow> {
    match versions::ranges(spec) {
        Ok(rngs) => rngs
            .into_iter()
            .map(|(ver_min, ver_max)| OverrideRow {
                cafd_id: cafd_id.clone(),
                address: address.clone(),
                start,
                end,
                mask: mask.clone(),
                value_hex: value_hex.clone(),
                name: name.clone(),
                comment: comment.clone(),
                source: source.clone(),
                ver_min,
                ver_max,
            })
            .collect(),
        Err(e) => {
            eprintln!("  {where_str}: versions: {e} (row skipped)");
            Vec::new()
        }
    }
}

/// Load a names TSV file (`names\*.tsv`, `names\versioned\*.tsv`, `names\cheatsheet\*.tsv`,
/// `my_names.tsv`, `names_cheats.tsv`).
///
/// Masks are stored verbatim as text (NOT normalized). When `scoped == true`, the 9th column
/// (`versions`) is required; when `scoped == false`, any 9th column is ignored.
pub fn load_user_names(path: &Path, source: &str, scoped: bool) -> Vec<OverrideRow> {
    if !path.exists() {
        return Vec::new();
    }
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let basename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let mut rows = Vec::new();

    for (idx, raw_line) in content.lines().enumerate() {
        let ln = idx + 1;
        let line = raw_line.trim_end_matches('\r');
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let mut f: Vec<&str> = line.split('\t').map(str::trim).take(9).collect();
        while f.len() < 9 {
            f.push("");
        }
        if f[0].eq_ignore_ascii_case("cafd_id") || f[0].eq_ignore_ascii_case("cafd") {
            continue;
        }
        let (cid, addr, start_s, end_s, mask_s, vhex_s, name_s, comment_s, vers_s) = (
            f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7], f[8],
        );
        let where_str = format!("{basename}:{ln}");
        if cid.is_empty() || addr.is_empty() || (name_s.is_empty() && comment_s.is_empty()) {
            eprintln!("  {where_str}: need cafd_id, address and a name or comment");
            continue;
        }
        if name_s.is_empty() && (!vhex_s.is_empty() || start_s.is_empty()) {
            eprintln!("  {where_str}: comment-only rows must be function rows");
            continue;
        }
        if scoped && vers_s.is_empty() {
            eprintln!(
                "  {where_str}: version-scoped file without versions (row skipped; every-version names go in names\\*.tsv)"
            );
            continue;
        }

        let start = if start_s.is_empty() {
            None
        } else {
            match start_s.parse::<i64>() {
                Ok(v) => Some(v),
                Err(_) => {
                    eprintln!("  {where_str}: invalid start '{start_s}'");
                    continue;
                }
            }
        };
        let end = if !end_s.is_empty() {
            match end_s.parse::<i64>() {
                Ok(v) => Some(v),
                Err(_) => {
                    eprintln!("  {where_str}: invalid end '{end_s}'");
                    continue;
                }
            }
        } else {
            start
        };

        let mask = if mask_s.is_empty() {
            None
        } else {
            Some(mask_s.to_string())
        };
        let value_hex = if vhex_s.is_empty() {
            None
        } else {
            Some(vhex_s.to_ascii_uppercase())
        };
        let comment = if comment_s.is_empty() {
            None
        } else {
            Some(comment_s.to_string())
        };

        rows.extend(with_versions(
            zfill8_upper(cid),
            addr.to_ascii_uppercase(),
            start,
            end,
            mask,
            value_hex,
            name_s.to_string(),
            comment,
            source.to_string(),
            if scoped { vers_s } else { "" },
            &where_str,
        ));
    }

    rows
}

fn get_attr(e: &BytesStart<'_>, reader: &Reader<&[u8]>, wanted: &str) -> Option<String> {
    for attr_res in e.attributes() {
        if let Ok(attr) = attr_res {
            if attr.key.local_name().as_ref() == wanted.as_bytes() {
                if let Ok(v) = attr.decode_and_unescape_value(reader.decoder()) {
                    return Some(v.into_owned());
                }
            }
        }
    }
    None
}

/// Load group, function, and value names from contributed `<CafdDefinition>` XML files.
/// Exact port of `ocm/build_defdb.py::load_definition_xmls`.
pub fn load_definition_xmls(paths: &[PathBuf]) -> Vec<OverrideRow> {
    let ph_re = placeholder_fn_re();
    let w_re = wert_re();
    let mut out = Vec::new();

    for p in paths {
        let raw = match fs::read(p) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("  skip {}: {e}", p.display());
                continue;
            }
        };
        let mut reader = Reader::from_reader(raw.as_slice());
        reader.config_mut().check_end_names = true;

        let mut scope: Vec<(Option<i64>, Option<i64>)> = Vec::new();
        let mut cid = String::new();
        let mut src_note = String::new();
        let mut rows: Vec<OverrideRow> = Vec::new();

        let mut saw_root = false;
        let mut group_stack: Vec<String> = Vec::new();
        struct FnCtx {
            st: i64,
            en: i64,
            mask: String,
        }
        let mut fn_stack: Vec<Option<FnCtx>> = Vec::new();
        let mut failed = false;

        let basename = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();

        let handle_start = |e: &BytesStart<'_>,
                            reader: &Reader<&[u8]>,
                            is_empty: bool,
                            saw_root: &mut bool,
                            scope: &mut Vec<(Option<i64>, Option<i64>)>,
                            cid: &mut String,
                            src_note: &mut String,
                            group_stack: &mut Vec<String>,
                            fn_stack: &mut Vec<Option<FnCtx>>,
                            rows: &mut Vec<OverrideRow>|
         -> std::result::Result<(), String> {
            let tag_b = e.local_name();
            let tag = tag_b.as_ref();

            if !*saw_root {
                *saw_root = true;
                let vers_attr = get_attr(e, reader, "versions").unwrap_or_default();
                *scope = versions::ranges(&vers_attr)?;
                let m_s = get_attr(e, reader, "mainVersion");
                let s_s = get_attr(e, reader, "subVersion");
                let p_s = get_attr(e, reader, "patchVersion");
                if vers_attr.is_empty() {
                    if let (Some(ms), Some(ss), Some(ps)) = (m_s, s_s, p_s) {
                        if !ms.is_empty()
                            && !ss.is_empty()
                            && !ps.is_empty()
                            && ms.bytes().all(|b| b.is_ascii_digit())
                            && ss.bytes().all(|b| b.is_ascii_digit())
                            && ps.bytes().all(|b| b.is_ascii_digit())
                        {
                            if let (Ok(mv), Ok(sv), Ok(pv)) =
                                (ms.parse::<i64>(), ss.parse::<i64>(), ps.parse::<i64>())
                            {
                                let k = versions::key(mv, sv, pv);
                                scope.push((Some(k), Some(k)));
                            }
                        }
                    }
                }
                *cid = zfill8_upper(&get_attr(e, reader, "cafdId").unwrap_or_default());
                let src = get_attr(e, reader, "source").filter(|s| !s.is_empty());
                let auth = get_attr(e, reader, "author").filter(|s| !s.is_empty());
                *src_note = src.or(auth).unwrap_or_else(|| basename.clone());
                return Ok(());
            }

            if tag == b"Group" {
                let gid = get_attr(e, reader, "id")
                    .unwrap_or_default()
                    .to_ascii_uppercase();
                let gname = get_attr(e, reader, "name")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if !gname.is_empty() && !ph_re.is_match(&gname) {
                    rows.push(OverrideRow {
                        cafd_id: cid.clone(),
                        address: gid.clone(),
                        start: None,
                        end: None,
                        mask: None,
                        value_hex: None,
                        name: gname,
                        comment: Some(format!("[{src_note}]")),
                        source: "contributed".to_string(),
                        ver_min: None,
                        ver_max: None,
                    });
                }
                if !is_empty {
                    group_stack.push(gid);
                }
            } else if tag == b"Function" && !group_stack.is_empty() {
                let gid = group_stack.last().unwrap().clone();
                let st_opt = get_attr(e, reader, "start").and_then(|s| s.parse::<i64>().ok());
                let en_opt = match get_attr(e, reader, "end") {
                    Some(es) => es.parse::<i64>().ok(),
                    None => st_opt,
                };
                if let (Some(st), Some(en)) = (st_opt, en_opt) {
                    let mask_raw = get_attr(e, reader, "mask").filter(|s| !s.is_empty());
                    let mask = norm_mask(mask_raw.as_deref().unwrap_or("FF"));
                    let fname = get_attr(e, reader, "name")
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    let raw_cmt = get_attr(e, reader, "comment").unwrap_or_default();
                    let cmt = raw_cmt
                        .split(" | ")
                        .filter(|x| !x.is_empty() && !x.starts_with("driven by"))
                        .collect::<Vec<_>>()
                        .join(" | ");
                    let cmt = cmt.trim();

                    if !fname.is_empty() && !ph_re.is_match(&fname) {
                        let full_cmt = if !cmt.is_empty() {
                            format!("{cmt} [{src_note}]")
                        } else {
                            format!("[{src_note}]")
                        };
                        rows.push(OverrideRow {
                            cafd_id: cid.clone(),
                            address: gid,
                            start: Some(st),
                            end: Some(en),
                            mask: Some(mask.clone()),
                            value_hex: None,
                            name: fname,
                            comment: Some(full_cmt),
                            source: "contributed".to_string(),
                            ver_min: None,
                            ver_max: None,
                        });
                    } else if !cmt.is_empty() {
                        rows.push(OverrideRow {
                            cafd_id: cid.clone(),
                            address: gid,
                            start: Some(st),
                            end: Some(en),
                            mask: Some(mask.clone()),
                            value_hex: None,
                            name: String::new(),
                            comment: Some(format!("{cmt} [{src_note}]")),
                            source: "contributed".to_string(),
                            ver_min: None,
                            ver_max: None,
                        });
                    }
                    if !is_empty {
                        fn_stack.push(Some(FnCtx { st, en, mask }));
                    }
                } else if !is_empty {
                    fn_stack.push(None);
                }
            } else if tag == b"Value" {
                if let (Some(gid), Some(Some(fctx))) = (group_stack.last(), fn_stack.last()) {
                    let code = get_attr(e, reader, "code")
                        .unwrap_or_default()
                        .to_ascii_uppercase();
                    let raw_lab = get_attr(e, reader, "label").unwrap_or_default();
                    let lab_step = raw_lab
                        .trim()
                        .trim_start_matches(['*', ' '])
                        .trim();
                    if !code.is_empty()
                        && !lab_step.is_empty()
                        && !matches!(lab_step, "Stock NCD Value" | "custom_wert" | ".")
                    {
                        let final_lab = if let Some(caps) = w_re.captures(lab_step) {
                            caps.get(1).map_or("", |m| m.as_str()).trim()
                        } else {
                            lab_step
                        };
                        if !final_lab.is_empty() {
                            rows.push(OverrideRow {
                                cafd_id: cid.clone(),
                                address: gid.clone(),
                                start: Some(fctx.st),
                                end: Some(fctx.en),
                                mask: Some(fctx.mask.clone()),
                                value_hex: Some(code),
                                name: final_lab.to_string(),
                                comment: Some(format!("[{src_note}]")),
                                source: "contributed".to_string(),
                                ver_min: None,
                                ver_max: None,
                            });
                        }
                    }
                }
            }
            Ok(())
        };

        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    if let Err(err) = handle_start(
                        &e,
                        &reader,
                        false,
                        &mut saw_root,
                        &mut scope,
                        &mut cid,
                        &mut src_note,
                        &mut group_stack,
                        &mut fn_stack,
                        &mut rows,
                    ) {
                        eprintln!("  skip {}: versions: {err}", p.display());
                        failed = true;
                        break;
                    }
                }
                Ok(Event::Empty(e)) => {
                    if let Err(err) = handle_start(
                        &e,
                        &reader,
                        true,
                        &mut saw_root,
                        &mut scope,
                        &mut cid,
                        &mut src_note,
                        &mut group_stack,
                        &mut fn_stack,
                        &mut rows,
                    ) {
                        eprintln!("  skip {}: versions: {err}", p.display());
                        failed = true;
                        break;
                    }
                }
                Ok(Event::End(e)) => {
                    let tag_b = e.local_name();
                    match tag_b.as_ref() {
                        b"Group" => {
                            group_stack.pop();
                        }
                        b"Function" => {
                            fn_stack.pop();
                        }
                        _ => {}
                    }
                }
                Ok(Event::Eof) => break,
                Err(e) => {
                    eprintln!("  skip {}: {e}", p.display());
                    failed = true;
                    break;
                }
                _ => {}
            }
        }

        if failed {
            continue;
        }

        for r in rows {
            for &(ver_min, ver_max) in &scope {
                let mut cloned = r.clone();
                cloned.ver_min = ver_min;
                cloned.ver_max = ver_max;
                out.push(cloned);
            }
        }
    }

    out
}

/// Load all name override rows from all configured sources (names TSVs, versioned names TSVs,
/// contributed definition XMLs, sheet names TSVs, imported cheat names, and `my_names.tsv`).
pub fn load_all_names(args: &BuildArgs) -> Vec<OverrideRow> {
    let mut rows = Vec::new();
    for p in &args.names {
        let base = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let src = if base.starts_with("legacy_") {
            "legacy"
        } else {
            "community"
        };
        rows.extend(load_user_names(p, src, false));
    }
    for p in &args.versioned_names {
        rows.extend(load_user_names(p, "community", true));
    }
    rows.extend(load_definition_xmls(&args.definitions));
    for p in &args.sheet_names {
        rows.extend(load_user_names(p, "sheet", false));
    }
    if let Some(p) = args.cheat_names.as_deref() {
        rows.extend(load_user_names(p, "cheatsheet", false));
    }
    if let Some(p) = args.my_names.as_deref() {
        rows.extend(load_user_names(p, "local", false));
    }
    rows
}

/// Bulk-insert `rows` into `name_override` inside a transaction.
pub fn insert_overrides(con: &mut Connection, rows: &[OverrideRow]) -> anyhow::Result<()> {
    let tx = con.transaction()?;
    {
        let mut stmt = tx.prepare_cached(OVERRIDE_INSERT)?;
        for r in rows {
            stmt.execute(params![
                r.cafd_id,
                r.address,
                r.start,
                r.end,
                r.mask,
                r.value_hex,
                r.name,
                r.comment,
                r.source,
                r.ver_min,
                r.ver_max,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}
