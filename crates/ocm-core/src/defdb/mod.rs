//! CAFD definition database engine: XML ingestion, FP criteria labelling, name layering,
//! untrimmed packs, cheat-sheet import, agent XML export, on-demand builds, CLI queries,
//! and build pipeline orchestration.
//!
//! Direct 1:1 port of `ocm/build_defdb.py`, `ocm/cheat_import.py`, `ocm/export_defs.py`,
//! `ocm/runtime_defs.py`, `ocm/defdb.py`, and `ocm/pipeline.py`.

pub mod cafd_xml;
pub mod cheat_import;
pub mod crits;
pub mod export;
pub mod overrides;
pub mod pipeline;
pub mod query;
pub mod relabel;
pub mod runtime_defs;
pub mod schema;

use std::path::PathBuf;

use crate::config::Paths;

pub use cafd_xml::{cache_files, ingest, mask_to_hex, parse_cafd, ParsedDatagroup, ParsedFunction};
pub use cheat_import::{collect as collect_cheats, sheet_files, write_names_cheats, CheatRow};
pub use crits::{load_crits, load_fp, to_rule_crits, CritRecord};
pub use export::{
    backup_versions, esys_data_versions, export_db, export_one, svt_versions, write_fp_definition,
    ExportArgs,
};
pub use overrides::{load_all_names, load_definition_xmls, load_user_names, OverrideRow};
pub use pipeline::{
    bc_paths_from, build, build_full_db, check, cheats, current_stamp, decrypt, ensure_backup_defs,
    has_cheats, has_definitions, load_stamp, needs_refresh, on_demand_series, refresh,
    relabel_existing_db, relabel_on_demand, save_stamp, Stamp, STAMP,
};
pub use query::{
    cmd_diff_ncd, cmd_eval, cmd_ids, cmd_search, cmd_show, extract, load_fa, open_ro, predict,
    read_ncd, resolve_version, svt_cafds, svt_compare, Prediction,
};
pub use relabel::{
    apply_esysplus_notes, apply_overrides, apply_transferred, apply_untrimmed,
    apply_untrimmed_fields, apply_untrimmed_versions, bmw_placeholders, mark_unverified,
    native_names, protect_system, refresh_ecus, relabel, value_label,
};
pub use runtime_defs::{build_on_demand, ensure_fafp, run_runtime_defs};
pub use schema::{ensure_override_columns, INDEXES, OVERRIDE_INSERT, SCHEMA};

/// Resolved input/output paths for building or relabelling a CAFD definition DB.
/// Mirrors the arguments of `ocm/build_defdb.py::parse_args`.
#[derive(Debug, Clone)]
pub struct BuildArgs {
    pub data_dir: PathBuf,
    pub untrimmed_dir: PathBuf,
    pub cache: PathBuf,
    pub out: PathBuf,
    pub series: String,
    pub fafp: Option<PathBuf>,
    pub ista: Option<PathBuf>,
    pub verified: Option<PathBuf>,
    pub typekey: Option<PathBuf>,
    pub curated: Option<PathBuf>,
    pub fpdef: Option<PathBuf>,
    pub names: Vec<PathBuf>,
    pub versioned_names: Vec<PathBuf>,
    pub definitions: Vec<PathBuf>,
    pub sheet_names: Vec<PathBuf>,
    pub sa_titles: Option<PathBuf>,
    pub my_names: Option<PathBuf>,
    pub cheat_names: Option<PathBuf>,
    pub svt: Vec<PathBuf>,
    pub mapping: Option<PathBuf>,
    pub context: Option<PathBuf>,
}

impl BuildArgs {
    /// Construct default [`BuildArgs`] from [`Paths`] identically to `build_defdb.py::parse_args`.
    pub fn from_paths(paths: &Paths) -> Self {
        let ista = if paths.cfg.ista_db.is_empty() {
            None
        } else {
            Some(PathBuf::from(&paths.cfg.ista_db))
        };
        let mapping = if paths.psdzdata.as_os_str().is_empty() {
            None
        } else {
            Some(paths.psdzdata.join("mapping"))
        };
        Self {
            data_dir: paths.data.clone(),
            untrimmed_dir: paths.contrib.join("untrimmed"),
            cache: paths.cache.clone(),
            out: paths.db.clone(),
            series: paths.cfg.series.clone(),
            fafp: Some(paths.fafp.clone()),
            ista,
            verified: Some(paths.data.join("fp_crits_verified.tsv")),
            typekey: Some(paths.data.join("fp_crits_typekey.tsv")),
            curated: Some(paths.data.join("fp_crits_curated.tsv")),
            fpdef: None,
            names: paths.name_files(),
            versioned_names: paths.versioned_name_files(),
            definitions: paths.contributed_xmls("definition"),
            sheet_names: paths.sheet_name_files(),
            sa_titles: Some(paths.data.join("sa_titles.tsv")),
            my_names: Some(paths.my_names.clone()),
            cheat_names: Some(paths.cheat_names.clone()),
            svt: Vec::new(),
            mapping,
            context: paths.context.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::Path;

    use flate2::write::GzEncoder;
    use flate2::Compression;
    use rusqlite::{params, Connection};
    use tempfile::TempDir;

    use crate::config::{self, Config, Paths};
    use crate::constants::{
        esysplus_name_note, versions_note, DIFFERS, POS_MARK, POS_NOTE, TRANSFER_NOTE, UNVERIFIED,
        VALUES_NOTE,
    };
    use crate::rules;
    use crate::untrimmed::{self, PackData, PackGroup};

    const CID_EGS: &str = "00002458";
    const CID_BDC: &str = "000017BE";

    fn write_gz(path: &Path, text: &str) {
        if let Some(p) = path.parent() {
            fs::create_dir_all(p).unwrap();
        }
        let file = File::create(path).unwrap();
        let mut enc = GzEncoder::new(file, Compression::default());
        enc.write_all(text.as_bytes()).unwrap();
        enc.finish().unwrap();
    }

    fn packed_egs() -> Vec<(i64, i64, &'static str, &'static str, Vec<(&'static str, &'static str)>)> {
        vec![
            (3, 3, "00000001b", "Sportschalter", vec![("00", "nicht aktiv"), ("01", "aktiv")]),
            (3, 3, "00000010b", "Allrad", vec![("00", "nicht_aktiv"), ("01", "aktiv")]),
            (3, 3, "11111100b", "UNBELEGT", vec![("00", "initwert")]),
            (4, 4, "00000001b", "AGS_US", vec![("00", "nicht_aktiv"), ("01", "aktiv")]),
            (4, 4, "11111110b", "UNBELEGT", vec![("00", "initwert")]),
        ]
    }

    fn split_egs() -> Vec<(i64, i64, &'static str, Vec<&'static str>)> {
        vec![
            (3, 3, "00000001b", vec!["00", "01"]),
            (3, 3, "00000010b", vec!["00", "01"]),
            (3, 3, "11111100b", vec!["00"]),
            (4, 4, "00000001b", vec!["01", "00"]),
            (4, 4, "00000010b", vec!["01", "00"]),
            (4, 4, "11111100b", vec!["00"]),
        ]
    }

    fn make_pack_group(
        rows: &[(i64, i64, &str, &str, Vec<(&str, &str)>)],
    ) -> ((String, String), PackGroup) {
        let lay: Vec<(i64, i64, &str)> = rows.iter().map(|&(s, e, m, _, _)| (s, e, m)).collect();
        let h = untrimmed::layout_hash(&lay);
        let mut g = PackGroup::default();
        g.group_name = Some("Applikation".to_string());
        for (st, en, mk, name, vals) in rows {
            g.functions.insert((*st, *en, mk.to_string()), name.to_string());
            for (hx, vn) in vals {
                g.values
                    .insert((*st, *en, mk.to_string(), hx.to_string()), vn.to_string());
            }
        }
        (("3000".to_string(), h), g)
    }

    fn add_synthetic_cafd(
        con: &Connection,
        cid: &str,
        layout: &[(i64, i64, &str, Vec<&str>)],
        version: &str,
        named: &HashMap<(i64, i64, &str), (&str, &str)>,
    ) -> i64 {
        let parts: Vec<i64> = version.split('_').map(|x| x.parse::<i64>().unwrap()).collect();
        con.execute(
            "INSERT INTO cafd(cafd_id, main, sub, patch, version) VALUES(?,?,?,?,?)",
            params![cid, parts[0], parts[1], parts[2], version],
        )
        .unwrap();
        let cpk = con.last_insert_rowid();
        con.execute(
            "INSERT INTO datagroup(cafd_pk, address) VALUES(?, '3000')",
            [cpk],
        )
        .unwrap();
        let dpk = con.last_insert_rowid();
        for (i, (st, en, mk, hexes)) in layout.iter().enumerate() {
            let (name, src) = named.get(&(*st, *en, *mk)).map(|&(n, s)| (n.to_string(), s.to_string())).unwrap_or_else(|| {
                let md = u32::from_str_radix(&mk[..mk.len() - 1], 2).unwrap();
                (format!("3000_{st}_{en}_{md}"), "derived".to_string())
            });
            con.execute(
                "INSERT INTO func(cafd_pk, dg_pk, address, idx, start, end, mask, name, name_source) \
                 VALUES(?,?,?,?,?,?,?,?,?)",
                params![cpk, dpk, "3000", i as i64, st, en, mk, name, src],
            )
            .unwrap();
            let fpk = con.last_insert_rowid();
            for (j, hx) in hexes.iter().enumerate() {
                con.execute(
                    "INSERT INTO val(func_pk, idx, hex, label, label_source) VALUES(?,?,?,?,'derived')",
                    params![fpk, j as i64, hx, format!("wert_{:02} [n/a here]", j + 1)],
                )
                .unwrap();
            }
        }
        cpk
    }

    fn read_names(
        con: &Connection,
        cpk: i64,
    ) -> HashMap<(i64, i64, String), (String, String, HashMap<String, String>)> {
        let mut out = HashMap::new();
        let mut stmt = con
            .prepare("SELECT pk, start, end, mask, name, name_source FROM func WHERE cafd_pk=? ORDER BY idx")
            .unwrap();
        let rows: Vec<(i64, i64, i64, String, String, String)> = stmt
            .query_map([cpk], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for (fpk, st, en, mk, name, src) in rows {
            let mut vstmt = con
                .prepare("SELECT hex, label FROM val WHERE func_pk=?")
                .unwrap();
            let vals: HashMap<String, String> = vstmt
                .query_map([fpk], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            out.insert((st, en, mk), (name, src, vals));
        }
        out
    }

    // =========================================================================
    // 1. Ported from tests/test_untrimmed.py
    // =========================================================================

    #[test]
    fn untrimmed_packaged_split_and_source_priority() {
        let tmp = TempDir::new().unwrap();
        let mut pack = PackData::default();
        let (key, g) = make_pack_group(&packed_egs());
        pack.groups.insert(key, g);
        pack.fallback.insert("3000".into(), "Applikation".into());
        untrimmed::save_pack(&tmp.path().join("bmw").join(format!("{CID_EGS}.tsv.gz")), &pack)
            .unwrap();

        let mut con = Connection::open_in_memory().unwrap();
        con.execute_batch(SCHEMA).unwrap();

        let exact_lay: Vec<_> = packed_egs()
            .into_iter()
            .map(|(s, e, m, _, vs)| (s, e, m, vs.into_iter().map(|(h, _)| h).collect()))
            .collect();
        let cpk_exact = add_synthetic_cafd(&con, CID_EGS, &exact_lay, "008_044_021", &HashMap::new());
        let cpk_split = add_synthetic_cafd(&con, CID_EGS, &split_egs(), "008_044_022", &HashMap::new());
        let mut named = HashMap::new();
        named.insert((3, 3, "00000001b"), ("SPORTSCHALTER", "cheatsheet"));
        named.insert((3, 3, "00000010b"), ("4WD", "contributed"));
        let cpk_other = add_synthetic_cafd(&con, CID_EGS, &split_egs(), "008_044_023", &named);

        apply_untrimmed(&mut con, Some(tmp.path()), &mut |_| {}).unwrap();

        // Exact layout match
        let n_exact = read_names(&con, cpk_exact);
        let (fn_name, fn_src, vals) = &n_exact[&(4, 4, "00000001b".into())];
        assert_eq!((fn_name.as_str(), fn_src.as_str()), ("AGS_US", "untrimmed"));
        assert_eq!(vals["01"], "wert_02 aktiv [n/a here]");

        // Split layout gets marked names by field
        let n_split = read_names(&con, cpk_split);
        let (f_allrad, s_allrad, _) = &n_split[&(3, 3, "00000010b".into())];
        assert_eq!(f_allrad, &format!("Allrad{POS_MARK}"));
        assert_eq!(s_allrad, "untrimmed-pos");
        let (f_ags, _, v_ags) = &n_split[&(4, 4, "00000001b".into())];
        assert_eq!(f_ags, &format!("AGS_US{POS_MARK}"));
        assert_eq!(v_ags["01"], "wert_01 aktiv [n/a here]");
        assert_eq!(v_ags["00"], "wert_02 nicht_aktiv [n/a here]");
        let cmt: String = con
            .query_row(
                "SELECT comment FROM func WHERE cafd_pk=? AND start=4 AND mask='00000001b'",
                [cpk_split],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cmt, POS_NOTE);
        // Split fields stay placeholders
        assert_eq!(n_split[&(4, 4, "00000010b".into())].0, "3000_4_4_2");
        assert_eq!(n_split[&(4, 4, "00000010b".into())].1, "derived");
        assert_eq!(n_split[&(4, 4, "11111100b".into())].0, "3000_4_4_252");

        // Other sources win; same name (any case) gets value names; different name untouched
        let n_other = read_names(&con, cpk_other);
        assert_eq!(n_other[&(3, 3, "00000001b".into())].0, "SPORTSCHALTER");
        assert_eq!(n_other[&(3, 3, "00000001b".into())].1, "cheatsheet");
        assert_eq!(n_other[&(3, 3, "00000001b".into())].2["01"], "wert_02 aktiv [n/a here]");
        assert_eq!(n_other[&(3, 3, "00000010b".into())].0, "4WD");
        assert_eq!(n_other[&(3, 3, "00000010b".into())].1, "contributed");
        assert_eq!(n_other[&(3, 3, "00000010b".into())].2["01"], "wert_02 [n/a here]");
    }

    #[test]
    fn untrimmed_transferred_and_reused_field_marking() {
        let tmp = TempDir::new().unwrap();
        let mut bmw_pack = PackData::default();
        let (key, g) = make_pack_group(&packed_egs());
        bmw_pack.groups.insert(key, g);
        bmw_pack.fallback.insert("3000".into(), "Applikation".into());
        untrimmed::save_pack(&tmp.path().join("bmw").join(format!("{CID_EGS}.tsv.gz")), &bmw_pack)
            .unwrap();

        let mut ext_rows = packed_egs();
        ext_rows.push((5, 5, "00000001b", "NEW_FEATURE", vec![("00", "nicht_aktiv"), ("01", "aktiv")]));
        ext_rows.push((5, 5, "00000010b", "HALF_NAMED", vec![("00", "nicht_aktiv")]));
        let (tkey, mut tg) = make_pack_group(&ext_rows);
        tg.functions.retain(|k, _| k.0 == 5);
        tg.values.retain(|k, _| k.0 == 5);
        let rp = untrimmed::rule_print(&[("00".into(), "".into()), ("01".into(), "".into())]);
        tg.rules.insert((5, 5, "00000001b".into()), BTreeSet::from([rp.clone()]));
        tg.rules.insert((5, 5, "00000010b".into()), BTreeSet::from([rp]));
        let mut tpack = PackData::default();
        tpack.groups.insert(tkey, tg);
        untrimmed::save_pack(&tmp.path().join("transferred").join(format!("{CID_EGS}.tsv.gz")), &tpack)
            .unwrap();

        let mut con = Connection::open_in_memory().unwrap();
        con.execute_batch(SCHEMA).unwrap();

        let mut lay: Vec<_> = packed_egs()
            .into_iter()
            .map(|(s, e, m, _, vs)| (s, e, m, vs.into_iter().map(|(h, _)| h).collect()))
            .collect();
        lay.push((5, 5, "00000001b", vec!["00", "01"]));
        lay.push((5, 5, "00000010b", vec!["00", "01"]));

        let cpk = add_synthetic_cafd(&con, CID_EGS, &lay, "009_000_001", &HashMap::new());
        let mut verified = HashMap::new();
        verified.insert((5, 5, "00000001b"), ("MINE", "contributed"));
        let cpk_ver = add_synthetic_cafd(&con, CID_EGS, &lay, "009_000_002", &verified);
        let unv_name = format!("SHEET_NAME{UNVERIFIED}");
        let mut unv = HashMap::new();
        unv.insert((5, 5, "00000001b"), (unv_name.as_str(), "cheatsheet"));
        let cpk_unv = add_synthetic_cafd(&con, CID_EGS, &lay, "009_000_003", &unv);

        // Reused BMW field: byte 3 11111100b gets an extra 01 value code
        let mut reused_lay: Vec<_> = packed_egs()
            .into_iter()
            .map(|(s, e, m, _, vs)| (s, e, m, vs.into_iter().map(|(h, _)| h).collect()))
            .collect();
        reused_lay[2] = (3, 3, "11111100b", vec!["00", "01"]);
        let cpk_reused = add_synthetic_cafd(&con, CID_EGS, &reused_lay, "008_044_023", &HashMap::new());

        apply_untrimmed(&mut con, Some(tmp.path()), &mut |_| {}).unwrap();

        let n = read_names(&con, cpk);
        assert_eq!(n[&(5, 5, "00000001b".into())].0, format!("NEW_FEATURE{UNVERIFIED}"));
        assert_eq!(n[&(5, 5, "00000001b".into())].1, "transferred");
        assert_eq!(n[&(5, 5, "00000001b".into())].2["01"], "wert_02 aktiv [n/a here]");
        assert_eq!(n[&(5, 5, "00000010b".into())].0, "3000_5_5_2");
        assert_eq!(n[&(5, 5, "00000010b".into())].1, "derived");
        let t_cmt: String = con
            .query_row(
                "SELECT comment FROM func WHERE cafd_pk=? AND start=5 AND mask='00000001b'",
                [cpk],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(t_cmt, TRANSFER_NOTE);

        // Verified contributed name never replaced
        assert_eq!(read_names(&con, cpk_ver)[&(5, 5, "00000001b".into())].0, "MINE");
        assert_eq!(read_names(&con, cpk_ver)[&(5, 5, "00000001b".into())].1, "contributed");

        // Unverified cheatsheet name gives way to transferred
        assert_eq!(
            read_names(&con, cpk_unv)[&(5, 5, "00000001b".into())].0,
            format!("NEW_FEATURE{UNVERIFIED}")
        );
        assert_eq!(read_names(&con, cpk_unv)[&(5, 5, "00000001b".into())].1, "transferred");

        // Reused BMW field gets UNVERIFIED + VALUES_NOTE; intact field stays unmarked
        let nr = read_names(&con, cpk_reused);
        assert_eq!(nr[&(3, 3, "11111100b".into())].0, format!("UNBELEGT{UNVERIFIED}"));
        assert_eq!(nr[&(4, 4, "00000001b".into())].0, "AGS_US");
        let r_cmt: String = con
            .query_row(
                "SELECT comment FROM func WHERE cafd_pk=? AND start=3 AND mask='11111100b'",
                [cpk_reused],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(r_cmt, VALUES_NOTE);
    }

    #[test]
    fn definition_counts_proven_only_for_its_own_version() {
        let tmp = TempDir::new().unwrap();
        let p = tmp.path().join("CAFD_00002458_008_044_021.xml");
        fs::write(
            &p,
            format!(
                r#"<CafdDefinition cafdId="{CID_EGS}" mainVersion="008" subVersion="044" patchVersion="021" source="t"><Group id="3000"><Function name="FROM_DEF" start="4" end="4" mask="00000001b"/></Group></CafdDefinition>"#
            ),
        )
        .unwrap();

        let mut con = Connection::open_in_memory().unwrap();
        con.execute_batch(SCHEMA).unwrap();
        for ver in ["008_044_021", "008_044_022"] {
            let parts: Vec<i64> = ver.split('_').map(|x| x.parse::<i64>().unwrap()).collect();
            con.execute(
                "INSERT INTO cafd(cafd_id, main, sub, patch, version) VALUES(?,?,?,?,?)",
                params![CID_EGS, parts[0], parts[1], parts[2], ver],
            )
            .unwrap();
            let cpk = con.last_insert_rowid();
            con.execute(
                "INSERT INTO datagroup(cafd_pk, address) VALUES(?, '3000')",
                [cpk],
            )
            .unwrap();
            let dpk = con.last_insert_rowid();
            con.execute(
                "INSERT INTO func(cafd_pk, dg_pk, address, idx, start, end, mask, name, name_source) \
                 VALUES(?,?,'3000',0,4,4,'00000001b','x','derived')",
                params![cpk, dpk],
            )
            .unwrap();
        }
        let rows = load_definition_xmls(&[p]);
        overrides::insert_overrides(&mut con, &rows).unwrap();
        apply_overrides(&mut con, &mut |_| {}).unwrap();

        let mut stmt = con
            .prepare("SELECT c.version, f.name FROM func f JOIN cafd c ON c.pk=f.cafd_pk")
            .unwrap();
        let got: HashMap<String, String> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(got["008_044_021"], "FROM_DEF");
        assert_eq!(got["008_044_022"], format!("FROM_DEF{UNVERIFIED}"));
    }

    #[test]
    fn versioned_bmw_names_build_names_each_version() {
        let tmp = TempDir::new().unwrap();
        let lay_ref = [(0, 0, "00000001b"), (0, 0, "00000010b")];
        let h = untrimmed::layout_hash(&lay_ref);
        let mut g = PackGroup::default();
        g.group_name = Some("Applikation".into());
        g.versions.insert("001_000_001".into());
        g.versions.insert("001_000_005".into());
        g.functions.insert((0, 0, "00000001b".into()), "SAME_NAME".into());
        g.functions.insert((0, 0, "00000010b".into()), "NEW_NAME".into());
        g.values.insert((0, 0, "00000001b".into(), "00".into()), "nicht_aktiv".into());
        g.values.insert((0, 0, "00000001b".into(), "01".into()), "aktiv".into());
        g.values.insert((0, 0, "00000010b".into(), "00".into()), "nicht_aktiv".into());
        g.values.insert((0, 0, "00000010b".into(), "01".into()), "aktiv".into());
        g.versioned_functions.insert(
            (0, 0, "00000010b".into()),
            BTreeMap::from([
                ("OLD_NAME".into(), vec!["001_000_001".into()]),
                ("NEW_NAME".into(), vec!["001_000_005".into()]),
            ]),
        );
        g.versioned_values.insert(
            (0, 0, "00000010b".into(), "00".into()),
            BTreeMap::from([
                ("aus".into(), vec!["001_000_001".into()]),
                ("nicht_aktiv".into(), vec!["001_000_005".into()]),
            ]),
        );
        let mut pack = PackData::default();
        pack.groups.insert(("3000".into(), h), g);
        untrimmed::save_pack(&tmp.path().join("bmw").join(format!("{CID_EGS}.tsv.gz")), &pack)
            .unwrap();

        let mut con = Connection::open_in_memory().unwrap();
        con.execute_batch(SCHEMA).unwrap();
        let lay = vec![
            (0, 0, "00000001b", vec!["00", "01"]),
            (0, 0, "00000010b", vec!["00", "01"]),
        ];
        let exact_old = add_synthetic_cafd(&con, CID_EGS, &lay, "001_000_001", &HashMap::new());
        let exact_new = add_synthetic_cafd(&con, CID_EGS, &lay, "001_000_005", &HashMap::new());
        let between = add_synthetic_cafd(&con, CID_EGS, &lay, "001_000_004", &HashMap::new());

        apply_untrimmed(&mut con, Some(tmp.path()), &mut |_| {}).unwrap();

        let k = (0, 0, "00000010b".to_string());
        assert_eq!(read_names(&con, exact_old)[&k].0, "OLD_NAME");
        assert_eq!(read_names(&con, exact_old)[&k].2["00"], "wert_01 aus [n/a here]");
        assert_eq!(read_names(&con, exact_new)[&k].0, "NEW_NAME");
        assert_eq!(read_names(&con, exact_new)[&k].2["00"], "wert_01 nicht_aktiv [n/a here]");
        assert_eq!(read_names(&con, between)[&k].0, format!("NEW_NAME{UNVERIFIED}"));
        assert_eq!(read_names(&con, between)[&(0, 0, "00000001b".into())].0, "SAME_NAME");
        let cmt: String = con
            .query_row(
                "SELECT comment FROM func WHERE cafd_pk=? AND mask='00000010b'",
                [between],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cmt, versions_note(Some("001_000_005")));
    }

    #[test]
    fn system_groups_protection_and_native_names_any_attr_order() {
        let tmp = TempDir::new().unwrap();
        let mut con = Connection::open_in_memory().unwrap();
        con.execute_batch(SCHEMA).unwrap();

        let add_caf = |con: &Connection, src: &str, tags: &[&str]| -> i64 {
            let xml = format!(
                "<caf><data>{}</data></caf>",
                tags.iter()
                    .map(|t| format!("{t}</datagroup>"))
                    .collect::<String>()
            );
            write_gz(&tmp.path().join(src), &xml);
            con.execute(
                "INSERT INTO cafd(cafd_id, version, src) VALUES('00007083', ?, ?)",
                params![&src[14..25], src],
            )
            .unwrap();
            con.last_insert_rowid()
        };
        let add_grp = |con: &Connection, cpk: i64, addr: &str, cls: &str, name: Option<&str>, src: Option<&str>| {
            con.execute(
                "INSERT INTO datagroup(cafd_pk, address, dg_class, name, name_source) VALUES(?,?,?,?,?)",
                params![cpk, addr, cls, name, src],
            )
            .unwrap();
            let dpk = con.last_insert_rowid();
            let fn_name = name.map(ToString::to_string).unwrap_or_else(|| format!("{addr}_B0_FF"));
            let fn_src = src.unwrap_or("derived");
            con.execute(
                "INSERT INTO func(cafd_pk, dg_pk, address, idx, start, end, mask, mask_hex, name, name_source) \
                 VALUES(?,?,?,0,0,0,'11111111b','FF',?,?)",
                params![cpk, dpk, addr, fn_name, fn_src],
            )
            .unwrap();
        };

        let old = add_caf(
            &con,
            "cafd_00007083_025_068_176.xml.gz",
            &[
                r#"<datagroup name="." address="3451" datagroupClass="USER">"#,
                r#"<datagroup name="TL_ID" address="3453" units="05" datagroupClass="SYSTEM">"#,
                r#"<datagroup name="CAF_ID" address="3454" units="08" datagroupClass="SYSTEM">"#,
                r#"<datagroup address="3455" datagroupClass="SYSTEM">"#,
            ],
        );
        let new = add_caf(
            &con,
            "cafd_00007083_034_085_008.xml.gz",
            &[
                r#"<datagroup address="3453" datagroupClass="USER" name=".">"#,
                r#"<datagroup address="3454" datagroupClass="SYSTEM" name="TL_ID" units="05">"#,
                r#"<datagroup address="3456" datagroupClass="USER" name=".">"#,
            ],
        );

        add_grp(&con, old, "3451", "USER", Some("Others_2"), Some("community"));
        add_grp(&con, old, "3453", "SYSTEM", Some("RSRS"), Some("community"));
        add_grp(&con, old, "3454", "SYSTEM", Some("TL_ID"), Some("untrimmed"));
        add_grp(&con, old, "3455", "SYSTEM", Some("CAF_ID"), Some("untrimmed"));
        add_grp(&con, new, "3453", "USER", Some("RSRS"), Some("community"));
        add_grp(&con, new, "3454", "SYSTEM", None, None);
        add_grp(&con, new, "3456", "USER", Some("TL_ID"), Some("untrimmed"));

        native_names(&mut con, Some(tmp.path()), &mut |_| {}).unwrap();
        protect_system(&mut con, &mut |_| {}).unwrap();

        let read_g = |cpk: i64| -> HashMap<String, (Option<String>, Option<String>, String)> {
            let mut stmt = con
                .prepare(
                    "SELECT d.address, d.name, d.name_source, f.name \
                     FROM datagroup d JOIN func f ON f.dg_pk=d.pk WHERE d.cafd_pk=?",
                )
                .unwrap();
            stmt.query_map([cpk], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };

        let n_old = read_g(old);
        assert_eq!(n_old["3453"], (Some("TL_ID".into()), Some("native".into()), "TL_ID".into()));
        assert_eq!(n_old["3454"], (Some("CAF_ID".into()), Some("native".into()), "CAF_ID".into()));
        assert_eq!(n_old["3451"].0.as_deref(), Some("Others_2"));
        assert_eq!(n_old["3455"], (None, None, "3455_B0_FF".into()));

        let n_new = read_g(new);
        assert_eq!(n_new["3453"].0.as_deref(), Some("RSRS"));
        assert_eq!(n_new["3454"], (Some("TL_ID".into()), Some("native".into()), "TL_ID".into()));
        assert_eq!(n_new["3456"].0, None);
        assert_eq!(n_new["3456"].1, None);
    }

    #[test]
    fn esysplus_rejected_name_note_in_comment() {
        let tmp = TempDir::new().unwrap();
        let (key, g) = make_pack_group(&packed_egs());
        let mut pack = PackData::default();
        pack.groups.insert(key.clone(), g);
        pack.fallback.insert("3000".into(), "Applikation".into());
        untrimmed::save_pack(&tmp.path().join("bmw").join(format!("{CID_EGS}.tsv.gz")), &pack)
            .unwrap();

        let rej_dir = tmp.path().join("transferred").join("rejected");
        let rej_rows = vec![
            (
                "F".into(),
                "3000".into(),
                key.1.clone(),
                "4".into(),
                "4".into(),
                "00000001b".into(),
                "".into(),
                "US_GEARBOX_SWITCH".into(),
                format!("{DIFFERS}AGS_US"),
            ),
            (
                "F".into(),
                "3000".into(),
                key.1,
                "3".into(),
                "3".into(),
                "00000001b".into(),
                "".into(),
                "OTHER_SIZE".into(),
                "BMW's own X is a field of another size".into(),
            ),
        ];
        untrimmed::save_rejected(&rej_dir.join(format!("{CID_EGS}.tsv.gz")), &rej_rows).unwrap();

        let mut con = Connection::open_in_memory().unwrap();
        con.execute_batch(SCHEMA).unwrap();
        let exact_lay: Vec<_> = packed_egs()
            .into_iter()
            .map(|(s, e, m, _, vs)| (s, e, m, vs.into_iter().map(|(h, _)| h).collect()))
            .collect();
        let cpk = add_synthetic_cafd(&con, CID_EGS, &exact_lay, "008_044_021", &HashMap::new());
        let split = add_synthetic_cafd(&con, CID_EGS, &split_egs(), "008_044_022", &HashMap::new());

        apply_untrimmed(&mut con, Some(tmp.path()), &mut |_| {}).unwrap();

        let note = esysplus_name_note("US_GEARBOX_SWITCH");
        for (pk, expected_name) in [(cpk, "AGS_US".to_string()), (split, format!("AGS_US{POS_MARK}"))]
        {
            assert_eq!(read_names(&con, pk)[&(4, 4, "00000001b".into())].0, expected_name);
            let mut stmt = con
                .prepare("SELECT start || '/' || mask, coalesce(comment, '') FROM func WHERE cafd_pk=?")
                .unwrap();
            let cmts: HashMap<String, String> = stmt
                .query_map([pk], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert!(cmts["4/00000001b"].contains(&note));
            assert!(!cmts["3/00000001b"].contains("OTHER_SIZE"));
        }
    }

    // =========================================================================
    // 2. Ported from tests/test_versioned_names.py
    // =========================================================================

    #[test]
    fn versioned_names_scoping_priority_and_migration() {
        let tmp = TempDir::new().unwrap();
        let write_tsv = |rel: &str, rows: &[&[&str]]| -> PathBuf {
            let p = tmp.path().join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            let mut s = String::from("# test\n");
            for r in rows {
                s.push_str(&r.join("\t"));
                s.push('\n');
            }
            fs::write(&p, s).unwrap();
            p
        };

        let make_db = || -> (Connection, HashMap<String, i64>) {
            let con = Connection::open_in_memory().unwrap();
            con.execute_batch(SCHEMA).unwrap();
            let mut pks = HashMap::new();
            for ver in ["052_008_000", "062_010_106"] {
                let parts: Vec<i64> = ver.split('_').map(|x| x.parse().unwrap()).collect();
                con.execute(
                    "INSERT INTO cafd(cafd_id, main, sub, patch, version) VALUES(?,?,?,?,?)",
                    params![CID_BDC, parts[0], parts[1], parts[2], ver],
                )
                .unwrap();
                let cpk = con.last_insert_rowid();
                for addr in ["3070", "3072"] {
                    con.execute(
                        "INSERT INTO datagroup(cafd_pk, address) VALUES(?,?)",
                        params![cpk, addr],
                    )
                    .unwrap();
                    let dpk = con.last_insert_rowid();
                    con.execute(
                        "INSERT INTO func(cafd_pk, dg_pk, address, idx, start, end, mask, name, name_source) \
                         VALUES(?,?,?,0,0,0,'00000001b','x','derived')",
                        params![cpk, dpk, addr],
                    )
                    .unwrap();
                    let fpk = con.last_insert_rowid();
                    con.execute(
                        "INSERT INTO val(func_pk, idx, hex, label, label_source) VALUES(?,0,'01','wert_01 [x]','derived')",
                        [fpk],
                    )
                    .unwrap();
                }
                pks.insert(ver.to_string(), cpk);
            }
            (con, pks)
        };

        let read_gfv = |con: &Connection, cpk: i64, addr: &str| -> (Option<String>, String, String) {
            let g: Option<String> = con
                .query_row(
                    "SELECT name FROM datagroup WHERE cafd_pk=? AND address=?",
                    params![cpk, addr],
                    |r| r.get(0),
                )
                .unwrap();
            let (f, v): (String, String) = con
                .query_row(
                    "SELECT f.name, v.label FROM func f JOIN val v ON v.func_pk=f.pk \
                     WHERE f.cafd_pk=? AND f.address=?",
                    params![cpk, addr],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            (g, f, v)
        };

        // 1. Scoped rows apply to their versions only
        let every = load_user_names(
            &write_tsv(
                "names/BDC.tsv",
                &[&[CID_BDC, "3070", "0", "0", "00000001b", "", "TM_OLD_NAME", "untrimmed v52"]],
            ),
            "community",
            false,
        );
        let scoped = load_user_names(
            &write_tsv(
                "names/versioned/BDC.tsv",
                &[
                    &[CID_BDC, "3070", "", "", "", "", "NewGroup", "ESP ref 076", "062-"],
                    &[CID_BDC, "3070", "0", "0", "00000001b", "", "EM_NEW_NAME", "ESP ref 076", "062-"],
                    &[CID_BDC, "3070", "0", "0", "00000001b", "01", "aktiv", "", "062-"],
                    &[CID_BDC, "3072", "", "", "", "", "LaMaster0", "ESP ref 076", "062_010_106-"],
                    &[CID_BDC, "3072", "", "", "", "", "NoVersions", "skipped", ""],
                ],
            ),
            "community",
            true,
        );
        assert_eq!(scoped.len(), 4);
        let (mut con, pks) = make_db();
        let mut all = every;
        all.extend(scoped);
        overrides::insert_overrides(&mut con, &all).unwrap();
        apply_overrides(&mut con, &mut |_| {}).unwrap();
        assert_eq!(
            read_gfv(&con, pks["052_008_000"], "3070"),
            (None, "TM_OLD_NAME (?)".into(), "wert_01 [x]".into())
        );
        assert_eq!(
            read_gfv(&con, pks["062_010_106"], "3070"),
            (Some("NewGroup".into()), "EM_NEW_NAME".into(), "wert_01 aktiv [x]".into())
        );
        assert_eq!(read_gfv(&con, pks["062_010_106"], "3072").0.as_deref(), Some("LaMaster0"));
        assert_eq!(read_gfv(&con, pks["052_008_000"], "3072").0, None);

        // 2. Priority between sources still wins (local > scoped community)
        let local = load_user_names(
            &write_tsv("my_names.tsv", &[&[CID_BDC, "3070", "0", "0", "00000001b", "", "MINE", ""]]),
            "local",
            false,
        );
        let scoped2 = load_user_names(
            &write_tsv(
                "names/versioned/BDC2.tsv",
                &[&[CID_BDC, "3070", "0", "0", "00000001b", "", "SCOPED", "", "-099"]],
            ),
            "community",
            true,
        );
        let (mut con2, pks2) = make_db();
        let mut both = local;
        both.extend(scoped2);
        overrides::insert_overrides(&mut con2, &both).unwrap();
        apply_overrides(&mut con2, &mut |_| {}).unwrap();
        assert_eq!(read_gfv(&con2, pks2["062_010_106"], "3070").1, "MINE");

        // 3. Every-version files ignore 9th column
        let ign = load_user_names(
            &write_tsv(
                "names/ign.tsv",
                &[&[CID_BDC, "3070", "0", "0", "00000001b", "", "N", "", "062-"]],
            ),
            "community",
            false,
        );
        assert_eq!((ign[0].ver_min, ign[0].ver_max), (None, None));

        // 4. CafdDefinition XML versions="..." attribute
        let xml_p = tmp.path().join("CAFD_000017BE.xml");
        fs::write(
            &xml_p,
            format!(
                r#"<CafdDefinition cafdId="{CID_BDC}" source="test" versions="-052,070-"><Group id="3070" name="G"><Function name="F" start="0" end="0" mask="00000001b"/></Group></CafdDefinition>"#
            ),
        )
        .unwrap();
        let xml_rows = load_definition_xmls(&[xml_p]);
        let ranges_set: HashSet<(Option<i64>, Option<i64>)> =
            xml_rows.iter().map(|r| (r.ver_min, r.ver_max)).collect();
        assert_eq!(
            ranges_set,
            HashSet::from([(None, Some(52_999_999)), (Some(70_000_000), None)])
        );
        let (mut con3, pks3) = make_db();
        overrides::insert_overrides(&mut con3, &xml_rows).unwrap();
        apply_overrides(&mut con3, &mut |_| {}).unwrap();
        assert_eq!(read_gfv(&con3, pks3["052_008_000"], "3070").0.as_deref(), Some("G"));
        assert_eq!(read_gfv(&con3, pks3["052_008_000"], "3070").1, "F");
        assert_eq!(read_gfv(&con3, pks3["062_010_106"], "3070").1, "3070_0_0_1");

        // 5. Old DB migration via ensure_override_columns
        let con_old = Connection::open_in_memory().unwrap();
        con_old
            .execute(
                "CREATE TABLE name_override(cafd_id TEXT, address TEXT, start INT, end INT, \
                 mask TEXT, value_hex TEXT, name TEXT, comment TEXT, source TEXT)",
                [],
            )
            .unwrap();
        ensure_override_columns(&con_old).unwrap();
        con_old
            .execute(
                OVERRIDE_INSERT,
                params![
                    CID_BDC,
                    "3070",
                    Option::<i64>::None,
                    Option::<i64>::None,
                    Option::<String>::None,
                    Option::<String>::None,
                    "G",
                    Option::<String>::None,
                    "community",
                    Option::<i64>::None,
                    Option::<i64>::None
                ],
            )
            .unwrap();
        let cnt: i64 = con_old
            .query_row("SELECT count(*) FROM name_override", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cnt, 1);
    }

    // =========================================================================
    // 3. CAFD XML parsing, crits (cat < 128!), cheat_import, full vs on-demand byte parity
    // =========================================================================

    fn sample_cafd_xml() -> String {
        r#"<?xml version="1.0" encoding="utf-8"?>
<caf xmlns="http://bmw.com/2005/psdz.data.caf">
  <data>
    <datagroup address="3000" datagroupClass="USER" units="02" name=".">
      <activatingCondition>
        <boolExpression mainSeries="G020">true()</boolExpression>
      </activatingCondition>
      <function name=".">
        <storageInfo><start>0</start><end>0</end><size>1</size><mask>00001111b</mask></storageInfo>
        <condParam>
          <values><unitVal position="1">02</unitVal><unitVal position="0">01</unitVal></values>
          <bool mainSeries="G020" isDefault="true">true()</bool>
          <bool mainSeries="F030" isDefault="false">false()</bool>
        </condParam>
        <condParam>
          <values><unitVal position="0">05</unitVal></values>
          <bool mainSeries="G020" isDefault="false">boolean(//cat[@val&lt;&quot;128&quot;][crit[@val=4711]])</bool>
        </condParam>
        <condParam>
          <values><unitVal position="0">09</unitVal></values>
          <bool mainSeries="F030" isDefault="false">true()</bool>
        </condParam>
      </function>
      <function name=".">
        <storageInfo><start>1</start><end>1</end><size>1</size><mask>11111111b</mask></storageInfo>
        <condParam>
          <values><unitVal position="0">AA</unitVal></values>
        </condParam>
      </function>
    </datagroup>
    <datagroup address="3453" datagroupClass="SYSTEM" units="05" name="TL_ID">
      <function name="TL_ID">
        <storageInfo><start>0</start><end>0</end><size>1</size><mask>11111111b</mask></storageInfo>
        <condParam>
          <values><unitVal position="0">00</unitVal></values>
        </condParam>
      </function>
    </datagroup>
  </data>
</caf>"#
            .to_string()
    }

    #[test]
    fn cafd_xml_parse_and_mask_hex() {
        assert_eq!(mask_to_hex("00001111b"), "0F");
        assert_eq!(mask_to_hex("11111111b"), "FF");
        assert_eq!(mask_to_hex("1b"), "1");
        assert_eq!(mask_to_hex("0000000000000001b"), "0001");
        assert_eq!(mask_to_hex("FF"), "FF");

        let dgs = cafd_xml::parse_cafd_bytes(sample_cafd_xml().as_bytes(), "G020").unwrap();
        assert_eq!(dgs.len(), 2);
        assert_eq!(dgs[0].address, "3000");
        assert_eq!(dgs[0].active_raw.as_deref(), Some("true()"));
        let f0 = &dgs[0].funcs[0];
        assert_eq!(f0.mask_hex, "0F");
        // unitVal sorted numerically by position: pos 0 ("01") + pos 1 ("02") -> "0102"
        assert_eq!(f0.vals[0].1, "0102");
        assert!(f0.vals[0].2);
        assert_eq!(f0.default_hex.as_deref(), Some("0102"));
        // HTML/XML unescaped rule text
        assert_eq!(
            f0.vals[1].3.as_deref(),
            Some(r#"boolean(//cat[@val<"128"][crit[@val=4711]])"#)
        );
        // Other series only -> None
        assert_eq!(f0.vals[2].3, None);
        // No <bool> at all -> FIXED
        assert_eq!(dgs[0].funcs[1].vals[0].3.as_deref(), Some(rules::FIXED));
    }

    #[test]
    fn crits_ignores_cat_ge_128_and_layers_properly() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("data")).unwrap();
        fs::create_dir_all(root.join("workspace/cafd_cache")).unwrap();

        // fafp with crit 2103 in BOTH cat 255 (date, MUST BE IGNORED) and cat 13 (engine),
        // plus crit 9999 ONLY in cat 255 (MUST BE IGNORED!), plus SA 5AC, date 0321, HO, E-word, typekeys
        let fafp_path = root.join("workspace/cafd_cache/fafp_G020.xml");
        fs::write(
            &fafp_path,
            r#"<fafp>
              <fa2fpMapping>
                <faElement code="0321" selector="A"/>
                <fpElement categoryVal="255" criteriaVal="2103"/>
                <fpElement categoryVal="255" criteriaVal="9999"/>
              </fa2fpMapping>
              <fa2fpMapping>
                <faElement code="5AC" selector="W"/>
                <fpElement categoryVal="7" criteriaVal="4711"/>
              </fa2fpMapping>
              <fa2fpMapping>
                <faElement code="0723" selector="A"/>
                <fpElement categoryVal="5" criteriaVal="1200"/>
              </fa2fpMapping>
              <fa2fpMapping>
                <faElement code="5U71" selector="T"/>
                <fpElement categoryVal="13" criteriaVal="2103"/>
              </fa2fpMapping>
              <fa2fpMapping>
                <faElement code="5U73" selector="T"/>
                <fpElement categoryVal="13" criteriaVal="2104"/>
              </fa2fpMapping>
            </fafp>"#,
        )
        .unwrap();

        // Shipped SA titles
        fs::write(root.join("data/sa_titles.tsv"), "code\ttitle\n5AC\tHigh-beam assistant\n")
            .unwrap();
        // Verified table
        fs::write(root.join("data/fp_crits_verified.tsv"), "2104\t13\tB48\n").unwrap();
        // Curated table with custom short
        fs::write(
            root.join("data/fp_crits_curated.tsv"),
            "3333\t7\tSome Curated Option\tCUR33\n",
        )
        .unwrap();
        // Optional fpdef XML
        let fpdef_path = root.join("fpdef.xml");
        fs::write(
            &fpdef_path,
            r#"<FpDefinition>
              <Category val="7"><Crit val="4444" name="FooBar - extra"/></Category>
              <Category val="255"><Crit val="5555" name="IgnoredHighCat"/></Category>
            </FpDefinition>"#,
        )
        .unwrap();

        // Optional decrypted ISTA SQLite DB: car title ('P') must beat motorcycle ('M')
        let ista_path = root.join("ista.sqlite");
        {
            let con = Connection::open(&ista_path).unwrap();
            con.execute_batch(
                "CREATE TABLE XEP_SALAPAS(ID INT, NAME TEXT, PRODUCT_TYPE TEXT, TITLE_ENGB TEXT, TITLE_DEDE TEXT);
                 INSERT INTO XEP_SALAPAS VALUES(1, '5AC', 'M', 'Moto Light', 'Moto');
                 INSERT INTO XEP_SALAPAS VALUES(2, '5AC', 'P', 'Car High Beam', 'Fernlicht');
                 CREATE TABLE XEP_CHARACTERISTICROOTS(ID INT, TITLE_ENGB TEXT);
                 INSERT INTO XEP_CHARACTERISTICROOTS VALUES(1, 'Model code');
                 INSERT INTO XEP_CHARACTERISTICROOTS VALUES(2, 'Engine');
                 CREATE TABLE XEP_CHARACTERISTICS(ID INT, PARENTID INT, NAME TEXT);
                 INSERT INTO XEP_CHARACTERISTICS VALUES(10, 1, '5U71');
                 INSERT INTO XEP_CHARACTERISTICS VALUES(11, 1, '5U73');
                 INSERT INTO XEP_CHARACTERISTICS VALUES(20, 2, 'B58');
                 INSERT INTO XEP_CHARACTERISTICS VALUES(21, 2, 'B48');
                 CREATE TABLE XEP_VEHICLES(TYPEKEYID INT, CHARACTERISTICID INT);
                 INSERT INTO XEP_VEHICLES VALUES(10, 20);
                 INSERT INTO XEP_VEHICLES VALUES(11, 21);",
            )
            .unwrap();
        }

        let mut cfg = Config::default();
        cfg.ista_db = ista_path.to_string_lossy().into_owned();
        let paths = Paths::new(root, cfg);
        let mut args = BuildArgs::from_paths(&paths);
        args.fpdef = Some(fpdef_path);

        let crits = load_crits(&args, &mut |_| {}).unwrap();
        // cat >= 128 NEVER labels criteria!
        assert!(!crits.contains_key(&9999));
        assert!(!crits.contains_key(&5555));
        // SA 5AC gets car title ('P'), not motorcycle ('M')
        assert_eq!(crits[&4711].label, "SA5AC Car High Beam");
        assert_eq!(crits[&4711].short, "SA5AC");
        // Date in cat < 128
        assert_eq!(crits[&1200].short, "built>=23-07");
        // Typekey 2103 named from ISTA as eng=B58 (not overwritten by cat 255 date!)
        assert_eq!(crits[&2103].label, "eng=B58");
        assert_eq!(crits[&2103].source, "fafp+ista");
        // Verified table beats ISTA for 2104
        assert_eq!(crits[&2104].label, "B48");
        assert_eq!(crits[&2104].source, "esys_verified");
        // Curated custom short
        assert_eq!(crits[&3333].short, "CUR33");
        // fpdef gets trailing '?'
        assert_eq!(crits[&4444].short, "FooBar?");
    }

    #[test]
    fn cheat_import_collects_caps_camel_and_default_pinning() {
        let tmp = TempDir::new().unwrap();
        let con = Connection::open_in_memory().unwrap();
        con.execute_batch(SCHEMA).unwrap();
        con.execute(
            "INSERT INTO cafd(cafd_id, main, sub, patch, version) VALUES('000017BE',1,0,0,'001_000_000')",
            [],
        )
        .unwrap();
        let cpk = con.last_insert_rowid();
        con.execute(
            "INSERT INTO datagroup(cafd_pk, address) VALUES(?, '3000')",
            [cpk],
        )
        .unwrap();
        let dpk = con.last_insert_rowid();
        // Function 0: 2-value function for default pinning
        con.execute(
            "INSERT INTO func(cafd_pk, dg_pk, address, idx, start, end, mask) VALUES(?,?,'3000',0,0,0,'00000001b')",
            params![cpk, dpk],
        )
        .unwrap();
        let f0 = con.last_insert_rowid();
        con.execute("INSERT INTO val(func_pk, idx, hex, is_default) VALUES(?,0,'00',1)", [f0]).unwrap();
        con.execute("INSERT INTO val(func_pk, idx, hex, is_default) VALUES(?,1,'01',0)", [f0]).unwrap();
        // Function 1: CamelCase + explicit hex + (value: ...)
        con.execute(
            "INSERT INTO func(cafd_pk, dg_pk, address, idx, start, end, mask) VALUES(?,?,'3000',1,1,1,'11111111b')",
            params![cpk, dpk],
        )
        .unwrap();
        let f1 = con.last_insert_rowid();
        con.execute("INSERT INTO val(func_pk, idx, hex, is_default) VALUES(?,0,'02',0)", [f1]).unwrap();

        let sheet = tmp.path().join("my_sheet.xml");
        fs::write(
            &sheet,
            r#"<FDL>
              <cafd id="17BE">
                <code description="Enable ringing">
                  <group id="3000">
                    <function start="0" end="0" mask="01" comment="INBAND_RINGING (default: nicht_aktiv)">aktiv</function>
                    <function start="1" end="1" mask="FF" comment="FesSportWorldMode1 (value: sport_plus)">02</function>
                  </group>
                </code>
              </cafd>
            </FDL>"#,
        )
        .unwrap();

        let (rows, stats) = cheat_import::collect(&con, &[sheet], &mut |_| {}).unwrap();
        assert_eq!(stats["my_sheet"], [2, 2, 2, 0]);
        assert!(rows.iter().any(|r| r.name == "INBAND_RINGING" && r.value_hex.is_empty()));
        assert!(rows.iter().any(|r| r.name == "FesSportWorldMode1" && r.value_hex.is_empty()));
        assert!(rows.iter().any(|r| r.start == 0 && r.value_hex == "00" && r.name == "nicht_aktiv"));
        assert!(rows.iter().any(|r| r.start == 0 && r.value_hex == "01" && r.name == "aktiv"));
        assert!(rows.iter().any(|r| r.start == 1 && r.value_hex == "02" && r.name == "sport_plus"));

        let out_tsv = tmp.path().join("names_cheats.tsv");
        write_names_cheats(&out_tsv, &rows).unwrap();
        let text = fs::read_to_string(&out_tsv).unwrap();
        assert!(text.contains("INBAND_RINGING"));
        assert!(text.contains("sport_plus"));
    }

    #[test]
    fn full_build_and_on_demand_export_byte_identical_crlf() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("names")).unwrap();
        fs::create_dir_all(root.join("data")).unwrap();
        fs::create_dir_all(root.join("definitions")).unwrap();

        fs::write(root.join("data/ecu_cafd.tsv"), "BDC_BODY3\t000017BE\n").unwrap();
        fs::write(root.join("data/fp_categories.tsv"), "7\tOptions\n").unwrap();
        fs::write(
            root.join("names/bdc.tsv"),
            "000017BE\t3000\t0\t0\t00001111b\t\tMY_FUNC\ttest src\n",
        )
        .unwrap();

        let caf_name = "cafd_000017BE_001_002_003.xml.gz";
        let xml = sample_cafd_xml();
        write_gz(&root.join("workspace/cafd_cache/G020").join(caf_name), &xml);
        write_gz(&root.join("workspace/runtime_cafd/G020").join(caf_name), &xml);

        let mut cfg = Config::default();
        cfg.series = "G020".into();
        cfg.context = "none".into();
        config::save(root, &cfg).unwrap();
        let paths = Paths::new(root, cfg);

        // Full build + export
        let args = BuildArgs::from_paths(&paths);
        build_full_db(&args, &mut |_| {}).unwrap();
        let mut exp_args = ExportArgs::from_paths(&paths);
        let full_out = root.join("full_out");
        exp_args.out_dir = full_out.clone();
        export_db(&paths, &exp_args, &mut |_| {}).unwrap();

        // On-demand build
        run_runtime_defs(root, &[], true, false, Some("G020"), None, &mut |_| {}).unwrap();

        let full_bytes = fs::read(full_out.join("CAFD_000017BE_001_002_003.xml")).unwrap();
        let od_bytes = fs::read(paths.generated.join("CAFD_000017BE_001_002_003.xml")).unwrap();
        assert_eq!(full_bytes, od_bytes, "on-demand XML must be byte-identical to full build");

        let full_str = String::from_utf8(full_bytes).unwrap();
        assert!(full_str.contains("\r\n"), "exported XML must use CRLF");
        assert!(full_str.contains(r#"schemaVersion="2""#));
        assert!(full_str.contains(r#"ecu="BDC_BODY3""#));
        assert!(full_str.contains("MY_FUNC (?)"));
        assert!(full_str.contains("TL_ID"));
        assert!(paths.generated.join("FP_G020.xml").exists());
    }

    // =========================================================================
    // 4. Ported from tests/test_on_demand_relabel.py + query tests
    // =========================================================================

    #[test]
    fn on_demand_series_and_refresh_stamp_lifecycle() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let mut cfg = Config::default();
        cfg.series = "G020".into();
        cfg.context = "none".into();
        config::save(root, &cfg).unwrap();
        fs::write(root.join("VERSION"), "v3.0.1\n").unwrap();
        fs::write(root.join("definitions.json"), r#"{"version": "2026.12.10.4", "files": {}}"#)
            .unwrap();

        let paths = Paths::new(root, cfg);
        assert_eq!(on_demand_series(&paths), Vec::<String>::new());
        assert!(!needs_refresh(&paths));

        // Apply names without DB or on-demand CAFDs -> "Nothing to apply names to yet..."
        let mut lines = Vec::new();
        pipeline::build(&paths, false, &mut |l| lines.push(l.to_string())).unwrap();
        assert!(lines.iter().any(|l| l.starts_with("Nothing to apply names to yet")));

        // Add empty folder, non-gz file, and real gz CAFDs in G001 and G020
        fs::create_dir_all(paths.workspace.join("runtime_cafd/F030")).unwrap();
        fs::create_dir_all(paths.workspace.join("runtime_cafd/F056")).unwrap();
        fs::write(paths.workspace.join("runtime_cafd/F056/notes.txt"), "hi").unwrap();
        let xml = sample_cafd_xml();
        write_gz(
            &paths.workspace.join("runtime_cafd/G001/cafd_000017BE_001_002_003.xml.gz"),
            &xml,
        );
        write_gz(
            &paths.workspace.join("runtime_cafd/G020/cafd_000017BE_001_002_003.xml.gz"),
            &xml,
        );
        assert_eq!(on_demand_series(&paths), vec!["G001", "G020"]);

        // Before stamp exists -> needs_refresh == true
        assert!(needs_refresh(&paths));
        pipeline::refresh(&paths, &mut |_| {}).unwrap();
        assert!(!needs_refresh(&paths));
        assert!(paths.workspace.join("definitions/G001/CAFD_000017BE_001_002_003.xml").exists());
        assert!(paths.workspace.join("definitions/G020/CAFD_000017BE_001_002_003.xml").exists());

        // Bump launcher version -> needs_refresh == true; the stamp alone isn't enough any more: every series'
        // definitions must be remade (definitions_by_series.json)
        fs::write(root.join("VERSION"), "v3.0.2\n").unwrap();
        assert!(needs_refresh(&paths));
        save_stamp(&paths).unwrap();
        assert!(needs_refresh(&paths));
        pipeline::refresh(&paths, &mut |_| {}).unwrap();
        assert!(!needs_refresh(&paths));

        // Bump definitions.json version -> needs_refresh == true
        fs::write(root.join("definitions.json"), r#"{"version": "2026.12.11.1", "files": {}}"#)
            .unwrap();
        assert!(needs_refresh(&paths));
    }

    /// Apply names relabels only the configured series' DB; each series' definitions are tracked on their own
    /// (found 2026-12-14: a G020 DB kept pre-realign names after a refresh that ran while G001 was configured), and
    /// definitions made before the series' FA->FP mapping existed are remade once it exists. Mirrors
    /// tests/test_on_demand_relabel.py PerSeriesRefresh.
    #[test]
    fn per_series_refresh_after_a_series_switch_and_a_new_fafp() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let mut cfg = Config::default();
        cfg.series = "G020".into();
        cfg.context = "none".into();
        config::save(root, &cfg).unwrap();
        fs::write(root.join("VERSION"), "v3.0.1\n").unwrap();
        fs::write(root.join("definitions.json"), r#"{"version": "2026.12.10.4", "files": {}}"#).unwrap();
        let p20 = Paths::new(root, cfg.clone());
        let mut cfg01 = cfg.clone();
        cfg01.series = "G001".into();
        let p01 = Paths::new(root, cfg01);

        // a G020 DB made with 2026.12.10.4, and CAFDs E-Sys labelled on demand under G001
        fs::create_dir_all(&p20.workspace).unwrap();
        fs::write(&p20.db, b"").unwrap();
        pipeline::record_series(&p20, "G020", "db").unwrap();
        write_gz(&p01.workspace.join("runtime_cafd/G001/cafd_000017BE_001_002_003.xml.gz"), &sample_cafd_xml());
        pipeline::refresh(&p01, &mut |_| {}).unwrap();
        assert!(!needs_refresh(&p01));
        assert!(!needs_refresh(&p20));

        // names update while G001 is configured: only G001's definitions can be remade
        fs::write(root.join("definitions.json"), r#"{"version": "2026.12.14.1", "files": {}}"#).unwrap();
        assert!(needs_refresh(&p01));
        pipeline::refresh(&p01, &mut |_| {}).unwrap();
        assert!(!needs_refresh(&p01));
        // back on G020: its DB still has the old names
        assert!(needs_refresh(&p20));
        assert_eq!(pipeline::stale_series(&p20), vec![("G020".to_string(), "db")]);
        // released launchers keep reading their stamp
        let raw = fs::read_to_string(p20.workspace.join(STAMP)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 2);

        // the G001 FA->FP mapping appears: FP_G001.xml (made without it) and the on-demand definitions are remade
        let fp = p01.workspace.join("definitions/G001/FP_G001.xml");
        assert!(fp.exists());
        fs::create_dir_all(p01.workspace.join("cafd_cache")).unwrap();
        fs::write(
            pipeline::fafp_path(&p01, "G001"),
            r#"<?xml version="1.0" encoding="utf-8"?><fa2fp><fa2fpMapping><faElement code="5AC" selector="W"/><fpElement categoryVal="7" criteriaVal="4711"/></fa2fpMapping></fa2fp>"#,
        )
        .unwrap();
        assert!(needs_refresh(&p01));
        let before = fs::metadata(&fp).unwrap().len();
        pipeline::refresh(&p01, &mut |_| {}).unwrap();
        assert!(!needs_refresh(&p01));
        assert!(fs::metadata(&fp).unwrap().len() > before, "FP_G001.xml remade with the mapping's option codes");
        assert!(pipeline::load_series_stamp(&p01)["G001"].on_demand.as_ref().unwrap().fafp);

        // an unreadable series stamp means one more refresh
        fs::write(p01.workspace.join(pipeline::SERIES_STAMP), "not json").unwrap();
        assert!(needs_refresh(&p01));
        pipeline::refresh(&p01, &mut |_| {}).unwrap();
        assert!(!needs_refresh(&p01));
    }

    /// Build definitions keeps what decrypt.js decrypted when only some files failed (exit 3); other failures stop.
    /// Mirrors tests/test_decrypt_exit.py.
    #[test]
    fn decrypt_exit_codes() {
        let log = Path::new("decrypt.log");
        assert!(pipeline::decrypt_outcome(0, log).unwrap().is_none());
        let note = pipeline::decrypt_outcome(crate::esys::DECRYPT_SOME_FAILED, log).unwrap().unwrap();
        assert!(note.starts_with("Some CAFD files could not be decrypted"));
        assert!(pipeline::decrypt_outcome(1, log).is_err());
        assert!(pipeline::decrypt_outcome(102, log).is_err());
    }

    #[test]
    fn query_ncd_read_predict_and_compare() {
        let tmp = TempDir::new().unwrap();
        // Build a synthetic S-record NCD file (S0 header + S2 data for group 3000)
        let ncd_path = tmp.path().join("CAFD_000017BE_001_002_003.ncd");
        let s0 = crate::bimmercode::srecord('0', &[0x00, 0x00], &[0x00, 0x00, 0x17, 0xBE, 1, 2, 3]);
        let s2 = crate::bimmercode::srecord('2', &[0x30, 0x00, 0x00], &[0x05, 0xAA]);
        fs::write(&ncd_path, format!("{s0}\n{s2}\n")).unwrap();

        let (cid, ver, groups) = read_ncd(&ncd_path).unwrap();
        assert_eq!(cid.as_deref(), Some("000017BE"));
        assert_eq!(ver.as_deref(), Some("001_002_003"));
        assert_eq!(groups["3000"], vec![0x05, 0xAA]);
        assert_eq!(extract(Some(&groups["3000"]), 0, 0, "00001111b").as_deref(), Some("05"));

        // Build in-memory DB from sample CAFD and run predict / cmd_diff_ncd / svt_compare
        let gz = tmp.path().join("cafd_000017BE_001_002_003.xml.gz");
        write_gz(&gz, &sample_cafd_xml());
        let mut con = Connection::open_in_memory().unwrap();
        con.execute_batch(SCHEMA).unwrap();
        let files = cache_files(tmp.path());
        ingest(&mut con, &files, "G020", false, &mut |_| {}).unwrap();
        con.execute_batch(INDEXES).unwrap();
        relabel(&mut con, &HashMap::new(), "G020", None, Some(tmp.path()), None, &mut |_| {})
            .unwrap();

        let fp_a_path = tmp.path().join("fp_a.xml");
        let fp_b_path = tmp.path().join("fp_b.xml");
        fs::write(&fp_a_path, r#"<fp><cat val="7"><crit val="4711"/></cat></fp>"#).unwrap();
        fs::write(&fp_b_path, r#"<fp><cat val="7"></cat></fp>"#).unwrap();

        let mut diff_lines = Vec::new();
        cmd_diff_ncd(
            &con,
            &ncd_path,
            Some(&fp_a_path),
            None,
            None,
            None,
            &mut |l| diff_lines.push(l.to_string()),
        )
        .unwrap();
        assert!(diff_lines.iter().any(|l| l.contains("2/3") || l.contains("match FA coding")));

        let mut cmp_lines = Vec::new();
        let diffs = svt_compare(
            &con,
            &fp_a_path,
            &fp_b_path,
            None,
            None,
            None,
            Some("000017BE"),
            &mut |l| cmp_lines.push(l.to_string()),
        )
        .unwrap();
        assert_eq!(diffs, 1);
    }

    #[test]
    fn export_one_fp_star_prefix_and_unicode_value_label_trim() {
        // Verify exact 60-char Unicode truncation with ellipsis
        let long_rule = "A".repeat(65);
        let lbl = value_label(0, false, Some(&long_rule), "G020");
        assert_eq!(lbl, format!("wert_01 [{}…]", "A".repeat(59)));
        assert_eq!(value_label(1, true, Some("always"), "G020"), "wert_02 [default]");
        assert_eq!(value_label(2, false, Some("fixed"), "G020"), "wert_03 [fixed]");
        assert_eq!(value_label(3, false, None, "here"), "wert_04 [n/a here]");

        let tmp = TempDir::new().unwrap();
        let gz = tmp.path().join("cafd_000017BE_001_002_003.xml.gz");
        write_gz(&gz, &sample_cafd_xml());
        let mut con = Connection::open_in_memory().unwrap();
        con.execute_batch(SCHEMA).unwrap();
        let files = cache_files(tmp.path());
        ingest(&mut con, &files, "G020", false, &mut |_| {}).unwrap();
        con.execute_batch(INDEXES).unwrap();
        relabel(&mut con, &HashMap::new(), "G020", None, Some(tmp.path()), None, &mut |_| {})
            .unwrap();

        let fp_match = HashMap::from([(7i64, HashSet::from([4711i64]))]);
        let out_a = tmp.path().join("out_a");
        fs::create_dir_all(&out_a).unwrap();
        export_one(&con, 1, "000017BE", "001_002_003", Some("BDC"), &out_a, Some(&fp_match))
            .unwrap();
        let xml_a = fs::read_to_string(out_a.join("CAFD_000017BE_001_002_003.xml")).unwrap();
        assert!(xml_a.contains(r#"code="05" label="* wert_02 [#4711]""#));
        assert!(xml_a.contains(r#"comment="driven by #4711""#));

        // When rule does not match, default value gets '* '
        let fp_empty = HashMap::new();
        let out_b = tmp.path().join("out_b");
        fs::create_dir_all(&out_b).unwrap();
        export_one(&con, 1, "000017BE", "001_002_003", Some("BDC"), &out_b, Some(&fp_empty))
            .unwrap();
        let xml_b = fs::read_to_string(out_b.join("CAFD_000017BE_001_002_003.xml")).unwrap();
        assert!(xml_b.contains(r#"code="0102" label="* wert_01 [default]""#));
    }

    #[test]
    fn apply_names_with_db_and_multiple_on_demand_series() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("names")).unwrap();
        fs::create_dir_all(root.join("data")).unwrap();
        fs::create_dir_all(root.join("definitions")).unwrap();
        let xml = sample_cafd_xml();
        let fname = "cafd_000017BE_001_002_003.xml.gz";
        write_gz(&root.join("workspace/cafd_cache/G020").join(fname), &xml);
        write_gz(&root.join("workspace/runtime_cafd/G001").join(fname), &xml);
        write_gz(&root.join("workspace/runtime_cafd/G020").join(fname), &xml);

        let mut cfg = Config::default();
        cfg.series = "G020".into();
        cfg.context = "none".into();
        config::save(root, &cfg).unwrap();
        let paths = Paths::new(root, cfg);

        // Initial DB build
        build_full_db(&BuildArgs::from_paths(&paths), &mut |_| {}).unwrap();
        // Now add a new community name and run pipeline::build(full=false)
        fs::write(
            root.join("names/new.tsv"),
            "000017BE\t3000\t0\t0\t00001111b\t\tUPDATED_NAME\tsrc\n",
        )
        .unwrap();

        let mut logs = Vec::new();
        pipeline::build(&paths, false, &mut |l| logs.push(l.to_string())).unwrap();
        assert!(logs.iter().any(|l| l.contains("== Applying names")));
        assert!(logs.iter().any(|l| l.contains("== Exporting E-Sys definitions")));
        assert!(logs.iter().any(|l| l.contains("Relabelling the G001 CAFDs")));
        assert!(logs.iter().any(|l| l.contains("Relabelling the G020 CAFDs")));
        assert!(paths.workspace.join(STAMP).exists());

        let g001_xml = fs::read_to_string(
            paths.workspace.join("definitions/G001/CAFD_000017BE_001_002_003.xml"),
        )
        .unwrap();
        assert!(g001_xml.contains("UPDATED_NAME (?)"));
    }

    #[test]
    fn real_repo_data_and_names_load_cleanly() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest_dir.parent().and_then(|p| p.parent()).unwrap();
        if !repo_root.join("names").is_dir() || !repo_root.join("data").is_dir() {
            return;
        }
        let mut cfg = Config::default();
        cfg.series = "G020".into();
        let paths = Paths::new(repo_root, cfg);
        let args = BuildArgs::from_paths(&paths);

        let crits = load_crits(&args, &mut |_| {}).unwrap();
        assert!(!crits.is_empty(), "expected shipped FP criteria tables to load");
        assert!(crits.values().all(|c| c.cat < 128));

        let ov = load_all_names(&args);
        assert!(!ov.is_empty(), "expected shipped names and definitions to load");

        if let Some(ctx_path) = args.context.as_deref().filter(|p| p.exists()) {
            let fp = load_fp(ctx_path).unwrap();
            assert!(!fp.is_empty(), "expected reference vehicle FP XML to parse");
        }
    }
}
