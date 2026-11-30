//! Async Steam CDN chunk downloader and streaming in-place delta file reassembler.
//!
//! Improvements over legacy Python implementation:
//! - Streaming per-chunk Adler-32 resume (`seek` + `read_exact`) instead of loading
//!   multi-gigabyte game files wholly into RAM.
//! - Shared `reqwest::Client` HTTP keep-alive connection pooling across chunks.
//! - Bounded concurrency via `tokio::sync::Semaphore` + cooperative cancellation.
//! - Strict path traversal and symlink target validation.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;

use crate::engine::adler::steam_adler32;
use crate::engine::cipher::{decrypt_chunk, CipherError};
use crate::engine::decompress::{decompress_chunk, DecompressError};
use crate::engine::manifest::{
    ManifestChunk, ManifestFileEntry, FLAG_DIRECTORY, FLAG_EXECUTABLE, FLAG_SYMLINK,
};
use crate::util::paths::{normalize_relative_path, PathError};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

pub const DEFAULT_CDN_BASES: &[&str] = &["https://cache10-fra2.steamcontent.com"];
pub const CHUNK_TIMEOUT_SECS: u64 = 30;
pub const MAX_CHUNK_RETRIES: usize = 3;

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("path rejected: {0}")]
    Path(#[from] PathError),
    #[error("download cancelled")]
    Cancelled,
    #[error("chunk {index} of {file} failed: {reason}")]
    ChunkFailed {
        index: usize,
        file: String,
        reason: String,
    },
    #[error("cipher error on chunk {index} of {file}: {source}")]
    Cipher {
        index: usize,
        file: String,
        source: CipherError,
    },
    #[error("decompress error on chunk {index} of {file}: {source}")]
    Decompress {
        index: usize,
        file: String,
        source: DecompressError,
    },
    #[error("I/O error on {file}: {source}")]
    Io { file: String, source: std::io::Error },
}

pub type ProgressCallback = Arc<dyn Fn(u64) + Send + Sync>;

/// Downloads a single encrypted chunk from Steam CDN hosts with retry and base rotation.
pub async fn fetch_chunk(
    client: &reqwest::Client,
    depot: u32,
    sha20: &[u8],
    expect_len: u32,
    bases: &[String],
) -> Result<Vec<u8>, String> {
    let hexid = hex::encode(sha20);
    let mut last_err = String::from("no CDN base configured");

    for attempt in 0..MAX_CHUNK_RETRIES {
        for base in bases {
            let url = format!("{}/depot/{depot}/chunk/{hexid}", base.trim_end_matches('/'));
            match client
                .get(&url)
                .header("User-Agent", "Valve/Steam HTTP Client 1.0")
                .timeout(Duration::from_secs(CHUNK_TIMEOUT_SECS))
                .send()
                .await
            {
                Ok(resp) => {
                    if !resp.status().is_success() {
                        last_err = format!("{base}: HTTP {}", resp.status());
                        continue;
                    }
                    match resp.bytes().await {
                        Ok(bytes) => {
                            if bytes.len() != expect_len as usize {
                                last_err = format!(
                                    "{base}: {} != {expect_len} bytes",
                                    bytes.len()
                                );
                                continue;
                            }
                            return Ok(bytes.to_vec());
                        }
                        Err(e) => {
                            last_err = format!("{base}: {e}");
                        }
                    }
                }
                Err(e) => {
                    last_err = format!("{base}: {e}");
                }
            }
        }
        if attempt + 1 < MAX_CHUNK_RETRIES {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    Err(format!("chunk {hexid} failed ({last_err})"))
}

/// Validates existing chunks on disk using streaming `seek` + `read_exact` (O(chunk_size) RAM).
/// Returns `(needed_chunk_indices, reused_bytes, file_exists, size_matches)`.
fn inspect_existing_chunks(
    dest: &Path,
    expected_size: u64,
    chunks: &[ManifestChunk],
) -> (Vec<usize>, u64, bool, bool) {
    let Ok(meta) = fs::symlink_metadata(dest) else {
        return ((0..chunks.len()).collect(), 0, false, false);
    };
    if !meta.file_type().is_file() {
        return ((0..chunks.len()).collect(), 0, false, false);
    }

    let file_len = meta.len();
    let sized_ok = file_len == expected_size;
    let Ok(mut f) = File::open(dest) else {
        return ((0..chunks.len()).collect(), 0, false, false);
    };

    let mut needed = Vec::new();
    let mut reused_bytes = 0u64;
    let mut scratch = Vec::new();

    for (idx, chunk) in chunks.iter().enumerate() {
        let len = chunk.cb_original as usize;
        let end_off = chunk.offset.saturating_add(len as u64);
        if end_off > file_len {
            needed.push(idx);
            continue;
        }
        scratch.resize(len, 0);
        if f.seek(SeekFrom::Start(chunk.offset)).is_err() || f.read_exact(&mut scratch).is_err() {
            needed.push(idx);
            continue;
        }
        if steam_adler32(&scratch) != chunk.crc {
            needed.push(idx);
        } else {
            reused_bytes = reused_bytes.saturating_add(len as u64);
        }
    }

    (needed, reused_bytes, true, sized_ok)
}

/// Downloads and verifies all chunks for a manifest entry in-place with delta resume.
#[allow(clippy::too_many_arguments)]
pub async fn download_file(
    client: &reqwest::Client,
    depot: u32,
    entry: &ManifestFileEntry,
    key: [u8; 32],
    bases: &[String],
    out_root: &Path,
    chunk_semaphore: Arc<Semaphore>,
    cancel: Option<Arc<AtomicBool>>,
    progress: Option<ProgressCallback>,
) -> Result<String, FetchError> {
    if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
        return Err(FetchError::Cancelled);
    }

    let rel_path = normalize_relative_path(&entry.name)?;
    let rel = rel_path.to_string_lossy().into_owned();
    let dest = out_root.join(&rel_path);

    // Directory entry
    if (entry.flags & FLAG_DIRECTORY) != 0 {
        fs::create_dir_all(&dest).map_err(|e| FetchError::Io {
            file: rel.clone(),
            source: e,
        })?;
        return Ok(rel);
    }

    // Symlink entry (validate link target stays relative / safe)
    if (entry.flags & FLAG_SYMLINK) != 0 {
        #[cfg(unix)]
        {
            let target_raw = entry
                .link_target
                .as_deref()
                .unwrap_or("")
                .replace('\\', "/");
            if target_raw.starts_with('/') || target_raw.contains('\0') {
                return Err(FetchError::Path(PathError::InsecureRelativePath(target_raw)));
            }
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| FetchError::Io {
                    file: rel.clone(),
                    source: e,
                })?;
            }
            if dest.symlink_metadata().is_ok() {
                let _ = fs::remove_file(&dest);
            }
            std::os::unix::fs::symlink(&target_raw, &dest).map_err(|e| FetchError::Io {
                file: rel.clone(),
                source: e,
            })?;
        }
        return Ok(rel);
    }

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| FetchError::Io {
            file: rel.clone(),
            source: e,
        })?;
    }

    // Check existing chunks on disk in blocking pool so Tokio workers aren't stalled
    let dest_clone = dest.clone();
    let entry_size = entry.size;
    let chunks_clone = entry.chunks.clone();
    let (needed, reused_bytes, exists_on_disk, sized_ok) = tokio::task::spawn_blocking(move || {
        inspect_existing_chunks(&dest_clone, entry_size, &chunks_clone)
    })
    .await
    .map_err(|e| FetchError::Io {
        file: rel.clone(),
        source: std::io::Error::other(e),
    })?;

    if needed.is_empty() {
        if exists_on_disk && !sized_ok {
            let f = OpenOptions::new()
                .write(true)
                .open(&dest)
                .map_err(|e| FetchError::Io {
                    file: rel.clone(),
                    source: e,
                })?;
            f.set_len(entry.size).map_err(|e| FetchError::Io {
                file: rel.clone(),
                source: e,
            })?;
        } else if !exists_on_disk {
            // Empty 0-byte file
            let f = File::create(&dest).map_err(|e| FetchError::Io {
                file: rel.clone(),
                source: e,
            })?;
            f.set_len(entry.size).map_err(|e| FetchError::Io {
                file: rel.clone(),
                source: e,
            })?;
        }
        if let Some(ref cb) = progress {
            cb(entry.size);
        }
        apply_exec_bit_if_needed(&dest, entry.flags);
        return Ok(rel);
    }

    if reused_bytes > 0 {
        if let Some(ref cb) = progress {
            cb(reused_bytes);
        }
    }

    // Prepare file on disk (preserving existing valid chunks if present)
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true);
        if !exists_on_disk {
            opts.truncate(true);
        }
        let file = opts.open(&dest).map_err(|e| FetchError::Io {
            file: rel.clone(),
            source: e,
        })?;
        if !sized_ok {
            file.set_len(entry.size).map_err(|e| FetchError::Io {
                file: rel.clone(),
                source: e,
            })?;
        }
    }

    // Download, decrypt, decompress, verify, and write each needed chunk with bounded concurrency
    let mut join_set = tokio::task::JoinSet::new();
    let bases_arc = Arc::new(bases.to_vec());

    for idx in needed {
        let chunk = entry.chunks[idx].clone();
        let client = client.clone();
        let bases_ref = Arc::clone(&bases_arc);
        let sem = Arc::clone(&chunk_semaphore);
        let cancel_ref = cancel.clone();
        let progress_ref = progress.clone();
        let dest_for_write = dest.clone();
        let rel_for_err = rel.clone();

        join_set.spawn(async move {
            let _permit = sem
                .acquire_owned()
                .await
                .map_err(|_| FetchError::Cancelled)?;

            if cancel_ref
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Relaxed))
            {
                return Err(FetchError::Cancelled);
            }

            let raw = fetch_chunk(&client, depot, &chunk.sha, chunk.cb_compressed, &bases_ref)
                .await
                .map_err(|reason| FetchError::ChunkFailed {
                    index: idx,
                    file: rel_for_err.clone(),
                    reason,
                })?;

            // CPU-bound AES-256 + zstd/lzma + Adler32 + positional disk write in blocking pool
            let offset = chunk.offset;
            let cb_orig = chunk.cb_original;
            let expected_crc = chunk.crc;
            let rel_inner = rel_for_err.clone();
            let written_len = tokio::task::spawn_blocking(move || -> Result<u64, FetchError> {
                let dec = decrypt_chunk(&raw, &key).map_err(|source| FetchError::Cipher {
                    index: idx,
                    file: rel_inner.clone(),
                    source,
                })?;
                let plain = decompress_chunk(&dec).map_err(|source| FetchError::Decompress {
                    index: idx,
                    file: rel_inner.clone(),
                    source,
                })?;
                if plain.len() != cb_orig as usize {
                    return Err(FetchError::ChunkFailed {
                        index: idx,
                        file: rel_inner,
                        reason: format!("{} != {cb_orig} bytes", plain.len()),
                    });
                }
                if steam_adler32(&plain) != expected_crc {
                    return Err(FetchError::ChunkFailed {
                        index: idx,
                        file: rel_inner,
                        reason: "Adler-32 checksum mismatch".into(),
                    });
                }

                let mut f = OpenOptions::new()
                    .write(true)
                    .open(&dest_for_write)
                    .map_err(|source| FetchError::Io {
                        file: rel_inner.clone(),
                        source,
                    })?;
                f.seek(SeekFrom::Start(offset))
                    .map_err(|source| FetchError::Io {
                        file: rel_inner.clone(),
                        source,
                    })?;
                f.write_all(&plain).map_err(|source| FetchError::Io {
                    file: rel_inner,
                    source,
                })?;
                Ok(plain.len() as u64)
            })
            .await
            .map_err(|e| FetchError::Io {
                file: rel_for_err,
                source: std::io::Error::other(e),
            })??;

            if let Some(ref cb) = progress_ref {
                cb(written_len);
            }
            Ok(())
        });
    }

    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                join_set.abort_all();
                return Err(e);
            }
            Err(e) => {
                join_set.abort_all();
                return Err(FetchError::Io {
                    file: rel,
                    source: std::io::Error::other(e),
                });
            }
        }
    }

    apply_exec_bit_if_needed(&dest, entry.flags);
    Ok(rel)
}

fn apply_exec_bit_if_needed(dest: &Path, flags: u32) {
    #[cfg(unix)]
    if (flags & FLAG_EXECUTABLE) != 0 {
        let _ = fs::set_permissions(dest, fs::Permissions::from_mode(0o755));
    }
    #[cfg(not(unix))]
    {
        let _ = (dest, flags);
    }
}
