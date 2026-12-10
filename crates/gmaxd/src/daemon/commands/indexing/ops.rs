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
//! Every admitted operation, shared or exclusive, has an id and may carry a
//! stop flag (its abort signal; [`admit_with_stop`], [`exclusive_with_stop`]).
//! `abortAndDrain` is [`begin_pause`] and [`drain_pause`]: the pause sets the
//! flags of the operations admitted before it and waits for exactly those to
//! end. An exclusive operation whose flag is set while it quiesces ends
//! after the drain with the pause's error ([`abort_reason`]), as
//! `runExclusive` checks its controller there. A waiter whose flag the pause
//! sets (a [`Request`]'s) is refused `DAEMON_PAUSED` at once, as the abort
//! listener on a queued waiter's signal rejects it; a waiter with no flag
//! stays queued. [`close`] is shutdown's part: every flag set, every waiter
//! refused `DAEMON_CLOSING` and the project locks closed
//! (`operations.close()`, `projectMutex.close()` and
//! `shutdownAbortControllers`).
//!
//! Differs from Node: no closing or closed admission state (the connection
//! loop stops accepting once `shutdown` arrives), no reader drain deadline
//! and no protected maintenance read window (gmaxd runs no bounded
//! maintenance). `index`, `add`, `ensure-project`, `index-pending`,
//! `optimize` and `repair-v2` pass a stop flag; the other operations a pause
//! drains are waited for, not stopped, as Node never reads their signal.
//!
//! The paused service lives here too (`pausedReason`, `pausedReadGate`,
//! `pausePromise`): [`admit`] is `Daemon.runSharedOperation`, which refuses
//! anything but a paused read while paused. An operation is paused or not
//! by the reason at its admission, read under the coordinator's lock, as
//! Node's single thread reads it. [`shared`] does not check the pause; its
//! callers that Node refuses while paused move to [`admit`]. [`admit`] also
//! runs `assertHeavyOperationAdmission` on an active daemon
//! (`daemon::pressure`) for anything not read-only.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use crate::daemon::paused::search::{PAUSED_QUERY_TIMEOUT, query_timeout};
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
    stop: Option<Arc<AtomicBool>>,
    /// The waiter's answer: admitted, or rejected while it waits.
    tx: oneshot::Sender<Result<Running, Refusal>>,
}

/// A stop flag, Node's abort signal for 1 operation.
type Stop = Option<Arc<AtomicBool>>;

struct Inner {
    state: State,
    queue_shared: bool,
    window: Option<Window>,
    /// Shared operations admitted and not yet ended.
    shared: usize,
    waiters: Vec<Waiter>,
    /// `activeOperationNames()`, shared and exclusive.
    active: Vec<&'static str>,
    /// `activeTasks` and their `controllers`: every admitted operation's id
    /// and stop flag, shared and exclusive.
    tasks: Vec<(u64, Stop)>,
    next_id: u64,
    /// `pausedReason`.
    paused: Option<String>,
    /// `shutdownAbortControllers`: the stop flags of the requests registered
    /// before their project lock ([`Request`]).
    requests: Vec<Weak<AtomicBool>>,
    /// `projectMutex.close()` has run: no project lock is given any more.
    closed: bool,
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
    /// Woken when any operation ends.
    ended: Notify,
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
                tasks: Vec::new(),
                next_id: 0,
                paused: None,
                requests: Vec::new(),
                closed: false,
            }),
            drained: Notify::new(),
            ended: Notify::new(),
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

    /// Registers a task and its stop flag; the caller holds the lock.
    fn register(inner: &mut Inner, stop: Stop) -> u64 {
        inner.next_id += 1;
        inner.tasks.push((inner.next_id, stop));
        inner.next_id
    }

    /// Removes an ended task and wakes the drains; the caller holds the lock.
    fn unregister(&self, inner: &mut Inner, id: u64) {
        inner.tasks.retain(|(t, _)| *t != id);
        self.ended.notify_waiters();
    }

    /// Registers a shared operation; the caller holds the lock.
    fn admit_shared(&'static self, inner: &mut Inner, name: &'static str, stop: Stop) -> Running {
        inner.shared += 1;
        inner.active.push(name);
        let id = Self::register(inner, stop);
        Running { name, id, paused: inner.paused.clone(), coord: self, _paused_read: None }
    }

    /// `runShared(name, signal)`.
    async fn shared(&'static self, name: &'static str, stop: Stop) -> Result<Running, Refusal> {
        self.shared_reserved(name, stop, None).await.map(|(op, _)| op)
    }

    /// [`Self::shared`] for a request whose task was registered as its
    /// project lock came, before a pause ([`Request::project_lock`]): run
    /// now, it keeps that id and counts as admitted before the pause, as
    /// Node's lock and admission are 1 synchronous step. Refused or queued,
    /// the reservation is dropped and it is admitted as any other. True
    /// when it ran on its reservation.
    async fn shared_reserved(&'static self, name: &'static str, stop: Stop, reserved: Option<u64>) -> Result<(Running, bool), Refusal> {
        let rx = {
            let mut inner = self.lock();
            let admission = Self::admission(&inner, name);
            if let Some(id) = reserved {
                if let Admission::Run = admission {
                    inner.shared += 1;
                    inner.active.push(name);
                    return Ok((Running { name, id, paused: None, coord: self, _paused_read: None }, true));
                }
                self.unregister(&mut inner, id);
            }
            match admission {
                Admission::Run => return Ok((self.admit_shared(&mut inner, name, stop), false)),
                Admission::Refuse(refusal) => return Err(refusal),
                Admission::Queue => {
                    // `if (signal?.aborted) return Promise.reject(abortError(signal.reason))`.
                    if stop.as_ref().is_some_and(|s| s.load(Ordering::SeqCst)) {
                        return Err(Self::waiter_abort(&inner));
                    }
                    // A waiter whose request went away has left the queue.
                    inner.waiters.retain(|w| !w.tx.is_closed());
                    if inner.waiters.len() >= MAX_WAITERS {
                        let (State::Pending(op) | State::Exclusive(op)) = inner.state else { unreachable!() };
                        return Err(Refusal::busy(op));
                    }
                    let (tx, rx) = oneshot::channel();
                    inner.waiters.push(Waiter { name, stop, tx });
                    rx
                }
            }
        };
        // A waiter is resumed already admitted, so no exclusive operation
        // can start between its wake and its run.
        rx.await.map_err(|_| Refusal::closed())?.map(|op| (op, false))
    }

    /// `abortError(signal.reason)` for a waiter whose flag is set: the
    /// pause's `DaemonPausedError`, shutdown's `OperationClosedError`, or a
    /// plain `Aborted` for a client that went away.
    fn waiter_abort(inner: &Inner) -> Refusal {
        match &inner.paused {
            Some(reason) => Refusal::paused(reason),
            None if inner.closed => Refusal::closed(),
            None => aborted(),
        }
    }

    /// Rejects at once every waiter whose stop flag is set, as the abort
    /// listener `runShared` adds to a queued waiter's signal does; the
    /// caller holds the lock and has just set the flags.
    fn reject_stopped(inner: &mut Inner) {
        let refusal = Self::waiter_abort(inner);
        for waiter in std::mem::take(&mut inner.waiters) {
            if waiter.stop.as_ref().is_some_and(|s| s.load(Ordering::SeqCst)) {
                let _ = waiter.tx.send(Err(refusal.clone()));
            } else {
                inner.waiters.push(waiter);
            }
        }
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
                    let op = self.admit_shared(inner, waiter.name, waiter.stop.clone());
                    if let Err(Ok(op)) = waiter.tx.send(Ok(op)) {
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
    fn exclusive(&'static self, name: &'static str, queue_shared: bool, pending_reads: Option<Window>, stop: Stop) -> Result<Exclusive, Refusal> {
        if pending_reads.is_some() && (!["version-cleanup", "bounded-maintenance", "fts-refresh"].contains(&name) || !queue_shared) {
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
        let id = Self::register(&mut inner, stop.clone());
        Ok(Exclusive { name, id, stop, coord: self })
    }

    fn active_names(&self) -> Vec<&'static str> {
        self.lock().active.clone()
    }

    /// `abortAndDrain`'s first half: sets the stop flag of every operation
    /// admitted so far and returns their ids.
    fn abort_running(inner: &Inner) -> Vec<u64> {
        for (_, stop) in &inner.tasks {
            if let Some(stop) = stop {
                stop.store(true, Ordering::SeqCst);
            }
        }
        inner.tasks.iter().map(|(id, _)| *id).collect()
    }

    /// The error an operation stopped by its flag ends with: the pause's
    /// `DaemonPausedError`, or shutdown's `OperationClosedError` (a flag is
    /// set only by a pause or by [`close`], and a closing daemon never
    /// pauses).
    fn abort_reason(inner: &Inner) -> Refusal {
        match &inner.paused {
            Some(reason) => Refusal::paused(reason),
            None => Refusal::closed(),
        }
    }

    /// `abortAndDrain`'s second half: waits until none of `ids` runs.
    async fn drain(&self, ids: &[u64]) {
        loop {
            let ended = self.ended.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            if !self.lock().tasks.iter().any(|(id, _)| ids.contains(id)) {
                return;
            }
            ended.await;
        }
    }
}

/// An exclusive operation, `exclusive-pending` from [`exclusive`] until
/// [`Exclusive::enter`]; dropping it ends it.
pub struct Exclusive {
    name: &'static str,
    id: u64,
    stop: Stop,
    coord: &'static Coordinator,
}

impl Exclusive {
    /// After the quiesce: closes the read window, waits for every shared
    /// operation running to end and makes the coordinator `exclusive`; a
    /// stop flag set by then ends it with [`abort_reason`]'s error, as
    /// `runExclusive` checks its controller after the drain.
    pub async fn enter(&self) -> Result<(), Refusal> {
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
        let mut inner = self.coord.lock();
        if self.stop.as_ref().is_some_and(|s| s.load(Ordering::SeqCst)) {
            return Err(Coordinator::abort_reason(&inner));
        }
        inner.state = State::Exclusive(self.name);
        Ok(())
    }

    /// `openVersionCleanupReadWindow(allowed)`: only prune-only cleanup,
    /// exclusive and queueing, reopens current-version reads.
    pub fn open_read_window(&self, allowed: Window) -> Result<(), Refusal> {
        let gone = {
            let mut inner = self.coord.lock();
            if !matches!(inner.state, State::Exclusive("version-cleanup" | "fts-refresh")) || !inner.queue_shared {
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
            self.coord.unregister(&mut inner, self.id);
            self.coord.resume(&mut inner, |_| true)
        };
        drop(gone);
    }
}

/// The paused service: `pausedReason`, the transition (`pausePromise`)
/// and the paused read gate (`pausedReadGate`, 1 read at a time).
struct Pause {
    coord: &'static Coordinator,
    /// The operations running when the pause began, which the transition
    /// drains.
    draining: Mutex<Vec<u64>>,
    /// False while the pause transition runs.
    settled: watch::Sender<bool>,
    gate: Semaphore,
    waiting: AtomicUsize,
    /// Woken when a pause sets the requests' stop flags.
    stopped: Notify,
}

static PAUSE: LazyLock<Pause> = LazyLock::new(|| Pause::new(&COORD));

impl Pause {
    fn new(coord: &'static Coordinator) -> Self {
        Pause {
            coord,
            draining: Mutex::new(Vec::new()),
            settled: watch::Sender::new(true),
            gate: Semaphore::new(1),
            waiting: AtomicUsize::new(0),
            stopped: Notify::new(),
        }
    }

    fn reason(&self) -> Option<String> {
        self.coord.lock().paused.clone()
    }

    /// Sets the reason, opens the transition and stops the operations
    /// running (`abortAndDrain`), all under the coordinator's lock, so an
    /// operation is either drained or admitted as paused.
    fn begin(&self, reason: &str) -> bool {
        {
            let mut inner = self.coord.lock();
            if inner.paused.is_some() {
                return false;
            }
            inner.paused = Some(reason.to_string());
            self.settled.send_replace(false);
            *self.draining.lock().unwrap_or_else(|e| e.into_inner()) = Coordinator::abort_running(&inner);
            for stop in inner.requests.iter().filter_map(Weak::upgrade) {
                stop.store(true, Ordering::SeqCst);
            }
            // A request queued behind an exclusive operation is refused
            // `DAEMON_PAUSED` now, not resumed when that operation ends.
            Coordinator::reject_stopped(&mut inner);
        }
        self.stopped.notify_waiters();
        true
    }

    /// Registers a request's stop flag under the coordinator's lock, so a
    /// pause either sets it or is already the reason its admission sees.
    fn request(&'static self) -> Request {
        let stop = Arc::new(AtomicBool::new(false));
        let mut inner = self.coord.lock();
        inner.requests.retain(|w| w.strong_count() > 0);
        inner.requests.push(Arc::downgrade(&stop));
        Request { stop, pause: self, reserved: Mutex::new(None) }
    }

    /// Shutdown's part: sets every operation's and every request's stop flag
    /// and closes the project locks, so lock waiters end `Aborted` and no
    /// lock is given after.
    fn close(&self) {
        {
            let mut inner = self.coord.lock();
            inner.closed = true;
            Coordinator::abort_running(&inner);
            for stop in inner.requests.iter().filter_map(Weak::upgrade) {
                stop.store(true, Ordering::SeqCst);
            }
            // `operations.close()`: every waiter is refused `DAEMON_CLOSING`.
            for waiter in std::mem::take(&mut inner.waiters) {
                let _ = waiter.tx.send(Err(Refusal::closed()));
            }
        }
        self.stopped.notify_waiters();
    }

    /// Waits for the operations running when the pause began.
    async fn drain(&self) {
        let ids = std::mem::take(&mut *self.draining.lock().unwrap_or_else(|e| e.into_inner()));
        self.coord.drain(&ids).await;
    }

    async fn admit(&'static self, name: &'static str, stop: Stop) -> Result<Running, Refusal> {
        let op = self.coord.shared(name, stop).await?;
        self.finish_admit(op, name).await
    }

    /// `runSharedOperation`'s callback once the coordinator admitted `op`:
    /// heavy admission while active; while paused, only a paused read, on
    /// the paused read gate after the transition.
    async fn finish_admit(&'static self, mut op: Running, name: &'static str) -> Result<Running, Refusal> {
        let Some(reason) = op.paused.clone() else {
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
        // `withQueryTimeout(pausePromise, "pause transition", 2000)`.
        let mut settled = self.settled.subscribe();
        if tokio::time::timeout(PAUSED_QUERY_TIMEOUT, settled.wait_for(|done| *done)).await.is_err() {
            return Err(Refusal::plain(&query_timeout("pause transition", PAUSED_QUERY_TIMEOUT.as_millis())));
        }
        if !crate::daemon::pressure::paused_read_may_run() {
            return Err(Refusal::closed());
        }
        op._paused_read = permit.ok();
        Ok(op)
    }
}

/// 1 request of a command that takes a project lock (`index`, `add`,
/// `ensure-project`, `remove`, `summarize`), from before its lock until it
/// ends: its `AbortController` in `shutdownAbortControllers`. A pause that
/// begins while it is registered sets its stop flag, so a lock wait ends
/// with `KeyedMutex`'s `Aborted`, and a flag set when the lock comes answers
/// the same; a request registered after the pause is refused `DAEMON_PAUSED`
/// at admission, as `runSharedOperation` refuses it.
pub struct Request {
    stop: Arc<AtomicBool>,
    pause: &'static Pause,
    /// The task id registered as the lock came, before any pause.
    reserved: Mutex<Option<u64>>,
}

/// `KeyedMutex`'s `abortError()`, a plain `Error`.
fn aborted() -> Refusal {
    Refusal::plain("Aborted")
}

impl Request {
    /// The request's stop flag, its abort signal.
    pub fn stop(&self) -> &Arc<AtomicBool> {
        &self.stop
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// `withProjectLock(root, signal)`: 1 operation per project root at a
    /// time; `Aborted` when the flag is set before the lock comes, while it
    /// waits or as it comes, or once shutdown closed the locks. As the lock
    /// comes, under the coordinator's lock, the request's task is registered
    /// with its flag, so a pause from then on drains it and its admission
    /// runs it as admitted before the pause, as Node's lock and admission
    /// are 1 synchronous step.
    pub async fn project_lock(&self, root: &str) -> Result<OwnedMutexGuard<()>, Refusal> {
        if self.pause.coord.lock().closed {
            return Err(aborted());
        }
        let lock = ROOTS.lock().unwrap_or_else(|e| e.into_inner()).entry(root.to_string()).or_default().clone();
        let acquire = lock.lock_owned();
        tokio::pin!(acquire);
        let guard = loop {
            let stopped = self.pause.stopped.notified();
            tokio::pin!(stopped);
            stopped.as_mut().enable();
            if self.stopped() {
                return Err(aborted());
            }
            tokio::select! {
                guard = &mut acquire => break guard,
                () = &mut stopped => {}
            }
        };
        let mut inner = self.pause.coord.lock();
        if self.stopped() || inner.closed {
            return Err(aborted());
        }
        if inner.paused.is_none() {
            let id = Coordinator::register(&mut inner, Some(self.stop.clone()));
            *self.reserved.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
        }
        Ok(guard)
    }

    /// [`admit_with_stop`] with the request's flag. After a lock that came
    /// before the pause, the request runs as admitted before it, with its
    /// flag set; otherwise a pause that began before it refuses it, and a
    /// pause while it waits behind an exclusive operation refuses it at once,
    /// both `DAEMON_PAUSED`.
    pub async fn admit(&self, name: &'static str) -> Result<Running, Refusal> {
        let reserved = self.reserved.lock().unwrap_or_else(|e| e.into_inner()).take();
        match self.pause.coord.shared_reserved(name, Some(self.stop.clone()), reserved).await {
            // Admitted before the pause: heavy admission ran then, so only
            // an active daemon runs it now.
            Ok((op, true)) => match self.pause.reason() {
                None => crate::daemon::pressure::admit_active(name).map(|()| op).map_err(|m| Refusal::plain(&m)),
                Some(_) => Ok(op),
            },
            Ok((op, false)) => self.pause.finish_admit(op, name).await,
            Err(refusal) => Err(refusal),
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let mut inner = self.pause.coord.lock();
        inner.requests.retain(|w| w.upgrade().is_some_and(|s| !Arc::ptr_eq(&s, &self.stop)));
        if let Some(id) = self.reserved.lock().unwrap_or_else(|e| e.into_inner()).take() {
            self.pause.coord.unregister(&mut inner, id);
        }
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
    id: u64,
    /// `pausedReason` at admission.
    paused: Option<String>,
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
        self.coord.unregister(&mut inner, self.id);
    }
}

/// `operations.runShared(name)`: runs beside other shared operations, as
/// the coordinator's state allows (see the module notes).
pub async fn shared(name: &'static str) -> Result<Running, Refusal> {
    COORD.shared(name, None).await
}

/// `operations.runExclusive(name, ..., { queueShared, pendingReads })`'s
/// admission: refused `DAEMON_BUSY` unless the coordinator is open; then
/// `exclusive-pending` until [`Exclusive::enter`]. The caller quiesces in
/// between.
pub fn exclusive(name: &'static str, queue_shared: bool, pending_reads: Option<Window>) -> Result<Exclusive, Refusal> {
    COORD.exclusive(name, queue_shared, pending_reads, None)
}

/// [`exclusive`] with the operation's stop flag, its controller, which a
/// pause or shutdown sets; [`Exclusive::enter`] then ends it after the
/// drain with [`abort_reason`]'s error.
pub fn exclusive_with_stop(
    name: &'static str,
    queue_shared: bool,
    pending_reads: Option<Window>,
    stop: &Arc<AtomicBool>,
) -> Result<Exclusive, Refusal> {
    COORD.exclusive(name, queue_shared, pending_reads, Some(stop.clone()))
}

/// The error an operation stopped by its flag throws (`signal.reason`): the
/// pause's `DaemonPausedError`, or `OperationClosedError` at shutdown.
pub fn abort_reason() -> Refusal {
    Coordinator::abort_reason(&COORD.lock())
}

/// Shutdown's part (`shutdownAbortControllers`, `operations.close()`,
/// `projectMutex.close()`): sets every running operation's and every
/// request's stop flag, ends every project lock wait of a request with
/// `Aborted` and gives no project lock to a request after.
pub fn close() {
    PAUSE.close()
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
    PAUSE.admit(name, None).await
}

/// [`admit`] with the operation's stop flag, which a pause sets
/// (`runSharedOperation(name, signal, ...)`).
pub async fn admit_with_stop(name: &'static str, stop: &Arc<AtomicBool>) -> Result<Running, Refusal> {
    PAUSE.admit(name, Some(stop.clone())).await
}

/// A new [`Request`], registered before its project lock.
pub fn request() -> Request {
    PAUSE.request()
}

/// `pausedReason`, `None` while active.
pub fn paused_reason() -> Option<String> {
    PAUSE.reason()
}

/// `pauseWork(reason)`'s start: sets the reason, opens the transition, so
/// paused reads wait for [`finish_pause`] (at most 2 s each), and sets the
/// stop flag of every operation running. False when already paused.
pub fn begin_pause(reason: &str) -> bool {
    PAUSE.begin(reason)
}

/// `abortAndDrain`'s wait: until every operation running when the pause
/// began has ended. Operations admitted after are not waited for.
pub async fn drain_pause() {
    PAUSE.drain().await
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
        let a = c.shared("index-project", None).await.unwrap();
        let b = c.shared("index-project", None).await.unwrap();
        assert_eq!(c.active_names(), ["index-project", "index-project"]);
        drop(a);
        assert_eq!(c.active_names(), ["index-project"]);
        drop(b);
        assert!(c.active_names().is_empty());
    }

    #[tokio::test]
    async fn an_exclusive_operation_waits_for_the_shared_ones_and_ends_open() {
        let c = coord();
        let s = c.shared("fts-build", None).await.unwrap();
        let gate = c.exclusive("repair", false, None, None).unwrap();
        assert_eq!(c.status(), "exclusive-pending");
        assert_eq!(c.active_names(), ["fts-build", "repair"]);
        let waiting = tokio::spawn(async move {
            gate.enter().await.unwrap();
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
        assert!(c.shared("index-project", None).await.is_ok());
    }

    #[tokio::test]
    async fn without_a_queue_everything_shared_is_refused_busy() {
        let c = coord();
        let gate = c.exclusive("repair", false, None, None).unwrap();
        let busy = c.shared("search", None).await.err().unwrap();
        assert_eq!(busy.response(), json!({"ok": false, "error": "daemon busy: exclusive operation repair is pending", "code": "DAEMON_BUSY"}));
        assert_eq!(c.shared("documents", None).await.err().unwrap().code, Some("DAEMON_BUSY"));
        assert_eq!(c.exclusive("version-cleanup", true, Some(read), None).err().unwrap(), Refusal::busy("repair"));
        gate.enter().await.unwrap();
        assert_eq!(c.shared("watch", None).await.err().unwrap(), Refusal::busy("repair"));
        drop(gate);
        assert!(c.shared("search", None).await.is_ok());
    }

    #[tokio::test]
    async fn version_cleanup_reads_run_while_it_quiesces_and_again_during_the_prune() {
        let c = coord();
        let gate = c.exclusive("version-cleanup", true, Some(read), None).unwrap();
        // Pending: reads run, other work queues, watching is refused.
        let early = c.shared("search", None).await.unwrap();
        let index = tokio::spawn(c.shared("index-project", None));
        assert_eq!(c.shared("watch-batch", None).await.err().unwrap(), Refusal::busy("version-cleanup"));
        assert_eq!(c.shared("store-maintenance", None).await.err().unwrap(), Refusal::busy("version-cleanup"));
        let gate = Arc::new(gate);
        let entering = tokio::spawn({
            let gate = gate.clone();
            async move { gate.enter().await.unwrap() }
        });
        settle().await;
        // The window is closed, so a new read queues, and the drain waits
        // for the read already running.
        let late = tokio::spawn(c.shared("rows.skeleton", None));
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
        assert!(c.shared("search", None).await.is_ok());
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
        let gate = c.exclusive("version-cleanup", true, Some(read), None).unwrap();
        let queued: Vec<_> = (0..64).map(|_| tokio::spawn(c.shared("index-project", None))).collect();
        settle().await;
        assert_eq!(c.shared("add-project", None).await.err().unwrap(), Refusal::busy("version-cleanup"));
        // A waiter whose request went away leaves the queue.
        queued[0].abort();
        settle().await;
        let more = tokio::spawn(c.shared("add-project", None));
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
            c.exclusive("repair", true, Some(read), None).err().unwrap(),
            Refusal::plain("pending reads require queued prune-only or bounded cleanup")
        );
        assert_eq!(c.status(), "open");
        let gate = c.exclusive("repair", false, None, None).unwrap();
        gate.enter().await.unwrap();
        assert_eq!(gate.open_read_window(read).err().unwrap().message, "current-version reads require exclusive prune-only cleanup");
        drop(gate);
        let gate = c.exclusive("version-cleanup", true, Some(read), None).unwrap();
        assert!(gate.open_read_window(read).is_err(), "only once exclusive");
    }

    #[tokio::test]
    async fn a_failed_quiesce_leaves_the_coordinator_open() {
        let c = coord();
        let gate = c.exclusive("version-cleanup", true, Some(read), None).unwrap();
        let queued = tokio::spawn(c.shared("index-project", None));
        settle().await;
        drop(gate);
        assert!(queued.await.unwrap().is_ok());
        assert_eq!(c.status(), "open");
        assert!(c.exclusive("repair", false, None, None).is_ok());
    }

    /// On its own `Pause`, so tests running beside it never see a pause.
    #[tokio::test]
    async fn paused_admission() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        assert!(pause.admit("graph.resolve", None).await.is_ok());
        assert!(pause.begin("test"));
        assert!(!pause.begin("again"));
        let refused = pause.admit("rows.project", None).await.err().unwrap();
        assert_eq!(refused.response()["error"], "gmax is serving bounded reads; indexing and heavy work are paused: test");
        assert_eq!(refused.code, Some("DAEMON_PAUSED"));
        let waiting = tokio::spawn(pause.admit("graph.resolve", None));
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
        let _gate = c.exclusive("repair", false, None, None).unwrap();
        assert!(pause.begin("test"));
        assert_eq!(pause.admit("graph.resolve", None).await.err().unwrap(), Refusal::busy("repair"));
    }

    #[tokio::test]
    async fn a_pause_stops_and_drains_only_what_ran_before_it() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        let stop = Arc::new(AtomicBool::new(false));
        let index = pause.admit("index-project", Some(stop.clone())).await.unwrap();
        let read = pause.admit("rows.skeleton", None).await.unwrap();
        assert!(pause.begin("test"));
        assert!(stop.load(Ordering::SeqCst));
        let drain = tokio::spawn(pause.drain());
        // A read arriving now is paused, waits for the transition and is
        // not drained.
        let late = tokio::spawn(pause.admit("graph.resolve", None));
        settle().await;
        assert!(!drain.is_finished() && !late.is_finished());
        drop(index);
        settle().await;
        assert!(!drain.is_finished());
        drop(read);
        drain.await.unwrap();
        assert!(!late.is_finished());
        pause.settled.send_replace(true);
        assert!(late.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn a_pause_aborts_the_requests_waiting_for_their_project_lock() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        let holder = pause.request();
        let held = holder.project_lock("/r6-3l/lock-wait").await.unwrap();
        let op = holder.admit("index-project").await.unwrap();
        let waiting = tokio::spawn(async move {
            let request = pause.request();
            request.project_lock("/r6-3l/lock-wait").await.map(drop)
        });
        settle().await;
        assert!(!waiting.is_finished());
        assert!(pause.begin("test"));
        assert!(holder.stop().load(Ordering::SeqCst));
        // The waiter ends at once, while the lock is still held.
        assert_eq!(waiting.await.unwrap().err().unwrap().response(), json!({"ok": false, "error": "Aborted"}));
        // A request registered after the pause waits for the lock and is
        // refused paused at admission.
        let late = tokio::spawn(async move {
            let request = pause.request();
            let _lock = request.project_lock("/r6-3l/lock-wait").await?;
            request.admit("remove-project").await.map(drop)
        });
        settle().await;
        assert!(!late.is_finished());
        drop((op, held));
        assert_eq!(late.await.unwrap().err().unwrap().code, Some("DAEMON_PAUSED"));
        assert_eq!(c.lock().requests.len(), 1);
        drop(holder);
        assert!(c.lock().requests.is_empty());
    }

    #[tokio::test]
    async fn a_request_stopped_before_or_as_its_lock_comes_is_aborted() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        let before = pause.request();
        let locked = pause.request();
        let _lock = locked.project_lock("/r6-3l/as-it-comes").await.unwrap();
        assert!(pause.begin("test"));
        // Registered before the pause, the lock free: KeyedMutex refuses it.
        assert_eq!(before.project_lock("/r6-3l/free").await.err().unwrap(), Refusal::plain("Aborted"));
        // The lock already held when the pause began: Node admitted it with
        // the lock, so it runs with its flag set and stops on its own.
        assert!(locked.admit("add-project").await.is_ok());
        assert!(locked.stop().load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_paused_read_waits_2_s_for_the_transition() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        assert!(pause.begin("test"));
        let started = std::time::Instant::now();
        let refused = pause.admit("graph.resolve", None).await.err().unwrap();
        assert!(started.elapsed() >= Duration::from_millis(2_000));
        assert_eq!(
            refused.response(),
            json!({"ok": false, "error": "LanceDB query timed out after 2000ms (pause transition). The store may be busy or hitting a native scan bug \u{2014} retry, or run: gmax doctor"})
        );
        // The transition drains nothing it did not see, and the next read
        // runs once it ends.
        pause.drain().await;
        pause.settled.send_replace(true);
        assert!(pause.admit("graph.resolve", None).await.is_ok());
    }

    #[tokio::test]
    async fn a_stopped_exclusive_ends_after_the_drain_with_the_pause_error() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        let running = c.shared("llm-start", None).await.unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(c.exclusive("version-cleanup", true, Some(read), Some(stop.clone())).unwrap());
        let entering = tokio::spawn({
            let gate = gate.clone();
            async move { gate.enter().await }
        });
        assert!(pause.begin("test"));
        assert!(stop.load(Ordering::SeqCst));
        settle().await;
        assert!(!entering.is_finished(), "the drain comes first");
        drop(running);
        assert_eq!(entering.await.unwrap().err().unwrap(), Refusal::paused("test"));
        drop(gate);
        assert_eq!(c.status(), "open");
    }

    #[tokio::test]
    async fn a_pause_after_the_lock_came_drains_the_request_it_admits() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        let request = pause.request();
        let _lock = request.project_lock("/r6-3j2/window").await.unwrap();
        assert!(pause.begin("test"));
        // Node admitted it in the same step as the lock, before the pause.
        let op = request.admit("remove-project").await.unwrap();
        assert!(request.stop().load(Ordering::SeqCst));
        let drain = tokio::spawn(pause.drain());
        settle().await;
        assert!(!drain.is_finished());
        drop(op);
        drain.await.unwrap();
        // A request whose lock came after the pause is refused paused.
        let late = pause.request();
        let _lock = late.project_lock("/r6-3j2/late").await.unwrap();
        assert_eq!(late.admit("remove-project").await.err().unwrap().code, Some("DAEMON_PAUSED"));
    }

    #[tokio::test]
    async fn close_aborts_lock_waits_and_gives_no_lock_after() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        let holder = pause.request();
        let _held = holder.project_lock("/r6-3j2/close").await.unwrap();
        let op = holder.admit("index-pending").await.unwrap();
        let waiting = tokio::spawn(async move { pause.request().project_lock("/r6-3j2/close").await.map(drop) });
        settle().await;
        pause.close();
        assert!(holder.stop().load(Ordering::SeqCst));
        assert_eq!(waiting.await.unwrap().err().unwrap(), Refusal::plain("Aborted"));
        assert_eq!(pause.request().project_lock("/r6-3j2/other").await.err().unwrap(), Refusal::plain("Aborted"));
        drop(op);
    }

    #[tokio::test]
    async fn a_pause_refuses_requests_queued_behind_an_exclusive_at_once() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        let gate = c.exclusive("version-cleanup", true, Some(read), None).unwrap();
        let queued = tokio::spawn(async move {
            let request = pause.request();
            let _lock = request.project_lock("/r6-3o/queued").await?;
            request.admit("index-project").await.map(drop)
        });
        // No abort signal: the pause leaves it queued.
        let plain = tokio::spawn(pause.admit("fts-build", None));
        settle().await;
        assert_eq!(c.lock().waiters.len(), 2);
        assert!(pause.begin("test"));
        // Refused while the exclusive operation still waits.
        assert_eq!(queued.await.unwrap().err().unwrap(), Refusal::paused("test"));
        settle().await;
        assert!(!plain.is_finished());
        assert_eq!(c.lock().waiters.len(), 1);
        drop(gate);
        assert_eq!(plain.await.unwrap().err().unwrap(), Refusal::paused("test"));
        // A request already stopped is refused before it queues.
        let gate = c.exclusive("version-cleanup", true, Some(read), None).unwrap();
        let stop = Arc::new(AtomicBool::new(true));
        assert_eq!(c.shared("add-project", Some(stop)).await.err().unwrap(), Refusal::paused("test"));
        assert!(c.lock().waiters.is_empty());
        drop(gate);
    }

    #[tokio::test]
    async fn close_refuses_every_waiter() {
        let c = coord();
        let pause: &'static Pause = Box::leak(Box::new(Pause::new(c)));
        let _gate = c.exclusive("version-cleanup", true, Some(read), None).unwrap();
        let plain = tokio::spawn(pause.admit("fts-build", None));
        settle().await;
        pause.close();
        assert_eq!(plain.await.unwrap().err().unwrap(), Refusal::closed());
        assert!(c.lock().waiters.is_empty());
    }
}
