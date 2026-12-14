//! E-Sys detection, `E-Sys.bat` launch-recipe parsing, Java 8/11/17 & standalone Nashorn
//! management, and E-Sys / headless Nashorn script execution.
//!
//! Direct port of `ocm/esys.py`.
//!
//! Safety guarantee: nothing is ever written into the E-Sys installation folder, no `-javaagent`
//! or `JAVA_TOOL_OPTIONS` is used, and `bootstrap.js` / `agent.js` refuse to run unless
//! `-Docm.launcher=1` is passed by OpenLauncher.

use std::collections::HashMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

use anyhow::{anyhow, bail, Context, Result};
use chrono::Local;
use regex::Regex;
use zip::ZipArchive;

use crate::config::{self, Config, Paths};
use crate::manifest;
use crate::updater;

/// Built-in E-Sys main class (E-Sys 25.10 layout fallback).
pub const MAIN_CLASS: &str = "com.bmw.esys.gui.control.Framework";

/// Built-in classpath subdirectories under `<esys>\lib` (E-Sys 25.10 layout fallback).
pub const CP_DIRS: &[&str] = &[
    "3rd-party",
    "PsdZ",
    "UUID",
    "environment",
    "estcm",
    "",
    "fs",
    "odxchecker",
    r"odxchecker\odx201\lib",
    "xml",
];

/// Windows `CREATE_NO_WINDOW` creation flag.
pub const NO_WINDOW: u32 = 0x0800_0000;

/// `decrypt.js` finished, but some files could not be decrypted (ERR lines in its log; the next run retries them):
/// keep what was decrypted instead of failing the whole step (same as `esys.DECRYPT_SOME_FAILED`).
pub const DECRYPT_SOME_FAILED: i32 = 3;

/// Last Java major version that bundles Nashorn (removed in Java 15).
pub const NASHORN_LAST: u32 = 14;

/// E-Sys version prefixes the in-E-Sys Apply tools were tested on.
pub const TESTED_ESYS: &[&str] = &["25."];

/// Built-in Nashorn Shell main class (Java <= 14).
pub const BUILTIN_SHELL: &str = "jdk.nashorn.tools.Shell";

/// OpenJDK standalone Nashorn Shell main class (Java 15+).
pub const STANDALONE_SHELL: &str = "org.openjdk.nashorn.tools.Shell";

/// Settings label referenced in the Java 15+ gate message.
pub const EXPERIMENTAL_LABEL: &str = "Experimental: E-Sys 26.x (Java 17)";

/// Pinned commit in `shamair28/OpenCAFDMap` from which standalone Nashorn files are downloaded.
pub const NASHORN_COMMIT: &str = "882bca9dedf58e3dfd1c912ff920ca5469ebf6dc";

/// Base raw GitHub URL for pinned standalone Nashorn files.
pub const NASHORN_BASE_URL: &str =
    "https://raw.githubusercontent.com/shamair28/OpenCAFDMap/882bca9dedf58e3dfd1c912ff920ca5469ebf6dc/lib/nashorn/";

/// Pinned standalone Nashorn files: `(filename, byte_size, sha256_hex)`.
/// Copied verbatim from `ocm/esys.py`.
pub const NASHORN_FILES: &[(&str, u64, &str)] = &[
    (
        "nashorn-core-15.7.jar",
        2_139_093,
        "3f2b62e55b5458ba2e8a0cc4599aa3abe81b1422e31c38bb8294a7096ceee6f2",
    ),
    (
        "asm-7.3.1.jar",
        121_836,
        "2f67e11ceec819ebd88ddee5300aba699b1cbab2e20c22e97cf027d3be93959b",
    ),
    (
        "asm-analysis-7.3.1.jar",
        33_446,
        "46b8a8efd4b94facb5ab4b35afe30ee0546ae7a43d2c64e6def56c2f168fefa5",
    ),
    (
        "asm-commons-7.3.1.jar",
        71_548,
        "87cd8bb3c6bf6bcbb33fca48060c5065f66ebf6a3d7de9bf18bff51bcf156ebc",
    ),
    (
        "asm-tree-7.3.1.jar",
        52_826,
        "f91a4a8aa868c5c4665bb4fd134019a91f9f8b9216527fba295e3c8b5422b78b",
    ),
    (
        "asm-util-7.3.1.jar",
        84_817,
        "182128592742ed4883ac82bf205f137b6bfbe1234c68e6feb13759e75a85b729",
    ),
    (
        "LICENSES.md",
        1_333,
        "1b8f070366303361f1abf172ed67988fe49c5883c833f2d59978b03ff15d8183",
    ),
    (
        "LICENSE-nashorn.txt",
        19_274,
        "4b9abebc4338048a7c2dc184e9f800deb349366bdf28eb23c2677a77b4c87726",
    ),
    (
        "ADDITIONAL_LICENSE_INFO-nashorn.txt",
        2_086,
        "69369283a3e40c098832bf4fd4fe38c7b780679a2a58d8f32fa892f639ed8424",
    ),
];

/// Java 9+ module options preserved together with their following argument (or `=value`).
pub const KEEP_WITH_VALUE: &[&str] = &[
    "--add-opens",
    "--add-exports",
    "--add-modules",
    "--add-reads",
    "--enable-native-access",
];

/// UI scale presets shown in Settings.
pub const UI_SCALES: &[(&str, &str)] = &[
    ("", "E-Sys default (its own UI.Scale)"),
    ("1", "1 - no scaling"),
    ("1.25", "1.25"),
    ("1.5", "1.5"),
    ("2", "2"),
];

/// E-Sys language override presets shown in Settings.
pub const ESYS_LANGUAGES: &[(&str, &str)] = &[
    ("", "E-Sys default (its own language setting)"),
    ("en", "English"),
    ("de", "German (Deutsch)"),
];

/// Launch options `(config_key, label, help_text)`.
pub const LAUNCH_OPTIONS: &[(&str, &str, &str)] = &[
    (
        "launch_labels",
        "Name Injection",
        "Names and value labels in the CAF / FDL trees and the vehicle profile",
    ),
    (
        "launch_on_demand",
        "Build labels on demand",
        "New CAFD versions are labelled in the background",
    ),
    (
        "launch_tools",
        "Additional Utilities",
        "Compare NCD, Cheat Sheet, FA Helper and DTC in E-Sys's navigation bar",
    ),
    (
        "launch_backup",
        "FA / SVT auto-backup",
        "Copies every FA / SVT read from the car to FA\\FABak and SVT\\SVTBak",
    ),
];

/// Stderr line prefixes forwarded from headless Nashorn scripts to the caller callback.
const SCRIPT_PREFIXES: &[&str] = &["PROGRESS", "DONE", "ERR", "OK", "RESULT", "SAMPLE", "NOTE"];

/// Launch recipe parsed from `E-Sys.bat` or constructed from [`builtin_spec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatSpec {
    pub source: String,
    pub classpath: Vec<String>,
    pub cwd: PathBuf,
    pub vm_options: Vec<String>,
    pub main: String,
    pub dropped: Vec<String>,
}

// ------------------------------------------------------------------ detection & versions

/// Verify that `esys_dir` contains `jre\bin\java.exe` and `lib\esysGui.jar`.
pub fn check_esys(esys_dir: &Path) -> Result<()> {
    let java = esys_dir.join("jre").join("bin").join("java.exe");
    let jar = esys_dir.join("lib").join("esysGui.jar");
    let mut missing = Vec::new();
    if !java.exists() {
        missing.push(java.to_string_lossy().into_owned());
    }
    if !jar.exists() {
        missing.push(jar.to_string_lossy().into_owned());
    }
    if esys_dir.as_os_str().is_empty() || !missing.is_empty() {
        let what = if missing.is_empty() {
            "folder".to_string()
        } else {
            missing.join(", ")
        };
        bail!(
            "E-Sys not found in '{}' (missing {what}). Set the E-Sys folder in OpenLauncher.",
            esys_dir.display()
        );
    }
    Ok(())
}

/// Extract E-Sys version from `lib\esysGui.jar`'s `META-INF/MANIFEST.MF`
/// (`Implementation-Version`, supporting JAR manifest continuation lines), falling back to a
/// `RELEASENOTES_<ver>` filename in `esys_dir`. Returns `""` if unknown.
pub fn esys_version(esys_dir: &Path) -> String {
    static IMPL_VER_RE: OnceLock<Regex> = OnceLock::new();
    static RN_RE: OnceLock<Regex> = OnceLock::new();

    let jar_path = esys_dir.join("lib").join("esysGui.jar");
    if let Ok(file) = File::open(&jar_path) {
        if let Ok(mut archive) = ZipArchive::new(file) {
            if let Ok(mut mf) = archive.by_name("META-INF/MANIFEST.MF") {
                let mut bytes = Vec::new();
                if mf.read_to_end(&mut bytes).is_ok() {
                    let raw: String = bytes.into_iter().map(|b| b as char).collect();
                    // Unfold JAR manifest continuation lines (CRLF + space or LF + space).
                    let unfolded = raw.replace("\r\n ", "").replace("\n ", "");
                    let re = IMPL_VER_RE
                        .get_or_init(|| Regex::new(r"(?m)^Implementation-Version:\s*(\S+)").unwrap());
                    if let Some(caps) = re.captures(&unfolded) {
                        if let Some(m) = caps.get(1) {
                            return m.as_str().to_string();
                        }
                    }
                }
            }
        }
    }

    if let Ok(rd) = fs::read_dir(esys_dir) {
        let re = RN_RE.get_or_init(|| Regex::new(r"(?i)^RELEASENOTES_(\d+(?:\.\d+)+)").unwrap());
        let mut names: Vec<String> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        for f in names {
            if let Some(caps) = re.captures(&f) {
                if let Some(m) = caps.get(1) {
                    return m.as_str().to_string();
                }
            }
        }
    }

    String::new()
}

/// Parse a Java version string (e.g. `"1.8.0_292"` -> `8`, `"11.0.15"` -> `11`, `"17.0.16"` -> `17`).
pub fn parse_java_major(v: &str) -> Option<u32> {
    let parts: Vec<&str> = v.trim().split('.').collect();
    let target = if parts.first() == Some(&"1") && parts.len() > 1 {
        parts[1]
    } else {
        parts.first().copied()?
    };
    let digits: String = target.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u32>().ok()
    }
}

/// Detect the major version of E-Sys's bundled JRE:
/// 1. `JAVA_VERSION="..."` in `jre\release`
/// 2. `jre\lib\rt.jar` present -> `Some(8)`
/// 3. Run `jre\bin\java.exe -version` with `CREATE_NO_WINDOW` and scrubbed environment.
pub fn java_major(esys_dir: &Path) -> Option<u32> {
    static RELEASE_RE: OnceLock<Regex> = OnceLock::new();
    static VER_RE: OnceLock<Regex> = OnceLock::new();

    let jre = esys_dir.join("jre");
    if let Ok(bytes) = fs::read(jre.join("release")) {
        let text: String = bytes.into_iter().map(|b| b as char).collect();
        let re = RELEASE_RE.get_or_init(|| Regex::new(r#"JAVA_VERSION="([^"]+)""#).unwrap());
        if let Some(caps) = re.captures(&text) {
            if let Some(v) = caps.get(1).and_then(|m| parse_java_major(m.as_str())) {
                return Some(v);
            }
        }
    }

    if jre.join("lib").join("rt.jar").exists() {
        return Some(8);
    }

    let java_exe = jre.join("bin").join("java.exe");
    if !java_exe.exists() {
        return None;
    }

    let mut cmd = Command::new(&java_exe);
    cmd.arg("-version")
        .env_clear()
        .envs(env_for(esys_dir))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    let re = VER_RE.get_or_init(|| Regex::new(r#"version "([^"]+)""#).unwrap());
    let caps = re.captures(&stderr)?;
    parse_java_major(caps.get(1)?.as_str())
}

/// Return `-Dnashorn.args=--no-deprecation-warning` ONLY on Java 11–14.
/// Java 8 refuses to start with it, and standalone Nashorn (Java 15+) does not warn.
pub fn nashorn_options(java_ver: u32) -> Vec<String> {
    if (11..=NASHORN_LAST).contains(&java_ver) {
        vec!["-Dnashorn.args=--no-deprecation-warning".to_string()]
    } else {
        Vec::new()
    }
}

/// Nashorn Shell main class for `java_ver`.
pub fn shell_class(java_ver: u32) -> &'static str {
    if java_ver <= NASHORN_LAST {
        BUILTIN_SHELL
    } else {
        STANDALONE_SHELL
    }
}

// ------------------------------------------------------------------ standalone Nashorn (Java 15+)

/// Workspace destination for downloaded standalone Nashorn jars (`<workspace>\lib\nashorn`).
pub fn nashorn_download_dir(workspace: &Path) -> PathBuf {
    workspace.join("lib").join("nashorn")
}

fn jars_in(folder: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut jars: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| {
                        let low = n.to_ascii_lowercase();
                        low.ends_with(".jar") && !low.ends_with("-sources.jar")
                    })
                    .unwrap_or(false)
        })
        .collect();
    jars.sort_by(|a, b| a.to_string_lossy().cmp(&b.to_string_lossy()));
    let has_core = jars.iter().any(|j| {
        j.file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.starts_with("nashorn-core-"))
            .unwrap_or(false)
    });
    if has_core {
        jars
    } else {
        Vec::new()
    }
}

fn downloaded_ok(folder: &Path) -> bool {
    NASHORN_FILES.iter().all(|(name, size, _sha)| {
        let p = folder.join(name);
        fs::metadata(&p)
            .map(|m| m.is_file() && m.len() == *size)
            .unwrap_or(false)
    })
}

/// Locate standalone Nashorn jars: checks `<root>\lib\nashorn` (git clone) first, then
/// `<workspace>\lib\nashorn` (downloaded copy, verified for presence + sizes). Excludes
/// `*-sources.jar`. Returns `None` if neither is usable.
pub fn nashorn_jars(root: &Path, workspace: &Path) -> Option<Vec<PathBuf>> {
    let repo_jars = jars_in(&root.join("lib").join("nashorn"));
    if !repo_jars.is_empty() {
        return Some(repo_jars);
    }
    let dl = nashorn_download_dir(workspace);
    if downloaded_ok(&dl) {
        let dl_jars = jars_in(&dl);
        if !dl_jars.is_empty() {
            return Some(dl_jars);
        }
    }
    None
}

pub(crate) fn ensure_nashorn_with<F>(
    root: &Path,
    workspace: &Path,
    mut out: impl FnMut(&str),
    mut fetch: F,
) -> Result<Vec<PathBuf>>
where
    F: FnMut(&str, usize) -> Result<Vec<u8>>,
{
    if let Some(jars) = nashorn_jars(root, workspace) {
        return Ok(jars);
    }
    let d = nashorn_download_dir(workspace);
    let tmp = workspace.join("lib").join("nashorn.download");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp)?;

    let total: u64 = NASHORN_FILES.iter().map(|(_, sz, _)| *sz).sum();
    out(&format!(
        "This E-Sys runs on Java 15 or newer: downloading the standalone Nashorn ({} KB) from the Open CAFD Map repository (once)",
        total / 1024
    ));

    let dl_result: Result<()> = (|| {
        for &(name, size, sha) in NASHORN_FILES {
            let url = format!("{NASHORN_BASE_URL}{name}");
            let data = fetch(&url, size as usize).map_err(|e| {
                anyhow!("Couldn't download the standalone Nashorn this E-Sys needs: {e}")
            })?;
            if data.len() as u64 != size || manifest::sha256_bytes(&data) != sha {
                bail!("{name}: the download doesn't match its SHA-256; nothing was installed");
            }
            fs::write(tmp.join(name), &data)?;
        }
        Ok(())
    })();

    if let Err(e) = dl_result {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }

    let _ = fs::remove_dir_all(&d);
    if let Some(parent) = d.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Err(e) = fs::rename(&tmp, &d) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e).with_context(|| {
            format!(
                "failed to install standalone Nashorn into {}",
                d.display()
            )
        });
    }
    out(&format!("Standalone Nashorn installed in {}", d.display()));
    nashorn_jars(root, workspace)
        .ok_or_else(|| anyhow!("Standalone Nashorn jars missing after download"))
}

/// Ensure standalone Nashorn jars are present (downloading from `NASHORN_COMMIT` with SHA-256
/// verification into `<workspace>\lib\nashorn` if needed).
pub fn ensure_nashorn(
    root: &Path,
    workspace: &Path,
    out: impl FnMut(&str),
) -> Result<Vec<PathBuf>> {
    ensure_nashorn_with(root, workspace, out, |url, limit| {
        updater::http_get(url, limit, 30)
    })
}

/// Check the E-Sys JRE's Java version and gate Java 15+ behind `cfg.experimental_java17`.
/// Downloads standalone Nashorn if needed on Java 15+. Returns the detected Java major version.
pub fn check_java(paths: &Paths, out: impl FnMut(&str)) -> Result<u32> {
    let esys_dir = Path::new(&paths.cfg.esys_dir);
    let j = java_major(esys_dir).unwrap_or(0);
    if j > NASHORN_LAST {
        let ver = esys_version(esys_dir);
        let ver_disp = if ver.is_empty() {
            "unknown version"
        } else {
            &ver
        };
        if !paths.cfg.experimental_java17 {
            bail!(
                "This E-Sys ({ver_disp}) uses Java {j}. OpenLauncher's support for it is experimental: turn on Settings > Options > \"{EXPERIMENTAL_LABEL}\" to try it."
            );
        }
        ensure_nashorn(&paths.root, &paths.workspace, out)?;
    }
    Ok(j)
}

// ------------------------------------------------------------------ E-Sys.bat parsing

/// Built-in E-Sys 25.10 classpath entries.
pub fn builtin_classpath(esys_dir: &Path) -> Vec<String> {
    let lib = esys_dir.join("lib");
    CP_DIRS
        .iter()
        .map(|d| {
            let mut p = lib.clone();
            if !d.is_empty() {
                for seg in d.split(['\\', '/']) {
                    if !seg.is_empty() {
                        p.push(seg);
                    }
                }
            }
            p.push("*");
            p.to_string_lossy().into_owned()
        })
        .collect()
}

/// Built-in E-Sys 25.10 launch recipe used when `E-Sys.bat` cannot be parsed.
pub fn builtin_spec(esys_dir: &Path, props: &HashMap<String, String>) -> BatSpec {
    let cacerts = esys_dir
        .join("jre")
        .join("lib")
        .join("security")
        .join("cacerts");
    let max_http = props
        .get("HttpUpdate.MaxHttpThroughput")
        .map(String::as_str)
        .unwrap_or("10000000");
    let ui_scale = props
        .get("UI.Scale")
        .map(String::as_str)
        .unwrap_or("auto");
    let vm_options = vec![
        "-Xmx1024m".to_string(),
        "-XX:ThreadStackSize=1024".to_string(),
        "-Dcom.sun.management.jmxremote".to_string(),
        "-XX:+UseG1GC".to_string(),
        format!("-Djavax.net.ssl.trustStore={}", cacerts.display()),
        "-Djavax.net.ssl.trustStoreType=jks".to_string(),
        "-Dcom.sun.security.enableAIAcaIssuers=true".to_string(),
        format!("-DmaxHttpThroughput={max_http}"),
        "-Dsun.java2d.uiScale.enabled=true".to_string(),
        format!("-Dsun.java2d.uiScale={ui_scale}"),
    ];
    BatSpec {
        source: "built-in (E-Sys 25.10 layout)".to_string(),
        classpath: builtin_classpath(esys_dir),
        cwd: esys_dir.join("lib").join("environment"),
        vm_options,
        main: MAIN_CLASS.to_string(),
        dropped: Vec::new(),
    }
}

fn expand_bat_vars(s: &str, env_map: &HashMap<String, String>, esys_dir: &Path) -> String {
    static DP0_RE: OnceLock<Regex> = OnceLock::new();
    static VAR_RE: OnceLock<Regex> = OnceLock::new();

    let dp0_re = DP0_RE.get_or_init(|| Regex::new(r"(?i)%~dp0").unwrap());
    let dp0_val = format!(
        "{}\\",
        esys_dir.to_string_lossy().trim_end_matches(['\\', '/'])
    );
    let step1 = dp0_re.replace_all(s, |_caps: &regex::Captures| dp0_val.as_str());

    let var_re = VAR_RE.get_or_init(|| Regex::new(r"%([^%\s]+?)%").unwrap());
    var_re
        .replace_all(&step1, |caps: &regex::Captures| {
            let name = caps[1].split(':').next().unwrap_or("").to_ascii_uppercase();
            env_map.get(&name).cloned().unwrap_or_default()
        })
        .into_owned()
}

/// Normalize a path string similarly to Python's `os.path.normpath` on Windows.
fn norm_path(raw: &str) -> PathBuf {
    let unified = if cfg!(windows) {
        raw.replace('/', "\\")
    } else {
        raw.to_string()
    };
    let path = Path::new(&unified);
    let mut prefix: Option<std::ffi::OsString> = None;
    let mut has_root = false;
    let mut parts: Vec<std::ffi::OsString> = Vec::new();

    for comp in path.components() {
        match comp {
            Component::Prefix(p) => prefix = Some(p.as_os_str().to_os_string()),
            Component::RootDir => has_root = true,
            Component::CurDir => {}
            Component::ParentDir => {
                if let Some(last) = parts.last() {
                    if last != ".." {
                        parts.pop();
                        continue;
                    }
                }
                if !has_root {
                    parts.push(std::ffi::OsString::from(".."));
                }
            }
            Component::Normal(s) => parts.push(s.to_os_string()),
        }
    }

    let mut out = PathBuf::new();
    if let Some(p) = prefix {
        out.push(p);
    }
    if has_root {
        out.push(std::path::MAIN_SEPARATOR_STR);
    }
    for part in parts {
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Minimal POSIX `shlex.split` equivalent for tokenizing the `javaw` command line.
fn shlex_split_posix(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' {
                in_single = false;
            } else {
                cur.push(c);
            }
        } else if in_double {
            if c == '"' {
                in_double = false;
            } else if c == '\\' {
                if let Some(&next) = chars.peek() {
                    if matches!(next, '"' | '\\' | '$' | '`' | '\n') {
                        cur.push(chars.next().unwrap());
                    } else {
                        cur.push(c);
                    }
                } else {
                    cur.push(c);
                }
            } else {
                cur.push(c);
            }
        } else if c.is_whitespace() {
            if in_token {
                tokens.push(std::mem::take(&mut cur));
                in_token = false;
            }
        } else if c == '\'' {
            in_single = true;
            in_token = true;
        } else if c == '"' {
            in_double = true;
            in_token = true;
        } else if c == '\\' {
            in_token = true;
            if let Some(next) = chars.next() {
                cur.push(next);
            }
        } else {
            in_token = true;
            cur.push(c);
        }
    }
    if in_token {
        tokens.push(cur);
    }
    tokens
}

/// Parse the safe subset of `<esys_dir>\E-Sys.bat` (Latin-1).
///
/// Interprets `for /f ... findstr /r "^Key=" ... do set "VAR=prefix%%a"`, `set`, `cd`, and the
/// `javaw` invocation line. Skips `rem`, `::`, `@`, `echo`, `if`, other `for`, `goto`, labels,
/// `pushd`, `popd`, `exit`. Keeps `-cp/-classpath`, module options with their values
/// (`KEEP_WITH_VALUE`), `-X*`, and `-D*`; drops `-splash:` and records other `-*` options in
/// `dropped`.
pub fn parse_bat(esys_dir: &Path, props: &HashMap<String, String>) -> Option<BatSpec> {
    static FOR_FINDSTR_RE: OnceLock<Regex> = OnceLock::new();
    static SET_RE: OnceLock<Regex> = OnceLock::new();
    static CD_RE: OnceLock<Regex> = OnceLock::new();
    static JAVAW_LINE_RE: OnceLock<Regex> = OnceLock::new();
    static JAVAW_TOK_RE: OnceLock<Regex> = OnceLock::new();

    let bat = esys_dir.join("E-Sys.bat");
    let bytes = fs::read(&bat).ok()?;
    let content: String = bytes.into_iter().map(|b| b as char).collect();

    let mut env_map: HashMap<String, String> = env::vars()
        .map(|(k, v)| (k.to_ascii_uppercase(), v))
        .collect();
    env_map.remove("CLASSPATH");

    let mut cwd = esys_dir.join("lib").join("environment");
    let mut dropped = Vec::new();

    let for_re = FOR_FINDSTR_RE.get_or_init(|| {
        Regex::new(
            r#"(?i)^for\s+/f\s.*findstr\s+/r\s+"\^([^"=]+?)="\s.*\bdo\s+set\s+"?(\w+)=([^"%]*)%%a"?\s*$"#,
        )
        .unwrap()
    });
    let set_re = SET_RE.get_or_init(|| Regex::new(r#"(?i)^set\s+"?(\w+)=(.*?)"?\s*$"#).unwrap());
    let cd_re = CD_RE.get_or_init(|| Regex::new(r"(?i)^cd\s+(?:/d\s+)?(.+)$").unwrap());
    let javaw_line_re = JAVAW_LINE_RE
        .get_or_init(|| Regex::new(r#"(?:^|\s|"|\\|/)javaw(?:\.exe)?"?(?:\s|$)"#).unwrap());
    let javaw_tok_re = JAVAW_TOK_RE.get_or_init(|| Regex::new(r"(?i)javaw(?:\.exe)?$").unwrap());

    for raw in content.lines() {
        let line = raw.trim();
        let low = line.to_ascii_lowercase();
        if line.is_empty()
            || low.starts_with("rem")
            || low.starts_with("::")
            || low.starts_with('@')
            || low.starts_with("echo")
        {
            continue;
        }
        if let Some(caps) = for_re.captures(line) {
            let key = caps[1].replace(r"\.", ".");
            if let Some(val) = props.get(&key) {
                env_map.insert(
                    caps[2].to_ascii_uppercase(),
                    format!("{}{}", &caps[3], val),
                );
            }
            continue;
        }
        if low.starts_with("if ")
            || low.starts_with("for ")
            || low.starts_with("goto")
            || low.starts_with(':')
            || low.starts_with("pushd")
            || low.starts_with("popd")
            || low.starts_with("exit")
        {
            continue;
        }
        if let Some(caps) = set_re.captures(line) {
            let val = expand_bat_vars(&caps[2], &env_map, esys_dir);
            env_map.insert(caps[1].to_ascii_uppercase(), val);
            continue;
        }
        if let Some(caps) = cd_re.captures(line) {
            let dir_expr = caps[1].trim_matches('"');
            let expanded = expand_bat_vars(dir_expr, &env_map, esys_dir);
            cwd = norm_path(&expanded);
            continue;
        }
        if javaw_line_re.is_match(&low) {
            let expanded = expand_bat_vars(line, &env_map, esys_dir).replace('\\', "/");
            let toks = shlex_split_posix(&expanded);
            let Some(i) = toks.iter().position(|t| javaw_tok_re.is_match(t)) else {
                continue;
            };
            let rest = &toks[i + 1..];
            let mut opts: Vec<String> = Vec::new();
            let mut cp: Option<Vec<String>> = None;
            let mut main: Option<String> = None;
            let mut k = 0;
            while k < rest.len() {
                let t = &rest[k];
                if (t == "-cp" || t == "-classpath") && k + 1 < rest.len() {
                    cp = Some(rest[k + 1].split(';').map(String::from).collect());
                    k += 2;
                    continue;
                }
                if KEEP_WITH_VALUE.contains(&t.as_str()) && k + 1 < rest.len() {
                    opts.push(t.clone());
                    opts.push(rest[k + 1].clone());
                    k += 2;
                    continue;
                }
                if KEEP_WITH_VALUE.contains(&t.split('=').next().unwrap_or("")) {
                    opts.push(t.clone());
                } else if t.starts_with("-splash:") {
                    // OpenLauncher shows its own splash.
                } else if t.starts_with("-X") || t.starts_with("-D") {
                    opts.push(t.replace('/', r"\"));
                } else if t.starts_with('-') {
                    dropped.push(t.clone());
                } else {
                    main = Some(t.clone());
                    break;
                }
                k += 1;
            }
            let raw_cp = cp.unwrap_or_else(|| {
                env_map
                    .get("CLASSPATH")
                    .map(|v| v.split(';').map(String::from).collect())
                    .unwrap_or_default()
            });
            let norm_cp: Vec<String> = raw_cp
                .into_iter()
                .filter(|c| !c.trim().is_empty())
                .map(|c| norm_path(&c).to_string_lossy().into_owned())
                .collect();
            let main = main?;
            if norm_cp.is_empty() {
                return None;
            }
            return Some(BatSpec {
                source: "E-Sys.bat".to_string(),
                classpath: norm_cp,
                cwd,
                vm_options: opts,
                main,
                dropped,
            });
        }
    }
    None
}

/// Launch recipe for `esys_dir`: `parse_bat` if valid and its `cwd` exists, else `builtin_spec`.
pub fn launch_spec(esys_dir: &Path, props: &HashMap<String, String>) -> BatSpec {
    if let Some(spec) = parse_bat(esys_dir, props) {
        if spec.cwd.is_dir() {
            return spec;
        }
    }
    builtin_spec(esys_dir, props)
}

/// Extract Java 9+ module options (`--add-opens`, etc.) from `spec.vm_options`.
pub fn module_options(spec: &BatSpec) -> Vec<String> {
    let mut out = Vec::new();
    let opts = &spec.vm_options;
    let mut i = 0;
    while i < opts.len() {
        let o = &opts[i];
        if KEEP_WITH_VALUE.contains(&o.as_str()) && i + 1 < opts.len() {
            out.push(o.clone());
            out.push(opts[i + 1].clone());
            i += 2;
            continue;
        }
        if let Some((head, _)) = o.split_once('=') {
            if KEEP_WITH_VALUE.contains(&head) {
                out.push(o.clone());
            }
        }
        i += 1;
    }
    out
}

/// Extract `-D*` system properties from `spec.vm_options` (e.g. `java.endorsed.dirs` on E-Sys 3.x).
pub fn d_options(spec: &BatSpec) -> Vec<String> {
    spec.vm_options
        .iter()
        .filter(|o| o.starts_with("-D"))
        .cloned()
        .collect()
}

// ------------------------------------------------------------------ environment & launch options

/// Build a clean JVM environment for E-Sys:
/// - sets `JAVA_HOME=<esys>\jre`
/// - prepends `<esys>\jre\bin` and appends `C:\EDIABAS\Bin;C:\EC-Apps\EDIABAS\Bin` to `PATH`
/// - removes `JAVA_TOOL_OPTIONS`, `_JAVA_OPTIONS`, `JDK_JAVA_OPTIONS` (case-insensitive).
pub fn env_for(esys_dir: &Path) -> Vec<(String, String)> {
    let jre = esys_dir.join("jre");
    let jre_bin = jre.join("bin");
    let mut existing_path = String::new();
    let mut out: Vec<(String, String)> = Vec::new();

    for (k, v) in env::vars() {
        if k.eq_ignore_ascii_case("JAVA_TOOL_OPTIONS")
            || k.eq_ignore_ascii_case("_JAVA_OPTIONS")
            || k.eq_ignore_ascii_case("JDK_JAVA_OPTIONS")
            || k.eq_ignore_ascii_case("JAVA_HOME")
        {
            continue;
        }
        if k.eq_ignore_ascii_case("PATH") {
            existing_path = v;
            continue;
        }
        out.push((k, v));
    }

    let sep = if cfg!(windows) { ";" } else { ":" };
    let new_path = [
        jre_bin.to_string_lossy().into_owned(),
        existing_path,
        r"C:\EDIABAS\Bin".to_string(),
        r"C:\EC-Apps\EDIABAS\Bin".to_string(),
    ]
    .join(sep);

    out.push(("JAVA_HOME".to_string(), jre.to_string_lossy().into_owned()));
    out.push(("PATH".to_string(), new_path));
    out
}

/// Map a stored UI scale value to its Settings display label.
pub fn ui_scale_label(value: &str) -> String {
    let trimmed = value.trim();
    for &(v, label) in UI_SCALES {
        if v == trimmed {
            return label.to_string();
        }
    }
    trimmed.to_string()
}

/// Normalize a Settings UI scale label or typed number into the stored config value (`""` = default).
pub fn ui_scale_value(text: &str) -> String {
    static NUM_RE: OnceLock<Regex> = OnceLock::new();
    let t = text.trim();
    for &(v, label) in UI_SCALES {
        if t == label {
            return v.to_string();
        }
    }
    if t.is_empty() {
        return String::new();
    }
    let first = t.split(' ').next().unwrap_or("");
    let re = NUM_RE.get_or_init(|| Regex::new(r"^\d+(?:\.\d+)?$").unwrap());
    if re.is_match(first) {
        first.to_string()
    } else {
        String::new()
    }
}

/// Map a stored E-Sys language override to its Settings display label.
pub fn esys_language_label(value: &str) -> &'static str {
    let t = value.trim();
    for &(v, label) in ESYS_LANGUAGES {
        if v == t {
            return label;
        }
    }
    ESYS_LANGUAGES[0].1
}

/// Normalize a Settings E-Sys language label or stored code into `""`, `"en"`, or `"de"`.
pub fn esys_language_value(text: &str) -> &'static str {
    let t = text.trim();
    if t.is_empty() {
        return "";
    }
    for &(v, label) in ESYS_LANGUAGES {
        if t == v || t == label {
            return v;
        }
    }
    ""
}

/// Labels of launch options currently disabled (`Build labels on demand` counts as off when
/// `Name Injection` is off).
pub fn options_off(cfg: &Config) -> Vec<&'static str> {
    let mut off = Vec::new();
    for &(key, label, _) in LAUNCH_OPTIONS {
        let on = match key {
            "launch_labels" => cfg.launch_labels,
            "launch_on_demand" => cfg.launch_labels && cfg.launch_on_demand,
            "launch_tools" => cfg.launch_tools,
            "launch_backup" => cfg.launch_backup,
            _ => true,
        };
        if !on {
            off.push(label);
        }
    }
    off
}

/// E-Sys VM options from `spec`, with OpenLauncher's UI-scale override applied if set.
pub fn vm_options(cfg: &Config, spec: &BatSpec) -> Vec<String> {
    let mut opts = spec.vm_options.clone();
    let scale = ui_scale_value(&cfg.esys_ui_scale);
    if !scale.is_empty() {
        opts.retain(|o| !o.starts_with("-Dsun.java2d.uiScale="));
        opts.push(format!("-Dsun.java2d.uiScale={scale}"));
        if !opts.iter().any(|o| o == "-Dsun.java2d.uiScale.enabled=true") {
            opts.push("-Dsun.java2d.uiScale.enabled=true".to_string());
        }
    }
    opts
}

/// Path to OpenLauncher's animated splash (`<root>\assets\openlauncher.gif`), falling back to
/// E-Sys's own `../splash.gif`.
pub fn splash_image(root: &Path) -> String {
    let own = root.join("assets").join("openlauncher.gif");
    if own.exists() {
        own.to_string_lossy().into_owned()
    } else {
        "../splash.gif".to_string()
    }
}

fn find_python_on_path() -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    let candidates: &[&str] = if cfg!(windows) {
        &["pythonw.exe", "python.exe"]
    } else {
        &["python3", "python"]
    };
    for name in candidates {
        for dir in env::split_paths(&path_var) {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Build the full `javaw.exe` launch command, working directory, `BatSpec`, and Java major version.
///
/// Includes all Appendix A `-Docm.*` properties plus `-Docm.exe` and `-Docm.root` for the Rust
/// binary, while retaining `-Docm.tools` and optional `-Docm.python` for legacy compatibility.
pub fn launch_command(
    paths: &Paths,
    exe_path: Option<&Path>,
) -> Result<(Vec<String>, PathBuf, BatSpec, u32)> {
    let esys_dir = Path::new(&paths.cfg.esys_dir);
    check_esys(esys_dir)?;
    let java_ver = check_java(paths, |_| {})?;
    let props_map = config::esys_properties(esys_dir);
    let spec = launch_spec(esys_dir, &props_map);

    fs::create_dir_all(&paths.generated)?;
    fs::create_dir_all(&paths.logs)?;

    let javaw = esys_dir.join("jre").join("bin").join("javaw.exe");
    let home = props_map.get("Path.Home").map(String::as_str).unwrap_or("");
    let cafdir = if home.is_empty() {
        PathBuf::from("CAF")
    } else {
        Path::new(home).join("CAF")
    };
    let resolved_exe = exe_path
        .map(Path::to_path_buf)
        .or_else(|| env::current_exe().ok());

    let mut ocm_props = vec![
        "-Docm.launcher=1".to_string(),
        format!("-Docm.defs={}", paths.generated.display()),
        format!("-Docm.contrib={}", paths.contrib.display()),
        format!(
            "-Docm.agent={}",
            paths.esys_scripts.join("agent.js").display()
        ),
        format!("-Docm.log={}", paths.logs.join("agent.log").display()),
        format!("-Docm.series={}", paths.cfg.series),
        format!("-Docm.root={}", paths.root.display()),
    ];
    if let Some(exe) = resolved_exe {
        ocm_props.push(format!("-Docm.exe={}", exe.display()));
    }
    if let Some(py) = find_python_on_path() {
        ocm_props.push(format!("-Docm.python={}", py.display()));
    }
    ocm_props.extend([
        format!("-Docm.feature.labels={}", usize::from(paths.cfg.launch_labels)),
        format!("-Docm.feature.tools={}", usize::from(paths.cfg.launch_tools)),
        format!("-Docm.feature.backup={}", usize::from(paths.cfg.launch_backup)),
        format!("-Docm.tools={}", paths.root.join("ocm").display()),
        format!("-Docm.cafdir={}", cafdir.display()),
        format!("-Docm.datadir={home}"),
        format!("-Docm.cheatdir={}", paths.cfg.cheat_sheets_dir),
        format!("-Docm.main={}", spec.main),
        format!("-Docm.esysVersion={}", esys_version(esys_dir)),
        format!("-Docm.testedEsys={}", TESTED_ESYS.join(",")),
        format!(
            "-Docm.tryUntested={}",
            if paths.cfg.try_untested_esys { "1" } else { "0" }
        ),
        format!(
            "-Docm.experimental={}",
            if java_ver > NASHORN_LAST { "1" } else { "0" }
        ),
        format!(
            "-Docm.ui={}",
            if paths.cfg.ui_language == "zh-CN" {
                "zh-CN"
            } else {
                "en"
            }
        ),
        format!(
            "-Docm.esysLanguage={}",
            esys_language_value(&paths.cfg.esys_language)
        ),
    ]);
    ocm_props.extend(nashorn_options(java_ver));
    if paths.cfg.launch_labels && paths.cfg.launch_on_demand {
        ocm_props.push(format!("-Docm.runtime={}", paths.runtime_dir().display()));
    }

    let mut cp_entries: Vec<String> = Vec::new();
    if java_ver > NASHORN_LAST {
        if let Some(jars) = nashorn_jars(&paths.root, &paths.workspace) {
            cp_entries.extend(jars.into_iter().map(|p| p.to_string_lossy().into_owned()));
        }
    }
    cp_entries.extend(spec.classpath.iter().cloned());

    let mut cmd = Vec::new();
    cmd.push(javaw.to_string_lossy().into_owned());
    cmd.extend(vm_options(&paths.cfg, &spec));
    cmd.extend(ocm_props);
    cmd.push("-cp".to_string());
    cmd.push(cp_entries.join(";"));
    cmd.push(format!("-splash:{}", splash_image(&paths.root)));
    cmd.push(shell_class(java_ver).to_string());
    cmd.push(
        paths
            .esys_scripts
            .join("bootstrap.js")
            .to_string_lossy()
            .into_owned(),
    );

    let cwd = spec.cwd.clone();
    Ok((cmd, cwd, spec, java_ver))
}

/// Path to `workspace\logs\esys.log`.
pub fn esys_log_path(paths: &Paths) -> PathBuf {
    paths.logs.join("esys.log")
}

/// Return the last `n` non-empty, non-`#` lines of `esys.log`.
pub fn log_tail(paths: &Paths, n: usize) -> Vec<String> {
    let Ok(bytes) = fs::read(esys_log_path(paths)) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<String> = text
        .lines()
        .map(|l| l.trim_end().to_string())
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .collect();
    if lines.len() <= n {
        lines
    } else {
        lines[lines.len() - n..].to_vec()
    }
}

fn format_cmdline_for_log(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if a.is_empty() || a.contains([' ', '\t', '"']) {
                format!("\"{}\"", a.replace('"', r#"\""#))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Start E-Sys (either clean boot via `E-Sys.bat` when `cfg.launch_clean` is true, or with the
/// OpenLauncher Nashorn bootstrap and diagnostic `esys.log` header).
pub fn launch(paths: &Paths, exe_path: Option<&Path>) -> Result<Child> {
    let esys_dir = Path::new(&paths.cfg.esys_dir);
    if paths.cfg.launch_clean {
        check_esys(esys_dir)?;
        let bat = esys_dir.join("E-Sys.bat");
        if !bat.exists() {
            bail!(
                "Clean boot needs {}, which doesn't exist in this E-Sys folder.",
                bat.display()
            );
        }
        let mut cmd = Command::new("cmd");
        cmd.arg("/c")
            .arg(&bat)
            .current_dir(esys_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(NO_WINDOW);
        }
        return cmd.spawn().context("failed to start E-Sys.bat for clean boot");
    }

    let (cmd_args, cwd, spec, java_ver) = launch_command(paths, exe_path)?;
    let log_path = esys_log_path(paths);
    if log_path.exists() {
        let prev = paths.logs.join("esys.prev.log");
        let _ = fs::rename(&log_path, &prev);
    }

    let mut lf = File::create(&log_path)
        .with_context(|| format!("failed to open {}", log_path.display()))?;
    let app_ver = config::app_version(&paths.root);
    let ver_str = if app_ver.is_empty() {
        "(source checkout)"
    } else {
        &app_ver
    };
    let ev = esys_version(esys_dir);
    let ev_str = if ev.is_empty() { "?" } else { &ev };
    let jv_str = if java_ver > 0 {
        java_ver.to_string()
    } else {
        "?".to_string()
    };
    let now = Local::now().format("%Y-%m-%d %H:%M:%S");
    writeln!(lf, "# OpenLauncher {ver_str} starting E-Sys {now}")?;
    writeln!(
        lf,
        "# E-Sys {ev_str} in {}, Java {jv_str}",
        esys_dir.display()
    )?;
    writeln!(
        lf,
        "# launch recipe: {}; main class {}; working folder {}",
        spec.source,
        spec.main,
        spec.cwd.display()
    )?;
    if !spec.dropped.is_empty() {
        writeln!(
            lf,
            "# options in E-Sys.bat not used: {}",
            spec.dropped.join(" ")
        )?;
    }
    if java_ver > NASHORN_LAST {
        let nashorn_from = nashorn_jars(&paths.root, &paths.workspace)
            .and_then(|v| v.first().and_then(|p| p.parent().map(Path::to_path_buf)))
            .unwrap_or_else(|| paths.root.join("lib").join("nashorn"));
        writeln!(
            lf,
            "# {EXPERIMENTAL_LABEL}: on (standalone Nashorn from {})",
            nashorn_from.display()
        )?;
    }
    let off = options_off(&paths.cfg);
    if !off.is_empty() {
        writeln!(lf, "# launch options off: {}", off.join(", "))?;
    }
    let scale = ui_scale_value(&paths.cfg.esys_ui_scale);
    if !scale.is_empty() {
        writeln!(lf, "# UI scale set in OpenLauncher: {scale}")?;
    }
    if !esys_language_value(&paths.cfg.esys_language).is_empty() {
        writeln!(
            lf,
            "# E-Sys language set in OpenLauncher: {}",
            esys_language_label(&paths.cfg.esys_language)
        )?;
    }
    writeln!(lf, "# command: {}\n", format_cmdline_for_log(&cmd_args))?;
    lf.flush()?;

    let lf_err = lf.try_clone()?;
    let mut cmd = Command::new(&cmd_args[0]);
    cmd.args(&cmd_args[1..])
        .current_dir(&cwd)
        .env_clear()
        .envs(env_for(esys_dir))
        .stdin(Stdio::null())
        .stdout(Stdio::from(lf))
        .stderr(Stdio::from(lf_err));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(NO_WINDOW);
    }
    cmd.spawn().context("failed to start E-Sys (javaw.exe)")
}

/// Run a headless Nashorn script on E-Sys's classpath (`java.exe -Xmx2048m ...`).
///
/// Discards noisy PsdZ stdout; streams stderr line by line to `log_file` (when provided) and
/// forwards lines starting with `PROGRESS`, `DONE`, `ERR`, `OK`, `RESULT`, `SAMPLE`, `NOTE` to
/// `on_line`. Returns the process exit code.
pub fn run_script(
    paths: &Paths,
    script: &Path,
    args: &[String],
    log_file: Option<&Path>,
    mut on_line: impl FnMut(&str),
) -> Result<i32> {
    let esys_dir = Path::new(&paths.cfg.esys_dir);
    check_esys(esys_dir)?;
    let java_ver = check_java(paths, |_| {})?;
    let props_map = config::esys_properties(esys_dir);
    let spec = launch_spec(esys_dir, &props_map);

    let java = esys_dir.join("jre").join("bin").join("java.exe");
    let mut cp_entries: Vec<String> = Vec::new();
    if java_ver > NASHORN_LAST {
        if let Some(jars) = nashorn_jars(&paths.root, &paths.workspace) {
            cp_entries.extend(jars.into_iter().map(|p| p.to_string_lossy().into_owned()));
        }
    }
    cp_entries.extend(spec.classpath.iter().cloned());

    let mut cmd = Command::new(&java);
    cmd.arg("-Xmx2048m")
        .args(module_options(&spec))
        .args(d_options(&spec))
        .args(nashorn_options(java_ver))
        .arg("-cp")
        .arg(cp_entries.join(";"))
        .arg(shell_class(java_ver))
        .arg(script)
        .arg("--")
        .args(args)
        .current_dir(&spec.cwd)
        .env_clear()
        .envs(env_for(esys_dir))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(NO_WINDOW);
    }

    let mut lf = match log_file {
        Some(p) if !p.as_os_str().is_empty() => {
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent)?;
            }
            Some(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)
                    .with_context(|| format!("failed to open log {}", p.display()))?,
            )
        }
        _ => None,
    };

    let mut child = cmd.spawn().context("failed to start java.exe")?;
    if let Some(stderr) = child.stderr.take() {
        let mut reader = BufReader::new(stderr);
        let mut raw_line = Vec::new();
        loop {
            raw_line.clear();
            let n = reader.read_until(b'\n', &mut raw_line)?;
            if n == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&raw_line);
            let line = text.trim_end_matches(['\r', '\n']);
            if let Some(f) = lf.as_mut() {
                writeln!(f, "{line}")?;
            }
            if SCRIPT_PREFIXES.iter().any(|p| line.starts_with(p)) {
                on_line(line);
            }
        }
    }
    let status = child.wait()?;
    Ok(status.code().unwrap_or(-1))
}

/// Check whether an E-Sys window (`javaw.exe` with window title containing `"E-Sys"`) is running.
pub fn is_esys_running() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let Ok(out) = Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq javaw.exe", "/V", "/FO", "CSV"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(NO_WINDOW)
            .output()
        else {
            return false;
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        stdout.lines().skip(1).any(|line| line.contains("E-Sys"))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use tempfile::TempDir;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn make_fake_esys(dir: &Path, java_ver: &str, esys_ver: &str) {
        fs::create_dir_all(dir.join("jre").join("bin")).unwrap();
        fs::create_dir_all(dir.join("lib").join("environment")).unwrap();
        fs::write(dir.join("jre").join("bin").join("java.exe"), b"").unwrap();
        fs::write(dir.join("jre").join("bin").join("javaw.exe"), b"").unwrap();
        fs::write(
            dir.join("jre").join("release"),
            format!("JAVA_VERSION=\"{java_ver}\"\n"),
        )
        .unwrap();

        // Create a real esysGui.jar zip with META-INF/MANIFEST.MF
        let jar_file = File::create(dir.join("lib").join("esysGui.jar")).unwrap();
        let mut zw = ZipWriter::new(jar_file);
        zw.start_file("META-INF/MANIFEST.MF", SimpleFileOptions::default())
            .unwrap();
        write!(
            zw,
            "Manifest-Version: 1.0\r\nImplementation-Version: {esys_ver}\r\n"
        )
        .unwrap();
        zw.finish().unwrap();
    }

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
    }

    // Ported from tests/test_esys_java.py :: Gate
    #[test]
    fn test_java_8_to_14_always_start() {
        for (ver_str, expected) in [("1.8.0_292", 8), ("11.0.15", 11), ("14.0.2", 14)] {
            let tmp = TempDir::new().unwrap();
            let esys_dir = tmp.path().join("esys");
            make_fake_esys(&esys_dir, ver_str, "25.10.03");
            let mut cfg = Config::default();
            cfg.esys_dir = esys_dir.to_string_lossy().into_owned();
            cfg.experimental_java17 = false;
            let paths = Paths::new(tmp.path().join("root"), cfg);
            assert_eq!(check_java(&paths, |_| {}).unwrap(), expected);
        }
    }

    #[test]
    fn test_java_17_needs_the_setting() {
        let tmp = TempDir::new().unwrap();
        let esys_dir = tmp.path().join("esys");
        make_fake_esys(&esys_dir, "17.0.16", "26.04.02");

        let root = repo_root();
        let mut cfg = Config::default();
        cfg.esys_dir = esys_dir.to_string_lossy().into_owned();
        cfg.workspace = tmp.path().join("ws").to_string_lossy().into_owned();

        // Off -> error naming EXPERIMENTAL_LABEL
        cfg.experimental_java17 = false;
        let paths_off = Paths::new(&root, cfg.clone());
        let err = check_java(&paths_off, |_| {}).unwrap_err();
        assert!(
            err.to_string().contains(EXPERIMENTAL_LABEL),
            "unexpected error: {err}"
        );

        // On -> succeeds (uses repo lib/nashorn)
        if root.join("lib").join("nashorn").is_dir() {
            cfg.experimental_java17 = true;
            let paths_on = Paths::new(&root, cfg);
            assert_eq!(check_java(&paths_on, |_| {}).unwrap(), 17);
        }
    }

    #[test]
    fn test_runner_and_nashorn_options() {
        assert_eq!(shell_class(8), BUILTIN_SHELL);
        assert_eq!(shell_class(11), BUILTIN_SHELL);
        assert_eq!(shell_class(14), BUILTIN_SHELL);
        assert_eq!(shell_class(15), STANDALONE_SHELL);
        assert_eq!(shell_class(17), STANDALONE_SHELL);

        // -Dnashorn.args ONLY on Java 11-14 (NEVER Java 8 or 15+)
        assert!(nashorn_options(8).is_empty());
        assert_eq!(
            nashorn_options(11),
            vec!["-Dnashorn.args=--no-deprecation-warning"]
        );
        assert_eq!(
            nashorn_options(14),
            vec!["-Dnashorn.args=--no-deprecation-warning"]
        );
        assert!(nashorn_options(15).is_empty());
        assert!(nashorn_options(17).is_empty());
    }

    // Ported from tests/test_esys_java.py :: Jars
    #[test]
    fn test_source_jars_never_on_the_classpath() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("root");
        let nashorn_dir = root.join("lib").join("nashorn");
        fs::create_dir_all(nashorn_dir.join("src")).unwrap();
        for f in [
            "nashorn-core-15.7.jar",
            "asm-7.3.1.jar",
            "nashorn-core-15.7-sources.jar",
            "README.md",
        ] {
            fs::write(nashorn_dir.join(f), b"").unwrap();
        }
        fs::write(
            nashorn_dir.join("src").join("nashorn-core-15.7-sources.jar"),
            b"",
        )
        .unwrap();

        let jars = nashorn_jars(&root, &tmp.path().join("ws")).unwrap();
        let names: Vec<String> = jars
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["asm-7.3.1.jar", "nashorn-core-15.7.jar"]);
    }

    #[test]
    fn test_shipped_jars_and_table_match_repository() {
        let root = repo_root();
        let repo_nashorn = root.join("lib").join("nashorn");
        if !repo_nashorn.is_dir() {
            return;
        }
        // Check NASHORN_FILES matches every file in lib/nashorn/ byte-for-byte
        for &(name, size, sha) in NASHORN_FILES {
            let data = fs::read(repo_nashorn.join(name))
                .unwrap_or_else(|e| panic!("missing {name}: {e}"));
            assert_eq!(data.len() as u64, size, "size mismatch for {name}");
            assert_eq!(manifest::sha256_bytes(&data), sha, "sha256 mismatch for {name}");
        }
        assert!(NASHORN_BASE_URL.contains(NASHORN_COMMIT));

        let tmp = TempDir::new().unwrap();
        let jars = nashorn_jars(&root, tmp.path()).unwrap();
        let names: Vec<String> = jars
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().any(|n| n == "nashorn-core-15.7.jar"));
        assert!(!names.iter().any(|n| n.ends_with("-sources.jar")));
    }

    // Ported from tests/test_esys_java.py :: Download
    #[test]
    fn test_downloads_once_into_workspace() {
        let repo_nashorn = repo_root().join("lib").join("nashorn");
        if !repo_nashorn.is_dir() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let release_root = tmp.path().join("release-install-has-none");
        let ws = tmp.path().join("ws");

        assert!(nashorn_jars(&release_root, &ws).is_none());

        let calls = Cell::new(0usize);
        let serve = |url: &str, _limit: usize| -> Result<Vec<u8>> {
            calls.set(calls.get() + 1);
            let name = url.rsplit('/').next().unwrap();
            Ok(fs::read(repo_nashorn.join(name))?)
        };

        let jars1 = ensure_nashorn_with(&release_root, &ws, |_| {}, serve).unwrap();
        assert_eq!(calls.get(), NASHORN_FILES.len());
        // Already there: no second download
        let jars2 = ensure_nashorn_with(&release_root, &ws, |_| {}, serve).unwrap();
        assert_eq!(calls.get(), NASHORN_FILES.len());
        assert_eq!(jars1, jars2);

        let dl_dir = nashorn_download_dir(&ws);
        assert!(jars1.iter().all(|j| j.parent() == Some(dl_dir.as_path())));
        assert!(jars1
            .iter()
            .any(|j| j.file_name().unwrap() == "nashorn-core-15.7.jar"));
    }

    #[test]
    fn test_bad_download_installs_nothing_and_cleans_staging() {
        let tmp = TempDir::new().unwrap();
        let release_root = tmp.path().join("release-root");
        let ws = tmp.path().join("ws");

        let err = ensure_nashorn_with(&release_root, &ws, |_| {}, |_url, _limit| {
            Ok(b"not a jar".to_vec())
        })
        .unwrap_err();
        assert!(err.to_string().contains("SHA-256"));
        assert!(nashorn_jars(&release_root, &ws).is_none());
        assert!(!nashorn_download_dir(&ws).exists());
        assert!(!ws.join("lib").join("nashorn.download").exists());
    }

    #[test]
    fn test_no_connection_says_so() {
        let tmp = TempDir::new().unwrap();
        let release_root = tmp.path().join("release-root");
        let ws = tmp.path().join("ws");

        let err = ensure_nashorn_with(&release_root, &ws, |_| {}, |_url, _limit| {
            bail!("can't reach GitHub")
        })
        .unwrap_err();
        assert!(err.to_string().contains("can't reach GitHub"));
        assert!(!ws.join("lib").join("nashorn.download").exists());
    }

    // Ported from tests/test_esys_java.py :: Bat
    #[test]
    fn test_add_opens_is_one_option() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("lib").join("environment")).unwrap();
        fs::write(
            tmp.path().join("E-Sys.bat"),
            "@echo off\r\n\
             set OPTION_ADD_OPENS=--add-opens java.base/java.lang=ALL-UNNAMED\r\n\
             set OPTION_MEMORY=-Xmx1024m\r\n\
             set SP=%~dp0lib\r\n\
             set CLASSPATH=%SP%\\*\r\n\
             cd /D %~dp0lib\\environment\r\n\
             start javaw %OPTION_ADD_OPENS% %OPTION_MEMORY% -splash:../splash.gif com.bmw.esys.gui.control.Framework\r\n",
        )
        .unwrap();

        let spec = parse_bat(tmp.path(), &HashMap::new()).unwrap();
        assert_eq!(spec.main, "com.bmw.esys.gui.control.Framework");
        assert_eq!(
            spec.vm_options,
            vec![
                "--add-opens",
                "java.base/java.lang=ALL-UNNAMED",
                "-Xmx1024m"
            ]
        );
        assert_eq!(
            module_options(&spec),
            vec!["--add-opens", "java.base/java.lang=ALL-UNNAMED"]
        );

        // Also test --add-exports=value form and -cp flag
        fs::write(
            tmp.path().join("E-Sys.bat"),
            "@echo off\r\n\
             \"%~dp0jre\\bin\\javaw.exe\" --add-exports=java.desktop/sun.awt=ALL-UNNAMED -cp \"%~dp0lib\\*;%~dp0lib\\PsdZ\\*\" com.bmw.esys.gui.control.Framework\r\n",
        )
        .unwrap();
        let spec2 = parse_bat(tmp.path(), &HashMap::new()).unwrap();
        assert_eq!(
            module_options(&spec2),
            vec!["--add-exports=java.desktop/sun.awt=ALL-UNNAMED"]
        );
        assert_eq!(spec2.classpath.len(), 2);
    }

    #[test]
    fn test_rt_jar_detects_java_8() {
        let tmp = TempDir::new().unwrap();
        let esys_dir = tmp.path().join("esys3");
        fs::create_dir_all(esys_dir.join("jre").join("lib")).unwrap();
        fs::write(esys_dir.join("jre").join("lib").join("rt.jar"), b"").unwrap();
        assert_eq!(java_major(&esys_dir), Some(8));
    }

    #[test]
    fn test_bat_findstr_props_and_launch_command() {
        let tmp = TempDir::new().unwrap();
        let esys_dir = tmp.path().join("esys");
        make_fake_esys(&esys_dir, "11.0.15", "25.10.03");
        fs::create_dir_all(esys_dir.join("config")).unwrap();
        fs::write(
            esys_dir.join("config").join("Esys.properties"),
            "Path.Home=C\\:\\\\Data\nUI.Scale=auto\nHttpUpdate.MaxHttpThroughput=10000000\n",
        )
        .unwrap();
        fs::write(
            esys_dir.join("E-Sys.bat"),
            "@echo off\r\n\
             for /f \"tokens=2 delims==\" %%a in ('findstr /r \"^UI\\.Scale=\" config\\Esys.properties') do set \"OPTION_SCALE=-Dsun.java2d.uiScale=%%a\"\r\n\
             set CLASSPATH=%~dp0lib\\*\r\n\
             cd /d %~dp0lib\\environment\r\n\
             if exist tls.jar set TLS=-javaagent:tls.jar\r\n\
             start javaw -Xmx1024m %OPTION_SCALE% -verbose:gc -splash:../splash.gif com.bmw.esys.gui.control.Framework\r\n",
        )
        .unwrap();

        let props = config::esys_properties(&esys_dir);
        let spec = parse_bat(&esys_dir, &props).unwrap();
        assert!(spec.vm_options.contains(&"-Dsun.java2d.uiScale=auto".to_string()));
        assert_eq!(spec.dropped, vec!["-verbose:gc"]);
        assert_eq!(d_options(&spec), vec!["-Dsun.java2d.uiScale=auto"]);

        let root = tmp.path().join("root");
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("assets").join("openlauncher.gif"), b"GIF89a").unwrap();

        let mut cfg = Config::default();
        cfg.esys_dir = esys_dir.to_string_lossy().into_owned();
        cfg.esys_ui_scale = "1.5".to_string();
        cfg.esys_language = "en".to_string();
        let paths = Paths::new(&root, cfg);
        let fake_exe = root.join("OpenLauncher.exe");

        let (cmd, cwd, _spec, jv) = launch_command(&paths, Some(&fake_exe)).unwrap();
        assert_eq!(jv, 11);
        assert_eq!(cwd, esys_dir.join("lib").join("environment"));
        assert!(cmd.contains(&"-Docm.launcher=1".to_string()));
        assert!(cmd.contains(&format!("-Docm.exe={}", fake_exe.display())));
        assert!(cmd.contains(&format!("-Docm.root={}", root.display())));
        assert!(cmd.contains(&format!("-Docm.tools={}", root.join("ocm").display())));
        assert!(cmd.contains(&"-Dnashorn.args=--no-deprecation-warning".to_string()));
        assert!(cmd.contains(&"-Dsun.java2d.uiScale=1.5".to_string()));
        assert!(cmd.contains(&"-Dsun.java2d.uiScale.enabled=true".to_string()));
        assert!(!cmd.contains(&"-Dsun.java2d.uiScale=auto".to_string()));
        assert!(cmd.contains(&format!("-Docm.runtime={}", paths.runtime_dir().display())));
        assert!(cmd.contains(&"-Docm.esysLanguage=en".to_string()));
        assert!(cmd.contains(&BUILTIN_SHELL.to_string()));
    }

    #[test]
    fn test_launch_command_java17_puts_nashorn_first_and_omits_deprecation_flag() {
        let root = repo_root();
        if !root.join("lib").join("nashorn").is_dir() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let esys_dir = tmp.path().join("esys26");
        make_fake_esys(&esys_dir, "17.0.16", "26.04.02");

        let mut cfg = Config::default();
        cfg.esys_dir = esys_dir.to_string_lossy().into_owned();
        cfg.workspace = tmp.path().join("ws").to_string_lossy().into_owned();
        cfg.experimental_java17 = true;
        cfg.launch_on_demand = false;
        let paths = Paths::new(&root, cfg);

        let (cmd, _cwd, _spec, jv) = launch_command(&paths, None).unwrap();
        assert_eq!(jv, 17);
        assert!(!cmd.contains(&"-Dnashorn.args=--no-deprecation-warning".to_string()));
        assert!(!cmd.iter().any(|a| a.starts_with("-Docm.runtime=")));
        assert!(cmd.contains(&"-Docm.experimental=1".to_string()));
        assert!(cmd.contains(&STANDALONE_SHELL.to_string()));

        let cp_idx = cmd.iter().position(|a| a == "-cp").unwrap();
        let cp_val = &cmd[cp_idx + 1];
        let first_entry = cp_val.split(';').next().unwrap();
        assert!(
            first_entry.to_ascii_lowercase().ends_with(".jar"),
            "expected standalone nashorn jar first on classpath, got: {first_entry}"
        );
    }

    #[test]
    fn test_manifest_continuation_and_releasenotes_fallback() {
        let tmp = TempDir::new().unwrap();
        let esys_dir = tmp.path().join("esys_cont");
        fs::create_dir_all(esys_dir.join("lib")).unwrap();
        let jar = File::create(esys_dir.join("lib").join("esysGui.jar")).unwrap();
        let mut zw = ZipWriter::new(jar);
        zw.start_file("META-INF/MANIFEST.MF", SimpleFileOptions::default())
            .unwrap();
        write!(
            zw,
            "Manifest-Version: 1.0\r\nImplementation-Version: 25.10\r\n .03\r\n"
        )
        .unwrap();
        zw.finish().unwrap();
        assert_eq!(esys_version(&esys_dir), "25.10.03");

        // Fallback to RELEASENOTES_<ver>
        let esys2 = tmp.path().join("esys_rn");
        fs::create_dir_all(&esys2).unwrap();
        fs::write(esys2.join("RELEASENOTES_3.35.3.txt"), b"").unwrap();
        assert_eq!(esys_version(&esys2), "3.35.3");
    }

    #[test]
    fn test_env_for_scrubs_java_options_and_sets_paths() {
        let esys_dir = Path::new(r"C:\EC-Apps\ESG\E-Sys");
        let env = env_for(esys_dir);
        assert!(!env
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("JAVA_TOOL_OPTIONS")
                || k.eq_ignore_ascii_case("_JAVA_OPTIONS")
                || k.eq_ignore_ascii_case("JDK_JAVA_OPTIONS")));
        let java_home = env
            .iter()
            .find(|(k, _)| k == "JAVA_HOME")
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert_eq!(java_home, r"C:\EC-Apps\ESG\E-Sys\jre");
        let path_val = env
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert!(path_val.starts_with(r"C:\EC-Apps\ESG\E-Sys\jre\bin;"));
        assert!(path_val.ends_with(r";C:\EDIABAS\Bin;C:\EC-Apps\EDIABAS\Bin"));
    }
}
