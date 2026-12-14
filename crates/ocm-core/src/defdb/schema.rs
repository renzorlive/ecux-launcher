//! SQLite schema, indexes, views, and migration helpers for `cafd_defs_<series>.sqlite`.
//!
//! Direct 1:1 port of `SCHEMA`, `INDEXES`, `OVERRIDE_INSERT`, and `ensure_override_columns`
//! from `ocm/build_defdb.py`.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::Connection;

/// Core table definitions for the CAFD definition DB.
pub const SCHEMA: &str = r#"
CREATE TABLE meta(k TEXT PRIMARY KEY, v TEXT);
CREATE TABLE cafd(
  pk INTEGER PRIMARY KEY, cafd_id TEXT NOT NULL, main INT, sub INT, patch INT, version TEXT,
  series TEXT, ecu TEXT, src TEXT, UNIQUE(cafd_id, version));
-- every distinct coding rule once; readable/crits are recomputed by --relabel
CREATE TABLE rule(id INTEGER PRIMARY KEY, raw TEXT UNIQUE, readable TEXT, crits TEXT);
CREATE TABLE datagroup(
  pk INTEGER PRIMARY KEY, cafd_pk INT NOT NULL, address TEXT, dg_class TEXT, units TEXT,
  active_rule INT, name TEXT, name_source TEXT);
CREATE TABLE func(
  pk INTEGER PRIMARY KEY, cafd_pk INT NOT NULL, dg_pk INT NOT NULL, address TEXT, idx INT,
  start INT, end INT, size TEXT, mask TEXT, mask_hex TEXT,
  name TEXT, name_source TEXT, hint TEXT, comment TEXT, default_hex TEXT);
CREATE TABLE val(
  pk INTEGER PRIMARY KEY, func_pk INT NOT NULL, idx INT, hex TEXT,
  is_default INT, rule_id INT, label TEXT, label_source TEXT, used INT);
CREATE TABLE crit(val INT PRIMARY KEY, cat INT, fa_codes TEXT, selector TEXT, label TEXT, short TEXT, source TEXT);
CREATE TABLE ecu_cafd(ecu TEXT, cafd_id TEXT, source TEXT, PRIMARY KEY(ecu, cafd_id));
-- ver_min / ver_max: the CAFD versions a row applies to (versions.key(), NULL = open end); both NULL = every version
CREATE TABLE name_override(
  cafd_id TEXT NOT NULL, address TEXT NOT NULL, start INT, end INT, mask TEXT, value_hex TEXT,
  name TEXT NOT NULL, comment TEXT, source TEXT NOT NULL, ver_min INT, ver_max INT);
"#;

/// Secondary indexes and the flat `v_values` view created after ingest.
pub const INDEXES: &str = r#"
CREATE INDEX ix_cafd_id ON cafd(cafd_id);
CREATE INDEX ix_dg_cafd ON datagroup(cafd_pk, address);
CREATE INDEX ix_func_cafd ON func(cafd_pk, address, start, end, mask);
CREATE INDEX ix_func_dg ON func(dg_pk);
CREATE INDEX ix_val_func ON val(func_pk);
CREATE INDEX ix_override ON name_override(cafd_id, address, start, end, mask, value_hex);
CREATE VIEW v_values AS
  SELECT c.cafd_id, c.version, c.ecu, f.address, d.name AS group_name, f.start, f.end, f.mask,
         f.name AS func_name, f.name_source, f.hint, f.comment, v.idx, v.hex, v.is_default, v.used,
         v.label, v.label_source, r.readable AS rule, r.raw AS rule_raw, f.pk AS func_pk, v.pk AS val_pk
    FROM val v JOIN func f ON f.pk = v.func_pk JOIN datagroup d ON d.pk = f.dg_pk
    JOIN cafd c ON c.pk = f.cafd_pk LEFT JOIN rule r ON r.id = v.rule_id;
"#;

/// 11-column parameterized `INSERT` statement for `name_override`.
pub const OVERRIDE_INSERT: &str = "INSERT INTO name_override VALUES(?,?,?,?,?,?,?,?,?,?,?)";

/// A DB built before version-scoped names has a `name_override` table without `ver_min` / `ver_max`:
/// add them if missing.
pub fn ensure_override_columns(con: &Connection) -> Result<()> {
    let mut stmt = con.prepare("PRAGMA table_info(name_override)")?;
    let cols: HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<std::result::Result<HashSet<_>, _>>()?;
    for col in ["ver_min", "ver_max"] {
        if !cols.contains(col) {
            con.execute(
                &format!("ALTER TABLE name_override ADD COLUMN {col} INT"),
                [],
            )?;
        }
    }
    Ok(())
}
