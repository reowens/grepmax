//! The store, opened read-only with the `lancedb` crate. Nothing here writes:
//! the table is opened, pinned to its current version and only queried.
//! Under `serve --watch` the watcher's commits make new versions, and the
//! store is opened again on the same Lance session ([`Store::reopen`]), so
//! the caches stay warm.

use anyhow::{Context, Result, anyhow};
use arrow_array::RecordBatch;
use futures::TryStreamExt;
use lancedb::Table;
use lancedb::query::{ExecutableQuery, QueryExecutionOptions};
use std::sync::Arc;
use std::time::Duration;

pub const TABLE_NAME: &str = "chunks";
/// The searcher's LanceDB query deadline (`QUERY_TIMEOUT_MS`).
const QUERY_TIMEOUT: Duration = Duration::from_secs(30);
/// `GMAX_LANCE_INDEX_CACHE_MB` and `GMAX_LANCE_METADATA_CACHE_MB` defaults.
const INDEX_CACHE_MB: usize = 1024;
const METADATA_CACHE_MB: usize = 256;

pub struct Store {
    session: Arc<lance::session::Session>,
    pub table: Table,
    pub version: u64,
    pub rows: usize,
    pub has_doc_status: bool,
    pub fts_available: bool,
    pub fts_index_missing: bool,
    pub indices: Vec<(String, String, Vec<String>)>,
}

fn env_mb(name: &str, fallback: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v.floor() as usize)
        .unwrap_or(fallback)
}

pub fn exec_options() -> QueryExecutionOptions {
    let mut o = QueryExecutionOptions::default();
    o.timeout = Some(QUERY_TIMEOUT);
    o
}

pub async fn collect(q: &impl ExecutableQuery) -> Result<Vec<RecordBatch>> {
    let stream = q.execute_with_options(exec_options()).await?;
    Ok(stream.try_collect::<Vec<_>>().await?)
}

/// What a store's Lance session may cache, in MiB: the size of Node's
/// `native-store` reservation.
pub fn cache_mb() -> usize {
    env_mb("GMAX_LANCE_INDEX_CACHE_MB", INDEX_CACHE_MB) + env_mb("GMAX_LANCE_METADATA_CACHE_MB", METADATA_CACHE_MB)
}

impl Store {
    /// Opens `<dir>/chunks.lance` and pins its current version.
    pub async fn open(dir: &str) -> Result<Self> {
        crate::storage::lance(dir)?;
        Self::read_on(dir, Self::new_session()).await
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn open_encrypted(permit: &crate::storage::DatabasePermit<'_>) -> Result<Self> {
        let dir = permit.lance()?;
        let reader = Self::read_on(&dir, Self::new_session()).await?;
        permit.check()?;
        Ok(reader)
    }

    fn new_session() -> Arc<lance::session::Session> {
        let mb = |n: usize| n * 1024 * 1024;
        Arc::new(lance::session::Session::new(
            mb(env_mb("GMAX_LANCE_INDEX_CACHE_MB", INDEX_CACHE_MB)),
            mb(env_mb("GMAX_LANCE_METADATA_CACHE_MB", METADATA_CACHE_MB)),
            Default::default(),
        ))
    }

    /// `cacheSizeBytes()`: what the Lance session's caches hold.
    pub fn cache_size_bytes(&self) -> u64 {
        self.session.size_bytes()
    }

    /// Opens the store again at its newest version, on this store's session.
    pub async fn reopen(&self, dir: &str) -> Result<Self> {
        crate::storage::lance(dir)?;
        Self::read_on(dir, self.session.clone()).await
    }

    async fn read_on(dir: &str, session: Arc<lance::session::Session>) -> Result<Self> {
        let db = lancedb::connect(dir).session(session.clone()).execute().await.context("connect")?;
        let table = db.open_table(TABLE_NAME).execute().await.context("open table")?;
        let version = table.version().await?;
        table.checkout(version).await?;
        let schema = table.schema().await?;
        let has_doc_status = schema.field_with_name("doc_status").is_ok();
        let listed = table.list_indices().await?;
        let indices: Vec<(String, String, Vec<String>)> =
            listed.iter().map(|i| (i.name.clone(), format!("{:?}", i.index_type), i.columns.clone())).collect();
        // adoptFTSIndex: an index named content_idx or one over content.
        let fts = listed.iter().any(|i| i.name == "content_idx" || i.columns.iter().any(|c| c == "content"));
        let rows = table.count_rows(None).await?;
        Ok(Self {
            session,
            table,
            version,
            rows,
            has_doc_status,
            fts_available: fts,
            fts_index_missing: !fts,
            indices,
        })
    }

    pub fn require_fts(&self) -> Result<()> {
        if self.fts_available { Ok(()) } else { Err(anyhow!("no full-text index")) }
    }
}
