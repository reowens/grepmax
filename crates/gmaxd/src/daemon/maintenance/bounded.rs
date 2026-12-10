//! `startBoundedCleanupLoop` and `runBoundedMaintenance("auto")`: bounded
//! deleted-row maintenance through Node's qualified native helper
//! (`crate::maint::bounded`), 1 helper run per pass.
//!
//! Timing is Node's: the first attempt 10 min after start
//! (`GMAX_BOUNDED_FIRST_DELAY_MS` overrides it), 1 min after a
//! completed pass, and after a refusal 10 min, then 1, 2, 4 h up to 24 h
//! (`boundedRefusalBackoffMs`); no pass while version cleanup is due or has
//! eligible versions, or while a bulk index or full-text build runs.
//!
//! A pass is the coordinator's exclusive `bounded-maintenance`: watchers
//! held, reads queued for the helper's second or so, the exclusive store
//! lease held by this process, the helper its child. Differs from Node:
//! a pass that fails is recovered at once while the watchers are still held
//! (`action: "recover"`), so the head the recovery checks has not moved; a
//! receipt left pending is recovered at startup before any watcher starts
//! (`recover_before_writers`); a recovery that fails stops the loop until
//! the daemon restarts. Refusals back off per attempt, not per operation,
//! and the helper reads no protected-reader window.

use super::{idle_daemon, now_ms};
use crate::daemon::commands::indexing::{Ctx, ops};
use crate::maint::bounded as helper;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use ops::Refusal;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const FIRST_DELAY_MS: i64 = 10 * 60_000;
const COMPLETED_DELAY_MS: i64 = 60_000;
const DEADLINE: Duration = Duration::from_secs(90);
const RECEIPT: &str = "_gmax-bounded-receipt.json";

type Pass = Shared<BoxFuture<'static, Result<Value, Refusal>>>;

#[derive(Default)]
struct State {
    last_attempt: i64,
    refusals: u32,
    last_result: Option<Value>,
    blocked: Option<String>,
    running: Option<Pass>,
}

static STATE: Mutex<State> =
    Mutex::new(State { last_attempt: 0, refusals: 0, last_result: None, blocked: None, running: None });

/// The helper's folder, resolved once at startup; `None` skips quietly.
static HELPER: OnceLock<Option<PathBuf>> = OnceLock::new();

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `boundedRefusalBackoffMs(count)`.
pub fn refusal_backoff_ms(count: u32) -> i64 {
    if count < 2 {
        return 10 * 60_000;
    }
    (2i64.pow((count - 2).min(5))).min(24) * 3_600_000
}

/// The helper folder: `--bounded-helper`, `GMAX_BOUNDED_HELPER_DIR`, or the
/// grepmax install that holds `--ort-lib` (`<package>/node_modules/...`),
/// whose `dist/vendor/maintenance` Node uses; only a folder with a manifest.
pub fn helper_dir(explicit: Option<String>, ort_lib: &str) -> Option<PathBuf> {
    let from_ort = || {
        let p = Path::new(ort_lib);
        p.ancestors().find(|a| a.file_name().is_some_and(|n| n == "node_modules")).and_then(Path::parent).map(|root| root.join("dist/vendor/maintenance"))
    };
    explicit.or_else(|| std::env::var("GMAX_BOUNDED_HELPER_DIR").ok()).map(PathBuf::from).or_else(from_ort).filter(|d| d.join("manifest.json").is_file())
}

pub fn install(dir: Option<PathBuf>) {
    let _ = HELPER.set(dir);
}

fn runtime() -> Option<helper::Runtime> {
    static RUNTIME: OnceLock<Option<(PathBuf, bool, bool)>> = OnceLock::new();
    let r = RUNTIME.get_or_init(|| {
        let dir = HELPER.get().cloned().flatten()?;
        match helper::verify_runtime(&dir) {
            Ok(r) => Some((r.executable, r.repair, r.deferred)),
            Err(e) => {
                eprintln!("[daemon] Bounded maintenance unavailable: {e:#}");
                None
            }
        }
    });
    r.as_ref().map(|(executable, repair, deferred)| helper::Runtime { executable: executable.clone(), repair: *repair, deferred: *deferred })
}

/// `boundedMaintenanceReceiptState` reduced to what the loop acts on: a
/// receipt that is not `finalized` (or an aborted one not proven) is pending.
pub fn receipt_pending(store_dir: &Path) -> bool {
    let Ok(text) = std::fs::read(store_dir.join("chunks.lance").join(RECEIPT)) else { return false };
    let Ok(r) = serde_json::from_slice::<Value>(&text) else { return true };
    !(r["phase"] == "finalized" && (r["aborted"] != true || r["abortProven"] == true))
}

pub fn loop_started() {
    state().last_attempt = now_ms();
}

/// `GMAX_BOUNDED_FIRST_DELAY_MS`, when a positive whole number.
fn first_delay_ms() -> i64 {
    std::env::var("GMAX_BOUNDED_FIRST_DELAY_MS").ok().and_then(|v| v.trim().parse::<i64>().ok()).filter(|v| *v > 0).unwrap_or(FIRST_DELAY_MS)
}

fn delay_ms(s: &State) -> i64 {
    match s.last_result.as_ref().map(|r| r["status"].as_str() == Some("completed")) {
        None if s.refusals == 0 => first_delay_ms(),
        Some(true) => COMPLETED_DELAY_MS,
        _ => refusal_backoff_ms(s.refusals.max(1)),
    }
}

/// `boundedMaintenanceStatus()`.
pub fn status() -> Option<Value> {
    state().last_result.clone()
}

pub fn current() -> Option<crate::daemon::commands::indexing::optimize::Cleanup> {
    state().running.clone()
}

pub fn running() -> bool {
    state().running.is_some()
}

/// 1 tick of the loop.
pub fn tick(ctx: &Ctx) {
    use crate::daemon::commands::indexing::optimize;
    if !idle_daemon(ctx) || optimize::running() || super::fts::current().is_some() {
        return;
    }
    if now_ms() - super::last_version_attempt() >= super::version_interval_ms() || super::versions_remain() {
        return;
    }
    if ops::any_active(ops::MAINTENANCE_DEFERRING_OPERATIONS) {
        return;
    }
    {
        let s = state();
        if s.running.is_some() || s.blocked.is_some() || now_ms() - s.last_attempt < delay_ms(&s) {
            return;
        }
    }
    let Some(rt) = runtime() else { return };
    state().last_attempt = now_ms();
    let ctx = ctx.clone();
    let run = async move {
        let outcome = pass(ctx, rt).await;
        state().running = None;
        outcome
    }
    .boxed()
    .shared();
    state().running = Some(run.clone());
    tokio::spawn(async move {
        if let Err(e) = run.await {
            eprintln!("[daemon] Bounded maintenance deferred: {}", e.message);
        }
    });
}

fn reads(name: &str) -> bool {
    crate::verbs::VERB_NAMES.contains(&name) || ["search", "keyword-search", "documents", "project-stats"].contains(&name)
}

fn block(reason: String) {
    eprintln!("[daemon] Bounded maintenance stopped: {reason}");
    state().blocked = Some(reason);
}

fn record(result: Result<&Value, &str>) {
    let mut s = state();
    match result {
        Ok(r) => {
            s.refusals = 0;
            s.last_result = Some(json!({"status": "completed", "at": now_ms(), "operation": r["operation"], "beforeVersion": r["beforeVersion"], "afterVersion": r["afterVersion"], "rowsVerified": r["rowsVerified"], "remainingDeletedRows": r["remainingDeletedRows"], "totalBytesWritten": r["totalBytesWritten"]}));
        }
        Err(reason) => {
            s.refusals += 1;
            s.last_result = Some(json!({"status": "failed", "at": now_ms(), "reason": reason}));
        }
    }
}

async fn head_version(store_dir: &str) -> Result<u64, Refusal> {
    let ds = crate::maint::cleanup::open(&Path::new(store_dir).join("chunks.lance"), None).await.map_err(|e| Refusal::plain(&format!("{e:#}")))?;
    ds.latest_version_id().await.map_err(|e| Refusal::plain(&e.to_string()))
}

/// 1 helper run of `action` under a fresh exclusive store lease.
async fn helper_run(store_dir: &str, rt: &helper::Runtime, action: &'static str) -> Result<Value, String> {
    let dir = PathBuf::from(store_dir);
    let lease = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || crate::lease::StoreLease::acquire_exclusive(crate::lease::Options::new(&dir).timeout_ms(5_000).role("bounded-maintenance")))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("{e:#}"))?
    };
    let version = head_version(store_dir).await.map_err(|e| e.message);
    let rt = helper::Runtime { executable: rt.executable.clone(), repair: rt.repair, deferred: rt.deferred };
    let (mut lease, outcome) = tokio::task::spawn_blocking(move || {
        let outcome = version.and_then(|v| helper::run(&dir, &rt, &lease, v, action, &[], DEADLINE, |_, _| Ok(())).map_err(|e| format!("{e:#}")));
        (lease, outcome)
    })
    .await
    .map_err(|e| e.to_string())?;
    let released = tokio::task::spawn_blocking(move || lease.release()).await;
    if let Ok(Err(e)) = released {
        eprintln!("[daemon] Bounded maintenance lease release: {e:#}");
    }
    outcome
}

async fn pass(ctx: Ctx, rt: helper::Runtime) -> Result<Value, Refusal> {
    crate::daemon::pressure::assert_heavy_operation_admission("bounded-maintenance").map_err(|m| Refusal::plain(&m))?;
    let store_dir = ctx.projects.store_dir().to_string();
    let stop = Arc::new(AtomicBool::new(false));
    let gate = ops::exclusive_with_stop("bounded-maintenance", true, Some(reads), &stop)?;
    let projects = ctx.projects.clone();
    tokio::task::spawn_blocking(move || projects.pause_all(super::WATCHER_MAINTENANCE_GRACE_MS)).await.map_err(|e| Refusal::plain(&e.to_string()))?;
    let outcome = async {
        gate.enter().await?;
        if stop.load(Ordering::SeqCst) {
            return Err(ops::abort_reason());
        }
        match helper_run(&store_dir, &rt, "run").await {
            Ok(result) => {
                record(Ok(&result));
                eprintln!("[daemon] Bounded maintenance completed: {}", status().unwrap_or_default());
                Ok(result)
            }
            Err(reason) => {
                record(Err(&reason));
                eprintln!("[daemon] Bounded maintenance refused: {reason}");
                // The watchers are still held, so the head is the one the
                // helper left: recover now, before any writer moves it.
                if receipt_pending(Path::new(&store_dir)) {
                    match helper_run(&store_dir, &rt, "recover").await {
                        Ok(r) => eprintln!("[daemon] Bounded maintenance recovered: {}", json!({"afterVersion": r["afterVersion"], "aborted": r["aborted"]})),
                        Err(e) => block(format!("recovery after a refused pass failed: {e}")),
                    }
                }
                Err(Refusal::plain(&reason))
            }
        }
    }
    .await;
    drop(gate);
    let projects = ctx.projects.clone();
    if projects.is_held() {
        let _ = tokio::task::spawn_blocking(move || {
            if crate::daemon::pressure::stopping() {
                return;
            }
            if ops::paused_reason().is_none() {
                projects.resume_paused();
            } else {
                projects.quiesce_all();
            }
        })
        .await;
    }
    let slot = ctx.slot.clone();
    let handle = tokio::runtime::Handle::current();
    let _ = tokio::task::spawn_blocking(move || slot.after_commit(&handle)).await;
    outcome
}

/// `recoverBoundedMaintenanceBeforeWriters`: a pending receipt is recovered
/// before any watcher can move the head; a failed recovery stops the loop.
pub async fn recover_before_writers(store_dir: &str) {
    if !receipt_pending(Path::new(store_dir)) {
        return;
    }
    let Some(rt) = runtime() else { return };
    match helper_run(store_dir, &rt, "recover").await {
        Ok(r) => eprintln!("[daemon] Bounded maintenance recovered at startup: {}", json!({"afterVersion": r["afterVersion"], "aborted": r["aborted"]})),
        Err(e) => block(format!("startup recovery failed: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_back_off_as_node_s() {
        assert_eq!(refusal_backoff_ms(1), 600_000);
        assert_eq!(refusal_backoff_ms(2), 3_600_000);
        assert_eq!(refusal_backoff_ms(3), 7_200_000);
        assert_eq!(refusal_backoff_ms(6), 57_600_000);
        assert_eq!(refusal_backoff_ms(7), 86_400_000);
        assert_eq!(refusal_backoff_ms(40), 86_400_000);
    }

    #[test]
    fn the_helper_folder_comes_from_the_ort_lib_install() {
        let root = std::env::temp_dir().join(format!("gmaxd-bounded-{}", std::process::id()));
        let vendor = root.join("pkg/dist/vendor/maintenance");
        std::fs::create_dir_all(&vendor).unwrap();
        std::fs::write(vendor.join("manifest.json"), "{}").unwrap();
        let ort = root.join("pkg/node_modules/onnxruntime-node/bin/libonnxruntime.so.1");
        assert_eq!(helper_dir(None, ort.to_str().unwrap()), Some(vendor.clone()));
        assert_eq!(helper_dir(None, "/nowhere/lib.so"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_receipt_is_pending_until_finalized() {
        let root = std::env::temp_dir().join(format!("gmaxd-receipt-{}", std::process::id()));
        let table = root.join("chunks.lance");
        std::fs::create_dir_all(&table).unwrap();
        assert!(!receipt_pending(&root));
        std::fs::write(table.join(RECEIPT), r#"{"phase":"copying"}"#).unwrap();
        assert!(receipt_pending(&root));
        std::fs::write(table.join(RECEIPT), r#"{"phase":"finalized","aborted":false}"#).unwrap();
        assert!(!receipt_pending(&root));
        std::fs::write(table.join(RECEIPT), r#"{"phase":"finalized","aborted":true,"abortProven":false}"#).unwrap();
        assert!(receipt_pending(&root));
        let _ = std::fs::remove_dir_all(&root);
    }
}
