//! Depot manifest parser and staging for Steam Content Manifests.
//!
//! Uses `checked_add` on all slice offsets (immune to varint integer-overflow panics),
//! validates 20-byte chunk SHA-1s and required protobuf fields, and stages strictly
//! validated `<depot>_<gid>.manifest` files atomically.

use std::path::Path;

use crate::util::atomic::atomic_write;

pub const PAYLOAD_MAGIC: u32 = 0x71F617D0;
pub const METADATA_MAGIC: u32 = 0x1F4812BE;
pub const SIGNATURE_MAGIC: u32 = 0x1B81B817;
pub const TERMINAL_MAGIC: u32 = 0x32C415AB;

pub const FLAG_EXECUTABLE: u32 = 0x20;
pub const FLAG_DIRECTORY: u32 = 0x40;
pub const FLAG_SYMLINK: u32 = 0x200;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ManifestChunk {
    pub sha: Vec<u8>,
    pub crc: u32,
    pub offset: u64,
    pub cb_original: u32,
    pub cb_compressed: u32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ManifestFileEntry {
    pub name: String,
    pub size: u64,
    pub flags: u32,
    pub sha_content: Option<Vec<u8>>,
    pub link_target: Option<String>,
    pub chunks: Vec<ManifestChunk>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DepotManifest {
    pub depot_id: u32,
    pub gid: u64,
    pub creation_time: Option<u32>,
    pub filenames_encrypted: bool,
    pub files: Vec<ManifestFileEntry>,
    pub raw_size: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("manifest is empty")]
    Empty,
    #[error("truncated manifest section header")]
    TruncatedHeader,
    #[error("manifest section extends beyond end of buffer")]
    SectionOutOfBounds,
    #[error("terminal magic is not at final position")]
    InvalidTerminal,
    #[error("varint too long or truncated")]
    VarintError,
    #[error("unsupported protobuf wire type {0}")]
    UnsupportedWireType(u8),
    #[error("missing required manifest section: {0}")]
    MissingSection(&'static str),
    #[error("malformed manifest entry: {0}")]
    Malformed(&'static str),
    #[error("filenames in manifest are encrypted")]
    EncryptedFilenames,
    #[error("I/O error reading manifest: {0}")]
    Io(#[from] std::io::Error),
}

fn read_u32_le(data: &[u8], pos: usize) -> Option<u32> {
    let end = pos.checked_add(4)?;
    let arr: [u8; 4] = data.get(pos..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(arr))
}

fn read_u64_le(data: &[u8], pos: usize) -> Option<u64> {
    let end = pos.checked_add(8)?;
    let arr: [u8; 8] = data.get(pos..end)?.try_into().ok()?;
    Some(u64::from_le_bytes(arr))
}

/// Validates a strict `<depot>_<gid>.manifest` filename (pure digits only).
pub fn valid_manifest_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".manifest") else {
        return false;
    };
    let Some((depot, gid)) = stem.split_once('_') else {
        return false;
    };
    !depot.is_empty()
        && !gid.is_empty()
        && depot.bytes().all(|b| b.is_ascii_digit())
        && gid.bytes().all(|b| b.is_ascii_digit())
}

/// Stages valid `<depot>_<gid>.manifest` files from `src_dir` to `dst_dir` atomically.
/// Returns `(copied, already_present)`.
pub fn stage_all_manifests<P: AsRef<Path>, Q: AsRef<Path>>(
    src_dir: P,
    dst_dir: Q,
) -> (Vec<String>, Vec<String>) {
    let Ok(entries) = std::fs::read_dir(src_dir.as_ref()) else {
        return (Vec::new(), Vec::new());
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| valid_manifest_name(n))
        .collect();
    names.sort();

    if std::fs::create_dir_all(dst_dir.as_ref()).is_err() {
        return (Vec::new(), Vec::new());
    }

    let mut copied = Vec::new();
    let mut present = Vec::new();

    for name in names {
        let src = src_dir.as_ref().join(&name);
        let dst = dst_dir.as_ref().join(&name);
        let Ok(src_meta) = std::fs::metadata(&src) else {
            continue;
        };
        if let Ok(dst_meta) = std::fs::metadata(&dst) {
            if dst_meta.len() == src_meta.len() {
                present.push(name);
                continue;
            }
        }
        if let Ok(data) = std::fs::read(&src) {
            if atomic_write(&dst, &data, Some(0o644)).is_ok() {
                copied.push(name);
            }
        }
    }

    (copied, present)
}

/// Splits manifest binary bytes into `(magic, section_payload)` slices.
pub fn split_sections(data: &[u8]) -> Result<Vec<(u32, &[u8])>, ManifestError> {
    if data.is_empty() {
        return Err(ManifestError::Empty);
    }

    let mut sections = Vec::new();
    let mut pos = 0usize;
    let n = data.len();

    while pos < n {
        let magic = read_u32_le(data, pos).ok_or(ManifestError::TruncatedHeader)?;

        if magic == TERMINAL_MAGIC {
            if pos.checked_add(4) != Some(n) {
                return Err(ManifestError::InvalidTerminal);
            }
            break;
        }

        let length = read_u32_le(data, pos.checked_add(4).ok_or(ManifestError::TruncatedHeader)?)
            .ok_or(ManifestError::TruncatedHeader)? as usize;
        let first = pos.checked_add(8).ok_or(ManifestError::SectionOutOfBounds)?;
        let last = first
            .checked_add(length)
            .ok_or(ManifestError::SectionOutOfBounds)?;
        if last > n {
            return Err(ManifestError::SectionOutOfBounds);
        }

        sections.push((magic, &data[first..last]));
        pos = last;
    }

    Ok(sections)
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Result<u64, ManifestError> {
    let mut result = 0u64;
    let mut shift = 0u32;
    while let Some(&byte) = buf.get(*pos) {
        *pos += 1;
        if shift == 63 && byte > 1 {
            return Err(ManifestError::VarintError);
        }
        result |= ((byte & 0x7F) as u64) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 70 {
            return Err(ManifestError::VarintError);
        }
    }
    Err(ManifestError::VarintError)
}

#[derive(Debug)]
enum ProtoValue<'a> {
    Varint(u64),
    Fixed64(#[allow(dead_code)] u64),
    Bytes(&'a [u8]),
    Fixed32(u32),
}

fn parse_proto_fields<'a>(
    buf: &'a [u8],
) -> impl Iterator<Item = Result<(u32, ProtoValue<'a>), ManifestError>> {
    let mut pos = 0usize;
    std::iter::from_fn(move || {
        if pos >= buf.len() {
            return None;
        }
        let tag = match read_varint(buf, &mut pos) {
            Ok(t) => t,
            Err(e) => return Some(Err(e)),
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 7) as u8;

        match wire {
            0 => match read_varint(buf, &mut pos) {
                Ok(v) => Some(Ok((field, ProtoValue::Varint(v)))),
                Err(e) => Some(Err(e)),
            },
            1 => {
                let Some(val) = read_u64_le(buf, pos) else {
                    return Some(Err(ManifestError::VarintError));
                };
                pos += 8;
                Some(Ok((field, ProtoValue::Fixed64(val))))
            }
            2 => {
                let len_u64 = match read_varint(buf, &mut pos) {
                    Ok(l) => l,
                    Err(e) => return Some(Err(e)),
                };
                let Ok(len) = usize::try_from(len_u64) else {
                    return Some(Err(ManifestError::VarintError));
                };
                let Some(end) = pos.checked_add(len) else {
                    return Some(Err(ManifestError::VarintError));
                };
                let Some(slice) = buf.get(pos..end) else {
                    return Some(Err(ManifestError::VarintError));
                };
                pos = end;
                Some(Ok((field, ProtoValue::Bytes(slice))))
            }
            5 => {
                let Some(val) = read_u32_le(buf, pos) else {
                    return Some(Err(ManifestError::VarintError));
                };
                pos += 4;
                Some(Ok((field, ProtoValue::Fixed32(val))))
            }
            _ => Some(Err(ManifestError::UnsupportedWireType(wire))),
        }
    })
}

fn parse_chunk(buf: &[u8]) -> Result<ManifestChunk, ManifestError> {
    let mut sha = None;
    let mut crc = None;
    let mut offset = None;
    let mut cb_original = None;
    let mut cb_compressed = None;

    for item in parse_proto_fields(buf) {
        let (field, val) = item?;
        match (field, val) {
            (1, ProtoValue::Bytes(b)) => {
                if b.len() != 20 {
                    return Err(ManifestError::Malformed("chunk sha must be 20 bytes"));
                }
                sha = Some(b.to_vec());
            }
            (2, ProtoValue::Fixed32(c)) => crc = Some(c),
            (3, ProtoValue::Varint(o)) => offset = Some(o),
            (4, ProtoValue::Varint(s)) => {
                cb_original = Some(
                    u32::try_from(s).map_err(|_| ManifestError::Malformed("cb_original overflow"))?,
                );
            }
            (5, ProtoValue::Varint(s)) => {
                cb_compressed = Some(
                    u32::try_from(s)
                        .map_err(|_| ManifestError::Malformed("cb_compressed overflow"))?,
                );
            }
            _ => {}
        }
    }

    Ok(ManifestChunk {
        sha: sha.ok_or(ManifestError::Malformed("chunk missing sha"))?,
        crc: crc.ok_or(ManifestError::Malformed("chunk missing crc"))?,
        offset: offset.ok_or(ManifestError::Malformed("chunk missing offset"))?,
        cb_original: cb_original.ok_or(ManifestError::Malformed("chunk missing cb_original"))?,
        cb_compressed: cb_compressed
            .ok_or(ManifestError::Malformed("chunk missing cb_compressed"))?,
    })
}

fn parse_file_entry(buf: &[u8]) -> Result<ManifestFileEntry, ManifestError> {
    let mut name = None;
    let mut size = None;
    let mut flags = 0;
    let mut sha_content = None;
    let mut link_target = None;
    let mut chunks = Vec::new();

    for item in parse_proto_fields(buf) {
        let (field, val) = item?;
        match (field, val) {
            (1, ProtoValue::Bytes(b)) => name = Some(String::from_utf8_lossy(b).into_owned()),
            (2, ProtoValue::Varint(s)) => size = Some(s),
            (3, ProtoValue::Varint(f)) => flags = f as u32,
            (5, ProtoValue::Bytes(b)) => sha_content = Some(b.to_vec()),
            (6, ProtoValue::Bytes(b)) => chunks.push(parse_chunk(b)?),
            (7, ProtoValue::Bytes(b)) => {
                link_target = Some(String::from_utf8_lossy(b).into_owned())
            }
            _ => {}
        }
    }

    Ok(ManifestFileEntry {
        name: name.ok_or(ManifestError::Malformed("file mapping missing name"))?,
        size: size.ok_or(ManifestError::Malformed("file mapping missing size"))?,
        flags,
        sha_content,
        link_target,
        chunks,
    })
}

/// Parses a full depot manifest from memory.
pub fn parse_manifest_bytes(data: &[u8]) -> Result<DepotManifest, ManifestError> {
    let sections = split_sections(data)?;
    let mut payload = None;
    let mut depot_id = None;
    let mut gid = None;
    let mut creation_time = None;
    let mut filenames_encrypted = false;

    for (magic, body) in sections {
        if magic == PAYLOAD_MAGIC {
            payload = Some(body);
        } else if magic == METADATA_MAGIC {
            for item in parse_proto_fields(body) {
                let (field, val) = item?;
                match (field, val) {
                    (1, ProtoValue::Varint(d)) => depot_id = Some(d as u32),
                    (2, ProtoValue::Varint(g)) => gid = Some(g),
                    (3, ProtoValue::Varint(t)) => creation_time = Some(t as u32),
                    (4, ProtoValue::Varint(e)) => filenames_encrypted = e != 0,
                    _ => {}
                }
            }
        }
    }

    let payload = payload.ok_or(ManifestError::MissingSection("payload"))?;
    let depot_id = depot_id.ok_or(ManifestError::MissingSection("depot_id in metadata"))?;
    let gid = gid.ok_or(ManifestError::MissingSection("gid in metadata"))?;

    if filenames_encrypted {
        return Err(ManifestError::EncryptedFilenames);
    }

    let mut files = Vec::new();
    for item in parse_proto_fields(payload) {
        let (field, val) = item?;
        if field == 1 {
            if let ProtoValue::Bytes(b) = val {
                files.push(parse_file_entry(b)?);
            }
        }
    }

    Ok(DepotManifest {
        depot_id,
        gid,
        creation_time,
        filenames_encrypted,
        files,
        raw_size: data.len(),
    })
}

/// Parses a manifest directly from a file path.
pub fn parse_manifest_file<P: AsRef<Path>>(path: P) -> Result<DepotManifest, ManifestError> {
    let data = std::fs::read(path)?;
    parse_manifest_bytes(&data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_manifest_name_strictly_numeric() {
        assert!(valid_manifest_name("1030301_3229726349000518284.manifest"));
        assert!(!valid_manifest_name("../1030301_123.manifest"));
        assert!(!valid_manifest_name("1030301.manifest"));
        assert!(!valid_manifest_name("abc_123.manifest"));
        assert!(!valid_manifest_name("_123.manifest"));
    }

    #[test]
    fn proto_length_overflow_returns_error_not_panic() {
        // Wire type 2 (bytes), field 1 -> tag 0x0A, length = u64::MAX (10-byte varint)
        let crafted = [
            0x0Au8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01,
        ];
        let res: Result<Vec<_>, _> = parse_proto_fields(&crafted).collect();
        assert!(res.is_err());
    }
}
