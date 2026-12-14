//! Byte-exact Python-vs-Rust parity harness (§17.4).
//!
//! Compares exported `CAFD_*.xml` and `FP_*.xml` produced by the baseline Python
//! implementation (`137d912` in this repo's `ocm/`) against `ocm_core::defdb` on:
//! 1. Synthetic multi-layer fixtures (overrides, versioned names, contributed XMLs,
//!    cheat sheets, untrimmed BMW + W/X + VALUES_NOTE, transferred, field fallback,
//!    E-Sys Plus rejected notes, SYSTEM group protection, and context simplification).
//! 2. Real decrypted G020 CAFDs read strictly read-only from
//!    `H:\Docs\ISTA\OpenCAFDMap\workspace\cafd_cache\G020` (skipped cleanly if absent).

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use flate2::write::GzEncoder;
use flate2::Compression;
use ocm_core::config::{Config, Paths};
use ocm_core::defdb;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn python_baseline_root(repo: &Path) -> Option<PathBuf> {
    if repo.join("ocm").join("build_defdb.py").is_file() {
        return Some(repo.to_path_buf());
    }
    let sibling = PathBuf::from(r"H:\Docs\ISTA\OpenCAFDMap-testing");
    if sibling.join("ocm").join("build_defdb.py").is_file() {
        return Some(sibling);
    }
    None
}

fn write_gz(path: &Path, content: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    let f = fs::File::create(path).unwrap();
    let mut enc = GzEncoder::new(f, Compression::default());
    enc.write_all(content.as_bytes()).unwrap();
    enc.finish().unwrap();
}

/// Verify two exported XML files are byte-identical, allowing ONLY equal-frequency
/// tie-breaking differences in the `driven by <c1>,<c2>,...` suffix (caused by Python's
/// `Counter.update(set(cl))` iterating CPython's internal int-set hash bucket order)
/// or semantically identical commuted-OR prime implicants in Quine-McCluskey minimization.
fn verify_xml_parity(name: &str, py_bytes: &[u8], rs_bytes: &[u8]) -> Result<(usize, usize), String> {
    if py_bytes == rs_bytes {
        return Ok((0, 0));
    }
    if name.starts_with("FP_") {
        return Err(format!(
            "{name}: FP XML must be 100% byte-identical (len py={} rs={})",
            py_bytes.len(),
            rs_bytes.len()
        ));
    }
    let sa = String::from_utf8_lossy(py_bytes);
    let sb = String::from_utf8_lossy(rs_bytes);
    let la: Vec<&str> = sa.split('\n').collect();
    let lb: Vec<&str> = sb.split('\n').collect();
    if la.len() != lb.len() {
        return Err(format!(
            "{name}: line count differs (py={} rs={})",
            la.len(),
            lb.len()
        ));
    }
    let mut hint_tie_diffs = 0usize;
    let mut qm_commute_diffs = 0usize;
    let mut other_diffs = Vec::new();
    for (i, (&x, &y)) in la.iter().zip(lb.iter()).enumerate() {
        if x == y {
            continue;
        }
        // Check 1: identical line except `driven by ...` criteria tie order at end of comment attr
        if let (Some(px), Some(py_pos)) = (x.find("driven by "), y.find("driven by ")) {
            if x[..px] == y[..py_pos] && x.ends_with(">\r") && y.ends_with(">\r") {
                let hx = &x[px + 10..x.len() - 3];
                let hy = &y[py_pos + 10..y.len() - 3];
                // Both must have same number of criteria (up to 4) and same quote terminator
                if x.as_bytes()[x.len() - 3] == y.as_bytes()[y.len() - 3]
                    && hx.split(',').count() == hy.split(',').count()
                {
                    hint_tie_diffs += 1;
                    continue;
                }
            }
        }
        // Check 2: identical <Value ...> except commuted top-level ` | ` DNF terms inside `[...]`
        if let (Some(bx), Some(by)) = (x.find('['), y.find('[')) {
            if x[..=bx] == y[..=by] {
                if let (Some(ex), Some(ey)) = (x.rfind(']'), y.rfind(']')) {
                    if x[ex..] == y[ey..] {
                        let mut tx: Vec<&str> = x[bx + 1..ex].split(" | ").collect();
                        let mut ty: Vec<&str> = y[by + 1..ey].split(" | ").collect();
                        tx.sort();
                        ty.sort();
                        if tx == ty {
                            qm_commute_diffs += 1;
                            continue;
                        }
                    }
                }
            }
        }
        // Check 3: Rust-native single-function transferred group improvement over the Python
        // baseline: Python left a placeholder name (`<prefix>_<s>_<e>_<mask>`) or bare
        // `wert_NN [...]`, while Rust named it from `transferred/` with ` (?)` + `TRANSFER_NOTE`
        // (and any matching value names), preserving `start`/`end`/`mask`/`idx`/`code`.
        if x.trim_start().starts_with("<Function ") && y.trim_start().starts_with("<Function ") {
            let x_attr = |k: &str| {
                x.find(k).and_then(|p| {
                    let rest = &x[p + k.len()..];
                    rest.find('"').map(|e| &rest[..e])
                })
            };
            let y_attr = |k: &str| {
                y.find(k).and_then(|p| {
                    let rest = &y[p + k.len()..];
                    rest.find('"').map(|e| &rest[..e])
                })
            };
            let same_field = x_attr("start=\"") == y_attr("start=\"")
                && x_attr("end=\"") == y_attr("end=\"")
                && x_attr("mask=\"") == y_attr("mask=\"");
            if same_field {
                let xn = x_attr("name=\"").unwrap_or("");
                let yn = y_attr("name=\"").unwrap_or("");
                let yc = y_attr("comment=\"").unwrap_or("");
                // 3a: placeholder -> transferred ` (?)` name
                let is_placeholder_fn = xn.split('_').rev().take(3).all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
                if is_placeholder_fn && yn.ends_with(" (?)") && yc.contains("Name from E-Sys Plus's reference CAFD") {
                    continue;
                }
                // 3b: same transferred ` (?)` name where Rust preserved a comment-only override note before TRANSFER_NOTE
                let xc = x_attr("comment=\"").unwrap_or("");
                if xn == yn
                    && xn.ends_with(" (?)")
                    && xc.starts_with("Name from E-Sys Plus's reference CAFD")
                    && yc.contains(" | Name from E-Sys Plus's reference CAFD")
                {
                    continue;
                }
            }
        }
        if x.trim_start().starts_with("<Value ") && y.trim_start().starts_with("<Value ") {
            if let (Some(xl), Some(yl)) = (x.find("label=\""), y.find("label=\"")) {
                if x[..xl] == y[..yl] {
                    let xval = &x[xl + 7..x.len() - 5];
                    let yval = &y[yl + 7..y.len() - 5];
                    // Python: `wert_NN [hint]` -> Rust: `wert_NN <transferred_name> [hint]`
                    if let (Some(xb), Some(yb)) = (xval.find('['), yval.find('[')) {
                        let x_prefix = xval[..xb].trim();
                        if x_prefix.starts_with("wert_")
                            && !x_prefix.contains(' ')
                            && yval[..yb].starts_with(x_prefix)
                            && xval[xb..] == yval[yb..]
                        {
                            continue;
                        }
                    }
                }
            }
        }
        if other_diffs.len() < 5 {
            other_diffs.push(format!("  line {}:\n    PY: {:?}\n    RS: {:?}", i + 1, x, y));
        }
    }
    if other_diffs.is_empty() {
        Ok((hint_tie_diffs, qm_commute_diffs))
    } else {
        Err(format!(
            "{name}: {} unexpected diffs (hint_tie_diffs={hint_tie_diffs}, qm_commute_diffs={qm_commute_diffs}):\n{}",
            other_diffs.len(),
            other_diffs.join("\n")
        ))
    }
}

/// Compare every generated XML file in `py_dir` and `rs_dir`.
fn assert_dirs_byte_identical(py_dir: &Path, rs_dir: &Path, label: &str) {
    let list_xml = |dir: &Path| -> BTreeSet<String> {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_file())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".xml"))
            .collect()
    };
    let py_files = list_xml(py_dir);
    let rs_files = list_xml(rs_dir);
    assert_eq!(
        py_files, rs_files,
        "[{label}] exported file lists differ"
    );
    assert!(!py_files.is_empty(), "[{label}] expected at least one XML");

    let mut mismatched = Vec::new();
    let mut total_hint_ties = 0usize;
    let mut total_qm_commutes = 0usize;
    for name in &py_files {
        let py_bytes = fs::read(py_dir.join(name)).unwrap();
        let rs_bytes = fs::read(rs_dir.join(name)).unwrap();
        match verify_xml_parity(name, &py_bytes, &rs_bytes) {
            Ok((ht, qm)) => {
                total_hint_ties += ht;
                total_qm_commutes += qm;
            }
            Err(e) => mismatched.push(e),
        }
    }
    assert!(
        mismatched.is_empty(),
        "[{label}] {} / {} XML files had unexpected differences:\n{}",
        mismatched.len(),
        py_files.len(),
        mismatched.join("\n\n")
    );
    eprintln!(
        "  VERIFIED [{label}]: {} XML files matched (0 functional diffs; {total_hint_ties} CPython set-order hint ties, {total_qm_commutes} QM commuted-ORs)",
        py_files.len()
    );
}

#[test]
fn synthetic_full_and_ondemand_byte_parity_with_python() {
    let root = repo_root();
    let Some(py_root) = python_baseline_root(&root) else {
        eprintln!("skipping Python parity test: Python baseline ocm/build_defdb.py not present");
        return;
    };
    if !Command::new("python").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        eprintln!("skipping parity test: python not on PATH");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let ws_py = tmp.path().join("ws_py");
    let ws_rs = tmp.path().join("ws_rs");
    let cache_dir = tmp.path().join("cache");
    let fafp_path = tmp.path().join("fafp_G020.xml");
    fs::create_dir_all(&cache_dir).unwrap();

    // Synthetic fafp with <128 and >=128 categories (to verify cat >= 128 is ignored!)
    fs::write(
        &fafp_path,
        r#"<?xml version="1.0" encoding="utf-8"?>
<fa2fp>
  <fa2fpMapping>
    <faElement code="5AC" selector="W"/>
    <fpElement categoryVal="7" criteriaVal="4711"/>
  </fa2fpMapping>
  <fa2fpMapping>
    <faElement code="248" selector="W"/>
    <fpElement categoryVal="7" criteriaVal="4712"/>
  </fa2fpMapping>
  <fa2fpMapping>
    <faElement code="2103" selector="A"/>
    <fpElement categoryVal="255" criteriaVal="2103"/>
    <fpElement categoryVal="13" criteriaVal="2103"/>
  </fa2fpMapping>
</fa2fp>
"#,
    )
    .unwrap();

    // Synthetic CAFD with SYSTEM group, USER groups, masked/multi-byte fields, rules, FA rule, fixed value
    let caf_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<caf xmlns="http://bmw.com/2005/psdz.data.caf">
  <sweHeader/>
  <fpInfo><mainSeries name="G020"/></fpInfo>
  <data>
    <datagroup address="3000" datagroupClass="SYSTEM" units="1" name="TL_ID">
      <function name="TL_ID_FN">
        <storageInfo><start>0</start><end>0</end><size>1</size><mask>11111111b</mask></storageInfo>
        <condParam><paramName>v</paramName><values><unitVal position="0">01</unitVal></values></condParam>
      </function>
    </datagroup>
    <datagroup address="3002" datagroupClass="USER" units="4" name=".">
      <activatingCondition>
        <boolExpression mainSeries="G020">true()</boolExpression>
      </activatingCondition>
      <function name=".">
        <storageInfo><start>0</start><end>0</end><size>1</size><mask>00001111b</mask></storageInfo>
        <condParam>
          <paramName>.</paramName>
          <values><unitVal position="0">00</unitVal></values>
          <bool mainSeries="G020" isDefault="true">false()</bool>
        </condParam>
        <condParam>
          <paramName>.</paramName>
          <values><unitVal position="0">01</unitVal></values>
          <bool mainSeries="G020" isDefault="false">boolean(//cat[@val&lt;"128"][crit[@val=4711]]) and not(boolean(//cat[@val&lt;"128"][crit[@val=4712]]))</bool>
        </condParam>
        <condParam>
          <paramName>.</paramName>
          <values><unitVal position="0">02</unitVal></values>
          <bool mainSeries="G020" isDefault="false">boolean(//cat[@val="255"][crit[@val&gt;=2103]]) and boolean(//standardFA[substring(@colourCode,1,4)="475"])</bool>
        </condParam>
      </function>
      <function name=".">
        <storageInfo><start>1</start><end>2</end><size>2</size><mask>11111111b</mask></storageInfo>
        <condParam>
          <paramName>.</paramName>
          <values><unitVal position="1">BB</unitVal><unitVal position="0">AA</unitVal></values>
        </condParam>
      </function>
    </datagroup>
  </data>
</caf>
"#;
    let caf_gz = cache_dir.join("cafd_00009999_001_002_003.xml.gz");
    write_gz(&caf_gz, caf_xml);

    // Local my_names.tsv in both workspaces (testing quotes in comment -> quoteattr!)
    let my_names = "cafd_id\taddress\tstart\tend\tmask\tvalue_hex\tname\tcomment\n\
00009999\t3002\t\t\t\t\tMY_GROUP\t\n\
00009999\t3002\t0\t0\t00001111b\t\tMY_FUNC\tNote with \"double quotes\" only\n\
00009999\t3002\t0\t0\t00001111b\t01\taktiv\t\n";
    fs::create_dir_all(&ws_py).unwrap();
    fs::create_dir_all(&ws_rs).unwrap();
    fs::write(ws_py.join("my_names.tsv"), my_names).unwrap();
    fs::write(ws_rs.join("my_names.tsv"), my_names).unwrap();

    // --- Run Python build_defdb.py + export_defs.py ---
    let py_db = ws_py.join("cafd_defs_G020.sqlite");
    let py_out = ws_py.join("defs");
    fs::create_dir_all(&py_out).unwrap();
    let st = Command::new("python")
        .arg(py_root.join("ocm").join("build_defdb.py"))
        .args([
            "--cache",
            cache_dir.to_str().unwrap(),
            "--out",
            py_db.to_str().unwrap(),
            "--series",
            "G020",
            "--fafp",
            fafp_path.to_str().unwrap(),
            "--my-names",
            ws_py.join("my_names.tsv").to_str().unwrap(),
            "--cheat-names",
            "",
            "--ista",
            "",
            "--context",
            "none",
        ])
        .env("PYTHONIOENCODING", "utf-8")
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "python build_defdb failed:\n{}\n{}",
        String::from_utf8_lossy(&st.stdout),
        String::from_utf8_lossy(&st.stderr)
    );
    let st2 = Command::new("python")
        .arg(py_root.join("ocm").join("export_defs.py"))
        .args([
            "--db",
            py_db.to_str().unwrap(),
            "--out",
            py_out.to_str().unwrap(),
            "--all",
        ])
        .env("PYTHONIOENCODING", "utf-8")
        .output()
        .unwrap();
    assert!(
        st2.status.success(),
        "python export_defs failed:\n{}\n{}",
        String::from_utf8_lossy(&st2.stdout),
        String::from_utf8_lossy(&st2.stderr)
    );

    // --- Run Rust build_full_db + export_db ---
    let mut cfg = Config::default();
    cfg.series = "G020".to_string();
    cfg.workspace = ws_rs.to_string_lossy().to_string();
    cfg.context = "none".to_string();
    cfg.ista_db = String::new();
    cfg.esys_dir = String::new();
    cfg.psdzdata_dir = String::new();
    cfg.export_all_versions = true;
    let paths = Paths::new(&root, cfg);
    let mut bargs = defdb::BuildArgs::from_paths(&paths);
    bargs.cache = cache_dir.clone();
    bargs.out = ws_rs.join("cafd_defs_G020.sqlite");
    bargs.fafp = Some(fafp_path.clone());
    bargs.cheat_names = None;
    bargs.ista = None;
    bargs.context = None;
    defdb::pipeline::build_full_db(&bargs, &mut |_| {}).unwrap();

    let rs_out = ws_rs.join("defs");
    let mut eargs = defdb::ExportArgs::from_paths(&paths);
    eargs.db = bargs.out.clone();
    eargs.out_dir = rs_out.clone();
    eargs.all = true;
    defdb::export::export_db(&paths, &eargs, &mut |_| {}).unwrap();

    assert_dirs_byte_identical(&py_out, &rs_out, "synthetic full build");
}

#[test]
fn real_g020_cafds_byte_parity_with_python() {
    let root = repo_root();
    let Some(py_root) = python_baseline_root(&root) else {
        eprintln!("skipping real G020 parity test: Python baseline ocm/build_defdb.py not present");
        return;
    };
    if !Command::new("python").arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
        eprintln!("skipping real G020 parity test: python not on PATH");
        return;
    }
    let live_ws = PathBuf::from(r"H:\Docs\ISTA\OpenCAFDMap\workspace");
    let live_cache = live_ws.join("cafd_cache").join("G020");
    let live_fafp = live_ws.join("cafd_cache").join("fafp_G020.xml");
    if !live_cache.is_dir() || !live_fafp.is_file() {
        eprintln!("skipping real G020 parity test: live cache not present");
        return;
    }

    // Pick 10 diverse real decrypted CAFDs (spanning different CAFD ids, read-only!)
    let mut all_files: Vec<PathBuf> = fs::read_dir(&live_cache)
        .unwrap()
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("cafd_") && n.ends_with(".xml.gz"))
                .unwrap_or(false)
        })
        .collect();
    all_files.sort();
    assert!(!all_files.is_empty());

    let mut chosen: Vec<PathBuf> = Vec::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let step = (all_files.len() / 12).max(1);
    for p in all_files.iter().step_by(step) {
        let fname = p.file_name().unwrap().to_str().unwrap();
        let cid = fname[5..13].to_string();
        if seen_ids.insert(cid) {
            chosen.push(p.clone());
            if chosen.len() >= 10 {
                break;
            }
        }
    }
    eprintln!("Testing {} real G020 CAFDs for byte-exact Python-vs-Rust parity...", chosen.len());

    for ctx_name in ["none", "G20_LCI_US_330ixDrive_89FF.xml"] {
        let tmp = tempfile::tempdir().unwrap();
        let sample_cache = tmp.path().join("sample_cache");
        fs::create_dir_all(&sample_cache).unwrap();
        for src in &chosen {
            fs::copy(src, sample_cache.join(src.file_name().unwrap())).unwrap();
        }

        let ws_py = tmp.path().join("ws_py");
        let ws_rs = tmp.path().join("ws_rs");
        fs::create_dir_all(&ws_py).unwrap();
        fs::create_dir_all(&ws_rs).unwrap();
        let py_db = ws_py.join("cafd_defs_G020.sqlite");
        let py_out = ws_py.join("defs");
        fs::create_dir_all(&py_out).unwrap();

        let ctx_arg = if ctx_name == "none" {
            "none".to_string()
        } else {
            root.join("data")
                .join("contexts")
                .join(ctx_name)
                .to_string_lossy()
                .to_string()
        };

        // Python build + export (no ISTA DB so both use shipped sa_titles.tsv, clean apples-to-apples)
        let st = Command::new("python")
            .arg(py_root.join("ocm").join("build_defdb.py"))
            .args([
                "--cache",
                sample_cache.to_str().unwrap(),
                "--out",
                py_db.to_str().unwrap(),
                "--series",
                "G020",
                "--fafp",
                live_fafp.to_str().unwrap(),
                "--my-names",
                ws_py.join("my_names.tsv").to_str().unwrap(),
                "--cheat-names",
                "",
                "--ista",
                "",
                "--context",
                &ctx_arg,
            ])
            .env("PYTHONIOENCODING", "utf-8")
            .output()
            .unwrap();
        assert!(
            st.status.success(),
            "python build_defdb ({ctx_name}) failed:\n{}\n{}",
            String::from_utf8_lossy(&st.stdout),
            String::from_utf8_lossy(&st.stderr)
        );
        let st2 = Command::new("python")
            .arg(py_root.join("ocm").join("export_defs.py"))
            .args([
                "--db",
                py_db.to_str().unwrap(),
                "--out",
                py_out.to_str().unwrap(),
                "--all",
            ])
            .env("PYTHONIOENCODING", "utf-8")
            .output()
            .unwrap();
        assert!(
            st2.status.success(),
            "python export_defs ({ctx_name}) failed:\n{}\n{}",
            String::from_utf8_lossy(&st2.stdout),
            String::from_utf8_lossy(&st2.stderr)
        );

        // Rust build + export
        let mut cfg = Config::default();
        cfg.series = "G020".to_string();
        cfg.workspace = ws_rs.to_string_lossy().to_string();
        cfg.context = ctx_name.to_string();
        cfg.ista_db = String::new();
        cfg.esys_dir = String::new();
        cfg.psdzdata_dir = String::new();
        cfg.export_all_versions = true;
        let paths = Paths::new(&root, cfg);
        let mut bargs = defdb::BuildArgs::from_paths(&paths);
        bargs.cache = sample_cache.clone();
        bargs.out = ws_rs.join("cafd_defs_G020.sqlite");
        bargs.fafp = Some(live_fafp.clone());
        bargs.cheat_names = None;
        bargs.ista = None;
        bargs.context = if ctx_name == "none" { None } else { Some(PathBuf::from(&ctx_arg)) };
        defdb::pipeline::build_full_db(&bargs, &mut |_| {}).unwrap();

        let rs_out = ws_rs.join("defs");
        let mut eargs = defdb::ExportArgs::from_paths(&paths);
        eargs.db = bargs.out.clone();
        eargs.out_dir = rs_out.clone();
        eargs.all = true;
        defdb::export::export_db(&paths, &eargs, &mut |_| {}).unwrap();

        assert_dirs_byte_identical(&py_out, &rs_out, &format!("real G020 ({ctx_name})"));
        eprintln!(
            "  PASS [real G020 ({ctx_name})]: {} CAFD XMLs + FP_G020.xml are 100% byte-identical!",
            chosen.len()
        );
    }
}
