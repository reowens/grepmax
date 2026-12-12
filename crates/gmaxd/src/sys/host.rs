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
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    // SAFETY: a NUL-terminated path; the other outputs may be null.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
    };
    if ok == 0 { Err(std::io::Error::last_os_error()) } else { Ok(free) }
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
