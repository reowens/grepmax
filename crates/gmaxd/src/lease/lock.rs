//! The intent lock, as `withIntentPathsLock` takes it through
//! proper-lockfile 4.1.2's `lockSync(root, { realpath: false, retries: 0,
//! stale: 10_000 })`: an atomic `mkdir` of `<root>.lock`, its mtime set to
//! the next whole second plus 5 ms (`mtime-precision.js` probe), and on
//! EEXIST a lock whose mtime is more than 10 s old is removed and taken once
//! more with no stale check. Anything else held is ELOCKED, which is `false`.
//! The lock is only held for a synchronous step, so proper-lockfile's 5 s
//! mtime refresh never runs, and none is ported.

use super::now_ms;
use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub const STALE_MS: i64 = 10_000;

pub fn lock_path(root: &Path) -> PathBuf {
    let mut p = root.as_os_str().to_owned();
    p.push(".lock");
    PathBuf::from(p)
}

/// Runs `f` while holding the lock. `Ok(None)` is ELOCKED; the lock is
/// removed afterwards even when `f` fails or panics.
pub fn with_lock<T>(root: &Path, f: impl FnOnce() -> io::Result<T>) -> io::Result<Option<T>> {
    std::fs::create_dir_all(root)?;
    let lock = lock_path(root);
    if !acquire(&lock, STALE_MS)? {
        return Ok(None);
    }
    let _release = Release(lock);
    f().map(Some)
}

/// `lockSync(file, { stale: 10_000 })` with proper-lockfile's default
/// `realpath: true`: the lock is `<realpath of file>.lock`, so `file` must
/// exist. `Ok(None)` is ELOCKED.
pub fn with_file_lock<T>(file: &Path, f: impl FnOnce() -> io::Result<T>) -> io::Result<Option<T>> {
    let lock = lock_path(&std::fs::canonicalize(file)?);
    if !acquire(&lock, STALE_MS)? {
        return Ok(None);
    }
    let _release = Release(lock);
    f().map(Some)
}

struct Release(PathBuf);

impl Drop for Release {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir(&self.0) {
            if e.kind() != io::ErrorKind::NotFound {
                eprintln!("[store-lease] could not remove {}: {e}", self.0.display());
            }
        }
    }
}

pub(crate) fn acquire(lock: &Path, stale: i64) -> io::Result<bool> {
    match std::fs::create_dir(lock) {
        Ok(()) => {
            if let Err(e) = probe_mtime(lock) {
                let _ = std::fs::remove_dir(lock);
                return Err(e);
            }
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if stale <= 0 {
                return Ok(false);
            }
            match std::fs::metadata(lock) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => acquire(lock, 0),
                Err(e) => Err(e),
                Ok(meta) => {
                    if !is_stale(&meta, stale) {
                        return Ok(false);
                    }
                    match std::fs::remove_dir(lock) {
                        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                        _ => acquire(lock, 0),
                    }
                }
            }
        }
        Err(e) => Err(e),
    }
}

/// `stat.mtime.getTime() < Date.now() - stale`, with the mtime in whole ms.
fn is_stale(meta: &std::fs::Metadata, stale: i64) -> bool {
    use std::os::unix::fs::MetadataExt;
    let mtime_ms = meta.mtime() * 1000 + meta.mtime_nsec() / 1_000_000;
    mtime_ms < now_ms() - stale
}

/// `new Date(Math.ceil(Date.now() / 1000) * 1000 + 5)` set as atime and mtime.
fn probe_mtime(lock: &Path) -> io::Result<()> {
    let ms = (now_ms() as f64 / 1000.0).ceil() as i64 * 1000 + 5;
    set_times(lock, ms)
}

pub fn set_times(path: &Path, ms: i64) -> io::Result<()> {
    let c = CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let ts = libc::timespec { tv_sec: ms.div_euclid(1000), tv_nsec: ms.rem_euclid(1000) * 1_000_000 };
    let times = [ts, ts];
    if unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
