//! `rotateLogFds` (`src/lib/utils/log-rotate.ts`), run on every heartbeat
//! tick: when `<home>/logs/daemon.log` is over 5 MiB it becomes
//! `daemon.log.prev` (replacing the last one) and stdout and stderr are
//! reopened on a fresh `daemon.log`, whatever they pointed at before.
//!
//! Differs from Node: Node closes fd 1 and 2 and opens the file twice, so
//! the lowest free fds come back as 1 and 2. gmaxd has other threads that
//! may open a file in between, so it opens the file and `dup2`s it onto 1
//! and onto 2 (each its own open, as Node's are); the result is the same.

#[cfg(unix)]
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
#[cfg(windows)]
type RawFd = i32;

/// `MAX_LOG_BYTES`.
pub const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// `path.join(PATHS.logsDir, "daemon.log")`.
pub fn daemon_log(home: &Path) -> PathBuf {
    home.join("logs").join("daemon.log")
}

/// `rotateLogFds(logPath)`: true when it rotated.
pub fn rotate_log_fds(log: &Path) -> bool {
    rotate_onto(log, MAX_LOG_BYTES, [1, 2])
}

pub(super) fn rotate_onto(log: &Path, max_bytes: u64, fds: [RawFd; 2]) -> bool {
    match std::fs::metadata(log) {
        Ok(meta) if meta.len() > max_bytes => {}
        _ => return false,
    }
    let mut prev = log.as_os_str().to_owned();
    prev.push(".prev");
    if std::fs::rename(log, &prev).is_err() {
        return false;
    }
    for fd in fds {
        // `fs.openSync(logPath, "a")`: append, create, mode 0666.
        let Ok(file) = std::fs::OpenOptions::new().append(true).create(true).open(log) else { return false };
        #[cfg(unix)]
        if unsafe { libc::dup2(file.as_raw_fd(), fd) } < 0 {
            return false;
        }
        #[cfg(windows)]
        if !set_std_handle(file, fd) {
            return false;
        }
    }
    true
}

/// Windows has no `dup2` onto the handles the standard library writes:
/// stdout or stderr becomes the file's handle, kept open from then on.
#[cfg(windows)]
fn set_std_handle(file: std::fs::File, fd: RawFd) -> bool {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
    let which = match fd {
        1 => STD_OUTPUT_HANDLE,
        2 => STD_ERROR_HANDLE,
        _ => return false,
    };
    // SAFETY: a handle this process owns, given up to stay open.
    unsafe { SetStdHandle(which, file.into_raw_handle()) != 0 }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gmaxd-rotate-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_log_over_the_size_becomes_prev_and_both_fds_write_a_fresh_one() {
        let dir = scratch("over");
        let log = dir.join("daemon.log");
        let prev = dir.join("daemon.log.prev");
        std::fs::write(&prev, "older").unwrap();
        // 2 stand-ins for stdout and stderr, on the old log.
        let mut a = std::fs::OpenOptions::new().append(true).create(true).open(&log).unwrap();
        let mut b = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        a.write_all(b"0123456789A").unwrap();
        assert!(!rotate_onto(&log, 11, [a.as_raw_fd(), b.as_raw_fd()]), "11 bytes is not over 11");
        b.write_all(b"B").unwrap();
        assert!(rotate_onto(&log, 11, [a.as_raw_fd(), b.as_raw_fd()]));
        a.write_all(b"out\n").unwrap();
        b.write_all(b"err\n").unwrap();
        assert_eq!(std::fs::read_to_string(&prev).unwrap(), "0123456789AB");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "out\nerr\n");
        let mut names: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["daemon.log", "daemon.log.prev"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_log_is_left_alone() {
        let dir = scratch("missing");
        assert!(!rotate_onto(&dir.join("daemon.log"), 0, [-1, -1]));
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
