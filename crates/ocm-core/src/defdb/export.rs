//! Agent definition XML (`CAFD_<id>_<m>_<s>_<p>.xml`) and FP definition (`FP_<series>.xml`)
//! exporter.
//!
//! Direct 1:1 port of `ocm/export_defs.py` (UTF-8, **CRLF** line endings, `schemaVersion="2"`,
//! `xml_quoteattr`, `driven by <hint>`, `* ` FA-match prefix).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{bail, Context, Result};
use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use walkdir::WalkDir;

use crate::bimmercode;
use crate::config::{self, Config, Paths};
use crate::constants::xml_quoteattr;
use crate::rules::{self, FpMap};

use super::crits::load_fp;

/// Arguments controlling `export_db`.
#[derive(Debug, Clone)]
pub struct ExportArgs {
    pub db: PathBuf,
    pub out_dir: PathBuf,
    /// Export newest N versions per CAFD id (`0` = all). Default `3`.
    pub latest: usize,
    /// Export every version in the DB.
    pub all: bool,
    /// Optional explicit set of 8-hex uppercase CAFD ids to export.
    pub ids: Option<HashSet<String>>,
    /// Extra SVT XML files whose CAFD versions should also be exported.
    pub svt: Vec<PathBuf>,
    /// Optional vehicle FP XML path (marks the FA-coded value with `* `).
    pub fp: Option<PathBuf>,
}

impl ExportArgs {
    pub fn from_paths(paths: &Paths) -> Self {
        Self {
            db: paths.db.clone(),
            out_dir: paths.generated.clone(),
            latest: 3,
            all: paths.cfg.export_all_versions,
            ids: None,
            svt: Vec::new(),
            fp: None,
        }
    }
}

fn svt_ver_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"<processClass>CAFD</processClass>\s*<id>([0-9A-Fa-f]+)</id>\s*<mainVersion>(\d+)</mainVersion>\s*<subVersion>(\d+)</subVersion>\s*<patchVersion>(\d+)</patchVersion>",
        )
        .unwrap()
    })
}

fn ncd_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^CAFD_([0-9A-Fa-f]{8})_(\d{3})_(\d{3})_(\d{3})\.ncd$").unwrap())
}

/// Extract `(cafd_id, version)` pairs from SVT XML files.
/// Versions already exported to `out_dir` (`CAFD_<id>_<mmm>_<sss>_<ppp>.xml`). They are exported again, so a
/// definition the default selection no longer picks (e.g. from an `--all` export of an earlier build) can't keep old
/// names: E-Sys uses any definition it finds (found 2026-12-14: 20 FLM2 00006DF0 versions still carried 2026-11-09
/// names). Same rule as `export_defs.existing_versions`.
pub fn existing_versions(out_dir: &Path) -> HashSet<(String, String)> {
    let Ok(rd) = fs::read_dir(out_dir) else {
        return HashSet::new();
    };
    let mut out = HashSet::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(stem) = name.strip_prefix("CAFD_").and_then(|n| n.strip_suffix(".xml")) else {
            continue;
        };
        let (cid, ver) = stem.split_at(stem.find('_').unwrap_or(stem.len()));
        let ver = ver.strip_prefix('_').unwrap_or("");
        let ver_ok = ver.len() == 11
            && ver.split('_').count() == 3
            && ver.split('_').all(|p| p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit()));
        if cid.len() == 8 && cid.bytes().all(|b| b.is_ascii_hexdigit()) && ver_ok {
            out.insert((cid.to_ascii_uppercase(), ver.to_string()));
        }
    }
    out
}

pub fn svt_versions(paths: &[PathBuf]) -> HashSet<(String, String)> {
    let mut out = HashSet::new();
    let re = svt_ver_re();
    for p in paths {
        let Ok(s) = fs::read_to_string(p) else {
            continue;
        };
        for caps in re.captures_iter(&s) {
            let cid = caps[1].to_ascii_uppercase();
            let mv: i64 = caps[2].parse().unwrap_or(0);
            let sv: i64 = caps[3].parse().unwrap_or(0);
            let pv: i64 = caps[4].parse().unwrap_or(0);
            out.insert((cid, format!("{mv:03}_{sv:03}_{pv:03}")));
        }
    }
    out
}

/// CAFD versions present in E-Sys's data folders (`Path.Home\SVT\**\*.xml`,
/// `Path.Home\CAF\**\CAFD_*.ncd`, `Path.NcdRootDir\**\CAFD_*.ncd`).
pub fn esys_data_versions(cfg: &Config) -> HashSet<(String, String)> {
    if cfg.esys_dir.is_empty() {
        return HashSet::new();
    }
    let props = config::esys_properties(Path::new(&cfg.esys_dir));
    let home = props.get("Path.Home").map(String::as_str).unwrap_or("");
    let ncd_root = props
        .get("Path.NcdRootDir")
        .map(String::as_str)
        .unwrap_or("");

    let mut svts = Vec::new();
    if !home.is_empty() {
        let svt_dir = Path::new(home).join("SVT");
        if svt_dir.is_dir() {
            for e in WalkDir::new(&svt_dir).into_iter().flatten() {
                if e.file_type().is_file()
                    && e.path()
                        .extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
                {
                    svts.push(e.into_path());
                }
            }
        }
    }
    let mut out = svt_versions(&svts);

    let mut ncd_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    if !home.is_empty() {
        ncd_dirs.insert(Path::new(home).join("CAF"));
    }
    if !ncd_root.is_empty() {
        ncd_dirs.insert(PathBuf::from(ncd_root));
    }

    let nre = ncd_name_re();
    for d in ncd_dirs {
        if !d.is_dir() {
            continue;
        }
        for e in WalkDir::new(&d).into_iter().flatten() {
            if !e.file_type().is_file() {
                continue;
            }
            if let Some(fname) = e.path().file_name().and_then(|s| s.to_str()) {
                if let Some(caps) = nre.captures(fname) {
                    out.insert((
                        caps[1].to_ascii_uppercase(),
                        format!("{}_{}_{}", &caps[2], &caps[3], &caps[4]),
                    ));
                }
            }
        }
    }
    out
}

/// `(cafd_id, version)` of every CAFD listed in BimmerCode backups across `folders`.
pub fn backup_versions(folders: &[PathBuf]) -> HashSet<(String, String)> {
    let mut out = HashSet::new();
    for d in folders {
        if d.as_os_str().is_empty() || !d.is_dir() {
            continue;
        }
        for p in bimmercode::backup_files(d, true) {
            if let Ok(b) = bimmercode::open_backup(&p) {
                for cv in b.cafds() {
                    out.insert(cv.clone());
                }
            }
        }
    }
    out
}

/// Export one CAFD version (`CAFD_<cid>_<ver>.xml`) to `out_dir` (UTF-8, CRLF).
/// Returns the number of exported `<Function>` elements.
pub fn export_one(
    con: &Connection,
    cpk: i64,
    cid: &str,
    ver: &str,
    ecu: Option<&str>,
    out_dir: &Path,
    fp: Option<&FpMap>,
) -> Result<usize> {
    let mut parts = ver.split('_');
    let main = parts.next().unwrap_or("000");
    let sub = parts.next().unwrap_or("000");
    let patch = parts.next().unwrap_or("000");

    let ecu_fallback = format!("CAFD_{cid}");
    let ecu_str = ecu.filter(|s| !s.is_empty()).unwrap_or(&ecu_fallback);

    let mut lines: Vec<String> = Vec::new();
    lines.push("<?xml version=\"1.0\" encoding=\"utf-8\"?>".to_string());
    lines.push(format!(
        "<CafdDefinition schemaVersion=\"2\" ecu={} cafdId=\"{cid}\" mainVersion=\"{main}\" subVersion=\"{sub}\" patchVersion=\"{patch}\" source=\"cafd_defs.sqlite\">",
        xml_quoteattr(ecu_str)
    ));

    let mut vals: HashMap<i64, Vec<(i64, String, bool, String, Option<String>)>> = HashMap::new();
    {
        let mut stmt = con.prepare(
            "SELECT v.func_pk, v.idx, v.hex, v.is_default, v.label, r.raw \
             FROM val v JOIN func f ON f.pk=v.func_pk LEFT JOIN rule r ON r.id=v.rule_id \
             WHERE f.cafd_pk=? ORDER BY v.func_pk, v.idx",
        )?;
        let rows = stmt.query_map([cpk], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, Option<i64>>(3)?.unwrap_or(0) != 0,
                r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                r.get::<_, Option<String>>(5)?,
            ))
        })?;
        for row_res in rows {
            let (fpk, idx, hx, is_def, label, raw) = row_res?;
            vals.entry(fpk)
                .or_default()
                .push((idx, hx, is_def, label, raw));
        }
    }

    let mut cur_dg: Option<i64> = None;
    let mut n_f: usize = 0;

    {
        let mut stmt = con.prepare(
            "SELECT d.pk, d.address, d.name, f.pk, f.name, f.start, f.end, f.mask, f.hint, f.comment \
             FROM func f JOIN datagroup d ON d.pk=f.dg_pk WHERE f.cafd_pk=? ORDER BY f.pk",
        )?;
        let rows = stmt.query_map([cpk], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
            ))
        })?;

        for row_res in rows {
            let (dpk, addr, gname, fpk, name, st, en, mask, hint, comment) = row_res?;
            if cur_dg != Some(dpk) {
                if cur_dg.is_some() {
                    lines.push("  </Group>".to_string());
                }
                let g_fallback = format!("Group_{addr}");
                let gn = gname
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&g_fallback);
                lines.push(format!("  <Group id=\"{addr}\" name={}>", xml_quoteattr(gn)));
                cur_dg = Some(dpk);
            }

            let vs = vals.get(&fpk).map(Vec::as_slice).unwrap_or(&[]);
            let fa_idx: Option<i64> = fp.and_then(|fp_map| {
                let matched = vs
                    .iter()
                    .find(|(_, _, is_def, _, raw)| {
                        !is_def && rules::eval_rule(raw.as_deref(), fp_map, None) == Some(true)
                    })
                    .map(|(i, ..)| *i);
                matched.or_else(|| vs.iter().find(|(_, _, is_def, ..)| *is_def).map(|(i, ..)| *i))
            });

            let driven = hint
                .as_deref()
                .filter(|h| !h.is_empty())
                .map(|h| format!("driven by {h}"));
            let mut cmt_parts: Vec<&str> = Vec::new();
            if let Some(c) = comment.as_deref().filter(|s| !s.is_empty()) {
                cmt_parts.push(c);
            }
            if let Some(ref d) = driven {
                cmt_parts.push(d.as_str());
            }
            let cmt = cmt_parts.join(" | ");

            lines.push(format!(
                "    <Function name={} start=\"{st}\" end=\"{en}\" mask={} comment={}>",
                xml_quoteattr(&name),
                xml_quoteattr(&mask),
                xml_quoteattr(&cmt)
            ));
            for (i, hx, _d, lab, _raw) in vs {
                let label_out = if fa_idx == Some(*i) {
                    format!("* {lab}")
                } else {
                    lab.clone()
                };
                lines.push(format!(
                    "      <Value idx=\"{i}\" code=\"{hx}\" label={} />",
                    xml_quoteattr(&label_out)
                ));
            }
            lines.push("    </Function>".to_string());
            n_f += 1;
        }
    }

    if cur_dg.is_some() {
        lines.push("  </Group>".to_string());
    }
    lines.push("</CafdDefinition>".to_string());

    let mut content = lines.join("\r\n");
    content.push_str("\r\n");
    let path = out_dir.join(format!("CAFD_{cid}_{ver}.xml"));
    fs::write(&path, content.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(n_f)
}

/// Write `FP_<series>.xml` (UTF-8, CRLF) from the DB's `crit` table and `data\fp_categories.tsv`.
pub fn write_fp_definition(
    con: &Connection,
    data_dir: &Path,
    series: &str,
    out_dir: &Path,
) -> Result<()> {
    let mut cats: BTreeMap<i64, String> = BTreeMap::new();
    let cat_path = data_dir.join("fp_categories.tsv");
    if let Ok(text) = fs::read_to_string(&cat_path) {
        for line in text.lines() {
            let trimmed = line.trim_end_matches('\r');
            if !trimmed.starts_with('#') {
                if let Some((k, rest)) = trimmed.split_once('\t') {
                    let v = rest.split('\t').next().unwrap_or("");
                    if let Ok(cat_num) = k.parse::<i64>() {
                        cats.insert(cat_num, v.to_string());
                    }
                }
            }
        }
    }

    let mut by: BTreeMap<i64, Vec<(i64, String)>> = BTreeMap::new();
    {
        let mut stmt = con.prepare("SELECT val, cat, label FROM crit ORDER BY cat, val")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            ))
        })?;
        for row_res in rows {
            let (val, cat, label) = row_res?;
            by.entry(cat).or_default().push((val, label));
        }
    }

    let mut all_cats: BTreeSet<i64> = by.keys().copied().collect();
    all_cats.extend(cats.keys().copied());

    let mut lines: Vec<String> = Vec::new();
    lines.push("<?xml version=\"1.0\" encoding=\"utf-8\"?>".to_string());
    lines.push(format!(
        "<FpDefinition mainSeries=\"{series}\" source=\"cafd_defs\">"
    ));
    for cat in all_cats {
        let cname = cats.get(&cat).map(String::as_str).unwrap_or("");
        lines.push(format!(
            "  <Category val=\"{cat}\" name={}>",
            xml_quoteattr(cname)
        ));
        if let Some(crits) = by.get(&cat) {
            for (val, label) in crits {
                lines.push(format!(
                    "    <Crit val=\"{val}\" name={} />",
                    xml_quoteattr(label)
                ));
            }
        }
        lines.push("  </Category>".to_string());
    }
    lines.push("</FpDefinition>".to_string());

    let mut content = lines.join("\r\n");
    content.push_str("\r\n");
    let out_path = out_dir.join(format!("FP_{series}.xml"));
    fs::write(&out_path, content.as_bytes())
        .with_context(|| format!("failed to write {}", out_path.display()))?;
    Ok(())
}

/// Export selected CAFD definitions + `FP_<series>.xml` from `args.db` to `args.out_dir`.
/// Returns `(exported_versions, total_functions)`.
pub fn export_db(
    paths: &Paths,
    args: &ExportArgs,
    out: &mut impl FnMut(&str),
) -> Result<(usize, usize)> {
    if !args.db.exists() {
        bail!("no DB at {}: build it first", args.db.display());
    }
    fs::create_dir_all(&args.out_dir)?;

    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let con = Connection::open_with_flags(&args.db, flags)
        .with_context(|| format!("failed to open DB {}", args.db.display()))?;
    let fp = match args.fp.as_deref() {
        Some(p) => Some(load_fp(p)?),
        None => None,
    };

    let rows: Vec<(i64, String, String, Option<String>)> = {
        let mut stmt = con.prepare(
            "SELECT pk, cafd_id, version, ecu FROM cafd ORDER BY cafd_id, main, sub, patch",
        )?;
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

    let mut by: BTreeMap<String, Vec<(i64, String, String, Option<String>)>> = BTreeMap::new();
    for r in rows {
        by.entry(r.1.clone()).or_default().push(r);
    }

    let mut want = svt_versions(&args.svt);
    // definitions already in the folder: never left with the names of an older export
    want.extend(existing_versions(&args.out_dir));
    want.extend(esys_data_versions(&paths.cfg));
    let mut bc_folders = vec![paths.bc.join("originals"), paths.bc.join("out")];
    if !paths.cfg.bimmercode_backups_dir.is_empty() {
        bc_folders.insert(0, PathBuf::from(&paths.cfg.bimmercode_backups_dir));
    }
    want.extend(backup_versions(&bc_folders));

    let mut pick: Vec<(i64, String, String, Option<String>)> = Vec::new();
    for (cid, lst) in by {
        if let Some(ref ids) = args.ids {
            if !ids.contains(&cid) {
                continue;
            }
        }
        let mut sel: Vec<(i64, String, String, Option<String>)> =
            if args.all || args.latest == 0 || lst.len() <= args.latest {
                lst.clone()
            } else {
                lst[lst.len() - args.latest..].to_vec()
            };
        for r in &lst {
            if want.contains(&(cid.clone(), r.2.clone())) && !sel.iter().any(|x| x.0 == r.0) {
                sel.push(r.clone());
            }
        }
        pick.extend(sel);
    }

    let mut total = 0usize;
    for (idx, (cpk, cid, ver, ecu)) in pick.iter().enumerate() {
        total += export_one(&con, *cpk, cid, ver, ecu.as_deref(), &args.out_dir, fp.as_ref())?;
        let n = idx + 1;
        if n % 100 == 0 {
            out(&format!("  {n}/{}", pick.len()));
        }
    }

    let series: String = con
        .query_row("SELECT v FROM meta WHERE k='series'", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap_or_else(|_| paths.cfg.series.clone());
    write_fp_definition(&con, &paths.data, &series, &args.out_dir)?;
    out(&format!(
        "exported {} CAFD versions ({total} functions) + FP_{series}.xml -> {}",
        pick.len(),
        args.out_dir.display()
    ));
    Ok((pick.len(), total))
}

#[cfg(test)]
mod existing_versions_tests {
    use super::existing_versions;
    use std::collections::HashSet;

    #[test]
    fn definitions_in_the_folder_are_picked_again() {
        let d = tempfile::tempdir().unwrap();
        for n in [
            "CAFD_00006DF0_026_004_002.xml",
            "CAFD_000043af_016_020_000.xml",
            "FP_G020.xml",
            "CAFD_00006DF0.xml",
            "CAFD_00006DF0_026_004_002.xml.bak",
            "notes.txt",
        ] {
            std::fs::write(d.path().join(n), "").unwrap();
        }
        let want: HashSet<(String, String)> = [
            ("00006DF0".to_string(), "026_004_002".to_string()),
            ("000043AF".to_string(), "016_020_000".to_string()),
        ]
        .into();
        assert_eq!(existing_versions(d.path()), want);
        assert!(existing_versions(&d.path().join("missing")).is_empty());
    }
}
