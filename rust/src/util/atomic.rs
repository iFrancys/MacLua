//! Atomic file writes (unique temp file + mode-at-creation + fsync + rename)
//! and kernel-enforced inter-process file locks (`flock`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::io::AsRawFd;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `data` atomically to `path`:
/// 1. Ensures parent directory exists.
/// 2. Creates a unique temporary file in the same directory with `create_new(true)`
///    and restrictive permissions from creation (preventing permissions TOCTOU).
/// 3. Writes all bytes and calls `sync_all()` (`fsync`).
/// 4. Atomically replaces `path` via `fs::rename`.
/// 5. Unlinks the temp file on any error.
pub fn atomic_write<P: AsRef<Path>>(
    path: P,
    data: &[u8],
    mode: Option<u32>,
) -> io::Result<()> {
    let target = path.as_ref();
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("maclua");
    let pid = std::process::id();
    let effective_mode = mode.unwrap_or(0o600);

    let mut last_err = None;
    for _ in 0..32 {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut rnd = [0u8; 4];
        let _ = getrandom::getrandom(&mut rnd);
        let rnd_hex = hex::encode(rnd);
        let tmp_name = format!(".{file_name}.{pid}.{seq}.{rnd_hex}.tmp");
        let tmp_path = parent.join(tmp_name);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(effective_mode);

        match opts.open(&tmp_path) {
            Ok(mut file) => {
                let write_res = (|| -> io::Result<()> {
                    file.write_all(data)?;
                    file.sync_all()?;
                    #[cfg(unix)]
                    if let Some(m) = mode {
                        // Explicitly apply requested mode regardless of process umask.
                        file.set_permissions(fs::Permissions::from_mode(m))?;
                    }
                    Ok(())
                })();

                drop(file);

                if let Err(e) = write_res {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(e);
                }

                if let Err(e) = fs::rename(&tmp_path, target) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(e);
                }
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                last_err = Some(e);
                continue;
            }
            Err(e) => return Err(e),
        }
    }

    Err(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to allocate unique temporary file",
        )
    }))
}

/// Ensures a directory exists with restricted permissions (`0o700` on Unix).
pub fn ensure_private_dir<P: AsRef<Path>>(dir: P) -> io::Result<()> {
    let p = dir.as_ref();
    fs::create_dir_all(p)?;
    #[cfg(unix)]
    fs::set_permissions(p, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Exclusive inter-process file lock backed by `flock(LOCK_EX | LOCK_NB)`.
/// Automatically released when dropped or if the process terminates.
pub struct FileLock {
    _file: File,
    _path: PathBuf,
}

impl FileLock {
    /// Attempts to acquire an exclusive lock on `path` within `timeout`.
    /// Returns `Ok(Some(lock))` if acquired, or `Ok(None)` on timeout.
    pub fn acquire<P: AsRef<Path>>(path: P, timeout: Duration) -> io::Result<Option<Self>> {
        let lock_path = path.as_ref().to_path_buf();
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let file = opts.open(&lock_path)?;

        let deadline = Instant::now() + timeout;
        loop {
            match try_flock_exclusive(&file) {
                Ok(true) => {
                    return Ok(Some(Self {
                        _file: file,
                        _path: lock_path,
                    }));
                }
                Ok(false) => {
                    if timeout.is_zero() || Instant::now() >= deadline {
                        return Ok(None);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(unix)]
fn try_flock_exclusive(file: &File) -> io::Result<bool> {
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is a valid open file descriptor owned by `file` for the duration of this call.
    let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        Ok(true)
    } else {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK)
            || err.raw_os_error() == Some(libc::EAGAIN)
        {
            Ok(false)
        } else {
            Err(err)
        }
    }
}

#[cfg(not(unix))]
fn try_flock_exclusive(_file: &File) -> io::Result<bool> {
    Ok(true)
}

#[cfg(unix)]
impl Drop for FileLock {
    fn drop(&mut self) {
        let fd = self._file.as_raw_fd();
        // SAFETY: `fd` is still open until `_file` drops after `Drop::drop` finishes.
        unsafe {
            libc::flock(fd, libc::LOCK_UN);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let mut rnd = [0u8; 6];
        let _ = getrandom::getrandom(&mut rnd);
        let dir = std::env::temp_dir().join(format!(
            "maclua_atomic_{tag}_{}_{}",
            std::process::id(),
            hex::encode(rnd)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_write_creates_file_with_exact_mode_and_content() {
        let dir = temp_test_dir("write");
        let target = dir.join("secret.txt");
        atomic_write(&target, b"hello-atomic", Some(0o600)).unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"hello-atomic");
        #[cfg(unix)]
        {
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Overwrite atomically
        atomic_write(&target, b"updated-content", Some(0o644)).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"updated-content");
        #[cfg(unix)]
        {
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o644);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_lock_blocks_concurrent_lock_and_releases_on_drop() {
        let dir = temp_test_dir("lock");
        let lock_path = dir.join("ensure.lock");

        let guard1 = FileLock::acquire(&lock_path, Duration::from_millis(200))
            .unwrap()
            .expect("first lock should succeed");

        let guard2 = FileLock::acquire(&lock_path, Duration::from_millis(100)).unwrap();
        assert!(guard2.is_none(), "second lock must fail while first is held");

        drop(guard1);

        let guard3 = FileLock::acquire(&lock_path, Duration::from_millis(200)).unwrap();
        assert!(guard3.is_some(), "lock must succeed after drop");

        let _ = fs::remove_dir_all(&dir);
    }
}
