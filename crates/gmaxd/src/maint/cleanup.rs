//! Version cleanup: `lance-maintenance/prune.py` (the prune itself),
//! `src/lib/store/lance-cleanup.ts` `pruneVersions` (the attempt receipt and
//! result checks) and `version-cleanup.ts` `runVersionCleanup` (a 2 minute
//! retention, at most 128 versions a pass, the policy receipt). Deletes only
//! old manifests and the files no retained version references; never writes
//! rows, compacts or builds indexes.

use super::host::{self, MIB, now_ms};
use crate::lease::{ExclusiveCheck, StoreLease};
use anyhow::{Context, Result, bail, ensure};
use lance::Dataset;
use lance::dataset::builder::DatasetBuilder;
use lance::dataset::cleanup::CleanupPolicyBuilder;
use lance::index::DatasetIndexExt;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A stop flag set where Node's `signal.throwIfAborted()` throws the
/// signal's reason; the caller answers it with that reason.
#[derive(Debug)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Aborted")
    }
}

impl std::error::Error for Stopped {}

fn stopped(stop: Option<&AtomicBool>) -> bool {
    stop.is_some_and(|s| s.load(Ordering::SeqCst))
}

/// The helper's abort (`runCleanupProcess`'s `stop("Cleanup cancelled")`).
const CANCELLED: &str = "Cleanup cancelled; cleanup completion is uncertain";

pub const VERSION_RETENTION_MS: i64 = 2 * 60_000;
pub const MAX_CLEANUP_VERSIONS: usize = 128;
const MAX_VERSIONS: usize = 100_000;
const MAX_PROTECTED_VERSIONS: usize = 256;
const CACHE_BYTES: usize = 8 * 1024 * 1024;
pub const FULL_TABLE_MAINTENANCE_DISABLED_REASON: &str =
    "full-table maintenance disabled by host-safety containment; version cleanup runs independently";

pub async fn open(table: &Path, version: Option<u64>) -> Result<Dataset> {
    let mut b = DatasetBuilder::from_uri(&table.to_string_lossy())
        .with_index_cache_size_bytes(CACHE_BYTES)
        .with_metadata_cache_size_bytes(CACHE_BYTES);
    if let Some(v) = version {
        b = b.with_version(v);
    }
    Ok(b.load().await?)
}

pub async fn tag_versions(ds: &Dataset) -> Result<BTreeMap<String, Value>> {
    Ok(ds.tags().list().await?.into_iter().map(|(k, v)| (k, serde_json::to_value(v).unwrap_or(Value::Null))).collect())
}

/// One index segment as comparable text (the fields `list_indices` reports).
pub fn index_text(i: &lance::table::format::IndexMetadata) -> String {
    let frags: Option<Vec<u32>> = i.fragment_bitmap.as_ref().map(|b| b.iter().collect());
    let details = i.index_details.as_ref().map(|d| (d.type_url.clone(), host_hex(&d.value)));
    let files: Option<Vec<(String, u64)>> = i.files.as_ref().map(|f| f.iter().map(|x| (x.path.clone(), x.size_bytes)).collect());
    json!({
        "name": i.name, "uuid": i.uuid.to_string(), "fields": i.fields, "version": i.dataset_version,
        "fragment_ids": frags, "details": details, "index_version": i.index_version,
        "base_id": i.base_id, "files": files,
    })
    .to_string()
}

fn host_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `snapshot`: fragment metadata, indices, schema and tags of a version.
pub async fn snapshot(ds: &Dataset) -> Result<String> {
    let fragments = serde_json::to_value(ds.fragments().as_ref())?;
    let mut indices: Vec<String> = ds.load_indices().await?.iter().map(index_text).collect();
    indices.sort();
    Ok(json!([fragments, indices, format!("{:?}", ds.schema()), tag_versions(ds).await?]).to_string())
}

fn check(store: &Path) -> Result<()> {
    host::assert_mutation_allowed(store)?;
    // Reclamation needs metadata space, never room for a second copy.
    match host::available_disk_bytes(store) {
        Some(free) if free >= MIB => Ok(()),
        _ => bail!("version cleanup metadata disk headroom unavailable"),
    }
}

/// `prune.py` prune: the protected set, the eligible list (the oldest
/// `max_versions` of it when given), the explicit-version cleanup and the
/// checks after it. `admit` is the deletion admission, run just before
/// anything is deleted: the daemon's own disk and mutation check, or
/// `gmax recover`'s recovery admission.
#[allow(clippy::too_many_arguments)]
pub async fn prune<F: Fn() -> Result<()>>(
    store: &Path,
    root: &Path,
    expected: u64,
    cutoff_ms: i64,
    max_versions: Option<usize>,
    owner: &ExclusiveCheck,
    stop: Option<&AtomicBool>,
    admit: &F,
) -> Result<Value> {
    ensure!(root.is_dir() && root.extension().is_some_and(|e| e == "lance"), "Cleanup requires a local Lance table directory");
    owner.verify(store)?;
    ensure!(expected >= 1, "Cleanup requires a positive current version");
    ensure!(cutoff_ms <= now_ms(), "Cleanup cutoff must not be in the future");
    ensure!(max_versions.is_none_or(|n| (1..=128).contains(&n)), "Invalid bounded prune version count");
    let (before_bytes, before_allocated, before_free) = host::measure(root)?;
    let ds = open(root, None).await?;
    ensure!(ds.version().version == expected && ds.latest_version_id().await? == expected, "Table changed before cleanup");
    let current = snapshot(&ds).await?;
    let fragments = ds.fragments().len();
    let all_versions = ds.versions().await?;
    ensure!(all_versions.len() <= MAX_VERSIONS, "Recovery exceeded bounded version count");
    let mut protected: BTreeSet<u64> = BTreeSet::from([expected]);
    for tag in ds.tags().list().await?.values() {
        protected.insert(tag.version);
    }
    let mut versions = vec![];
    for v in &all_versions {
        let ms = v.timestamp.timestamp_millis();
        if ms >= cutoff_ms {
            protected.insert(v.version);
        }
        if !protected.contains(&v.version) && ms < cutoff_ms {
            versions.push(v.version);
        }
    }
    let eligible = versions.len();
    if let Some(n) = max_versions {
        versions.sort_unstable();
        versions.truncate(n);
    }
    let retained: BTreeSet<u64> = all_versions.iter().map(|v| v.version).filter(|v| !versions.contains(v)).collect();
    ensure!(ds.latest_version_id().await? == expected, "Table or exclusive ownership changed during cleanup admission");
    owner.verify(store)?;
    ensure!(protected.len() <= MAX_PROTECTED_VERSIONS, "Protected metadata exceeds bounded recovery version count");
    let mut protected_state = BTreeMap::new();
    for v in &protected {
        protected_state.insert(*v, snapshot(&open(root, Some(*v)).await?).await?);
    }
    // The deletion admission: the parent's check again before deleting.
    ensure!(!stopped(stop), CANCELLED);
    admit()?;
    ensure!(ds.latest_version_id().await? == expected, "Table or exclusive ownership changed at deletion boundary");
    owner.verify(store)?;
    let stats = if versions.is_empty() {
        None
    } else {
        let policy = CleanupPolicyBuilder::default()
            .versions(versions.clone())?
            .delete_unverified(false)
            .error_if_tagged_old_versions(true)
            .delete_rate_limit(32)?
            .build();
        Some(ds.cleanup_with_policy(policy).await?)
    };
    let fresh = open(root, None).await?;
    let remaining: BTreeSet<u64> = fresh.versions().await?.iter().map(|v| v.version).collect();
    ensure!(
        fresh.version().version == expected
            && fresh.latest_version_id().await? == expected
            && snapshot(&fresh).await? == current
            && remaining == retained
            && versions.iter().all(|v| !remaining.contains(v))
            && owner.verify(store).is_ok(),
        "Current/protected state or exclusive ownership changed; no retry"
    );
    for (v, digest) in &protected_state {
        ensure!(snapshot(&open(root, Some(*v)).await?).await? == *digest, "Protected state changed; no retry");
    }
    let (after_bytes, after_allocated, after_free) = host::measure(root)?;
    Ok(json!({
        "engine": "15.0.0", "version": expected,
        "fragments": fragments,
        "bytesRemoved": stats.as_ref().map_or(0, |s| s.bytes_removed),
        "versionsRemoved": stats.as_ref().map_or(0, |s| s.old_versions),
        "rewritten": false,
        "eligibleVersionsRemaining": eligible - versions.len(),
        "fileBytesBefore": before_bytes, "fileBytesAfter": after_bytes,
        "allocatedBytesBefore": before_allocated, "allocatedBytesAfter": after_allocated,
        "freeBytesBefore": before_free, "freeBytesAfter": after_free,
    }))
}

fn prune_state_path(store: &Path) -> std::path::PathBuf {
    store.join(".gmax-prune-state.json")
}

/// `readPruneState`: a running receipt, or one recorded under another path,
/// reads as uncertain.
pub fn read_prune_state(store: &Path) -> Result<Option<Value>> {
    let identity = host::realpath(store)?;
    let Some(mut state) = host::read_receipt(&prune_state_path(&identity), false)? else { return Ok(None) };
    let int = |k: &str| state.get(k).and_then(Value::as_i64);
    let outcome = state.get("outcome").and_then(Value::as_str).unwrap_or("").to_string();
    let result = state.get("result");
    let valid = int("schemaVersion") == Some(1)
        && state.get("storeIdentity").is_some_and(Value::is_string)
        && state.get("attemptId").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        && int("version").is_some_and(|v| v >= 1)
        && int("cutoffMs").is_some()
        && int("startedAt").is_some()
        && ["running", "uncertain", "completed"].contains(&outcome.as_str())
        && (outcome != "completed"
            || (int("finishedAt").is_some()
                && result.and_then(|r| r.get("version")) == state.get("version")
                && result.and_then(|r| r.get("engine")).and_then(Value::as_str).is_some_and(|e| ["12.0.0", "13.0.0", "14.0.2", "15.0.0"].contains(&e))
                && result.and_then(|r| r.get("rewritten")) == Some(&Value::Bool(false))));
    ensure!(valid, "Prune state is invalid; cleanup remains pending");
    if outcome == "running" || state["storeIdentity"].as_str() != Some(&host::identity_string(&identity)) {
        state["outcome"] = json!("uncertain");
    }
    Ok(Some(state))
}

pub fn write_prune_state(state: &Value) -> Result<()> {
    let dir = std::path::PathBuf::from(state["storeIdentity"].as_str().context("storeIdentity")?);
    let target = prune_state_path(&dir);
    host::read_receipt(&target, false)?;
    host::write_receipt(&dir, &target, |id| dir.join(format!(".gmax-prune-{id}.tmp")), state)
}

/// `recordMaintenanceContainment` then `recordVersionCleanupCompleted`.
fn record_version_cleanup_completed(store: &Path, at: i64) -> Result<()> {
    let identity = host::realpath(store)?;
    let id = host::identity_string(&identity);
    let target = identity.join(".gmax-maintenance-policy.json");
    let temp = |u: &str| identity.join(format!(".gmax-maintenance-{u}.tmp"));
    let previous = host::read_receipt(&target, false).ok().flatten();
    let kept = previous.as_ref().is_some_and(|p| {
        p["schemaVersion"] == 1
            && p["storeIdentity"].as_str() == Some(&id)
            && p["mode"] == "disabled"
            && p["rewriteBudgetBytes"] == 0
            && p["cleanupPending"].is_boolean()
            && p["reason"] == FULL_TABLE_MAINTENANCE_DISABLED_REASON
    });
    let mut policy = if kept {
        previous.unwrap()
    } else {
        let fresh = json!({
            "schemaVersion": 1, "storeIdentity": id, "mode": "disabled",
            "reason": FULL_TABLE_MAINTENANCE_DISABLED_REASON, "recordedAt": now_ms(),
            "rewriteBudgetBytes": 0, "cleanupPending": true,
        });
        host::write_receipt(&identity, &target, temp, &fresh)?;
        fresh
    };
    policy["cleanupPending"] = json!(false);
    policy["lastVersionCleanupAt"] = json!(at);
    host::write_receipt(&identity, &target, temp, &policy)
}

/// One pass of `runVersionCleanup` on an offline store: the table's current
/// version, a cutoff 2 minutes back and at most `max_versions` removed.
pub async fn run(store: &Path, max_versions: usize) -> Result<Value> {
    run_with(store, max_versions, |_| {}).await
}

/// [`run`], calling `allow_current_reads` with the table's version once the
/// exclusive lease is held and the version read, before the prune
/// (`performVersionCleanup`'s `allowCurrentReads`).
pub async fn run_with(store: &Path, max_versions: usize, allow_current_reads: impl FnOnce(u64)) -> Result<Value> {
    run_until(store, max_versions, None, allow_current_reads).await
}

/// [`run_with`] with the caller's stop flag, checked where Node's version
/// cleanup checks its signal: the exclusive lease wait ends with the lease's
/// `Aborted`; after the lease, before the read window and again before the
/// receipt, [`Stopped`]; after the running receipt, before the prune,
/// `Cleanup cancelled before launch`; at the deletion admission and after
/// the prune, the helper's cancelled error. The last 2 leave the receipt
/// uncertain.
pub async fn run_until(
    store: &Path,
    max_versions: usize,
    stop: Option<Arc<AtomicBool>>,
    allow_current_reads: impl FnOnce(u64),
) -> Result<Value> {
    let started = now_ms();
    check(store)?;
    let table = host::realpath(&store.join("chunks.lance"))?;
    ensure!(table.extension().is_some_and(|e| e == "lance") && table.is_dir(), "Pruning requires a local Lance table");
    let store_dir = table.parent().context("store")?.to_path_buf();
    // The daemon's `upgradeStoreLease(signal, 750)` before it reads the
    // version; Node passes no role there, so the default stands.
    let mut lease = host::take_exclusive_lease_until(&store_dir, 750, None, stop.clone())?;
    let result = run_leased(&table, &store_dir, max_versions, started, &lease, stop.as_deref(), allow_current_reads).await;
    lease.release()?;
    result
}

async fn run_leased(
    table: &Path,
    store_dir: &Path,
    max_versions: usize,
    started: i64,
    lease: &StoreLease,
    stop: Option<&AtomicBool>,
    allow_current_reads: impl FnOnce(u64),
) -> Result<Value> {
    let owner = lease.check();
    let version = open(table, None).await?.version().version;
    if stopped(stop) {
        return Err(Stopped.into());
    }
    allow_current_reads(version);
    // `runVersionCleanup`'s `check(storeDir, signal)`.
    if stopped(stop) {
        return Err(Stopped.into());
    }
    // Node's 512 MB is the prune helper's; here the prune runs in this
    // process, which keeps the charge until the pass ends.
    let _reservation = crate::cli::admin::budget::hold(512.0, "version-cleanup")?;
    // `pruneVersions`: `withExclusiveUse` verifies before the receipt and the
    // prune, and again after the result checks.
    owner.verify(store_dir)?;
    let cutoff = now_ms() - VERSION_RETENTION_MS;
    // runVersionCleanup passes retryUncertain: an uncertain receipt is retried
    // and named in the new attempt.
    let previous = read_prune_state(store_dir)?;
    let mut attempt = json!({
        "schemaVersion": 1,
        "storeIdentity": host::identity_string(&host::realpath(store_dir)?),
        "attemptId": uuid::Uuid::new_v4().to_string(),
        "version": version,
        "cutoffMs": cutoff,
        "startedAt": now_ms(),
        "outcome": "running",
    });
    let prior = previous.as_ref().and_then(|p| {
        if p["outcome"] == "uncertain" { p.get("attemptId") } else { p.get("previousUncertainAttemptId") }
    });
    if let Some(prior) = prior.filter(|v| v.is_string()) {
        attempt["previousUncertainAttemptId"] = prior.clone();
    }
    write_prune_state(&attempt)?;
    let outcome = async {
        ensure!(!stopped(stop), "Cleanup cancelled before launch");
        let r = prune(store_dir, table, version, cutoff, Some(max_versions), &owner, stop, &|| check(store_dir)).await?;
        ensure!(!stopped(stop), CANCELLED);
        Ok(r)
    }
    .await
    .and_then(|r| {
        let counts = ["fragments", "bytesRemoved", "versionsRemoved", "fileBytesBefore", "fileBytesAfter",
            "allocatedBytesBefore", "allocatedBytesAfter", "freeBytesBefore", "freeBytesAfter"];
        ensure!(
            r["engine"] == "15.0.0"
                && r["version"] == version
                && r["rewritten"] == false
                && r["eligibleVersionsRemaining"].as_u64().is_some()
                && r["versionsRemoved"].as_u64().is_some_and(|n| n as usize <= max_versions)
                && counts.iter().all(|k| r[*k].as_u64().is_some()),
            "Invalid prune-only cleanup result; cleanup completion is uncertain"
        );
        owner.verify(store_dir)?;
        Ok(r)
    });
    let result = match outcome {
        Ok(r) => r,
        Err(e) => {
            attempt["outcome"] = json!("uncertain");
            attempt["finishedAt"] = json!(now_ms());
            write_prune_state(&attempt).context("Prune completion is uncertain; durable outcome could not be recorded")?;
            return Err(e);
        }
    };
    attempt["outcome"] = json!("completed");
    attempt["finishedAt"] = json!(now_ms());
    attempt["result"] = result.clone();
    write_prune_state(&attempt)?;
    let at = now_ms();
    record_version_cleanup_completed(store_dir, at)?;
    let n = |k: &str| result[k].as_u64().unwrap_or(0);
    Ok(json!({
        "status": "completed",
        "reason": "old versions reclaimed without rewriting data",
        "at": at,
        "attempts": 1,
        "elapsedMs": now_ms() - started,
        "rewritten": false,
        "versionsRemoved": n("versionsRemoved"),
        "eligibleVersionsRemaining": n("eligibleVersionsRemaining"),
        "diskBytesBefore": n("allocatedBytesBefore"),
        "diskBytesAfter": n("allocatedBytesAfter"),
        "freeBytesBefore": n("freeBytesBefore"),
        "freeBytesAfter": n("freeBytesAfter"),
        "bytesReclaimed": n("bytesRemoved"),
        "netBytesReclaimed": n("allocatedBytesBefore") as i64 - n("allocatedBytesAfter") as i64,
        "cleanupPasses": 1,
        "prune": result,
    }))
}
