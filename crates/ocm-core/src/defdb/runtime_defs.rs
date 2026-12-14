//! On-demand CAFD definition building (`ocm/runtime_defs.py`).
//!
//! Uses an in-memory SQLite DB with the exact same `SCHEMA`, `ingest`, `INDEXES`,
//! `load_all_names`, `cheat_import::collect`, `refresh_ecus`, `relabel`, and `export_one`
//! pipeline as a full build so on-demand XMLs are byte-identical to full-build exports.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Result};
use rusqlite::Connection;

use crate::config::{self, Paths};
use crate::esys;

use super::cafd_xml;
use super::cheat_import;
use super::crits;
use super::export;
use super::overrides::{self, OverrideRow};
use super::relabel;
use super::schema;
use super::BuildArgs;

/// Decrypt only the configured series' FA->FP mapping (`fafp_<series>.xml`) if it does not
/// exist yet, using `decrypt.js` with `limit=0` and filter `"-"` into a throw-away directory.
/// Returns `true` when this call made it.
pub fn ensure_fafp(paths: &Paths, out: &mut impl FnMut(&str)) -> Result<bool> {
    if paths.fafp.exists() || paths.cfg.esys_dir.is_empty() {
        return Ok(false);
    }
    fs::create_dir_all(&paths.logs)?;
    let tmp = paths.workspace.join("cafd_cache").join("_fafp_only");
    out("Reading the FA->FP mapping from your psdzdata (once)...");
    let script = paths.esys_scripts.join("decrypt.js");
    let args = vec![
        tmp.to_string_lossy().into_owned(),
        paths.cfg.series.clone(),
        paths.fafp.to_string_lossy().into_owned(),
        "0".to_string(),
        "-".to_string(),
    ];
    let log_path = paths.logs.join("decrypt.log");
    let _ = esys::run_script(paths, &script, &args, Some(&log_path), |line| out(line))?;
    let _ = fs::remove_dir_all(&tmp);
    Ok(paths.fafp.exists())
}

/// Build and export definitions for `files` in an in-memory SQLite DB using the exact full-build
/// labelling pipeline. Returns the number of exported `<Function>` elements.
pub fn build_on_demand(
    paths: &Paths,
    args: &BuildArgs,
    files: &[(String, i64, i64, i64, PathBuf)],
    write_fp: bool,
    out: &mut impl FnMut(&str),
) -> Result<usize> {
    let crit_map = crits::load_crits(args, out)?;
    let mut con = Connection::open_in_memory()?;
    con.execute_batch(schema::SCHEMA)?;
    con.execute("INSERT INTO meta VALUES('series', ?)", [&args.series])?;
    cafd_xml::ingest(&mut con, files, &args.series, false, out)?;
    con.execute_batch(schema::INDEXES)?;

    let mut rows = overrides::load_all_names(args);
    let sheets = cheat_import::sheet_files(paths, None);
    if !sheets.is_empty() {
        let (crow, _) = cheat_import::collect(&con, &sheets, out)?;
        for r in crow {
            rows.push(OverrideRow {
                cafd_id: r.cafd_id,
                address: r.address,
                start: Some(r.start),
                end: Some(r.end),
                mask: if r.mask.is_empty() {
                    None
                } else {
                    Some(r.mask)
                },
                value_hex: if r.value_hex.is_empty() {
                    None
                } else {
                    Some(r.value_hex)
                },
                name: r.name,
                comment: if r.comment.is_empty() {
                    None
                } else {
                    Some(r.comment)
                },
                source: "cheatsheet".to_string(),
                ver_min: None,
                ver_max: None,
            });
        }
    }
    overrides::insert_overrides(&mut con, &rows)?;

    let ctx = match args.context.as_deref() {
        Some(p) if p != Path::new("none") && p.exists() => Some(crits::load_fp(p)?),
        _ => None,
    };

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

    fs::create_dir_all(&paths.generated)?;
    let cafds: Vec<(i64, String, String, Option<String>)> = {
        let mut stmt = con.prepare("SELECT pk, cafd_id, version, ecu FROM cafd ORDER BY pk")?;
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

    let mut total_fns = 0usize;
    for (cpk, cid, ver, ecu) in cafds {
        total_fns += export::export_one(
            &con,
            cpk,
            &cid,
            &ver,
            ecu.as_deref(),
            &paths.generated,
            None,
        )?;
        out(&format!("wrote CAFD_{cid}_{ver}.xml"));
    }
    if write_fp {
        export::write_fp_definition(&con, &args.data_dir, &args.series, &paths.generated)?;
        out(&format!("wrote FP_{}.xml", args.series));
    }
    Ok(total_fns)
}

fn norm_abs_path(p: &Path) -> String {
    let abs = fs::canonicalize(p).unwrap_or_else(|_| {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(p))
                .unwrap_or_else(|_| p.to_path_buf())
        }
    });
    let s = abs.to_string_lossy();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    if cfg!(windows) {
        stripped.replace('/', "\\").to_ascii_lowercase()
    } else {
        stripped.to_string()
    }
}

/// CLI entrypoint logic for `runtime_defs` (`<files...>`, `--all`, `--prepare`, `--series`, `--esys-dir`).
pub fn run_runtime_defs(
    root: &Path,
    files: &[PathBuf],
    all: bool,
    prepare: bool,
    series_opt: Option<&str>,
    esys_dir_opt: Option<&str>,
    out: &mut impl FnMut(&str),
) -> Result<()> {
    let mut cfg = config::load(root)?;
    if let Some(s) = series_opt {
        if !s.is_empty() {
            cfg.series = s.to_ascii_uppercase();
        }
    }
    if let Some(ed) = esys_dir_opt {
        if !ed.is_empty() {
            cfg.esys_dir = ed.to_string();
        }
    }
    let paths = Paths::new(root, cfg);
    let rdir = paths.runtime_dir();

    let mut args = BuildArgs::from_paths(&paths);
    args.cache = rdir.clone();
    args.cheat_names = None;

    let t0 = Instant::now();
    let fp_path = paths.generated.join(format!("FP_{}.xml", args.series));
    if prepare {
        if ensure_fafp(&paths, out)? {
            // The mapping didn't exist until now: what was made without it has no option codes in its labels
            // (e.g. decrypt.js couldn't save it in an install path with a space). Remake the FP labels and the
            // definitions E-Sys made on demand, before E-Sys starts. Same as runtime_defs.py.
            if fp_path.exists() {
                fs::remove_file(&fp_path)?;
            }
            let cached = cafd_xml::cache_files(&rdir);
            build_on_demand(&paths, &args, &cached, true, out)?;
            super::pipeline::record_series(&paths, &args.series, "on_demand")?;
            out(&format!(
                "option codes added to FP_{}.xml and {} on-demand definition(s)",
                args.series,
                cached.len()
            ));
        } else if !fp_path.exists() {
            build_on_demand(&paths, &args, &[], true, out)?;
        }
        return Ok(());
    }

    let mut cached = cafd_xml::cache_files(&rdir);
    if !all {
        let want: HashSet<String> = files.iter().map(|p| norm_abs_path(p)).collect();
        cached.retain(|(_, _, _, _, p)| want.contains(&norm_abs_path(p)));
    }
    if cached.is_empty() {
        bail!("nothing to do: no matching CAFDs in {}", rdir.display());
    }

    let nf = build_on_demand(&paths, &args, &cached, !fp_path.exists(), out)?;
    out(&format!(
        "{} CAFD version(s), {nf} functions in {:.1}s",
        cached.len(),
        t0.elapsed().as_secs_f64()
    ));
    Ok(())
}
