//! The worker's `processFile` (`WorkerOrchestrator.processFile` in
//! `src/lib/workers/orchestrator.ts`) as both indexing paths call it: a stable
//! read contained in the project, the content hash, the non-indexable, empty,
//! binary and machine-generated skips (`shouldDelete`), chunking, then
//! embedding every row whose reuse key the caller does not already hold.
//!
//! [`Worker`] is the step; [`EmbedWorker`] runs it in process with the
//! embedder's models, and the unit tests put a stand-in behind it.

use crate::chunk::prepare_file;
use crate::embed::{Embedder, embed_rows_until};
use crate::walk::content::{SnapshotError, read_file_snapshot};
use crate::walk::patterns::is_indexable_file;
use crate::write::rows::{Record, prepare_records};
use std::collections::HashSet;
use std::sync::Arc;

/// `ProcessFileResult`.
#[derive(Debug)]
pub struct FileResult {
    pub hash: String,
    pub mtime_ms: f64,
    pub size: u64,
    pub should_delete: bool,
    /// `vectors`, each with a fresh id; a reused row's embedding is empty
    /// until the caller fills it from the stored row.
    pub records: Vec<Record>,
    /// `reused`: each reused row's index and key.
    pub reused: Vec<(usize, String)>,
}

/// How a failed `processFile` reaches its caller: a missing file (ENOENT) is
/// a delete to both callers, anything else a failure.
#[derive(Debug)]
pub enum WorkerError {
    NotFound(String),
    Failed(String),
}

impl std::fmt::Display for WorkerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkerError::NotFound(m) | WorkerError::Failed(m) => f.write_str(m),
        }
    }
}

impl From<SnapshotError> for WorkerError {
    fn from(e: SnapshotError) -> Self {
        match e {
            SnapshotError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => WorkerError::NotFound(e.to_string()),
            other => WorkerError::Failed(other.to_string()),
        }
    }
}

pub fn snapshot_mtime_ms(mtime: (i64, i64)) -> f64 {
    mtime.0 as f64 * 1000.0 + mtime.1 as f64 / 1e6
}

pub trait Worker {
    /// `processFile({ path, absolutePath, projectRoot, reusableKeys })`.
    fn process_file(
        &self,
        abs_path: &str,
        project_root: &str,
        reusable_keys: Option<&HashSet<String>>,
    ) -> Result<FileResult, WorkerError> {
        self.process_file_until(abs_path, project_root, reusable_keys, &|| false)
    }

    /// `processFile(input, signal)`: `stop` is asked before each row is
    /// embedded, and a stop fails the file as the worker's `AbortError` does.
    fn process_file_until(
        &self,
        abs_path: &str,
        project_root: &str,
        reusable_keys: Option<&HashSet<String>>,
        stop: &dyn Fn() -> bool,
    ) -> Result<FileResult, WorkerError>;

    /// A watched file can report ready work still waiting behind the batch's
    /// dispatch window. Only workers that scale their pool need this count.
    fn process_watched_file(
        &self,
        abs_path: &str,
        project_root: &str,
        reusable_keys: Option<&HashSet<String>>,
        _live_backlog: usize,
        stop: &dyn Fn() -> bool,
    ) -> Result<FileResult, WorkerError> {
        self.process_file_until(abs_path, project_root, reusable_keys, stop)
    }

    /// This worker as one a watcher batch can run on other threads, several
    /// files at once, as Node's batch hands files to its pool; `None` keeps
    /// every file on the batch's thread.
    fn shared(&self) -> Option<Arc<dyn Worker + Send + Sync>> {
        None
    }
}

/// The read and the skips; `None` rows mean `shouldDelete`.
pub fn read_and_chunk(
    abs_path: &str,
    project_root: &str,
) -> Result<(String, f64, u64, Option<Vec<crate::chunk::chunker::PreparedRow>>), WorkerError> {
    let snapshot = read_file_snapshot(abs_path, Some(project_root))?;
    let mtime_ms = snapshot_mtime_ms(snapshot.mtime);
    if !is_indexable_file(abs_path, snapshot.size) {
        let hash = crate::chunk::sha256_hex(&snapshot.buffer);
        return Ok((hash, mtime_ms, snapshot.size, None));
    }
    let f = prepare_file(abs_path, &snapshot.buffer);
    let rows = if f.skipped.is_some() { None } else { Some(f.rows) };
    Ok((f.hash, mtime_ms, snapshot.size, rows))
}

/// The worker on the embedder's models, which a serving process shares with
/// its query encoder.
pub struct EmbedWorker {
    pub embedder: Arc<Embedder>,
}

impl Worker for EmbedWorker {
    fn process_file_until(
        &self,
        abs_path: &str,
        project_root: &str,
        reusable_keys: Option<&HashSet<String>>,
        stop: &dyn Fn() -> bool,
    ) -> Result<FileResult, WorkerError> {
        process_with(abs_path, project_root, |rows| embed_rows_until(&self.embedder, rows, reusable_keys, stop))
    }
}

/// `processFile` with the rows embedded by `embed`.
pub fn process_with(
    abs_path: &str,
    project_root: &str,
    embed: impl FnOnce(&[crate::chunk::chunker::PreparedRow]) -> anyhow::Result<crate::embed::EmbeddedRows>,
) -> Result<FileResult, WorkerError> {
    let (hash, mtime_ms, size, rows) = read_and_chunk(abs_path, project_root)?;
    let Some(rows) = rows else {
        return Ok(FileResult { hash, mtime_ms, size, should_delete: true, records: Vec::new(), reused: Vec::new() });
    };
    crate::walk::private::check_sources([abs_path]).map_err(|e| WorkerError::Failed(e.to_string()))?;
    let embedded = embed(&rows).map_err(|e| WorkerError::Failed(format!("{e:#}")))?;
    let mut records = prepare_records(abs_path, &hash, rows);
    for (r, e) in records.iter_mut().zip(embedded.embeddings) {
        if let Some(e) = e {
            r.embedding = e.into();
        }
    }
    Ok(FileResult { hash, mtime_ms, size, should_delete: false, records, reused: embedded.reused })
}

/// `processFile` on the MLX sidecar first (an embed mode other than `cpu`):
/// the gemma2 tier's document side ([`embed_rows_gemma2`]) when `backend`
/// carries its contract, else [`crate::embed::embed_rows_mlx`].
pub fn process_mlx(
    embedder: &Embedder,
    abs_path: &str,
    project_root: &str,
    reusable_keys: Option<&HashSet<String>>,
    stop: &dyn Fn() -> bool,
    client: &crate::embed::mlx::Client,
    backend: &crate::embed::mlx::Backend,
    warned: &std::sync::atomic::AtomicBool,
) -> Result<FileResult, WorkerError> {
    process_with(abs_path, project_root, |rows| {
        if backend.contract.is_some() {
            embed_rows_gemma2(embedder, rows, project_root, abs_path, stop, client, backend)
        } else {
            crate::embed::embed_rows_mlx(embedder, rows, reusable_keys, stop, client, backend, warned)
        }
    })
}

/// `computeHybrid` as the gemma2 tier runs it: no row is reused (the dense
/// input holds the file's title, which a content-only reuse key cannot
/// vouch for), the sidecar embeds each row's `gemma2Document` text in
/// batches of the MLX request size, and ColBERT the row's own text. A batch
/// the sidecar does not answer fails the file: the tier never falls back to
/// ONNX (`isOnnxFallbackCompatible`).
pub fn embed_rows_gemma2(
    embedder: &Embedder,
    rows: &[crate::chunk::chunker::PreparedRow],
    project_root: &str,
    file: &str,
    stop: &dyn Fn() -> bool,
    client: &crate::embed::mlx::Client,
    backend: &crate::embed::mlx::Backend,
) -> anyhow::Result<crate::embed::EmbeddedRows> {
    let documents =
        rows.iter().map(|r| crate::generation::gemma2_document(&r.content, project_root, file)).collect::<anyhow::Result<Vec<_>>>()?;
    let mut embeddings = Vec::with_capacity(rows.len());
    for (batch, texts) in rows.chunks(crate::embed::mlx_batch_size()).zip(documents.chunks(crate::embed::mlx_batch_size())) {
        if stop() {
            anyhow::bail!("The operation was aborted");
        }
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let Some(dense) = client.embed(&texts, backend)? else {
            anyhow::bail!(
                "MLX embedding model {} is unavailable; ONNX fallback is disabled for this custom embedding generation",
                backend.model
            );
        };
        for (row, vector) in batch.iter().zip(dense) {
            if stop() {
                anyhow::bail!("The operation was aborted");
            }
            embeddings.push(Some(embedder.embed_with(&row.content, vector)?));
        }
    }
    Ok(crate::embed::EmbeddedRows { embeddings, reused: Vec::new() })
}
