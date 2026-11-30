//! Structured `appinfo.vdf` binary parser supporting Steam v27, v28, and v29.
//!
//! Walks the exact binary record table (zero heuristic byte scanning), resolves
//! v29 64-bit string tables, enforces `MAX_DEPTH` recursion limits, and caches
//! parsed files in memory keyed by `(path, mtime)`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use parking_lot::Mutex;

pub const MAGIC_V27: u32 = 0x0756_4427;
pub const MAGIC_V28: u32 = 0x0756_4428;
pub const MAGIC_V29: u32 = 0x0756_4429;
pub const MAX_DEPTH: usize = 64;
const MAX_STRING_TABLE_ENTRIES: usize = 2_000_000;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AppDepotInfo {
    pub id: u32,
    pub oslist: Option<String>,
    pub gid: Option<String>,
    pub size: Option<u64>,
    pub shared: bool,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub dlcappid: Option<u32>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct AppConfigInfo {
    pub name: Option<String>,
    pub installdir: Option<String>,
    pub parent_appid: Option<u32>,
    pub build_id: Option<u32>,
    pub oslist: Option<String>,
}

#[derive(Debug, Clone)]
pub enum AppValue {
    Section(Vec<(String, AppValue)>),
    String(String),
    Int32(i32),
    Float32(f32),
    Pointer(u32),
    Color(u32),
    UInt64(u64),
    Int64(i64),
}

#[derive(Debug, thiserror::Error)]
pub enum AppInfoError {
    #[error("file too short for appinfo header")]
    FileTooShort,
    #[error("unsupported appinfo.vdf magic 0x{0:08x}")]
    UnsupportedMagic(u32),
    #[error("app {0} not found in appinfo.vdf cache")]
    AppNotFound(u32),
    #[error("binary parsing error at offset 0x{0:x}")]
    ParseError(usize),
    #[error("appinfo nesting exceeds maximum depth ({0})")]
    MaxDepthExceeded(usize),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

fn read_u32_le(data: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let arr: [u8; 4] = data.get(off..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(arr))
}

fn read_i32_le(data: &[u8], off: usize) -> Option<i32> {
    let end = off.checked_add(4)?;
    let arr: [u8; 4] = data.get(off..end)?.try_into().ok()?;
    Some(i32::from_le_bytes(arr))
}

fn read_f32_le(data: &[u8], off: usize) -> Option<f32> {
    let end = off.checked_add(4)?;
    let arr: [u8; 4] = data.get(off..end)?.try_into().ok()?;
    Some(f32::from_le_bytes(arr))
}

fn read_u64_le(data: &[u8], off: usize) -> Option<u64> {
    let end = off.checked_add(8)?;
    let arr: [u8; 8] = data.get(off..end)?.try_into().ok()?;
    Some(u64::from_le_bytes(arr))
}

fn read_i64_le(data: &[u8], off: usize) -> Option<i64> {
    let end = off.checked_add(8)?;
    let arr: [u8; 8] = data.get(off..end)?.try_into().ok()?;
    Some(i64::from_le_bytes(arr))
}

pub struct AppInfoReader {
    data: Vec<u8>,
    uses_string_table: bool,
    string_table: Vec<String>,
    /// `appid -> (vdf_start_offset, vdf_end_offset)`
    index: HashMap<u32, (usize, usize)>,
}

impl AppInfoReader {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, AppInfoError> {
        let data = std::fs::read(path)?;
        Self::from_bytes(data)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<Self, AppInfoError> {
        if data.len() < 8 {
            return Err(AppInfoError::FileTooShort);
        }

        let magic = read_u32_le(&data, 0).ok_or(AppInfoError::FileTooShort)?;
        let (records_start, record_header_len, uses_string_table, string_table, records_limit) =
            match magic {
                MAGIC_V29 => {
                    if data.len() < 16 {
                        return Err(AppInfoError::FileTooShort);
                    }
                    let str_off_u64 = read_u64_le(&data, 8).ok_or(AppInfoError::FileTooShort)?;
                    let str_off = usize::try_from(str_off_u64).unwrap_or(data.len());
                    let table = parse_string_table(&data, str_off)?;
                    let limit = str_off.min(data.len());
                    (16usize, 60usize, true, table, limit)
                }
                MAGIC_V28 => (8usize, 60usize, false, Vec::new(), data.len()),
                MAGIC_V27 => (8usize, 40usize, false, Vec::new(), data.len()),
                other => return Err(AppInfoError::UnsupportedMagic(other)),
            };

        let mut index = HashMap::new();
        let mut pos = records_start;
        while pos + 4 <= records_limit {
            let appid = read_u32_le(&data, pos).ok_or(AppInfoError::ParseError(pos))?;
            if appid == 0 {
                break;
            }
            let size = read_u32_le(&data, pos + 4).ok_or(AppInfoError::ParseError(pos + 4))? as usize;
            let body_start = pos
                .checked_add(8)
                .ok_or(AppInfoError::ParseError(pos))?;
            let record_end = body_start
                .checked_add(size)
                .ok_or(AppInfoError::ParseError(pos))?;
            if record_end > records_limit {
                break;
            }
            let vdf_start = body_start
                .checked_add(record_header_len)
                .ok_or(AppInfoError::ParseError(pos))?;
            if vdf_start <= record_end {
                index.insert(appid, (vdf_start, record_end));
            }
            pos = record_end;
        }

        Ok(Self {
            data,
            uses_string_table,
            string_table,
            index,
        })
    }

    pub fn app_count(&self) -> usize {
        self.index.len()
    }

    /// Parses the raw KeyValues tree under `"appinfo"` for an AppID.
    pub fn get_app_tree(&self, appid: u32) -> Result<Vec<(String, AppValue)>, AppInfoError> {
        let &(start, end) = self
            .index
            .get(&appid)
            .ok_or(AppInfoError::AppNotFound(appid))?;
        let mut off = start;
        let tree = if self.uses_string_table {
            parse_bkv_nodes(&self.data, Some(&self.string_table), &mut off, end, 0)?
        } else {
            parse_bkv_nodes(&self.data, None, &mut off, end, 0)?
        };
        for (k, v) in tree {
            if k.eq_ignore_ascii_case("appinfo") {
                if let AppValue::Section(children) = v {
                    return Ok(children);
                }
            }
        }
        Ok(Vec::new())
    }

    /// Extracts public depots for an AppID (handling `config/oslist`, `manifests/public/{gid,size}`,
    /// and `depotfromapp`/`sharedinstall`).
    pub fn get_depots(&self, appid: u32) -> Result<Vec<AppDepotInfo>, AppInfoError> {
        let tree = self.get_app_tree(appid)?;
        let mut out = Vec::new();

        if let Some(AppValue::Section(depot_items)) = find_child(&tree, "depots") {
            for (k, v) in depot_items {
                let Ok(depot_id) = k.parse::<u32>() else {
                    continue;
                };
                let AppValue::Section(fields) = v else {
                    continue;
                };

                // oslist & language live inside depot -> config (fallback direct)
                let cfg_sec = find_child(fields, "config").and_then(AppValue::as_section);
                let oslist = cfg_sec
                    .and_then(|cfg| find_child(cfg, "oslist"))
                    .and_then(AppValue::as_string_cow)
                    .or_else(|| find_child(fields, "oslist").and_then(AppValue::as_string_cow));
                let language = cfg_sec
                    .and_then(|cfg| find_child(cfg, "language"))
                    .and_then(AppValue::as_string_cow);
                let dlcappid = find_child(fields, "dlcappid").and_then(AppValue::as_u32);

                let shared = find_child(fields, "depotfromapp").is_some()
                    || find_child(fields, "sharedinstall").is_some();

                let mut gid = None;
                let mut size = None;
                if let Some(AppValue::Section(manifests)) = find_child(fields, "manifests") {
                    match find_child(manifests, "public") {
                        Some(AppValue::String(g)) => gid = Some(g.clone()),
                        Some(AppValue::Section(pub_sec)) => {
                            gid = find_child(pub_sec, "gid").and_then(AppValue::as_string_cow);
                            size = find_child(pub_sec, "size")
                                .and_then(AppValue::as_u64);
                        }
                        _ => {}
                    }
                }
                if size.is_none() {
                    size = find_child(fields, "maxsize").and_then(AppValue::as_u64);
                }

                out.push(AppDepotInfo {
                    id: depot_id,
                    oslist,
                    gid,
                    size,
                    shared,
                    language,
                    dlcappid,
                });
            }
        }

        out.sort_unstable_by_key(|d| d.id);
        Ok(out)
    }

    pub fn get_depot_ids(&self, appid: u32) -> Vec<u32> {
        self.get_depots(appid)
            .map(|ds| ds.into_iter().map(|d| d.id).collect())
            .unwrap_or_default()
    }

    /// Extracts `name`, `installdir`, `parent_appid`, and public `build_id`.
    pub fn get_config(&self, appid: u32) -> Option<AppConfigInfo> {
        let tree = self.get_app_tree(appid).ok()?;
        let mut info = AppConfigInfo::default();

        if let Some(AppValue::Section(common)) = find_child(&tree, "common") {
            info.name = find_child(common, "name").and_then(AppValue::as_string_cow);
            info.parent_appid = find_child(common, "parent").and_then(AppValue::as_u32);
            info.oslist = find_child(common, "oslist").and_then(AppValue::as_string_cow);
        }
        if info.parent_appid.is_none() {
            if let Some(AppValue::Section(ext)) = find_child(&tree, "extended") {
                info.parent_appid = find_child(ext, "parent").and_then(AppValue::as_u32);
            }
        }
        if let Some(AppValue::Section(cfg)) = find_child(&tree, "config") {
            info.installdir = find_child(cfg, "installdir").and_then(AppValue::as_string_cow);
        }
        if let Some(AppValue::Section(depots)) = find_child(&tree, "depots") {
            if let Some(AppValue::Section(branches)) = find_child(depots, "branches") {
                if let Some(AppValue::Section(public)) = find_child(branches, "public") {
                    info.build_id = find_child(public, "buildid").and_then(AppValue::as_u32);
                }
            }
        }

        Some(info)
    }

    pub fn get_name(&self, appid: u32) -> Option<String> {
        self.get_config(appid).and_then(|c| c.name)
    }

    pub fn get_public_buildid(&self, appid: u32) -> Option<u32> {
        self.get_config(appid).and_then(|c| c.build_id)
    }

    /// Extracts parent AppID if this is a DLC or expansion (checks `common` and `extended`).
    pub fn get_parent(&self, appid: u32) -> Option<u32> {
        self.get_config(appid).and_then(|c| c.parent_appid)
    }

    /// Returns list of DLC AppIDs associated with this app.
    pub fn get_dlcs(&self, appid: u32) -> Vec<u32> {
        let mut dlcs = Vec::new();
        if let Ok(tree) = self.get_app_tree(appid) {
            if let Some(AppValue::Section(fields)) = find_child(&tree, "extended") {
                if let Some(s) = find_child(fields, "listofdlc").and_then(AppValue::as_string_cow) {
                    for part in s.split(',') {
                        if let Ok(dlc_id) = part.trim().parse::<u32>() {
                            if dlc_id > 0 {
                                dlcs.push(dlc_id);
                            }
                        }
                    }
                }
            }
        }
        dlcs
    }
}

impl AppValue {
    fn as_section(&self) -> Option<&[(String, AppValue)]> {
        match self {
            AppValue::Section(s) => Some(s),
            _ => None,
        }
    }

    fn as_string_cow(&self) -> Option<String> {
        match self {
            AppValue::String(s) => Some(s.clone()),
            AppValue::Int32(n) => Some(n.to_string()),
            AppValue::UInt64(n) => Some(n.to_string()),
            AppValue::Int64(n) => Some(n.to_string()),
            _ => None,
        }
    }

    fn as_u32(&self) -> Option<u32> {
        match self {
            AppValue::Int32(n) => u32::try_from(*n).ok(),
            AppValue::UInt64(n) => u32::try_from(*n).ok(),
            AppValue::Int64(n) => u32::try_from(*n).ok(),
            AppValue::String(s) => s.trim().parse::<u32>().ok(),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            AppValue::Int32(n) => u64::try_from(*n).ok(),
            AppValue::UInt64(n) => Some(*n),
            AppValue::Int64(n) => u64::try_from(*n).ok(),
            AppValue::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        }
    }
}

fn parse_string_table(data: &[u8], str_off: usize) -> Result<Vec<String>, AppInfoError> {
    let Some(mut off) = str_off.checked_add(4) else {
        return Ok(Vec::new());
    };
    if str_off == 0 || off > data.len() {
        return Ok(Vec::new());
    }
    let count = read_u32_le(data, str_off).ok_or(AppInfoError::ParseError(str_off))? as usize;
    let capped = count.min(MAX_STRING_TABLE_ENTRIES);
    let mut table = Vec::with_capacity(capped.min(65_536));
    for _ in 0..capped {
        if off >= data.len() {
            break;
        }
        let Some(pos) = data[off..].iter().position(|&b| b == 0) else {
            break;
        };
        table.push(String::from_utf8_lossy(&data[off..off + pos]).into_owned());
        off += pos + 1;
    }
    Ok(table)
}

fn find_child<'a>(items: &'a [(String, AppValue)], name: &str) -> Option<&'a AppValue> {
    items
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

fn read_cstr(data: &[u8], off: &mut usize, end: usize) -> Result<String, AppInfoError> {
    let slice = data.get(*off..end).ok_or(AppInfoError::ParseError(*off))?;
    let stop = slice
        .iter()
        .position(|&b| b == 0)
        .ok_or(AppInfoError::ParseError(*off))?;
    let val = String::from_utf8_lossy(&slice[..stop]).into_owned();
    *off += stop + 1;
    Ok(val)
}

fn parse_bkv_nodes(
    d: &[u8],
    string_table: Option<&[String]>,
    off: &mut usize,
    end: usize,
    depth: usize,
) -> Result<Vec<(String, AppValue)>, AppInfoError> {
    if depth > MAX_DEPTH {
        return Err(AppInfoError::MaxDepthExceeded(MAX_DEPTH));
    }
    let mut out = Vec::new();
    while *off < end {
        let t = d[*off];
        *off += 1;
        if t == 0x08 || t == 0x0B {
            return Ok(out);
        }

        let key = if let Some(names) = string_table {
            let Some(idx_u32) = read_u32_le(d, *off) else {
                return Ok(out);
            };
            *off += 4;
            let idx = idx_u32 as usize;
            names
                .get(idx)
                .cloned()
                .unwrap_or_else(|| format!("?{idx}"))
        } else {
            read_cstr(d, off, end)?
        };

        match t {
            0x00 => {
                let kids = parse_bkv_nodes(d, string_table, off, end, depth + 1)?;
                out.push((key, AppValue::Section(kids)));
            }
            0x01 => {
                let val = read_cstr(d, off, end)?;
                out.push((key, AppValue::String(val)));
            }
            0x02 => {
                let val = read_i32_le(d, *off).ok_or(AppInfoError::ParseError(*off))?;
                *off += 4;
                out.push((key, AppValue::Int32(val)));
            }
            0x03 => {
                let val = read_f32_le(d, *off).ok_or(AppInfoError::ParseError(*off))?;
                *off += 4;
                out.push((key, AppValue::Float32(val)));
            }
            0x04 => {
                let val = read_u32_le(d, *off).ok_or(AppInfoError::ParseError(*off))?;
                *off += 4;
                out.push((key, AppValue::Pointer(val)));
            }
            0x05 => {
                // UTF-16LE wide string (2-byte null terminated)
                let mut units = Vec::new();
                while *off + 2 <= end {
                    let u = u16::from_le_bytes([d[*off], d[*off + 1]]);
                    *off += 2;
                    if u == 0 {
                        break;
                    }
                    units.push(u);
                }
                out.push((key, AppValue::String(String::from_utf16_lossy(&units))));
            }
            0x06 => {
                let val = read_u32_le(d, *off).ok_or(AppInfoError::ParseError(*off))?;
                *off += 4;
                out.push((key, AppValue::Color(val)));
            }
            0x07 => {
                let val = read_u64_le(d, *off).ok_or(AppInfoError::ParseError(*off))?;
                *off += 8;
                out.push((key, AppValue::UInt64(val)));
            }
            0x0A => {
                let val = read_i64_le(d, *off).ok_or(AppInfoError::ParseError(*off))?;
                *off += 8;
                out.push((key, AppValue::Int64(val)));
            }
            _ => return Err(AppInfoError::ParseError(*off - 1)),
        }
    }
    Ok(out)
}

/// Process-wide mtime-invalidated cache for `appinfo.vdf` so frequent lookups avoid re-reading disk.
struct CachedEntry {
    mtime: SystemTime,
    reader: Arc<AppInfoReader>,
}

fn global_cache() -> &'static Mutex<HashMap<PathBuf, CachedEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Opens (or reuses cached) `AppInfoReader` for `path`, automatically refreshing on file mtime change.
pub fn open_cached<P: AsRef<Path>>(path: P) -> Result<Arc<AppInfoReader>, AppInfoError> {
    let p = path.as_ref();
    let mtime = std::fs::metadata(p)?.modified()?;
    {
        let cache = global_cache().lock();
        if let Some(entry) = cache.get(p) {
            if entry.mtime == mtime {
                return Ok(Arc::clone(&entry.reader));
            }
        }
    }

    let reader = Arc::new(AppInfoReader::open(p)?);
    let mut cache = global_cache().lock();
    cache.insert(
        p.to_path_buf(),
        CachedEntry {
            mtime,
            reader: Arc::clone(&reader),
        },
    );
    Ok(reader)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_v29_appinfo_record() {
        // Build a synthetic v29 appinfo.vdf with 1 app (appid=400)
        let strings = [
            "appinfo",
            "appid",
            "common",
            "name",
            "config",
            "installdir",
            "oslist",
            "depots",
            "401",
            "manifests",
            "public",
            "gid",
            "size",
            "branches",
            "buildid",
        ];

        let mut vdf = Vec::new();
        // Section "appinfo" (idx 0)
        vdf.push(0x00);
        vdf.extend_from_slice(&0u32.to_le_bytes());
        // Int32 "appid" (idx 1) = 400
        vdf.push(0x02);
        vdf.extend_from_slice(&1u32.to_le_bytes());
        vdf.extend_from_slice(&400i32.to_le_bytes());
        // Section "common" (idx 2)
        vdf.push(0x00);
        vdf.extend_from_slice(&2u32.to_le_bytes());
        vdf.push(0x01);
        vdf.extend_from_slice(&3u32.to_le_bytes());
        vdf.extend_from_slice(b"Portal\0");
        vdf.push(0x08);
        // Section "config" (idx 4)
        vdf.push(0x00);
        vdf.extend_from_slice(&4u32.to_le_bytes());
        vdf.push(0x01);
        vdf.extend_from_slice(&5u32.to_le_bytes());
        vdf.extend_from_slice(b"Portal\0");
        vdf.push(0x08);
        // Section "depots" (idx 7)
        vdf.push(0x00);
        vdf.extend_from_slice(&7u32.to_le_bytes());
        // Depot "401" (idx 8)
        vdf.push(0x00);
        vdf.extend_from_slice(&8u32.to_le_bytes());
        // config -> oslist = macos
        vdf.push(0x00);
        vdf.extend_from_slice(&4u32.to_le_bytes());
        vdf.push(0x01);
        vdf.extend_from_slice(&6u32.to_le_bytes());
        vdf.extend_from_slice(b"macos\0");
        vdf.push(0x08);
        // manifests -> public -> gid/size
        vdf.push(0x00);
        vdf.extend_from_slice(&9u32.to_le_bytes());
        vdf.push(0x00);
        vdf.extend_from_slice(&10u32.to_le_bytes());
        vdf.push(0x01);
        vdf.extend_from_slice(&11u32.to_le_bytes());
        vdf.extend_from_slice(b"987654321\0");
        vdf.push(0x01);
        vdf.extend_from_slice(&12u32.to_le_bytes());
        vdf.extend_from_slice(b"123456\0");
        vdf.push(0x08);
        vdf.push(0x08);
        vdf.push(0x08); // close 401
        // branches -> public -> buildid
        vdf.push(0x00);
        vdf.extend_from_slice(&13u32.to_le_bytes());
        vdf.push(0x00);
        vdf.extend_from_slice(&10u32.to_le_bytes());
        vdf.push(0x02);
        vdf.extend_from_slice(&14u32.to_le_bytes());
        vdf.extend_from_slice(&55555i32.to_le_bytes());
        vdf.push(0x08);
        vdf.push(0x08);
        vdf.push(0x08); // close depots
        vdf.push(0x08); // close appinfo
        vdf.push(0x08); // close root

        let record_size = (60 + vdf.len()) as u32;
        let str_table_offset = (16 + 8 + record_size as usize + 4) as u64;

        let mut file = Vec::new();
        file.extend_from_slice(&MAGIC_V29.to_le_bytes());
        file.extend_from_slice(&1u32.to_le_bytes());
        file.extend_from_slice(&str_table_offset.to_le_bytes());

        // App record header
        file.extend_from_slice(&400u32.to_le_bytes());
        file.extend_from_slice(&record_size.to_le_bytes());
        file.extend_from_slice(&[0u8; 60]); // 60-byte v29 metadata
        file.extend_from_slice(&vdf);
        // Terminal appid = 0
        file.extend_from_slice(&0u32.to_le_bytes());

        // String table
        file.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        for s in strings {
            file.extend_from_slice(s.as_bytes());
            file.push(0);
        }

        let reader = AppInfoReader::from_bytes(file).expect("parse v29 failed");
        assert_eq!(reader.app_count(), 1);
        let cfg = reader.get_config(400).expect("missing config");
        assert_eq!(cfg.name.as_deref(), Some("Portal"));
        assert_eq!(cfg.installdir.as_deref(), Some("Portal"));
        assert_eq!(cfg.build_id, Some(55555));

        let depots = reader.get_depots(400).expect("depots failed");
        assert_eq!(depots.len(), 1);
        assert_eq!(depots[0].id, 401);
        assert_eq!(depots[0].oslist.as_deref(), Some("macos"));
        assert_eq!(depots[0].gid.as_deref(), Some("987654321"));
        assert_eq!(depots[0].size, Some(123456));
    }
}
