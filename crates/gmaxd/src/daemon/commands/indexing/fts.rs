//! `fts-build`: `Daemon.buildMissingFTSIndex` and
//! `VectorDB.buildMissingFTSIndex`. A full-text index is built once on a
//! store that has none, and only when no project is pending and no index
//! runs; then the served store is opened again so searches adopt it.

use super::ops;
use crate::generation::registry::load_registry;
use crate::lease::{Options, StoreLease};
use crate::write::table::WriteTable;
use anyhow::{Result, anyhow, bail};
use lancedb::index::Index;
use lancedb::index::scalar::FtsIndexBuilder;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// `ftsBuildPromise`: 1 build at a time.
static BUILDING: AtomicBool = AtomicBool::new(false);

/// `Number.parseFloat(process.env[name] ?? fallback)`, kept when finite and
/// positive, in bytes.
fn gb_env(name: &str, fallback: f64) -> f64 {
    let gb = std::env::var(name).ok().and_then(|v| v.trim().parse::<f64>().ok());
    gb.filter(|g| g.is_finite() && *g > 0.0).unwrap_or(fallback) * GIB
}

/// `checkDiskPressure(true)`: critical below `GMAX_DISK_CRITICAL_GB` (5) or
/// when unknown, low below `GMAX_DISK_LOW_GB` (20), else ok.
pub fn disk_pressure(store_dir: &Path) -> &'static str {
    match crate::maint::host::available_disk_bytes(store_dir) {
        Some(free) if (free as f64) >= gb_env("GMAX_DISK_CRITICAL_GB", 5.0) => {
            if (free as f64) < gb_env("GMAX_DISK_LOW_GB", 20.0) { "low" } else { "ok" }
        }
        _ => "critical",
    }
}

/// `withWriteGate`'s checks: `assertMutationAllowed()` and `ensureDiskOk()`.
pub fn write_gate(store_dir: &Path) -> Result<()> {
    if let Some(reason) = crate::meta::store_mutation_denied_reason() {
        bail!("gmax store mutation blocked: {reason}");
    }
    if disk_pressure(store_dir) == "critical" {
        bail!("Disk critically low or unknown \u{2014} writes suspended");
    }
    Ok(())
}

fn error(e: impl std::fmt::Display) -> Value {
    json!({"ok": false, "error": e.to_string()})
}

/// The `fts-build` answer.
pub async fn fts_build(server: &crate::Server) -> Value {
    if server.store.get().is_none() || ops::paused_reason().is_some() {
        return error("daemon resources not ready");
    }
    let pending = match load_registry(&server.home) {
        Ok(all) => all.iter().filter(|p| p.status.as_deref() == Some("pending")).count(),
        Err(e) => return error(format!("{e:#}")),
    };
    if ops::any_active(ops::BULK_INDEX_OPERATIONS) || pending > 0 {
        return error(format!("projects are still being indexed ({pending} pending); retry when they finish"));
    }
    let _op = match ops::admit("fts-build").await {
        Ok(op) => op,
        Err(refusal) => return refusal.response(),
    };
    let store_dir = server.projects.store_dir().to_string();
    let built = tokio::task::spawn_blocking({
        let store_dir = store_dir.clone();
        let handle = tokio::runtime::Handle::current();
        move || build_missing(&store_dir, &handle)
    })
    .await
    .map_err(|e| anyhow!("{e}"))
    .and_then(|r| r);
    match built {
        Ok((status, elapsed_ms)) => {
            // A searcher remembers an FTS miss; the reopened store adopts the
            // index this build made.
            let slot = server.store.clone();
            let handle = tokio::runtime::Handle::current();
            let _ = tokio::task::spawn_blocking(move || slot.after_commit(&handle)).await;
            json!({"ok": true, "status": status, "elapsedMs": elapsed_ms})
        }
        Err(e) => error(format!("{e:#}")),
    }
}

/// `VectorDB.buildMissingFTSIndex` under a shared store lease, on a blocking
/// thread.
fn build_missing(store_dir: &str, handle: &tokio::runtime::Handle) -> Result<(&'static str, u64)> {
    if BUILDING.swap(true, Ordering::SeqCst) {
        bail!("an FTS index build is already running");
    }
    let outcome = (|| {
        let dir = Path::new(store_dir);
        write_gate(dir)?;
        let mut lease = StoreLease::acquire_shared(Options::new(dir).role("gmaxd fts-build"))?;
        let built = handle.block_on(build_on_table(store_dir));
        let released = lease.release();
        let built = built?;
        released?;
        Ok(built)
    })();
    BUILDING.store(false, Ordering::SeqCst);
    outcome
}

async fn build_on_table(store_dir: &str) -> Result<(&'static str, u64)> {
    let _write = crate::write::index_check::write(store_dir);
    let start = Instant::now();
    let db = WriteTable::connect(store_dir).await?;
    let Some(table) = db.open_existing().await? else { bail!("no indexed table to build an FTS index on") };
    let has_fts = || async {
        Ok::<_, anyhow::Error>(
            table
                .list_indices()
                .await?
                .iter()
                .any(|i| i.name == "content_idx" || i.columns.iter().any(|c| c == "content")),
        )
    };
    if has_fts().await? {
        return Ok(("exists", start.elapsed().as_millis() as u64));
    }
    if disk_pressure(Path::new(store_dir)) != "ok" {
        bail!("FTS index build needs disk pressure ok (at least the low-disk threshold free)");
    }
    let created = table
        .create_index(&["content"], Index::FTS(FtsIndexBuilder::default().with_position(true)))
        .replace(false)
        .execute()
        .await;
    if let Err(e) = created {
        // A concurrent owner can only have produced the same single index.
        if !has_fts().await? {
            return Err(e.into());
        }
    }
    let elapsed = start.elapsed().as_millis() as u64;
    eprintln!("[vectordb] FTS index built once: {}", json!({"elapsedMs": elapsed}));
    Ok(("built", elapsed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_pressure_follows_the_thresholds() {
        // SAFETY: the variables are read only by this test's thread here.
        unsafe { std::env::set_var("GMAX_DISK_LOW_GB", "1e12") };
        assert_eq!(disk_pressure(Path::new("/")), "low");
        unsafe { std::env::remove_var("GMAX_DISK_LOW_GB") };
        assert_eq!(disk_pressure(Path::new("/definitely/not/here/at/all")), disk_pressure(Path::new("/")));
    }
}
