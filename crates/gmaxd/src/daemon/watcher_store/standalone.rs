//! A per-project watcher's own entry (`gmax watch` with no `--daemon`,
//! `src/commands/watch.ts`): `registerWatcher`, `updateWatcherStatus`,
//! `heartbeat` with the watcher's nested `indexState` (`startWatcher`'s
//! `health`) and `unregisterWatcher`. The entry's fields are kept here in
//! the order Node's spreads leave them and written whole, since the
//! process owns its entry; an update or heartbeat writes only while the
//! store still holds an entry of this pid at the root, as Node's find it by
//! pid (a `watch stop` or a prune removes it).

use super::{WatcherStore, decode, now_ms};
use crate::meta::codec::{self, JsValue, Packed};
use crate::walk::watch::queue::QueueState;
use crate::walk::watch::recovery::{ScanOutcome, WatcherRecoveryState, WatcherScan};
use anyhow::Result;

/// The fields of the entry, in stored order.
pub struct Entry {
    root: String,
    fields: Vec<(String, Packed)>,
}

fn num(n: f64) -> Packed {
    Packed::Scalar(JsValue::Number(n))
}

fn str(s: &str) -> Packed {
    Packed::Scalar(JsValue::Str(s.to_string()))
}

fn bool(b: bool) -> Packed {
    Packed::Scalar(JsValue::Bool(b))
}

fn opt(n: Option<u64>) -> Packed {
    n.map_or(Packed::Scalar(JsValue::Undefined), |n| num(n as f64))
}

fn record(fields: Vec<(&str, Packed)>) -> Packed {
    Packed::Record(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

impl Entry {
    /// `{ pid, projectRoot, startTime, status }` as the watcher registers it.
    pub fn new(pid: f64, root: &str, start: f64, status: &str) -> Self {
        let fields = vec![
            ("pid".to_string(), num(pid)),
            ("projectRoot".to_string(), str(root)),
            ("startTime".to_string(), num(start)),
            ("status".to_string(), str(status)),
        ];
        Entry { root: root.to_string(), fields }
    }

    /// A spread's `name: value`: in place when the field is there, else last.
    fn set(&mut self, name: &str, value: Packed) {
        match self.fields.iter_mut().find(|(k, _)| k == name) {
            Some((_, v)) => *v = value,
            None => self.fields.push((name.to_string(), value)),
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        codec::encode_nested(&self.fields)
    }
}

/// `startWatcher`'s `health`.
pub struct Health {
    pub indexing: bool,
    pub pending_files: usize,
    pub queue: QueueState,
    pub failed_files: usize,
    pub degraded: bool,
    /// `undefined` once the watcher is closing.
    pub watcher_mode: Option<&'static str>,
    pub watcher_reason: Option<String>,
    pub catchup_running: bool,
    pub recovery: WatcherRecoveryState,
}

fn outcome(o: ScanOutcome) -> &'static str {
    match o {
        ScanOutcome::Running => "running",
        ScanOutcome::Complete => "complete",
        ScanOutcome::Incomplete => "incomplete",
        ScanOutcome::Aborted => "aborted",
        ScanOutcome::Failed => "failed",
    }
}

fn scan(s: &Option<WatcherScan>) -> Packed {
    let Some(s) = s else { return Packed::Scalar(JsValue::Undefined) };
    let mut f = vec![
        ("id", num(s.id as f64)),
        ("startedAt", num(s.started_at as f64)),
        ("gapCountAtStart", num(s.gap_count_at_start as f64)),
        ("terminalErrorCountAtStart", num(s.terminal_error_count_at_start as f64)),
        ("outcome", str(outcome(s.outcome))),
    ];
    if let Some(t) = s.finished_at {
        f.push(("finishedAt", num(t as f64)));
    }
    record(f)
}

/// `WatcherRecoveryTracker.snapshot()`: every key, `undefined` where unset.
fn recovery(r: &WatcherRecoveryState) -> Packed {
    let failure = r.last_attempt_failure.as_ref().map_or(Packed::Scalar(JsValue::Undefined), |a| {
        record(vec![("at", num(a.at as f64)), ("scanStarted", bool(a.scan_started)), ("aborted", bool(a.aborted))])
    });
    let exclusions = r.exclusions.as_ref().map_or(Packed::Scalar(JsValue::Undefined), |e| {
        record(vec![
            ("attached", bool(e.attached)),
            ("literalCount", num(e.literal_count as f64)),
            ("filterCount", num(e.filter_count as f64)),
            ("fingerprint", str(&e.fingerprint)),
        ])
    });
    record(vec![
        ("gapCount", num(r.gap_count as f64)),
        ("terminalErrorCount", num(r.terminal_error_count as f64)),
        ("coveredGapCount", num(r.covered_gap_count as f64)),
        ("outstandingGapCount", num(r.outstanding_gap_count as f64)),
        ("reconciliationNeeded", bool(r.reconciliation_needed)),
        ("lastGapAt", opt(r.last_gap_at)),
        ("lastTerminalErrorAt", opt(r.last_terminal_error_at)),
        ("scanCount", num(r.scan_count as f64)),
        ("lastScan", scan(&r.last_scan)),
        ("lastCompleteScan", scan(&r.last_complete_scan)),
        ("lastAttemptFailure", failure),
        ("exclusions", exclusions),
    ])
}

/// The `IndexState` object `health` returns, in its key order.
pub fn index_state(h: &Health) -> Packed {
    let q = &h.queue;
    let queue = record(vec![
        ("live", num(q.live as f64)),
        ("catchup", num(q.catchup as f64)),
        ("cleanup", num(q.cleanup as f64)),
        ("activeFiles", num(q.active_files as f64)),
        ("oldestLiveEditAgeMs", q.oldest_live_edit_age_ms.map_or(Packed::Scalar(JsValue::Null), |n| num(n as f64))),
    ]);
    let mut f = vec![
        ("indexing", bool(h.indexing)),
        ("pendingFiles", num(h.pending_files as f64)),
        ("queue", queue),
        ("failedFiles", num(h.failed_files as f64)),
        ("degraded", bool(h.degraded)),
        ("watcherMode", h.watcher_mode.map_or(Packed::Scalar(JsValue::Undefined), str)),
    ];
    if let Some(reason) = &h.watcher_reason {
        f.push(("watcherReason", str(reason)));
    }
    f.push(("catchupRunning", bool(h.catchup_running)));
    f.push(("watcherRecovery", recovery(&h.recovery)));
    record(f)
}

impl WatcherStore {
    fn put_entry(&self, e: &Entry, only_if_owned: bool) -> Result<()> {
        let k = codec::meta_key(&e.root)?;
        let v = codec::compress(&e.bytes(), lmdb_js_sys::DICT)?;
        self.env.write(|t| {
            if only_if_owned && !self.owns(t.get(&k)?, &k) {
                return Ok(());
            }
            Self::put_in(t, &e.root, &k, &v)
        })
    }

    fn owns(&self, stored: Option<&[u8]>, key: &[u8]) -> bool {
        stored.and_then(|v| decode::entry(key, v)).is_some_and(|i| i.pid() == Some(self.pid))
    }

    /// `registerWatcher(info)`: the entry with `lastHeartbeat` now.
    pub fn register_standalone(&self, e: &mut Entry) -> Result<()> {
        e.set("lastHeartbeat", num(now_ms()));
        self.put_entry(e, false)
    }

    /// `updateWatcherStatus(pid, status, lastReindex, lastError)`.
    pub fn update_standalone(&self, e: &mut Entry, status: &str, last_reindex: Option<f64>, last_error: Option<String>) -> Result<()> {
        e.set("status", str(status));
        e.set("lastHeartbeat", num(now_ms()));
        if let Some(t) = last_reindex.filter(|t| *t != 0.0) {
            e.set("lastReindex", num(t));
        }
        e.set("lastError", last_error.map_or(Packed::Scalar(JsValue::Undefined), |s| str(&s)));
        self.put_entry(e, true)
    }

    /// `heartbeat(pid, indexState)`.
    pub fn heartbeat_standalone(&self, e: &mut Entry, state: Packed) -> Result<()> {
        let now = now_ms();
        e.set("lastHeartbeat", num(now));
        e.set("indexState", state);
        e.set("indexStateAt", num(now));
        self.put_entry(e, true)
    }

    /// `unregisterWatcher(pid)`: the root's entry, if it is still this
    /// process's; errors are swallowed.
    pub fn unregister_standalone(&self, root: &str) {
        let _ = (|| -> Result<()> {
            let k = codec::meta_key(root)?;
            let owned = self.env.read(|t| Ok(self.owns(t.get(&k)?, &k)))?;
            if owned {
                self.remove(root)?;
            }
            Ok(())
        })();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk::watch::recovery::Exclusions;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// The entry Node's watcher left after `updateWatcherStatus`,
    /// `heartbeat` and a second `updateWatcherStatus`, as lmdb-js stored it.
    #[test]
    fn matches_node_bytes() {
        let mut e = Entry::new(1425562.0, "/tmp/gw-n/repo", 1797293658799.0, "syncing");
        e.set("lastHeartbeat", num(1797293658799.0));
        e.set("status", str("watching"));
        e.set("lastError", Packed::Scalar(JsValue::Undefined));
        let health = Health {
            indexing: false,
            pending_files: 0,
            queue: QueueState::default(),
            failed_files: 0,
            degraded: false,
            watcher_mode: Some("recovering"),
            watcher_reason: None,
            catchup_running: true,
            recovery: WatcherRecoveryState {
                gap_count: 0,
                terminal_error_count: 0,
                covered_gap_count: 0,
                outstanding_gap_count: 0,
                reconciliation_needed: true,
                last_gap_at: None,
                last_terminal_error_at: None,
                scan_count: 1,
                last_scan: Some(WatcherScan {
                    id: 1,
                    started_at: 1797293659548,
                    gap_count_at_start: 0,
                    terminal_error_count_at_start: 0,
                    outcome: ScanOutcome::Running,
                    finished_at: None,
                }),
                last_complete_scan: None,
                last_attempt_failure: None,
                exclusions: Some(Exclusions {
                    attached: true,
                    literal_count: 0,
                    filter_count: 185,
                    fingerprint: "eae704282558bf36568f67477b3e1fae7b02e8a6ec4837bfdb5c1632b2fd6098".into(),
                }),
            },
        };
        e.set("lastHeartbeat", num(1797293661564.0));
        e.set("indexState", index_state(&health));
        e.set("indexStateAt", num(1797293659549.0));
        let node = "d4724098a3706964ab70726f6a656374526f6f74a9737461727454696d65a6737461747573ad6c617374486561727462656174a96c6173744572726f72aa696e6465785374617465ac696e64657853746174654174ce0015c09aae2f746d702f67772d6e2f7265706fcb427a2770cd2af000a87761746368696e67cb427a2770cdd7c000d40000d4724198a8696e646578696e67ac70656e64696e6746696c6573a57175657565ab6661696c656446696c6573a86465677261646564ab776174636865724d6f6465ae6361746368757052756e6e696e67af776174636865725265636f76657279c200d4724295a46c697665a763617463687570a7636c65616e7570ab61637469766546696c6573b36f6c646573744c697665456469744167654d7300000000c000c2aa7265636f766572696e67c3d472439ca8676170436f756e74b27465726d696e616c4572726f72436f756e74af636f7665726564476170436f756e74b36f75747374616e64696e67476170436f756e74b47265636f6e63696c696174696f6e4e6565646564a96c6173744761704174b36c6173745465726d696e616c4572726f724174a97363616e436f756e74a86c6173745363616eb06c617374436f6d706c6574655363616eb26c617374417474656d70744661696c757265aa6578636c7573696f6e7300000000c3d40000d4000001d4724495a26964a9737461727465644174af676170436f756e7441745374617274b97465726d696e616c4572726f72436f756e7441745374617274a76f7574636f6d6501cb427a2770cd59c0000000a772756e6e696e67d40000d40000d4724594a86174746163686564ac6c69746572616c436f756e74ab66696c746572436f756e74ab66696e6765727072696e74c300ccb9d94065616537303432383235353862663336353638663637343737623365316661653762303265386136656334383337626664623563313633326232666436303938cb427a2770cd59d000";
        assert_eq!(e.bytes(), hex(node));
        assert!(decode::nested(&e.bytes()).is_some());
    }
}
