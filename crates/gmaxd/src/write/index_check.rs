//! The path and id index check of `VectorDB` (`src/lib/store/vector-db.ts`):
//! `schedulePathIndexCheck`, run by the index owner (the daemon) once when
//! its maintenance loop starts and again whenever its last write drains
//! (`withWriteGate`'s `finally`), at most once per maintenance interval;
//! then `ensurePathIndex` and `ensureIdIndex` in the background.
//!
//! Node keeps this state on the daemon's 1 `VectorDB`; here each command
//! connects its own [`WriteTable`], so the state is kept per store
//! directory for the whole process: the writes running (`activeWrites`),
//! the time of the last check (`lastPathIndexCheckMs`), the check running
//! (`maintenancePromise`, which under containment only this check sets) and
//! whether the store is closed. Only a store the daemon owns ([`own`]) is
//! checked, so `gmaxd index`, `gmaxd replay` and the other one-shot tools
//! build nothing, as Node's direct-mode `VectorDB` (never an index owner)
//! builds nothing.

use super::table::WriteTable;
use crate::daemon::commands::indexing::fts::{disk_pressure, write_gate};
use crate::lease::{Options, StoreLease};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// `MAINTENANCE_INTERVAL_MS`.
pub const MAINTENANCE_INTERVAL: Duration = Duration::from_millis(5 * 60 * 1000);

#[derive(Default)]
struct Store {
    /// `canBuildIndexes()`: set by [`own`], and true while the predicate
    /// answers true (the daemon passes "not paused", since Node's pause
    /// replaces the owner's `VectorDB` with a paused reader).
    owner: Option<fn() -> bool>,
    active_writes: usize,
    last_check: Option<Instant>,
    running: bool,
    closed: bool,
}

impl Store {
    fn can_build(&self) -> bool {
        self.owner.is_some_and(|still| still())
    }
}

static STORES: LazyLock<Mutex<HashMap<String, Store>>> = LazyLock::new(Default::default);
static SETTLED: Condvar = Condvar::new();

fn stores() -> MutexGuard<'static, HashMap<String, Store>> {
    STORES.lock().unwrap_or_else(|e| e.into_inner())
}

fn key(dir: &str) -> String {
    crate::walk::node_path::resolve(dir)
}

/// `markIndexOwner()` on the daemon's store.
pub fn own(dir: &str, still_owner: fn() -> bool) {
    let mut all = stores();
    let s = all.entry(key(dir)).or_default();
    s.owner = Some(still_owner);
    s.closed = false;
}

/// `startMaintenanceLoop()` under containment: the forced check. Node's
/// check runs before anything creates a table in an empty store (the
/// daemon's table is made on first use), and finds none; `serve` makes the
/// table at startup, so a store with no table yet is answered here as
/// Node's check answers it (both indexes skipped, the time recorded)
/// rather than racing the table's creation.
pub async fn start(dir: &str) {
    let has_table = match WriteTable::connect(dir).await {
        Ok(db) => db.open_existing().await.map(|t| t.is_some()).unwrap_or(true),
        Err(_) => true,
    };
    if has_table {
        schedule(&key(dir), true);
        return;
    }
    let mut all = stores();
    let s = all.entry(key(dir)).or_default();
    if s.can_build() && !s.closed && !s.running && disk_pressure(Path::new(dir)) == "ok" {
        s.last_check = Some(Instant::now());
    }
}

/// `resumeMaintenanceLoop()` under containment: the forced check again,
/// as Node runs it after an `add`, an `index` and a repair that recovered
/// before its drop.
pub fn resume(dir: &str) {
    schedule(&key(dir), true);
}

/// 1 write through `withWriteGate`: counted while it runs; when the last
/// one drains, the check is scheduled.
pub struct Write {
    key: String,
}

/// Enter the write gate of the store at `dir`.
pub fn write(dir: &str) -> Write {
    let key = key(dir);
    stores().entry(key.clone()).or_default().active_writes += 1;
    Write { key }
}

impl Drop for Write {
    fn drop(&mut self) {
        let drained = {
            let mut all = stores();
            let s = all.entry(self.key.clone()).or_default();
            s.active_writes = s.active_writes.saturating_sub(1);
            s.active_writes == 0
        };
        if drained {
            schedule(&self.key, false);
        }
    }
}

/// `lastPathIndexCheckMs = Date.now()`, as `ensureScalarIndex` sets it
/// once it may build.
pub fn checked(dir: &str) {
    stores().entry(key(dir)).or_default().last_check = Some(Instant::now());
}

/// `schedulePathIndexCheck(force)`.
fn schedule(key: &str, force: bool) {
    {
        let mut all = stores();
        let s = all.entry(key.to_string()).or_default();
        if !s.can_build()
            || s.closed
            || s.running
            || (!force && s.last_check.is_some_and(|t| t.elapsed() < MAINTENANCE_INTERVAL))
        {
            return;
        }
        s.running = true;
        // `ensurePathIndex` sets the time before its first await.
        if disk_pressure(Path::new(key)) == "ok" {
            s.last_check = Some(Instant::now());
        }
    }
    let k = key.to_string();
    let spawned = std::thread::Builder::new().name("gmaxd-index-check".into()).spawn(move || {
        run(&k);
        settle(&k);
    });
    if spawned.is_err() {
        settle(key);
    }
}

fn settle(key: &str) {
    if let Some(s) = stores().get_mut(key) {
        s.running = false;
    }
    SETTLED.notify_all();
}

fn can_build(key: &str) -> bool {
    stores().get(key).is_some_and(Store::can_build)
}

fn closed(key: &str) -> bool {
    stores().get(key).is_some_and(|s| s.closed)
}

/// `ensurePathIndex()` then `ensureIdIndex()`, each failure logged as
/// deferred unless the store has closed.
fn run(key: &str) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return eprintln!("[vectordb] Path index check deferred: {e}"),
    };
    let mut lease: Option<StoreLease> = None;
    for (column, name, label) in [("path", "path_idx", "Path"), ("id", "id_idx", "Id")] {
        match rt.block_on(ensure(key, column, name, &mut lease)) {
            Ok(_) => {}
            Err(e) if !closed(key) => eprintln!("[vectordb] {label} index check deferred: {e:#}"),
            Err(_) => {}
        }
    }
    if let Some(mut lease) = lease {
        let _ = lease.release();
    }
}

/// `ensureScalarIndex(column, name)` as the owner runs it: skipped unless
/// it may build and the disk is ok, then through the write gate's checks
/// under the daemon's shared store lease.
async fn ensure(key: &str, column: &str, name: &str, lease: &mut Option<StoreLease>) -> anyhow::Result<&'static str> {
    let dir = Path::new(key);
    if !can_build(key) || disk_pressure(dir) != "ok" {
        return Ok("skipped");
    }
    checked(key);
    write_gate(dir)?;
    if closed(key) {
        anyhow::bail!("VectorDB connection is closed");
    }
    if lease.is_none() {
        *lease = Some(StoreLease::acquire_shared(Options::new(key).role("gmaxd"))?);
    }
    let db = WriteTable::connect(key).await?;
    let (outcome, unindexed, elapsed) = db.scalar_index(column, name).await?;
    if matches!(outcome, "built" | "refreshed") {
        eprintln!(
            "[vectordb] {name} {outcome}: {}",
            json!({"unindexedBefore": unindexed, "elapsedMs": elapsed.as_millis() as u64})
        );
    }
    Ok(outcome)
}

/// `close()`'s part in the check: no check starts after it, a running one
/// is waited for up to `timeout`, and its failure is not logged.
pub fn close(dir: &str, timeout: Duration) {
    let key = key(dir);
    let deadline = Instant::now() + timeout;
    let mut all = stores();
    all.entry(key.clone()).or_default().closed = true;
    while all.get(&key).is_some_and(|s| s.running) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        all = SETTLED.wait_timeout(all, left).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// Whether a check is running on the store at `dir` (`isMaintenanceActive`).
#[allow(dead_code)]
pub fn running(dir: &str) -> bool {
    stores().get(&key(dir)).is_some_and(|s| s.running)
}

#[cfg(test)]
mod tests;
