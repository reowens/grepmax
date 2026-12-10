//! `markdown-status-refresh.ts`: the one-time pass that brings rows written
//! before the `doc_status` column up to date. Once per project root it finds
//! the Markdown files with stored rows whose MetaCache entry was not written
//! with rows since (`docStatusRefresh` other than `"indexed"`), and marks
//! `"pending"` each one that has a status now or is no longer indexable.
//! Marked entries are not cache-current, so the sync or catch-up that follows
//! reprocesses them and rewrites their rows. The marks and the root's marker
//! are written in 1 transaction (`commitDocStatusRefresh`); the store is only
//! read, for its schema.
//!
//! It runs where Node runs it: in `initialSync` before coherence, for an LMDB
//! cache and not on a reset (`src/index/sync.rs`), and at the start of each
//! catch-up walk (`reconcileProject`, `src/index/processor.rs`).

use super::status::read_markdown_doc_status;
use crate::index::meta_port::is_markdown_file;
use crate::meta::MetaCache;
use crate::walk::policy::{DirStatus, FileStatus, ProjectFilePolicy};
use crate::walk::walker::WalkState;
use crate::write::table::WriteTable;
use anyhow::{Result, anyhow, bail};

/// `vectorDb.hasDocStatusColumn()`: false when there is no table.
pub async fn has_doc_status_column(db: &WriteTable) -> Result<bool> {
    let Some(table) = db.open_existing().await? else { return Ok(false) };
    Ok(table.schema().await?.field_with_name("doc_status").is_ok())
}

/// `refreshMarkdownDocStatus`. A file that fails to classify or read is
/// recorded in `state.errors` and leaves the marker unset, so the next sync
/// tries again; an error before or after the scan is returned, and the
/// caller records it at the root as Node's callers do.
#[allow(clippy::too_many_arguments)]
pub async fn refresh_markdown_doc_status(
    policy: &ProjectFilePolicy,
    meta: &MetaCache,
    db: &WriteTable,
    cached_paths: &[String],
    vector_paths: &dyn Fn(&str) -> bool,
    state: &mut WalkState,
    aborted: &dyn Fn() -> bool,
) -> Result<()> {
    let root = policy.project_root.as_str();
    let mut files: Vec<(String, String)> = Vec::new();
    let mut started = false;
    let mut failed = false;
    for file in cached_paths {
        if aborted() {
            return Ok(());
        }
        if !vector_paths(file) || !is_markdown_file(file) {
            continue;
        }
        let Some(cached) = meta.get(file)? else { continue };
        if cached.doc_status_refresh() == Some("indexed") {
            continue;
        }
        if !started {
            if meta.has_doc_status_refresh(root)? {
                return Ok(());
            }
            if !has_doc_status_column(db).await? {
                bail!("Markdown status refresh requires the doc_status column");
            }
            match policy.classify_directory(root) {
                DirStatus::Error { error, .. } => return Err(anyhow!(error)),
                DirStatus::Traverse => {}
                _ => return Ok(()),
            }
            started = true;
        }
        // Ordinary reconciliation retires unavailable or excluded rows; their
        // work is kept in case the file is included again before that commits.
        let keep = match policy.classify_file(file) {
            FileStatus::Error { error, .. } => Err(error),
            FileStatus::Indexable(_) => read_markdown_doc_status(file, root).map(|s| s.is_some()).map_err(|e| e.to_string()),
            FileStatus::Excluded(_) | FileStatus::Missing => Ok(true),
        };
        match keep {
            // An entry always carries a hash; Node's `undefined` hash has no
            // counterpart here.
            Ok(true) => files.push((file.clone(), cached.hash().unwrap_or_default().to_string())),
            Ok(false) => {}
            Err(error) => {
                failed = true;
                state.errors.push((file.clone(), error));
            }
        }
    }
    // An incomplete scan or an interrupted project leaves the marker unset.
    if !started || failed || aborted() {
        return Ok(());
    }
    match policy.classify_directory(root) {
        DirStatus::Error { error, .. } => Err(anyhow!(error)),
        DirStatus::Traverse if !aborted() => meta.commit_doc_status_refresh(root, &files),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
