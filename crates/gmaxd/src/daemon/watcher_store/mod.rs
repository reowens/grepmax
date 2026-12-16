//! The watcher store (`src/lib/utils/watcher-store.ts`): `<home>/cache/
//! watchers.lmdb`, 1 entry per watched project keyed by its root, and the
//! daemon's own entry under `__daemon__`. Values are what lmdb-js 3.5.12
//! writes with `compression: true`: msgpackr records, the fields in the order
//! each of Node's call sites spreads them, so Node's CLI (`gmax status`,
//! `gmax watch status`, `gmax index`, the MCP doctor) and a later Node
//! daemon read what `gmaxd` wrote, and `gmaxd` reads what Node wrote.
//!
//! - [`WatcherStore`]: `registerWatcher`, `heartbeat`, `unregisterWatcherByRoot`,
//!   `registerDaemon`, `unregisterDaemon` and `listWatchers`, and the daemon's
//!   `assertStandaloneWatchersStopped`.
//! - [`Recorder`]: the `WatcherManager` call sites that register a watcher
//!   (the processor's `onActivity`, `onBatchSettled`, `onTerminalFailure` and
//!   `onPathSuccess`, the registration after subscribing, and `catchupScan`'s
//!   after a complete or incomplete scan), as the observer of 1 watch.
//!
//! Differs from Node: lmdb-js queues each put and remove into its next batched
//! transaction; a [`Recorder`] writes the last registration of each step's
//! events in 1 transaction, the same entry Node's batch ends with. A value of
//! 1000 bytes or more is LZ4-compressed with lmdb-js's own LZ4, as Node
//! writes it. `registerWatcher`'s removal of a dead entry before its put is left out, as
//! the put replaces it. `isRootDegraded`'s coverage gaps are not tracked (nor
//! by `status`'s `degraded`), and there is no poll mode to register.

mod decode;
pub mod js;
pub mod standalone;

use crate::daemon::projects::health::ProjectHealth;
use crate::meta::codec::{self, JsValue};
use crate::meta::env::{Env, Txn};
use crate::walk::watch::cli::{StoreEvent, WatchObserver};
use crate::walk::watch::queue::Progress;
use crate::walk::watch::recovery::{ScanOutcome, WatcherRecoveryState};
use anyhow::{Result, bail};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// `DAEMON_KEY`.
pub const DAEMON_KEY: &str = "__daemon__";

/// `HEARTBEAT_STALE_MS`: an entry whose heartbeat is older is not alive.
const HEARTBEAT_STALE_MS: f64 = 5.0 * 60.0 * 1000.0;

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// `process.kill(pid, 0)` succeeds, or fails for a reason other than ESRCH.
fn pid_may_exist(pid: f64) -> bool {
    if !(pid.fract() == 0.0 && pid > 0.0 && pid <= i32::MAX as f64) {
        return true;
    }
    match crate::sys::process::kill(pid as i32, 0) {
        Ok(()) => true,
        Err(e) => !crate::sys::process::no_such_process(&e),
    }
}

/// `isProcessRunning(pid)`: `process.kill(pid, 0)` throws for any error.
fn process_running(pid: f64) -> bool {
    pid.fract() == 0.0 && pid > 0.0 && pid <= i32::MAX as f64 && crate::sys::process::kill(pid as i32, 0).is_ok()
}

/// 1 decoded entry: its key and its fields in stored order.
#[derive(Debug, Clone, PartialEq)]
pub struct WatcherInfo {
    pub key: String,
    pub fields: Vec<(String, JsValue)>,
    /// The whole value decoded; otherwise `fields` are its leading scalars.
    pub complete: bool,
    /// An entry that is not `complete` read whole, nested `indexState` and
    /// msgpackr's extension values included, when it reads.
    pub nested: Option<js::Js>,
    /// The line of what Node's `listWatchers` throws at this entry: msgpackr's
    /// error where the nested reader cannot read it, or the heartbeat check's.
    pub unread: Option<String>,
}

impl WatcherInfo {
    fn number(&self, name: &str) -> Option<f64> {
        self.fields.iter().find(|(k, _)| k == name).and_then(|(_, v)| match v {
            JsValue::Number(n) => Some(*n),
            _ => None,
        })
    }

    pub fn pid(&self) -> Option<f64> {
        self.number("pid")
    }

    pub fn status(&self) -> Option<&str> {
        self.fields.iter().find(|(k, _)| k == "status").and_then(|(_, v)| match v {
            JsValue::Str(s) => Some(s.as_str()),
            _ => None,
        })
    }

    /// The value as Node's read gives it: [`Self::nested`], else the
    /// fields read.
    pub fn value(&self) -> js::Js {
        match &self.nested {
            Some(v) => v.clone(),
            None => js::Js::Object(self.fields.iter().map(|(k, v)| (k.clone(), js::Js::from_scalar(v))).collect()),
        }
    }

    /// `isAlive(info)`: the process runs and its heartbeat, if any, is fresh.
    pub fn alive(&self) -> bool {
        self.check_alive().unwrap_or(true)
    }

    /// [`Self::alive`], or what the heartbeat's arithmetic throws.
    fn check_alive(&self) -> Result<bool, js::Thrown> {
        let Some(v) = &self.nested else {
            if !self.pid().is_some_and(process_running) {
                return Ok(false);
            }
            return Ok(!matches!(self.number("lastHeartbeat"), Some(t) if t != 0.0 && now_ms() - t > HEARTBEAT_STALE_MS));
        };
        if !v.get("pid").kill_pid().is_some_and(process_running) {
            return Ok(false);
        }
        let beat = v.get("lastHeartbeat");
        Ok(!(beat.truthy() && now_ms() - beat.to_number()? > HEARTBEAT_STALE_MS))
    }
}

/// The fields of 1 `registerWatcher` call, in the order its call site lists
/// them; `registerWatcher` sets `lastHeartbeat` again in place.
pub struct Registration<'a> {
    pub root: &'a str,
    pub status: &'static str,
    pub last_error: Option<String>,
    /// `onTerminalFailure` lists `lastError` before `lastHeartbeat`; every
    /// other site after it.
    pub error_first: bool,
    pub last_reindex: Option<f64>,
}

pub struct WatcherStore {
    env: Env,
    pid: f64,
}

impl WatcherStore {
    /// `getDb()`: `<home>/cache/watchers.lmdb`, its folder made first. Opened
    /// whatever the daemon's containment or disk state, as Node opens it.
    pub fn open(home: &Path) -> Result<Self> {
        crate::storage::ordinary(home.join("cache"))?;
        let dir = home.join("cache");
        std::fs::create_dir_all(&dir)?;
        Self::open_at(&dir.join("watchers.lmdb"), std::process::id() as f64)
    }

    /// The store at `path`, writing entries for `pid`.
    pub fn open_at(path: &Path, pid: f64) -> Result<Self> {
        Ok(WatcherStore { env: Env::open(path, false)?, pid })
    }

    /// A root's key and value. The key is `codec::meta_key`, escaped as
    /// Node's `lmdbKey` escapes a long root holding a character 0 to 4.
    fn encode(&self, key: &str, fields: &[(String, JsValue)]) -> Result<(Vec<u8>, Vec<u8>)> {
        let value = codec::compress(&codec::encode_record(fields), lmdb_js_sys::DICT)?;
        Ok((codec::meta_key(key)?, value))
    }

    /// Node's `write`: the put, then the removal of the key an older gmax
    /// wrote for the root (`codec::legacy_meta_key`).
    fn put_in(t: &Txn, root: &str, k: &[u8], v: &[u8]) -> Result<()> {
        t.put(k, v)?;
        if let Some(legacy) = codec::legacy_meta_key(root) {
            t.del(&legacy)?;
        }
        Ok(())
    }

    fn put(&self, key: &str, fields: &[(String, JsValue)]) -> Result<()> {
        let (k, v) = self.encode(key, fields)?;
        self.env.write(|t| Self::put_in(t, key, &k, &v))
    }

    /// Node's `remove`: the root's key and the key an older gmax wrote for it.
    fn remove(&self, key: &str) -> Result<()> {
        let k = codec::meta_key(key)?;
        let legacy = codec::legacy_meta_key(key);
        self.env.write(|t| {
            t.del(&k)?;
            if let Some(legacy) = &legacy {
                t.del(legacy)?;
            }
            Ok(())
        })
    }

    /// The fields `registerWatcher(info)` stores for this process.
    pub fn fields(&self, r: &Registration, now: f64) -> Vec<(String, JsValue)> {
        let mut f = vec![
            ("pid".to_string(), JsValue::Number(self.pid)),
            ("projectRoot".to_string(), JsValue::Str(r.root.to_string())),
            ("startTime".to_string(), JsValue::Number(now)),
            ("status".to_string(), JsValue::Str(r.status.to_string())),
        ];
        let error = r.last_error.clone().map(|e| ("lastError".to_string(), JsValue::Str(e)));
        if r.error_first {
            f.extend(error.clone());
        }
        f.push(("lastHeartbeat".to_string(), JsValue::Number(now)));
        if let Some(t) = r.last_reindex {
            f.push(("lastReindex".to_string(), JsValue::Number(t)));
        }
        if !r.error_first {
            f.extend(error);
        }
        f
    }

    /// `registerWatcher(info)`.
    pub fn register(&self, r: &Registration) -> Result<()> {
        self.put(r.root, &self.fields(r, now_ms()))
    }

    /// `unregisterWatcherByRoot(root)`: errors are swallowed, as Node's are.
    pub fn unregister_root(&self, root: &str) {
        let _ = self.remove(root);
    }

    /// `registerDaemon(pid)`.
    pub fn register_daemon(&self) -> Result<()> {
        let now = now_ms();
        let fields = vec![
            ("pid".to_string(), JsValue::Number(self.pid)),
            ("projectRoot".to_string(), JsValue::Str(DAEMON_KEY.to_string())),
            ("startTime".to_string(), JsValue::Number(now)),
            ("status".to_string(), JsValue::Str("watching".to_string())),
            ("lastHeartbeat".to_string(), JsValue::Number(now)),
        ];
        self.put(DAEMON_KEY, &fields)
    }

    /// `unregisterDaemon()`: errors are swallowed.
    pub fn unregister_daemon(&self) {
        let _ = self.remove(DAEMON_KEY);
    }

    /// `heartbeat(pid)`: every entry of this process gets `lastHeartbeat`
    /// set to now, in place (appended if it had none), in 1 transaction.
    pub fn heartbeat(&self) -> Result<()> {
        let now = now_ms();
        self.env.write(|t| {
            let mut puts = Vec::new();
            t.range(None, |k, v| {
                let Some(mut info) = decode::entry(k, v) else { return Ok(true) };
                if !decode::complete(v) || info.pid() != Some(self.pid) {
                    return Ok(true);
                }
                match info.fields.iter_mut().find(|(n, _)| n == "lastHeartbeat") {
                    Some((_, value)) => *value = JsValue::Number(now),
                    None => info.fields.push(("lastHeartbeat".to_string(), JsValue::Number(now))),
                }
                puts.push(info);
                Ok(true)
            })?;
            for info in puts {
                match self.encode(&info.key, &info.fields) {
                    Ok((k, v)) => Self::put_in(t, &info.key, &k, &v)?,
                    Err(e) => eprintln!("[daemon] watcher store heartbeat skipped {}: {e:#}", info.key),
                }
            }
            Ok(())
        })
    }

    /// Every entry but the daemon's, in key order; an entry whose value
    /// cannot be read at all is left out.
    fn entries(&self) -> Result<Vec<WatcherInfo>> {
        self.env.read(|t| {
            let mut out = Vec::new();
            t.range(None, |k, v| {
                if let Some(info) = decode::entry(k, v).filter(|i| i.key != DAEMON_KEY) {
                    out.push(info);
                }
                Ok(true)
            })?;
            Ok(out)
        })
    }

    /// `listWatchers({ includeStale })`: without `include_stale`, the dead
    /// entries are removed and left out.
    pub fn list(&self, include_stale: bool) -> Result<Vec<WatcherInfo>> {
        let all = self.entries()?;
        if include_stale {
            return Ok(all);
        }
        // A heartbeat check that throws ends Node's loop before its prune:
        // the entry keeps what it threw, for `watch status` to print.
        let mut all = all;
        if let Some(i) = all.iter().position(|w| w.unread.is_none() && w.check_alive().is_err()) {
            let thrown = all[i].check_alive().err().map(|t| t.line());
            all[i].unread = thrown;
            return Ok(all.into_iter().filter(|w| w.unread.is_some() || w.alive()).collect());
        }
        let (alive, dead): (Vec<_>, Vec<_>) = all.into_iter().partition(WatcherInfo::alive);
        for info in dead {
            let _ = self.remove(&info.key);
        }
        Ok(alive)
    }

    /// `assertStandaloneWatchersStopped()` for a daemon that is not paused:
    /// any registered watcher whose PID is not a safe positive integer, or
    /// whose process may exist (only ESRCH proves it gone), refuses startup.
    pub fn assert_standalone_watchers_stopped(&self) -> Result<()> {
        let pids: Vec<String> = self
            .list(true)?
            .into_iter()
            .filter(|w| w.pid().is_none_or(pid_may_exist))
            // `Array.join` prints a missing pid as nothing.
            .map(|w| w.pid().map_or_else(String::new, js_number))
            .collect();
        if !pids.is_empty() {
            bail!(
                "Standalone watchers are still registered (PIDs: {}); startup refused. Stop the owned watchers explicitly before starting the daemon.",
                pids.join(", ")
            );
        }
        Ok(())
    }
}

/// A number as JS prints it in a template string.
fn js_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e21 { format!("{}", n as i64) } else { format!("{n}") }
}

/// What 1 watch keeps for its registrations: `terminalFailures.get(root)`
/// and the `lastReindexAt` of `watchProject`, both gone with the watch.
#[derive(Default)]
struct WatchState {
    terminal_failures: HashSet<String>,
    last_reindex_at: Option<f64>,
}

/// The observer of 1 watched project: its health, as before, and its
/// registrations in the watcher store.
pub struct Recorder {
    health: Arc<ProjectHealth>,
    store: Arc<WatcherStore>,
    state: Mutex<WatchState>,
}

impl Recorder {
    pub fn new(health: Arc<ProjectHealth>, store: Arc<WatcherStore>) -> Self {
        Recorder { health, store, state: Mutex::new(WatchState::default()) }
    }

    /// The registration 1 event makes, if any, after updating the watch's
    /// state. `isRootDegraded`: an incomplete last scan or a file that
    /// exhausted its retries.
    fn registration(&self, event: StoreEvent) -> Option<(&'static str, Option<String>, bool, Option<f64>)> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let degraded = |s: &WatchState| self.health.snapshot().degraded || !s.terminal_failures.is_empty();
        let exhausted = |n: usize| format!("{n} file(s) exhausted automatic retries");
        match event {
            StoreEvent::Subscribed { busy } => Some((if busy { "syncing" } else { "watching" }, None, false, None)),
            StoreEvent::Activity => Some((if degraded(&s) { "degraded" } else { "syncing" }, None, false, None)),
            StoreEvent::Reindex => {
                s.last_reindex_at = Some(now_ms());
                None
            }
            StoreEvent::BatchSettled { pending } => {
                let status = if degraded(&s) {
                    "degraded"
                } else if pending > 0 {
                    "syncing"
                } else {
                    "watching"
                };
                Some((status, None, false, s.last_reindex_at))
            }
            StoreEvent::TerminalFailure(path) => {
                s.terminal_failures.insert(path);
                Some(("degraded", Some(exhausted(s.terminal_failures.len())), true, None))
            }
            StoreEvent::PathSuccess(path) => {
                if !s.terminal_failures.remove(&path) {
                    return None;
                }
                Some((if degraded(&s) { "degraded" } else { "watching" }, None, false, None))
            }
            StoreEvent::Scanned { complete: false, errors } => {
                Some(("degraded", Some(format!("{errors} scan path(s) incomplete")), false, None))
            }
            StoreEvent::Scanned { complete: true, .. } => {
                let failed = s.terminal_failures.len();
                let status = if degraded(&s) { "degraded" } else { "watching" };
                Some((status, (failed > 0).then(|| exhausted(failed)), false, None))
            }
        }
    }
}

impl WatchObserver for Recorder {
    fn batch(&self, line: Value) {
        self.health.batch(line);
    }
    fn catchup_started(&self) {
        self.health.catchup_started();
    }
    fn catchup_finished(&self, outcome: ScanOutcome, started_ms: u64, ended_ms: u64) {
        self.health.catchup_finished(outcome, started_ms, ended_ms);
    }
    fn catchup_settled(&self) {
        self.health.catchup_settled();
    }
    fn watcher_error(&self) {
        self.health.watcher_error();
    }
    fn publish(&self, recovery: WatcherRecoveryState, progress: Progress) {
        self.health.publish(recovery, progress);
    }

    /// Each event in turn; the last registration among them is written, in
    /// 1 transaction, as lmdb-js commits the puts of 1 turn together.
    fn store(&self, events: Vec<StoreEvent>) {
        let mut last = None;
        for event in events {
            if let Some(r) = self.registration(event) {
                last = Some(r);
            }
        }
        let Some((status, last_error, error_first, last_reindex)) = last else { return };
        let root = self.health.root().to_string();
        let r = Registration { root: &root, status, last_error, error_first, last_reindex };
        if let Err(e) = self.store.register(&r) {
            eprintln!("[daemon] watcher store write for {root} failed: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests;
