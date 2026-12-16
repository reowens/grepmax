//! `gmaxd watch --root <dir>`: the watcher of `watcher.ts` (`startWatcher`)
//! driving the queue with the dry processor. It subscribes, runs the
//! catch-up walk (`reconcileProject`), and prints 1 JSON line per finished
//! batch to stdout:
//! `{"batch":n,"lane":"live"|"background","files":[{"path","action","reason"}]}`
//! with `files` sorted by path. Logs go to stderr. SIGTERM or SIGINT stops
//! it after the current batch.
//!
//! [`run`] is the watcher loop for any [`WatchProcessor`]: `gmaxd watch`
//! drives it with the dry processor, `gmaxd serve --watch` with the real one,
//! 1 thread per watched project. Each loop has its own stop flag, and a
//! [`WatchObserver`] that takes its batch lines and its health (catch-up
//! timing, watcher errors, the recovery snapshot and the queue's progress).
//!
//! The catch-up's visit of each walked file is the processor's
//! ([`WatchProcessor::visit`]): the dry processor queues every file, as
//! `startWatcher`'s visit does, and the daemon's processor queues only what
//! its cache does not describe, as `WatcherManager.catchupScan`'s does, with
//! that scan's 5 s pause every 500 queued files and its summary lines.
//!
//! Differs from Node: the catch-up walk runs on this thread, pausing every
//! 64 files to take deliveries and run a due batch; Node's walk interleaves
//! with its event loop at every await.

use super::super::node_path::{basename, join, relative};
use super::super::policy::ProjectFilePolicy;
use super::super::walker::{WalkState, is_path_protected, walk};
use super::dry::DryProcessor;
use super::errors::{FSEVENTS_GAP_SCAN_INTERVAL_MS, WatchError};
use super::hold::WriteHold;
use super::native::{Delivery, ParcelKind};
use super::queue::{BatchReport, EventOptions, FileEvent, FileProcessor, Notice, Progress, Queue, WorkKind};
use super::recovery::{ScanOutcome, WatcherRecoveryState, WatcherScan, now_ms};
use super::subscription::{Signal, UpdateState, WatcherSubscription};
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::Write;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// Set by SIGTERM or SIGINT. `gmaxd watch` stops on it; `gmaxd serve` sets
/// every watched project's own stop flag when it is set.
pub static SIGNALLED: AtomicBool = AtomicBool::new(false);

/// The first stop signal's number, 0 before one arrives.
pub static SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_stop(sig: libc::c_int) {
    record_stop_signal(sig);
}

pub fn record_stop_signal(sig: libc::c_int) {
    let _ = SIGNAL.compare_exchange(0, sig, Ordering::SeqCst, Ordering::SeqCst);
    SIGNALLED.store(true, Ordering::SeqCst);
}

/// Ends the process by the stop signal that arrived, with its default
/// action, as Node's daemon does after a clean shutdown (`gracefulExit`'s
/// `bySignal`); returns when none did.
pub fn exit_by_signal() {
    let sig = SIGNAL.load(Ordering::SeqCst);
    if sig == 0 {
        return;
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    // SAFETY: restores the default action, then sends the signal to this process.
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

/// SIGTERM and SIGINT set [`SIGNALLED`].
pub fn install_stop_handler() {
    unsafe {
        libc::signal(libc::SIGTERM, on_stop as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_stop as *const () as libc::sighandler_t);
    }
}

/// What a catch-up's visit decided for 1 walked file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visit {
    /// Not present: not indexable, or an error the visit recorded. Nothing
    /// is queued, and a known entry for it is cleaned up after the walk.
    Absent,
    /// Present and not queued; `cached` when the cache describes it
    /// (`catchupScan`'s `skipped`).
    Present { cached: bool },
    /// Present and queued as catch-up work; `counted` adds it to the scan's
    /// `queued` (a file that changed under the hash check is queued uncounted).
    Queue { force_reprocess: bool, counted: bool },
}

/// What the catch-up asks of a processor beyond the queue's
/// [`FileProcessor`]: `reconcileProject`'s known paths and its per-file visit.
pub trait WatchProcessor: FileProcessor {
    /// The paths a catch-up treats as known (meta entries, then stored rows),
    /// read once at its start.
    fn known_paths(&mut self) -> Vec<String>;
    /// The visit of a walked file, `rel_path` under the root; a path it
    /// protects and its error go in `state`.
    fn visit(&mut self, abs_path: &str, rel_path: &str, state: &mut WalkState) -> Visit;
    /// The catch-up is `WatcherManager.catchupScan`: it pauses 5 s every
    /// 500 queued files and prints its summary lines.
    fn catchup_scan(&self) -> bool {
        false
    }
    /// Run after [`WatchProcessor::known_paths`] and before the walk: the
    /// Markdown status refresh (`refreshMarkdownDocStatus`), whose errors go
    /// in the catch-up's walk state.
    fn before_walk(&mut self, _state: &mut WalkState, _aborted: &dyn Fn() -> bool) {}
    /// The daemon holds this project's writes: release what lets it write
    /// (the shared store lease).
    fn hold_writes(&mut self) -> Result<()> {
        Ok(())
    }
    /// The hold is over: take back what [`WatchProcessor::hold_writes`]
    /// released, before any batch runs.
    fn resume_writes(&mut self) -> Result<()> {
        Ok(())
    }
    /// The processor's `onReindex`: `files` were reindexed in `ms` since the
    /// last commit.
    fn reindexed(&self, _files: usize, _ms: u64) {}
    /// Files a live batch and a background batch run at once before the
    /// batch's size cap.
    fn batch_concurrency(&self) -> (usize, usize) {
        (1, 1)
    }
}

impl WatchProcessor for DryProcessor {
    fn known_paths(&mut self) -> Vec<String> {
        DryProcessor::known_paths(self)
    }

    /// `startWatcher`'s visit: every walked file is queued, forced when it
    /// must be reprocessed.
    fn visit(&mut self, abs_path: &str, _rel_path: &str, _state: &mut WalkState) -> Visit {
        Visit::Queue { force_reprocess: DryProcessor::needs_reprocess(self, abs_path), counted: true }
    }
}

/// `GMAX_DEBUG=1` or `GMAX_VERBOSE=1`: the logger's `debug` lines print.
pub fn verbose() -> bool {
    ["GMAX_DEBUG", "GMAX_VERBOSE"].iter().any(|k| std::env::var(k).as_deref() == Ok("1"))
}

/// What a watcher loop reports as it runs, on its own thread.
pub trait WatchObserver {
    /// A finished batch's line; printed to stdout unless overridden.
    fn batch(&self, line: Value) {
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
    /// A catch-up scan began (`catchupScan`).
    fn catchup_started(&self) {}
    /// A catch-up scan ended; `started_ms` and `ended_ms` are wall-clock ms.
    fn catchup_finished(&self, _outcome: ScanOutcome, _started_ms: u64, _ended_ms: u64) {}
    /// A catch-up run ended with no retry to follow (`runCatchup` settles):
    /// complete, aborted, failed, or incomplete after its 3 retries.
    fn catchup_settled(&self) {}
    /// The subscription reported an error (`onError`).
    fn watcher_error(&self) {}
    /// The recovery evidence and the queue's progress, after each step.
    fn publish(&self, _recovery: WatcherRecoveryState, _progress: Progress) {}
    /// The events of 1 step that `WatcherManager` registers the watcher on
    /// (`registerWatcher`), in order.
    fn store(&self, _events: Vec<StoreEvent>) {}
}

/// A point where the daemon's `WatcherManager` writes the watcher store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreEvent {
    /// Subscribed; `busy` is `processing || pendingFiles > 0`.
    Subscribed { busy: bool },
    /// The processor's `onActivity`: a file event was queued.
    Activity,
    /// `onReindex`: files were reindexed.
    Reindex,
    /// `onBatchSettled`, with the files still pending.
    BatchSettled { pending: usize },
    /// `onTerminalFailure(path)`.
    TerminalFailure(String),
    /// `onPathSuccess(path)`.
    PathSuccess(String),
    /// `catchupScan` finished a scan, complete or not, with its error count.
    Scanned { complete: bool, errors: usize },
}

/// Prints batch lines and keeps no health: `gmaxd watch`.
pub struct PrintBatches;

impl WatchObserver for PrintBatches {}

const WALK_PUMP_EVERY: usize = 64;

/// `catchupScan` pauses this long every [`CATCHUP_THROTTLE_EVERY`] queued files.
const CATCHUP_THROTTLE_MS: u64 = 5_000;
const CATCHUP_THROTTLE_EVERY: usize = 500;

struct Owner<'a> {
    stop: &'a AtomicBool,
    /// The daemon's write hold, if it may ask for one.
    hold: Option<&'a WriteHold>,
    /// The thread holds: no batch, no catch-up, no store lease.
    holding: bool,
    observer: &'a dyn WatchObserver,
    root: String,
    tag: String,
    policy: Rc<ProjectFilePolicy>,
    sub: WatcherSubscription<'a>,
    rx: Receiver<Delivery>,
    reconcile_requested: bool,
    reconcile_retry_at: Option<Instant>,
    /// The incomplete scans retried in the catch-up run in progress
    /// (`incompleteRetries`, a local of `runCatchup`'s run and of
    /// `startWatcher`'s `reconcile`): a new run starts at 0.
    incomplete_retries: u32,
    /// A catch-up run is in progress, from its first scan until it settles:
    /// while it waits between scans (`catchups.has(root)` in Node).
    run_open: bool,
    gap_scan_at: Option<Instant>,
    last_reconcile_start: Option<Instant>,
    gap_generation: u64,
    batches: u64,
    /// When [`Owner::pump`] last published the progress.
    pumped_at: Option<Instant>,
}

impl Owner<'_> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// A catch-up stops here: the watcher stops or the daemon asks for a
    /// write hold (`pauseAll` aborts the catch-up running).
    fn interrupted(&self) -> bool {
        interrupted(self.stop, self.hold)
    }

    /// `pauseAll` and `resumePaused` for this processor: on a hold asked for,
    /// the queue pauses and the processor releases its lease; once released,
    /// the processor takes its lease back before the queue resumes. A lease
    /// that cannot be taken back ends the watcher.
    fn sync_hold<P: WatchProcessor>(&mut self, queue: &mut Queue, proc: &mut P) -> Result<()> {
        let Some(hold) = self.hold else { return Ok(()) };
        match (hold.requested(), self.holding) {
            (Some(grace), false) => {
                self.end_run_for_hold();
                queue.pause_for(grace);
                if let Err(e) = proc.hold_writes() {
                    eprintln!("[{}] Write hold could not release the store lease: {e:#}", self.tag);
                }
                self.holding = true;
                hold.set_held(true);
            }
            (None, true) => {
                proc.resume_writes()?;
                self.holding = false;
                hold.set_held(false);
                queue.resume();
            }
            // Asked for and released between 2 steps: the control `request`
            // paused resumes.
            (None, false) => queue.resume(),
            _ => {}
        }
        Ok(())
    }

    fn publish(&self, queue: &Queue) {
        self.observer.publish(self.sub.recovery.snapshot(), queue.progress());
    }

    /// The catch-up run ends: the next one starts with its retries at 0.
    fn settle_run(&mut self) {
        self.incomplete_retries = 0;
        self.reconcile_retry_at = None;
        self.run_open = false;
        self.observer.catchup_settled();
    }

    /// `pauseAll` aborts a run waiting between its scans (its retry delay
    /// is `abortableDelay`) and remembers the root (`pausedCatchups`), so
    /// `resumePaused` starts a new run at once.
    fn end_run_for_hold(&mut self) {
        if self.run_open {
            self.reconcile_requested = true;
            self.settle_run();
        }
    }

    /// The scan ends aborted: nothing more is queued, as `reconcileProject`
    /// returns `null` on `aborted()`.
    /// A scan a write hold interrupted runs again once the hold ends
    /// (`pausedCatchups`).
    fn abort_scan(&mut self, scan: WatcherScan, started_ms: u64) -> bool {
        if !self.stopped() {
            self.reconcile_requested = true;
        }
        self.sub.recovery.finish_scan(scan, ScanOutcome::Aborted);
        self.observer.catchup_finished(ScanOutcome::Aborted, started_ms, now_ms());
        self.settle_run();
        eprintln!("[{}] catch-up aborted", self.tag);
        true
    }

    fn apply<P: WatchProcessor>(&mut self, signals: Vec<Signal>, queue: &mut Queue, proc: &P) {
        for signal in signals {
            match signal {
                Signal::Events(events) => {
                    for e in events {
                        let event = if e.kind == ParcelKind::Delete { FileEvent::Unlink } else { FileEvent::Change };
                        queue.handle_file_event(event, &e.path, EventOptions::default(), &|p| proc.meta_has(p));
                    }
                    crate::daemon::control::idle::touch();
                }
                Signal::Error(err) => {
                    eprintln!("[{}] Watcher error: {err}", self.tag);
                    self.observer.watcher_error();
                    self.gap_generation += 1;
                }
                Signal::Gap(_) => self.request_gap_scan(),
                Signal::Terminal(_) | Signal::ResubscribeDue => self.reconcile_requested = true,
                Signal::Retry { error, vanished, delay_ms } => eprintln!(
                    "[{}] Subscribe failed on vanished path {}, retrying in {}s ({error})",
                    self.tag,
                    if vanished.is_empty() { "(not reported)" } else { &vanished },
                    delay_ms / 1000
                ),
            }
        }
        self.notices(queue, proc);
    }

    fn notices<P: WatchProcessor>(&mut self, queue: &mut Queue, proc: &P) {
        let mut events = Vec::new();
        for notice in std::mem::take(&mut queue.notices) {
            match notice {
                Notice::Log(line) => eprintln!("{line}"),
                Notice::PolicyChange => self.reconcile_requested = true,
                Notice::TerminalFailure(p) => {
                    eprintln!("[{}] terminal failure {p}", self.tag);
                    events.push(StoreEvent::TerminalFailure(p));
                }
                Notice::PathSuccess(p) => events.push(StoreEvent::PathSuccess(p)),
                Notice::Reindex(files, ms) => {
                    proc.reindexed(files, ms);
                    events.push(StoreEvent::Reindex);
                }
                Notice::BatchSettled => events.push(StoreEvent::BatchSettled { pending: queue.progress().pending_files }),
                Notice::Activity => {
                    crate::daemon::control::idle::touch();
                    events.push(StoreEvent::Activity);
                }
            }
        }
        if !events.is_empty() {
            self.observer.store(events);
        }
    }

    /// `requestGapScan`: at most 1 gap catch-up every 30 s.
    fn request_gap_scan(&mut self) {
        if self.gap_scan_at.is_some() {
            return;
        }
        let interval = Duration::from_millis(FSEVENTS_GAP_SCAN_INTERVAL_MS);
        let remaining = self.last_reconcile_start.map(|t| interval.saturating_sub(t.elapsed()));
        if self.reconcile_requested || remaining.is_some_and(|r| !r.is_zero()) {
            self.gap_scan_at = Some(Instant::now() + remaining.unwrap_or_default().max(interval));
            return;
        }
        self.reconcile_requested = true;
    }

    /// Take every delivery waiting, then the subscription's due timers.
    fn pump<P: WatchProcessor>(&mut self, queue: &mut Queue, proc: &P) {
        while !self.stopped() {
            let Ok(delivery) = self.rx.try_recv() else { break };
            self.deliver(delivery, queue, proc);
        }
        self.timers(queue, proc);
        // Node's progress is read live; mid-batch this is the only point the
        // daemon's copy is refreshed, at most every 250 ms.
        if self.pumped_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(250)) {
            self.pumped_at = Some(Instant::now());
            self.publish(queue);
        }
    }

    fn deliver<P: WatchProcessor>(&mut self, delivery: Delivery, queue: &mut Queue, proc: &P) {
        if self.stopped() {
            return;
        }
        let mut signals = Vec::new();
        self.sub.on_delivery(delivery, &self.policy, Instant::now(), &mut signals);
        self.apply(signals, queue, proc);
    }

    fn timers<P: WatchProcessor>(&mut self, queue: &mut Queue, proc: &P) {
        if self.stopped() {
            return;
        }
        let mut signals = Vec::new();
        if let Err(e) = self.sub.poll_timers(Instant::now(), &mut signals) {
            eprintln!("[{}] Subscribe failed: {e}", self.tag);
        }
        self.apply(signals, queue, proc);
        let now = Instant::now();
        if self.gap_scan_at.is_some_and(|t| t <= now) {
            self.gap_scan_at = None;
            self.reconcile_requested = true;
        }
    }

    fn print(&mut self, report: BatchReport) {
        self.batches += 1;
        let mut files: Vec<(String, &'static str, Option<String>)> =
            report.results.into_iter().map(|r| (relative(&self.root, &r.path), r.action, r.reason)).collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let line = json!({
            "batch": self.batches,
            "lane": if report.kind == WorkKind::Live { "live" } else { "background" },
            "files": files.iter().map(|(path, action, reason)| json!({"path": path, "action": action, "reason": reason})).collect::<Vec<_>>(),
        });
        self.observer.batch(line);
    }

    /// One pass of `reconcile`'s loop: re-subscribe if policy asks, walk,
    /// queue each file the processor's visit asks for as catch-up and every
    /// known path the walk did not find present as cleanup.
    /// A stop seen after the known paths are read, after the Markdown
    /// refresh, before each walked file or before each known path ends the
    /// scan as aborted with nothing more queued, as `reconcileProject` checks
    /// `aborted()` at each of those points. Returns false when it must wait
    /// for the subscription.
    fn reconcile<P: WatchProcessor>(&mut self, queue: &mut Queue, proc: &mut P) -> bool {
        self.policy.invalidate_ignore_cache();
        let mut signals = Vec::new();
        let update = self.sub.update(Instant::now(), &mut signals);
        self.apply(signals, queue, proc);
        match update {
            Ok(UpdateState::Waiting) => return false,
            Ok(UpdateState::Done) => {}
            Err(e) => {
                eprintln!("[{}] Reconciliation failed: {e}", self.tag);
                self.sub.recovery.attempt_failed(false, false);
                self.reconcile_requested = false;
                self.settle_run();
                return true;
            }
        }
        self.reconcile_requested = false;
        self.run_open = true;
        self.last_reconcile_start = Some(Instant::now());
        let observed_gap_generation = self.gap_generation;
        let scan = self.sub.recovery.begin_scan();
        let started_ms = now_ms();
        self.observer.catchup_started();
        self.publish(queue);
        let known = proc.known_paths();
        if self.interrupted() {
            return self.abort_scan(scan, started_ms);
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut state = WalkState::default();
        let (stop, hold) = (self.stop, self.hold);
        proc.before_walk(&mut state, &|| interrupted(stop, hold));
        if self.interrupted() {
            return self.abort_scan(scan, started_ms);
        }
        let root = self.root.clone();
        let policy = self.policy.clone();
        let throttled = proc.catchup_scan();
        let mut walked = 0usize;
        let (mut queued, mut skipped) = (0usize, 0usize);
        // The visit's protected paths and errors, added to the walk's after it.
        let mut found = WalkState::default();
        walk(&root, &policy, &mut state, &mut |rel| {
            if interrupted(stop, hold) {
                return false;
            }
            let absolute = join(&root, &rel);
            match proc.visit(&absolute, &rel, &mut found) {
                Visit::Absent => {}
                Visit::Present { cached } => {
                    skipped += usize::from(cached);
                    seen.insert(absolute);
                }
                Visit::Queue { force_reprocess, counted } => {
                    let options = EventOptions { force_reprocess, work_kind: Some(WorkKind::Catchup), ..Default::default() };
                    queue.handle_file_event(FileEvent::Change, &absolute, options, &|p| proc.meta_has(p));
                    seen.insert(absolute);
                    if counted {
                        queued += 1;
                        if throttled && queued.is_multiple_of(CATCHUP_THROTTLE_EVERY) {
                            if verbose() {
                                eprintln!("[catchup] {}: throttle pause at {queued} queued", basename(&root));
                            }
                            self.throttle(queue, proc);
                        }
                    }
                }
            }
            walked += 1;
            if walked.is_multiple_of(WALK_PUMP_EVERY) {
                self.pump(queue, proc);
                self.fire_if_due(queue, proc);
                self.publish(queue);
            }
            true
        });
        state.protected_paths.extend(found.protected_paths);
        state.errors.extend(found.errors);
        if self.interrupted() {
            return self.abort_scan(scan, started_ms);
        }
        let mut purged = 0usize;
        for known_path in known {
            if self.interrupted() {
                self.notices(queue, &*proc);
                return self.abort_scan(scan, started_ms);
            }
            if !seen.contains(&known_path) && !is_path_protected(&known_path, &state) {
                let options = EventOptions { force_delete: true, work_kind: Some(WorkKind::Cleanup), ..Default::default() };
                queue.handle_file_event(FileEvent::Unlink, &known_path, options, &|p| proc.meta_has(p));
                purged += 1;
            }
        }
        if throttled {
            let name = basename(&root);
            if verbose() {
                eprintln!("[catchup] {name}: {queued} queued, {skipped} skipped (cached ok), {} total", seen.len());
            }
            if queued > 0 || purged > 0 {
                let mut parts = Vec::new();
                if queued > 0 {
                    parts.push(format!("{queued} changed"));
                }
                if purged > 0 {
                    parts.push(format!("{purged} deleted"));
                }
                eprintln!("[daemon:{name}] Catchup: {} file(s) while offline", parts.join(", "));
            }
        }
        self.notices(queue, &*proc);
        let mut retry = false;
        let outcome = if !state.root_complete || !state.errors.is_empty() {
            // `startWatcher` prints it; `catchupScan` prints nothing.
            if !throttled {
                eprintln!("[{}] Reconciliation incomplete at {} path(s)", self.tag, state.errors.len());
            }
            if self.incomplete_retries < 3 {
                self.incomplete_retries += 1;
                self.reconcile_retry_at = Some(Instant::now() + Duration::from_millis(1000 << (self.incomplete_retries - 1)));
                retry = true;
            }
            ScanOutcome::Incomplete
        } else {
            self.incomplete_retries = 0;
            if observed_gap_generation != self.gap_generation {
                eprintln!("[{}] events were missed during the catch-up", self.tag);
            }
            ScanOutcome::Complete
        };
        self.sub.recovery.finish_scan(scan, outcome);
        self.observer.catchup_finished(outcome, started_ms, now_ms());
        let complete = outcome == ScanOutcome::Complete;
        self.observer.store(vec![StoreEvent::Scanned { complete, errors: state.errors.len() }]);
        // The run goes on while a retry waits or a trigger asked for another
        // scan during this one (`active.dirty`).
        if !retry && !self.reconcile_requested {
            self.settle_run();
        }
        self.publish(queue);
        eprintln!(
            "[{}] catch-up {:?}: {} files walked, {} folders watched",
            self.tag,
            outcome,
            seen.len(),
            self.sub.watched_count()
        );
        true
    }

    /// `abortableDelay(5_000, signal)` in the catch-up walk: deliveries and
    /// due batches go on until the pause ends or the watcher stops.
    fn throttle<P: WatchProcessor>(&mut self, queue: &mut Queue, proc: &mut P) {
        let end = Instant::now() + Duration::from_millis(CATCHUP_THROTTLE_MS);
        while !self.interrupted() {
            self.fire_if_due(queue, proc);
            self.publish(queue);
            let now = Instant::now();
            if now >= end {
                break;
            }
            let until = self.next_deadline(queue).map_or(end, |t| t.min(end));
            match self.rx.recv_timeout(until.saturating_duration_since(now).min(Duration::from_millis(250))) {
                Ok(delivery) => {
                    self.deliver(delivery, queue, &*proc);
                    self.pump(queue, &*proc);
                }
                Err(RecvTimeoutError::Timeout) => self.timers(queue, &*proc),
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn fire_if_due<P: WatchProcessor>(&mut self, queue: &mut Queue, proc: &mut P) {
        if queue.due().is_some_and(|due| due <= now_ms()) {
            let report = queue.fire(proc, &mut |q, p| self.pump(q, p));
            if let Some(report) = report {
                self.print(report);
            }
            self.notices(queue, &*proc);
        }
    }

    fn next_deadline(&self, queue: &Queue) -> Option<Instant> {
        let queue_due = queue.due().map(|due| Instant::now() + Duration::from_millis(due.saturating_sub(now_ms())));
        [queue_due, self.sub.next_deadline(), self.reconcile_retry_at, self.gap_scan_at].into_iter().flatten().min()
    }
}

fn interrupted(stop: &AtomicBool, hold: Option<&WriteHold>) -> bool {
    stop.load(Ordering::SeqCst) || hold.is_some_and(|h| h.requested().is_some())
}

pub fn cli_watch(args: &[(String, String)]) -> Result<()> {
    let root = args.iter().find(|(k, _)| k == "root").map(|(_, v)| v.clone()).ok_or_else(|| anyhow!("--root is required"))?;
    let root = crate::paths::resolve(&std::env::current_dir()?.to_string_lossy(), &root);
    install_stop_handler();
    let policy = Rc::new(ProjectFilePolicy::new(&root));
    let mut proc = DryProcessor::new(policy.clone());
    run(&root, policy, &mut proc, &SIGNALLED, &PrintBatches)
}

/// `startWatcher` for `root` with `proc`: subscribe, catch up, then batch
/// every change until `stop` is set, handing `observer` 1 line per finished
/// batch.
pub fn run<P: WatchProcessor>(
    root: &str,
    policy: Rc<ProjectFilePolicy>,
    proc: &mut P,
    stop: &AtomicBool,
    observer: &dyn WatchObserver,
) -> Result<()> {
    run_held(root, policy, proc, stop, observer, None)
}

/// [`run`] with the daemon's write hold: while it is asked for, events keep
/// queuing and the subscription stays, but no batch or catch-up runs.
pub fn run_held<P: WatchProcessor>(
    root: &str,
    policy: Rc<ProjectFilePolicy>,
    proc: &mut P,
    stop: &AtomicBool,
    observer: &dyn WatchObserver,
    hold: Option<&WriteHold>,
) -> Result<()> {
    let root = root.to_string();
    let (live, background) = proc.batch_concurrency();
    let mut queue = Queue::new(policy.clone(), Rc::new(now_ms), live);
    queue.set_background_allowance(background);
    let (tx, rx) = channel();
    if let Some(hold) = hold {
        let wake = tx.clone();
        hold.attach(queue.control(), move || {
            // The stop flag is set first, so this only wakes the receiver.
            let _ = wake.send(Delivery { generation: 0, error: None, events: Vec::new() });
        });
    }
    let mut owner = Owner {
        stop,
        hold,
        holding: false,
        observer,
        tag: format!("watch:{}", root.rsplit('/').next().unwrap_or_default()),
        root: root.clone(),
        policy,
        sub: WatcherSubscription::new(&root, tx).with_stop(stop),
        rx,
        reconcile_requested: false,
        reconcile_retry_at: None,
        incomplete_retries: 0,
        run_open: false,
        gap_scan_at: None,
        last_reconcile_start: None,
        gap_generation: 0,
        batches: 0,
        pumped_at: None,
    };
    // startWatcher: `await subscription.update(); reconcile();`
    let mut signals = Vec::new();
    let subscribed = if owner.stopped() { Ok(UpdateState::Done) } else { owner.sub.update(Instant::now(), &mut signals) };
    match subscribed {
        _ if owner.stopped() => {
            eprintln!("[{}] stopped after 0 batches", owner.tag);
            return Ok(());
        }
        Ok(_) => {}
        Err(WatchError { message, .. }) => return Err(anyhow!("subscribe failed: {message}")),
    }
    owner.apply(signals, &mut queue, &*proc);
    eprintln!("[{}] subscribed, {} folders watched", owner.tag, owner.sub.watched_count());
    let progress = queue.progress();
    observer.store(vec![StoreEvent::Subscribed { busy: progress.processing || progress.pending_files > 0 }]);
    owner.reconcile_requested = true;

    let mut failed = None;
    while !owner.stopped() {
        if let Err(e) = owner.sync_hold(&mut queue, proc) {
            failed = Some(e);
            break;
        }
        if owner.reconcile_retry_at.is_some_and(|t| t <= Instant::now()) {
            owner.reconcile_retry_at = None;
            owner.reconcile_requested = true;
        }
        // A trigger during a retry's delay joins the run: the retry's scan
        // takes it (`active.dirty` is set while `abortableDelay` runs on).
        if owner.reconcile_requested && owner.reconcile_retry_at.is_none() && !owner.sub.busy() && !owner.holding {
            owner.reconcile(&mut queue, proc);
        }
        owner.fire_if_due(&mut queue, proc);
        owner.publish(&queue);
        if owner.stopped() {
            break;
        }
        let wait = owner
            .next_deadline(&queue)
            .map(|t| t.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_millis(250))
            .min(Duration::from_millis(250));
        match owner.rx.recv_timeout(wait) {
            Ok(delivery) => {
                owner.deliver(delivery, &mut queue, &*proc);
                owner.pump(&mut queue, &*proc);
            }
            Err(RecvTimeoutError::Timeout) => owner.timers(&mut queue, &*proc),
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    queue.close();
    owner.sub.retire();
    owner.sub.detach();
    eprintln!("[{}] stopped after {} batches", owner.tag, owner.batches);
    failed.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk::watch::queue::{FileOutcome, Recheck, WriteError};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Default)]
    struct Seen {
        batches: usize,
        catchups: usize,
        settled: usize,
        holds: usize,
        resumes: usize,
        writes_held: usize,
        holding: bool,
    }

    struct Observed(Arc<Mutex<Seen>>);

    impl WatchObserver for Observed {
        fn batch(&self, _line: Value) {
            self.0.lock().unwrap().batches += 1;
        }
        fn catchup_started(&self) {
            self.0.lock().unwrap().catchups += 1;
        }
        fn catchup_settled(&self) {
            self.0.lock().unwrap().settled += 1;
        }
    }

    /// The dry processor, counting the hold's lease calls and any write
    /// made while held.
    struct Counted(DryProcessor, Arc<Mutex<Seen>>);

    impl FileProcessor for Counted {
        type Meta = <DryProcessor as FileProcessor>::Meta;
        fn meta_has(&self, path: &str) -> bool {
            self.0.meta_has(path)
        }
        fn process_one(&mut self, path: &str, event: FileEvent, force: bool, disk: bool) -> FileOutcome<Self::Meta> {
            self.0.process_one(path, event, force, disk)
        }
        fn recheck(&mut self, path: &str) -> Recheck {
            self.0.recheck(path)
        }
        fn write(&mut self, d: &[String], m: &[(String, Self::Meta, bool)], md: &[String]) -> Result<(), WriteError> {
            let mut seen = self.1.lock().unwrap();
            if seen.holding {
                seen.writes_held += 1;
            }
            drop(seen);
            self.0.write(d, m, md)
        }
    }

    impl WatchProcessor for Counted {
        fn known_paths(&mut self) -> Vec<String> {
            self.0.known_paths()
        }
        fn visit(&mut self, abs: &str, rel: &str, state: &mut WalkState) -> Visit {
            WatchProcessor::visit(&mut self.0, abs, rel, state)
        }
        fn hold_writes(&mut self) -> Result<()> {
            let mut seen = self.1.lock().unwrap();
            seen.holds += 1;
            seen.holding = true;
            Ok(())
        }
        fn resume_writes(&mut self) -> Result<()> {
            let mut seen = self.1.lock().unwrap();
            seen.resumes += 1;
            seen.holding = false;
            Ok(())
        }
    }

    /// fseventsd takes 0.4 to 5 s to deliver a change on a quiet Mac, and
    /// longer under a full test run, so macOS waits 3 times as long.
    fn until(what: &str, limit_ms: u64, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_millis(if cfg!(target_os = "macos") { limit_ms * 3 } else { limit_ms });
        while !done() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn start(name: &str, hold: &Arc<WriteHold>) -> (String, Arc<Mutex<Seen>>, Arc<AtomicBool>, std::thread::JoinHandle<Result<()>>) {
        let dir = std::env::temp_dir().join(format!("gmaxd-hold-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.to_string_lossy().into_owned();
        std::fs::write(format!("{root}/a.ts"), "export const a = 1;\n").unwrap();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (r, s, st, h) = (root.clone(), seen.clone(), stop.clone(), hold.clone());
        let thread = std::thread::spawn(move || {
            let policy = Rc::new(ProjectFilePolicy::new(&r));
            let mut proc = Counted(DryProcessor::new(policy.clone()), s.clone());
            run_held(&r, policy, &mut proc, &st, &Observed(s), Some(&h))
        });
        (root, seen, stop, thread)
    }

    /// `pauseAll(0)` then `resumePaused()`: events queue while held, no batch
    /// writes and no catch-up walks, the lease goes and comes back, and the
    /// queued change runs after the hold with no new walk.
    #[test]
    fn a_hold_keeps_the_subscription_and_holds_every_write() {
        let hold = WriteHold::new(None);
        let (root, seen, stop, thread) = start("cycle", &hold);
        until("the first catch-up and batch", 20_000, || {
            let s = seen.lock().unwrap();
            s.settled >= 1 && s.batches >= 1
        });
        hold.request(0);
        until("the hold", 5_000, || hold.held());
        let (batches, catchups) = {
            let s = seen.lock().unwrap();
            assert_eq!((s.holds, s.resumes), (1, 0));
            (s.batches, s.catchups)
        };
        std::fs::write(format!("{root}/b.ts"), "export const b = 2;\n").unwrap();
        std::thread::sleep(Duration::from_millis(3_000));
        {
            let s = seen.lock().unwrap();
            assert_eq!((s.batches, s.writes_held, s.catchups), (batches, 0, catchups), "nothing runs while held");
        }
        hold.release();
        until("the held change's batch", 10_000, || seen.lock().unwrap().batches > batches);
        {
            let s = seen.lock().unwrap();
            assert_eq!((s.resumes, s.catchups, s.writes_held), (1, catchups, 0), "the lease is back and nothing walked again");
        }
        hold.request(0);
        until("the second hold", 5_000, || hold.held());
        stop.store(true, Ordering::SeqCst);
        until("the held watcher to stop", 3_000, || thread.is_finished());
        thread.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A watched root with an unreadable folder, the watcher's thread and
    /// its observer; `None` when run as root, which reads any folder.
    fn start_locked(name: &str, hold: Option<Arc<WriteHold>>) -> Option<(String, Arc<Mutex<Seen>>, Arc<AtomicBool>, std::thread::JoinHandle<Result<()>>)> {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return None;
        }
        let dir = std::env::temp_dir().join(format!("gmaxd-locked-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("locked")).unwrap();
        let root = dir.to_string_lossy().into_owned();
        std::fs::write(format!("{root}/a.ts"), "export const a = 1;\n").unwrap();
        std::fs::write(format!("{root}/locked/b.ts"), "export const b = 2;\n").unwrap();
        std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (r, s, st) = (root.clone(), seen.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let policy = Rc::new(ProjectFilePolicy::new(&r));
            let mut proc = Counted(DryProcessor::new(policy.clone()), s.clone());
            run_held(&r, policy, &mut proc, &st, &Observed(s), hold.as_deref())
        });
        Some((root, seen, stop, thread))
    }

    fn remove_locked(root: &str) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(format!("{root}/locked"), std::fs::Permissions::from_mode(0o755));
        let _ = std::fs::remove_dir_all(root);
    }

    /// `runCatchup`: an incomplete scan is retried 3 times, 1, 2 and 4 s
    /// apart, and the count belongs to the run, so a later run (here a
    /// policy file's) is retried again.
    #[test]
    fn each_catch_up_run_retries_an_incomplete_scan_3_times() {
        let Some((root, seen, stop, thread)) = start_locked("retries", None) else { return };
        let started = Instant::now();
        until("the first run to settle", 15_000, || seen.lock().unwrap().settled == 1);
        let took = started.elapsed();
        assert_eq!(seen.lock().unwrap().catchups, 4);
        assert!(took >= Duration::from_millis(6_500), "retries 1, 2 and 4 s apart, settled after {took:?}");
        std::fs::write(format!("{root}/.gitignore"), "*.log\n").unwrap();
        until("a second run's retry", 10_000, || seen.lock().unwrap().catchups >= 6);
        stop.store(true, Ordering::SeqCst);
        thread.join().unwrap().unwrap();
        remove_locked(&root);
    }

    /// `pauseAll` during an incomplete scan's retry delay ends the run, and
    /// `resumePaused` starts a new one at once with its own 3 retries.
    #[test]
    fn a_hold_during_a_retry_delay_ends_the_run_and_the_release_starts_one() {
        let hold = WriteHold::new(None);
        let Some((root, seen, stop, thread)) = start_locked("hold", Some(hold.clone())) else { return };
        until("the first incomplete scan", 10_000, || seen.lock().unwrap().catchups == 1);
        hold.request(0);
        until("the hold", 5_000, || hold.held());
        std::thread::sleep(Duration::from_millis(1_500));
        {
            let s = seen.lock().unwrap();
            assert_eq!((s.catchups, s.settled), (1, 1), "the run ended and its retry never ran");
        }
        hold.release();
        until("the new run's first scan", 3_000, || seen.lock().unwrap().catchups == 2);
        until("the new run to settle", 15_000, || seen.lock().unwrap().settled == 2);
        assert_eq!(seen.lock().unwrap().catchups, 5);
        stop.store(true, Ordering::SeqCst);
        thread.join().unwrap().unwrap();
        remove_locked(&root);
    }

    /// A watcher started while writes are held starts held: its first
    /// catch-up waits for the hold to end, then runs once.
    #[test]
    fn a_watcher_started_while_held_walks_after_the_hold() {
        let hold = WriteHold::new(Some(0));
        let (root, seen, stop, thread) = start("late", &hold);
        until("the hold", 5_000, || hold.held());
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(seen.lock().unwrap().catchups, 0);
        hold.release();
        until("the catch-up", 10_000, || seen.lock().unwrap().settled == 1);
        until("its batch", 10_000, || seen.lock().unwrap().batches >= 1);
        assert_eq!(seen.lock().unwrap().catchups, 1);
        stop.store(true, Ordering::SeqCst);
        thread.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }
}
