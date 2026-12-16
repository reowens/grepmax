//! The queue in front of the batch processor, ported from
//! `src/lib/index/batch-processor.ts` (`ProjectBatchProcessor`): which events
//! enter, the per-path save quiet window and its maximum wait, the batch
//! floor, the live and background fairness rule, per-path retry backoff
//! (`computePathRetry` from `watcher-batch.ts`), the pure-delete rechecks and
//! the requeue reasons. What happens to one file is a [`FileProcessor`]'s
//! business, so the same queue drives the dry processor here and the real one
//! later.
//!
//! Node runs a batch as a promise while events keep arriving; here a batch
//! runs to its end inside [`Queue::run_batch`], which calls `drain` after each
//! file and before the end-of-batch rechecks, the points where Node's event
//! loop would have delivered them. A processor whose [`FileProcessor::begin`]
//! hands back a worker step runs up to the batch's concurrency of files at
//! once, each step on a thread of its own, and the files settle in the order
//! they finish, as Node's tasks do; otherwise files run 1 at a time. The
//! pause, the watchdog and the maintenance grace live in a shared
//! [`BatchControl`], so a pause from another thread and a long step checking
//! between chunks see the same abort reason. Each file's step runs under
//! `catch_unwind`: a panic fails that file as a throw from Node's
//! `processOne` does. A remote
//! background-embedding route starts no batch (gmaxd has no remote worker).

use super::super::node_path::{basename, dirname};
use super::super::patterns::is_indexable_file;
use super::super::policy::ProjectFilePolicy;
use indexmap::{IndexMap, IndexSet};
use super::control::{AbortReason, BatchControl, Clock};
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

pub const DEBOUNCE_MS: u64 = 2000;
pub const MAX_RETRIES: u32 = 5;
pub const MAX_BATCH_SIZE: usize = 50;
pub const BACKGROUND_COMMIT_FILES: usize = 10;
pub const BACKGROUND_COMMIT_MS: u64 = 30_000;
pub const MAX_CONSECUTIVE_LIVE_BATCHES: u32 = 3;
pub const SAVE_QUIET_MS: u64 = 2000;
pub const SAVE_MAX_WAIT_MS: u64 = 10_000;
const RECENT_BATCH_WINDOW: usize = 5;
const FILES_PER_BATCH_SLOT: usize = 4;

pub(crate) fn bench_timing() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("GMAX_BENCH_TIMING").is_some_and(|v| v == "1"));
    *ON
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileEvent {
    Change,
    Unlink,
}

impl FileEvent {
    pub fn name(self) -> &'static str {
        match self {
            FileEvent::Change => "change",
            FileEvent::Unlink => "unlink",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum WorkKind {
    Live,
    Catchup,
    Cleanup,
}

impl WorkKind {
    fn priority(self) -> u8 {
        match self {
            WorkKind::Live => 0,
            WorkKind::Catchup => 1,
            WorkKind::Cleanup => 2,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            WorkKind::Live => "live",
            WorkKind::Catchup => "catchup",
            WorkKind::Cleanup => "cleanup",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Save {
    first_pending_at: u64,
    last_event_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingWork {
    pub kind: WorkKind,
    pub queued_at: u64,
    save: Option<Save>,
    bypass_quiet: bool,
}

impl PendingWork {
    fn new(kind: WorkKind, queued_at: u64, bypass_quiet: bool) -> Self {
        PendingWork { kind, queued_at, save: None, bypass_quiet }
    }
}

/// `computePathRetry`: whether a failed path gets another try, and when.
pub fn compute_path_retry(previous_failures: u32, max_failures: u32, base_delay_ms: u64) -> (bool, u32, u64) {
    let failures = previous_failures + 1;
    let backoff = base_delay_ms.saturating_mul(1u64 << failures.min(32)).min(30_000);
    (failures < max_failures, failures, backoff)
}

#[derive(Clone, Copy, Default, Debug)]
pub struct EventOptions {
    pub force_reprocess: bool,
    pub force_delete: bool,
    pub work_kind: Option<WorkKind>,
}

/// What a policy reclassification says about a path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Recheck {
    /// `missing` or `excluded`.
    Gone,
    Present,
    Error,
}

/// One file's result, in the accumulators `processOne` fills.
#[derive(Debug)]
pub enum FileOutcome<M> {
    /// `retryFailures.add`: policy error, a file that changed under the read,
    /// or a failure while the pool is healthy.
    Retry,
    /// `fileDeferrals.set(reason)`; `stop` also stops dispatch, and
    /// `backend_unavailable` starts the backend backoff.
    Defer { reason: &'static str, stop: bool, backend_unavailable: bool },
    /// Rows and meta entry go (`deletes`, `metaDeletes`, `reindexed++`).
    PureDelete,
    /// Nothing to write.
    Unchanged,
    /// A new meta entry; `replace` also deletes the path's old rows.
    Updated { meta: M, replace: bool, reindexed: bool },
    /// The step threw (or panicked, or stopped on the batch's abort): the
    /// `catch` of `processOne`. Aborted, the file is deferred with the
    /// cancellation reason; otherwise it is retried.
    Failed(String),
}

#[derive(Debug, Clone)]
pub enum WriteError {
    DiskPressure,
    Corruption(String),
    Other(String),
}

/// What a file's step does once its worker step is back, on the batch's
/// thread.
pub type Then<P> = Box<dyn FnOnce(&mut P, &BatchControl) -> FileOutcome<<P as FileProcessor>::Meta> + Send>;

/// A file's worker step and the number of live files waiting for dispatch.
pub type Work<P> = Box<dyn FnOnce(&BatchControl, usize) -> Then<P> + Send>;

/// [`FileProcessor::begin`]: the file's outcome, or its worker step.
pub enum Begun<P: FileProcessor> {
    Done(FileOutcome<P::Meta>),
    Work(Work<P>),
}

/// The worker step under `catch_unwind`: a panic fails the file.
fn run_work<P: FileProcessor>(work: Work<P>, control: &BatchControl, live_backlog: usize) -> Then<P> {
    catch_unwind(AssertUnwindSafe(|| work(control, live_backlog))).unwrap_or_else(|panic| {
        let message = panic_message(panic.as_ref());
        Box::new(move |_: &mut P, _: &BatchControl| FileOutcome::Failed(message))
    })
}

/// `'static` so a worker step can go to another thread.
pub trait FileProcessor: 'static {
    type Meta: Clone;
    /// `metaCache.get(path)` is set.
    fn meta_has(&self, path: &str) -> bool;
    /// `vectorDb.checkDiskPressure() === "critical"`.
    fn disk_pressure_critical(&self) -> bool {
        false
    }
    fn process_one(&mut self, path: &str, event: FileEvent, force_reprocess: bool, disk_critical: bool) -> FileOutcome<Self::Meta>;
    /// What the queue calls: `process_one` with the batch's control, which a
    /// step that takes long checks between chunks ([`BatchControl::aborted`])
    /// and answers [`FileOutcome::Failed`] when it stops.
    fn process_one_controlled(
        &mut self,
        path: &str,
        event: FileEvent,
        force_reprocess: bool,
        disk_critical: bool,
        control: &BatchControl,
    ) -> FileOutcome<Self::Meta> {
        let _ = control;
        self.process_one(path, event, force_reprocess, disk_critical)
    }
    /// `processOne` split at `pool.processFile`: [`Begun::Work`] is the
    /// worker step, which the queue may run on another thread. By default
    /// the whole step runs here.
    fn begin(&mut self, path: &str, event: FileEvent, force_reprocess: bool, disk_critical: bool, control: &BatchControl) -> Begun<Self>
    where
        Self: Sized,
    {
        Begun::Done(self.process_one_controlled(path, event, force_reprocess, disk_critical, control))
    }
    fn recheck(&mut self, path: &str) -> Recheck;
    /// `writeRows` with these deletes, then the meta puts and deletes.
    fn write(
        &mut self,
        deletes: &[String],
        meta: &[(String, Self::Meta, bool)],
        meta_deletes: &[String],
    ) -> Result<(), WriteError>;
}

/// What the owner hears from the queue (Node's callbacks and log lines).
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    Log(String),
    PolicyChange,
    TerminalFailure(String),
    PathSuccess(String),
    Reindex(usize, u64),
    BatchSettled,
    /// `onActivity`: a file event was queued (1 for a run of them).
    Activity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandleResult {
    Dropped,
    PolicyChange,
    Queued,
}

/// What became of one file in a batch: `index` (rows rewritten), `delete`
/// (rows and meta entry gone), `skip` (nothing to rewrite) or `requeue`
/// with its reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileResult {
    pub path: String,
    pub action: &'static str,
    pub reason: Option<String>,
}

/// One batch as it ran.
#[derive(Debug, Clone)]
pub struct BatchReport {
    pub kind: WorkKind,
    pub fair_background: bool,
    pub files: Vec<(String, FileEvent)>,
    pub results: Vec<FileResult>,
    pub concurrency: usize,
    pub settled: usize,
    pub reindexed: usize,
    pub requeued: usize,
    pub reasons: Vec<(String, usize)>,
    pub remaining: usize,
    pub summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueState {
    pub live: usize,
    pub catchup: usize,
    pub cleanup: usize,
    pub active_files: usize,
    pub oldest_live_edit_age_ms: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub pending_files: usize,
    pub processing: bool,
    pub failed_files: usize,
    pub recent_files: usize,
    pub recent_reindexed: usize,
    pub queue: QueueState,
}

pub struct Queue {
    pub policy: Rc<ProjectFilePolicy>,
    clock: Rc<dyn Fn() -> u64>,
    tag: String,
    /// Insertion order is Node's `Map` order: a set on a present key keeps its place.
    pending: IndexMap<String, FileEvent>,
    pending_work: HashMap<String, PendingWork>,
    active_work: HashMap<String, PendingWork>,
    live_batches: u32,
    next_background: WorkKind,
    retry_count: HashMap<String, u32>,
    retry_at: HashMap<String, u64>,
    terminal_failures: HashSet<String>,
    forced_reprocess: HashMap<String, u64>,
    force_generation: u64,
    /// The debounce timer's due time.
    debounce_due: Option<u64>,
    batch_not_before: u64,
    active_batch: bool,
    processing: bool,
    closed: bool,
    control: Arc<BatchControl>,
    batch_timeout_ms: u64,
    abort_logged: bool,
    /// `None` when a batch may start; see [`super::control::background_embedding_refusal`].
    route_check: Box<dyn Fn() -> Option<String>>,
    backend_failures: u32,
    backend_retry_at: u64,
    policy_changed_during_batch: bool,
    recent_batches: VecDeque<(usize, usize)>,
    concurrency: usize,
    /// `pool.backgroundIndexingAllowance()`.
    background_allowance: usize,
    pub notices: Vec<Notice>,
}

impl Queue {
    /// A queue on `clock`; the watchdog and the grace read the system clock.
    /// [`Queue::with_clock`] gives both one clock.
    pub fn new(policy: Rc<ProjectFilePolicy>, clock: Rc<dyn Fn() -> u64>, concurrency: usize) -> Self {
        Self::build(policy, clock, BatchControl::new(super::control::system_clock()), concurrency)
    }

    pub fn with_clock(policy: Rc<ProjectFilePolicy>, clock: Clock, concurrency: usize) -> Self {
        let c = clock.clone();
        Self::build(policy, Rc::new(move || c()), BatchControl::new(clock), concurrency)
    }

    fn build(policy: Rc<ProjectFilePolicy>, clock: Rc<dyn Fn() -> u64>, control: Arc<BatchControl>, concurrency: usize) -> Self {
        let tag = format!("watch:{}", basename(&policy.project_root));
        Queue {
            policy,
            clock,
            tag,
            pending: IndexMap::new(),
            pending_work: HashMap::new(),
            active_work: HashMap::new(),
            live_batches: 0,
            next_background: WorkKind::Catchup,
            retry_count: HashMap::new(),
            retry_at: HashMap::new(),
            terminal_failures: HashSet::new(),
            forced_reprocess: HashMap::new(),
            force_generation: 0,
            debounce_due: None,
            batch_not_before: 0,
            active_batch: false,
            processing: false,
            closed: false,
            control,
            batch_timeout_ms: super::control::batch_timeout_ms(),
            abort_logged: false,
            route_check: Box::new(|| super::control::background_embedding_refusal(&crate::pagerank::global_root())),
            backend_failures: 0,
            backend_retry_at: 0,
            policy_changed_during_batch: false,
            recent_batches: VecDeque::new(),
            concurrency: concurrency.max(1),
            background_allowance: 1,
            notices: Vec::new(),
        }
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    fn log(&mut self, msg: String) {
        self.notices.push(Notice::Log(format!("[{}] {msg}", self.tag)));
    }

    /// When the debounce timer fires, if one is set.
    pub fn due(&self) -> Option<u64> {
        self.debounce_due
    }

    /// The shared pause and abort state: another thread pauses through it
    /// ([`BatchControl::pause`]), and a step checks it between chunks.
    pub fn control(&self) -> Arc<BatchControl> {
        self.control.clone()
    }

    pub fn batch_timeout_ms(&self) -> u64 {
        self.batch_timeout_ms
    }

    /// Replaces the background-embedding route check (tests).
    /// Files a background batch runs at once before its size cap, the
    /// pool's `backgroundIndexingAllowance()` (1 until set).
    pub fn set_background_allowance(&mut self, files: usize) {
        self.background_allowance = files.max(1);
    }

    pub fn set_route_check(&mut self, check: Box<dyn Fn() -> Option<String>>) {
        self.route_check = check;
    }

    pub fn close(&mut self) {
        self.closed = true;
        self.debounce_due = None;
        if self.control.batch_active() {
            self.control.abort_with(AbortReason::Cancelled);
        }
    }

    /// `pause(0)`: stop starting batches; events keep queuing.
    pub fn pause(&mut self) {
        self.pause_for(0);
    }

    /// `pause(graceMs)`: a grace lets the file in flight finish within it.
    pub fn pause_for(&mut self, grace_ms: u64) {
        self.control.pause(grace_ms);
    }

    pub fn resume(&mut self) {
        if self.control.clear_pause() {
            self.schedule_pending_batch(DEBOUNCE_MS);
        }
    }

    fn paused(&self) -> bool {
        self.control.pause_reason().is_some()
    }

    /// `closed`: this queue's own close, or the daemon's through the shared
    /// control ([`BatchControl::close`]) while the batch runs.
    fn is_closed(&self) -> bool {
        self.closed || self.control.is_closed()
    }

    /// The batch's abort reason, logged the first time it is seen, as Node's
    /// timers log when they fire.
    fn observe_abort(&mut self) -> Option<AbortReason> {
        let reason = self.control.aborted()?;
        if !self.abort_logged {
            self.abort_logged = true;
            match reason {
                AbortReason::WatchdogExpired => {
                    self.log(format!("Batch made no progress for {}ms, aborting", self.batch_timeout_ms))
                }
                AbortReason::GraceExpired => self.log(format!(
                    "Maintenance grace expired after {}ms; cancelling watcher work",
                    self.control.grace_ms()
                )),
                AbortReason::Cancelled => {}
            }
        }
        Some(reason)
    }

    /// `handleFileEvent`.
    pub fn handle_file_event(
        &mut self,
        event: FileEvent,
        abs_path: &str,
        options: EventOptions,
        meta_has: &dyn Fn(&str) -> bool,
    ) -> HandleResult {
        if self.is_closed() {
            return HandleResult::Dropped;
        }
        let Some(normalized) = self.policy.normalize_event_path(abs_path) else { return HandleResult::Dropped };
        if self.policy.is_policy_file(&normalized) && !options.force_delete {
            if self.policy.is_ignored_by_loaded_policy(&dirname(&normalized), true) {
                return HandleResult::Dropped;
            }
            self.policy.invalidate_ignore_cache();
            if self.processing {
                self.policy_changed_during_batch = true;
            }
            self.notices.push(Notice::PolicyChange);
            return HandleResult::PolicyChange;
        }
        if !is_indexable_file(&normalized, 1)
            && !meta_has(&normalized)
            && !(event == FileEvent::Unlink && options.force_delete)
        {
            return HandleResult::Dropped;
        }
        if !options.force_delete
            && !options.force_reprocess
            && !meta_has(&normalized)
            && self.policy.is_ignored_by_loaded_policy(&normalized, false)
        {
            return HandleResult::Dropped;
        }
        if options.force_reprocess {
            self.force_generation += 1;
            self.forced_reprocess.insert(normalized.clone(), self.force_generation);
        }
        self.retry_at.remove(&normalized);
        let work = PendingWork::new(options.work_kind.unwrap_or(WorkKind::Live), self.now(), options.force_reprocess);
        self.enqueue_work(&normalized, event, work, true);
        if self.notices.last() != Some(&Notice::Activity) {
            self.notices.push(Notice::Activity);
        }
        self.schedule_batch(DEBOUNCE_MS);
        HandleResult::Queued
    }

    /// `enqueueWork`.
    fn enqueue_work(&mut self, abs_path: &str, event: FileEvent, work: PendingWork, fresh_event: bool) {
        let pending = self.pending_work.get(abs_path).cloned();
        let previous = pending.clone().or_else(|| self.active_work.get(abs_path).cloned());
        let (kind, priority_queued_at) = match &previous {
            Some(p) if work.kind.priority() >= p.kind.priority() => (p.kind, p.queued_at),
            _ => (work.kind, work.queued_at),
        };
        let mut save = pending.as_ref().and_then(|p| p.save).or(if fresh_event { None } else { work.save });
        if fresh_event && event == FileEvent::Unlink {
            save = None;
        } else if fresh_event && work.kind == WorkKind::Live && !work.bypass_quiet {
            save = Some(Save {
                first_pending_at: pending.as_ref().and_then(|p| p.save).map(|s| s.first_pending_at).unwrap_or(work.queued_at),
                last_event_at: work.queued_at,
            });
        }
        self.pending.insert(abs_path.to_string(), event);
        let queued_at = match &previous {
            Some(p) if p.kind == work.kind => p.queued_at.min(work.queued_at),
            _ => priority_queued_at,
        };
        let bypass_quiet = pending.as_ref().is_some_and(|p| p.bypass_quiet) || work.bypass_quiet;
        self.pending_work.insert(abs_path.to_string(), PendingWork { kind, queued_at, save, bypass_quiet });
    }

    /// `eligibleAt`.
    fn eligible_at(&self, abs_path: &str) -> u64 {
        let work = self.pending_work.get(abs_path);
        let quiet_at = match (self.pending.get(abs_path), work) {
            (Some(FileEvent::Change), Some(w)) if !w.bypass_quiet => match w.save {
                Some(s) => (s.last_event_at + SAVE_QUIET_MS).min(s.first_pending_at + SAVE_MAX_WAIT_MS),
                None => 0,
            },
            _ => 0,
        };
        quiet_at.max(self.retry_at.get(abs_path).copied().unwrap_or(0))
    }

    fn has_ready_live_work(&self) -> bool {
        let now = self.now();
        self.pending_work.iter().any(|(file, work)| work.kind == WorkKind::Live && self.eligible_at(file) <= now)
    }

    pub fn progress(&self) -> Progress {
        let (recent_files, recent_reindexed) =
            self.recent_batches.iter().fold((0, 0), |(f, r), (bf, br)| (f + bf, r + br));
        let mut queue = QueueState { active_files: self.active_work.len(), ..Default::default() };
        let mut oldest: Option<u64> = None;
        for file in self.pending.keys() {
            let work = self.pending_work.get(file);
            match work.map(|w| w.kind).unwrap_or(WorkKind::Live) {
                WorkKind::Live => queue.live += 1,
                WorkKind::Catchup => queue.catchup += 1,
                WorkKind::Cleanup => queue.cleanup += 1,
            }
            if let Some(w) = work.filter(|w| w.kind == WorkKind::Live) {
                oldest = Some(oldest.map_or(w.queued_at, |o| o.min(w.queued_at)));
            }
        }
        for w in self.active_work.values().filter(|w| w.kind == WorkKind::Live) {
            oldest = Some(oldest.map_or(w.queued_at, |o| o.min(w.queued_at)));
        }
        queue.oldest_live_edit_age_ms = oldest.map(|o| self.now().saturating_sub(o));
        Progress {
            pending_files: self.pending.len(),
            processing: self.processing,
            failed_files: self.terminal_failures.len(),
            recent_files,
            recent_reindexed,
            queue,
        }
    }

    /// `scheduleBatch`.
    fn schedule_batch(&mut self, delay_ms: u64) {
        if self.is_closed() || self.paused() {
            return;
        }
        if !self.active_batch && self.debounce_due.is_none() {
            self.batch_not_before = self.batch_not_before.max(self.now() + delay_ms);
        }
        self.schedule_pending_batch(0);
    }

    /// `schedulePendingBatch`.
    fn schedule_pending_batch(&mut self, default_delay_ms: u64) {
        // Keep pending events; never spin or silently run document models locally.
        if (self.route_check)().is_some() {
            self.debounce_due = None;
            return;
        }
        if self.is_closed() || self.paused() {
            return;
        }
        let now = self.now();
        if default_delay_ms > 0 {
            self.batch_not_before = self.batch_not_before.max(now + default_delay_ms);
        }
        if self.active_batch {
            return;
        }
        let Some(next) = self.pending.keys().map(|p| self.eligible_at(p)).min() else {
            self.debounce_due = None;
            return;
        };
        self.debounce_due = Some(now.max(next).max(self.batch_not_before).max(self.backend_retry_at));
    }

    /// The timer fired: `startBatch` and its settle. Returns the batch that
    /// ran, if one did.
    pub fn fire<P: FileProcessor>(&mut self, proc: &mut P, drain: &mut dyn FnMut(&mut Queue, &P)) -> Option<BatchReport> {
        self.debounce_due = None;
        if self.active_batch || self.paused() {
            return None;
        }
        // A timer set before the route turned remote starts nothing either.
        if (self.route_check)().is_some() {
            return None;
        }
        self.active_batch = true;
        let report = self.process_batch(proc, drain);
        self.active_batch = false;
        self.schedule_pending_batch(0);
        report
    }

    fn requeue_path(&mut self, abs_path: &str, event: FileEvent, failed: bool, batch_work: &HashMap<String, PendingWork>) {
        let work = batch_work.get(abs_path).cloned().expect("a batch path has its work");
        if let Some(current) = self.pending.get(abs_path).copied() {
            self.enqueue_work(abs_path, current, work, false);
            return;
        }
        if failed {
            let (retry, failures, backoff) =
                compute_path_retry(self.retry_count.get(abs_path).copied().unwrap_or(0), MAX_RETRIES, DEBOUNCE_MS);
            if !retry {
                self.log(format!("Dropped {} after {MAX_RETRIES} retries", basename(abs_path)));
                self.retry_count.remove(abs_path);
                self.retry_at.remove(abs_path);
                self.terminal_failures.insert(abs_path.to_string());
                self.notices.push(Notice::TerminalFailure(abs_path.to_string()));
                return;
            }
            self.retry_count.insert(abs_path.to_string(), failures);
            self.retry_at.insert(abs_path.to_string(), self.now() + backoff);
        }
        self.enqueue_work(abs_path, event, work, false);
    }

    fn mark_succeeded(&mut self, abs_path: &str, batch_force: &HashMap<String, u64>) {
        if let Some(processed) = batch_force.get(abs_path)
            && self.forced_reprocess.get(abs_path) == Some(processed)
        {
            self.forced_reprocess.remove(abs_path);
        }
        self.retry_count.remove(abs_path);
        self.retry_at.remove(abs_path);
        self.terminal_failures.remove(abs_path);
        self.notices.push(Notice::PathSuccess(abs_path.to_string()));
    }

    /// `processBatch`.
    fn process_batch<P: FileProcessor>(&mut self, proc: &mut P, drain: &mut dyn FnMut(&mut Queue, &P)) -> Option<BatchReport> {
        if self.is_closed() || self.paused() || self.processing || self.pending.is_empty() {
            return None;
        }
        let disk_critical = proc.disk_pressure_critical();
        if disk_critical {
            self.log("Disk critically low — applying deletions and deferring indexing".into());
        }
        let now = self.now();
        let mut ready: HashMap<WorkKind, Vec<String>> = HashMap::new();
        for abs_path in self.pending.keys() {
            if self.eligible_at(abs_path) > now {
                continue;
            }
            let kind = self.pending_work.get(abs_path).map(|w| w.kind).unwrap_or(WorkKind::Live);
            let list = ready.entry(kind).or_default();
            if list.len() < MAX_BATCH_SIZE {
                list.push(abs_path.clone());
            }
        }
        let count = |k: WorkKind| ready.get(&k).map_or(0, Vec::len);
        let background = if count(self.next_background) > 0 {
            self.next_background
        } else if self.next_background == WorkKind::Catchup {
            WorkKind::Cleanup
        } else {
            WorkKind::Catchup
        };
        let fair_background =
            count(WorkKind::Live) > 0 && count(background) > 0 && self.live_batches >= MAX_CONSECUTIVE_LIVE_BATCHES;
        let kind = if count(WorkKind::Live) > 0 && !fair_background { WorkKind::Live } else { background };
        let limit = if fair_background { 1 } else { MAX_BATCH_SIZE };
        let mut batch: IndexMap<String, FileEvent> = IndexMap::new();
        let mut batch_work: HashMap<String, PendingWork> = HashMap::new();
        let mut batch_force: HashMap<String, u64> = HashMap::new();
        for abs_path in ready.get(&kind).map(|v| v.as_slice()).unwrap_or(&[]).iter().take(limit) {
            batch.insert(abs_path.clone(), self.pending[abs_path]);
            batch_work.insert(
                abs_path.clone(),
                self.pending_work.get(abs_path).cloned().unwrap_or_else(|| PendingWork::new(kind, now, false)),
            );
            if let Some(g) = self.forced_reprocess.get(abs_path) {
                batch_force.insert(abs_path.clone(), *g);
            }
        }
        if batch.is_empty() {
            self.schedule_pending_batch(0);
            return None;
        }
        self.processing = true;
        self.abort_logged = false;
        self.control.begin_batch(self.batch_timeout_ms);
        self.active_work = batch_work.clone();
        if kind == WorkKind::Live {
            self.live_batches += 1;
        } else {
            self.live_batches = 0;
            self.next_background = if kind == WorkKind::Catchup { WorkKind::Cleanup } else { WorkKind::Catchup };
        }
        for key in batch.keys() {
            self.pending.shift_remove(key);
            self.pending_work.remove(key);
            self.retry_at.remove(key);
        }
        let files: Vec<(String, FileEvent)> = batch.iter().map(|(p, e)| (p.clone(), *e)).collect();
        let names: Vec<&str> = batch.keys().map(|p| basename(p)).collect();
        self.log(format!("Processing {} changed files: {}", batch.len(), names.join(", ")));
        let concurrency = if kind == WorkKind::Live { self.concurrency } else { self.concurrency.min(self.background_allowance) }
            .min(batch.len().div_ceil(FILES_PER_BATCH_SLOT).max(1));
        if bench_timing() {
            let queued_at = batch_work.values().map(|work| work.queued_at).min().unwrap_or(now);
            self.log(format!(
                "bench dispatch kind={} files={} concurrency={concurrency} oldest_queued_ms={}",
                kind.name(), batch.len(), now.saturating_sub(queued_at)
            ));
        }
        // The lines print before the processor's own lines for the batch.
        drain(self, proc);

        let start = self.now();
        let mut st = BatchRun::<P::Meta>::new(start);
        let result =
            self.run_files(proc, drain, &mut batch, &batch_work, &batch_force, kind, fair_background, disk_critical, concurrency, &mut st);
        let completed_live_batch = kind == WorkKind::Live && result.is_ok() && st.requeued == 0;
        self.control.end_batch();
        let mut backoff_override: u64 = 0;
        match result {
            Ok(()) => {
                if disk_critical && !self.pending.is_empty() {
                    backoff_override = 60_000;
                }
            }
            Err(err) => {
                let reason = match &err {
                    WriteError::DiskPressure => "disk-pressure",
                    WriteError::Corruption(_) => "corruption",
                    WriteError::Other(_) => "batch-failure",
                };
                for abs_path in batch.keys() {
                    st.actions.insert(abs_path.clone(), ("requeue", Some(reason.to_string())));
                }
                backoff_override = self.batch_failed(err, &batch, &batch_work);
            }
        }
        let results = files
            .iter()
            .map(|(path, _)| {
                let (action, reason) = st.actions.get(path).cloned().unwrap_or(("requeue", Some("unfinished".into())));
                FileResult { path: path.clone(), action, reason }
            })
            .collect();

        self.processing = false;
        if self.policy_changed_during_batch {
            self.policy_changed_during_batch = false;
            for abs_path in batch.keys() {
                if !self.pending.contains_key(abs_path) {
                    self.retry_count.remove(abs_path);
                    self.retry_at.remove(abs_path);
                    let work = batch_work[abs_path].clone();
                    self.enqueue_work(abs_path, FileEvent::Change, work, false);
                }
            }
        }
        self.active_work = HashMap::new();
        if !self.is_closed() && !self.pending.is_empty() {
            if backoff_override > 0 {
                self.batch_not_before = self.batch_not_before.max(self.now() + backoff_override);
            }
            // Edits that already passed the per-path save window can use the
            // next batch immediately. Paths with newer saves remain ineligible.
            let now = self.now();
            let ready_save = completed_live_batch && self.pending_work.iter().any(|(path, work)| {
                work.kind == WorkKind::Live && work.save.is_some() && self.eligible_at(path) <= now
            });
            self.schedule_pending_batch(if backoff_override > 0 || ready_save { 0 } else { DEBOUNCE_MS });
        }
        if !self.is_closed() {
            self.notices.push(Notice::BatchSettled);
        }
        Some(BatchReport {
            kind,
            fair_background,
            files,
            results,
            concurrency,
            settled: st.settled,
            reindexed: st.reindexed + st.committed_reindexed,
            requeued: st.requeued,
            reasons: st.requeue_reasons.into_iter().collect(),
            remaining: self.pending.len(),
            summary: st.summary,
        })
    }

    /// The `try` block of `processBatch`: dispatch, rechecks, requeues and the write.
    #[allow(clippy::too_many_arguments)]
    fn run_files<P: FileProcessor>(
        &mut self,
        proc: &mut P,
        drain: &mut dyn FnMut(&mut Queue, &P),
        batch: &mut IndexMap<String, FileEvent>,
        batch_work: &HashMap<String, PendingWork>,
        batch_force: &HashMap<String, u64>,
        kind: WorkKind,
        fair_background: bool,
        disk_critical: bool,
        concurrency: usize,
        st: &mut BatchRun<P::Meta>,
    ) -> Result<(), WriteError> {
        let mut dispatch_yield: Option<String> = None;
        let mut stop_dispatch: Option<&'static str> = None;
        let mut write_error: Option<WriteError> = None;
        let mut backend_unavailable = false;
        let mut queued = batch.iter().map(|(p, e)| (p.clone(), *e)).collect::<Vec<_>>().into_iter().peekable();
        let control = self.control.clone();
        let (back_tx, back) = std::sync::mpsc::channel::<(String, Then<P>)>();
        let mut in_flight = 0usize;
        'files: loop {
            // The next file to settle: a worker step already back, else the
            // next file dispatched that settles at once, else, with the
            // window full or nothing left to dispatch, the next step back.
            let (abs_path, outcome) = 'next: {
                if let Ok((path, then)) = back.try_recv() {
                    in_flight -= 1;
                    let outcome = self.finish(proc, then);
                    break 'next (path, outcome);
                }
                while dispatch_yield.is_none() && in_flight < concurrency && queued.peek().is_some() {
                    dispatch_yield = self.dispatch_stop(stop_dispatch, kind, st.settled, fair_background);
                    if dispatch_yield.is_some() {
                        break;
                    }
                    let Some((abs_path, event)) = queued.next() else { break };
                    let force = batch_force.contains_key(&abs_path);
                    match self.begin(proc, &abs_path, event, force, disk_critical) {
                        Begun::Done(outcome) => break 'next (abs_path, outcome),
                        Begun::Work(work) if concurrency == 1 => {
                            let then = run_work(work, &control, 0);
                            let outcome = self.finish(proc, then);
                            break 'next (abs_path, outcome);
                        }
                        Begun::Work(work) => {
                            let live_backlog = if kind == WorkKind::Live { queued.len() } else { 0 };
                            let (tx, control) = (back_tx.clone(), control.clone());
                            std::thread::spawn(move || {
                                let then = run_work(work, &control, live_backlog);
                                let _ = tx.send((abs_path, then));
                            });
                            in_flight += 1;
                        }
                    }
                }
                if in_flight == 0 {
                    break 'files;
                }
                let (path, then) = back.recv().expect("a worker step's thread always answers");
                in_flight -= 1;
                let outcome = self.finish(proc, then);
                (path, outcome)
            };
            let outcome = self.caught(&abs_path, outcome);
            match &outcome {
                FileOutcome::PureDelete => st.act(&abs_path, "delete"),
                FileOutcome::Unchanged | FileOutcome::Updated { reindexed: false, .. } => st.act(&abs_path, "skip"),
                FileOutcome::Updated { reindexed: true, .. } => st.act(&abs_path, "index"),
                FileOutcome::Retry | FileOutcome::Defer { .. } | FileOutcome::Failed(_) => {}
            }
            match outcome {
                FileOutcome::Retry | FileOutcome::Failed(_) => {
                    st.retry_failures.insert(abs_path.clone());
                }
                FileOutcome::Defer { reason, stop, backend_unavailable: unavailable } => {
                    st.file_deferrals.insert(abs_path.clone(), reason.to_string());
                    if stop {
                        stop_dispatch = Some(reason);
                    }
                    backend_unavailable |= unavailable;
                }
                FileOutcome::PureDelete => {
                    st.deletes.push(abs_path.clone());
                    st.meta_deletes.push(abs_path.clone());
                    st.reindexed += 1;
                    st.completed.insert(abs_path.clone());
                }
                FileOutcome::Unchanged => {
                    st.completed.insert(abs_path.clone());
                }
                FileOutcome::Updated { meta, replace, reindexed } => {
                    if replace {
                        st.deletes.push(abs_path.clone());
                    }
                    st.meta_updates.insert(abs_path.clone(), meta);
                    if reindexed {
                        st.reindexed += 1;
                    }
                    st.completed.insert(abs_path.clone());
                }
            }
            st.settled += 1;
            self.control.arm_watchdog(self.batch_timeout_ms);
            // Node's commit runs on its chain after this file's Progress line,
            // so the line counts the batch before this commit leaves it, and
            // the commit's Reindexed line follows it.
            let batch_size = batch.len();
            let mut reindex_notice = None;
            // maybeCommitSettled: background batches commit what has settled.
            let now = self.now();
            if kind != WorkKind::Live
                && !disk_critical
                && !st.meta_updates.is_empty()
                && !(st.meta_updates.len() < BACKGROUND_COMMIT_FILES && now - st.last_commit_at < BACKGROUND_COMMIT_MS)
                && write_error.is_none()
            {
                let pure: HashSet<&String> = st.meta_deletes.iter().collect();
                let mut commit_deletes = Vec::new();
                let mut i = st.deletes.len();
                while i > 0 {
                    i -= 1;
                    if !pure.contains(&st.deletes[i]) {
                        commit_deletes.push(st.deletes.remove(i));
                    }
                }
                let meta: Vec<(String, P::Meta)> = st.meta_updates.drain(..).collect();
                let taken_reindexed = st.reindexed;
                let elapsed = now - st.last_commit_at;
                st.committed_reindexed += st.reindexed;
                st.reindexed = 0;
                st.last_commit_at = now;
                let replaced: HashSet<&String> = commit_deletes.iter().collect();
                let puts: Vec<(String, P::Meta, bool)> =
                    meta.iter().map(|(p, m)| (p.clone(), m.clone(), replaced.contains(p))).collect();
                match proc.write(&commit_deletes, &puts, &[]) {
                    Ok(()) => {
                        for (p, _) in &meta {
                            st.completed.shift_remove(p);
                            batch.shift_remove(p);
                            self.mark_succeeded(p, batch_force);
                        }
                        if taken_reindexed > 0 {
                            reindex_notice = Some(Notice::Reindex(taken_reindexed, elapsed));
                        }
                    }
                    Err(e) => {
                        stop_dispatch = Some("write-failure");
                        write_error = Some(e);
                    }
                }
            }
            if batch_size > 10 && (st.settled.is_multiple_of(10) || st.settled == batch_size) {
                self.log(format!("Progress: {}/{} ({} reindexed)", st.settled, batch_size, st.reindexed));
            }
            self.notices.extend(reindex_notice);
            drain(self, proc);
        }
        if let Some(e) = write_error {
            return Err(e);
        }

        if backend_unavailable {
            self.backend_failures += 1;
            let backoff = (5_000u64 << (self.backend_failures - 1).min(4)).min(60_000);
            self.backend_retry_at = self.now() + backoff;
            self.log(format!(
                "Embedding backend unavailable — preserving file retry budgets; retry in {}s",
                backoff / 1000
            ));
        } else {
            self.backend_failures = 0;
            self.backend_retry_at = 0;
        }

        drain(self, proc);
        let pure_candidates: IndexSet<String> = st.meta_deletes.iter().cloned().collect();
        let mut authoritative: IndexSet<String> = IndexSet::new();
        for abs_path in &pure_candidates {
            let current = proc.recheck(abs_path);
            if current == Recheck::Gone {
                authoritative.insert(abs_path.clone());
                continue;
            }
            st.completed.shift_remove(abs_path);
            st.file_deferrals.insert(abs_path.clone(), "delete-recheck".into());
            batch.insert(abs_path.clone(), FileEvent::Change);
            if current == Recheck::Error {
                st.retry_failures.insert(abs_path.clone());
            }
        }

        let entries: Vec<(String, FileEvent)> = batch.iter().map(|(p, e)| (p.clone(), *e)).collect();
        for (abs_path, event) in &entries {
            if st.completed.contains(abs_path) {
                continue;
            }
            let failed = st.retry_failures.contains(abs_path);
            let reason = st.file_deferrals.get(abs_path).cloned().unwrap_or_else(|| {
                if failed { "file-retry".into() } else { dispatch_yield.clone().unwrap_or_else(|| "unfinished".into()) }
            });
            st.count_requeue(&reason);
            st.actions.insert(abs_path.clone(), ("requeue", Some(reason)));
            self.requeue_path(abs_path, *event, failed, batch_work);
        }

        // The write's callback: pure deletes are classified once more.
        for abs_path in authoritative.clone() {
            let current = proc.recheck(&abs_path);
            if current == Recheck::Gone {
                continue;
            }
            authoritative.shift_remove(&abs_path);
            st.completed.shift_remove(&abs_path);
            batch.insert(abs_path.clone(), FileEvent::Change);
            st.count_requeue("delete-recheck");
            st.actions.insert(abs_path.clone(), ("requeue", Some("delete-recheck".into())));
            self.requeue_path(&abs_path, FileEvent::Change, current == Recheck::Error, batch_work);
        }
        let deletes: Vec<String> = st
            .deletes
            .iter()
            .filter(|p| !pure_candidates.contains(*p) || authoritative.contains(*p))
            .cloned()
            .collect();
        let replaced: HashSet<&String> = st.deletes.iter().collect();
        let puts: Vec<(String, P::Meta, bool)> =
            st.meta_updates.iter().map(|(p, m)| (p.clone(), m.clone(), replaced.contains(p))).collect();
        let meta_deletes: Vec<String> = authoritative.iter().cloned().collect();
        proc.write(&deletes, &puts, &meta_deletes)?;

        let now = self.now();
        let duration = now - st.start;
        if st.reindexed > 0 {
            self.notices.push(Notice::Reindex(st.reindexed, now - st.last_commit_at));
        }
        let total_reindexed = st.reindexed + st.committed_reindexed;
        self.recent_batches.push_back((st.settled, total_reindexed));
        if self.recent_batches.len() > RECENT_BATCH_WINDOW {
            self.recent_batches.pop_front();
        }
        let remaining = self.pending.len();
        let reasons: Vec<String> = st.requeue_reasons.iter().map(|(r, c)| format!("{r}={c}")).collect();
        st.summary = format!(
            "Batch complete: {} settled, {} reindexed, {} requeued ({:.1}s){}{}",
            st.settled,
            total_reindexed,
            st.requeued,
            duration as f64 / 1000.0,
            if remaining > 0 { format!(" — {remaining} remaining") } else { String::new() },
            if reasons.is_empty() { String::new() } else { format!(" — reasons: {}", reasons.join(", ")) }
        );
        let summary = st.summary.clone();
        self.log(summary);
        for abs_path in st.completed.clone() {
            self.mark_succeeded(&abs_path, batch_force);
        }
        Ok(())
    }

    /// Why dispatch stops before the next file, if it does: the abort, the
    /// pause, a file's stop, or background work yielding to a waiting live
    /// edit once a file has settled.
    fn dispatch_stop(&mut self, stop_dispatch: Option<&'static str>, kind: WorkKind, settled: usize, fair_background: bool) -> Option<String> {
        let aborted = self.observe_abort();
        let pause = self.control.pause_reason();
        if aborted.is_some() || pause.is_some() || stop_dispatch.is_some() {
            // The abort reason wins over the pause reason.
            let reason = match aborted {
                Some(r) => r.requeue_reason(),
                None => pause.map(|p| p.name()).or(stop_dispatch).unwrap_or_default(),
            };
            return Some(reason.to_string());
        }
        if kind != WorkKind::Live && settled > 0 && !fair_background && self.has_ready_live_work() {
            return Some("live-edit-yield".into());
        }
        None
    }

    /// The file's step up to its worker step, under `catch_unwind`.
    fn begin<P: FileProcessor>(&mut self, proc: &mut P, abs_path: &str, event: FileEvent, force: bool, disk_critical: bool) -> Begun<P> {
        let control = self.control.clone();
        catch_unwind(AssertUnwindSafe(|| proc.begin(abs_path, event, force, disk_critical, &control)))
            .unwrap_or_else(|panic| Begun::Done(FileOutcome::Failed(panic_message(panic.as_ref()))))
    }

    /// The rest of the file's step once its worker step is back, under
    /// `catch_unwind`.
    fn finish<P: FileProcessor>(&mut self, proc: &mut P, then: Then<P>) -> FileOutcome<P::Meta> {
        let control = self.control.clone();
        catch_unwind(AssertUnwindSafe(|| then(proc, &control)))
            .unwrap_or_else(|panic| FileOutcome::Failed(panic_message(panic.as_ref())))
    }

    /// The `catch` of `processOne`: a failure while the batch is aborted is
    /// deferred with the cancellation reason, any other is logged and
    /// retried.
    fn caught<M>(&mut self, abs_path: &str, outcome: FileOutcome<M>) -> FileOutcome<M> {
        let aborted = self.observe_abort();
        match outcome {
            FileOutcome::Failed(message) => match aborted {
                Some(reason) => FileOutcome::Defer { reason: reason.requeue_reason(), stop: false, backend_unavailable: false },
                None => {
                    self.log(format!("Failed to process {abs_path}: {message}"));
                    FileOutcome::Failed(message)
                }
            },
            other => other,
        }
    }

    /// The `catch` block of `processBatch`; returns the backoff override.
    fn batch_failed(
        &mut self,
        err: WriteError,
        batch: &IndexMap<String, FileEvent>,
        batch_work: &HashMap<String, PendingWork>,
    ) -> u64 {
        match err {
            WriteError::DiskPressure => {
                for (abs_path, event) in batch {
                    if self.terminal_failures.contains(abs_path) || self.pending.contains_key(abs_path) {
                        continue;
                    }
                    self.enqueue_work(abs_path, *event, batch_work[abs_path].clone(), false);
                }
                self.log("Disk pressure — requeued batch, will retry in 60s".into());
                60_000
            }
            WriteError::Corruption(msg) => {
                self.log(format!("DATA CORRUPTION: {msg}"));
                for (abs_path, event) in batch {
                    if self.terminal_failures.contains(abs_path) || self.pending.contains_key(abs_path) {
                        continue;
                    }
                    self.enqueue_work(abs_path, *event, batch_work[abs_path].clone(), false);
                }
                30 * 60 * 1000
            }
            WriteError::Other(msg) => {
                self.log(format!("Batch processing failed: {msg}"));
                let mut dropped = Vec::new();
                for (abs_path, event) in batch {
                    if self.terminal_failures.contains(abs_path) || self.pending.contains_key(abs_path) {
                        continue;
                    }
                    let (retry, failures, backoff) =
                        compute_path_retry(self.retry_count.get(abs_path).copied().unwrap_or(0), MAX_RETRIES, DEBOUNCE_MS);
                    if !retry {
                        self.retry_count.remove(abs_path);
                        self.retry_at.remove(abs_path);
                        self.terminal_failures.insert(abs_path.clone());
                        self.notices.push(Notice::TerminalFailure(abs_path.clone()));
                        dropped.push(basename(abs_path).to_string());
                        continue;
                    }
                    self.retry_count.insert(abs_path.clone(), failures);
                    self.retry_at.insert(abs_path.clone(), self.now() + backoff);
                    self.enqueue_work(abs_path, *event, batch_work[abs_path].clone(), false);
                }
                if !dropped.is_empty() {
                    self.log(format!(
                        "Dropped {} file(s) after {MAX_RETRIES} retries: {}",
                        dropped.len(),
                        dropped.join(", ")
                    ));
                }
                0
            }
        }
    }
}

pub(crate) fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        format!("panic: {s}")
    } else if let Some(s) = panic.downcast_ref::<String>() {
        format!("panic: {s}")
    } else {
        "panic".into()
    }
}

/// The per-batch accumulators of `processBatch`.
struct BatchRun<M> {
    start: u64,
    settled: usize,
    reindexed: usize,
    committed_reindexed: usize,
    requeued: usize,
    requeue_reasons: IndexMap<String, usize>,
    last_commit_at: u64,
    deletes: Vec<String>,
    meta_deletes: Vec<String>,
    meta_updates: IndexMap<String, M>,
    completed: IndexSet<String>,
    retry_failures: HashSet<String>,
    file_deferrals: HashMap<String, String>,
    actions: IndexMap<String, (&'static str, Option<String>)>,
    summary: String,
}

impl<M> BatchRun<M> {
    fn new(start: u64) -> Self {
        BatchRun {
            start,
            settled: 0,
            reindexed: 0,
            committed_reindexed: 0,
            requeued: 0,
            requeue_reasons: IndexMap::new(),
            last_commit_at: start,
            deletes: Vec::new(),
            meta_deletes: Vec::new(),
            meta_updates: IndexMap::new(),
            completed: IndexSet::new(),
            retry_failures: HashSet::new(),
            file_deferrals: HashMap::new(),
            actions: IndexMap::new(),
            summary: String::new(),
        }
    }

    fn act(&mut self, path: &str, action: &'static str) {
        self.actions.insert(path.to_string(), (action, None));
    }

    fn count_requeue(&mut self, reason: &str) {
        self.requeued += 1;
        *self.requeue_reasons.entry(reason.to_string()).or_insert(0) += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    struct Stub {
        meta: RefCell<HashMap<String, ()>>,
        processed: Cell<usize>,
    }

    impl FileProcessor for Stub {
        type Meta = ();
        fn meta_has(&self, path: &str) -> bool {
            self.meta.borrow().contains_key(path)
        }
        fn process_one(&mut self, _: &str, event: FileEvent, _: bool, _: bool) -> FileOutcome<()> {
            self.processed.set(self.processed.get() + 1);
            if event == FileEvent::Unlink {
                FileOutcome::PureDelete
            } else {
                FileOutcome::Updated { meta: (), replace: true, reindexed: true }
            }
        }
        fn recheck(&mut self, _: &str) -> Recheck {
            Recheck::Gone
        }
        fn write(&mut self, _: &[String], meta: &[(String, (), bool)], gone: &[String]) -> Result<(), WriteError> {
            for (p, _, _) in meta {
                self.meta.borrow_mut().insert(p.clone(), ());
            }
            for p in gone {
                self.meta.borrow_mut().remove(p);
            }
            Ok(())
        }
    }

    fn setup() -> (Rc<Cell<u64>>, Queue, Stub) {
        let dir = std::env::temp_dir().join(format!("gmaxd-queue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clock = Rc::new(Cell::new(1_000_000u64));
        let c = clock.clone();
        let policy = Rc::new(ProjectFilePolicy::new(&dir.to_string_lossy()));
        let mut q = Queue::new(policy, Rc::new(move || c.get()), 1);
        q.set_route_check(Box::new(|| None));
        (clock, q, Stub { meta: RefCell::new(HashMap::new()), processed: Cell::new(0) })
    }

    #[test]
    fn retry_backoff_doubles_to_a_cap() {
        assert_eq!(compute_path_retry(0, 10, 2_000), (true, 1, 4_000));
        assert_eq!(compute_path_retry(4, 10, 2_000).2, 30_000);
        assert_eq!(compute_path_retry(4, 5, 2_000), (false, 5, 30_000));
    }

    #[test]
    fn a_burst_of_saves_waits_for_quiet_then_for_the_maximum() {
        let (clock, mut q, _) = setup();
        let file = format!("{}/a.ts", q.policy.project_root);
        let none = |_: &str| false;
        assert_eq!(q.handle_file_event(FileEvent::Change, &file, EventOptions::default(), &none), HandleResult::Queued);
        assert_eq!(q.due(), Some(1_002_000));
        for _ in 0..16 {
            clock.set(clock.get() + 600);
            q.handle_file_event(FileEvent::Change, &file, EventOptions::default(), &none);
        }
        // Saves every 600 ms never leave 2 s of quiet; the 10 s maximum wins.
        assert_eq!(q.due(), Some(1_010_000));
    }

    #[test]
    fn ready_live_edits_continue_without_resetting_quiet_for_new_saves() {
        let (clock, mut q, mut stub) = setup();
        let root = q.policy.project_root.clone();
        for i in 0..=MAX_BATCH_SIZE {
            q.handle_file_event(FileEvent::Change, &format!("{root}/f{i}.ts"), EventOptions::default(), &|_| false);
        }
        let due = q.due().unwrap();
        clock.set(due);
        let newest = format!("{root}/new.ts");
        let mut delivered = false;
        let first = q.fire(&mut stub, &mut |q, _| {
            if !delivered {
                q.handle_file_event(FileEvent::Change, &newest, EventOptions::default(), &|_| false);
                delivered = true;
            }
        }).unwrap();
        assert_eq!(first.settled, MAX_BATCH_SIZE);
        assert_eq!(q.due(), Some(due));

        let second = q.fire(&mut stub, &mut |_, _| {}).unwrap();
        assert_eq!(second.files, [(format!("{root}/f{MAX_BATCH_SIZE}.ts"), FileEvent::Change)]);
        assert_eq!(q.due(), Some(due + SAVE_QUIET_MS));
    }

    #[test]
    fn the_processing_line_is_drained_before_the_first_file() {
        let (clock, mut q, mut stub) = setup();
        let file = format!("{}/a.ts", q.policy.project_root);
        q.handle_file_event(FileEvent::Change, &file, EventOptions { force_reprocess: true, ..Default::default() }, &|_| false);
        q.notices.clear();
        clock.set(q.due().unwrap());
        let mut drained: Vec<(usize, Vec<Notice>)> = Vec::new();
        q.fire(&mut stub, &mut |q, p| drained.push((p.processed.get(), std::mem::take(&mut q.notices)))).unwrap();
        let tag = format!("[watch:{}]", basename(&q.policy.project_root));
        assert_eq!(drained[0], (0, vec![Notice::Log(format!("{tag} Processing 1 changed files: a.ts"))]), "{drained:?}");
    }

    #[test]
    fn a_progress_line_counts_the_batch_before_its_commit_and_precedes_the_reindexed_line() {
        let (clock, mut q, mut stub) = setup();
        let root = q.policy.project_root.clone();
        let catchup = EventOptions { work_kind: Some(WorkKind::Catchup), force_reprocess: true, ..Default::default() };
        for i in 0..25 {
            q.handle_file_event(FileEvent::Change, &format!("{root}/c{i:02}.ts"), catchup, &|_| false);
        }
        q.notices.clear();
        clock.set(q.due().unwrap());
        let mut seen = Vec::new();
        q.fire(&mut stub, &mut |q, _| seen.extend(std::mem::take(&mut q.notices))).unwrap();
        seen.extend(std::mem::take(&mut q.notices));
        let tag = format!("[watch:{}]", basename(&root));
        let lines: Vec<String> = seen
            .into_iter()
            .filter_map(|n| match n {
                Notice::Log(l) if l.contains("Progress:") => Some(l),
                Notice::Reindex(n, _) => Some(format!("reindexed {n}")),
                _ => None,
            })
            .collect();
        // Node's 25-file batch: 10/25, then 15/15 (settled equals the batch
        // once 10 left it), then 20/15; at 25 the batch holds 5, so no line.
        assert_eq!(
            lines,
            [
                format!("{tag} Progress: 10/25 (0 reindexed)"),
                "reindexed 10".to_string(),
                format!("{tag} Progress: 15/15 (5 reindexed)"),
                format!("{tag} Progress: 20/15 (0 reindexed)"),
                "reindexed 10".to_string(),
                "reindexed 5".to_string(),
            ]
        );
    }

    #[test]
    fn background_yields_one_file_after_three_live_batches() {
        let (clock, mut q, mut stub) = setup();
        let root = q.policy.project_root.clone();
        let none = |_: &str| false;
        let catchup = EventOptions { work_kind: Some(WorkKind::Catchup), force_reprocess: true, ..Default::default() };
        for i in 0..3 {
            q.handle_file_event(FileEvent::Change, &format!("{root}/c{i}.ts"), catchup, &none);
        }
        let mut kinds = Vec::new();
        for i in 0..4 {
            q.handle_file_event(FileEvent::Change, &format!("{root}/l{i}.ts"), EventOptions { force_reprocess: true, ..Default::default() }, &none);
            clock.set(q.due().unwrap());
            let mut drain = |_: &mut Queue, _: &Stub| {};
            let r = q.fire(&mut stub, &mut drain).unwrap();
            kinds.push((r.kind, r.files.len()));
            if r.kind == WorkKind::Catchup {
                clock.set(q.due().unwrap());
                let r = q.fire(&mut stub, &mut drain).unwrap();
                kinds.push((r.kind, r.files.len()));
            }
        }
        assert_eq!(kinds[0], (WorkKind::Live, 1), "live first, though catch-up was queued first: {kinds:?}");
        assert!(kinds.contains(&(WorkKind::Catchup, 1)), "after 3 live batches 1 catch-up file runs: {kinds:?}");
    }
    /// A step that runs `chunks` chunks per file, each `chunk_ms` long on the
    /// queue's clock, checking the batch's abort before each; `on_start` runs
    /// as a file starts (a pause from another thread), `panic_on` panics.
    struct Timed {
        clock: Arc<std::sync::atomic::AtomicU64>,
        chunk_ms: u64,
        chunks: u32,
        on_start: Box<dyn FnMut(&str, &BatchControl)>,
        panic_on: Option<&'static str>,
    }

    impl FileProcessor for Timed {
        type Meta = ();
        fn meta_has(&self, _: &str) -> bool {
            false
        }
        fn process_one(&mut self, _: &str, _: FileEvent, _: bool, _: bool) -> FileOutcome<()> {
            unreachable!("the queue calls process_one_controlled")
        }
        fn process_one_controlled(&mut self, path: &str, _: FileEvent, _: bool, _: bool, control: &BatchControl) -> FileOutcome<()> {
            (self.on_start)(path, control);
            if self.panic_on == Some(basename(path)) {
                panic!("injected panic in {}", basename(path));
            }
            for _ in 0..self.chunks {
                if control.aborted().is_some() {
                    return FileOutcome::Failed("aborted".into());
                }
                self.clock.fetch_add(self.chunk_ms, std::sync::atomic::Ordering::SeqCst);
            }
            FileOutcome::Updated { meta: (), replace: true, reindexed: true }
        }
        fn recheck(&mut self, _: &str) -> Recheck {
            Recheck::Gone
        }
        fn write(&mut self, _: &[String], _: &[(String, (), bool)], _: &[String]) -> Result<(), WriteError> {
            Ok(())
        }
    }

    fn timed(chunk_ms: u64, chunks: u32) -> (Queue, Timed) {
        use std::sync::atomic::{AtomicU64, Ordering};
        let dir = std::env::temp_dir().join(format!("gmaxd-queue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let c = clock.clone();
        let policy = Rc::new(ProjectFilePolicy::new(&dir.to_string_lossy()));
        let mut q = Queue::with_clock(policy, Arc::new(move || c.load(Ordering::SeqCst)), 1);
        q.set_route_check(Box::new(|| None));
        (q, Timed { clock, chunk_ms, chunks, on_start: Box::new(|_, _| {}), panic_on: None })
    }

    fn queue_files(q: &mut Queue, names: &[&str]) {
        let root = q.policy.project_root.clone();
        let forced = EventOptions { force_reprocess: true, ..Default::default() };
        for name in names {
            assert_eq!(q.handle_file_event(FileEvent::Change, &format!("{root}/{name}"), forced, &|_| false), HandleResult::Queued);
        }
    }

    fn run_due(q: &mut Queue, p: &mut Timed) -> BatchReport {
        p.clock.store(q.due().expect("a batch is due"), std::sync::atomic::Ordering::SeqCst);
        q.fire(p, &mut |_, _| {}).expect("a batch ran")
    }

    fn actions(r: &BatchReport) -> Vec<(&str, &str, Option<&str>)> {
        r.results.iter().map(|f| (basename(&f.path), f.action, f.reason.as_deref())).collect()
    }

    fn logged(q: &Queue, text: &str) -> bool {
        q.notices.iter().any(|n| matches!(n, Notice::Log(l) if l.contains(text)))
    }

    #[test]
    fn the_watchdog_rearms_each_time_a_file_settles() {
        let (mut q, mut p) = timed(0, 3);
        p.chunk_ms = q.batch_timeout_ms() / 3 - 1;
        queue_files(&mut q, &["a.ts", "b.ts", "c.ts"]);
        let r = run_due(&mut q, &mut p);
        // 3 files of 3 ms under a timeout each: no file goes a timeout without settling.
        assert_eq!(actions(&r), [("a.ts", "index", None), ("b.ts", "index", None), ("c.ts", "index", None)]);
    }

    #[test]
    fn the_watchdog_aborts_a_file_that_makes_no_progress() {
        let (mut q, mut p) = timed(0, 3);
        let timeout = q.batch_timeout_ms();
        p.chunk_ms = timeout / 2;
        queue_files(&mut q, &["a.ts", "b.ts", "c.ts"]);
        let r = run_due(&mut q, &mut p);
        let expired = Some("watchdog-expired");
        assert_eq!(actions(&r), [("a.ts", "requeue", expired), ("b.ts", "requeue", expired), ("c.ts", "requeue", expired)]);
        assert!(logged(&q, &format!("Batch made no progress for {timeout}ms, aborting")));
        // A cancellation is not the file's fault: no retry counted, all 3 queued again.
        assert_eq!(q.progress().pending_files, 3);
        assert!(q.retry_count.is_empty());
        p.chunk_ms = 1;
        let r = run_due(&mut q, &mut p);
        assert_eq!(r.reindexed, 3, "the next batch starts with a fresh watchdog");
    }

    #[test]
    fn a_maintenance_pause_lets_the_file_in_flight_finish_within_its_grace() {
        let (mut q, mut p) = timed(1_000, 3);
        p.on_start = Box::new(|path, control| {
            if path.ends_with("/a.ts") {
                control.pause(5_000);
            }
        });
        queue_files(&mut q, &["a.ts", "b.ts", "c.ts"]);
        let r = run_due(&mut q, &mut p);
        let paused = Some("maintenance-pause");
        assert_eq!(actions(&r), [("a.ts", "index", None), ("b.ts", "requeue", paused), ("c.ts", "requeue", paused)]);
        assert_eq!(q.due(), None, "paused: no batch scheduled");
        q.resume();
        assert!(q.due().is_some());
    }

    #[test]
    fn an_expired_grace_aborts_and_its_reason_wins_over_the_pause() {
        let (mut q, mut p) = timed(1_000, 3);
        p.on_start = Box::new(|path, control| {
            if path.ends_with("/a.ts") {
                control.pause(2_000);
            }
        });
        queue_files(&mut q, &["a.ts", "b.ts", "c.ts"]);
        let r = run_due(&mut q, &mut p);
        let expired = Some("maintenance-grace-expired");
        assert_eq!(actions(&r), [("a.ts", "requeue", expired), ("b.ts", "requeue", expired), ("c.ts", "requeue", expired)]);
        assert!(logged(&q, "Maintenance grace expired after 2000ms; cancelling watcher work"));
    }

    #[test]
    fn an_explicit_pause_during_a_batch_cancels_it() {
        let (mut q, mut p) = timed(1_000, 3);
        p.on_start = Box::new(|path, control| {
            if path.ends_with("/a.ts") {
                control.pause(0);
            }
        });
        queue_files(&mut q, &["a.ts", "b.ts"]);
        let r = run_due(&mut q, &mut p);
        assert_eq!(actions(&r), [("a.ts", "requeue", Some("cancelled")), ("b.ts", "requeue", Some("cancelled"))]);
    }

    #[test]
    fn a_remote_route_keeps_events_queued_and_starts_no_batch() {
        let (mut q, mut p) = timed(1, 1);
        let refused = Rc::new(Cell::new(true));
        let r = refused.clone();
        q.set_route_check(Box::new(move || r.get().then(|| "remote".to_string())));
        queue_files(&mut q, &["a.ts"]);
        assert_eq!(q.due(), None);
        assert_eq!(q.progress().pending_files, 1);
        assert!(q.fire(&mut p, &mut |_, _| {}).is_none(), "a timer that fires anyway starts nothing");
        refused.set(false);
        queue_files(&mut q, &["b.ts"]);
        let r = run_due(&mut q, &mut p);
        assert_eq!(actions(&r), [("a.ts", "index", None), ("b.ts", "index", None)]);
    }

    #[test]
    fn a_panic_fails_only_its_own_file() {
        let (mut q, mut p) = timed(1, 1);
        p.panic_on = Some("b.ts");
        queue_files(&mut q, &["a.ts", "b.ts", "c.ts"]);
        let r = run_due(&mut q, &mut p);
        assert_eq!(actions(&r), [("a.ts", "index", None), ("b.ts", "requeue", Some("file-retry")), ("c.ts", "index", None)]);
        assert!(logged(&q, "Failed to process") && logged(&q, "panic: injected panic in b.ts"));
        p.panic_on = None;
        let r = run_due(&mut q, &mut p);
        assert_eq!(actions(&r), [("b.ts", "index", None)], "retried after its backoff");
    }
    /// Worker steps that each hold their place 40 ms on a thread of their
    /// own, counting how many run at once; `panic_on` panics in its step.
    struct Fanned {
        running: Arc<std::sync::atomic::AtomicUsize>,
        peak: Arc<std::sync::atomic::AtomicUsize>,
        panic_on: Option<&'static str>,
    }

    impl FileProcessor for Fanned {
        type Meta = ();
        fn meta_has(&self, _: &str) -> bool {
            false
        }
        fn process_one(&mut self, _: &str, _: FileEvent, _: bool, _: bool) -> FileOutcome<()> {
            unreachable!("the queue calls begin")
        }
        fn begin(&mut self, path: &str, _: FileEvent, _: bool, _: bool, _: &BatchControl) -> Begun<Self> {
            use std::sync::atomic::Ordering::SeqCst;
            let (running, peak, panics) = (self.running.clone(), self.peak.clone(), self.panic_on == Some(basename(path)));
            Begun::Work(Box::new(move |_: &BatchControl, _| {
                let now = running.fetch_add(1, SeqCst) + 1;
                peak.fetch_max(now, SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(40));
                running.fetch_sub(1, SeqCst);
                if panics {
                    panic!("injected panic in a worker step");
                }
                Box::new(|_: &mut Fanned, _: &BatchControl| FileOutcome::Updated { meta: (), replace: true, reindexed: true })
            }))
        }
        fn recheck(&mut self, _: &str) -> Recheck {
            Recheck::Gone
        }
        fn write(&mut self, _: &[String], _: &[(String, (), bool)], _: &[String]) -> Result<(), WriteError> {
            Ok(())
        }
    }

    /// `files` queued as `kind` on a queue of `concurrency` with a
    /// background allowance of `allowance`, run as 1 batch: its report and
    /// the most worker steps that ran at once.
    fn fanned(concurrency: usize, allowance: usize, kind: WorkKind, files: usize, panic_on: Option<&'static str>) -> (BatchReport, usize) {
        let dir = std::env::temp_dir().join(format!("gmaxd-queue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clock = Rc::new(Cell::new(1_000_000u64));
        let c = clock.clone();
        let mut q = Queue::new(Rc::new(ProjectFilePolicy::new(&dir.to_string_lossy())), Rc::new(move || c.get()), concurrency);
        q.set_route_check(Box::new(|| None));
        q.set_background_allowance(allowance);
        let options = EventOptions { work_kind: Some(kind), force_reprocess: true, ..Default::default() };
        for i in 0..files {
            q.handle_file_event(FileEvent::Change, &format!("{}/f{i:02}.ts", q.policy.project_root), options, &|_| false);
        }
        clock.set(q.due().unwrap());
        let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut p = Fanned { running: Arc::default(), peak: peak.clone(), panic_on };
        let report = q.fire(&mut p, &mut |_, _| {}).unwrap();
        (report, peak.load(std::sync::atomic::Ordering::SeqCst))
    }

    #[test]
    fn a_batch_runs_node_s_files_at_once() {
        // Live: `concurrency`, capped at 1 file per 4 in the batch.
        let (r, peak) = fanned(3, 1, WorkKind::Live, 9, None);
        assert_eq!((r.concurrency, peak, r.settled, r.reindexed), (3, 3, 9, 9));
        assert!(r.results.iter().all(|f| f.action == "index"), "{:?}", r.results);
        let (r, peak) = fanned(3, 1, WorkKind::Live, 4, None);
        assert_eq!((r.concurrency, peak), (1, 1));
        // Background: also capped at the pool's allowance.
        let (r, peak) = fanned(3, 2, WorkKind::Catchup, 9, None);
        assert_eq!((r.concurrency, peak, r.settled), (2, 2, 9));
    }

    #[test]
    fn a_panic_in_a_worker_step_on_its_own_thread_fails_only_its_file() {
        let (r, _) = fanned(3, 1, WorkKind::Live, 9, Some("f04.ts"));
        let failed: Vec<_> = r.results.iter().filter(|f| f.action != "index").map(|f| (basename(&f.path), f.reason.as_deref())).collect();
        assert_eq!(failed, [("f04.ts", Some("file-retry"))]);
        assert_eq!(r.settled, 9);
    }
}
