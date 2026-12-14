//! Definition build orchestration, freshness stamp, on-demand refresh, and Backup Editor DB wiring.
//!
//! Direct 1:1 port of `ocm/pipeline.py` (running all build/relabel/export/cheat-import steps
//! in-process in Rust; only `decrypt.js` runs through `esys::run_script`), plus
//! [`ensure_backup_defs`] wiring `crate::bimmercode::ensure_defs` to `decrypt.js` + `build_full_db`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::bimmercode::{self, BcPaths};
use crate::check_names::{self, CheckResult};
use crate::config::{self, Paths};
use crate::esys;
use crate::manifest;

use super::cafd_xml;
use super::cheat_import;
use super::crits;
use super::export::{self, ExportArgs};
use super::overrides;
use super::relabel;
use super::runtime_defs;
use super::schema;
use super::BuildArgs;

/// Stamp filename written in `workspace/` after every build or Apply names run.
pub const STAMP: &str = "definitions_made_with.json";

/// Contents of `workspace\definitions_made_with.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub launcher: String,
    pub definitions: String,
}

/// Current launcher + definitions manifest stamp for `root`.
pub fn current_stamp(root: &Path) -> Stamp {
    let def_path = root.join("definitions.json");
    Stamp {
        launcher: config::app_version(root),
        definitions: manifest::load(&def_path).version,
    }
}

/// Read `workspace\definitions_made_with.json`, returning `None` if missing or unreadable.
pub fn load_stamp(paths: &Paths) -> Option<Stamp> {
    let raw = fs::read_to_string(paths.workspace.join(STAMP)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Write `workspace\definitions_made_with.json` with [`current_stamp`].
pub fn save_stamp(paths: &Paths) -> Result<()> {
    fs::create_dir_all(&paths.workspace)?;
    let stamp = current_stamp(&paths.root);
    let json = serde_json::to_string(&stamp)?;
    fs::write(paths.workspace.join(STAMP), json)?;
    Ok(())
}

/// Main series with CAFDs E-Sys labelled on demand (`workspace\runtime_cafd\<series>\*.xml.gz`),
/// sorted alphabetically.
pub fn on_demand_series(paths: &Paths) -> Vec<String> {
    let root = paths.workspace.join("runtime_cafd");
    let Ok(rd) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut series = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        let has_gz = fs::read_dir(&p)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.ends_with(".xml.gz"))
            });
        if has_gz {
            series.push(name);
        }
    }
    series.sort();
    series
}

/// What each main series' definitions were made with, kept apart from [`STAMP`] (launchers up to 3.0.1 compare
/// `STAMP` as a whole, so extra keys there would make them refresh on every start). Apply names relabels the DB of
/// the configured series only, so a DB of another series stayed on its old names for good once `STAMP` was current
/// (found 2026-12-14: a G020 DB from before the realign rework survived a refresh run while G001 was configured).
/// Definitions made before the series' FA->FP mapping existed have no option codes in their labels; they are remade
/// once it exists. Same file and rules as `ocm/pipeline.py`.
pub const SERIES_STAMP: &str = "definitions_by_series.json";

/// One part (`db` or `on_demand`) of a series in [`SERIES_STAMP`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SeriesRecord {
    #[serde(default)]
    pub launcher: String,
    #[serde(default)]
    pub definitions: String,
    #[serde(default)]
    pub fafp: bool,
}

/// A series' entry in [`SERIES_STAMP`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SeriesEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db: Option<SeriesRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_demand: Option<SeriesRecord>,
}

/// `workspace\cafd_cache\fafp_<series>.xml`.
pub fn fafp_path(paths: &Paths, series: &str) -> PathBuf {
    paths.workspace.join("cafd_cache").join(format!("fafp_{series}.xml"))
}

/// Read [`SERIES_STAMP`]; missing or unreadable means empty (every series counts as stale once).
pub fn load_series_stamp(paths: &Paths) -> BTreeMap<String, SeriesEntry> {
    fs::read_to_string(paths.workspace.join(SERIES_STAMP))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Note that `part` (`"db"` or `"on_demand"`) of `series` was just made with the installed launcher and definitions.
pub fn record_series(paths: &Paths, series: &str, part: &str) -> Result<()> {
    let mut data = load_series_stamp(paths);
    let cur = current_stamp(&paths.root);
    let rec = SeriesRecord {
        launcher: cur.launcher,
        definitions: cur.definitions,
        fafp: fafp_path(paths, series).exists(),
    };
    let entry = data.entry(series.to_string()).or_default();
    match part {
        "db" => entry.db = Some(rec),
        _ => entry.on_demand = Some(rec),
    }
    fs::create_dir_all(&paths.workspace)?;
    fs::write(paths.workspace.join(SERIES_STAMP), serde_json::to_string(&data)?)?;
    Ok(())
}

fn made_with(rec: Option<&SeriesRecord>, cur: &Stamp, fafp_exists: bool) -> bool {
    rec.is_some_and(|r| {
        r.launcher == cur.launcher && r.definitions == cur.definitions && (r.fafp || !fafp_exists)
    })
}

/// `(series, "db" | "on_demand")` not made with the installed launcher and definitions, or made before the series'
/// FA->FP mapping existed. Only the configured series' DB counts: Apply names can relabel only that one.
pub fn stale_series(paths: &Paths) -> Vec<(String, &'static str)> {
    let cur = current_stamp(&paths.root);
    let data = load_series_stamp(paths);
    let mut out = Vec::new();
    let s = paths.cfg.series.clone();
    if paths.db.exists()
        && !made_with(
            data.get(&s).and_then(|e| e.db.as_ref()),
            &cur,
            fafp_path(paths, &s).exists(),
        )
    {
        out.push((s, "db"));
    }
    for t in on_demand_series(paths) {
        if !made_with(
            data.get(&t).and_then(|e| e.on_demand.as_ref()),
            &cur,
            fafp_path(paths, &t).exists(),
        ) {
            out.push((t, "on_demand"));
        }
    }
    out
}

/// Return `true` when either a series definition DB or any on-demand CAFD exists.
pub fn has_definitions(paths: &Paths) -> bool {
    paths.db.exists() || !on_demand_series(paths).is_empty()
}

/// Return `true` when definitions exist and were built by another launcher or definitions version
/// (or before OpenLauncher wrote `definitions_made_with.json`), or some series' definitions are stale
/// (see [`SERIES_STAMP`]).
pub fn needs_refresh(paths: &Paths) -> bool {
    has_definitions(paths)
        && (load_stamp(paths).as_ref() != Some(&current_stamp(&paths.root))
            || !stale_series(paths).is_empty())
}

/// Decrypt all CAFDs + FA->FP mapping for the configured series via headless `decrypt.js`.
pub fn decrypt(paths: &Paths, out: &mut impl FnMut(&str)) -> Result<()> {
    out(&format!(
        "== Decrypting {} CAFDs from your psdzdata with E-Sys's PsdZ (first run: can take a while)",
        paths.cfg.series
    ));
    fs::create_dir_all(&paths.logs)?;
    let script = paths.esys_scripts.join("decrypt.js");
    let log_path = paths.logs.join("decrypt.log");
    let args = vec![
        paths.cache.to_string_lossy().into_owned(),
        paths.cfg.series.clone(),
        paths.fafp.to_string_lossy().into_owned(),
    ];
    let rc = esys::run_script(paths, &script, &args, Some(&log_path), |line| out(line))?;
    if let Some(note) = decrypt_outcome(rc, &log_path)? {
        out(&note);
    }
    Ok(())
}

/// What a `decrypt.js` exit code means for the step: `Ok(None)` all decrypted, `Ok(Some(note))` some files failed
/// but the rest was written (keep going, the next run retries them), `Err` the run itself failed.
pub fn decrypt_outcome(rc: i32, log_path: &Path) -> Result<Option<String>> {
    match rc {
        0 => Ok(None),
        esys::DECRYPT_SOME_FAILED => Ok(Some(format!(
            "Some CAFD files could not be decrypted (ERR lines in {}); building with the rest. \
             The next build tries them again.",
            log_path.display()
        ))),
        _ => bail!("decrypt failed (exit {rc}); see {}", log_path.display()),
    }
}

/// Return `true` when local or contributed cheat sheets exist.
pub fn has_cheats(paths: &Paths) -> bool {
    !paths.cfg.cheat_sheets_dir.is_empty() || !paths.contributed_xmls("cheatsheet").is_empty()
}

/// Import cheat sheets against `paths.db` and write `workspace\names_cheats.tsv`.
pub fn cheats(paths: &Paths, out: &mut impl FnMut(&str)) -> Result<()> {
    if !has_cheats(paths) {
        return Ok(());
    }
    out("== Importing cheat sheets (contributed + your local folder)");
    let files = cheat_import::sheet_files(paths, None);
    if files.is_empty() {
        return Ok(());
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let con = Connection::open_with_flags(&paths.db, flags)
        .with_context(|| format!("failed to open DB {}", paths.db.display()))?;
    let (rows, stats) = cheat_import::collect(&con, &files, out)?;
    cheat_import::write_names_cheats(&paths.cheat_names, &rows)?;
    let nf = rows
        .iter()
        .filter(|r| r.value_hex.is_empty() && !r.name.is_empty())
        .count();
    let nc = rows
        .iter()
        .filter(|r| r.value_hex.is_empty() && r.name.is_empty())
        .count();
    let nv = rows.iter().filter(|r| !r.value_hex.is_empty()).count();
    out(&format!(
        "{nf} BMW function names + {nc} description-only comments + {nv} value names -> {}",
        paths.cheat_names.display()
    ));
    for (src, [n, m, named, bad]) in stats {
        if m > 0 {
            out(&format!(
                "  {src:<20} {n:5} entries, {m:4} match the DB, {named:4} with BMW name, \
                 {bad} rejected (function/value not in any version)"
            ));
        }
    }
    Ok(())
}

fn log_crits_summary(
    crits: &std::collections::HashMap<i64, crits::CritRecord>,
    out: &mut impl FnMut(&str),
) {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for c in crits.values() {
        *counts.entry(c.source.as_str()).or_insert(0) += 1;
    }
    let breakdown = counts
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ");
    out(&format!("{} FP criteria labelled: {breakdown}", crits.len()));
}

fn log_overrides_summary(
    args: &BuildArgs,
    overrides: &[overrides::OverrideRow],
    out: &mut impl FnMut(&str),
) {
    let mut msg = format!(
        "{} name rows from {} names files, {} sheet-name files, {} definition XMLs",
        overrides.len(),
        args.names.len(),
        args.sheet_names.len(),
        args.definitions.len()
    );
    if args.cheat_names.as_deref().is_some_and(Path::exists) {
        msg.push_str(", cheat sheets");
    }
    if args.my_names.as_deref().is_some_and(Path::exists) {
        msg.push_str(", my_names.tsv");
    }
    out(&msg);
}

/// Build a full SQLite definition DB from `args.cache` into `args.out` via `<out>.tmp` + VACUUM +
/// atomic replace. Direct in-process port of `build_defdb.py::main()` (full build).
pub fn build_full_db(args: &BuildArgs, out: &mut impl FnMut(&str)) -> Result<()> {
    let crit_map = crits::load_crits(args, out)?;
    log_crits_summary(&crit_map, out);
    let override_rows = overrides::load_all_names(args);
    log_overrides_summary(args, &override_rows, out);

    let files = cafd_xml::cache_files(&args.cache);
    if files.is_empty() {
        bail!(
            "no decrypted CAFDs in {}: run the decrypt step first",
            args.cache.display()
        );
    }
    if let Some(parent) = args.out.parent() {
        fs::create_dir_all(parent)?;
    }
    let unique_ids: BTreeSet<&str> = files.iter().map(|f| f.0.as_str()).collect();
    out(&format!(
        "{} CAFD files, {} ids",
        files.len(),
        unique_ids.len()
    ));

    let tmp = PathBuf::from(format!("{}.tmp", args.out.display()));
    if tmp.exists() {
        let _ = fs::remove_file(&tmp);
    }

    {
        let mut con = Connection::open(&tmp)
            .with_context(|| format!("failed to create {}", tmp.display()))?;
        con.execute_batch("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;")?;
        con.execute_batch(schema::SCHEMA)?;
        {
            let tx = con.transaction()?;
            tx.execute(
                "INSERT INTO meta VALUES('series', ?)",
                [args.series.as_str()],
            )?;
            tx.execute(
                "INSERT INTO meta VALUES('cache', ?)",
                [args.cache.to_string_lossy().as_ref()],
            )?;
            tx.execute(
                "INSERT INTO meta VALUES('fafp', ?)",
                [args
                    .fafp
                    .as_deref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default()],
            )?;
            tx.commit()?;
        }

        cafd_xml::ingest(&mut con, &files, &args.series, true, out)?;
        con.execute_batch(schema::INDEXES)?;
        overrides::insert_overrides(&mut con, &override_rows)?;

        let ctx_label = args
            .context
            .as_deref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "none".to_string());
        let ctx = match args.context.as_deref() {
            Some(p) if p != Path::new("none") && p.exists() => Some(crits::load_fp(p)?),
            _ => None,
        };
        con.execute("INSERT OR REPLACE INTO meta VALUES('context', ?)", [ctx_label])?;

        relabel::refresh_ecus(
            &mut con,
            &args.data_dir,
            &args.svt,
            args.mapping.as_deref(),
            out,
        )?;
        relabel::relabel(
            &mut con,
            &crit_map,
            &args.series,
            ctx.as_ref(),
            Some(&args.cache),
            Some(&args.untrimmed_dir),
            out,
        )?;
        con.execute_batch("VACUUM;")?;
    }

    if args.out.exists() {
        let _ = fs::remove_file(&args.out);
    }
    fs::rename(&tmp, &args.out)
        .with_context(|| format!("failed to move {} -> {}", tmp.display(), args.out.display()))?;
    out(&format!("wrote {}", args.out.display()));
    Ok(())
}

/// Recompute labels, overrides, untrimmed packs, and ECUs in an existing definition DB.
/// Direct in-process port of `build_defdb.py --relabel`.
pub fn relabel_existing_db(args: &BuildArgs, out: &mut impl FnMut(&str)) -> Result<()> {
    if !args.out.exists() {
        bail!("no DB at {}: run a full build first", args.out.display());
    }
    let crit_map = crits::load_crits(args, out)?;
    log_crits_summary(&crit_map, out);
    let override_rows = overrides::load_all_names(args);
    log_overrides_summary(args, &override_rows, out);

    let mut con = Connection::open(&args.out)
        .with_context(|| format!("failed to open DB {}", args.out.display()))?;
    schema::ensure_override_columns(&con)?;
    con.execute("DELETE FROM name_override", [])?;
    overrides::insert_overrides(&mut con, &override_rows)?;

    let ctx_label = args
        .context
        .as_deref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "none".to_string());
    let ctx = match args.context.as_deref() {
        Some(p) if p != Path::new("none") && p.exists() => Some(crits::load_fp(p)?),
        _ => None,
    };
    con.execute(
        "INSERT OR REPLACE INTO meta VALUES('context', ?)",
        params![ctx_label],
    )?;

    relabel::refresh_ecus(
        &mut con,
        &args.data_dir,
        &args.svt,
        args.mapping.as_deref(),
        out,
    )?;
    relabel::relabel(
        &mut con,
        &crit_map,
        &args.series,
        ctx.as_ref(),
        Some(&args.cache),
        Some(&args.untrimmed_dir),
        out,
    )?;
    out(&format!("relabelled {} context: {ctx_label}", args.out.display()));
    Ok(())
}

/// Rebuild all on-demand definitions for every series in `series`.
pub fn relabel_on_demand(
    paths: &Paths,
    series: &[String],
    out: &mut impl FnMut(&str),
) -> Result<()> {
    for s in series {
        out(&format!(
            "== Relabelling the {s} CAFDs E-Sys labelled on demand"
        ));
        // An FP_<series>.xml made before the series' FA->FP mapping existed is remade too (runtime-defs writes it
        // when it is missing).
        if fafp_path(paths, s).exists() {
            let made_with_fafp = load_series_stamp(paths)
                .get(s)
                .and_then(|e| e.on_demand.as_ref())
                .is_some_and(|r| r.fafp);
            let fp = paths.workspace.join("definitions").join(s).join(format!("FP_{s}.xml"));
            if !made_with_fafp && fp.exists() {
                fs::remove_file(&fp)?;
            }
        }
        runtime_defs::run_runtime_defs(&paths.root, &[], true, false, Some(s), None, out)?;
        record_series(paths, s, "on_demand")?;
    }
    Ok(())
}

/// Run either a full definition build (`full = true`) or Apply names (`full = false`).
/// Exact port of `ocm/pipeline.py::build`, executing in-process in Rust.
pub fn build(paths: &Paths, full: bool, out: &mut impl FnMut(&str)) -> Result<()> {
    let args = BuildArgs::from_paths(paths);
    if full || paths.db.exists() {
        if full {
            decrypt(paths, out)?;
            out("== Building the definition DB (includes the names files)");
            build_full_db(&args, out)?;
        }
        if !full || has_cheats(paths) {
            cheats(paths, out)?;
            out("== Applying names");
            relabel_existing_db(&args, out)?;
        }
        out("== Exporting E-Sys definitions");
        let exp_args = ExportArgs::from_paths(paths);
        export::export_db(paths, &exp_args, out)?;
        record_series(paths, &paths.cfg.series, "db")?;
    } else if on_demand_series(paths).is_empty() {
        out("Nothing to apply names to yet: open a CAFD in E-Sys started by OpenLauncher first.");
        out("Done.");
        return Ok(());
    }
    let od = on_demand_series(paths);
    relabel_on_demand(paths, &od, out)?;
    save_stamp(paths)?;
    out("Done.");
    Ok(())
}

/// Apply installed names to existing definitions after a launcher or definitions update,
/// or just record the stamp if no definitions exist yet.
pub fn refresh(paths: &Paths, out: &mut impl FnMut(&str)) -> Result<()> {
    if has_definitions(paths) {
        out("== Applying the installed names to your definitions");
        build(paths, false, out)?;
    } else {
        save_stamp(paths)?;
    }
    Ok(())
}

/// Run contribution checks across `names/` and `definitions/`.
pub fn check(paths: &Paths, out: &mut impl FnMut(&str)) -> Result<CheckResult> {
    check_names::check_repo(&paths.root, None, |line| out(line))
}

/// Build a [`BcPaths`] from OpenLauncher's [`Paths`].
pub fn bc_paths_from(paths: &Paths) -> BcPaths {
    let mut bc = BcPaths::new(&paths.workspace);
    if !paths.cfg.bimmercode_backups_dir.is_empty() {
        bc.src = Some(PathBuf::from(&paths.cfg.bimmercode_backups_dir));
    }
    if !paths.psdzdata.as_os_str().is_empty() {
        bc.psdzdata = Some(paths.psdzdata.clone());
    }
    if paths.fafp.exists() {
        bc.fafp = Some(paths.fafp.clone());
    }
    bc.ista_db = paths.cfg.ista_db.clone();
    bc.context = paths.cfg.context.clone();
    bc.inputs = vec![
        paths.names.clone(),
        paths.contrib.clone(),
        paths.data.clone(),
        paths.my_names.clone(),
        paths.cheat_names.clone(),
    ];
    let ex = paths.root.join("docs").join("EXAMPLE_edits.tsv");
    if ex.exists() {
        bc.example_edits = Some(ex);
    }
    bc
}

/// Ensure the Backup Editor's definition DB (`workspace\cafd_defs_backups.sqlite`) is built and
/// up to date by wiring `bimmercode::ensure_defs` to `esys::run_script("decrypt.js")` and
/// [`build_full_db`].
pub fn ensure_backup_defs(
    paths: &Paths,
    out: &mut impl FnMut(&str),
) -> Result<BTreeSet<(String, String)>> {
    let bc = bc_paths_from(paths);
    bimmercode::ensure_defs(
        &bc,
        |missing, bcache| {
            fs::create_dir_all(&paths.logs)?;
            let filter_csv = missing
                .iter()
                .map(|(c, v)| format!("{}.caf.{v}", c.to_ascii_lowercase()))
                .collect::<Vec<_>>()
                .join(",");
            let script = paths.esys_scripts.join("decrypt.js");
            let log_path = paths.logs.join("decrypt_backups.log");
            let script_args = vec![
                bcache.to_string_lossy().into_owned(),
                "ALL".to_string(),
                String::new(),
                "0".to_string(),
                filter_csv,
            ];
            let rc = esys::run_script(paths, &script, &script_args, Some(&log_path), |_| {})?;
            // some versions failed: build the others (they stay missing and are tried again next time)
            decrypt_outcome(rc, &log_path)?;
            Ok(())
        },
        |bcache, tmp_db| {
            let mut args = BuildArgs::from_paths(paths);
            args.cache = bcache.to_path_buf();
            args.out = tmp_db.to_path_buf();
            args.fafp = if paths.fafp.exists() {
                Some(paths.fafp.clone())
            } else {
                None
            };
            build_full_db(&args, &mut |_| {})
        },
        |line| out(line),
    )
}
