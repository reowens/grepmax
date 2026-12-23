//! A batch's pause and abort state, shared between the queue, the step that
//! computes a file and any thread that pauses the watcher. Ported from
//! `ProjectBatchProcessor` in `batch-processor.ts`: `pauseReason`, the batch's
//! `AbortController` with its 2 reasons (`WATCHDOG_EXPIRED`,
//! `MAINTENANCE_GRACE_EXPIRED`), the watchdog that re-arms each time a file
//! settles and the maintenance grace timer. Node's timers fire on their own;
//! here a deadline that has passed latches its reason the first time anyone
//! asks [`BatchControl::aborted`], which the queue does between files and a
//! long step does between chunks.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Why a batch was aborted: `cancellationReason()`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AbortReason {
    /// `pause(0)` or `close()` during a batch: the abort carries no reason.
    Cancelled,
    GraceExpired,
    WatchdogExpired,
}

impl AbortReason {
    pub fn requeue_reason(self) -> &'static str {
        match self {
            AbortReason::Cancelled => "cancelled",
            AbortReason::GraceExpired => "maintenance-grace-expired",
            AbortReason::WatchdogExpired => "watchdog-expired",
        }
    }

    fn code(self) -> u8 {
        match self {
            AbortReason::Cancelled => 1,
            AbortReason::GraceExpired => 2,
            AbortReason::WatchdogExpired => 3,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(AbortReason::Cancelled),
            2 => Some(AbortReason::GraceExpired),
            3 => Some(AbortReason::WatchdogExpired),
            _ => None,
        }
    }
}

/// `pauseReason`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PauseReason {
    /// `pause(graceMs > 0)`: routine maintenance.
    Maintenance,
    /// `pause(0)`: an explicit pause.
    Watcher,
}

impl PauseReason {
    pub fn name(self) -> &'static str {
        match self {
            PauseReason::Maintenance => "maintenance-pause",
            PauseReason::Watcher => "watcher-paused",
        }
    }
}

pub fn system_clock() -> Clock {
    Arc::new(super::recovery::now_ms)
}

/// The batch watchdog, as the constructor computes `batchTimeoutMs`: no file
/// settling for 1.5 times the worker task timeout, at least 2 minutes, and
/// never before the hard deadline for 1 file plus a minute. gmaxd embeds on
/// the ONNX CPU path only, so the CPU hard deadline applies.
pub fn batch_timeout_ms() -> u64 {
    let env = |name: &str| std::env::var(name).ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|&n| n > 0);
    let task_timeout = env("GMAX_WORKER_TASK_TIMEOUT_MS").unwrap_or(120_000);
    let hard_deadline = env("GMAX_WORKER_HARD_DEADLINE_MS").unwrap_or(1_800_000);
    (task_timeout * 3).div_ceil(2).max(120_000).max(hard_deadline + 60_000)
}

/// `readBackgroundEmbeddingConfig` as `schedulePendingBatch` uses it: `None`
/// when batches may run here (no `config.json`, no `backgroundEmbedding`, or
/// mode `local`), else why not. Node runs a remote route on a worker; gmaxd
/// has none, so every remote route is refused, and so is any configuration
/// Node's reader throws on.
pub fn background_embedding_refusal(global_root: &Path) -> Option<String> {
    let raw = match std::fs::read_to_string(global_root.join("config.json")) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(format!("config.json: {e}")),
    };
    let parsed: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => return Some(format!("config.json: {e}")),
    };
    let serde_json::Value::Object(config) = parsed else { return Some("Invalid embedding configuration".into()) };
    let Some(route) = config.get("backgroundEmbedding") else { return None };
    match route.get("mode").and_then(|m| m.as_str()) {
        Some("local") if route.is_object() => None,
        Some("remote") if route.is_object() => Some("remote background embedding is not built in gmaxd".into()),
        _ => Some("Invalid backgroundEmbedding configuration".into()),
    }
}

pub struct BatchControl {
    clock: Clock,
    /// 0 none, 1 maintenance, 2 watcher.
    pause: AtomicU8,
    /// 0 none, else [`AbortReason::code`]; the first reason stays.
    abort: AtomicU8,
    /// Due times, 0 when not armed.
    watchdog_at: AtomicU64,
    grace_at: AtomicU64,
    grace_ms: AtomicU64,
    active: AtomicBool,
    /// The daemon closed the queue from another thread.
    closed: AtomicBool,
}

impl BatchControl {
    pub fn new(clock: Clock) -> Arc<Self> {
        Arc::new(BatchControl {
            clock,
            pause: AtomicU8::new(0),
            abort: AtomicU8::new(0),
            watchdog_at: AtomicU64::new(0),
            grace_at: AtomicU64::new(0),
            grace_ms: AtomicU64::new(0),
            active: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        })
    }

    pub fn now(&self) -> u64 {
        (self.clock)()
    }

    pub fn pause_reason(&self) -> Option<PauseReason> {
        match self.pause.load(Ordering::SeqCst) {
            1 => Some(PauseReason::Maintenance),
            2 => Some(PauseReason::Watcher),
            _ => None,
        }
    }

    /// `pause(graceMs)`: stop starting batches. During a batch an explicit
    /// pause aborts it now; a maintenance pause lets the file in flight run
    /// until the grace has passed.
    pub fn pause(&self, grace_ms: u64) {
        self.pause.store(if grace_ms > 0 { 1 } else { 2 }, Ordering::SeqCst);
        if !self.active.load(Ordering::SeqCst) {
            return;
        }
        if grace_ms == 0 {
            self.abort_with(AbortReason::Cancelled);
        } else {
            self.grace_ms.store(grace_ms, Ordering::SeqCst);
            self.grace_at.store(self.now() + grace_ms, Ordering::SeqCst);
        }
    }

    /// `close()` from the daemon's side: no batch starts after it and a
    /// running one is cancelled now, its unfinished files requeued, as
    /// `currentBatchAc?.abort()` does. A batch that begins as this runs sees
    /// the close in [`BatchControl::begin_batch`].
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if self.active.load(Ordering::SeqCst) {
            self.abort_with(AbortReason::Cancelled);
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Clears the pause; whether there was one.
    pub(super) fn clear_pause(&self) -> bool {
        self.pause.swap(0, Ordering::SeqCst) != 0
    }

    pub fn abort_with(&self, reason: AbortReason) {
        let _ = self.abort.compare_exchange(0, reason.code(), Ordering::SeqCst, Ordering::SeqCst);
    }

    /// The batch's abort reason, if it has one. A watchdog or grace deadline
    /// that has passed is latched here; if both have, the earlier one.
    pub fn aborted(&self) -> Option<AbortReason> {
        if let Some(reason) = AbortReason::from_code(self.abort.load(Ordering::SeqCst)) {
            return Some(reason);
        }
        let now = self.now();
        let due = |at: &AtomicU64| Some(at.load(Ordering::SeqCst)).filter(|&t| t > 0 && now >= t);
        let expired = match (due(&self.grace_at), due(&self.watchdog_at)) {
            (Some(g), Some(w)) if w < g => Some(AbortReason::WatchdogExpired),
            (Some(_), _) => Some(AbortReason::GraceExpired),
            (None, Some(_)) => Some(AbortReason::WatchdogExpired),
            (None, None) => None,
        };
        self.abort_with(expired?);
        AbortReason::from_code(self.abort.load(Ordering::SeqCst))
    }

    pub fn grace_ms(&self) -> u64 {
        self.grace_ms.load(Ordering::SeqCst)
    }

    /// A new batch: a fresh abort state and the watchdog armed.
    pub(super) fn begin_batch(&self, timeout_ms: u64) {
        self.abort.store(0, Ordering::SeqCst);
        self.grace_at.store(0, Ordering::SeqCst);
        self.arm_watchdog(timeout_ms);
        self.active.store(true, Ordering::SeqCst);
        if self.closed.load(Ordering::SeqCst) {
            self.abort_with(AbortReason::Cancelled);
        }
    }

    /// `armBatchTimeout`: a file settled.
    pub(super) fn arm_watchdog(&self, timeout_ms: u64) {
        self.watchdog_at.store(self.now() + timeout_ms, Ordering::SeqCst);
    }

    /// The batch's `finally`: both timers cleared.
    pub(super) fn end_batch(&self) {
        self.active.store(false, Ordering::SeqCst);
        self.watchdog_at.store(0, Ordering::SeqCst);
        self.grace_at.store(0, Ordering::SeqCst);
    }

    pub fn batch_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_watchdog_includes_the_cpu_hard_deadline() {
        if std::env::var("GMAX_WORKER_TASK_TIMEOUT_MS").is_err() && std::env::var("GMAX_WORKER_HARD_DEADLINE_MS").is_err() {
            assert_eq!(batch_timeout_ms(), 1_860_000);
        }
    }

    #[test]
    fn only_a_local_route_or_none_lets_batches_run() {
        let dir = std::env::temp_dir().join(format!("gmaxd-route-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("config.json"));
        assert_eq!(background_embedding_refusal(&dir), None, "no config.json");
        let cases = [
            (r#"{"embedMode":"cpu"}"#, false),
            (r#"{"backgroundEmbedding":{"mode":"local"}}"#, false),
            (r#"{"backgroundEmbedding":{"mode":"remote","worker":"builder-1"}}"#, true),
            (r#"{"backgroundEmbedding":null}"#, true),
            (r#"{"backgroundEmbedding":{"mode":"other"}}"#, true),
            (r#"[]"#, true),
            (r#"{not json"#, true),
        ];
        for (body, refused) in cases {
            std::fs::write(dir.join("config.json"), body).unwrap();
            assert_eq!(background_embedding_refusal(&dir).is_some(), refused, "{body}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_earlier_deadline_latches_and_stays() {
        let now = Arc::new(AtomicU64::new(1_000));
        let n = now.clone();
        let c = BatchControl::new(Arc::new(move || n.load(Ordering::SeqCst)));
        c.begin_batch(500);
        c.pause(300);
        assert_eq!(c.aborted(), None);
        now.store(1_600, Ordering::SeqCst);
        assert_eq!(c.aborted(), Some(AbortReason::GraceExpired), "grace due at 1300, watchdog at 1500");
        c.abort_with(AbortReason::Cancelled);
        assert_eq!(c.aborted(), Some(AbortReason::GraceExpired));
        c.end_batch();
        c.begin_batch(500);
        assert_eq!(c.aborted(), None, "a new batch starts clean");
    }

    #[test]
    fn a_close_cancels_the_running_batch_and_any_that_begins_after() {
        let c = BatchControl::new(system_clock());
        c.close();
        assert_eq!(c.aborted(), None, "no batch was running");
        c.begin_batch(500);
        assert_eq!(c.aborted(), Some(AbortReason::Cancelled));
        let running = BatchControl::new(system_clock());
        running.begin_batch(500);
        running.close();
        assert_eq!(running.aborted(), Some(AbortReason::Cancelled));
        assert!(running.is_closed());
    }
}
