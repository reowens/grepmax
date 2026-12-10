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
//! [`admit`] also runs `assertHeavyOperationAdmission` on an active
//! daemon (`daemon::pressure`) for anything not read-only.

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
/// The paused service: `pausedReason`, the transition (`pausePromise`)
/// and the paused read gate (`pausedReadGate`, 1 read at a time).
struct Pause {
    reason: Mutex<Option<String>>,
    /// False while the pause transition runs.
    settled: watch::Sender<bool>,
    gate: Semaphore,
    waiting: AtomicUsize,
}

static PAUSE: LazyLock<Pause> = LazyLock::new(Pause::new);

impl Pause {
    fn new() -> Self {
        Pause { reason: Mutex::new(None), settled: watch::Sender::new(true), gate: Semaphore::new(1), waiting: AtomicUsize::new(0) }
    }

    fn reason(&self) -> Option<String> {
        self.reason.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn begin(&self, reason: &str) -> bool {
        {
            let mut paused = self.reason.lock().unwrap_or_else(|e| e.into_inner());
            if paused.is_some() {
                return false;
            }
            *paused = Some(reason.to_string());
        }
        self.settled.send_replace(false);
        true
    }

    async fn admit(&'static self, name: &'static str) -> Result<Running, Refusal> {
        let mut op = shared(name).await;
        let Some(reason) = self.reason() else {
            crate::daemon::pressure::admit_active(name).map_err(|m| Refusal::plain(&m))?;
            return Ok(op);
        };
        if !is_paused_read(name) {
            return Err(Refusal::paused(&reason));
        }
        if self.waiting.load(Ordering::SeqCst) >= 16 {
            return Err(Refusal::paused("bounded read queue is full; retry shortly"));
        }
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let permit = self.gate.acquire().await;
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        let _ = self.settled.subscribe().wait_for(|done| *done).await;
        if !crate::daemon::pressure::paused_read_may_run() {
            return Err(Refusal::closed());
        }
        op._paused_read = permit.ok();
        Ok(op)
    }
}

/// `DaemonPausedError`, answered by `errorResponse` with its code.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub message: String,
    /// `None` for a plain `Error`, which `errorResponse` answers with no code.
    pub code: Option<&'static str>,
}

impl Refusal {
    /// `new DaemonPausedError(reason)`.
    pub fn paused(reason: &str) -> Self {
        Refusal {
            message: format!("gmax is serving bounded reads; indexing and heavy work are paused: {reason}"),
            code: Some("DAEMON_PAUSED"),
        }
    }

    /// A heavy-operation admission refusal, a plain `Error`.
    pub fn plain(message: &str) -> Self {
        Refusal { message: message.to_string(), code: None }
    }

    /// `new OperationClosedError()`.
    pub fn closed() -> Self {
        Refusal { message: "daemon is closing".into(), code: Some("DAEMON_CLOSING") }
    }

    /// `errorResponse(err)`.
    pub fn response(&self) -> Value {
        match self.code {
            Some(code) => json!({"ok": false, "error": self.message, "code": code}),
            None => json!({"ok": false, "error": self.message}),
        }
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
    PAUSE.admit(name).await
}

/// `pausedReason`, `None` while active.
pub fn paused_reason() -> Option<String> {
    PAUSE.reason()
}

/// `pauseWork(reason)`'s start: sets the reason and opens the transition,
/// so paused reads wait for [`finish_pause`]. False when already paused.
pub fn begin_pause(reason: &str) -> bool {
    PAUSE.begin(reason)
}

/// The pause transition's end (`pausePromise` settles).
pub fn finish_pause() {
    PAUSE.settled.send_replace(true);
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

    /// On its own `Pause`, so tests running beside it never see a pause.
    #[tokio::test]
    async fn paused_admission() {
        let pause: &'static Pause = Box::leak(Box::new(Pause::new()));
        assert!(pause.admit("graph.resolve").await.is_ok());
        assert!(pause.begin("test"));
        assert!(!pause.begin("again"));
        let refused = pause.admit("rows.project").await.err().unwrap();
        assert_eq!(refused.response()["error"], "gmax is serving bounded reads; indexing and heavy work are paused: test");
        assert_eq!(refused.code, Some("DAEMON_PAUSED"));
        let waiting = tokio::spawn(pause.admit("graph.resolve"));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());
        assert!(active_names().contains(&"graph.resolve"));
        pause.settled.send_replace(true);
        assert!(waiting.await.unwrap().is_ok());
        assert!(paused_reason().is_none());
    }
}
