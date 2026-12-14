//! `src/lib/index/watcher-errors.ts`: which backend errors are gaps a rescan
//! covers, and which subscribe failures came from a folder that vanished.

use super::super::node_path::{is_absolute, relative, sep};
use std::sync::LazyLock;

/// A watcher error as the subscription sees it. `code` and `path` are the
/// errno name and path an `ErrnoException` would carry.
#[derive(Debug, Clone)]
pub struct WatchError {
    pub message: String,
    pub code: Option<String>,
    pub path: Option<String>,
    /// `CoverageGap`: a gap gmax infers where the backend reports none.
    pub coverage_gap: bool,
}

impl WatchError {
    pub fn message(message: impl Into<String>) -> Self {
        WatchError { message: message.into(), code: None, path: None, coverage_gap: false }
    }

    pub fn coverage_gap(message: impl Into<String>) -> Self {
        WatchError { coverage_gap: true, ..Self::message(message) }
    }
}

impl std::fmt::Display for WatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// `isFSEventsGap`.
pub fn is_fsevents_gap(error: &WatchError) -> bool {
    matches!(
        error.message.as_str(),
        "Events were dropped by the FSEvents client. File system must be re-scanned."
            | "Events were dropped by the kernel. File system must be re-scanned."
            | "Too many events. File system must be re-scanned."
    )
}

/// `isEventGap`.
pub fn is_event_gap(error: &WatchError) -> bool {
    error.coverage_gap || is_fsevents_gap(error)
}

pub const FSEVENTS_GAP_SCAN_INTERVAL_MS: u64 = 30_000;

const MISSING: &str = "(?:No such file or directory|Not a directory)";
static MISSING_IN_CRAWL: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(&format!("^{MISSING}$")).unwrap());
static MISSING_WATCH: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(&format!("^inotify_add_watch on '(.+)' failed: {MISSING}$")).unwrap());

fn is_inside(root: &str, target: &str) -> bool {
    let rel = relative(root, target);
    !rel.is_empty() && rel != ".." && !rel.starts_with(&format!("..{}", sep())) && !is_absolute(&rel)
}

/// `vanishedSubscribePath`: the folder inside the root whose disappearance
/// failed a subscribe, `Some("")` when the crawl names none, else `None`.
pub fn vanished_subscribe_path(error: &WatchError, root: &str) -> Option<String> {
    if matches!(error.code.as_deref(), Some("ENOENT") | Some("ENOTDIR")) {
        return error.path.as_ref().filter(|t| is_inside(root, t)).cloned();
    }
    if let Some(c) = MISSING_WATCH.captures(&error.message) {
        let watched = c[1].to_string();
        return if is_inside(root, &watched) { Some(watched) } else { None };
    }
    if MISSING_IN_CRAWL.is_match(&error.message) { Some(String::new()) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_like_node() {
        assert!(is_event_gap(&WatchError::message("Too many events. File system must be re-scanned.")));
        assert!(is_event_gap(&WatchError::coverage_gap("possible inotify overflow")));
        assert!(!is_event_gap(&WatchError::message("boom")));
        let e = WatchError::message("inotify_add_watch on '/r/a/b' failed: No such file or directory");
        assert_eq!(vanished_subscribe_path(&e, "/r").as_deref(), Some("/r/a/b"));
        assert_eq!(vanished_subscribe_path(&e, "/x"), None);
        assert_eq!(vanished_subscribe_path(&WatchError::message("Not a directory"), "/r").as_deref(), Some(""));
        let enoent = WatchError { code: Some("ENOENT".into()), path: Some("/r".into()), ..WatchError::message("x") };
        assert_eq!(vanished_subscribe_path(&enoent, "/r"), None, "the root itself is not inside the root");
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn inside_on_windows() {
        crate::paths::as_windows(|| {
            assert!(is_inside(r"C:\p", r"C:\p\src"));
            assert!(!is_inside(r"C:\p\a", r"C:\p\b"));
            assert!(!is_inside(r"C:\p", r"D:\p"));
        });
    }
}
