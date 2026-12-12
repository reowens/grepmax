//! File metadata, modes and paths. On Unix these are std's own extension
//! traits, re-exported so callers are unchanged. On Windows the same names
//! carry what Windows has in their place: modes are ignored, `O_NOFOLLOW` is
//! `FILE_FLAG_OPEN_REPARSE_POINT`, and `dev`, `ino` and `nlink`, whose std
//! accessors are unstable there, read as 0, 0 and 1 (libuv fills them from
//! the volume serial and file index, so an identity check is weaker).

#[cfg(unix)]
pub use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
pub use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};

use std::io;
use std::path::Path;

#[cfg(unix)]
pub const O_NOFOLLOW: i32 = libc::O_NOFOLLOW;
/// `FILE_FLAG_OPEN_REPARSE_POINT`: a link is opened as itself, so its
/// metadata is not a regular file.
#[cfg(windows)]
pub const O_NOFOLLOW: u32 = 0x0020_0000;

/// `chmod(path, mode)`.
#[cfg(unix)]
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(windows)]
pub fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// A path from raw bytes, as `open(2)` takes them.
#[cfg(unix)]
pub fn path_from_bytes(bytes: &[u8]) -> Option<&Path> {
    Some(Path::new(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(windows)]
pub fn path_from_bytes(bytes: &[u8]) -> Option<&Path> {
    std::str::from_utf8(bytes).ok().map(Path::new)
}

/// `utimes(path, ms, ms)`: atime and mtime both set to `ms` since the epoch.
#[cfg(unix)]
pub fn set_times(path: &Path, ms: i64) -> io::Result<()> {
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let ts = libc::timespec { tv_sec: ms.div_euclid(1000), tv_nsec: ms.rem_euclid(1000) * 1_000_000 };
    let times = [ts, ts];
    if unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
pub fn set_times(path: &Path, ms: i64) -> io::Result<()> {
    use std::time::{Duration, UNIX_EPOCH};
    let at = if ms >= 0 {
        UNIX_EPOCH + Duration::from_millis(ms as u64)
    } else {
        UNIX_EPOCH - Duration::from_millis(ms.unsigned_abs())
    };
    // FILE_FLAG_BACKUP_SEMANTICS opens a directory too, as a lock is one.
    let mut options = std::fs::OpenOptions::new();
    std::os::windows::fs::OpenOptionsExt::custom_flags(options.write(true), 0x0200_0000);
    let file = options.open(path)?;
    file.set_times(std::fs::FileTimes::new().set_accessed(at).set_modified(at))
}

#[cfg(windows)]
pub trait OsStrExt {
    fn as_bytes(&self) -> &[u8];
}

#[cfg(windows)]
impl OsStrExt for std::ffi::OsStr {
    fn as_bytes(&self) -> &[u8] {
        self.as_encoded_bytes()
    }
}

#[cfg(windows)]
pub trait MetadataExt {
    fn dev(&self) -> u64;
    fn ino(&self) -> u64;
    fn nlink(&self) -> u64;
    fn size(&self) -> u64;
    fn blocks(&self) -> u64;
    fn mtime(&self) -> i64;
    fn mtime_nsec(&self) -> i64;
    fn ctime(&self) -> i64;
    fn ctime_nsec(&self) -> i64;
}

/// 100 ns intervals from 1601-01-01 to 1970-01-01.
#[cfg(windows)]
const FILETIME_UNIX_EPOCH: i64 = 116_444_736_000_000_000;

#[cfg(windows)]
fn filetime_parts(t: u64) -> (i64, i64) {
    let since = t as i64 - FILETIME_UNIX_EPOCH;
    (since.div_euclid(10_000_000), since.rem_euclid(10_000_000) * 100)
}

#[cfg(windows)]
impl MetadataExt for std::fs::Metadata {
    fn dev(&self) -> u64 {
        0
    }
    fn ino(&self) -> u64 {
        0
    }
    fn nlink(&self) -> u64 {
        1
    }
    fn size(&self) -> u64 {
        self.len()
    }
    fn blocks(&self) -> u64 {
        self.len().div_ceil(512)
    }
    fn mtime(&self) -> i64 {
        filetime_parts(std::os::windows::fs::MetadataExt::last_write_time(self)).0
    }
    fn mtime_nsec(&self) -> i64 {
        filetime_parts(std::os::windows::fs::MetadataExt::last_write_time(self)).1
    }
    // The change time is not in std on Windows; the last write stands in.
    fn ctime(&self) -> i64 {
        self.mtime()
    }
    fn ctime_nsec(&self) -> i64 {
        self.mtime_nsec()
    }
}

#[cfg(windows)]
pub trait OpenOptionsExt {
    fn mode(&mut self, mode: u32) -> &mut Self;
    fn custom_flags(&mut self, flags: u32) -> &mut Self;
}

#[cfg(windows)]
impl OpenOptionsExt for std::fs::OpenOptions {
    fn mode(&mut self, _mode: u32) -> &mut Self {
        self
    }
    fn custom_flags(&mut self, flags: u32) -> &mut Self {
        std::os::windows::fs::OpenOptionsExt::custom_flags(self, flags)
    }
}

#[cfg(windows)]
pub trait DirBuilderExt {
    fn mode(&mut self, mode: u32) -> &mut Self;
}

#[cfg(windows)]
impl DirBuilderExt for std::fs::DirBuilder {
    fn mode(&mut self, _mode: u32) -> &mut Self {
        self
    }
}
