//! Open CAFD Map configuration (`config.json`), E-Sys property reading, ISTA DB validation,
//! and workspace path layout.
//!
//! Direct port of `ocm/config.py`.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

fn default_ui_language() -> String {
    "en".to_string()
}

fn default_series() -> String {
    "G020".to_string()
}

fn default_context() -> String {
    "G20_LCI_US_330ixDrive_89FF.xml".to_string()
}

fn default_true() -> bool {
    true
}

/// Settings stored in `<root>/config.json` (all 19 keys from `ocm/config.py`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    #[serde(default = "default_ui_language")]
    pub ui_language: String,
    #[serde(default)]
    pub esys_dir: String,
    #[serde(default)]
    pub psdzdata_dir: String,
    #[serde(default = "default_series")]
    pub series: String,
    #[serde(default)]
    pub workspace: String,
    #[serde(default = "default_context")]
    pub context: String,
    #[serde(default)]
    pub try_untested_esys: bool,
    #[serde(default)]
    pub experimental_java17: bool,
    #[serde(default)]
    pub esys_ui_scale: String,
    #[serde(default)]
    pub esys_language: String,
    #[serde(default = "default_true")]
    pub launch_labels: bool,
    #[serde(default = "default_true")]
    pub launch_on_demand: bool,
    #[serde(default = "default_true")]
    pub launch_tools: bool,
    #[serde(default = "default_true")]
    pub launch_backup: bool,
    #[serde(default)]
    pub launch_clean: bool,
    #[serde(default)]
    pub export_all_versions: bool,
    #[serde(default)]
    pub cheat_sheets_dir: String,
    #[serde(default)]
    pub ista_db: String,
    #[serde(default)]
    pub bimmercode_backups_dir: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            ui_language: default_ui_language(),
            esys_dir: String::new(),
            psdzdata_dir: String::new(),
            series: default_series(),
            workspace: String::new(),
            context: default_context(),
            try_untested_esys: false,
            experimental_java17: false,
            esys_ui_scale: String::new(),
            esys_language: String::new(),
            launch_labels: true,
            launch_on_demand: true,
            launch_tools: true,
            launch_backup: true,
            launch_clean: false,
            export_all_versions: false,
            cheat_sheets_dir: String::new(),
            ista_db: String::new(),
            bimmercode_backups_dir: String::new(),
        }
    }
}

fn looks_like_root(dir: &Path) -> bool {
    dir.join("esys").join("agent.js").is_file()
        || (dir.join("names").is_dir() && dir.join("definitions").is_dir())
}

/// Detect the OpenLauncher install / repository root by inspecting the executable's ancestors
/// and then the current working directory's ancestors for `esys/agent.js` or `names/` + `definitions/`.
pub fn default_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            for anc in parent.ancestors() {
                if looks_like_root(anc) {
                    return anc.to_path_buf();
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors() {
            if looks_like_root(anc) {
                return anc.to_path_buf();
            }
        }
        return cwd;
    }
    PathBuf::from(".")
}

/// Release version from `<root>/VERSION` without leading `'v'`, or `""` for a source checkout.
pub fn app_version(root: &Path) -> String {
    match fs::read_to_string(root.join("VERSION")) {
        Ok(s) => s.trim().trim_start_matches('v').to_string(),
        Err(_) => String::new(),
    }
}

/// Load `<root>/config.json`, applying defaults, guessing `esys_dir` if empty,
/// and defaulting `workspace` to `<root>/workspace`.
pub fn load(root: &Path) -> Result<Config> {
    let path = root.join("config.json");
    let mut cfg: Config = if path.exists() {
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse {}", path.display()))?
    } else {
        Config::default()
    };
    if cfg.esys_dir.is_empty() {
        cfg.esys_dir = guess_esys_dir();
    }
    if cfg.workspace.is_empty() {
        cfg.workspace = root.join("workspace").to_string_lossy().into_owned();
    }
    Ok(cfg)
}

fn normalize_path_for_compare(p: &Path) -> String {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(p)
    } else {
        p.to_path_buf()
    };
    let mut parts: Vec<String> = Vec::new();
    let mut prefix_part = String::new();
    let mut has_root = false;
    for comp in abs.components() {
        match comp {
            Component::Prefix(pr) => {
                prefix_part = pr.as_os_str().to_string_lossy().to_ascii_lowercase();
            }
            Component::RootDir => {
                has_root = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(s) => {
                parts.push(s.to_string_lossy().to_ascii_lowercase());
            }
        }
    }
    let mut out = prefix_part;
    if has_root {
        out.push('\\');
    }
    out.push_str(&parts.join("\\"));
    out
}

/// Save `cfg` to `<root>/config.json` as 2-space pretty JSON, collapsing `workspace`
/// back to `""` when it case-insensitively matches `<root>/workspace`.
pub fn save(root: &Path, cfg: &Config) -> Result<()> {
    let mut out = cfg.clone();
    if !out.workspace.is_empty() {
        let default_ws = root.join("workspace");
        if normalize_path_for_compare(Path::new(&out.workspace))
            == normalize_path_for_compare(&default_ws)
        {
            out.workspace.clear();
        }
    }
    let json = serde_json::to_string_pretty(&out)?;
    let path = root.join("config.json");
    fs::write(&path, json).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

fn is_esys_install(dir: &Path) -> bool {
    dir.join("E-Sys.bat").is_file() && dir.join("lib").is_dir()
}

fn matching_subdirs_prefix_ci(parent: &Path, prefix_lower: &str) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.to_ascii_lowercase().starts_with(prefix_lower))
                .unwrap_or(false)
        })
        .collect();
    out.sort_by(|a, b| b.to_string_lossy().cmp(&a.to_string_lossy()));
    out
}

fn guess_esys_dir_in(drive_root: &Path) -> String {
    // 1. C:\EC-Apps\ESG\E-Sys
    let exact = drive_root.join("EC-Apps").join("ESG").join("E-Sys");
    if is_esys_install(&exact) {
        return exact.to_string_lossy().into_owned();
    }
    // 2. C:\EC-Apps\E-Sys* (reverse sorted)
    for d in matching_subdirs_prefix_ci(&drive_root.join("EC-Apps"), "e-sys") {
        if is_esys_install(&d) {
            return d.to_string_lossy().into_owned();
        }
    }
    // 3. C:\ESG\E-Sys* (reverse sorted)
    for d in matching_subdirs_prefix_ci(&drive_root.join("ESG"), "e-sys") {
        if is_esys_install(&d) {
            return d.to_string_lossy().into_owned();
        }
    }
    // 4. C:\Program Files*\E-Sys* (reverse sorted)
    let mut pf_candidates: Vec<PathBuf> = Vec::new();
    for pf in matching_subdirs_prefix_ci(drive_root, "program files") {
        if pf.is_dir() {
            pf_candidates.extend(matching_subdirs_prefix_ci(&pf, "e-sys"));
        }
    }
    pf_candidates.sort_by(|a, b| b.to_string_lossy().cmp(&a.to_string_lossy()));
    for d in pf_candidates {
        if is_esys_install(&d) {
            return d.to_string_lossy().into_owned();
        }
    }
    String::new()
}

/// Search standard Windows E-Sys install locations in exact `ocm/config.py` priority order.
pub fn guess_esys_dir() -> String {
    guess_esys_dir_in(Path::new(r"C:\"))
}

/// Read-only Latin-1 view of `<esys_dir>\config\Esys.properties`. Never modifies E-Sys files.
pub fn esys_properties(esys_dir: &Path) -> HashMap<String, String> {
    let mut props = HashMap::new();
    if esys_dir.as_os_str().is_empty() {
        return props;
    }
    let path = esys_dir.join("config").join("Esys.properties");
    let Ok(bytes) = fs::read(&path) else {
        return props;
    };
    let text: String = bytes.into_iter().map(|b| b as char).collect();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let unescaped = v.trim().replace(r"\:", ":").replace(r"\\", r"\");
            props.insert(k.trim().to_string(), unescaped);
        }
    }
    props
}

/// Effective psdzdata directory: `cfg.psdzdata_dir` if set, else `<Path.PsdzHome>/psdzdata`.
pub fn psdzdata_dir(cfg: &Config) -> String {
    if !cfg.psdzdata_dir.is_empty() {
        return cfg.psdzdata_dir.clone();
    }
    if cfg.esys_dir.is_empty() {
        return String::new();
    }
    match esys_properties(Path::new(&cfg.esys_dir)).get("Path.PsdzHome") {
        Some(home) if !home.is_empty() => Path::new(home)
            .join("psdzdata")
            .to_string_lossy()
            .into_owned(),
        _ => String::new(),
    }
}

/// Explain why `path` cannot be used as the optional ISTA DiagDocDb, or `""` when valid / unset.
pub fn ista_db_problem(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let p = Path::new(path);
    if !p.is_file() {
        return "file not found".to_string();
    }
    let mut head = [0u8; 16];
    let n = match File::open(p).and_then(|mut f| {
        let mut total = 0;
        while total < head.len() {
            let read = f.read(&mut head[total..])?;
            if read == 0 {
                break;
            }
            total += read;
        }
        Ok(total)
    }) {
        Ok(n) => n,
        Err(e) => return format!("can't be read ({e})"),
    };
    if n < 16 || &head != b"SQLite format 3\0" {
        return "not a plain SQLite database: ISTA's own DiagDocDb is encrypted, and only a decrypted copy works"
            .to_string();
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let con = match Connection::open_with_flags(p, flags) {
        Ok(c) => c,
        Err(e) => return format!("can't be opened ({e})"),
    };
    let ok = match con.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='XEP_SALAPAS'",
        [],
        |row| row.get::<_, i64>(0),
    ) {
        Ok(_) => true,
        Err(rusqlite::Error::QueryReturnedNoRows) => false,
        Err(e) => return format!("can't be opened ({e})"),
    };
    if ok {
        String::new()
    } else {
        "doesn't have ISTA's option table (XEP_SALAPAS): not a DiagDocDb".to_string()
    }
}

/// Return `(level, text)` for Settings and Build dialogs (`"none"`, `"ok"`, or `"bad"`).
pub fn ista_db_status(path: &str) -> (&'static str, String) {
    if path.trim().is_empty() {
        return (
            "none",
            "Optional: not set, the shipped option titles are used".to_string(),
        );
    }
    let bad = ista_db_problem(path);
    if bad.is_empty() {
        return (
            "ok",
            "\u{2713} Decrypted DiagDocDb: option titles come from ISTA".to_string(),
        );
    }
    let what = if bad.starts_with("not a plain SQLite") {
        "Encrypted (ISTA's own file) or not a database"
    } else if bad == "file not found" {
        "File not found"
    } else if bad.starts_with("doesn't have") {
        "Not ISTA's DiagDocDb"
    } else {
        "Can't be read"
    };
    (
        "bad",
        format!("\u{2717} {what}: the shipped option titles are used"),
    )
}

/// Detect the local root element name of an XML file by inspecting its first 4096 bytes.
pub fn xml_root(path: &Path) -> Option<String> {
    static STRIP_RE: OnceLock<Regex> = OnceLock::new();
    static TAG_RE: OnceLock<Regex> = OnceLock::new();

    let mut file = File::open(path).ok()?;
    let mut buf = [0u8; 4096];
    let mut total = 0;
    while total < buf.len() {
        let n = file.read(&mut buf[total..]).ok()?;
        if n == 0 {
            break;
        }
        total += n;
    }
    let head = String::from_utf8_lossy(&buf[..total]);
    let strip_re = STRIP_RE
        .get_or_init(|| Regex::new(r"(?s)<\?.*?\?>|<!--.*?-->|<!DOCTYPE[^>]*>").unwrap());
    let cleaned = strip_re.replace_all(&head, "");
    let tag_re = TAG_RE.get_or_init(|| Regex::new(r"<([A-Za-z_][\w.:-]*)").unwrap());
    let caps = tag_re.captures(&cleaned)?;
    let full = caps.get(1)?.as_str();
    Some(full.rsplit(':').next().unwrap_or(full).to_string())
}

fn sorted_files_with_ext(dir: &Path, ext_lower: &str) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case(ext_lower))
                    .unwrap_or(false)
        })
        .collect();
    out.sort_by(|a, b| a.to_string_lossy().cmp(&b.to_string_lossy()));
    out
}

/// Resolved install and workspace paths used across the OpenLauncher pipeline.
#[derive(Debug, Clone)]
pub struct Paths {
    pub root: PathBuf,
    pub data: PathBuf,
    pub names: PathBuf,
    pub contrib: PathBuf,
    pub esys_scripts: PathBuf,
    pub cfg: Config,
    pub workspace: PathBuf,
    pub cache: PathBuf,
    pub db: PathBuf,
    pub generated: PathBuf,
    pub fafp: PathBuf,
    pub logs: PathBuf,
    pub dumps: PathBuf,
    pub my_names: PathBuf,
    pub cheat_names: PathBuf,
    pub bc_sheet: PathBuf,
    pub bc: PathBuf,
    pub psdzdata: PathBuf,
    pub context: Option<PathBuf>,
}

impl Paths {
    /// Construct `Paths` for `root` and `cfg`.
    pub fn new(root: impl Into<PathBuf>, cfg: Config) -> Self {
        let root = root.into();
        let data = root.join("data");
        let names = root.join("names");
        let contrib = root.join("definitions");
        let esys_scripts = root.join("esys");
        let workspace = if cfg.workspace.is_empty() {
            root.join("workspace")
        } else {
            PathBuf::from(&cfg.workspace)
        };
        let s = &cfg.series;
        let cache = workspace.join("cafd_cache").join(s);
        let db = workspace.join(format!("cafd_defs_{s}.sqlite"));
        let generated = workspace.join("definitions").join(s);
        let fafp = workspace.join("cafd_cache").join(format!("fafp_{s}.xml"));
        let logs = workspace.join("logs");
        let dumps = workspace.join("dumps");
        let my_names = workspace.join("my_names.tsv");
        let cheat_names = workspace.join("names_cheats.tsv");
        let bc_sheet = workspace.join("bimmercode_changes.tsv");
        let bc = workspace.join("bimmercode");
        let psdzdata = PathBuf::from(psdzdata_dir(&cfg));
        let context = if !cfg.context.is_empty() && cfg.context != "none" {
            Some(data.join("contexts").join(&cfg.context))
        } else {
            None
        };

        Self {
            root,
            data,
            names,
            contrib,
            esys_scripts,
            cfg,
            workspace,
            cache,
            db,
            generated,
            fafp,
            logs,
            dumps,
            my_names,
            cheat_names,
            bc_sheet,
            bc,
            psdzdata,
            context,
        }
    }

    /// Load `config.json` from `root` and construct `Paths`.
    pub fn load(root: &Path) -> Result<Self> {
        let cfg = load(root)?;
        Ok(Self::new(root, cfg))
    }

    /// Community name files: `names/*.tsv`.
    pub fn name_files(&self) -> Vec<PathBuf> {
        sorted_files_with_ext(&self.names, "tsv")
    }

    /// Version-scoped community name files: `names/versioned/*.tsv`.
    pub fn versioned_name_files(&self) -> Vec<PathBuf> {
        sorted_files_with_ext(&self.names.join("versioned"), "tsv")
    }

    /// Cheat-sheet extracted name files: `names/cheatsheet/*.tsv`.
    pub fn sheet_name_files(&self) -> Vec<PathBuf> {
        sorted_files_with_ext(&self.names.join("cheatsheet"), "tsv")
    }

    /// Contributed XMLs under `definitions/` matching root element for `"definition"` or `"cheatsheet"`.
    pub fn contributed_xmls(&self, kind: &str) -> Vec<PathBuf> {
        let want = match kind {
            "definition" => "CafdDefinition",
            "cheatsheet" => "FDL",
            _ => return Vec::new(),
        };
        if !self.contrib.is_dir() {
            return Vec::new();
        }
        let mut out: Vec<PathBuf> = WalkDir::new(&self.contrib)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .filter(|p| {
                p.extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("xml"))
                    .unwrap_or(false)
            })
            .filter(|p| xml_root(p).as_deref() == Some(want))
            .collect();
        out.sort_by(|a, b| a.to_string_lossy().cmp(&b.to_string_lossy()));
        out
    }

    /// Runtime on-demand CAFD directory: `<workspace>/runtime_cafd/<series>`.
    pub fn runtime_dir(&self) -> PathBuf {
        self.workspace.join("runtime_cafd").join(&self.cfg.series)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn defaults_and_partial_json_load_save() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();

        // Missing keys get defaults, unknown keys are ignored
        fs::write(
            root.join("config.json"),
            r#"{"series": "F030", "esys_dir": "C:\\Fake\\ESys", "unknown_extra": 123}"#,
        )
        .unwrap();

        let cfg = load(root).unwrap();
        assert_eq!(cfg.series, "F030");
        assert_eq!(cfg.esys_dir, r"C:\Fake\ESys");
        assert_eq!(cfg.ui_language, "en");
        assert_eq!(cfg.context, "G20_LCI_US_330ixDrive_89FF.xml");
        assert!(cfg.launch_labels);
        assert!(cfg.launch_on_demand);
        assert!(cfg.launch_tools);
        assert!(cfg.launch_backup);
        assert!(!cfg.launch_clean);
        assert!(!cfg.try_untested_esys);
        assert!(!cfg.experimental_java17);
        assert!(!cfg.export_all_versions);
        assert_eq!(cfg.workspace, root.join("workspace").to_string_lossy());

        // save collapses default workspace (even with different casing) back to ""
        let mut cfg2 = cfg.clone();
        cfg2.workspace = cfg.workspace.to_uppercase();
        save(root, &cfg2).unwrap();

        let raw = fs::read_to_string(root.join("config.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["workspace"], "");
        assert!(parsed.get("unknown_extra").is_none());
        assert_eq!(parsed.as_object().unwrap().len(), 19);

        // Custom workspace is preserved on save
        let custom_ws = root.join("custom_ws");
        cfg2.workspace = custom_ws.to_string_lossy().into_owned();
        save(root, &cfg2).unwrap();
        let raw2 = fs::read_to_string(root.join("config.json")).unwrap();
        let parsed2: serde_json::Value = serde_json::from_str(&raw2).unwrap();
        assert_eq!(parsed2["workspace"], custom_ws.to_string_lossy().as_ref());
    }

    #[test]
    fn app_version_strips_v_and_whitespace() {
        let tmp = TempDir::new().unwrap();
        assert_eq!(app_version(tmp.path()), "");
        fs::write(tmp.path().join("VERSION"), "  v3.1.2-beta.1 \n").unwrap();
        assert_eq!(app_version(tmp.path()), "3.1.2-beta.1");
    }

    #[test]
    fn guess_esys_dir_priority_and_reverse_sort() {
        let tmp = TempDir::new().unwrap();
        let c = tmp.path();

        let make_esys = |rel: &str| {
            let d = c.join(rel);
            fs::create_dir_all(d.join("lib")).unwrap();
            fs::write(d.join("E-Sys.bat"), "@echo off\n").unwrap();
            d
        };

        // Program Files* fallback
        let pf1 = make_esys(r"Program Files (x86)\E-Sys 3.35");
        let pf2 = make_esys(r"Program Files\E-Sys 25.10");
        assert_eq!(guess_esys_dir_in(c), pf2.to_string_lossy());
        let _ = pf1;

        // C:\ESG\E-Sys* beats Program Files*
        let esg = make_esys(r"ESG\E-Sys24");
        assert_eq!(guess_esys_dir_in(c), esg.to_string_lossy());

        // C:\EC-Apps\E-Sys* beats ESG, reverse sorted
        let ec1 = make_esys(r"EC-Apps\E-Sys2510");
        let ec2 = make_esys(r"EC-Apps\E-Sys2604");
        assert_eq!(guess_esys_dir_in(c), ec2.to_string_lossy());
        let _ = ec1;

        // C:\EC-Apps\ESG\E-Sys wins over all
        let top = make_esys(r"EC-Apps\ESG\E-Sys");
        assert_eq!(guess_esys_dir_in(c), top.to_string_lossy());
    }

    #[test]
    fn esys_properties_latin1_and_psdzdata_dir() {
        let tmp = TempDir::new().unwrap();
        let cfg_dir = tmp.path().join("config");
        fs::create_dir_all(&cfg_dir).unwrap();
        // Latin-1 bytes including ü (0xFC)
        let mut content = b"# comment\nPath.PsdzHome = C\\:\\\\Data\\\\psdz\nLabel = Stra".to_vec();
        content.push(0xDF); // ß
        content.extend_from_slice(b"e\n");
        fs::write(cfg_dir.join("Esys.properties"), content).unwrap();

        let props = esys_properties(tmp.path());
        assert_eq!(props.get("Path.PsdzHome").map(String::as_str), Some(r"C:\Data\psdz"));
        assert_eq!(props.get("Label").map(String::as_str), Some("Straße"));

        let mut cfg = Config::default();
        cfg.esys_dir = tmp.path().to_string_lossy().into_owned();
        assert_eq!(
            psdzdata_dir(&cfg),
            Path::new(r"C:\Data\psdz").join("psdzdata").to_string_lossy()
        );

        cfg.psdzdata_dir = r"D:\Custom\psdzdata".to_string();
        assert_eq!(psdzdata_dir(&cfg), r"D:\Custom\psdzdata");
    }

    #[test]
    fn ista_db_validation_and_status() {
        let tmp = TempDir::new().unwrap();

        assert_eq!(ista_db_problem(""), "");
        assert_eq!(
            ista_db_status("   "),
            ("none", "Optional: not set, the shipped option titles are used".to_string())
        );

        let missing = tmp.path().join("nope.sqlite");
        assert_eq!(ista_db_problem(missing.to_str().unwrap()), "file not found");
        assert_eq!(
            ista_db_status(missing.to_str().unwrap()),
            ("bad", "\u{2717} File not found: the shipped option titles are used".to_string())
        );

        let enc = tmp.path().join("encrypted.sqlite");
        fs::write(&enc, b"not a sqlite database at all").unwrap();
        assert!(ista_db_problem(enc.to_str().unwrap()).starts_with("not a plain SQLite"));
        assert_eq!(
            ista_db_status(enc.to_str().unwrap()),
            (
                "bad",
                "\u{2717} Encrypted (ISTA's own file) or not a database: the shipped option titles are used"
                    .to_string()
            )
        );

        let wrong_db = tmp.path().join("other.sqlite");
        {
            let con = Connection::open(&wrong_db).unwrap();
            con.execute("CREATE TABLE foo(id INT)", []).unwrap();
        }
        assert!(ista_db_problem(wrong_db.to_str().unwrap()).starts_with("doesn't have"));
        assert_eq!(
            ista_db_status(wrong_db.to_str().unwrap()),
            ("bad", "\u{2717} Not ISTA's DiagDocDb: the shipped option titles are used".to_string())
        );

        let good_db = tmp.path().join("diagdocdb.sqlite");
        {
            let con = Connection::open(&good_db).unwrap();
            con.execute("CREATE TABLE XEP_SALAPAS(ID INT)", []).unwrap();
        }
        assert_eq!(ista_db_problem(good_db.to_str().unwrap()), "");
        assert_eq!(
            ista_db_status(good_db.to_str().unwrap()),
            ("ok", "\u{2713} Decrypted DiagDocDb: option titles come from ISTA".to_string())
        );
    }

    #[test]
    fn xml_root_and_paths_discovery() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();

        fs::create_dir_all(root.join("names/versioned")).unwrap();
        fs::create_dir_all(root.join("names/cheatsheet")).unwrap();
        fs::create_dir_all(root.join("definitions/sub")).unwrap();

        fs::write(root.join("names/b.tsv"), "").unwrap();
        fs::write(root.join("names/a.tsv"), "").unwrap();
        fs::write(root.join("names/versioned/v1.tsv"), "").unwrap();
        fs::write(root.join("names/cheatsheet/s1.tsv"), "").unwrap();

        let def_xml = root.join("definitions/sub/def.xml");
        fs::write(
            &def_xml,
            "<?xml version=\"1.0\"?>\n<!-- comment\nmulti -->\n<!DOCTYPE foo>\n<ns:CafdDefinition cafdId=\"000017BE\"/>",
        )
        .unwrap();
        let fdl_xml = root.join("definitions/cheat.xml");
        fs::write(&fdl_xml, "<?xml version=\"1.0\"?><FDL></FDL>").unwrap();

        assert_eq!(xml_root(&def_xml).as_deref(), Some("CafdDefinition"));
        assert_eq!(xml_root(&fdl_xml).as_deref(), Some("FDL"));

        let mut cfg = Config::default();
        cfg.esys_dir = root.to_string_lossy().into_owned();
        cfg.context = "none".to_string();
        let p = Paths::new(root, cfg);
        assert!(p.context.is_none());
        assert_eq!(p.name_files().len(), 2);
        assert_eq!(p.name_files()[0].file_name().unwrap(), "a.tsv");
        assert_eq!(p.versioned_name_files().len(), 1);
        assert_eq!(p.sheet_name_files().len(), 1);
        assert_eq!(p.contributed_xmls("definition"), vec![def_xml]);
        assert_eq!(p.contributed_xmls("cheatsheet"), vec![fdl_xml]);
        assert_eq!(
            p.runtime_dir(),
            root.join("workspace").join("runtime_cafd").join("G020")
        );
    }
}
