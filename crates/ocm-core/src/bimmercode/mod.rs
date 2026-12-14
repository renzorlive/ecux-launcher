//! BimmerCode backup reader, byte-exact in-place patcher, and timeline/NCD importer.
//!
//! Supports both iOS `.cod` (NSKeyedArchiver binary plist) and Android `.dat` (Java
//! `ObjectInputStream`) backups, including multi-CAFD ECUs.

pub mod bc_android;
pub mod bc_tool;
pub mod bplist_patch;
pub mod cod_import;

use anyhow::{bail, Context, Result};

pub use bc_android::{is_dat, is_dat_path, open_dat, parse as parse_java_stream, write_dat, Dat};
pub use bc_tool::{
    all_backups, backup_files, cached_versions, check_originals, compute_stamp, decode_one,
    defs_status, diag_txt, diff_backups, ecu_name, ensure_defs, ensure_workspace, find_backup,
    find_func, funcs_overlap, functions, functions_with_missing, import_from_source, is_out,
    is_protected_func, label_for, list_backups, needed_versions, newest_mtime, open_backup,
    open_db_ro, parse_edits_tsv, pasted_hex, resolve_value, values, verify_written_backup,
    write_new, Backup, BackupSummary, BcPaths, BcStamp, ChangeRecord, DefsStatus, DiffEntry,
    FuncRow, Platform, ValRow, WriteResult,
};
pub use bplist_patch::{bplist_data_locations, Cod};
pub use cod_import::{
    apply_sheet, build_timeline, decode_user_functions, short_hex, srecord, write_ncd, write_sheet,
    DecodedFunc, SheetRow, TimelineChange, TimelineGroup, TimelineReport, TimelineStep, SHEET_COLS,
};

/// Parse a binary bitmask like `"00001111b"` (case-insensitive) into a `u8`.
pub(crate) fn parse_bin_mask(mask: &str) -> Option<u8> {
    let m = mask.trim();
    let bits = m.strip_suffix('b').or_else(|| m.strip_suffix('B'))?;
    if bits.is_empty() || !bits.bytes().all(|b| b == b'0' || b == b'1') {
        return None;
    }
    let val = u32::from_str_radix(bits, 2).ok()?;
    u8::try_from(val).ok()
}

/// Extract a parameter value as uppercase hex from `buf` at `[start..=end]` with bitmask `mask`.
///
/// Exact match to `defdb.extract`:
/// - If `start > end` or `end >= buf.len()`, returns `None`.
/// - If `start == end` and `mask` matches `^[01]+b$` (case-insensitive) and parsed `mi != 0xFF`:
///   shifts `(buf[start] & mi)` right by `mi.trailing_zeros()` and returns 2-digit uppercase hex.
/// - Otherwise returns uppercase hex of `&buf[start..=end]`.
pub fn extract(buf: &[u8], start: usize, end: usize, mask: &str) -> Option<String> {
    if start > end || end >= buf.len() {
        return None;
    }
    if start == end {
        if let Some(mi) = parse_bin_mask(mask) {
            if mi != 0xFF {
                if mi == 0 {
                    return Some("00".to_string());
                }
                let shift = mi.trailing_zeros();
                return Some(format!("{:02X}", (buf[start] & mi) >> shift));
            }
        }
    }
    Some(hex::encode_upper(&buf[start..=end]))
}

/// Write uppercase/lowercase hex `hex_val` into `buf` at `[start..=end]` with bitmask `mask`.
///
/// Exact inverse of [`extract`]:
/// - For masked single-byte fields (`start == end`, binary mask `mi != 0xFF`): refuses values
///   whose bits don't fit inside `mi`, preserves all unmasked bits in `buf[start]`.
/// - For multi-byte or `0xFF` fields: refuses any value whose decoded byte length is not
///   strictly equal to `end - start + 1` (never pads!).
pub fn insert(buf: &mut [u8], start: usize, end: usize, mask: &str, hex_val: &str) -> Result<()> {
    if start > end || end >= buf.len() {
        bail!(
            "byte range {start}..={end} out of bounds for buffer of length {}",
            buf.len()
        );
    }
    let hx = hex_val.trim();
    if start == end {
        if let Some(mi) = parse_bin_mask(mask) {
            if mi != 0xFF {
                if mi == 0 {
                    bail!("cannot write into zero mask {mask}");
                }
                let digits = hx
                    .strip_prefix("0x")
                    .or_else(|| hx.strip_prefix("0X"))
                    .unwrap_or(hx);
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                    bail!("invalid hex value {hex_val:?}");
                }
                let v = u64::from_str_radix(digits, 16)
                    .with_context(|| format!("invalid hex value {hex_val:?}"))?;
                let shift = mi.trailing_zeros();
                let fits = match v.checked_shl(shift) {
                    Some(s) => s <= 0xFF && (s & !(mi as u64)) == 0,
                    None => false,
                };
                if !fits {
                    bail!("value {hex_val} does not fit mask {mask}");
                }
                let shifted = (v << shift) as u8;
                buf[start] = (buf[start] & !mi) | (shifted & mi);
                return Ok(());
            }
        }
    }

    let data = hex::decode(hx).with_context(|| format!("invalid hex value {hex_val:?}"))?;
    let expected = end - start + 1;
    if data.len() != expected {
        bail!("value needs {expected} bytes, got {}", data.len());
    }
    buf[start..=end].copy_from_slice(&data);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use plist::{Dictionary, Integer, Uid, Value};
    use rusqlite::Connection;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    const TEST_VIN: &str = "WBATEST0000000001";

    // ------------------------------------------------------------------ synthetic Android .dat builder
    struct JavaWriter {
        b: Vec<u8>,
    }

    impl JavaWriter {
        fn new() -> Self {
            Self {
                b: b"\xac\xed\x00\x05".to_vec(),
            }
        }
        fn u8(&mut self, v: u8) {
            self.b.push(v);
        }
        fn u16(&mut self, v: u16) {
            self.b.extend_from_slice(&v.to_be_bytes());
        }
        fn i32(&mut self, v: i32) {
            self.b.extend_from_slice(&v.to_be_bytes());
        }
        fn i64(&mut self, v: i64) {
            self.b.extend_from_slice(&v.to_be_bytes());
        }
        fn utf(&mut self, s: &str) {
            let e = s.as_bytes();
            self.u16(e.len() as u16);
            self.b.extend_from_slice(e);
        }
        fn string(&mut self, s: &str) {
            self.u8(0x74);
            self.utf(s);
        }
        fn classdesc(
            &mut self,
            name: &str,
            uid: i64,
            flags: u8,
            fields: &[(char, &str, Option<&str>)],
            sup: Option<&dyn Fn(&mut Self)>,
        ) {
            self.u8(0x72);
            self.utf(name);
            self.i64(uid);
            self.u8(flags);
            self.u16(fields.len() as u16);
            for &(tc, fname, sig) in fields {
                self.u8(tc as u8);
                self.utf(fname);
                if tc == 'L' || tc == '[' {
                    self.string(sig.expect("signature required for L/["));
                }
            }
            self.u8(0x78); // TC_ENDBLOCKDATA
            match sup {
                Some(f) => f(self),
                None => self.u8(0x70),
            }
        }
        fn integer(&mut self, v: i32) {
            self.u8(0x73);
            let sup = |w: &mut Self| {
                w.classdesc("java.lang.Number", -8742448824652078965, 0x02, &[], None);
            };
            self.classdesc(
                "java.lang.Integer",
                1360826667806852920,
                0x02,
                &[('I', "value", None)],
                Some(&sup),
            );
            self.i32(v);
        }
        fn bytes_(&mut self, data: &[u8]) {
            self.u8(0x75);
            self.classdesc("[B", -5984413125824719648, 0x02, &[], None);
            self.i32(data.len() as i32);
            self.b.extend_from_slice(data);
        }
        fn arraylist(&mut self, items: &[&dyn Fn(&mut Self)]) {
            self.u8(0x73);
            self.classdesc(
                "java.util.ArrayList",
                8683452581122892189,
                0x03,
                &[('I', "size", None)],
                None,
            );
            self.i32(items.len() as i32);
            self.u8(0x77);
            self.u8(4);
            self.i32(items.len() as i32);
            for w in items {
                w(self);
            }
            self.u8(0x78);
        }
        fn date(&mut self, ms: i64) {
            self.u8(0x73);
            self.classdesc("java.util.Date", 7523967970034938905, 0x03, &[], None);
            self.u8(0x77);
            self.u8(8);
            self.i64(ms);
            self.u8(0x78);
        }
    }

    fn default_blocks() -> BTreeMap<u32, Vec<u8>> {
        let mut m = BTreeMap::new();
        m.insert(0x3000, vec![0x00, 0x11, 0x22, 0x33]);
        m.insert(0x3001, vec![0x44, 0x55]);
        m.insert(0x3002, (0x80u8..0x80u8 + 32).collect());
        m
    }

    fn write_synthetic_dat(
        path: &Path,
        ecu: &str,
        cafds: &[(&str, i32, i32, i32)],
        blocks: &BTreeMap<u32, Vec<u8>>,
        ms: i64,
        field_names: [&str; 5],
    ) -> PathBuf {
        let mut j = JavaWriter::new();
        j.u8(0x73);
        j.classdesc(
            "de.appomotive.bimmercode.k.b",
            0x6eaa2c273a250040,
            0x02,
            &[
                ('L', field_names[0], Some("Ljava/lang/String;")),
                ('L', field_names[1], Some("Ljava/lang/String;")),
                ('L', field_names[2], Some("Ljava/util/ArrayList;")),
                ('L', field_names[3], Some("Lde/appomotive/bimmercode/k/a;")),
                ('L', field_names[4], Some("Ljava/util/Date;")),
            ],
            None,
        );
        j.string(TEST_VIN);
        j.string(ecu);

        let cafd_closures: Vec<Box<dyn Fn(&mut JavaWriter)>> = cafds
            .iter()
            .map(|&(cid, m, s, p)| {
                let id_val = u32::from_str_radix(cid, 16).unwrap() as i32;
                let f: Box<dyn Fn(&mut JavaWriter)> = Box::new(move |w: &mut JavaWriter| {
                    w.u8(0x73);
                    w.classdesc(
                        "de.appomotive.bimmercode.k.v",
                        0x12,
                        0x02,
                        &[
                            ('I', "a", None),
                            ('I', "b", None),
                            ('I', "c", None),
                            ('I', "d", None),
                        ],
                        None,
                    );
                    w.i32(id_val);
                    w.i32(m);
                    w.i32(s);
                    w.i32(p);
                });
                f
            })
            .collect();
        let cafd_refs: Vec<&dyn Fn(&mut JavaWriter)> =
            cafd_closures.iter().map(|b| b.as_ref()).collect();
        j.arraylist(&cafd_refs);

        j.u8(0x73);
        j.classdesc(
            "de.appomotive.bimmercode.k.a",
            0x13,
            0x02,
            &[('L', "b", Some("Ljava/util/ArrayList;"))],
            None,
        );

        let blk_closures: Vec<Box<dyn Fn(&mut JavaWriter)>> = blocks
            .iter()
            .map(|(&addr, data)| {
                let data = data.clone();
                let f: Box<dyn Fn(&mut JavaWriter)> = Box::new(move |w: &mut JavaWriter| {
                    w.u8(0x73);
                    w.classdesc(
                        "de.appomotive.bimmercode.k.j",
                        0x14,
                        0x02,
                        &[
                            ('L', "a", Some("Ljava/lang/Integer;")),
                            ('[', "b", Some("[B")),
                        ],
                        None,
                    );
                    w.integer(addr as i32);
                    w.bytes_(&data);
                });
                f
            })
            .collect();
        let blk_refs: Vec<&dyn Fn(&mut JavaWriter)> =
            blk_closures.iter().map(|b| b.as_ref()).collect();
        j.arraylist(&blk_refs);

        j.date(ms);
        fs::write(path, &j.b).unwrap();
        path.to_path_buf()
    }

    // ------------------------------------------------------------------ synthetic iOS .cod builder
    fn write_synthetic_cod(
        path: &Path,
        ecu: &str,
        diag: u32,
        cafds: &[(&str, u32, u32, u32)],
        blocks: &BTreeMap<u32, Vec<u8>>,
    ) -> PathBuf {
        let mut objs: Vec<Value> = vec![Value::String("$null".into())];
        let mut add = |v: Value| -> Value {
            objs.push(v);
            Value::Uid(Uid::new((objs.len() - 1) as u64))
        };

        let primary = cafds[0];
        let ident = format!(
            "{}{:02X}{:02X}{:02X}",
            primary.0, primary.1, primary.2, primary.3
        );

        let mut blk_refs = Vec::new();
        for (&addr, data) in blocks {
            let data_uid = add(Value::Data(data.clone()));
            let mut d = Dictionary::new();
            d.insert("blockAddress".into(), Value::Integer(Integer::from(addr as u64)));
            d.insert("data".into(), data_uid);
            blk_refs.push(add(Value::Dictionary(d)));
        }
        let mut blk_holder = Dictionary::new();
        blk_holder.insert("NS.objects".into(), Value::Array(blk_refs));
        let blk_uid = add(Value::Dictionary(blk_holder));

        let ident_uid = add(Value::String(ident));
        let mut cd = Dictionary::new();
        cd.insert("CAFDIdentifier".into(), ident_uid);
        cd.insert("mutableCodingDataBlocks".into(), blk_uid);
        let cd_uid = add(Value::Dictionary(cd));

        let cafd_node_uid = if cafds.len() == 1 {
            let mut one = Dictionary::new();
            one.insert(
                "identifier".into(),
                Value::Integer(Integer::from(u32::from_str_radix(primary.0, 16).unwrap() as u64)),
            );
            one.insert("mainVersion".into(), Value::Integer(Integer::from(primary.1 as u64)));
            one.insert("subVersion".into(), Value::Integer(Integer::from(primary.2 as u64)));
            one.insert("patchVersion".into(), Value::Integer(Integer::from(primary.3 as u64)));
            add(Value::Dictionary(one))
        } else {
            let mut arr_uids = Vec::new();
            for &(cid, m, s, p) in cafds {
                let mut one = Dictionary::new();
                one.insert(
                    "identifier".into(),
                    Value::Integer(Integer::from(u32::from_str_radix(cid, 16).unwrap() as u64)),
                );
                one.insert("mainVersion".into(), Value::Integer(Integer::from(m as u64)));
                one.insert("subVersion".into(), Value::Integer(Integer::from(s as u64)));
                one.insert("patchVersion".into(), Value::Integer(Integer::from(p as u64)));
                arr_uids.push(add(Value::Dictionary(one)));
            }
            let mut arr_dict = Dictionary::new();
            arr_dict.insert("NS.objects".into(), Value::Array(arr_uids));
            add(Value::Dictionary(arr_dict))
        };

        let mut ids = Dictionary::new();
        ids.insert("CAFD".into(), cafd_node_uid);
        let ids_uid = add(Value::Dictionary(ids));

        let ecu_str_uid = add(Value::String(ecu.into()));
        let mut ecu_o = Dictionary::new();
        ecu_o.insert("identifier".into(), ecu_str_uid);
        ecu_o.insert("address".into(), Value::Integer(Integer::from(diag as u64)));
        ecu_o.insert("identifiers".into(), ids_uid);
        let ecu_uid = add(Value::Dictionary(ecu_o));

        let vin_uid = add(Value::String(TEST_VIN.into()));
        let mut root = Dictionary::new();
        root.insert("VIN".into(), vin_uid);
        root.insert("codingECU".into(), ecu_uid);
        root.insert("codingData".into(), cd_uid);
        let root_uid = add(Value::Dictionary(root));

        let mut top = Dictionary::new();
        top.insert("root".into(), root_uid);

        let mut pl = Dictionary::new();
        pl.insert("$archiver".into(), Value::String("NSKeyedArchiver".into()));
        pl.insert("$version".into(), Value::Integer(Integer::from(100000u64)));
        pl.insert("$top".into(), Value::Dictionary(top));
        pl.insert("$objects".into(), Value::Array(objs));

        let mut buf = Vec::new();
        plist::to_writer_binary(&mut buf, &Value::Dictionary(pl)).unwrap();
        fs::write(path, buf).unwrap();
        path.to_path_buf()
    }

    // ------------------------------------------------------------------ synthetic SQLite DB builder
    fn build_test_db(path: &Path) {
        let con = Connection::open(path).unwrap();
        con.execute_batch(
            "CREATE TABLE cafd(pk INTEGER PRIMARY KEY, cafd_id TEXT NOT NULL, main INT, sub INT, patch INT, version TEXT, series TEXT, ecu TEXT, src TEXT, UNIQUE(cafd_id, version));
             CREATE TABLE datagroup(pk INTEGER PRIMARY KEY, cafd_pk INT NOT NULL, address TEXT, dg_class TEXT, units TEXT, active_rule INT, name TEXT, name_source TEXT);
             CREATE TABLE func(pk INTEGER PRIMARY KEY, cafd_pk INT NOT NULL, dg_pk INT NOT NULL, address TEXT, idx INT, start INT, end INT, size TEXT, mask TEXT, mask_hex TEXT, name TEXT, name_source TEXT, hint TEXT, comment TEXT, default_hex TEXT);
             CREATE TABLE val(pk INTEGER PRIMARY KEY, func_pk INT NOT NULL, idx INT, hex TEXT, is_default INT, rule_id INT, label TEXT, label_source TEXT, used INT);

             INSERT INTO cafd VALUES (1, '00001EF6', 6, 64, 13, '006_064_013', 'G020', 'HU_MGU', 'test');
             INSERT INTO cafd VALUES (2, '00001B29', 10, 0, 21, '010_000_021', 'G020', 'HU_MGU', 'test');

             INSERT INTO datagroup VALUES (1, 1, '3000', 'USER', '04', NULL, 'HMI_SPEECH', 'test');
             INSERT INTO datagroup VALUES (2, 1, '3002', 'SYSTEM', '20', NULL, 'SIGNATURE', 'test');
             INSERT INTO datagroup VALUES (3, 2, '3001', 'USER', '02', NULL, 'AUDIO_EXT', 'test');

             INSERT INTO func VALUES (1, 1, 1, '3000', 0, 0, 0, '1', '11111111b', 'FF', 'OptByte', 'test', '', 'Test byte option', '00');
             INSERT INTO func VALUES (2, 1, 1, '3000', 1, 1, 1, '1', '00000001b', '01', 'OptBit0', 'test', '', 'Bit 0 flag', '00');
             INSERT INTO func VALUES (3, 1, 1, '3000', 2, 1, 1, '1', '00001100b', '0C', 'OptBits23', 'test', '', 'Bits 2..3', '00');
             INSERT INTO func VALUES (4, 1, 1, '3000', 3, 2, 3, '2', '11111111b', 'FF', 'OptMulti', 'test', '', 'Two byte field', '2233');
             INSERT INTO func VALUES (5, 1, 2, '3002', 0, 0, 31, '32', '11111111b', 'FF', 'SIGNATURE', 'test', '', '', '');
             INSERT INTO func VALUES (6, 2, 3, '3001', 0, 0, 1, '2', '11111111b', 'FF', 'ExtWord', 'test', '', 'Second CAFD param', '4455');

             INSERT INTO val VALUES (1, 1, 0, '00', 1, NULL, 'nicht_aktiv', 'test', 1);
             INSERT INTO val VALUES (2, 1, 1, '01', 0, NULL, 'aktiv', 'test', 1);
             INSERT INTO val VALUES (3, 2, 0, '00', 1, NULL, 'nicht_aktiv', 'test', 1);
             INSERT INTO val VALUES (4, 2, 1, '01', 0, NULL, 'aktiv', 'test', 1);
             INSERT INTO val VALUES (5, 3, 0, '00', 1, NULL, 'mode_0', 'test', 1);
             INSERT INTO val VALUES (6, 3, 1, '01', 0, NULL, 'mode_1', 'test', 1);
             INSERT INTO val VALUES (7, 3, 2, '02', 0, NULL, 'mode_2', 'test', 1);
             INSERT INTO val VALUES (8, 3, 3, '03', 0, NULL, 'mode_3', 'test', 1);
             INSERT INTO val VALUES (9, 4, 0, '2233', 1, NULL, 'default_word', 'test', 1);
             INSERT INTO val VALUES (10, 4, 1, 'AABB', 0, NULL, 'custom_word', 'test', 1);
             INSERT INTO val VALUES (11, 6, 0, '4455', 1, NULL, 'ext_default', 'test', 1);
             INSERT INTO val VALUES (12, 6, 1, '99AA', 0, NULL, 'ext_changed', 'test', 1);",
        )
        .unwrap();
    }

    // ------------------------------------------------------------------ 1. extract & insert tests
    #[test]
    fn test_extract_and_insert_masked_and_multibyte() {
        let mut buf = vec![0x00u8, 0b1010_1101, 0x22, 0x33];

        // Full single byte (0xFF mask)
        assert_eq!(extract(&buf, 0, 0, "11111111b"), Some("00".into()));
        insert(&mut buf, 0, 0, "11111111b", "AB").unwrap();
        assert_eq!(extract(&buf, 0, 0, "11111111b"), Some("AB".into()));
        assert_eq!(buf[0], 0xAB);

        // Masked bit 0
        assert_eq!(extract(&buf, 1, 1, "00000001b"), Some("01".into()));
        insert(&mut buf, 1, 1, "00000001b", "00").unwrap();
        assert_eq!(buf[1], 0b1010_1100);
        assert_eq!(extract(&buf, 1, 1, "00000001b"), Some("00".into()));

        // Masked middle bits 2..3 (mask 00001100b, shift=2) -> currently 0b11 = 0x03
        assert_eq!(extract(&buf, 1, 1, "00001100b"), Some("03".into()));
        insert(&mut buf, 1, 1, "00001100b", "02").unwrap();
        assert_eq!(buf[1], 0b1010_1000); // other bits untouched!
        assert_eq!(extract(&buf, 1, 1, "00001100b"), Some("02".into()));

        // Masked high bits 6..7 (case-insensitive 'B')
        assert_eq!(extract(&buf, 1, 1, "11000000B"), Some("02".into()));
        insert(&mut buf, 1, 1, "11000000B", "03").unwrap();
        assert_eq!(buf[1], 0b1110_1000);
        // Overflow refused (0x04 doesn't fit 2-bit mask)
        assert!(insert(&mut buf, 1, 1, "11000000b", "04").is_err());
        assert!(insert(&mut buf, 1, 1, "00001100b", "04").is_err());
        assert!(insert(&mut buf, 1, 1, "00001100b", "40").is_err()); // shifted > 0xFF must be refused!

        // Multi-byte field
        assert_eq!(extract(&buf, 2, 3, "11111111b"), Some("2233".into()));
        insert(&mut buf, 2, 3, "11111111b", "DEAF").unwrap();
        assert_eq!(extract(&buf, 2, 3, "11111111b"), Some("DEAF".into()));
        // Never pads short or wrong-length multi-byte or 0xFF single-byte values
        assert!(insert(&mut buf, 2, 3, "11111111b", "DE").is_err());
        assert!(insert(&mut buf, 2, 3, "11111111b", "DEAF00").is_err());
        assert!(insert(&mut buf, 0, 0, "11111111b", "1").is_err());

        // Out of bounds
        assert_eq!(extract(&buf, 0, 4, "11111111b"), None);
        assert!(insert(&mut buf, 0, 4, "11111111b", "00").is_err());
    }

    // ------------------------------------------------------------------ 2. Read Android & iOS backups
    #[test]
    fn test_read_android_fields_and_multi_cafd() {
        let tmp = TempDir::new().unwrap();
        let p = write_synthetic_dat(
            &tmp.path().join("a.dat"),
            "0F2330",
            &[("00001EF6", 6, 64, 13), ("00001B29", 10, 0, 21)],
            &default_blocks(),
            1786000000000,
            ["b", "c", "d", "e", "f"],
        );
        let d = Dat::open(&p).unwrap();
        assert_eq!(Dat::PLATFORM, "Android");
        assert_eq!(d.vin, TEST_VIN);
        assert_eq!(d.ecu_id, "0F2330");
        assert_eq!(d.diag, None);
        assert_eq!(
            d.cafds,
            vec![
                ("00001EF6".into(), "006_064_013".into()),
                ("00001B29".into(), "010_000_021".into()),
            ]
        );
        assert_eq!((d.cafd.as_str(), d.ver.as_str()), ("00001EF6", "006_064_013"));
        let blks = d.blocks();
        assert_eq!(
            blks.keys().cloned().collect::<Vec<_>>(),
            vec!["3000", "3001", "3002"]
        );
        assert_eq!(blks["3001"], vec![0x44, 0x55]);
        assert_eq!(d.ts, 1786000000);
    }

    #[test]
    fn test_android_obfuscated_field_names_dont_matter() {
        let tmp = TempDir::new().unwrap();
        let p = write_synthetic_dat(
            &tmp.path().join("a.dat"),
            "0F2330",
            &[("00001EF6", 6, 64, 13)],
            &default_blocks(),
            1786000000000,
            ["v", "w", "x", "y", "z"],
        );
        let d = Dat::open(&p).unwrap();
        assert_eq!((d.vin.as_str(), d.ecu_id.as_str(), d.cafd.as_str()), (TEST_VIN, "0F2330", "00001EF6"));
    }

    #[test]
    fn test_android_rejects_other_files() {
        let tmp = TempDir::new().unwrap();
        let p = tmp.path().join("x.dat");
        fs::write(&p, b"not a backup").unwrap();
        assert!(!is_dat(b"not a backup"));
        assert!(Dat::open(&p).is_err());
    }

    #[test]
    fn test_read_ios_fields_and_multi_cafd() {
        let tmp = TempDir::new().unwrap();
        let p = write_synthetic_cod(
            &tmp.path().join(format!("0F2330-{TEST_VIN}-1786000000.cod")),
            "0F2330",
            0x63,
            &[("00001EF6", 6, 64, 13), ("00001B29", 10, 0, 21)],
            &default_blocks(),
        );
        let c = Cod::open(&p).unwrap();
        assert_eq!(Cod::PLATFORM, "iOS");
        assert_eq!(c.vin, TEST_VIN);
        assert_eq!(c.ecu_id, "0F2330");
        assert_eq!(c.diag, 0x63);
        assert_eq!(c.cafd, "00001EF6");
        assert_eq!(c.ver, "006_064_013");
        assert_eq!(c.ts, 1786000000);
        assert_eq!(
            c.cafds,
            vec![
                ("00001EF6".into(), "006_064_013".into()),
                ("00001B29".into(), "010_000_021".into()),
            ]
        );
        assert_eq!(
            c.blocks().keys().cloned().collect::<Vec<_>>(),
            vec!["3000", "3001", "3002"]
        );
    }

    #[test]
    fn test_open_backup_and_listing() {
        let tmp = TempDir::new().unwrap();
        let paths = BcPaths::new(tmp.path());
        ensure_workspace(&paths).unwrap();

        let dat = write_synthetic_dat(
            &paths.orig.join(format!("{TEST_VIN}_0F2330.dat")),
            "0F2330",
            &[("00001EF6", 6, 64, 13)],
            &default_blocks(),
            1786000000000,
            ["b", "c", "d", "e", "f"],
        );
        let cod = write_synthetic_cod(
            &paths.orig.join(format!("0F2330-{TEST_VIN}-1786000000.cod")),
            "0F2330",
            0x63,
            &[("00001EF6", 6, 64, 13)],
            &default_blocks(),
        );

        assert!(matches!(open_backup(&dat).unwrap(), Backup::Android(_)));
        assert!(matches!(open_backup(&cod).unwrap(), Backup::Ios(_)));

        let run = paths.out.join("20260101-120000");
        fs::create_dir_all(&run).unwrap();
        let out_dat = run.join(dat.file_name().unwrap());
        fs::copy(&dat, &out_dat).unwrap();

        assert_eq!(backup_files(&paths.orig, false).len(), 2);
        assert_eq!(backup_files(&paths.out, true).len(), 1);
        assert_eq!(all_backups(&paths).len(), 3);
        assert_eq!(diag_txt(&open_backup(&dat).unwrap()), "-");
        assert_eq!(diag_txt(&open_backup(&cod).unwrap()), "0x63");
        assert!(is_out(&paths, &open_backup(&out_dat).unwrap()));
        assert!(!is_out(&paths, &open_backup(&dat).unwrap()));
    }

    // ------------------------------------------------------------------ 3. Byte-exact in-place patch
    fn check_write_in_place(src: &Path, ext: &str, dir: &Path) {
        let b = open_backup(src).unwrap();
        let mut blocks = b.blocks();

        // Unchanged save must be byte-identical
        let same = dir.join(format!("same{ext}"));
        b.save_as(&same, &blocks).unwrap();
        assert_eq!(fs::read(&same).unwrap(), fs::read(src).unwrap());

        // Modify 2 bytes across 2 blocks (including verifying 0x4F extended-length data block 3002 untouched)
        blocks.get_mut("3000").unwrap()[1] = 0x99;
        blocks.get_mut("3001").unwrap()[0] = 0x00;
        let edited = dir.join(format!("edit{ext}"));
        b.save_as(&edited, &blocks).unwrap();

        let a = fs::read(src).unwrap();
        let n = fs::read(&edited).unwrap();
        assert_eq!(a.len(), n.len());
        let diff_bytes = a.iter().zip(n.iter()).filter(|(x, y)| x != y).count();
        assert_eq!(diff_bytes, 2, "exactly 2 bytes must differ in {ext}");

        let r = open_backup(&edited).unwrap();
        assert_eq!(r.blocks()["3000"], vec![0x00, 0x99, 0x22, 0x33]);
        assert_eq!(r.blocks()["3001"], vec![0x00, 0x55]);
        assert_eq!(r.blocks()["3002"], b.blocks()["3002"]);
        assert_eq!(r.vin(), b.vin());
        assert_eq!(r.ecu_id(), b.ecu_id());
        assert_eq!(r.cafds(), b.cafds());

        // Length change must be refused
        blocks.insert("3000".into(), vec![0x00]);
        assert!(b.save_as(dir.join(format!("short{ext}")), &blocks).is_err());
    }

    #[test]
    fn test_write_in_place_android() {
        let tmp = TempDir::new().unwrap();
        let src = write_synthetic_dat(
            &tmp.path().join(format!("{TEST_VIN}_0F2330.dat")),
            "0F2330",
            &[("00001EF6", 6, 64, 13)],
            &default_blocks(),
            1786000000000,
            ["b", "c", "d", "e", "f"],
        );
        check_write_in_place(&src, ".dat", tmp.path());
    }

    #[test]
    fn test_write_in_place_ios_including_extended_length_data() {
        let tmp = TempDir::new().unwrap();
        let mut blks = default_blocks();
        // Add a >255-byte block to also exercise 0x4F + 0x11 (2-byte extended length) in bplist_data_locations!
        blks.insert(0x3005, (0..300u16).map(|i| (i & 0xFF) as u8).collect());
        let src = write_synthetic_cod(
            &tmp.path().join(format!("0F2330-{TEST_VIN}-1786000000.cod")),
            "0F2330",
            0x63,
            &[("00001EF6", 6, 64, 13)],
            &blks,
        );
        check_write_in_place(&src, ".cod", tmp.path());

        // Also edit the 300-byte extended-length block directly
        let b = open_backup(&src).unwrap();
        let mut blocks = b.blocks();
        blocks.get_mut("3005").unwrap()[299] ^= 0xFF;
        let out = tmp.path().join("ext.cod");
        b.save_as(&out, &blocks).unwrap();
        let a = fs::read(&src).unwrap();
        let n = fs::read(&out).unwrap();
        assert_eq!(a.len(), n.len());
        assert_eq!(a.iter().zip(n.iter()).filter(|(x, y)| x != y).count(), 1);
        assert_eq!(open_backup(&out).unwrap().blocks()["3005"][299], blocks["3005"][299]);
    }

    // ------------------------------------------------------------------ 4. End-to-end edit, SYSTEM refusal, rollback
    #[test]
    fn test_edit_end_to_end_system_refusal_and_diff() {
        let tmp = TempDir::new().unwrap();
        let paths = BcPaths::new(tmp.path());
        ensure_workspace(&paths).unwrap();
        build_test_db(&paths.db);

        let dat_path = write_synthetic_dat(
            &paths.orig.join(format!("{TEST_VIN}_0F2330.dat")),
            "0F2330",
            &[("00001EF6", 6, 64, 13), ("00001B29", 10, 0, 21)],
            &default_blocks(),
            1786000000000,
            ["b", "c", "d", "e", "f"],
        );
        let cod_path = write_synthetic_cod(
            &paths.orig.join(format!("0F2330-{TEST_VIN}-1786000000.cod")),
            "0F2330",
            0x63,
            &[("00001EF6", 6, 64, 13), ("00001B29", 10, 0, 21)],
            &default_blocks(),
        );

        let con = open_db_ro(&paths.db).unwrap();

        for path in [&dat_path, &cod_path] {
            let src = open_backup(path).unwrap();
            let fs_rows = functions(&con, &src).unwrap();
            // Multi-CAFD blocks 3000, 3001, 3002 all loaded!
            let addrs: BTreeSet<&str> = fs_rows.iter().map(|f| f.addr.as_str()).collect();
            assert_eq!(addrs, BTreeSet::from(["3000", "3001", "3002"]));

            let f_opt = find_func(&fs_rows, "OptByte").unwrap().clone();
            let f_ext = find_func(&fs_rows, "3001/ExtWord").unwrap().clone();
            let res = write_new(
                &paths,
                &con,
                &src,
                &[(f_opt.clone(), "01".into()), (f_ext.clone(), "99AA".into())],
                "test note",
            )
            .unwrap();

            assert!(is_out(&paths, &open_backup(&res.path).unwrap()));
            assert!(res.log_path.exists());
            let log_txt = fs::read_to_string(&res.log_path).unwrap();
            assert!(log_txt.contains("OptByte: 00 nicht_aktiv -> 01 aktiv"));
            assert!(log_txt.contains("ExtWord: 4455 ext_default -> 99AA ext_changed"));

            if src.platform() == Platform::Android {
                assert_eq!(res.path.file_name(), src.path().file_name());
            }

            // Byte diff: 1 byte in 3000 + 2 bytes in 3001 = 3 bytes total
            let a = fs::read(src.path()).unwrap();
            let n = fs::read(&res.path).unwrap();
            assert_eq!(a.len(), n.len());
            assert_eq!(a.iter().zip(n.iter()).filter(|(x, y)| x != y).count(), 3);

            // Diff backups
            let edited = open_backup(&res.path).unwrap();
            let diffs = diff_backups(&con, &src, &edited).unwrap();
            assert_eq!(diffs.len(), 2);
            assert_eq!(diffs[0].func.name, "OptByte");
            assert_eq!(diffs[1].func.name, "ExtWord");

            // SYSTEM datagroup refusal
            let sig = fs_rows.iter().find(|f| f.dg_class == "SYSTEM").unwrap().clone();
            let zero_sig = "00".repeat(32);
            assert!(write_new(&paths, &con, &src, &[(sig, zero_sig)], "must refuse").is_err());

            // Also refuse TL_ID / CAF_ID / SIGNATURE by name even if dg_class were USER
            let mut fake_tl = f_opt.clone();
            fake_tl.name = "TL_ID".into();
            assert!(write_new(&paths, &con, &src, &[(fake_tl, "01".into())], "must refuse").is_err());
        }
    }

    #[test]
    fn test_post_write_verification_deletes_file_on_unintended_change() {
        let tmp = TempDir::new().unwrap();
        let paths = BcPaths::new(tmp.path());
        ensure_workspace(&paths).unwrap();
        build_test_db(&paths.db);

        let cod_path = write_synthetic_cod(
            &paths.orig.join(format!("0F2330-{TEST_VIN}-1786000000.cod")),
            "0F2330",
            0x63,
            &[("00001EF6", 6, 64, 13)],
            &default_blocks(),
        );
        let src = open_backup(&cod_path).unwrap();
        let con = open_db_ro(&paths.db).unwrap();
        let fs_rows = functions(&con, &src).unwrap();
        let f_opt = find_func(&fs_rows, "OptByte").unwrap().clone();

        // Write a file where BOTH OptByte (intended) and OptMulti (UNINTENDED!) changed
        let mut corrupt_blocks = src.blocks();
        corrupt_blocks.get_mut("3000").unwrap()[0] = 0x01; // OptByte (intended)
        corrupt_blocks.get_mut("3000").unwrap()[2] = 0xFF; // OptMulti (unintended!)
        let suspect = paths.out.join("suspect.cod");
        src.save_as(&suspect, &corrupt_blocks).unwrap();
        assert!(suspect.exists());

        let applied = vec![ChangeRecord {
            func: f_opt,
            old_hex: "00".into(),
            new_hex: "01".into(),
            old_label: "nicht_aktiv".into(),
            new_label: "aktiv".into(),
        }];
        let err = verify_written_backup(&con, &src, &suspect, &applied);
        assert!(err.is_err());
        assert!(!suspect.exists(), "suspect file must be deleted on verification failure");

        // Also test disjoint bitfields in the SAME byte: editing OptBit0 (bit 0) must catch
        // unintended change to OptBits23 (bits 2..3)!
        let f_bit0 = find_func(&fs_rows, "OptBit0").unwrap().clone();
        let mut corrupt_bit = src.blocks();
        corrupt_bit.get_mut("3000").unwrap()[1] = 0x11 ^ 0x01 ^ 0x04; // flips bit 0 AND bit 2!
        let suspect2 = paths.out.join("suspect2.cod");
        src.save_as(&suspect2, &corrupt_bit).unwrap();
        let applied2 = vec![ChangeRecord {
            func: f_bit0,
            old_hex: "01".into(),
            new_hex: "00".into(),
            old_label: "aktiv".into(),
            new_label: "nicht_aktiv".into(),
        }];
        assert!(verify_written_backup(&con, &src, &suspect2, &applied2).is_err());
        assert!(!suspect2.exists());
    }

    // ------------------------------------------------------------------ 5. Stamp staleness & ensure_defs
    #[test]
    fn test_defs_status_and_ensure_defs_staleness() {
        let tmp = TempDir::new().unwrap();
        let mut paths = BcPaths::new(tmp.path());
        let src_dir = tmp.path().join("phone");
        let names_file = tmp.path().join("names.tsv");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(&names_file, "# names\n").unwrap();
        paths.src = Some(src_dir.clone());
        paths.inputs = vec![names_file.clone()];
        ensure_workspace(&paths).unwrap();

        write_synthetic_dat(
            &src_dir.join(format!("{TEST_VIN}_0F2330.dat")),
            "0F2330",
            &[("00001EF6", 6, 64, 13)],
            &default_blocks(),
            1786000000000,
            ["b", "c", "d", "e", "f"],
        );
        assert_eq!(import_from_source(&paths, None).unwrap(), 1);
        assert!(check_originals(&paths, None).unwrap().is_empty());

        // Pre-populate cached CAFD file
        fs::create_dir_all(&paths.bcache).unwrap();
        fs::write(paths.bcache.join("cafd_00001EF6_006_064_013.xml.gz"), b"stub").unwrap();

        let st = defs_status(&paths);
        assert!(st.missing.is_empty());
        assert!(st.absent.is_empty());
        assert!(st.stale);

        let mut build_count = 0usize;
        let absent = ensure_defs(
            &paths,
            |_, _| panic!("decrypt should not run when already cached"),
            |_cache, tmp_db| {
                build_count += 1;
                build_test_db(tmp_db);
                Ok(())
            },
            |_| {},
        )
        .unwrap();
        assert!(absent.is_empty());
        assert_eq!(build_count, 1);
        assert!(!defs_status(&paths).stale);

        // Second call: no rebuild
        ensure_defs(
            &paths,
            |_, _| panic!("should not decrypt"),
            |_, _| panic!("should not rebuild"),
            |_| {},
        )
        .unwrap();

        // Add another backup whose CAFD is NOT in psdzdata -> reported as absent, not fatal
        write_synthetic_dat(
            &paths.orig.join(format!("{TEST_VIN}_0F9990.dat")),
            "0F9990",
            &[("00009999", 1, 2, 3)],
            &default_blocks(),
            1786000000000,
            ["b", "c", "d", "e", "f"],
        );
        let st2 = defs_status(&paths);
        assert!(st2.missing.is_empty());
        assert_eq!(
            st2.absent,
            BTreeSet::from([("00009999".to_string(), "001_002_003".to_string())])
        );
        assert!(!st2.stale);

        // Tamper with stamp mtime -> stale becomes true and triggers rebuild
        let mut stamp: BcStamp =
            serde_json::from_str(&fs::read_to_string(&paths.stamp).unwrap()).unwrap();
        stamp.inputs -= 100;
        fs::write(&paths.stamp, serde_json::to_string(&stamp).unwrap()).unwrap();
        assert!(defs_status(&paths).stale);
        ensure_defs(
            &paths,
            |_, _| Ok(()),
            |_cache, tmp_db| {
                build_count += 1;
                build_test_db(tmp_db);
                Ok(())
            },
            |_| {},
        )
        .unwrap();
        assert_eq!(build_count, 2);
        assert!(!defs_status(&paths).stale);
    }

    // ------------------------------------------------------------------ 6. cod_import: timeline, sheet, apply, NCD
    #[test]
    fn test_cod_import_timeline_sheet_apply_and_ncd() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("defs.sqlite");
        build_test_db(&db_path);
        let con = open_db_ro(&db_path).unwrap();

        let b1_blocks = default_blocks();
        let mut b2_blocks = default_blocks();
        b2_blocks.get_mut(&0x3000).unwrap()[0] = 0x01; // OptByte: 00 -> 01
        b2_blocks.get_mut(&0x3002).unwrap()[0] ^= 0xFF; // SYSTEM signature changed: MUST be ignored by timeline!

        let p1 = write_synthetic_cod(
            &tmp.path().join(format!("0F2330-{TEST_VIN}-1786000000.cod")),
            "0F2330",
            0x63,
            &[("00001EF6", 6, 64, 13)],
            &b1_blocks,
        );
        let p2 = write_synthetic_cod(
            &tmp.path().join(format!("0F2330-{TEST_VIN}-1786003600.cod")),
            "0F2330",
            0x63,
            &[("00001EF6", 6, 64, 13)],
            &b2_blocks,
        );
        let b1 = open_backup(&p1).unwrap();
        let b2 = open_backup(&p2).unwrap();

        // Timeline
        let report = build_timeline(&con, &[b2.clone(), b1.clone()]).unwrap();
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].steps.len(), 2);
        assert!(report.groups[0].steps[0].is_first);
        assert_eq!(report.groups[0].steps[1].changes.len(), 1);
        assert_eq!(report.groups[0].steps[1].changes[0].name, "OptByte");
        assert_eq!(report.sheet_rows.len(), 1);

        // Write sheet + fill in option + apply to my_names.tsv
        let sheet = tmp.path().join("bimmercode_changes.tsv");
        write_sheet(&sheet, &report.sheet_rows).unwrap();
        // Refuses overwrite
        assert!(write_sheet(&sheet, &report.sheet_rows).is_err());

        // Fill in bimmercode_option, old_state, new_state
        let mut filled = report.sheet_rows.clone();
        filled[0].bimmercode_option = "Enable Test Feature".into();
        filled[0].old_state = "not active".into();
        filled[0].new_state = "active".into();
        fs::remove_file(&sheet).unwrap();
        write_sheet(&sheet, &filled).unwrap();

        let my_names = tmp.path().join("my_names.tsv");
        let added = apply_sheet(&sheet, &my_names).unwrap();
        assert_eq!(added, 3); // 1 function name + 2 value states
        // Idempotent second apply
        assert_eq!(apply_sheet(&sheet, &my_names).unwrap(), 0);
        let names_txt = fs::read_to_string(&my_names).unwrap();
        assert!(names_txt.contains("BC: Enable Test Feature"));
        assert!(names_txt.contains("\t00\tnot active\tBimmerCode state"));
        assert!(names_txt.contains("\t01\tactive\tBimmerCode state"));

        // S-record NCD export
        let ncd_dir = tmp.path().join("ncd");
        let ncd_name = write_ncd(&b1, &ncd_dir).unwrap();
        assert_eq!(ncd_name, "CAFD_00001EF6_006_064_013_0F2330_1786000000.ncd");
        let ncd_txt = fs::read_to_string(ncd_dir.join(&ncd_name)).unwrap();
        let lines: Vec<&str> = ncd_txt.lines().collect();
        assert!(lines[0].starts_with("S0"));
        assert!(lines.iter().skip(1).all(|l| l.starts_with("S2")));
        // Verify S-record checksum on every line
        for line in &lines {
            let bytes = hex::decode(&line[2..]).unwrap();
            let sum: u8 = bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
            assert_eq!(sum, 0xFF, "invalid S-record checksum in {line}");
        }
        // Verify S0 header carries CAFD ID 00001EF6 and version 06 40 0D
        assert!(lines[0].contains("000000001EF606400D"));
    }

    #[test]
    fn test_pasted_hex_and_resolve_value() {
        assert_eq!(pasted_hex("01000F"), Some("01000F".into()));
        assert_eq!(pasted_hex("0x01000F"), Some("01000F".into()));
        assert_eq!(pasted_hex("01, 0, F"), Some("01000F".into()));
        assert_eq!(pasted_hex("0x01 0x0 0x0F"), Some("01000F".into()));
        assert_eq!(pasted_hex("01, 001, 0F"), None); // >2 digits in separated list refused
        assert_eq!(pasted_hex("aktiv"), None);

        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("defs.sqlite");
        build_test_db(&db_path);
        let con = open_db_ro(&db_path).unwrap();
        let cod_path = write_synthetic_cod(
            &tmp.path().join(format!("0F2330-{TEST_VIN}-1786000000.cod")),
            "0F2330",
            0x63,
            &[("00001EF6", 6, 64, 13)],
            &default_blocks(),
        );
        let b = open_backup(&cod_path).unwrap();
        let fs_rows = functions(&con, &b).unwrap();

        let f_opt = find_func(&fs_rows, "OptByte").unwrap();
        assert_eq!(resolve_value(&con, f_opt, "aktiv").unwrap(), ("01".into(), true));
        assert_eq!(resolve_value(&con, f_opt, "wert_02").unwrap(), ("01".into(), true));
        assert_eq!(resolve_value(&con, f_opt, "Werte=0xFF").unwrap(), ("FF".into(), false));

        let f_multi = find_func(&fs_rows, "OptMulti").unwrap();
        assert_eq!(
            resolve_value(&con, f_multi, "Werte=AA, BB").unwrap(),
            ("AABB".into(), true)
        );
        assert!(resolve_value(&con, f_multi, "AA").is_err()); // short multi-byte refused
        assert!(resolve_value(&con, f_multi, "AABB00").is_err()); // trailing 00 refused with hint
    }

    #[test]
    fn test_android_reader_tc_reference_enum_longstring_and_prim_array() {
        // Construct a Java stream exercising TC_REFERENCE (0x71) on ClassDesc and String,
        // TC_LONGSTRING (0x7C), TC_ENUM (0x7E), TC_ARRAY of ints ([I), and TC_BLOCKDATALONG (0x7A).
        let mut w = JavaWriter::new();
        // Top-level ArrayList holding: [TC_STRING, TC_REFERENCE(string), TC_LONGSTRING, TC_ENUM, int[]]
        w.u8(0x73); // TC_OBJECT
        w.classdesc(
            "java.util.ArrayList",
            8683452581122892189,
            0x03,
            &[('I', "size", None)],
            None,
        );
        // Handles so far: 0=ClassDesc(ArrayList), 1=ArrayList object
        w.i32(5);
        // Use TC_BLOCKDATALONG (0x7A) for the 4-byte capacity header
        w.u8(0x7A);
        w.i32(4);
        w.i32(5);

        // 1) TC_STRING -> handle 2
        w.string("hello");
        // 2) TC_REFERENCE to handle 2 (BASE + 2)
        w.u8(0x71);
        w.i32((bc_android::BASE + 2) as i32);
        // 3) TC_LONGSTRING -> handle 3
        w.u8(0x7C);
        let ls = b"long_str";
        w.b.extend_from_slice(&(ls.len() as u64).to_be_bytes());
        w.b.extend_from_slice(ls);
        // 4) TC_ENUM -> classdesc handle 4, enum handle 5, name string handle 6
        w.u8(0x7E);
        w.classdesc("com.example.Mode", 0, 0x12, &[], None);
        w.string("SPORT");
        // 5) TC_ARRAY of [I -> classdesc handle 7, array handle 8
        w.u8(0x75);
        w.classdesc("[I", 12345, 0x02, &[], None);
        w.i32(2);
        w.i32(42);
        w.i32(-7);

        w.u8(0x78); // TC_ENDBLOCKDATA

        let parsed = parse_java_stream(&w.b).unwrap();
        let bc_android::JValue::Object(obj) = parsed else {
            panic!("expected ArrayList JObject");
        };
        let ob = obj.borrow();
        assert_eq!(ob.cls, "java.util.ArrayList");
        // extra: Block([0,0,0,5]), String("hello"), String("hello"), String("long_str"), Enum, Array([42, -7])
        assert_eq!(ob.extra.len(), 6);
        assert!(matches!(&ob.extra[1], bc_android::JValue::String(s) if s == "hello"));
        assert!(matches!(&ob.extra[2], bc_android::JValue::String(s) if s == "hello"));
        assert!(matches!(&ob.extra[3], bc_android::JValue::String(s) if s == "long_str"));
        assert!(matches!(&ob.extra[4], bc_android::JValue::Enum(c, _) if c == "com.example.Mode"));
        assert!(matches!(&ob.extra[5], bc_android::JValue::Array(a) if a.len() == 2));
    }

    #[test]
    fn test_decode_check_originals_find_backup_and_decrypt_callback() {
        let tmp = TempDir::new().unwrap();
        let mut paths = BcPaths::new(tmp.path());
        let src_dir = tmp.path().join("src_backups");
        let psdz = tmp.path().join("psdzdata");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(psdz.join("swe").join("cafd")).unwrap();
        // Put a fake encrypted CAFD in psdzdata so defs_status classifies it as `missing`
        fs::write(
            psdz.join("swe").join("cafd").join("cafd_00001ef6.caf.006_064_013"),
            b"encrypted",
        )
        .unwrap();
        paths.src = Some(src_dir.clone());
        paths.psdzdata = Some(psdz);
        ensure_workspace(&paths).unwrap();

        // Include tagged iOS filename
        let cod_src = write_synthetic_cod(
            &src_dir.join(format!("0F2330-{TEST_VIN}-1786000000-before.cod")),
            "0F2330",
            0x63,
            &[("00001EF6", 6, 64, 13)],
            &default_blocks(),
        );
        assert_eq!(import_from_source(&paths, None).unwrap(), 1);
        // Second import does not overwrite
        assert_eq!(import_from_source(&paths, None).unwrap(), 0);
        assert!(check_originals(&paths, None).unwrap().is_empty());

        // defs_status sees 00001EF6_006_064_013 as missing (decryptable)
        let st = defs_status(&paths);
        assert_eq!(
            st.missing,
            BTreeSet::from([("00001EF6".to_string(), "006_064_013".to_string())])
        );
        assert!(st.absent.is_empty());
        assert!(st.stale);

        let mut decrypted = false;
        ensure_defs(
            &paths,
            |missing, bcache| {
                decrypted = true;
                for (c, v) in missing {
                    fs::write(bcache.join(format!("cafd_{c}_{v}.xml.gz")), b"xml").unwrap();
                }
                Ok(())
            },
            |_bcache, tmp_db| {
                build_test_db(tmp_db);
                Ok(())
            },
            |_| {},
        )
        .unwrap();
        assert!(decrypted);
        assert!(!defs_status(&paths).stale);

        let con = open_db_ro(&paths.db).unwrap();
        let found = find_backup(&paths, "latest:HU_MGU", Some(&con)).unwrap();
        assert_eq!(found.ts(), 1786000000);
        assert_eq!(find_backup(&paths, "latest:0x63", Some(&con)).unwrap().cafd(), "00001EF6");

        // decode_one writes .json and .txt
        let base = decode_one(&con, &found, &paths.dec).unwrap();
        assert!(paths.dec.join(format!("{base}.json")).exists());
        let txt = fs::read_to_string(paths.dec.join(format!("{base}.txt"))).unwrap();
        assert!(txt.contains("HU_MGU diag 0x63"));
        assert!(txt.contains("(SYSTEM - signature, not editable)"));

        // parse_edits_tsv
        let fs_rows = functions(&con, &found).unwrap();
        let edits = parse_edits_tsv(&con, &fs_rows, "# comment\nOptByte = aktiv\n3000:1:1:00000001b\t00\n", false).unwrap();
        assert_eq!(edits.len(), 2);

        // Tamper with source file -> check_originals reports mismatch
        let mut raw = fs::read(&cod_src).unwrap();
        raw[0] ^= 0xFF;
        fs::write(&cod_src, raw).unwrap();
        let mod_list = check_originals(&paths, None).unwrap();
        assert_eq!(mod_list.len(), 1);
    }

    #[test]
    fn test_ncd_s3_for_high_address() {
        let tmp = TempDir::new().unwrap();
        let mut blks = BTreeMap::new();
        blks.insert(0xFFFF, vec![0xAA; 300]); // base = 0xFFFF00; chunk at off=256 has addr 0x1000000 -> S3!
        let p = write_synthetic_cod(
            &tmp.path().join(format!("0F2330-{TEST_VIN}-1786000000.cod")),
            "0F2330",
            0x63,
            &[("00001EF6", 6, 64, 13)],
            &blks,
        );
        let b = open_backup(&p).unwrap();
        let out_dir = tmp.path().join("ncd_s3");
        let name = write_ncd(&b, &out_dir).unwrap();
        let txt = fs::read_to_string(out_dir.join(name)).unwrap();
        assert!(txt.lines().any(|l| l.starts_with("S2")));
        assert!(txt.lines().any(|l| l.starts_with("S3")));
        for line in txt.lines() {
            let bytes = hex::decode(&line[2..]).unwrap();
            let sum: u8 = bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
            assert_eq!(sum, 0xFF, "invalid checksum in {line}");
        }
    }
}
