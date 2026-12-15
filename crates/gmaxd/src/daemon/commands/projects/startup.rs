//! What the project commands need before the socket listens: the daemon's
//! `activeConfig`, read once, and a `chunks` table in the served store (a
//! paused start serves only one already there).

use crate::daemon::commands::indexing::fts::disk_pressure;
use crate::lease::{Options, StoreLease};
use crate::write::table::WriteTable;
use anyhow::{Result, bail};
use serde_json::{Map, Value};
use std::path::Path;
use std::sync::OnceLock;

static ACTIVE: OnceLock<Map<String, Value>> = OnceLock::new();

/// `activeConfig`: `readGlobalConfig()` as the daemon started with it.
pub fn active_config() -> Option<&'static Map<String, Value>> {
    ACTIVE.get()
}

/// Startup: keep `activeConfig`, then make sure the store has its table.
pub async fn prepare(home: &Path, store_dir: &str) -> Result<()> {
    let _ = ACTIVE.set(crate::walk::config::read_global_config(home));
    ensure_table(store_dir).await
}

/// A paused start: keep `activeConfig`, and whether the store has a table
/// to serve. Nothing is created: Node's paused `VectorDB` is read-only.
pub fn prepare_paused(home: &Path, store_dir: &str) -> bool {
    let _ = ACTIVE.set(crate::walk::config::read_global_config(home));
    Path::new(store_dir).join(format!("{}.lance", crate::store::TABLE_NAME)).is_dir()
}

/// What a paused read-only `VectorDB` throws when the store has no table:
/// `getDb()`'s refusal to create a missing store folder, else
/// `ensureTable()`'s.
pub fn no_table(store_dir: &str) -> &'static str {
    if Path::new(store_dir).exists() {
        "gmax store is quarantined and has no existing table"
    } else {
        "gmax store is read-only"
    }
}

/// `VectorDB.ensureTable()` for a store with no table: refused while store
/// mutation is denied or the disk is critically low, as Node's gated branch
/// finds no existing table; otherwise the table is created under a shared
/// store lease. A store that has its table is left alone.
pub async fn ensure_table(store_dir: &str) -> Result<()> {
    std::fs::create_dir_all(store_dir)?;
    let db = WriteTable::connect(store_dir).await?;
    if db.open_existing().await?.is_some() {
        return Ok(());
    }
    if crate::meta::store_mutation_denied_reason().is_some() || disk_pressure(Path::new(store_dir)) == "critical" {
        bail!("gmax store is quarantined and has no existing table");
    }
    let dir = store_dir.to_string();
    let mut lease =
        tokio::task::spawn_blocking(move || StoreLease::acquire_shared(Options::new(&dir).role("gmaxd serve"))).await??;
    let made = db.ensure_table().await.map(drop);
    let released = tokio::task::spawn_blocking(move || lease.release()).await?;
    made?;
    released
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_store_with_no_table_gets_one_and_keeps_it() {
        let dir = std::env::temp_dir().join(format!("gmaxd-projects-startup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = dir.join("lancedb").to_string_lossy().into_owned();
        ensure_table(&store).await.unwrap();
        let db = WriteTable::connect(&store).await.unwrap();
        let table = db.open_existing().await.unwrap().expect("the table is made");
        assert_eq!(table.count_rows(None).await.unwrap(), 0);
        ensure_table(&store).await.unwrap();
        assert!(crate::store::Store::open(&store).await.is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
