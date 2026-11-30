//! Decompression handlers for Steam chunk formats: VSZa (Zstandard), VZa (raw LZMA1), and Zip.
//!
//! All decompression paths enforce `MAX_CHUNK_DECOMPRESSED_BYTES` to prevent
//! decompression-bomb OOM DoS on untrusted CDN or mirror payloads.

use std::io::{self, Cursor, Read, Write};

use crc32fast::Hasher as Crc32Hasher;

/// Hard cap on any single decompressed Steam chunk (64 MiB; standard chunks are ~1 MiB).
pub const MAX_CHUNK_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum DecompressError {
    #[error("unknown chunk magic: {0:02x?}")]
    UnknownMagic([u8; 4]),
    #[error("malformed VSZa chunk")]
    MalformedVSZa,
    #[error("malformed VZa chunk: {0}")]
    MalformedVZa(&'static str),
    #[error("decompressed payload exceeds safety limit ({0} bytes)")]
    DecompressionBomb(usize),
    #[error("zstd decompression failed: {0}")]
    ZstdError(#[from] io::Error),
    #[error("lzma decompression failed: {0}")]
    LzmaError(String),
    #[error("zip decompression error: {0}")]
    ZipError(#[from] zip::result::ZipError),
    #[error("crc32 mismatch: expected 0x{expected:08x}, got 0x{actual:08x}")]
    CrcMismatch { expected: u32, actual: u32 },
    #[error("decompressed size mismatch: expected {expected}, got {actual}")]
    SizeMismatch { expected: usize, actual: usize },
}

/// Bounded writer that aborts decompression immediately if output exceeds `limit`.
struct LimitedWriter {
    buf: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl LimitedWriter {
    fn with_limit(initial_cap: usize, limit: usize) -> Self {
        Self {
            buf: Vec::with_capacity(initial_cap.min(limit).min(4 * 1024 * 1024)),
            limit,
            exceeded: false,
        }
    }
}

impl Write for LimitedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let next = self.buf.len().saturating_add(data.len());
        if next > self.limit {
            self.exceeded = true;
            return Err(io::Error::other("decompression output exceeds limit"));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn read_u32_le(slice: &[u8]) -> Option<u32> {
    let arr: [u8; 4] = slice.get(..4)?.try_into().ok()?;
    Some(u32::from_le_bytes(arr))
}

fn read_i32_le(slice: &[u8]) -> Option<i32> {
    let arr: [u8; 4] = slice.get(..4)?.try_into().ok()?;
    Some(i32::from_le_bytes(arr))
}

/// Decompresses a plain chunk based on its magic header:
/// - `VSZa`: Steam Zstandard chunk
/// - `VZa`: Steam LZMA chunk
/// - `PK\x03\x04`: Zip chunk
pub fn decompress_chunk(plain: &[u8]) -> Result<Vec<u8>, DecompressError> {
    if plain.len() < 4 {
        return Err(DecompressError::UnknownMagic([0, 0, 0, 0]));
    }

    if plain.starts_with(b"VSZa") {
        decompress_vsza(plain)
    } else if plain.starts_with(b"VZa") {
        decompress_vza(plain)
    } else if plain.starts_with(b"PK\x03\x04") {
        decompress_zip(plain)
    } else {
        let mut magic = [0u8; 4];
        magic.copy_from_slice(&plain[..4]);
        Err(DecompressError::UnknownMagic(magic))
    }
}

fn decompress_vsza(plain: &[u8]) -> Result<Vec<u8>, DecompressError> {
    // VSZa header is 8 bytes, footer is 11 bytes ending with "zsv"
    if plain.len() < 8 + 11 || !plain.ends_with(b"zsv") {
        return Err(DecompressError::MalformedVSZa);
    }

    let footer_start = plain.len() - 11;
    let out_crc = read_u32_le(&plain[footer_start..footer_start + 4])
        .ok_or(DecompressError::MalformedVSZa)?;
    let out_size = read_i32_le(&plain[footer_start + 4..footer_start + 8])
        .ok_or(DecompressError::MalformedVSZa)?;
    if out_size < 0 {
        return Err(DecompressError::MalformedVSZa);
    }
    let expected_size = out_size as usize;
    if expected_size > MAX_CHUNK_DECOMPRESSED_BYTES {
        return Err(DecompressError::DecompressionBomb(expected_size));
    }

    let payload = &plain[8..footer_start];
    let decoder = zstd::stream::read::Decoder::new(Cursor::new(payload))?;
    let cap = if expected_size > 0 {
        expected_size.min(4 * 1024 * 1024)
    } else {
        64 * 1024
    };
    let mut decompressed = Vec::with_capacity(cap);
    let mut bounded = decoder.take((MAX_CHUNK_DECOMPRESSED_BYTES as u64) + 1);
    bounded.read_to_end(&mut decompressed)?;
    if decompressed.len() > MAX_CHUNK_DECOMPRESSED_BYTES {
        return Err(DecompressError::DecompressionBomb(decompressed.len()));
    }

    if expected_size > 0 && decompressed.len() != expected_size {
        return Err(DecompressError::SizeMismatch {
            expected: expected_size,
            actual: decompressed.len(),
        });
    }

    if out_crc != 0 {
        let mut hasher = Crc32Hasher::new();
        hasher.update(&decompressed);
        let actual_crc = hasher.finalize();
        if actual_crc != out_crc {
            return Err(DecompressError::CrcMismatch {
                expected: out_crc,
                actual: actual_crc,
            });
        }
    }

    Ok(decompressed)
}

fn decompress_vza(plain: &[u8]) -> Result<Vec<u8>, DecompressError> {
    // Minimum length check: 7 bytes header + 5 bytes props + 10 bytes footer = 22
    if plain.len() < 7 + 5 + 10 {
        return Err(DecompressError::MalformedVZa("chunk too short"));
    }

    if &plain[plain.len() - 2..] != b"zv" {
        return Err(DecompressError::MalformedVZa("missing zv footer"));
    }

    let footer_start = plain.len() - 10;
    let out_crc = read_u32_le(&plain[footer_start..footer_start + 4])
        .ok_or(DecompressError::MalformedVZa("truncated footer crc"))?;
    let out_size = read_i32_le(&plain[footer_start + 4..footer_start + 8])
        .ok_or(DecompressError::MalformedVZa("truncated footer size"))?;
    if out_size < 0 {
        return Err(DecompressError::MalformedVZa("negative size in footer"));
    }
    if (out_size as usize) > MAX_CHUNK_DECOMPRESSED_BYTES {
        return Err(DecompressError::DecompressionBomb(out_size as usize));
    }

    let props = &plain[7..12];
    let payload = &plain[12..footer_start];

    // Cap dictionary size claimed in LZMA props (bytes 1..5) to prevent huge allocator spikes.
    let dict_size = read_u32_le(&props[1..5]).unwrap_or(0);
    if dict_size as usize > MAX_CHUNK_DECOMPRESSED_BYTES {
        return Err(DecompressError::DecompressionBomb(dict_size as usize));
    }

    let mut lzma_stream = Vec::with_capacity(13 + payload.len());
    lzma_stream.extend_from_slice(props);
    let uncompressed_len: u64 = if out_size > 0 {
        out_size as u64
    } else {
        u64::MAX
    };
    lzma_stream.extend_from_slice(&uncompressed_len.to_le_bytes());
    lzma_stream.extend_from_slice(payload);

    let mut writer = LimitedWriter::with_limit(
        if out_size > 0 {
            out_size as usize
        } else {
            64 * 1024
        },
        MAX_CHUNK_DECOMPRESSED_BYTES,
    );
    if let Err(e) = lzma_rs::lzma_decompress(&mut Cursor::new(&lzma_stream), &mut writer) {
        if writer.exceeded {
            return Err(DecompressError::DecompressionBomb(
                MAX_CHUNK_DECOMPRESSED_BYTES + 1,
            ));
        }
        return Err(DecompressError::LzmaError(e.to_string()));
    }

    let mut result = writer.buf;
    if out_size > 0 {
        let expected = out_size as usize;
        if result.len() < expected {
            return Err(DecompressError::MalformedVZa("output shorter than outsize"));
        }
        result.truncate(expected);
    } else if result.len() > 1 {
        let mut hasher = Crc32Hasher::new();
        hasher.update(&result);
        if hasher.finalize() != out_crc {
            let mut hasher_trunc = Crc32Hasher::new();
            hasher_trunc.update(&result[..result.len() - 1]);
            if hasher_trunc.finalize() == out_crc {
                result.pop();
            }
        }
    }

    let mut final_hasher = Crc32Hasher::new();
    final_hasher.update(&result);
    let final_crc = final_hasher.finalize();
    if final_crc != out_crc {
        return Err(DecompressError::CrcMismatch {
            expected: out_crc,
            actual: final_crc,
        });
    }

    Ok(result)
}

fn decompress_zip(plain: &[u8]) -> Result<Vec<u8>, DecompressError> {
    let reader = Cursor::new(plain);
    let mut archive = zip::ZipArchive::new(reader)?;
    if archive.len() != 1 {
        return Err(DecompressError::MalformedVZa("zip chunk with multiple entries"));
    }
    let file = archive.by_index(0)?;
    let declared = file.size();
    if declared > MAX_CHUNK_DECOMPRESSED_BYTES as u64 {
        return Err(DecompressError::DecompressionBomb(declared as usize));
    }
    let cap = (declared as usize).min(4 * 1024 * 1024);
    let mut out = Vec::with_capacity(cap);
    let mut bounded = file.take((MAX_CHUNK_DECOMPRESSED_BYTES as u64) + 1);
    bounded.read_to_end(&mut out)?;
    if out.len() > MAX_CHUNK_DECOMPRESSED_BYTES {
        return Err(DecompressError::DecompressionBomb(out.len()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vsza_roundtrip_verifies_crc_and_size() {
        let original = b"Steam Zstandard chunk test data for MacLua Rust engine.";
        let compressed = zstd::encode_all(Cursor::new(original), 3).unwrap();
        let mut crc_h = Crc32Hasher::new();
        crc_h.update(original);
        let crc = crc_h.finalize();

        let mut vsza = Vec::new();
        vsza.extend_from_slice(b"VSZa");
        vsza.extend_from_slice(&[0u8; 4]);
        vsza.extend_from_slice(&compressed);
        vsza.extend_from_slice(&crc.to_le_bytes());
        vsza.extend_from_slice(&(original.len() as i32).to_le_bytes());
        vsza.extend_from_slice(b"zsv");

        let decompressed = decompress_chunk(&vsza).expect("vsza decompression failed");
        assert_eq!(decompressed, original);
    }

    #[test]
    fn vsza_rejects_claimed_bomb_size() {
        let mut vsza = Vec::new();
        vsza.extend_from_slice(b"VSZa");
        vsza.extend_from_slice(&[0u8; 4]);
        vsza.extend_from_slice(&[0u8; 4]);
        vsza.extend_from_slice(&0u32.to_le_bytes());
        vsza.extend_from_slice(&(i32::MAX).to_le_bytes());
        vsza.extend_from_slice(b"zsv");

        assert!(matches!(
            decompress_chunk(&vsza),
            Err(DecompressError::DecompressionBomb(_))
        ));
    }

    #[test]
    fn zip_single_entry_roundtrip() {
        let original = b"Zip single entry payload";
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("data.bin", options).unwrap();
            zip.write_all(original).unwrap();
            zip.finish().unwrap();
        }

        let zip_bytes = buf.into_inner();
        let decompressed = decompress_chunk(&zip_bytes).expect("zip decompression failed");
        assert_eq!(decompressed, original);
    }
}
