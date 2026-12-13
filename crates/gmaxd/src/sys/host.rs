//! The host: local time, and on Windows the disk space, CPU count, free
//! memory and user id Unix reads with `statvfs`, `sched_getaffinity`,
//! `sysconf` and `getuid`.

/// The local time now, broken down; `None` when it cannot be read.
pub fn local_now() -> Option<libc::tm> {
    // SAFETY: time with a null pointer only returns the time.
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    // SAFETY: the C library writes the broken-down local time into `tm`.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    #[cfg(unix)]
    let ok = !unsafe { libc::localtime_r(&now, &mut tm) }.is_null();
    #[cfg(windows)]
    let ok = unsafe { libc::localtime_s(&mut tm, &now) } == 0;
    ok.then_some(tm)
}

/// `fs.statfsSync(dir)`'s `bavail * bsize` on Windows: libuv reads
/// `GetDiskFreeSpaceW`, the space free to this user.
#[cfg(windows)]
pub fn disk_available(dir: &std::path::Path) -> std::io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    statfs_or_parent(dir, |p| {
        let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut free = 0u64;
        // SAFETY: a NUL-terminated path; the other outputs may be null.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
        };
        if ok == 0 { Err(std::io::Error::last_os_error()) } else { Ok(free) }
    })
}

/// `ERROR_DIRECTORY`: `GetDiskFreeSpaceW` was given a file.
const ERROR_DIRECTORY: i32 = 267;

/// libuv's `fs__statfs`: a path that names a file (`ERROR_DIRECTORY`) is
/// asked again once for its folder, so a file such as `meta.lmdb` reads its
/// volume's free space as it does on Unix.
#[cfg_attr(not(windows), allow(dead_code))]
fn statfs_or_parent(path: &std::path::Path, query: impl Fn(&std::path::Path) -> std::io::Result<u64>) -> std::io::Result<u64> {
    match query(path) {
        Err(e) if e.raw_os_error() == Some(ERROR_DIRECTORY) => match path.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(parent) => query(parent),
            None => Err(e),
        },
        other => other,
    }
}

/// `os.homedir()`: `HOME`, as libuv reads it on Unix (unset stays empty).
/// On Windows libuv reads `USERPROFILE`; here `HOME` still comes first, so
/// a scratch `HOME` keeps a run away from the user's own `~\.gmax`.
pub fn home_dir() -> String {
    home_dir_from(std::env::var_os("HOME"), std::env::var_os("USERPROFILE"), cfg!(windows))
}

fn home_dir_from(home: Option<std::ffi::OsString>, profile: Option<std::ffi::OsString>, windows: bool) -> String {
    let pick = match home {
        Some(h) => Some(h),
        None if windows => profile,
        None => None,
    };
    pick.map(|h| h.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `os.availableParallelism()` on Windows: libuv counts the processors
/// `GetSystemInfo` reports, as the standard library does.
#[cfg(windows)]
pub fn cpu_count() -> i64 {
    std::thread::available_parallelism().map_or(1, |n| n.get() as i64)
}

/// `os.freemem()` on Windows: `GlobalMemoryStatusEx`'s available bytes.
#[cfg(windows)]
pub fn free_memory_bytes() -> Option<f64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: a MEMORYSTATUSEX with its length set, as the call requires.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some(m.ullAvailPhys as f64)
}

/// `process.getuid?.() ?? -1`.
pub fn uid() -> i64 {
    // SAFETY: getuid has no preconditions.
    #[cfg(unix)]
    {
        unsafe { libc::getuid() as i64 }
    }
    #[cfg(windows)]
    {
        -1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn statfs_of_a_file_asks_its_folder() {
        let asked = std::cell::RefCell::new(Vec::new());
        let free = statfs_or_parent(Path::new("/h/.gmax/cache/meta.lmdb"), |p| {
            asked.borrow_mut().push(p.to_path_buf());
            if p.ends_with("meta.lmdb") { Err(std::io::Error::from_raw_os_error(ERROR_DIRECTORY)) } else { Ok(7) }
        });
        assert_eq!(free.unwrap(), 7);
        assert_eq!(asked.borrow().len(), 2);
        let other = statfs_or_parent(Path::new("/x"), |_| Err(std::io::Error::from_raw_os_error(3)));
        assert_eq!(other.unwrap_err().raw_os_error(), Some(3));
    }

    #[test]
    fn home_dir_falls_back_to_userprofile_on_windows() {
        let s = |v: &str| Some(std::ffi::OsString::from(v));
        assert_eq!(home_dir_from(None, s(r"C:\Users\a"), true), r"C:\Users\a");
        assert_eq!(home_dir_from(s(r"C:\h"), s(r"C:\Users\a"), true), r"C:\h");
        assert_eq!(home_dir_from(None, s("/p"), false), "");
        assert_eq!(home_dir_from(s("/home/a"), None, false), "/home/a");
    }
}
