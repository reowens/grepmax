//! Node's `OperationCoordinator` (`operation-coordinator.ts`) for the
//! daemon: the names of the operations running (`activeOperationNames`),
//! shared operations (`runShared`) and exclusive ones (`runExclusive`), and
//! 1 lock per project root (`withProjectLock`).
//!
//! The coordinator is `open`, `exclusive-pending` while an exclusive
//! operation quiesces, or `exclusive` while it runs ([`status`], `ping`'s
//! `operationStatus`). An exclusive operation is refused `DAEMON_BUSY` unless
//! the coordinator is open. While one is pending or running, a shared
//! operation runs only inside its read window; outside it, it is refused
//! `DAEMON_BUSY`, or, when the exclusive one asked to queue shared work,
//! waits (at most 64 wait; `watch*` and `store-maintenance` never queue)
//! until the window admits it or the exclusive one ends. [`Exclusive::enter`]
//! closes the window, waits for every shared operation running to end and
//! makes the coordinator `exclusive`; dropping the [`Exclusive`] opens it
//! again and resumes every waiter.
//!
//! Differs from Node: no closing or closed state (the connection loop stops
//! accepting once `shutdown` arrives), no abort signals, no reader drain
//! deadline and no protected maintenance read window (gmaxd runs no bounded
//! maintenance).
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
use tokio::sync::{Mutex as AsyncMutex, Notify, OwnedMutexGuard, Semaphore, SemaphorePermit, oneshot, watch};

/// `BULK_INDEX_OPERATIONS`.
pub const BULK_INDEX_OPERATIONS: &[&str] = &["add-project", "ensure-project", "index-project", "index-pending"];
/// `MAINTENANCE_DEFERRING_OPERATIONS`: the bulk ones and a full-text build.
pub const MAINTENANCE_DEFERRING_OPERATIONS: &[&str] =
    &["add-project", "ensure-project", "index-project", "index-pending", "fts-build"];

/// At most this many shared operations wait behind an exclusive one.
const MAX_WAITERS: usize = 64;

/// A read window: the shared operations an exclusive one admits.
pub type Window = fn(&str) -> bool;

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Open,
    Pending(&'static str),
    Exclusive(&'static str),
}

struct Waiter {
    name: &'static str,
    tx: oneshot::Sender<Running>,
}

struct Inner {
    state: State,
    queue_shared: bool,
    window: Option<Window>,
    /// Shared operations admitted and not yet ended.
    shared: usize,
    waiters: Vec<Waiter>,
    /// `activeOperationNames()`, shared and exclusive.
    active: Vec<&'static str>,
}

enum Admission {
    Run,
    Queue,
    Refuse(Refusal),
}

/// `OperationCoordinator`.
pub struct Coordinator {
    inner: Mutex<Inner>,
    /// Woken when the last shared operation ends.
    drained: Notify,
}

static COORD: LazyLock<Coordinator> = LazyLock::new(Coordinator::new);
static ROOTS: LazyLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = LazyLock::new(Default::default);

impl Coordinator {
    fn new() -> Self {
        Coordinator {
            inner: Mutex::new(Inner {
                state: State::Open,
                queue_shared: false,
                window: None,
                shared: 0,
                waiters: Vec::new(),
                active: Vec::new(),
            }),
            drained: Notify::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `status`.
    fn status(&self) -> &'static str {
        match self.lock().state {
            State::Open => "open",
            State::Pending(_) => "exclusive-pending",
            State::Exclusive(_) => "exclusive",
        }
    }

    /// `runShared`'s admission: queue, refuse or run.
    fn admission(inner: &Inner, name: &str) -> Admission {
        let (State::Pending(op) | State::Exclusive(op)) = inner.state else {
            return Admission::Run;
        };
        let in_window = inner.window.is_some_and(|w| w(name));
        if inner.queue_shared && !in_window && !name.starts_with("watch") && name != "store-maintenance" {
            return Admission::Queue;
        }
        // `assertSharedAdmission`.
        if in_window { Admission::Run } else { Admission::Refuse(Refusal::busy(op)) }
    }

    /// Registers a shared operation; the caller holds the lock.
    fn admit_shared(&'static self, inner: &mut Inner, name: &'static str) -> Running {
        inner.shared += 1;
        inner.active.push(name);
        Running { name, coord: self, _paused_read: None }
    }

    /// `runShared(name)`.
    async fn shared(&'static self, name: &'static str) -> Result<Running, Refusal> {
        let rx = {
            let mut inner = self.lock();
            match Self::admission(&inner, name) {
                Admission::Run => return Ok(self.admit_shared(&mut inner, name)),
                Admission::Refuse(refusal) => return Err(refusal),
                Admission::Queue => {
                    // A waiter whose request went away has left the queue.
                    inner.waiters.retain(|w| !w.tx.is_closed());
                    if inner.waiters.len() >= MAX_WAITERS {
                        let (State::Pending(op) | State::Exclusive(op)) = inner.state else { unreachable!() };
                        return Err(Refusal::busy(op));
                    }
                    let (tx, rx) = oneshot::channel();
                    inner.waiters.push(Waiter { name, tx });
                    rx
                }
            }
        };
        // A waiter is resumed already admitted, so no exclusive operation
        // can start between its wake and its run.
        rx.await.map_err(|_| Refusal::closed())
    }

    /// Resumes the waiters `which` admits, as `waiter.resume()` re-runs
    /// `runShared`. Returns the operations whose request went away, to drop
    /// once the lock is released.
    fn resume(&'static self, inner: &mut Inner, which: impl Fn(&str) -> bool) -> Vec<Running> {
        let mut gone = Vec::new();
        for waiter in std::mem::take(&mut inner.waiters) {
            if !which(waiter.name) || waiter.tx.is_closed() {
                if !waiter.tx.is_closed() {
                    inner.waiters.push(waiter);
                }
                continue;
            }
            match Self::admission(inner, waiter.name) {
                Admission::Run => {
                    let op = self.admit_shared(inner, waiter.name);
                    if let Err(op) = waiter.tx.send(op) {
                        gone.push(op);
                    }
                }
                Admission::Queue => inner.waiters.push(waiter),
                // A woken waiter re-runs `runShared`; it never refuses here,
                // as the coordinator is open or the window admits it.
                Admission::Refuse(_) => inner.waiters.push(waiter),
            }
        }
        gone
    }

    /// `runExclusive(name, quiesce, fn, options)`'s admission.
    fn exclusive(&'static self, name: &'static str, queue_shared: bool, pending_reads: Option<Window>) -> Result<Exclusive, Refusal> {
        if pending_reads.is_some() && (!["version-cleanup", "bounded-maintenance"].contains(&name) || !queue_shared) {
            return Err(Refusal::plain("pending reads require queued prune-only or bounded cleanup"));
        }
        let mut inner = self.lock();
        if let State::Pending(current) | State::Exclusive(current) = inner.state {
            return Err(Refusal::busy(current));
        }
        inner.state = State::Pending(name);
        inner.queue_shared = queue_shared;
        inner.window = pending_reads;
        inner.active.push(name);
        Ok(Exclusive { name, coord: self })
    }

    fn active_names(&self) -> Vec<&'static str> {
        self.lock().active.clone()
    }
}

/// An exclusive operation, `exclusive-pending` from [`exclusive`] until
/// [`Exclusive::enter`]; dropping it ends it.
pub struct Exclusive {
    name: &'static str,
    coord: &'static Coordinator,
}

impl Exclusive {
    /// After the quiesce: closes the read window, waits for every shared
    /// operation running to end and makes the coordinator `exclusive`.
    pub async fn enter(&self) {
        self.coord.lock().window = None;
        loop {
            let drained = self.coord.drained.notified();
            tokio::pin!(drained);
            drained.as_mut().enable();
            if self.coord.lock().shared == 0 {
                break;
            }
            drained.await;
        }
        self.coord.lock().state = State::Exclusive(self.name);
    }

    /// `openVersionCleanupReadWindow(allowed)`: only prune-only cleanup,
    /// exclusive and queueing, reopens current-version reads.
    pub fn open_read_window(&self, allowed: Window) -> Result<(), Refusal> {
        let gone = {
            let mut inner = self.coord.lock();
            if inner.state != State::Exclusive("version-cleanup") || !inner.queue_shared {
                return Err(Refusal::plain("current-version reads require exclusive prune-only cleanup"));
            }
            inner.window = Some(allowed);
            self.coord.resume(&mut inner, allowed)
        };
        drop(gone);
        Ok(())
    }
}

impl Drop for Exclusive {
    /// `runExclusive`'s `finally`.
    fn drop(&mut self) {
        let gone = {
            let mut inner = self.coord.lock();
            if let Some(i) = inner.active.iter().position(|n| *n == self.name) {
                inner.active.remove(i);
            }
            if matches!(inner.state, State::Pending(_) | State::Exclusive(_)) {
                inner.state = State::Open;
            }
            inner.queue_shared = false;
            inner.window = None;
            self.coord.resume(&mut inner, |_| true)
        };
        drop(gone);
    }
}

/// The paused service: `pausedReason`, the transition (`pausePromise`)
/// and the paused read gate (`pausedReadGate`, 1 read at a time).
struct Pause {
    coord: &'static Coordinator,
    reason: Mutex<Option<String>>,
    /// False while the pause transition runs.
    settled: watch::Sender<bool>,
    gate: Semaphore,
    waiting: AtomicUsize,
}

static PAUSE: LazyLock<Pause> = LazyLock::new(|| Pause::new(&COORD));

impl Pause {
    fn new(coord: &'static Coordinator) -> Self {
        Pause {
            coord,
            reason: Mutex::new(None), settled: watch::Sender::new(true),
            gate: Semaphore::new(1),
            waiting: AtomicUsize::new(0),
        }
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
        let mut op = self.coord.shared(name).await?;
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

    /// `new OperationBusyError(operation)`.
    pub fn busy(operation: &str) -> Self {
        Refusal { message: format!("daemon busy: exclusive operation {operation} is pending"), code: Some("DAEMON_BUSY") }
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

/// A running shared operation; its name leaves the active list when it
/// drops.
pub struct Running {
    name: &'static str,
    coord: &'static Coordinator,
    _paused_read: Option<SemaphorePermit<'static>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut inner = self.coord.lock();
        if let Some(i) = inner.active.iter().position(|n| *n == self.name) {
            inner.active.remove(i);
        }
        inner.shared -= 1;
        if inner.shared == 0 {
            self.coord.drained.notify_waiters();
        }
    }
}

/// `operations.runShared(name)`: runs beside other shared operations, as
/// the coordinator's state allows (see the module notes).
pub async fn shared(name: &'static str) -> Result<Running, Refusal> {
    COORD.shared(name).await
}

/// `operations.runExclusive(name, ..., { queueShared, pendingReads })`'s
/// admission: refused `DAEMON_BUSY` unless the coordinator is open; then
/// `exclusive-pending` until [`Exclusive::enter`]. The caller quiesces in
/// between.
pub fn exclusive(name: &'static str, queue_shared: bool, pending_reads: Option<Window>) -> Result<Exclusive, Refusal> {
    COORD.exclusive(name, queue_shared, pending_reads)
}

/// `operations.status`: `open`, `exclusive-pending` or `exclusive`.
pub fn status() -> &'static str {
    COORD.status()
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
    COORD.lock().active.len()
}

/// `activeOperationNames()`.
pub fn active_names() -> Vec<&'static str> {
    COORD.active_names()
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
    use std::time::Duration;

    /// Each test on its own coordinator, so tests running beside it never
    /// see its exclusive operations.
    fn coord() -> &'static Coordinator {
        Box::leak(Box::new(Coordinator::new()))
    }

    fn read(name: &str) -> bool {
        ["search", "rows.skeleton"].contains(&name)
    }

    async fn settle() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    #[tokio::test]
    async fn names_leave_when_the_operation_ends() {
        let c = coord();
        let a = c.shared("index-project").await.unwrap();
        let b = c.shared("index-project").await.unwrap();
        assert_eq!(c.active_names(), ["index-project", "index-project"]);
        drop(a);
        assert_eq!(c.active_names(), ["index-project"]);
        drop(b);
        assert!(c.active_names().is_empty());
    }

    #[tokio::test]
    async fn an_exclusive_operation_waits_for_the_shared_ones_and_ends_open() {
        let c = coord();
        let s = c.shared("fts-build").await.unwrap();
        let gate = c.exclusive("repair", false, None).unwrap();
        assert_eq!(c.status(), "exclusive-pending");
        assert_eq!(c.active_names(), ["fts-build", "repair"]);
        let waiting = tokio::spawn(async move {
            gate.enter().await;
            gate
        });
        settle().await;
        assert!(!waiting.is_finished());
        drop(s);
        let gate = waiting.await.unwrap();
        assert_eq!(c.status(), "exclusive");
        drop(gate);
        assert_eq!(c.status(), "open");
        assert!(c.active_names().is_empty());
        assert!(c.shared("index-project").await.is_ok());
    }

    #[tokio::test]
    async fn without_a_queue_everything_shared_is_refused_busy() {
        let c = coord();
        let gate = c.exclusive("repair", false, None).unwrap();
        let busy = c.shared("search").await.err().unwrap();
        assert_eq!(busy.response(), json!({"ok": false, "error": "daemon busy: exclusive operation repair is pending", "code": "DAEMON_BUSY"}));
        assert_eq!(c.shared("documents").await.err().unwrap().code, Some("DAEMON_BUSY"));
        assert_eq!(c.exclusive("version-cleanup", true, Some(read)).err().unwrap(), Refusal::busy("repair"));
        gate.enter().await;
        assert_eq!(c.shared("watch").await.err().unwrap(), Refusal::busy("repair"));
        drop(gate);
        assert!(c.shared("search").await.is_ok());
    }

    #[tokio::test]
    async fn version_cleanup_reads_run_while_it_quiesces_and_again_during_the_prune() {
        let c = coord();
        let gate = c.exclusive("version-cleanup", true, Some(read)).unwrap();
        // Pending: reads run, other work queues, watching is refused.
        let early = c.shared("search").await.unwrap();
        let index = tokio::spawn(c.shared("index-project"));
        assert_eq!(c.shared("watch-batch").await.err().unwrap(), Refusal::busy("version-cleanup"));
        assert_eq!(c.shared("store-maintenance").await.err().unwrap(), Refusal::busy("version-cleanup"));
        let gate = Arc::new(gate);
        let entering = tokio::spawn({
            let gate = gate.clone();
            async move { gate.enter().await }
        });
        settle().await;
        // The window is closed, so a new read queues, and the drain waits
        // for the read already running.
        let late = tokio::spawn(c.shared("rows.skeleton"));
        settle().await;
        assert!(!entering.is_finished() && !late.is_finished());
        assert_eq!(c.status(), "exclusive-pending");
        drop(early);
        entering.await.unwrap();
        assert_eq!(c.status(), "exclusive");
        settle().await;
        assert!(!late.is_finished());
        gate.open_read_window(read).unwrap();
        let late = late.await.unwrap().unwrap();
        assert!(c.shared("search").await.is_ok());
        settle().await;
        assert!(!index.is_finished());
        assert_eq!(c.active_names(), ["version-cleanup", "rows.skeleton"]);
        drop(gate);
        let index = index.await.unwrap().unwrap();
        assert_eq!(c.status(), "open");
        assert_eq!(c.active_names(), ["rows.skeleton", "index-project"]);
        drop((late, index));
    }

    #[tokio::test]
    async fn at_most_64_wait() {
        let c = coord();
        let gate = c.exclusive("version-cleanup", true, Some(read)).unwrap();
        let queued: Vec<_> = (0..64).map(|_| tokio::spawn(c.shared("index-project"))).collect();
        settle().await;
        assert_eq!(c.shared("add-project").await.err().unwrap(), Refusal::busy("version-cleanup"));
        // A waiter whose request went away leaves the queue.
        queued[0].abort();
        settle().await;
        let more = tokio::spawn(c.shared("add-project"));
        settle().await;
        assert!(!more.is_finished());
        drop(gate);
        assert!(more.await.unwrap().is_ok());
        let mut ran = 0;
        for q in queued.into_iter().skip(1) {
            ran += usize::from(q.await.unwrap().is_ok());
        }
        assert_eq!(ran, 63);
        assert_eq!(c.status(), "open");
        assert_eq!(c.lock().shared, 0);
    }

    #[tokio::test]
    async fn read_windows_belong_to_queued_prune_only_cleanup() {
        let c = coord();
        assert_eq!(
            c.exclusive("repair", true, Some(read)).err().unwrap(),
            Refusal::plain("pending reads require queued prune-only or bounded cleanup")
        );
        assert_eq!(c.status(), "open");
        let gate = c.exclusive("repair", false, None).unwrap();
        gate.enter().await;
        assert_eq!(gate.open_read_window(read).err().unwrap().message, "current-version reads require exclusive prune-only cleanup");
        drop(gate);
        let gate = c.exclusive("version-cleanup", true, Some(read)).unwrap();
        assert!(gate.open_read_window(read).is_err(), "only once exclusive");
    }

    #[tokio::test]
    async fn a_failed_quiesce_leaves_the_coordinator_open() {
        let c = coord();
        let gate = c.exclusive("version-cleanup", true, Some(read)).unwrap();
        let queued = tokio::spawn(c.shared("index-project"));
        settle().await;
        drop(gate);
        assert!(queued.await.unwrap().is_ok());
        assert_eq!(c.status(), "open");
        assert!(c.exclusive("repair", false, None).is_ok());
    }

    /// On its own `Pause`, so tests running beside it never see a pause.
    #[tokio::test]
    async fn paused_admission() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        assert!(pause.admit("graph.resolve").await.is_ok());
        assert!(pause.begin("test"));
        assert!(!pause.begin("again"));
        let refused = pause.admit("rows.project").await.err().unwrap();
        assert_eq!(refused.response()["error"], "gmax is serving bounded reads; indexing and heavy work are paused: test");
        assert_eq!(refused.code, Some("DAEMON_PAUSED"));
        let waiting = tokio::spawn(pause.admit("graph.resolve"));
        settle().await;
        assert!(!waiting.is_finished());
        assert!(c.active_names().contains(&"graph.resolve"));
        pause.settled.send_replace(true);
        assert!(waiting.await.unwrap().is_ok());
        assert!(paused_reason().is_none());
    }

    #[tokio::test]
    async fn the_coordinator_refuses_before_the_pause_does() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        let _gate = c.exclusive("repair", false, None).unwrap();
        assert!(pause.begin("test"));
        assert_eq!(pause.admit("graph.resolve").await.err().unwrap(), Refusal::busy("repair"));
    }
}
