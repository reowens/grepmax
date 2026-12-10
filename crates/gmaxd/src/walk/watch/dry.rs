//! A [`FileProcessor`] that does what `processOne` in `batch-processor.ts`
//! does up to the worker, with the worker standing in as a reader: it
//! classifies, takes the cache and mtime fast paths, reads the file as
//! `orchestrator.ts`'s `processFile` does (a stable read, then the
//! non-indexable, empty, binary and generated checks), classifies again and
//! keeps a meta entry per file in memory. Nothing is chunked, embedded or
//! written to a store; a file that would be chunked counts as having rows.
//!
//! `GMAXD_DRY_DELAY=<path>:<ms>` (or `GMAX_DRY_DELAY`, the Node harness's
//! name) pauses the worker read of that one file, absolute or relative to the
//! root, between its first stat and the read.

use super::super::content::{SnapshotError, has_null_byte, is_generated_content, mtime_ms, read_file_snapshot_delayed};
use super::super::node_path::relative;
use super::super::patterns::is_indexable_file;
use super::super::policy::{FileStatus, ProjectFilePolicy};
use super::queue::{FileEvent, FileOutcome, FileProcessor, Recheck, WriteError};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// The fields of a `MetaEntry` the queue's decisions read. Every entry is at
/// the current hash version and has an explicit vector state.
#[derive(Clone, Debug, PartialEq)]
pub struct DryMeta {
    pub hash: String,
    pub mtime_ms: f64,
    pub size: u64,
    pub has_vectors: bool,
}

pub struct DryProcessor {
    policy: Rc<ProjectFilePolicy>,
    pub cache: HashMap<String, DryMeta>,
    /// Paths with rows in the stand-in store.
    pub rows: HashSet<String>,
    delay: Option<(String, Duration)>,
}

/// `<path>:<ms>`, split at the last colon.
pub fn parse_delay(value: &str) -> Option<(String, Duration)> {
    let (path, ms) = value.rsplit_once(':')?;
    let ms: u64 = ms.trim().parse().ok()?;
    (!path.is_empty()).then(|| (path.to_string(), Duration::from_millis(ms)))
}

fn snapshot_mtime_ms(mtime: (i64, i64)) -> f64 {
    mtime.0 as f64 * 1000.0 + mtime.1 as f64 / 1e6
}

fn sha256_hex(buffer: &[u8]) -> String {
    Sha256::digest(buffer).iter().map(|b| format!("{b:02x}")).collect()
}

/// `isFileCached`: millisecond-truncated mtime and size.
fn is_file_cached(cached: &DryMeta, mtime: f64, size: u64) -> bool {
    cached.mtime_ms.trunc() == mtime.trunc() && cached.size == size
}

/// A failed read as `processOne`'s catch sees it: ENOENT is a delete, any
/// other error a retry.
fn read_failed(err: &SnapshotError) -> FileOutcome<DryMeta> {
    match err {
        SnapshotError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => FileOutcome::PureDelete,
        _ => FileOutcome::Retry,
    }
}

impl DryProcessor {
    pub fn new(policy: Rc<ProjectFilePolicy>) -> Self {
        let delay = std::env::var("GMAXD_DRY_DELAY")
            .ok()
            .or_else(|| std::env::var("GMAX_DRY_DELAY").ok())
            .and_then(|v| parse_delay(&v));
        DryProcessor { policy, cache: HashMap::new(), rows: HashSet::new(), delay }
    }

    fn delay_for(&self, abs_path: &str) -> Option<Duration> {
        let (path, ms) = self.delay.as_ref()?;
        let root = &self.policy.project_root;
        (path == abs_path || *path == relative(root, abs_path)).then_some(*ms)
    }

    /// `reconcileMetaEntry` for an entry this processor wrote: `true` when
    /// the catch-up must reprocess the file.
    pub fn needs_reprocess(&self, abs_path: &str) -> bool {
        match self.cache.get(abs_path) {
            None => true,
            Some(entry) => entry.has_vectors != self.rows.contains(abs_path),
        }
    }

    /// The paths a catch-up treats as known: meta entries and stored rows.
    pub fn known_paths(&self) -> Vec<String> {
        let mut known: Vec<String> = self.cache.keys().cloned().collect();
        known.extend(self.rows.iter().filter(|p| !self.cache.contains_key(*p)).cloned());
        known.sort();
        known
    }
}

impl FileProcessor for DryProcessor {
    type Meta = DryMeta;

    fn meta_has(&self, path: &str) -> bool {
        self.cache.contains_key(path)
    }

    fn process_one(&mut self, abs_path: &str, event: FileEvent, force: bool, disk_critical: bool) -> FileOutcome<DryMeta> {
        let stat = match self.policy.classify_file(abs_path) {
            FileStatus::Error { .. } => return FileOutcome::Retry,
            FileStatus::Excluded(_) | FileStatus::Missing => {
                return if event == FileEvent::Unlink || self.cache.contains_key(abs_path) {
                    FileOutcome::PureDelete
                } else {
                    FileOutcome::Unchanged
                };
            }
            FileStatus::Indexable(stat) => stat,
        };
        if disk_critical {
            return FileOutcome::Defer { reason: "disk-pressure", stop: false, backend_unavailable: false };
        }
        let (stat_mtime, stat_size) = (mtime_ms(&stat), stat.len());
        let cached = self.cache.get(abs_path).cloned();
        if !force && cached.as_ref().is_some_and(|c| is_file_cached(c, stat_mtime, stat_size)) {
            return FileOutcome::Unchanged;
        }
        let root = self.policy.project_root.clone();
        if !force && let Some(c) = cached.as_ref().filter(|c| !c.hash.is_empty() && c.size == stat_size) {
            let snapshot = match read_file_snapshot_delayed(abs_path, Some(&root), None) {
                Ok(s) => s,
                Err(e) => return read_failed(&e),
            };
            if snapshot.size != stat_size || snapshot_mtime_ms(snapshot.mtime) != stat_mtime {
                // "File changed after policy classification"
                return FileOutcome::Retry;
            }
            if sha256_hex(&snapshot.buffer) == c.hash {
                let meta = DryMeta { mtime_ms: snapshot_mtime_ms(snapshot.mtime), ..c.clone() };
                return FileOutcome::Updated { meta, replace: false, reindexed: false };
            }
        }
        // The worker's read.
        let snapshot = match read_file_snapshot_delayed(abs_path, Some(&root), self.delay_for(abs_path)) {
            Ok(s) => s,
            Err(e) => return read_failed(&e),
        };
        let hash = sha256_hex(&snapshot.buffer);
        let result_mtime = snapshot_mtime_ms(snapshot.mtime);
        let should_delete = !is_indexable_file(abs_path, snapshot.size)
            || snapshot.buffer.is_empty()
            || has_null_byte(&snapshot.buffer)
            || is_generated_content(&snapshot.buffer, Some(abs_path));
        let has_vectors = !should_delete;
        // Policy and the file may have changed while the worker ran.
        let current = match self.policy.classify_file(abs_path) {
            FileStatus::Error { .. } => return FileOutcome::Retry,
            FileStatus::Excluded(_) | FileStatus::Missing => return FileOutcome::PureDelete,
            FileStatus::Indexable(current) => current,
        };
        if mtime_ms(&current) != result_mtime || current.len() != snapshot.size {
            return FileOutcome::Retry;
        }
        let meta = DryMeta { hash: hash.clone(), mtime_ms: result_mtime, size: snapshot.size, has_vectors };
        if !force && cached.as_ref().is_some_and(|c| c.hash == hash && c.has_vectors == has_vectors) {
            return FileOutcome::Updated { meta, replace: false, reindexed: false };
        }
        FileOutcome::Updated { meta, replace: true, reindexed: true }
    }

    fn recheck(&mut self, path: &str) -> Recheck {
        match self.policy.classify_file(path) {
            FileStatus::Indexable(_) => Recheck::Present,
            FileStatus::Excluded(_) | FileStatus::Missing => Recheck::Gone,
            FileStatus::Error { .. } => Recheck::Error,
        }
    }

    fn write(&mut self, deletes: &[String], meta: &[(String, DryMeta, bool)], meta_deletes: &[String]) -> Result<(), WriteError> {
        for path in deletes {
            self.rows.remove(path);
        }
        for (path, entry, replaced) in meta {
            if *replaced && entry.has_vectors {
                self.rows.insert(path.clone());
            }
            self.cache.insert(path.clone(), entry.clone());
        }
        for path in meta_deletes {
            self.cache.remove(path);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(name: &str) -> (String, DryProcessor) {
        let dir = std::env::temp_dir().join(format!("gmaxd-dry-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.to_string_lossy().into_owned();
        (root.clone(), DryProcessor::new(Rc::new(ProjectFilePolicy::new(&root))))
    }

    #[test]
    fn parses_the_delay() {
        assert_eq!(parse_delay("src/a.ts:1500"), Some(("src/a.ts".into(), Duration::from_millis(1500))));
        assert_eq!(parse_delay("/r/a:b.ts:20"), Some(("/r/a:b.ts".into(), Duration::from_millis(20))));
        assert_eq!(parse_delay("a.ts"), None);
    }

    #[test]
    fn indexes_then_skips_then_deletes() {
        let (root, mut p) = setup("cycle");
        let file = format!("{root}/a.ts");
        std::fs::write(&file, "export const a = 1;\n").unwrap();
        let FileOutcome::Updated { meta, replace: true, reindexed: true } = p.process_one(&file, FileEvent::Change, true, false) else {
            panic!("a new file is indexed")
        };
        p.write(&[file.clone()], &[(file.clone(), meta, true)], &[]).unwrap();
        assert!(p.rows.contains(&file) && !p.needs_reprocess(&file));
        // startWatcher's visit queues every walked file, cached or not.
        use super::super::cli::{Visit, WatchProcessor};
        let mut state = crate::walk::walker::WalkState::default();
        assert_eq!(p.visit(&file, "a.ts", &mut state), Visit::Queue { force_reprocess: false, counted: true });
        assert!(!p.catchup_scan());
        assert!(matches!(p.process_one(&file, FileEvent::Change, false, false), FileOutcome::Unchanged));
        std::fs::remove_file(&file).unwrap();
        assert!(matches!(p.process_one(&file, FileEvent::Unlink, false, false), FileOutcome::PureDelete));
        assert_eq!(p.recheck(&file), Recheck::Gone);
    }

    #[test]
    fn an_unknown_excluded_path_is_skipped_and_an_empty_file_has_no_rows() {
        let (root, mut p) = setup("excluded");
        let gone = format!("{root}/gone.ts");
        assert!(matches!(p.process_one(&gone, FileEvent::Change, false, false), FileOutcome::Unchanged));
        let generated = format!("{root}/g.ts");
        std::fs::write(&generated, "// @generated by a tool\nexport {};\n").unwrap();
        match p.process_one(&generated, FileEvent::Change, true, false) {
            FileOutcome::Updated { meta, reindexed: true, .. } => assert!(!meta.has_vectors),
            other => panic!("{other:?}"),
        }
    }
}
