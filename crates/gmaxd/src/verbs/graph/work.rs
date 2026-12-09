//! `GraphWorkBudget` (`src/lib/graph/work-budget.ts`) and the trace collector
//! (`src/lib/graph/trace-evidence.ts`). Both are request-local and shared by
//! reference across one traversal, so their state sits behind a mutex that is
//! never held across an await.

use crate::search::num;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum C {
    VisitedNodes = 0,
    QueuedNodes,
    ResultNodes,
    Expansions,
    ExaminedEdges,
    SymbolItems,
    FetchedRows,
    Queries,
}

const NAMES: [&str; 8] =
    ["visitedNodes", "queuedNodes", "resultNodes", "expansions", "examinedEdges", "symbolItems", "fetchedRows", "queries"];
const DEFAULTS: [i64; 8] = [500, 500, 500, 500, 10_000, 20_000, 10_000, 1_500];
/// Paths keep a 1000-node ceiling for the 4 node counters.
const CEILINGS: [i64; 8] = [1000, 1000, 1000, 1000, 10_000, 20_000, 10_000, 1_500];
const DEADLINE_MS: i64 = 15_000;

struct State {
    counts: [i64; 8],
    reasons: IndexSet<String>,
    outcome: &'static str,
}

pub struct Work {
    pub limits: [i64; 8],
    deadline_ms: i64,
    deadline: Instant,
    st: Mutex<State>,
}

impl Default for Work {
    fn default() -> Self {
        Self::new(&[])
    }
}

impl Work {
    pub fn new(overrides: &[(C, i64)]) -> Self {
        let mut limits = DEFAULTS;
        for &(c, v) in overrides {
            limits[c as usize] = v.min(CEILINGS[c as usize]).max(0);
        }
        Self {
            limits,
            deadline_ms: DEADLINE_MS,
            deadline: Instant::now() + Duration::from_millis(DEADLINE_MS as u64),
            st: Mutex::new(State { counts: [0; 8], reasons: IndexSet::new(), outcome: "exhausted" }),
        }
    }

    pub fn path() -> Self {
        Self::new(&[(C::VisitedNodes, 1000), (C::QueuedNodes, 1000), (C::ResultNodes, 1000), (C::Expansions, 1000)])
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn limit(&self, c: C) -> i64 {
        self.limits[c as usize]
    }

    pub fn partial(&self, reason: &str) {
        self.lock().reasons.insert(reason.to_string());
    }

    pub fn remaining_ms(&self) -> i64 {
        self.deadline.saturating_duration_since(Instant::now()).as_millis() as i64
    }

    pub fn active(&self) -> bool {
        if self.remaining_ms() <= 0 {
            self.partial("deadline");
        }
        !self.lock().reasons.contains("deadline")
    }

    pub fn stopped(&self) -> bool {
        if !self.active() {
            return true;
        }
        let st = self.lock();
        st.reasons.contains("query_timeout")
            || st.reasons.iter().any(|r| r.ends_with("_limit") && r != "hop_limit" && r != "adjacency_row_limit")
    }

    pub fn remaining(&self, c: C) -> i64 {
        self.limits[c as usize] - self.lock().counts[c as usize]
    }

    pub fn take(&self, c: C) -> bool {
        self.take_n(c, 1)
    }

    pub fn take_n(&self, c: C, n: i64) -> bool {
        if c != C::ResultNodes && !self.active() {
            return false;
        }
        if n > self.remaining(c) {
            self.partial(&format!("{}_limit", NAMES[c as usize]));
            return false;
        }
        self.lock().counts[c as usize] += n;
        true
    }

    /// `work.counts.fetchedRows += n`: counted outside `take`.
    pub fn add_fetched(&self, n: i64) {
        self.lock().counts[C::FetchedRows as usize] += n;
    }

    pub fn queue(&self, size: i64) -> bool {
        if !self.active() {
            return false;
        }
        if size > self.limits[C::QueuedNodes as usize] {
            self.partial("queuedNodes_limit");
            return false;
        }
        let mut st = self.lock();
        let q = &mut st.counts[C::QueuedNodes as usize];
        *q = (*q).max(size);
        true
    }

    pub fn finish(&self, outcome: &'static str) {
        self.lock().outcome = outcome;
    }

    pub fn reasons(&self) -> Vec<String> {
        self.lock().reasons.iter().cloned().collect()
    }

    /// `snapshot()`: status, outcome, reasons, limits and counts.
    pub fn snapshot(&self) -> Value {
        let st = self.lock();
        let reasons: Vec<String> = st.reasons.iter().cloned().collect();
        let budget_limited = reasons.iter().any(|r| r != "hop_limit");
        let outcome = if st.outcome == "target_found" {
            "target_found"
        } else if budget_limited {
            "budget_limit"
        } else if !reasons.is_empty() {
            "hop_limit"
        } else {
            st.outcome
        };
        let mut limits = Map::new();
        let mut counts = Map::new();
        for (i, name) in NAMES.iter().enumerate() {
            limits.insert((*name).into(), json!(self.limits[i]));
            counts.insert((*name).into(), json!(st.counts[i]));
        }
        limits.insert("deadlineMs".into(), json!(self.deadline_ms));
        json!({
            "version": 1,
            "status": if reasons.is_empty() { "complete" } else { "partial" },
            "outcome": outcome,
            "reasons": reasons,
            "limits": limits,
            "counts": counts,
        })
    }

    pub fn is_partial_budget_limit(&self) -> bool {
        let s = self.snapshot();
        s["status"] == "partial" && s["outcome"] == "budget_limit"
    }
}

// ---------- trace coverage ----------

pub const STAGES: [&str; 9] = [
    "center_candidates",
    "caller_rows",
    "callee_spellings",
    "callee_candidates",
    "importer_files",
    "caller_expansion",
    "display_callees",
    "display_importers",
    "display_callers",
];

#[derive(Clone, Debug)]
struct Summary {
    status: &'static str,
    operations: i64,
    observed: i64,
    retained: i64,
    filtered_by_policy: i64,
    duplicate_rows: Option<i64>,
    limit: Option<i64>,
    limited_operations: i64,
    reasons: Vec<String>,
    omitted_exact: Option<i64>,
    omitted_lower: i64,
}

impl Summary {
    fn empty() -> Self {
        Self {
            status: "complete",
            operations: 0,
            observed: 0,
            retained: 0,
            filtered_by_policy: 0,
            duplicate_rows: None,
            limit: None,
            limited_operations: 0,
            reasons: vec![],
            omitted_exact: Some(0),
            omitted_lower: 0,
        }
    }

    fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("status".into(), json!(self.status));
        m.insert("operations".into(), json!(self.operations));
        m.insert("observed".into(), json!(self.observed));
        m.insert("retained".into(), json!(self.retained));
        m.insert("filteredByPolicy".into(), json!(self.filtered_by_policy));
        if let Some(d) = self.duplicate_rows {
            m.insert("duplicateRows".into(), json!(d));
        }
        m.insert("limit".into(), json!(self.limit));
        m.insert("limitedOperations".into(), json!(self.limited_operations));
        m.insert("reasons".into(), json!(self.reasons));
        m.insert("omitted".into(), json!({"exact": self.omitted_exact, "lowerBound": self.omitted_lower}));
        Value::Object(m)
    }
}

/// `TraceCoverageObservation`; `Default` gives the fields Node leaves out.
#[derive(Default)]
pub struct Obs {
    pub observed: i64,
    pub retained: i64,
    pub filtered_by_policy: i64,
    pub duplicate_rows: Option<i64>,
    pub limit: Option<i64>,
    pub limited: bool,
    pub status: Option<&'static str>,
    pub reasons: Vec<String>,
    /// `(exact, lowerBound)`; `None` is Node's `{ exact: 0, lowerBound: 0 }`.
    pub omitted: Option<(Option<i64>, i64)>,
}

pub fn reasons(list: &[(bool, &str)]) -> Vec<String> {
    list.iter().filter(|(on, _)| *on).map(|(_, r)| r.to_string()).collect()
}

struct TraceState {
    stages: IndexMap<&'static str, Summary>,
    center_selection: Option<Value>,
    work: Option<Value>,
}

/// `TraceCollector`.
pub struct Trace {
    requested_depth: Option<f64>,
    effective_depth: i64,
    st: Mutex<TraceState>,
}

impl Trace {
    pub fn new(requested_depth: Option<f64>, effective_depth: i64) -> Self {
        Self {
            requested_depth,
            effective_depth,
            st: Mutex::new(TraceState {
                stages: STAGES.iter().map(|s| (*s, Summary::empty())).collect(),
                center_selection: None,
                work: None,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TraceState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `addTraceCoverageObservation`.
    pub fn record(&self, stage: &'static str, o: Obs) {
        let mut st = self.lock();
        let prior = st.stages.get(stage).cloned().unwrap_or_else(Summary::empty);
        let (exact, lower) = o.omitted.unwrap_or((Some(0), 0));
        let status = o.status.unwrap_or(match exact {
            None => "unknown",
            Some(e) if e > 0 => "partial",
            _ => "complete",
        });
        let combined = if prior.status == "unknown" || status == "unknown" {
            "unknown"
        } else if prior.status == "partial" || status == "partial" {
            "partial"
        } else {
            "complete"
        };
        let mut reasons = prior.reasons.clone();
        for r in o.reasons {
            if !reasons.contains(&r) {
                reasons.push(r);
            }
        }
        let next = Summary {
            status: combined,
            operations: prior.operations + 1,
            observed: prior.observed + o.observed,
            retained: prior.retained + o.retained,
            filtered_by_policy: prior.filtered_by_policy + o.filtered_by_policy,
            duplicate_rows: if prior.duplicate_rows.is_some() || o.duplicate_rows.is_some() {
                Some(prior.duplicate_rows.unwrap_or(0) + o.duplicate_rows.unwrap_or(0))
            } else {
                None
            },
            limit: if prior.operations == 0 {
                o.limit
            } else if prior.limit == o.limit {
                prior.limit
            } else {
                None
            },
            limited_operations: prior.limited_operations + o.limited as i64,
            reasons,
            omitted_exact: match (prior.omitted_exact, exact) {
                (Some(a), Some(b)) => Some(a + b),
                _ => None,
            },
            omitted_lower: prior.omitted_lower + lower,
        };
        st.stages.insert(stage, next);
    }

    pub fn set_center_selection(&self, v: Value) {
        self.lock().center_selection = Some(v);
    }

    pub fn center_selection(&self) -> Option<Value> {
        self.lock().center_selection.clone()
    }

    pub fn set_work(&self, v: Value) {
        self.lock().work = Some(v);
    }

    pub fn coverage(&self) -> Value {
        let st = self.lock();
        let mut stages = Map::new();
        for (k, v) in &st.stages {
            stages.insert((*k).into(), v.to_json());
        }
        let mut m = Map::new();
        m.insert("version".into(), json!(1));
        m.insert("requestedDepth".into(), self.requested_depth.map(num).unwrap_or(Value::Null));
        m.insert("effectiveDepth".into(), json!(self.effective_depth));
        m.insert("scope".into(), json!("indexed"));
        m.insert("depthSemantics".into(), json!("requested_boundary"));
        m.insert("stages".into(), Value::Object(stages));
        if let Some(w) = &st.work {
            m.insert("work".into(), w.clone());
        }
        Value::Object(m)
    }
}

/// `recordTraceCoverage(collector, ...)` with an optional collector.
pub fn record(trace: Option<&Trace>, stage: &'static str, o: Obs) {
    if let Some(t) = trace {
        t.record(stage, o);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_past_a_limit_marks_partial_and_stops() {
        let w = Work::new(&[(C::Expansions, 2)]);
        assert!(w.take(C::Expansions) && w.take(C::Expansions));
        assert!(!w.take(C::Expansions));
        assert!(w.stopped());
        let s = w.snapshot();
        assert_eq!(s["status"], "partial");
        assert_eq!(s["outcome"], "budget_limit");
        assert_eq!(s["reasons"], json!(["expansions_limit"]));
        assert_eq!(s["counts"]["expansions"], 2);
    }

    #[test]
    fn hop_and_adjacency_limits_do_not_stop() {
        let w = Work::default();
        w.partial("hop_limit");
        assert!(!w.stopped());
        assert_eq!(w.snapshot()["outcome"], "hop_limit");
        w.partial("adjacency_row_limit");
        assert!(!w.stopped());
        assert_eq!(w.snapshot()["outcome"], "budget_limit");
    }

    #[test]
    fn queue_keeps_the_peak_and_refuses_past_the_limit() {
        let w = Work::new(&[(C::QueuedNodes, 3)]);
        assert!(w.queue(2) && w.queue(1));
        assert_eq!(w.snapshot()["counts"]["queuedNodes"], 2);
        assert!(!w.queue(4));
        assert_eq!(w.reasons(), ["queuedNodes_limit"]);
    }

    #[test]
    fn overrides_clamp_to_the_ceilings() {
        let w = Work::new(&[(C::VisitedNodes, 5000), (C::Queries, -3)]);
        assert_eq!(w.limit(C::VisitedNodes), 1000);
        assert_eq!(w.limit(C::Queries), 0);
    }

    #[test]
    fn coverage_combines_observations() {
        let t = Trace::new(None, 2);
        t.record("caller_rows", Obs { observed: 3, retained: 2, filtered_by_policy: 1, limit: Some(100), ..Default::default() });
        t.record(
            "caller_rows",
            Obs { observed: 100, retained: 100, limit: Some(100), limited: true, reasons: vec!["x".into()], omitted: Some((None, 0)), ..Default::default() },
        );
        let c = t.coverage();
        let s = &c["stages"]["caller_rows"];
        assert_eq!(s["status"], "unknown");
        assert_eq!(s["operations"], 2);
        assert_eq!(s["observed"], 103);
        assert_eq!(s["limit"], 100);
        assert_eq!(s["limitedOperations"], 1);
        assert_eq!(s["omitted"], json!({"exact": null, "lowerBound": 0}));
        assert!(s.get("duplicateRows").is_none());
        assert_eq!(c["stages"]["display_callers"]["limit"], Value::Null);
    }
}
