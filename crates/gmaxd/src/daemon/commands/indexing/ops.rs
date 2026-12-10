//! A minimal stand-in for Node's `OperationCoordinator`, enough for the
//! indexing commands: the names of the operations running
//! (`activeOperationNames`), shared operations that run beside each other
//! and wait while an exclusive one runs (`runSharedOperation`,
//! `runExclusive`), and 1 lock per project root (`withProjectLock`).
//!
//! Differs from Node: no closing or closed state, no queue limit
//! (`OperationBusyError`) and no read windows; an exclusive operation waits
//! for the shared ones already running, and a shared one waits behind an
//! exclusive one that is waiting (tokio's `RwLock` is fair).
//!
//! The paused service lives here too (`pausedReason`, `pausedReadGate`,
//! `pausePromise`): [`admit`] is `Daemon.runSharedOperation`, which refuses
//! anything but a paused read while paused. [`shared`] does not check the
//! pause; its callers that Node refuses while paused move to [`admit`].
//! The host-pressure probes of `assertHeavyOperationAdmission` are not
//! ported.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::{
    Mutex as AsyncMutex, OwnedMutexGuard, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, Semaphore,
    SemaphorePermit, watch,
};

/// `BULK_INDEX_OPERATIONS`.
pub const BULK_INDEX_OPERATIONS: &[&str] = &["add-project", "ensure-project", "index-project", "index-pending"];
/// `MAINTENANCE_DEFERRING_OPERATIONS`: the bulk ones and a full-text build.
pub const MAINTENANCE_DEFERRING_OPERATIONS: &[&str] =
    &["add-project", "ensure-project", "index-project", "index-pending", "fts-build"];

static ACTIVE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
static GATE: LazyLock<Arc<RwLock<()>>> = LazyLock::new(|| Arc::new(RwLock::new(())));
static ROOTS: LazyLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = LazyLock::new(Default::default);
/// `pausedReason`.
static PAUSED: Mutex<Option<String>> = Mutex::new(None);
/// False while the pause transition runs (`pausePromise` pending).
static SETTLED: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::Sender::new(true));
/// `pausedReadGate`: 1 paused read at a time.
static PAUSED_GATE: Semaphore = Semaphore::const_new(1);
static PAUSED_WAITING: AtomicUsize = AtomicUsize::new(0);

/// `DaemonPausedError`, answered by `errorResponse` with its code.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub message: String,
    pub code: &'static str,
}

impl Refusal {
    /// `new DaemonPausedError(reason)`.
    pub fn paused(reason: &str) -> Self {
        Refusal {
            message: format!("gmax is serving bounded reads; indexing and heavy work are paused: {reason}"),
            code: "DAEMON_PAUSED",
        }
    }

    /// `errorResponse(err)`.
    pub fn response(&self) -> Value {
        json!({"ok": false, "error": self.message, "code": self.code})
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

/// `isPausedRead(name)`: what a paused daemon still runs.
pub fn is_paused_read(name: &str) -> bool {
    ["keyword-search", "rows.locate", "rows.skeleton", "graph.resolve", "unwatch", "llm-stop"].contains(&name)
}

enum Gate {
    Shared(#[allow(dead_code)] OwnedRwLockReadGuard<()>),
    Exclusive(#[allow(dead_code)] OwnedRwLockWriteGuard<()>),
}

/// A running operation; its name leaves the active list when it drops.
pub struct Running {
    name: &'static str,
    _gate: Gate,
    _paused_read: Option<SemaphorePermit<'static>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = active.iter().position(|n| *n == self.name) {
            active.remove(i);
        }
    }
}

fn running(name: &'static str, gate: Gate) -> Running {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).push(name);
    Running { name, _gate: gate, _paused_read: None }
}

/// `runSharedOperation(name)`: runs beside other shared operations.
pub async fn shared(name: &'static str) -> Running {
    running(name, Gate::Shared(GATE.clone().read_owned().await))
}

/// `runExclusive(name)`: runs alone.
pub async fn exclusive(name: &'static str) -> Running {
    running(name, Gate::Exclusive(GATE.clone().write_owned().await))
}

/// `Daemon.runSharedOperation(name)`'s admission: a shared operation that,
/// while paused, refuses anything but a paused read with the pause reason.
/// A paused read is counted while it queues on the paused read gate
/// (refused when 16 already wait) and waits for the pause transition.
pub async fn admit(name: &'static str) -> Result<Running, Refusal> {
    let mut op = shared(name).await;
    let Some(reason) = paused_reason() else { return Ok(op) };
    if !is_paused_read(name) {
        return Err(Refusal::paused(&reason));
    }
    if PAUSED_WAITING.load(Ordering::SeqCst) >= 16 {
        return Err(Refusal::paused("bounded read queue is full; retry shortly"));
    }
    PAUSED_WAITING.fetch_add(1, Ordering::SeqCst);
    let permit = PAUSED_GATE.acquire().await;
    PAUSED_WAITING.fetch_sub(1, Ordering::SeqCst);
    let _ = SETTLED.subscribe().wait_for(|done| *done).await;
    op._paused_read = permit.ok();
    Ok(op)
}

/// `pausedReason`, `None` while active.
pub fn paused_reason() -> Option<String> {
    PAUSED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// `pauseWork(reason)`'s start: sets the reason and opens the transition,
/// so paused reads wait for [`finish_pause`]. False when already paused.
pub fn begin_pause(reason: &str) -> bool {
    {
        let mut paused = PAUSED.lock().unwrap_or_else(|e| e.into_inner());
        if paused.is_some() {
            return false;
        }
        *paused = Some(reason.to_string());
    }
    SETTLED.send_replace(false);
    true
}

/// The pause transition's end (`pausePromise` settles).
pub fn finish_pause() {
    SETTLED.send_replace(true);
}

/// `operations.activeCount`.
pub fn active_count() -> usize {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).len()
}

/// `activeOperationNames()`.
pub fn active_names() -> Vec<&'static str> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Whether any of `names` is running.
pub fn any_active(names: &[&str]) -> bool {
    active_names().iter().any(|n| names.contains(n))
}

/// `withProjectLock(root)`: 1 operation per project root at a time.
pub async fn project_lock(root: &str) -> OwnedMutexGuard<()> {
    let lock = ROOTS.lock().unwrap_or_else(|e| e.into_inner()).entry(root.to_string()).or_default().clone();
    lock.lock_owned().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn names_leave_when_the_operation_ends() {
        let a = shared("index-project").await;
        let b = shared("index-project").await;
        assert!(any_active(BULK_INDEX_OPERATIONS));
        drop(a);
        assert!(any_active(&["index-project"]));
        drop(b);
        assert!(!any_active(&["index-project"]));
    }

    #[tokio::test]
    async fn an_exclusive_operation_waits_for_the_shared_ones() {
        let s = shared("fts-build").await;
        let waiting = tokio::spawn(async { exclusive("repair").await });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());
        drop(s);
        let held = waiting.await.unwrap();
        assert!(any_active(&["repair"]));
        drop(held);
    }

    #[tokio::test]
    async fn paused_admission() {
        assert!(admit("graph.resolve").await.is_ok());
        assert!(begin_pause("test"));
        assert!(!begin_pause("again"));
        let refused = admit("rows.project").await.err().unwrap();
        assert_eq!(refused.response()["error"], "gmax is serving bounded reads; indexing and heavy work are paused: test");
        assert_eq!(refused.code, "DAEMON_PAUSED");
        let waiting = tokio::spawn(async { admit("graph.resolve").await.map(|_| active_count()) });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());
        assert!(active_names().contains(&"graph.resolve"));
        finish_pause();
        assert!(waiting.await.unwrap().unwrap() >= 1);
        *PAUSED.lock().unwrap() = None;
    }
}
