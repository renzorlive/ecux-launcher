//! BimmerCode Android backups (`<VIN>_<ECU>.dat`): Java ObjectInputStream (`AC ED 00 05`)
//! reader and byte-exact in-place patcher.
//!
//! Because BimmerCode's Java class and field names are obfuscated (`de.appomotive.bimmercode.k.b`,
//! fields `b..f`) and can change between app versions, session fields are recognised by type:
//! - 17-char VIN `String`
//! - Other `String` = BimmerCode ECU id
//! - `java.util.*` list of objects with 4 integer fields = CAFDs (`id, main, sub, patch`)
//! - Object containing a `java.util.*` list of objects with 1 `Integer` + 1 `byte[]` = coding blocks
//! - `java.util.Date` = backup timestamp
//!
//! Every `[B` (`byte[]`) records its exact byte offset `off` in the raw stream so edits overwrite
//! only those bytes in place (same length), keeping every other byte (including the SYSTEM
//! signature block) byte-identical to the source backup.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;

use super::bplist_patch::format_timestamp;

/// Java Object Serialization Stream Protocol magic (`STREAM_MAGIC` + `STREAM_VERSION`).
pub const MAGIC: &[u8; 4] = b"\xac\xed\x00\x05";

/// Base handle value in Java serialization (`baseWireHandle`).
pub const BASE: u32 = 0x7E0000;

/// Filename regex for Android backups: `<VIN>_<ECU>.dat`.
pub fn dat_filename_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?P<vin>[A-Z0-9]{17})_(?P<ecu>[0-9A-F]+)\.dat$")
            .expect("valid Android .dat filename regex")
    })
}

/// 17-character BMW VIN regex (excluding I, O, Q).
pub fn vin_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-HJ-NPR-Z0-9]{17}$").expect("valid VIN regex"))
}

/// Return `true` if `raw` begins with the Java ObjectInputStream magic (`AC ED 00 05`).
pub fn is_dat(raw: &[u8]) -> bool {
    raw.len() >= 4 && &raw[..4] == MAGIC
}

/// Return `true` if `path` has a `.dat` extension (case-insensitive).
pub fn is_dat_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dat"))
}

/// A Java `byte[]` together with its exact payload byte offset in the `.dat` stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JBytes {
    pub data: Vec<u8>,
    pub off: usize,
}

/// Deserialized Java class descriptor (`TC_CLASSDESC`).
#[derive(Debug, Clone)]
pub struct ClassDesc {
    pub name: String,
    pub uid: i64,
    pub flags: u8,
    pub fields: Vec<(char, String, Option<String>)>,
    pub super_desc: Option<Rc<ClassDesc>>,
}

/// Deserialized Java object (`TC_OBJECT`).
///
/// Field insertion order is preserved (matching Python `dict`) so positional recognition of
/// 4-int CAFD descriptor objects (`id, main, sub, patch`) is deterministic regardless of
/// obfuscated field names.
#[derive(Debug, Clone)]
pub struct JObject {
    pub cls: String,
    pub fields: Vec<(String, JValue)>,
    /// Data written by a custom `writeObject` (`SC_WRITE_METHOD`).
    pub extra: Vec<JValue>,
}

impl JObject {
    fn new(cls: String) -> Self {
        Self {
            cls,
            fields: Vec::new(),
            extra: Vec::new(),
        }
    }

    fn set_field(&mut self, name: String, value: JValue) {
        if let Some((_, existing)) = self.fields.iter_mut().find(|(k, _)| k == &name) {
            *existing = value;
        } else {
            self.fields.push((name, value));
        }
    }

    pub fn get_field(&self, name: &str) -> Option<&JValue> {
        self.fields.iter().find(|(k, _)| k == name).map(|(_, v)| v)
    }
}

/// Any value produced by [`Reader`].
#[derive(Debug, Clone)]
pub enum JValue {
    Null,
    Bool(bool),
    Byte(i8),
    Char(u16),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    String(String),
    Bytes(JBytes),
    Date(i64),
    Array(Vec<JValue>),
    Object(Rc<RefCell<JObject>>),
    ClassDesc(Rc<ClassDesc>),
    Enum(String, Box<JValue>),
    Block(Vec<u8>),
}

impl JValue {
    fn as_int_i64(&self) -> Option<i64> {
        match *self {
            JValue::Byte(v) => Some(v as i64),
            JValue::Char(v) => Some(v as i64),
            JValue::Short(v) => Some(v as i64),
            JValue::Int(v) => Some(v as i64),
            JValue::Long(v) => Some(v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            JValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

/// Minimal Java `ObjectInputStream` reader covering the subset used by Java's standard classes
/// (`ArrayList`, `HashMap`, `Date`, `Integer`, arrays, enums) and BimmerCode's session objects.
pub struct Reader<'a> {
    b: &'a [u8],
    pub p: usize,
    handles: Vec<JValue>,
}

impl<'a> Reader<'a> {
    pub fn new(raw: &'a [u8]) -> Result<Self> {
        if !is_dat(raw) {
            bail!("not a Java serialization stream");
        }
        Ok(Self {
            b: raw,
            p: 4,
            handles: Vec::new(),
        })
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .p
            .checked_add(n)
            .ok_or_else(|| anyhow!("stream offset overflow"))?;
        if end > self.b.len() {
            bail!("truncated stream");
        }
        let v = &self.b[self.p..end];
        self.p = end;
        Ok(v)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn utf(&mut self) -> Result<String> {
        let len = self.u16()? as usize;
        Ok(String::from_utf8_lossy(self.take(len)?).into_owned())
    }

    fn handle(&mut self, v: JValue) -> usize {
        self.handles.push(v);
        self.handles.len() - 1
    }

    fn read_ref(&mut self) -> Result<JValue> {
        let h = self.u32()?;
        let idx = h
            .checked_sub(BASE)
            .ok_or_else(|| anyhow!("invalid handle 0x{h:08X} (< BASE)"))? as usize;
        self.handles
            .get(idx)
            .cloned()
            .ok_or_else(|| anyhow!("handle 0x{h:08X} (index {idx}) out of bounds"))
    }

    fn read_prim(&mut self, tc: char) -> Result<JValue> {
        match tc {
            'B' => Ok(JValue::Byte(self.i8()?)),
            'C' => Ok(JValue::Char(self.u16()?)),
            'D' => Ok(JValue::Double(self.f64()?)),
            'F' => Ok(JValue::Float(self.f32()?)),
            'I' => Ok(JValue::Int(self.i32()?)),
            'J' => Ok(JValue::Long(self.i64()?)),
            'S' => Ok(JValue::Short(self.i16()?)),
            'Z' => Ok(JValue::Bool(self.u8()? != 0)),
            _ => bail!("unknown primitive typecode '{tc}'"),
        }
    }

    pub fn content(&mut self) -> Result<JValue> {
        let t = self.u8()?;
        match t {
            0x70 => Ok(JValue::Null), // TC_NULL
            0x71 => self.read_ref(),  // TC_REFERENCE
            0x74 => {
                // TC_STRING
                let s = self.utf()?;
                self.handle(JValue::String(s.clone()));
                Ok(JValue::String(s))
            }
            0x7C => {
                // TC_LONGSTRING
                let len = usize::try_from(self.u64()?)
                    .map_err(|_| anyhow!("long string length exceeds usize"))?;
                let s = String::from_utf8_lossy(self.take(len)?).into_owned();
                self.handle(JValue::String(s.clone()));
                Ok(JValue::String(s))
            }
            0x73 => self.obj(), // TC_OBJECT
            0x75 => {
                // TC_ARRAY
                let cd = self
                    .classdesc()?
                    .ok_or_else(|| anyhow!("TC_ARRAY missing classdesc"))?;
                let h = self.handle(JValue::Null);
                let n = self.i32()?;
                if n < 0 {
                    bail!("negative array length {n}");
                }
                let n = n as usize;
                let et = cd.name.as_bytes().get(1).copied().map(char::from);
                let val = match et {
                    Some('B') => {
                        let off = self.p;
                        let data = self.take(n)?.to_vec();
                        JValue::Bytes(JBytes { data, off })
                    }
                    Some(tc @ ('C' | 'D' | 'F' | 'I' | 'J' | 'S' | 'Z')) => {
                        let mut v = Vec::with_capacity(n);
                        for _ in 0..n {
                            v.push(self.read_prim(tc)?);
                        }
                        JValue::Array(v)
                    }
                    _ => {
                        let mut v = Vec::with_capacity(n);
                        for _ in 0..n {
                            v.push(self.content()?);
                        }
                        JValue::Array(v)
                    }
                };
                self.handles[h] = val.clone();
                Ok(val)
            }
            0x7E => {
                // TC_ENUM
                let cd = self
                    .classdesc()?
                    .ok_or_else(|| anyhow!("TC_ENUM missing classdesc"))?;
                let h = self.handle(JValue::Null);
                let name = self.content()?;
                let val = JValue::Enum(cd.name.clone(), Box::new(name));
                self.handles[h] = val.clone();
                Ok(val)
            }
            0x76 => {
                // TC_CLASS
                let cd = self.classdesc()?;
                let val = match cd {
                    Some(c) => JValue::ClassDesc(c),
                    None => JValue::Null,
                };
                self.handle(val.clone());
                Ok(val)
            }
            0x77 => {
                // TC_BLOCKDATA
                let len = self.u8()? as usize;
                Ok(JValue::Block(self.take(len)?.to_vec()))
            }
            0x7A => {
                // TC_BLOCKDATALONG
                let len = self.u32()? as usize;
                Ok(JValue::Block(self.take(len)?.to_vec()))
            }
            0x79 => {
                // TC_RESET
                self.handles.clear();
                self.content()
            }
            _ => bail!("unsupported tag 0x{t:02X} at offset {}", self.p - 1),
        }
    }

    fn classdesc(&mut self) -> Result<Option<Rc<ClassDesc>>> {
        let t = self.u8()?;
        match t {
            0x70 => Ok(None),
            0x71 => match self.read_ref()? {
                JValue::ClassDesc(cd) => Ok(Some(cd)),
                JValue::Null => Ok(None),
                other => bail!("TC_REFERENCE in classdesc did not point to ClassDesc: {other:?}"),
            },
            0x72 => {
                let name = self.utf()?;
                let uid = self.i64()?;
                let h = self.handle(JValue::Null);
                let flags = self.u8()?;
                let field_count = self.u16()? as usize;
                let mut fields = Vec::with_capacity(field_count);
                for _ in 0..field_count {
                    let tc = self.u8()? as char;
                    let fname = self.utf()?;
                    let sig = if tc == 'L' || tc == '[' {
                        match self.content()? {
                            JValue::String(s) => Some(s),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    fields.push((tc, fname, sig));
                }
                self.annotations()?;
                let super_desc = self.classdesc()?;
                let cd = Rc::new(ClassDesc {
                    name,
                    uid,
                    flags,
                    fields,
                    super_desc,
                });
                self.handles[h] = JValue::ClassDesc(cd.clone());
                Ok(Some(cd))
            }
            _ => bail!("expected a class description at offset {}", self.p - 1),
        }
    }

    fn annotations(&mut self) -> Result<Vec<JValue>> {
        let mut out = Vec::new();
        loop {
            if self.p >= self.b.len() {
                bail!("truncated stream while reading annotations (expected TC_ENDBLOCKDATA)");
            }
            if self.b[self.p] == 0x78 {
                // TC_ENDBLOCKDATA
                self.p += 1;
                return Ok(out);
            }
            out.push(self.content()?);
        }
    }

    fn obj(&mut self) -> Result<JValue> {
        let cd = self
            .classdesc()?
            .ok_or_else(|| anyhow!("TC_OBJECT missing classdesc"))?;
        let cls_name = cd.name.clone();
        let obj = Rc::new(RefCell::new(JObject::new(cls_name.clone())));
        let h = self.handle(JValue::Object(obj.clone()));

        let mut chain = Vec::new();
        let mut cur = Some(cd);
        while let Some(c) = cur {
            cur = c.super_desc.clone();
            chain.push(c);
        }

        for c in chain.into_iter().rev() {
            for (tc, name, _sig) in &c.fields {
                let val = match *tc {
                    'B' | 'C' | 'D' | 'F' | 'I' | 'J' | 'S' | 'Z' => self.read_prim(*tc)?,
                    _ => self.content()?,
                };
                obj.borrow_mut().set_field(name.clone(), val);
            }
            if (c.flags & 0x01) != 0 {
                // SC_WRITE_METHOD
                let extra = self.annotations()?;
                obj.borrow_mut().extra.extend(extra);
            }
        }

        if cls_name == "java.util.Date" {
            let ms = obj.borrow().extra.iter().find_map(|x| match x {
                JValue::Block(blk) if blk.len() == 8 => {
                    Some(i64::from_be_bytes(blk.as_slice().try_into().unwrap()))
                }
                _ => None,
            });
            if let Some(ms) = ms {
                let val = JValue::Date(ms);
                self.handles[h] = val.clone();
                return Ok(val);
            }
        }
        if cls_name == "java.lang.Integer" {
            let int_val = obj.borrow().get_field("value").cloned();
            if let Some(v) = int_val {
                self.handles[h] = v.clone();
                return Ok(v);
            }
        }

        Ok(JValue::Object(obj))
    }
}

/// Elements of a serialized `java.util.*` collection (written by its `writeObject`).
fn collection_items(v: &JValue) -> Vec<JValue> {
    if let JValue::Object(o) = v {
        let ob = o.borrow();
        if ob.cls.starts_with("java.util.") {
            return ob
                .extra
                .iter()
                .filter(|x| !matches!(x, JValue::Block(_)))
                .cloned()
                .collect();
        }
    }
    Vec::new()
}

/// Parse an entire Java serialization stream, refusing any trailing bytes.
pub fn parse(raw: &[u8]) -> Result<JValue> {
    let mut r = Reader::new(raw)?;
    let top = r.content()?;
    if r.p != raw.len() {
        bail!("{} unexpected trailing bytes", raw.len() - r.p);
    }
    Ok(top)
}

/// Parsed Android BimmerCode `.dat` backup.
#[derive(Debug, Clone)]
pub struct Dat {
    pub path: PathBuf,
    pub vin: String,
    pub ecu_id: String,
    /// Android backups do not store the diagnostic address.
    pub diag: Option<u32>,
    pub cafd: String,
    pub ver: String,
    pub cafds: Vec<(String, String)>,
    /// Map of uppercase 4-hex datagroup address -> `JBytes` (data + file offset).
    raw_blocks: BTreeMap<String, JBytes>,
    /// Unix timestamp in seconds (from `java.util.Date`).
    pub ts: i64,
}

impl Dat {
    pub const PLATFORM: &'static str = "Android";

    /// Open and parse an Android `.dat` backup.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let raw = fs::read(&path)
            .with_context(|| format!("failed to read Android backup {}", path.display()))?;
        Self::from_bytes(path, &raw)
    }

    /// Parse an Android `.dat` backup from raw bytes.
    pub fn from_bytes(path: PathBuf, raw: &[u8]) -> Result<Self> {
        let top = parse(raw)?;
        let top_obj = match top {
            JValue::Object(o) => o,
            _ => bail!("not a BimmerCode backup"),
        };
        let tb = top_obj.borrow();
        if !tb.cls.starts_with("de.appomotive.bimmercode.") {
            bail!("not a BimmerCode backup (class {})", tb.cls);
        }

        let strings: Vec<&str> = tb
            .fields
            .iter()
            .filter_map(|(_, v)| v.as_str())
            .collect();
        let fn_caps = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|name| dat_filename_regex().captures(name));

        let vin = strings
            .iter()
            .copied()
            .find(|s| vin_regex().is_match(s))
            .map(str::to_string)
            .or_else(|| {
                fn_caps
                    .as_ref()
                    .and_then(|c| c.name("vin"))
                    .map(|m| m.as_str().to_string())
            })
            .unwrap_or_default();

        let ecu_id = strings
            .iter()
            .copied()
            .find(|s| *s != vin)
            .map(str::to_string)
            .or_else(|| {
                fn_caps
                    .as_ref()
                    .and_then(|c| c.name("ecu"))
                    .map(|m| m.as_str().to_string())
            })
            .unwrap_or_default();

        let ts = tb
            .fields
            .iter()
            .find_map(|(_, v)| match *v {
                JValue::Date(ms) => Some(ms.div_euclid(1000)),
                _ => None,
            })
            .unwrap_or(0);

        let mut cafds: Vec<(String, String)> = Vec::new();
        let mut raw_blocks: BTreeMap<String, JBytes> = BTreeMap::new();

        for (_, v) in &tb.fields {
            for x in collection_items(v) {
                if let JValue::Object(xo) = x {
                    let xb = xo.borrow();
                    let ints: Vec<i64> = xb
                        .fields
                        .iter()
                        .filter_map(|(_, y)| y.as_int_i64())
                        .collect();
                    if ints.len() == 4 && xb.fields.len() == 4 {
                        let cv = (
                            format!("{:08X}", ints[0] as u32),
                            format!("{:03}_{:03}_{:03}", ints[1], ints[2], ints[3]),
                        );
                        if !cafds.contains(&cv) {
                            cafds.push(cv);
                        }
                    }
                }
            }
            if let JValue::Object(vo) = v {
                let vb = vo.borrow();
                for (_, lst) in &vb.fields {
                    for x in collection_items(lst) {
                        if let JValue::Object(xo) = x {
                            let xb = xo.borrow();
                            let addrs: Vec<i64> = xb
                                .fields
                                .iter()
                                .filter_map(|(_, y)| y.as_int_i64())
                                .collect();
                            let datas: Vec<&JBytes> = xb
                                .fields
                                .iter()
                                .filter_map(|(_, y)| match y {
                                    JValue::Bytes(jb) => Some(jb),
                                    _ => None,
                                })
                                .collect();
                            if addrs.len() == 1 && datas.len() == 1 {
                                raw_blocks.insert(
                                    format!("{:04X}", addrs[0] as u32),
                                    datas[0].clone(),
                                );
                            }
                        }
                    }
                }
            }
        }

        if cafds.is_empty() || raw_blocks.is_empty() {
            bail!("BimmerCode backup without CAFD or coding blocks (unknown app version?)");
        }
        let (cafd, ver) = cafds[0].clone();

        Ok(Self {
            path,
            vin,
            ecu_id,
            diag: None,
            cafd,
            ver,
            cafds,
            raw_blocks,
            ts,
        })
    }

    /// Return a mutable copy of all coding blocks (`group_hex -> bytes`).
    pub fn blocks(&self) -> BTreeMap<String, Vec<u8>> {
        self.raw_blocks
            .iter()
            .map(|(k, v)| (k.clone(), v.data.clone()))
            .collect()
    }

    /// Exact byte offset of a block's payload in the `.dat` file.
    pub fn block_offset(&self, addr: &str) -> Option<usize> {
        self.raw_blocks.get(addr).map(|b| b.off)
    }

    /// Whether this backup holds a block for `addr`.
    pub fn has_block(&self, addr: &str) -> bool {
        self.raw_blocks.contains_key(addr)
    }

    /// Human-readable timestamp (`YYYY-MM-DD HH:MM`), or `"?"` if unknown.
    pub fn when(&self) -> String {
        format_timestamp(self.ts)
    }

    /// Copy the source `.dat` and overwrite only the modified block `byte[]` slices at their
    /// recorded offsets, then re-parse and verify VIN, ECU, CAFDs, timestamp, and every block.
    pub fn save_as(
        &self,
        out_path: impl AsRef<Path>,
        blocks: &BTreeMap<String, Vec<u8>>,
    ) -> Result<()> {
        let out_path = out_path.as_ref();
        let mut raw = fs::read(&self.path)
            .with_context(|| format!("failed to read source backup {}", self.path.display()))?;

        for (g, data) in blocks {
            let old = self
                .raw_blocks
                .get(g)
                .ok_or_else(|| anyhow!("unknown coding block {g}"))?;
            if data.len() != old.data.len() {
                bail!(
                    "block {g} changed length (expected {}, got {})",
                    old.data.len(),
                    data.len()
                );
            }
            let end = old
                .off
                .checked_add(old.data.len())
                .ok_or_else(|| anyhow!("block {g} offset overflow"))?;
            if end > raw.len() || &raw[old.off..end] != old.data.as_slice() {
                bail!("block {g}: data not where expected");
            }
            raw[old.off..end].copy_from_slice(data);
        }

        fs::write(out_path, &raw)
            .with_context(|| format!("failed to write patched backup {}", out_path.display()))?;

        let new = match Dat::open(out_path) {
            Ok(d) => d,
            Err(e) => {
                let _ = fs::remove_file(out_path);
                bail!("patched backup failed to re-parse ({e}); nothing written");
            }
        };

        let want: BTreeMap<String, Vec<u8>> = self
            .raw_blocks
            .iter()
            .map(|(g, old)| {
                let expected = blocks.get(g).cloned().unwrap_or_else(|| old.data.clone());
                (g.clone(), expected)
            })
            .collect();

        if new.blocks() != want
            || new.vin != self.vin
            || new.ecu_id != self.ecu_id
            || new.cafds != self.cafds
            || new.ts != self.ts
        {
            let _ = fs::remove_file(out_path);
            bail!("patched backup does not round-trip; nothing written");
        }
        Ok(())
    }
}

/// Convenience alias for [`Dat::open`].
pub fn open_dat(path: impl AsRef<Path>) -> Result<Dat> {
    Dat::open(path)
}

/// Convenience alias for [`Dat::save_as`].
pub fn write_dat(
    src: &Dat,
    out_path: impl AsRef<Path>,
    blocks: &BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    src.save_as(out_path, blocks)
}
