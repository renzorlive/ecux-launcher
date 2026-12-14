//! Unified CLI subcommands for OpenLauncher.
//!
//! Replaces the individual Python CLI entrypoints (`ocm/runtime_defs.py`, `ocm/pipeline.py`,
//! `ocm/esys.py`, `ocm/build_defdb.py`, `ocm/export_defs.py`, `ocm/cheat_import.py`,
//! `ocm/check_names.py`, `ocm/defs_manifest.py`, `ocm/updater.py`, `ocm/untrimmed.py`,
//! `ocm/bc_tool.py`, `ocm/cod_import.py`, `ocm/defdb.py`) behind a single native binary.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};

use ocm_core::bimmercode::{self, Backup};
use ocm_core::check_names;
use ocm_core::config::{self, Paths};
use ocm_core::defdb::{
    cheat_import, export, pipeline, query, runtime_defs, BuildArgs, ExportArgs,
};
use ocm_core::esys;
use ocm_core::manifest;
use ocm_core::untrimmed;
use ocm_core::updater;

/// OpenLauncher native CLI & GUI launcher.
///
/// With no subcommand, `main.rs` launches the main OpenLauncher GUI.
#[derive(Debug, Parser)]
#[command(
    name = "OpenLauncher",
    about = "Open CAFD Map - native launcher, definition builder, and BimmerCode tools"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Top-level OpenLauncher subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Launch the BimmerCode Backup Editor GUI
    #[command(alias = "bc-gui")]
    BackupEditor,

    /// Build CAFD definitions on demand (used by the E-Sys labelling agent)
    #[command(alias = "runtime_defs")]
    RuntimeDefs {
        /// Runtime CAFD .xml.gz file(s) saved by the agent
        files: Vec<PathBuf>,
        /// Rebuild every cached runtime CAFD for the series
        #[arg(long)]
        all: bool,
        /// Prepare FA->FP mapping and FP_<series>.xml before starting E-Sys
        #[arg(long)]
        prepare: bool,
        /// Override the configured main series (e.g. G020, F030)
        #[arg(long)]
        series: Option<String>,
        /// Override the configured E-Sys installation directory
        #[arg(long)]
        esys_dir: Option<PathBuf>,
    },

    /// Run full definition build, Apply names, or contribution checks
    Pipeline {
        #[command(subcommand)]
        cmd: PipelineCmd,
    },

    /// Launch E-Sys or run a headless Nashorn script on E-Sys's classpath
    Esys {
        #[command(subcommand)]
        cmd: EsysCmd,
    },

    /// Build or relabel a CAFD definition SQLite database
    #[command(alias = "build_defdb")]
    BuildDefdb {
        /// Recompute labels and overrides in an existing DB without re-parsing CAFDs
        #[arg(long)]
        relabel: bool,
        /// Directory of decrypted CAFD .xml.gz files
        #[arg(long)]
        cache: Option<PathBuf>,
        /// Output SQLite database path
        #[arg(long)]
        out: Option<PathBuf>,
        /// Main series (e.g. G020, F030)
        #[arg(long)]
        series: Option<String>,
        /// Decrypted FA->FP mapping XML path
        #[arg(long)]
        fafp: Option<PathBuf>,
        /// Optional decrypted ISTA DiagDocDb SQLite path
        #[arg(long)]
        ista: Option<PathBuf>,
        /// Reference vehicle FP context filename (in data/contexts/), path, or "none"
        #[arg(long)]
        context: Option<String>,
        /// Extra SVT XML file(s) for ECU-to-CAFD mapping
        #[arg(long)]
        svt: Vec<PathBuf>,
        /// psdzdata/mapping directory for ECU-to-CAFD mapping
        #[arg(long)]
        mapping: Option<PathBuf>,
    },

    /// Export E-Sys agent definition XMLs and FP_<series>.xml from a definition DB
    #[command(alias = "export_defs")]
    ExportDefs {
        /// Source definition SQLite database
        #[arg(long)]
        db: Option<PathBuf>,
        /// Destination directory for exported XML definitions
        #[arg(long)]
        out: Option<PathBuf>,
        /// Export newest N versions per CAFD id (0 = all)
        #[arg(long)]
        latest: Option<usize>,
        /// Export every CAFD version in the DB
        #[arg(long)]
        all: bool,
        /// Comma-separated list of CAFD ids to export
        #[arg(long)]
        ids: Option<String>,
        /// Extra SVT XML file(s) whose CAFD versions should also be exported
        #[arg(long)]
        svt: Vec<PathBuf>,
        /// Vehicle FP XML path (marks the FA-coded value with "* ")
        #[arg(long)]
        fp: Option<PathBuf>,
    },

    /// Import contributed + local FDL cheat sheets into workspace/names_cheats.tsv
    #[command(alias = "cheat_import")]
    CheatImport {
        /// Optional local cheat sheets directory (overrides config.json; "" = none, like cheat_import.py "")
        folder: Option<String>,
    },

    /// Validate community names, contributed XMLs, and untrimmed packs
    #[command(alias = "check_names")]
    CheckNames {
        /// Optional definition SQLite DB to verify names against
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// Inspect, verify, or bump definitions.json
    #[command(alias = "defs_manifest")]
    DefsManifest {
        /// Recompute definitions.json if any shared files changed
        #[arg(long)]
        bump: bool,
        /// Check that definitions.json matches names/, definitions/, and data/
        #[arg(long)]
        check: bool,
    },

    /// Check for or install shared definitions updates from GitHub
    Updater {
        /// Download and install the latest definitions, then refresh local definitions
        #[arg(long)]
        update: bool,
    },

    /// Maintainer tools for untrimmed CAFD name packages
    Untrimmed {
        #[command(subcommand)]
        cmd: UntrimmedCmd,
    },

    /// CLI tools for inspecting, diffing, and editing BimmerCode backups
    #[command(alias = "bc_tool")]
    BcTool {
        #[command(subcommand)]
        cmd: BcToolCmd,
    },

    /// Decode BimmerCode backup timelines, review sheets, and E-Sys .ncd exports
    #[command(alias = "cod_import")]
    CodImport {
        /// Folder containing BimmerCode backups (defaults to bimmercode_backups_dir)
        backups: Option<PathBuf>,
        /// Write change timeline to workspace/bimmercode_changes.tsv
        #[arg(long)]
        sheet: bool,
        /// Import filled-in workspace/bimmercode_changes.tsv into workspace/my_names.tsv
        #[arg(long)]
        apply: bool,
        /// Also export each backup as an E-Sys Motorola S-record .ncd into this folder
        #[arg(long)]
        ncd: Option<PathBuf>,
        /// Vehicle FP XML: also show values differing from FA coding on the first backup
        #[arg(long)]
        fp: Option<PathBuf>,
    },

    /// Read-only queries, rule evaluation, NCD diffs, and SVT comparisons on a definition DB
    Defdb {
        /// Optional definition SQLite DB path (defaults to configured series DB)
        #[arg(long, global = true)]
        db: Option<PathBuf>,
        #[command(subcommand)]
        cmd: DefdbCmd,
    },
}

#[derive(Debug, Subcommand)]
pub enum PipelineCmd {
    /// Decrypt CAFDs, build the definition DB, apply names, and export XML definitions
    Build,
    /// Re-apply names/overrides and re-export existing definitions (no decryption)
    Names,
    /// Run contribution checks across names/ and definitions/
    Check,
}

#[derive(Debug, Subcommand)]
pub enum EsysCmd {
    /// Launch E-Sys with OpenLauncher's Nashorn agent (or --clean for E-Sys.bat)
    Launch {
        /// Clean boot: run E-Sys.bat directly without OpenLauncher's agent
        #[arg(long)]
        clean: bool,
    },
    /// Run a headless Nashorn script on E-Sys's classpath
    Run {
        /// Script path (relative paths resolve against the OpenLauncher root)
        script: PathBuf,
        /// Arguments forwarded after `--` to the Nashorn script
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum UntrimmedCmd {
    /// Pack decrypted untrimmed psdzdata CAFDs into definitions/untrimmed/bmw/
    PackCaf { folder: PathBuf },
    /// Pack E-Sys 3.35.3 CafdDefinition XML dumps into transferred/raw/
    PackDumps { folder: PathBuf },
    /// Pack E-Sys Plus reference TSV dumps into transferred/raw/byindex/
    PackEsysplus { folder: PathBuf },
    /// Pack names from a definition SQLite DB into transferred/raw/
    PackDb {
        db: PathBuf,
        sources: Vec<String>,
    },
    /// Realign E-Sys Plus names onto layouts in one or more definition DBs, then vet
    Realign {
        #[arg(required = true)]
        dbs: Vec<PathBuf>,
        /// Optional comma-separated CAFD ids to limit realignment
        #[arg(long)]
        ids: Option<String>,
    },
    /// Re-vet transferred names against BMW's own untrimmed packages
    Vet { ids: Vec<String> },
    /// Rewrite the v2 / v3.0.0 compatibility pack in definitions/untrimmed/
    Compat { ids: Vec<String> },
    /// Print statistics across all untrimmed package folders
    Stats,
}

#[derive(Debug, Subcommand)]
pub enum BcToolCmd {
    /// Import backups into workspace/bimmercode/originals, ensure defs, and decode
    Init {
        /// Optional source folder of BimmerCode backups (defaults to config.json)
        folder: Option<PathBuf>,
    },
    /// List backups in originals/ and out/
    List,
    /// Display decoded parameters of a backup (with optional substring filter)
    Show {
        /// Backup spec: filename substring, direct path, or latest:<ECU/diag/cafd>
        backup: String,
        /// Optional case-insensitive substring filter
        query: Option<String>,
        /// Optional datagroup address or name filter
        #[arg(long)]
        group: Option<String>,
        /// Include parameter comments
        #[arg(long)]
        comments: bool,
    },
    /// Show allowed values and current value for one parameter in a backup
    Values {
        /// Backup spec: filename substring, direct path, or latest:<ECU/diag/cafd>
        backup: String,
        /// Parameter spec: name, group/name, or addr:start:end:mask
        func: String,
    },
    /// Diff two backups parameter by parameter
    Diff { backup1: String, backup2: String },
    /// Verify SHA-256 of originals/ against the source backups folder
    Check,
    /// Apply edits (`param=value` arguments or a single edits TSV file) to write a new backup
    Apply {
        /// Backup spec: filename substring, direct path, or latest:<ECU/diag/cafd>
        backup: String,
        /// One or more `param=value` edits, or a single path to an edits TSV file
        #[arg(required = true)]
        edits: Vec<String>,
        /// Optional note written to the companion .txt change log
        #[arg(long)]
        note: Option<String>,
        /// Allow writing hex values not listed in the CAFD definition
        #[arg(long)]
        allow_custom: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum DefdbCmd {
    /// List CAFD ids, version counts, latest version, and ECU names
    Ids,
    /// Search functions, values, groups, hints, and rules
    Search {
        pattern: String,
        /// Restrict search to a specific CAFD id
        #[arg(long)]
        cafd: Option<String>,
        /// Restrict search to a specific CAFD version (with --cafd)
        #[arg(long)]
        ver: Option<String>,
        /// Maximum rows to return
        #[arg(long, default_value_t = 200)]
        limit: usize,
    },
    /// Show datagroups, functions, and values for a CAFD version
    Show {
        cafd: String,
        /// Filter to a single 4-hex datagroup address
        #[arg(long)]
        group: Option<String>,
        /// CAFD version (e.g. 008_044_021); defaults to latest
        #[arg(long)]
        ver: Option<String>,
        /// Print full readable coding rules for each value
        #[arg(long)]
        rules: bool,
    },
    /// Evaluate what a vehicle FP (and optional FA) would code for a CAFD
    Eval {
        cafd: String,
        fp: PathBuf,
        /// CAFD version (defaults to latest)
        #[arg(long)]
        ver: Option<String>,
        /// Optional FA XML for paint/upholstery rules
        #[arg(long)]
        fa: Option<PathBuf>,
    },
    /// Diff two .ncd files (or an .ncd against a vehicle FP .xml)
    DiffNcd { ncd1: PathBuf, ncd2: PathBuf },
    /// Compare CAFD versions between two SVT XML files
    Svt { svt1: PathBuf, svt2: PathBuf },
    /// Compare factory coding between two vehicle FPs across an SVT and/or CAFD list
    Compare {
        #[arg(long)]
        fp: PathBuf,
        #[arg(long)]
        fp2: PathBuf,
        #[arg(long)]
        fa: Option<PathBuf>,
        #[arg(long)]
        fa2: Option<PathBuf>,
        #[arg(long)]
        svt: Option<PathBuf>,
        #[arg(long)]
        cafd: Option<String>,
    },
}

fn zfill8_upper(s: &str) -> String {
    let u = s.to_ascii_uppercase();
    if u.len() >= 8 {
        u
    } else {
        format!("{u:0>8}")
    }
}

fn parse_id_csv(csv: &str) -> HashSet<String> {
    csv.split([',', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(zfill8_upper)
        .collect()
}

fn parse_decoded_ncd_line(line: &str) -> Option<(String, String, String)> {
    // Format from query::cmd_diff_ncd when fp is None:
    // "{addr} {name:<28} = {hex:<10} {label}"
    let (left, right) = line.split_once(" = ")?;
    let mut parts = left.splitn(2, ' ');
    let addr = parts.next()?.trim().to_string();
    let name = parts.next()?.trim().to_string();
    let val = right.trim().to_string();
    Some((addr, name, val))
}

fn run_diff_ncd_pair(db_path: &Path, ncd1: &Path, ncd2: &Path) -> Result<i32> {
    // If ncd2 is an FP XML file, delegate directly to query::cmd_diff_ncd(ncd1 vs FP).
    let ncd2_is_xml = ncd2
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("xml"));
    if ncd2_is_xml {
        let con = query::open_ro(db_path)?;
        query::cmd_diff_ncd(
            &con,
            ncd1,
            Some(ncd2),
            None,
            None,
            None,
            &mut |line| println!("{line}"),
        )?;
        return Ok(0);
    }

    let (cid1, ver1, g1) = query::read_ncd(ncd1)?;
    let (cid2, ver2, g2) = query::read_ncd(ncd2)?;
    println!(
        "Comparing CAFD_{}_{} ({}) vs CAFD_{}_{} ({})",
        cid1.as_deref().unwrap_or("?"),
        ver1.as_deref().unwrap_or("?"),
        ncd1.display(),
        cid2.as_deref().unwrap_or("?"),
        ver2.as_deref().unwrap_or("?"),
        ncd2.display()
    );

    // Prefer decoded function-level diff via the definition DB when both NCDs are known in DB.
    if let Ok(con) = query::open_ro(db_path) {
        let mut lines1 = Vec::new();
        let mut lines2 = Vec::new();
        let ok1 = query::cmd_diff_ncd(&con, ncd1, None, None, None, None, &mut |l| {
            lines1.push(l.to_string())
        })
        .is_ok();
        let ok2 = query::cmd_diff_ncd(&con, ncd2, None, None, None, None, &mut |l| {
            lines2.push(l.to_string())
        })
        .is_ok();
        if ok1 && ok2 {
            let mut parsed1 = Vec::new();
            let mut counts1: HashMap<(String, String), usize> = HashMap::new();
            for l in &lines1 {
                if let Some((addr, name, val)) = parse_decoded_ncd_line(l) {
                    let occ = counts1.entry((addr.clone(), name.clone())).or_insert(0);
                    let key = (addr, name, *occ);
                    *occ += 1;
                    parsed1.push((key, val));
                }
            }
            let mut map2: HashMap<(String, String, usize), String> = HashMap::new();
            let mut order2 = Vec::new();
            let mut counts2: HashMap<(String, String), usize> = HashMap::new();
            for l in &lines2 {
                if let Some((addr, name, val)) = parse_decoded_ncd_line(l) {
                    let occ = counts2.entry((addr.clone(), name.clone())).or_insert(0);
                    let key = (addr, name, *occ);
                    *occ += 1;
                    order2.push(key.clone());
                    map2.insert(key, val);
                }
            }

            let mut seen: HashSet<(String, String, usize)> = HashSet::new();
            let mut diffs = 0usize;
            for (key, v1) in &parsed1 {
                seen.insert(key.clone());
                let v2 = map2.get(key).map(String::as_str).unwrap_or("(absent)");
                if v1 != v2 {
                    diffs += 1;
                    println!("DIFF {} {:<28} {}  ->  {}", key.0, key.1, v1, v2);
                }
            }
            for key in &order2 {
                if !seen.contains(key) {
                    let v2 = &map2[key];
                    diffs += 1;
                    println!("DIFF {} {:<28} (absent)  ->  {}", key.0, key.1, v2);
                }
            }
            println!("\n{diffs} function(s) differ");
            return Ok(0);
        }
    }

    // Fallback: byte-level diff across datagroups when the DB or CAFD version is unavailable.
    let mut all_groups: BTreeSet<&String> = g1.keys().collect();
    all_groups.extend(g2.keys());
    let mut diffs = 0usize;
    for grp in all_groups {
        match (g1.get(grp), g2.get(grp)) {
            (Some(b1), Some(b2)) if b1 == b2 => {}
            (Some(b1), Some(b2)) => {
                diffs += 1;
                let max_len = b1.len().max(b2.len());
                let mut byte_diffs = Vec::new();
                for i in 0..max_len {
                    let a = b1.get(i).copied();
                    let b = b2.get(i).copied();
                    if a != b {
                        let sa = a.map(|x| format!("{x:02X}")).unwrap_or_else(|| "--".into());
                        let sb = b.map(|x| format!("{x:02X}")).unwrap_or_else(|| "--".into());
                        byte_diffs.push(format!("@{i}:{sa}->{sb}"));
                    }
                }
                println!(
                    "DIFF [{grp}] {} byte(s) differ: {}",
                    byte_diffs.len(),
                    byte_diffs.join(", ")
                );
            }
            (Some(b1), None) => {
                diffs += 1;
                println!("DIFF [{grp}] only in first NCD ({} bytes)", b1.len());
            }
            (None, Some(b2)) => {
                diffs += 1;
                println!("DIFF [{grp}] only in second NCD ({} bytes)", b2.len());
            }
            (None, None) => {}
        }
    }
    println!("\n{diffs} datagroup(s) differ");
    Ok(0)
}

fn run_svt_diff(svt1: &Path, svt2: &Path) -> Result<i32> {
    let rows1 = query::svt_cafds(svt1)?;
    let rows2 = query::svt_cafds(svt2)?;

    let mut m1: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for (ecu, cid, ver) in rows1 {
        m1.entry((ecu.unwrap_or_else(|| "-".to_string()), cid))
            .or_default()
            .insert(ver);
    }
    let mut m2: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for (ecu, cid, ver) in rows2 {
        m2.entry((ecu.unwrap_or_else(|| "-".to_string()), cid))
            .or_default()
            .insert(ver);
    }

    let mut keys: BTreeSet<(String, String)> = m1.keys().cloned().collect();
    keys.extend(m2.keys().cloned());

    let (mut changed, mut added, mut removed, mut same) = (0usize, 0usize, 0usize, 0usize);
    for key in keys {
        let (ecu, cid) = &key;
        match (m1.get(&key), m2.get(&key)) {
            (Some(v1), Some(v2)) if v1 == v2 => {
                same += 1;
            }
            (Some(v1), Some(v2)) => {
                changed += 1;
                let s1: Vec<&str> = v1.iter().map(String::as_str).collect();
                let s2: Vec<&str> = v2.iter().map(String::as_str).collect();
                println!("~ {ecu:<16} CAFD_{cid}  {} -> {}", s1.join(","), s2.join(","));
            }
            (None, Some(v2)) => {
                added += 1;
                let s2: Vec<&str> = v2.iter().map(String::as_str).collect();
                println!("+ {ecu:<16} CAFD_{cid}_{}", s2.join(","));
            }
            (Some(v1), None) => {
                removed += 1;
                let s1: Vec<&str> = v1.iter().map(String::as_str).collect();
                println!("- {ecu:<16} CAFD_{cid}_{}", s1.join(","));
            }
            (None, None) => {}
        }
    }
    println!("\n{changed} changed, {added} added, {removed} removed ({same} unchanged)");
    Ok(0)
}

fn run_bc_tool(root: &Path, cmd: BcToolCmd) -> Result<i32> {
    let paths = Paths::load(root)?;
    let bc = pipeline::bc_paths_from(&paths);
    bimmercode::ensure_workspace(&bc)?;

    match cmd {
        BcToolCmd::Init { folder } => {
            let copied = bimmercode::import_from_source(&bc, folder.as_deref())?;
            println!("{copied} new backups copied to {}", bc.orig.display());
            let absent = pipeline::ensure_backup_defs(&paths, &mut |line| println!("{line}"))?;
            if !absent.is_empty() {
                let list: Vec<String> = absent.iter().map(|(c, v)| format!("{c}_{v}")).collect();
                println!(
                    "not in your psdzdata (update psdzdata to edit these): {}",
                    list.join(", ")
                );
            }
            if bc.db.exists() {
                let con = bimmercode::open_db_ro(&bc.db)?;
                for p in bimmercode::backup_files(&bc.orig, false) {
                    let fname = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("?");
                    match bimmercode::open_backup(&p)
                        .and_then(|b| bimmercode::decode_one(&con, &b, &bc.dec))
                    {
                        Ok(_) => {}
                        Err(e) => println!("  skip {fname}: {e}"),
                    }
                }
                println!("decoded into {}", bc.dec.display());
            }
            Ok(0)
        }
        BcToolCmd::List => {
            let _ = pipeline::ensure_backup_defs(&paths, &mut |line| println!("{line}"))?;
            let con = if bc.db.exists() {
                Some(bimmercode::open_db_ro(&bc.db)?)
            } else {
                None
            };
            for s in bimmercode::list_backups(con.as_ref(), &bc) {
                let where_s = if s.is_out { "out" } else { "orig" };
                let diag_s = match s.diag {
                    Some(d) => format!("0x{d:02X}"),
                    None => "-".to_string(),
                };
                let fname = s
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("?");
                println!(
                    "{where_s:4} {diag_s:4} {:<16} CAFD_{}_{}  {}  {fname}",
                    s.ecu, s.cafd, s.ver, s.when
                );
            }
            Ok(0)
        }
        BcToolCmd::Show {
            backup,
            query: q,
            group,
            comments,
        } => {
            let _ = pipeline::ensure_backup_defs(&paths, &mut |line| println!("{line}"))?;
            let con = bimmercode::open_db_ro(&bc.db)?;
            let b = bimmercode::find_backup(&bc, &backup, Some(&con))?;
            let fs_rows = bimmercode::functions(&con, &b)?;
            let blocks = b.blocks();
            let fname = b
                .path()
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("?");
            println!(
                "{} {} CAFD_{}_{} {} ({fname})",
                bimmercode::ecu_name(Some(&con), &b),
                bimmercode::diag_txt(&b),
                b.cafd(),
                b.ver(),
                b.when()
            );
            let group_up = group.map(|g| g.to_ascii_uppercase());
            let q_low = q.map(|s| s.to_ascii_lowercase());
            for f in &fs_rows {
                if let Some(ref g) = group_up {
                    if g != &f.addr && g != &f.group.to_ascii_uppercase() {
                        continue;
                    }
                }
                let hx = blocks
                    .get(&f.addr)
                    .and_then(|buf| bimmercode::extract(buf, f.start, f.end, &f.mask));
                let lab = match &hx {
                    Some(h) => bimmercode::label_for(&con, f.pk, h)?,
                    None => "?".to_string(),
                };
                let hx_disp = hx.as_deref().unwrap_or("?");
                let hx_short = &hx_disp[..hx_disp.len().min(20)];
                let line = format!("{}/{:<40} = {:<20} {lab}", f.addr, f.name, hx_short);
                if let Some(ref needle) = q_low {
                    let hay = format!("{line}{}", f.comment).to_ascii_lowercase();
                    if !hay.contains(needle) {
                        continue;
                    }
                }
                if comments && !f.comment.is_empty() {
                    let c_short: String = f.comment.chars().take(80).collect();
                    println!("{line}   // {c_short}");
                } else {
                    println!("{line}");
                }
            }
            Ok(0)
        }
        BcToolCmd::Values { backup, func } => {
            let _ = pipeline::ensure_backup_defs(&paths, &mut |line| println!("{line}"))?;
            let con = bimmercode::open_db_ro(&bc.db)?;
            let b = bimmercode::find_backup(&bc, &backup, Some(&con))?;
            let fs_rows = bimmercode::functions(&con, &b)?;
            let f = bimmercode::find_func(&fs_rows, &func)?;
            let blocks = b.blocks();
            let cur = blocks
                .get(&f.addr)
                .and_then(|buf| bimmercode::extract(buf, f.start, f.end, &f.mask));
            println!(
                "{}/{}  byte {}-{} mask {}  current={}",
                f.addr,
                f.name,
                f.start,
                f.end,
                f.mask,
                cur.as_deref().unwrap_or("?")
            );
            if !f.comment.is_empty() {
                println!("  {}", f.comment);
            }
            for v in bimmercode::values(&con, f.pk)? {
                let mark = if cur.as_deref() == Some(v.hex.as_str()) {
                    '*'
                } else {
                    ' '
                };
                println!("  {mark} {:<10} {}", v.hex, v.label);
            }
            Ok(0)
        }
        BcToolCmd::Diff { backup1, backup2 } => {
            let _ = pipeline::ensure_backup_defs(&paths, &mut |line| println!("{line}"))?;
            let con = bimmercode::open_db_ro(&bc.db)?;
            let a = bimmercode::find_backup(&bc, &backup1, Some(&con))?;
            let b = bimmercode::find_backup(&bc, &backup2, Some(&con))?;
            let diffs = bimmercode::diff_backups(&con, &a, &b)?;
            for d in &diffs {
                let tag = if d.is_system { "  (signature)" } else { "" };
                let oh = d.old_hex.as_deref().unwrap_or("?");
                let nh = d.new_hex.as_deref().unwrap_or("?");
                println!(
                    "{}/{}: {} [{}] -> {} [{}]{tag}",
                    d.func.addr,
                    d.func.name,
                    &oh[..oh.len().min(20)],
                    d.old_label,
                    &nh[..nh.len().min(20)],
                    d.new_label
                );
            }
            println!("{} parameter(s) differ", diffs.len());
            Ok(0)
        }
        BcToolCmd::Check => {
            let modified = bimmercode::check_originals(&bc, None)?;
            if modified.is_empty() {
                println!("originals OK");
                Ok(0)
            } else {
                for m in &modified {
                    println!("MODIFIED: {m}");
                }
                let src_disp = bc
                    .src
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                println!("{} original(s) differ from {src_disp}", modified.len());
                Ok(1)
            }
        }
        BcToolCmd::Apply {
            backup,
            edits,
            note,
            allow_custom,
        } => {
            let _ = pipeline::ensure_backup_defs(&paths, &mut |line| println!("{line}"))?;
            let con = bimmercode::open_db_ro(&bc.db)?;
            let b = bimmercode::find_backup(&bc, &backup, Some(&con))?;
            let fs_rows = bimmercode::functions(&con, &b)?;

            let (changes, default_note) = if edits.len() == 1
                && !edits[0].contains('=')
                && Path::new(&edits[0]).is_file()
            {
                let edit_path = Path::new(&edits[0]);
                let content = fs::read_to_string(edit_path)
                    .with_context(|| format!("failed to read edits file {}", edit_path.display()))?;
                let parsed = bimmercode::parse_edits_tsv(&con, &fs_rows, &content, allow_custom)?;
                let fname = edit_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();
                (parsed, fname)
            } else {
                let mut changes = Vec::with_capacity(edits.len());
                for item in &edits {
                    let Some((p, v)) = item.split_once('=') else {
                        bail!("expected param=value (or a single existing edits file), got '{item}'");
                    };
                    let f = bimmercode::find_func(&fs_rows, p)?;
                    let (hx, known) = bimmercode::resolve_value(&con, f, v)?;
                    if !known && !allow_custom {
                        bail!(
                            "{hx} is not one of {}'s values (use --allow-custom to write it anyway)",
                            f.name
                        );
                    }
                    changes.push((f.clone(), hx));
                }
                (changes, String::new())
            };

            let eff_note = note.as_deref().unwrap_or(&default_note);
            let res = bimmercode::write_new(&bc, &con, &b, &changes, eff_note)?;
            println!("new backup: {}", res.path.display());
            for c in &res.changes {
                println!(
                    "  {}/{}: {} [{}] -> {} [{}]",
                    c.func.addr, c.func.name, c.old_hex, c.old_label, c.new_hex, c.new_label
                );
            }
            println!("  signature block copied unchanged from the source backup");
            Ok(0)
        }
    }
}

fn run_cod_import(
    root: &Path,
    backups: Option<PathBuf>,
    sheet: bool,
    apply: bool,
    ncd: Option<PathBuf>,
    fp: Option<PathBuf>,
) -> Result<i32> {
    let paths = Paths::load(root)?;
    if apply {
        let added = bimmercode::apply_sheet(&paths.bc_sheet, &paths.my_names)?;
        println!(
            "{added} new lines appended to {}; now run 'OpenLauncher pipeline names' or press 'Apply names' in OpenLauncher",
            paths.my_names.display()
        );
        return Ok(0);
    }

    let folder = match backups {
        Some(p) => p,
        None if !paths.cfg.bimmercode_backups_dir.is_empty() => {
            PathBuf::from(&paths.cfg.bimmercode_backups_dir)
        }
        None => {
            bail!("backup folder required (or set bimmercode_backups_dir in OpenLauncher)");
        }
    };
    if !folder.is_dir() {
        bail!("backup folder not found: {}", folder.display());
    }

    let con = query::open_ro(&paths.db)?;
    let files = bimmercode::backup_files(&folder, false);
    let mut loaded: Vec<Backup> = Vec::with_capacity(files.len());
    for p in &files {
        loaded.push(bimmercode::open_backup(p)?);
    }

    if let Some(ref ncd_dir) = ncd {
        for b in &loaded {
            bimmercode::write_ncd(b, ncd_dir)?;
        }
        println!("wrote {} .ncd files to {}", loaded.len(), ncd_dir.display());
    }

    let fp_map = match fp.as_deref() {
        Some(p) => Some(query::load_fp(p)?),
        None => None,
    };

    // Map each timeline group to its earliest backup so --fp can diff the first backup.
    let mut first_by_group: HashMap<(String, Option<u32>, String, String), &Backup> =
        HashMap::new();
    for b in &loaded {
        let k = (
            b.ecu_id().to_string(),
            b.diag(),
            b.cafd().to_string(),
            b.ver().to_string(),
        );
        first_by_group
            .entry(k)
            .and_modify(|cur| {
                if b.ts() < cur.ts() {
                    *cur = b;
                }
            })
            .or_insert(b);
    }

    let report = bimmercode::build_timeline(&con, &loaded)?;
    for g in &report.groups {
        let diag_s = match g.diag {
            Some(d) => format!("0x{d:02X}"),
            None => "-".to_string(),
        };
        println!(
            "\n=== diag {diag_s} {} CAFD_{}_{}: {} backup(s)",
            g.ecu_name,
            g.cafd,
            g.ver,
            g.steps.len()
        );
        let gk = (g.ecu_id.clone(), g.diag, g.cafd.clone(), g.ver.clone());
        for step in &g.steps {
            if !step.in_db {
                println!("  {}: CAFD version not in DB", step.when);
                continue;
            }
            if step.is_first {
                println!("  {}: first backup ({})", step.when, step.path);
                if let (Some(ref fp_m), Some(&first_b)) = (&fp_map, first_by_group.get(&gk)) {
                    if let Some(cur) = bimmercode::decode_user_functions(&con, first_b)? {
                        let mut diffs = Vec::new();
                        for (fpk, df) in &cur {
                            let p = query::predict(&con, *fpk, fp_m, None)?;
                            if let (Some(ref hx), Some(ref phx)) = (&df.hex, &p.hex) {
                                if hx != phx {
                                    diffs.push((*fpk, df.name.as_str(), hx.as_str(), p));
                                }
                            }
                        }
                        println!("    {} functions differ from FA coding:", diffs.len());
                        for (fpk, name, hx, p) in diffs {
                            let lab = bimmercode::label_for(&con, fpk, hx)?;
                            println!(
                                "      {name:<24} car={} {lab}  FA={} {}",
                                bimmercode::short_hex(Some(hx), 20),
                                bimmercode::short_hex(p.hex.as_deref(), 20),
                                p.label.as_deref().unwrap_or("")
                            );
                        }
                    }
                }
            } else if step.changes.is_empty() {
                println!("  {}: no change", step.when);
            } else {
                println!(
                    "  {}: {} change(s) ({})",
                    step.when,
                    step.changes.len(),
                    step.path
                );
                for ch in &step.changes {
                    println!(
                        "      {:<24} {} {}  ->  {} {}",
                        ch.name,
                        bimmercode::short_hex(ch.old_hex.as_deref(), 20),
                        ch.old_label,
                        bimmercode::short_hex(ch.new_hex.as_deref(), 20),
                        ch.new_label
                    );
                }
            }
        }
    }

    if sheet {
        bimmercode::write_sheet(&paths.bc_sheet, &report.sheet_rows)?;
        println!(
            "\nwrote {} changes to {}",
            report.sheet_rows.len(),
            paths.bc_sheet.display()
        );
    }

    Ok(0)
}

/// Dispatch a parsed CLI [`Command`] and return a process exit code (`0` = success).
///
/// Note: `Command::BackupEditor` is handled by `main.rs` to open the Backup Editor GUI;
/// if passed directly to `run_cli`, it is a no-op returning `Ok(0)`.
pub fn run_cli(cmd: Command) -> Result<i32> {
    let root = config::default_root();

    match cmd {
        Command::BackupEditor => Ok(0),

        Command::RuntimeDefs {
            files,
            all,
            prepare,
            series,
            esys_dir,
        } => {
            let esys_dir_s = esys_dir.as_ref().map(|p| p.to_string_lossy().into_owned());
            runtime_defs::run_runtime_defs(
                &root,
                &files,
                all,
                prepare,
                series.as_deref(),
                esys_dir_s.as_deref(),
                &mut |line| println!("{line}"),
            )?;
            Ok(0)
        }

        Command::Pipeline { cmd } => {
            let paths = Paths::load(&root)?;
            match cmd {
                PipelineCmd::Build => {
                    pipeline::build(&paths, true, &mut |line| println!("{line}"))?;
                    Ok(0)
                }
                PipelineCmd::Names => {
                    pipeline::build(&paths, false, &mut |line| println!("{line}"))?;
                    Ok(0)
                }
                PipelineCmd::Check => {
                    let res = pipeline::check(&paths, &mut |line| println!("{line}"))?;
                    Ok(if res.errors.is_empty() { 0 } else { 1 })
                }
            }
        }

        Command::Esys { cmd } => match cmd {
            EsysCmd::Launch { clean } => {
                let mut cfg = config::load(&root)?;
                if clean {
                    cfg.launch_clean = true;
                }
                let paths = Paths::new(&root, cfg);
                if !paths.cfg.launch_clean {
                    esys::check_java(&paths, |line| println!("{line}"))?;
                    if paths.cfg.launch_labels {
                        if let Err(e) =
                            runtime_defs::ensure_fafp(&paths, &mut |line| println!("{line}"))
                        {
                            eprintln!(
                                "Preparing FA->FP mapping failed ({e}); E-Sys starts anyway."
                            );
                        } else {
                            let fp_path =
                                paths.generated.join(format!("FP_{}.xml", paths.cfg.series));
                            if !fp_path.exists() {
                                let mut args = BuildArgs::from_paths(&paths);
                                args.cache = paths.runtime_dir();
                                args.cheat_names = None;
                                if let Err(e) = runtime_defs::build_on_demand(
                                    &paths,
                                    &args,
                                    &[],
                                    true,
                                    &mut |line| println!("{line}"),
                                ) {
                                    eprintln!("Preparing FP XML failed ({e}); E-Sys starts anyway.");
                                }
                            }
                        }
                    }
                }
                let child = esys::launch(&paths, None)?;
                if paths.cfg.launch_clean {
                    println!("E-Sys started in clean boot mode (pid {})", child.id());
                } else {
                    println!("E-Sys started with Open CAFD Map (pid {})", child.id());
                }
                Ok(0)
            }
            EsysCmd::Run { script, args } => {
                let paths = Paths::load(&root)?;
                let script_path = if script.is_absolute() {
                    script
                } else {
                    let under_root = root.join(&script);
                    if under_root.exists() {
                        under_root
                    } else if script.exists() {
                        std::env::current_dir()
                            .map(|d| d.join(&script))
                            .unwrap_or(script)
                    } else {
                        under_root
                    }
                };
                let rc =
                    esys::run_script(&paths, &script_path, &args, None, |line| println!("{line}"))?;
                Ok(rc)
            }
        },

        Command::BuildDefdb {
            relabel,
            cache,
            out,
            series,
            fafp,
            ista,
            context,
            svt,
            mapping,
        } => {
            let mut cfg = config::load(&root)?;
            if let Some(ref s) = series {
                if !s.is_empty() {
                    cfg.series = s.to_ascii_uppercase();
                }
            }
            let paths = Paths::new(&root, cfg);
            let mut args = BuildArgs::from_paths(&paths);
            if let Some(c) = cache {
                args.cache = c;
            }
            if let Some(o) = out {
                args.out = o;
            }
            if let Some(f) = fafp {
                args.fafp = Some(f);
            }
            if let Some(i) = ista {
                args.ista = Some(i);
            }
            if let Some(ctx_str) = context {
                if ctx_str.eq_ignore_ascii_case("none") || ctx_str.is_empty() {
                    args.context = None;
                } else {
                    let p = PathBuf::from(&ctx_str);
                    args.context = Some(if p.exists() {
                        p
                    } else {
                        paths.data.join("contexts").join(&ctx_str)
                    });
                }
            }
            if !svt.is_empty() {
                args.svt = svt;
            }
            if let Some(m) = mapping {
                args.mapping = Some(m);
            }
            if relabel {
                pipeline::relabel_existing_db(&args, &mut |line| println!("{line}"))?;
            } else {
                pipeline::build_full_db(&args, &mut |line| println!("{line}"))?;
            }
            Ok(0)
        }

        Command::ExportDefs {
            db,
            out,
            latest,
            all,
            ids,
            svt,
            fp,
        } => {
            let paths = Paths::load(&root)?;
            let mut args = ExportArgs::from_paths(&paths);
            if let Some(d) = db {
                args.db = d;
            }
            if let Some(o) = out {
                args.out_dir = o;
            }
            if let Some(l) = latest {
                args.latest = l;
            }
            if all {
                args.all = true;
            }
            if let Some(ids_str) = ids {
                let set = parse_id_csv(&ids_str);
                if !set.is_empty() {
                    args.ids = Some(set);
                }
            }
            if !svt.is_empty() {
                args.svt = svt;
            }
            if let Some(f) = fp {
                args.fp = Some(f);
            }
            export::export_db(&paths, &args, &mut |line| println!("{line}"))?;
            Ok(0)
        }

        Command::CheatImport { folder } => {
            let paths = Paths::load(&root)?;
            let files = cheat_import::sheet_files(&paths, folder.as_deref().map(std::path::Path::new));
            if files.is_empty() {
                println!("No cheat sheet XML files found.");
                return Ok(0);
            }
            let con = query::open_ro(&paths.db)?;
            let (rows, stats) =
                cheat_import::collect(&con, &files, &mut |line| println!("{line}"))?;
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
            println!(
                "{nf} BMW function names + {nc} description-only comments + {nv} value names -> {}",
                paths.cheat_names.display()
            );
            for (src, [n, m, named, bad]) in stats {
                if m > 0 {
                    println!(
                        "  {src:<20} {n:5} entries, {m:4} match the DB, {named:4} with BMW name, \
                         {bad} rejected (function/value not in any version)"
                    );
                }
            }
            Ok(0)
        }

        Command::CheckNames { db } => {
            let res = check_names::check_repo(&root, db.as_deref(), |line| println!("{line}"))?;
            Ok(if res.errors.is_empty() { 0 } else { 1 })
        }

        Command::DefsManifest { bump, check } => {
            let man_path = root.join("definitions.json");
            if bump {
                let old_ver = manifest::load(&man_path).version;
                if manifest::bump(&root)? {
                    let cur = manifest::load(&man_path);
                    println!(
                        "definitions {old_ver} -> {} ({} files)",
                        cur.version,
                        cur.files.len()
                    );
                } else {
                    println!("definitions unchanged: {old_ver}");
                }
                Ok(0)
            } else if check {
                match manifest::check(&root) {
                    Ok(ver) => {
                        println!("definitions.json matches the files ({ver})");
                        Ok(0)
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        Ok(1)
                    }
                }
            } else {
                let cur = manifest::load(&man_path);
                let date = if cur.date.is_empty() {
                    "-"
                } else {
                    cur.date.as_str()
                };
                println!(
                    "definitions {} ({} files, {date})",
                    cur.version,
                    cur.files.len()
                );
                Ok(0)
            }
        }

        Command::Updater { update } => {
            let paths = Paths::load(&root)?;
            if update {
                if updater::update_definitions(&paths, |line| println!("{line}"))?.is_some() {
                    pipeline::refresh(&paths, &mut |line| println!("{line}"))?;
                }
            } else {
                let (cur, new, avail) = updater::check_definitions(&root)?;
                let status = if avail {
                    "update available"
                } else {
                    "up to date"
                };
                println!("installed {cur}, available {new}: {status}");
            }
            Ok(0)
        }

        Command::Untrimmed { cmd } => match cmd {
            UntrimmedCmd::PackCaf { folder } => {
                untrimmed::pack_caf(&root, &folder, |line| println!("{line}"))?;
                Ok(0)
            }
            UntrimmedCmd::PackDumps { folder } => {
                untrimmed::pack_dumps(&root, &folder, |line| println!("{line}"))?;
                Ok(0)
            }
            UntrimmedCmd::PackEsysplus { folder } => {
                untrimmed::pack_esysplus(&root, &folder, |line| println!("{line}"))?;
                Ok(0)
            }
            UntrimmedCmd::PackDb { db, sources } => {
                let srcs = if sources.is_empty() {
                    None
                } else {
                    Some(sources.as_slice())
                };
                untrimmed::pack_db(&root, &db, srcs, |line| println!("{line}"))?;
                Ok(0)
            }
            UntrimmedCmd::Realign { dbs, ids } => {
                let id_set = ids.as_deref().map(parse_id_csv).filter(|s| !s.is_empty());
                untrimmed::realign(&root, &dbs, id_set.as_ref(), |line| println!("{line}"))?;
                Ok(0)
            }
            UntrimmedCmd::Vet { ids } => {
                let id_set: Option<HashSet<String>> = if ids.is_empty() {
                    None
                } else {
                    Some(ids.into_iter().map(|s| zfill8_upper(&s)).collect())
                };
                untrimmed::vet(&root, id_set.as_ref(), |line| println!("{line}"))?;
                Ok(0)
            }
            UntrimmedCmd::Compat { ids } => {
                let id_set: Option<HashSet<String>> = if ids.is_empty() {
                    None
                } else {
                    Some(ids.into_iter().map(|s| zfill8_upper(&s)).collect())
                };
                untrimmed::compat(&root, id_set.as_ref(), |line| println!("{line}"))?;
                Ok(0)
            }
            UntrimmedCmd::Stats => {
                untrimmed::stats(&root, |line| println!("{line}"))?;
                Ok(0)
            }
        },

        Command::BcTool { cmd } => run_bc_tool(&root, cmd),

        Command::CodImport {
            backups,
            sheet,
            apply,
            ncd,
            fp,
        } => run_cod_import(&root, backups, sheet, apply, ncd, fp),

        Command::Defdb { db, cmd } => {
            let paths = Paths::load(&root)?;
            let db_path = db.unwrap_or_else(|| paths.db.clone());
            match cmd {
                DefdbCmd::Ids => {
                    let con = query::open_ro(&db_path)?;
                    query::cmd_ids(&con, &mut |line| println!("{line}"))?;
                    Ok(0)
                }
                DefdbCmd::Search {
                    pattern,
                    cafd,
                    ver,
                    limit,
                } => {
                    let con = query::open_ro(&db_path)?;
                    query::cmd_search(
                        &con,
                        &pattern,
                        cafd.as_deref(),
                        ver.as_deref(),
                        limit,
                        &mut |line| println!("{line}"),
                    )?;
                    Ok(0)
                }
                DefdbCmd::Show {
                    cafd,
                    group,
                    ver,
                    rules,
                } => {
                    let con = query::open_ro(&db_path)?;
                    query::cmd_show(
                        &con,
                        &cafd,
                        ver.as_deref(),
                        group.as_deref(),
                        rules,
                        &mut |line| println!("{line}"),
                    )?;
                    Ok(0)
                }
                DefdbCmd::Eval { cafd, fp, ver, fa } => {
                    let con = query::open_ro(&db_path)?;
                    query::cmd_eval(
                        &con,
                        &fp,
                        fa.as_deref(),
                        &cafd,
                        ver.as_deref(),
                        &mut |line| println!("{line}"),
                    )?;
                    Ok(0)
                }
                DefdbCmd::DiffNcd { ncd1, ncd2 } => run_diff_ncd_pair(&db_path, &ncd1, &ncd2),
                DefdbCmd::Svt { svt1, svt2 } => run_svt_diff(&svt1, &svt2),
                DefdbCmd::Compare {
                    fp,
                    fp2,
                    fa,
                    fa2,
                    svt,
                    cafd,
                } => {
                    let con = query::open_ro(&db_path)?;
                    query::svt_compare(
                        &con,
                        &fp,
                        &fp2,
                        fa.as_deref(),
                        fa2.as_deref(),
                        svt.as_deref(),
                        cafd.as_deref(),
                        &mut |line| println!("{line}"),
                    )?;
                    Ok(0)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_runtime_defs_both_names() {
        let cli1 = Cli::try_parse_from([
            "OpenLauncher",
            "runtime-defs",
            "--prepare",
            "--series",
            "G020",
            "--esys-dir",
            r"C:\EC-Apps\E-Sys",
        ])
        .unwrap();
        assert!(matches!(
            cli1.command,
            Some(Command::RuntimeDefs {
                prepare: true,
                all: false,
                series: Some(_),
                esys_dir: Some(_),
                ..
            })
        ));

        let cli2 = Cli::try_parse_from([
            "OpenLauncher",
            "runtime_defs",
            r"C:\tmp\cafd_000017BE_052_008_000.xml.gz",
        ])
        .unwrap();
        assert!(matches!(
            cli2.command,
            Some(Command::RuntimeDefs { ref files, .. }) if files.len() == 1
        ));
    }

    #[test]
    fn parse_backup_editor_and_alias() {
        let cli1 = Cli::try_parse_from(["OpenLauncher", "backup-editor"]).unwrap();
        assert!(matches!(cli1.command, Some(Command::BackupEditor)));
        let cli2 = Cli::try_parse_from(["OpenLauncher", "bc-gui"]).unwrap();
        assert!(matches!(cli2.command, Some(Command::BackupEditor)));
    }

    #[test]
    fn parse_esys_run_hyphen_args() {
        let cli = Cli::try_parse_from([
            "OpenLauncher",
            "esys",
            "run",
            "esys/decrypt.js",
            r"C:\out",
            "G020",
            r"C:\fafp.xml",
            "0",
            "-",
            "--flag",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Esys {
                cmd: EsysCmd::Run { script, args },
            }) => {
                assert_eq!(script, PathBuf::from("esys/decrypt.js"));
                assert_eq!(args, vec![r"C:\out", "G020", r"C:\fafp.xml", "0", "-", "--flag"]);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parse_no_subcommand_is_none() {
        let cli = Cli::try_parse_from(["OpenLauncher"]).unwrap();
        assert!(cli.command.is_none());
    }

    #[test]
    fn clap_command_debug_assert() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn parse_all_subcommands_smoke() {
        assert!(Cli::try_parse_from(["OpenLauncher", "pipeline", "build"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "pipeline", "names"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "pipeline", "check"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "esys", "launch", "--clean"]).is_ok());
        assert!(Cli::try_parse_from([
            "OpenLauncher",
            "build-defdb",
            "--relabel",
            "--series",
            "F030",
            "--context",
            "none",
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "OpenLauncher",
            "export-defs",
            "--all",
            "--latest",
            "0",
            "--ids",
            "000017BE,00002458",
        ])
        .is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "cheat-import"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "check-names", "--db", "a.sqlite"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "defs-manifest", "--check"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "updater", "--update"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "untrimmed", "pack-caf", "dir"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "untrimmed", "pack-dumps", "dir"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "untrimmed", "pack-esysplus", "dir"]).is_ok());
        assert!(
            Cli::try_parse_from(["OpenLauncher", "untrimmed", "pack-db", "a.sqlite", "fwl"])
                .is_ok()
        );
        assert!(Cli::try_parse_from([
            "OpenLauncher",
            "untrimmed",
            "realign",
            "a.sqlite",
            "b.sqlite",
            "--ids",
            "000017BE",
        ])
        .is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "untrimmed", "vet", "000017BE"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "untrimmed", "compat"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "untrimmed", "stats"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "bc-tool", "init"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "bc-tool", "list"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "bc-tool", "show", "latest:BDC", "horn"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "bc-tool", "values", "latest:BDC", "Opt"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "bc-tool", "diff", "a.cod", "b.cod"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "bc-tool", "check"]).is_ok());
        assert!(Cli::try_parse_from([
            "OpenLauncher",
            "bc-tool",
            "apply",
            "latest:BDC",
            "A=01",
            "B=02",
        ])
        .is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "cod-import", "--apply"]).is_ok());
        assert!(Cli::try_parse_from(["OpenLauncher", "defdb", "ids"]).is_ok());
        assert!(
            Cli::try_parse_from(["OpenLauncher", "defdb", "search", "SA5AC", "--cafd", "000017BE"])
                .is_ok()
        );
        assert!(Cli::try_parse_from([
            "OpenLauncher",
            "defdb",
            "show",
            "000017BE",
            "--group",
            "3000",
            "--ver",
            "052_008_000",
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "OpenLauncher",
            "defdb",
            "eval",
            "000017BE",
            "fp.xml",
            "--ver",
            "052_008_000",
        ])
        .is_ok());
        assert!(
            Cli::try_parse_from(["OpenLauncher", "defdb", "diff-ncd", "a.ncd", "b.ncd"]).is_ok()
        );
        assert!(Cli::try_parse_from(["OpenLauncher", "defdb", "svt", "a.xml", "b.xml"]).is_ok());
    }
}
