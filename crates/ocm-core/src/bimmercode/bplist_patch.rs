//! iOS BimmerCode `.cod` (NSKeyedArchiver binary plist) reader and byte-exact in-place patcher.
//!
//! A `.cod` file is a binary plist (`bplist00`) archiving BimmerCode's `CodingSession`.
//! `bplist_data_locations` parses the 32-byte trailer and offset table directly to locate the
//! exact byte range of every `0x4n` data object in `$objects`, allowing edits to overwrite only
//! the modified coding block payloads in place while leaving every other byte (including the
//! SYSTEM signature block) identical to the source backup.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{Local, TimeZone};
use plist::Value;
use regex::Regex;

/// Filename pattern for iOS BimmerCode backups: `<ECU>-<VIN>-<unix_time>[-tag].cod`.
pub fn cod_filename_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?P<ecu>[0-9A-F]+)-(?P<vin>[A-Z0-9]{17})-(?P<ts>\d{9,})(?:-(?P<tag>[^.]*))?\.cod$")
            .expect("valid iOS .cod filename regex")
    })
}

/// Parsed iOS BimmerCode `.cod` backup.
#[derive(Debug, Clone)]
pub struct Cod {
    pub path: PathBuf,
    pub vin: String,
    pub ecu_id: String,
    pub diag: u32,
    pub cafd: String,
    pub ver: String,
    /// All `(cafd_id, version)` pairs listed in the backup (primary first).
    pub cafds: Vec<(String, String)>,
    /// Map of uppercase 4-hex datagroup address (e.g. `"3221"`) -> index in `$objects`.
    pub block_obj: BTreeMap<String, usize>,
    /// Original raw bytes of each coding block keyed by datagroup address.
    raw_blocks: BTreeMap<String, Vec<u8>>,
    /// Unix timestamp parsed from filename (0 if unavailable).
    pub ts: i64,
}

impl Cod {
    pub const PLATFORM: &'static str = "iOS";

    /// Open and parse an iOS `.cod` NSKeyedArchiver binary plist.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let raw = fs::read(&path)
            .with_context(|| format!("failed to read iOS backup {}", path.display()))?;
        Self::from_bytes(path, &raw)
    }

    /// Parse an iOS `.cod` backup from raw bytes, associating it with `path`.
    pub fn from_bytes(path: PathBuf, raw: &[u8]) -> Result<Self> {
        let pl = Value::from_reader(Cursor::new(raw))
            .with_context(|| format!("failed to parse binary plist {}", path.display()))?;
        let top_dict = pl
            .as_dictionary()
            .ok_or_else(|| anyhow!("plist root is not a dictionary"))?;
        let objs = top_dict
            .get("$objects")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("missing $objects array in NSKeyedArchiver plist"))?;
        let top_tbl = top_dict
            .get("$top")
            .and_then(Value::as_dictionary)
            .ok_or_else(|| anyhow!("missing $top dictionary"))?;
        let root_uid = top_tbl
            .get("root")
            .and_then(Value::as_uid)
            .ok_or_else(|| anyhow!("missing $top.root UID"))?
            .get() as usize;

        let root = objs
            .get(root_uid)
            .and_then(Value::as_dictionary)
            .ok_or_else(|| anyhow!("$top.root does not point to a dictionary"))?;

        let ecu = deref_dict(objs, root.get("codingECU"))
            .ok_or_else(|| anyhow!("missing codingECU dictionary"))?;
        let cd = deref_dict(objs, root.get("codingData"))
            .ok_or_else(|| anyhow!("missing codingData dictionary"))?;
        let ident = deref_str(objs, cd.get("CAFDIdentifier"))
            .ok_or_else(|| anyhow!("missing codingData.CAFDIdentifier string"))?;
        if ident.len() < 14 {
            bail!("CAFDIdentifier too short: {ident:?}");
        }
        let cafd = ident[0..8].to_ascii_uppercase();
        let main_v = u8::from_str_radix(&ident[8..10], 16)
            .with_context(|| format!("invalid main version hex in CAFDIdentifier {ident:?}"))?;
        let sub_v = u8::from_str_radix(&ident[10..12], 16)
            .with_context(|| format!("invalid sub version hex in CAFDIdentifier {ident:?}"))?;
        let patch_v = u8::from_str_radix(&ident[12..14], 16)
            .with_context(|| format!("invalid patch version hex in CAFDIdentifier {ident:?}"))?;
        let ver = format!("{main_v:03}_{sub_v:03}_{patch_v:03}");

        let vin = deref_str(objs, root.get("VIN"))
            .ok_or_else(|| anyhow!("missing VIN string"))?
            .to_string();
        let ecu_id = deref_str(objs, ecu.get("identifier"))
            .ok_or_else(|| anyhow!("missing codingECU.identifier string"))?
            .to_string();
        let diag = value_as_u32(ecu.get("address"))
            .ok_or_else(|| anyhow!("missing codingECU.address integer"))?;

        // Multi-CAFD ECUs (BDC, ACSM, FZD): identifiers.CAFD may be an NSArray or a single dict.
        let mut cafds: Vec<(String, String)> = Vec::new();
        if let Some(idents) = deref_dict(objs, ecu.get("identifiers")) {
            if let Some(cafd_node) = deref_dict(objs, idents.get("CAFD")) {
                let items: Vec<&plist::Dictionary> =
                    if let Some(arr) = cafd_node.get("NS.objects").and_then(Value::as_array) {
                        arr.iter()
                            .filter_map(|u| deref_dict(objs, Some(u)))
                            .collect()
                    } else {
                        vec![cafd_node]
                    };
                for x in items {
                    if let (Some(id), Some(m), Some(s), Some(p)) = (
                        value_as_u32(x.get("identifier")),
                        value_as_u32(x.get("mainVersion")),
                        value_as_u32(x.get("subVersion")),
                        value_as_u32(x.get("patchVersion")),
                    ) {
                        let cv = (format!("{id:08X}"), format!("{m:03}_{s:03}_{p:03}"));
                        if !cafds.contains(&cv) {
                            cafds.push(cv);
                        }
                    }
                }
            }
        }
        let primary = (cafd.clone(), ver.clone());
        if !cafds.contains(&primary) {
            cafds.insert(0, primary);
        }

        let blocks_holder = deref_dict(objs, cd.get("mutableCodingDataBlocks"))
            .ok_or_else(|| anyhow!("missing codingData.mutableCodingDataBlocks"))?;
        let block_uids = blocks_holder
            .get("NS.objects")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("missing mutableCodingDataBlocks.NS.objects array"))?;

        let mut block_obj = BTreeMap::new();
        let mut raw_blocks = BTreeMap::new();
        for u in block_uids {
            let b = deref_dict(objs, Some(u))
                .ok_or_else(|| anyhow!("block entry is not a dictionary"))?;
            let addr = value_as_u32(b.get("blockAddress"))
                .ok_or_else(|| anyhow!("block entry missing blockAddress"))?;
            let data_uid = b
                .get("data")
                .and_then(Value::as_uid)
                .ok_or_else(|| anyhow!("block entry missing data UID"))?
                .get() as usize;
            let data = objs
                .get(data_uid)
                .and_then(Value::as_data)
                .ok_or_else(|| anyhow!("block data UID {data_uid} does not point to data"))?;
            let key = format!("{addr:04X}");
            block_obj.insert(key.clone(), data_uid);
            raw_blocks.insert(key, data.to_vec());
        }

        let ts = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|name| cod_filename_regex().captures(name))
            .and_then(|caps| caps.name("ts"))
            .and_then(|m| m.as_str().parse::<i64>().ok())
            .unwrap_or(0);

        Ok(Self {
            path,
            vin,
            ecu_id,
            diag,
            cafd,
            ver,
            cafds,
            block_obj,
            raw_blocks,
            ts,
        })
    }

    /// Return a mutable copy of all coding blocks (`group_hex -> bytes`).
    pub fn blocks(&self) -> BTreeMap<String, Vec<u8>> {
        self.raw_blocks.clone()
    }

    /// Whether this backup holds a block for `addr` (uppercase 4-hex datagroup address).
    pub fn has_block(&self, addr: &str) -> bool {
        self.block_obj.contains_key(addr)
    }

    /// Human-readable timestamp (`YYYY-MM-DD HH:MM`), or `"?"` if unknown.
    pub fn when(&self) -> String {
        format_timestamp(self.ts)
    }

    /// Copy the original `.cod` file and overwrite ONLY the modified block `data` payloads in
    /// place (same length), then re-parse and verify the resulting plist equals the source plist
    /// with only those data objects replaced.
    pub fn save_as(
        &self,
        out_path: impl AsRef<Path>,
        blocks: &BTreeMap<String, Vec<u8>>,
    ) -> Result<()> {
        let out_path = out_path.as_ref();
        let orig_raw = fs::read(&self.path)
            .with_context(|| format!("failed to read source backup {}", self.path.display()))?;
        let mut raw = orig_raw.clone();
        let locs = bplist_data_locations(&raw)?;

        for (g, data) in blocks {
            let obj_idx = *self
                .block_obj
                .get(g)
                .ok_or_else(|| anyhow!("unknown coding block {g}"))?;
            let old = self
                .raw_blocks
                .get(g)
                .ok_or_else(|| anyhow!("missing original bytes for block {g}"))?;
            if data.len() != old.len() {
                bail!("block {g} changed length (expected {}, got {})", old.len(), data.len());
            }
            if data == old {
                continue;
            }
            let &(start, length) = locs
                .get(&obj_idx)
                .ok_or_else(|| anyhow!("block {g}: object {obj_idx} not found in bplist data locations"))?;
            if length != old.len() || start + length > raw.len() || &raw[start..start + length] != old.as_slice() {
                bail!("block {g}: data not where expected in binary plist");
            }
            raw[start..start + length].copy_from_slice(data);
        }

        fs::write(out_path, &raw)
            .with_context(|| format!("failed to write patched backup {}", out_path.display()))?;

        // Re-parse verification: the written plist must equal the source plist with ONLY these
        // data objects replaced.
        let mut expect = Value::from_reader(Cursor::new(&orig_raw))
            .context("failed to re-parse source plist for verification")?;
        if let Some(objs) = expect
            .as_dictionary_mut()
            .and_then(|d| d.get_mut("$objects"))
            .and_then(Value::as_array_mut)
        {
            for (g, data) in blocks {
                let obj_idx = self.block_obj[g];
                objs[obj_idx] = Value::Data(data.clone());
            }
        }
        let written_raw = fs::read(out_path)
            .with_context(|| format!("failed to re-read patched backup {}", out_path.display()))?;
        let actual = match Value::from_reader(Cursor::new(&written_raw)) {
            Ok(v) => v,
            Err(e) => {
                let _ = fs::remove_file(out_path);
                bail!("patched backup failed to re-parse ({e}); nothing written");
            }
        };
        if actual != expect {
            let _ = fs::remove_file(out_path);
            bail!("patched backup does not round-trip; nothing written");
        }
        Ok(())
    }
}

/// Parse a `bplist00` binary plist's 32-byte trailer and offset table to map each `$objects`
/// array index whose marker nibble is `0x40..=0x4F` (data object) to its exact
/// `(payload_offset, payload_len)` byte range in `raw`.
pub fn bplist_data_locations(raw: &[u8]) -> Result<HashMap<usize, (usize, usize)>> {
    if raw.len() < 40 || &raw[..8] != b"bplist00" {
        bail!("not a binary plist");
    }
    let tr = &raw[raw.len() - 32..];
    let off_size = tr[6] as usize;
    let ref_size = tr[7] as usize;
    if !(1..=8).contains(&off_size) || !(1..=8).contains(&ref_size) {
        bail!("invalid bplist offset/ref size ({off_size}, {ref_size})");
    }
    let n_obj = u64::from_be_bytes(tr[8..16].try_into().unwrap()) as usize;
    let top = u64::from_be_bytes(tr[16..24].try_into().unwrap()) as usize;
    let table = u64::from_be_bytes(tr[24..32].try_into().unwrap()) as usize;

    let table_end = table
        .checked_add(
            n_obj
                .checked_mul(off_size)
                .ok_or_else(|| anyhow!("bplist offset table size overflow"))?,
        )
        .ok_or_else(|| anyhow!("bplist offset table end overflow"))?;
    if table_end > raw.len() - 32 {
        bail!("bplist offset table extends past trailer");
    }
    if top >= n_obj {
        bail!("bplist top object index {top} out of bounds (n_obj={n_obj})");
    }

    let mut offs = Vec::with_capacity(n_obj);
    for k in 0..n_obj {
        let s = table + k * off_size;
        let off = read_be_uint(&raw[s..s + off_size])?;
        if off >= table {
            bail!("bplist object {k} offset {off} out of bounds");
        }
        offs.push(off);
    }

    let top_pos = offs[top];
    let top_mk = raw[top_pos];
    if top_mk >> 4 != 0xD {
        bail!("top object is not a dict (marker 0x{top_mk:02X})");
    }
    let (n, s) = length_at(raw, top_pos, top_mk & 0xF)?;
    let keys = read_refs(raw, s, n, ref_size)?;
    let vals_pos = s
        .checked_add(n.checked_mul(ref_size).ok_or_else(|| anyhow!("ref array overflow"))?)
        .ok_or_else(|| anyhow!("dict values offset overflow"))?;
    let vals = read_refs(raw, vals_pos, n, ref_size)?;

    let mut objs_ref = None;
    for (k_ref, v_ref) in keys.into_iter().zip(vals.into_iter()) {
        if ascii_at(raw, &offs, k_ref)?.as_deref() == Some("$objects") {
            objs_ref = Some(v_ref);
            break;
        }
    }
    let objs_ref = objs_ref.ok_or_else(|| anyhow!("$objects key not found in top dict"))?;
    let objs_pos = *offs
        .get(objs_ref)
        .ok_or_else(|| anyhow!("$objects ref {objs_ref} out of bounds"))?;
    let objs_mk = raw[objs_pos];
    if objs_mk >> 4 != 0xA {
        bail!("$objects is not an array (marker 0x{objs_mk:02X})");
    }
    let (n_elems, elems_pos) = length_at(raw, objs_pos, objs_mk & 0xF)?;
    let elem_refs = read_refs(raw, elems_pos, n_elems, ref_size)?;

    let mut out = HashMap::new();
    for (i, objnum) in elem_refs.into_iter().enumerate() {
        let q = *offs
            .get(objnum)
            .ok_or_else(|| anyhow!("$objects[{i}] ref {objnum} out of bounds"))?;
        let mk = raw[q];
        if mk >> 4 == 0x4 {
            let (ln, ds) = length_at(raw, q, mk & 0xF)?;
            let end = ds
                .checked_add(ln)
                .ok_or_else(|| anyhow!("data object length overflow"))?;
            if end > table {
                bail!("data object at $objects[{i}] extends past offset table");
            }
            out.insert(i, (ds, ln));
        }
    }
    Ok(out)
}

fn read_be_uint(bytes: &[u8]) -> Result<usize> {
    if bytes.is_empty() || bytes.len() > 8 {
        bail!("unsupported big-endian integer width: {}", bytes.len());
    }
    let mut val: u64 = 0;
    for &b in bytes {
        val = (val << 8) | (b as u64);
    }
    usize::try_from(val).map_err(|_| anyhow!("integer value {val} exceeds usize"))
}

fn length_at(raw: &[u8], pos: usize, low: u8) -> Result<(usize, usize)> {
    if low != 0xF {
        return Ok((low as usize, pos + 1));
    }
    let m = *raw
        .get(pos + 1)
        .ok_or_else(|| anyhow!("truncated extended length marker at {pos}"))?;
    if m >> 4 != 0x1 {
        bail!("expected integer marker (0x1k) for extended length, got 0x{m:02X}");
    }
    let exp = (m & 0xF) as u32;
    let nb = 1usize
        .checked_shl(exp)
        .ok_or_else(|| anyhow!("extended length exponent overflow: {exp}"))?;
    let start = pos + 2;
    let end = start
        .checked_add(nb)
        .ok_or_else(|| anyhow!("extended length bounds overflow"))?;
    if end > raw.len() {
        bail!("truncated extended length value at {pos}");
    }
    let len = if nb == 16 {
        // bplist allows 16-byte big-endian signed integers; lengths fit in low 8 bytes.
        if raw[start..start + 8].iter().any(|&b| b != 0) {
            bail!("16-byte extended length exceeds usize");
        }
        read_be_uint(&raw[start + 8..end])?
    } else {
        read_be_uint(&raw[start..end])?
    };
    Ok((len, end))
}

fn read_refs(raw: &[u8], pos: usize, count: usize, ref_size: usize) -> Result<Vec<usize>> {
    let total = count
        .checked_mul(ref_size)
        .ok_or_else(|| anyhow!("ref list size overflow"))?;
    let end = pos
        .checked_add(total)
        .ok_or_else(|| anyhow!("ref list end overflow"))?;
    if end > raw.len() {
        bail!("truncated bplist ref list at {pos}");
    }
    let mut out = Vec::with_capacity(count);
    for k in 0..count {
        let s = pos + k * ref_size;
        out.push(read_be_uint(&raw[s..s + ref_size])?);
    }
    Ok(out)
}

fn ascii_at(raw: &[u8], offs: &[usize], objnum: usize) -> Result<Option<String>> {
    let p = *offs
        .get(objnum)
        .ok_or_else(|| anyhow!("string ref {objnum} out of bounds"))?;
    let mk = *raw
        .get(p)
        .ok_or_else(|| anyhow!("string offset {p} out of bounds"))?;
    if mk >> 4 != 0x5 {
        return Ok(None);
    }
    let (n, s) = length_at(raw, p, mk & 0xF)?;
    let end = s.checked_add(n).ok_or_else(|| anyhow!("string length overflow"))?;
    if end > raw.len() {
        bail!("truncated ASCII string at {p}");
    }
    Ok(Some(String::from_utf8_lossy(&raw[s..end]).into_owned()))
}

fn deref<'a>(objs: &'a [Value], val: Option<&'a Value>) -> Option<&'a Value> {
    let v = val?;
    if let Some(uid) = v.as_uid() {
        objs.get(uid.get() as usize)
    } else {
        Some(v)
    }
}

fn deref_dict<'a>(objs: &'a [Value], val: Option<&'a Value>) -> Option<&'a plist::Dictionary> {
    deref(objs, val)?.as_dictionary()
}

fn deref_str<'a>(objs: &'a [Value], val: Option<&'a Value>) -> Option<&'a str> {
    deref(objs, val)?.as_string()
}

fn value_as_u32(val: Option<&Value>) -> Option<u32> {
    let v = val?;
    if let Some(u) = v.as_unsigned_integer() {
        u32::try_from(u).ok()
    } else if let Some(s) = v.as_signed_integer() {
        u32::try_from(s).ok()
    } else {
        None
    }
}

pub(crate) fn format_timestamp(ts: i64) -> String {
    if ts == 0 {
        return "?".to_string();
    }
    match Local.timestamp_opt(ts, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M").to_string(),
        None => "?".to_string(),
    }
}
