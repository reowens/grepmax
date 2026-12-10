//! `src/lib/index/watcher-recovery.ts`: fixed-size evidence of gaps, terminal
//! errors and catch-up scans for one watcher's lifetime.

use super::errors::{WatchError, is_event_gap};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanOutcome {
    Running,
    Complete,
    Incomplete,
    Aborted,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatcherScan {
    pub id: u64,
    pub started_at: u64,
    pub gap_count_at_start: u64,
    pub terminal_error_count_at_start: u64,
    /// Before `finishedAt`: Node's `beginScan` writes `outcome` and
    /// `finishScan` adds `finishedAt` after it.
    pub outcome: ScanOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptFailure {
    pub at: u64,
    pub scan_started: bool,
    pub aborted: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exclusions {
    pub attached: bool,
    pub literal_count: usize,
    pub filter_count: usize,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatcherRecoveryState {
    pub gap_count: u64,
    pub terminal_error_count: u64,
    pub covered_gap_count: u64,
    pub outstanding_gap_count: u64,
    pub reconciliation_needed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_gap_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_terminal_error_at: Option<u64>,
    pub scan_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_scan: Option<WatcherScan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_complete_scan: Option<WatcherScan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_attempt_failure: Option<AttemptFailure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclusions: Option<Exclusions>,
}

#[derive(Default)]
pub struct WatcherRecoveryTracker {
    gap_count: u64,
    terminal_error_count: u64,
    covered_gap_count: u64,
    covered_terminal_error_count: u64,
    last_gap_at: Option<u64>,
    last_terminal_error_at: Option<u64>,
    scan_count: u64,
    scan_incomplete: bool,
    last_scan: Option<WatcherScan>,
    last_complete_scan: Option<WatcherScan>,
    last_attempt_failure: Option<AttemptFailure>,
    exclusions: Option<Exclusions>,
}

impl WatcherRecoveryTracker {
    pub fn error(&mut self, error: &WatchError) {
        if is_event_gap(error) {
            self.gap_count += 1;
            self.last_gap_at = Some(now_ms());
        } else {
            self.terminal_error_count += 1;
            self.last_terminal_error_at = Some(now_ms());
        }
    }

    /// `beginScan`: the scan to hand back to `finish_scan`.
    pub fn begin_scan(&mut self) -> WatcherScan {
        self.scan_count += 1;
        let scan = WatcherScan {
            id: self.scan_count,
            started_at: now_ms(),
            gap_count_at_start: self.gap_count,
            terminal_error_count_at_start: self.terminal_error_count,
            finished_at: None,
            outcome: ScanOutcome::Running,
        };
        self.last_scan = Some(scan.clone());
        scan
    }

    /// `finishScan`. Node mutates the scan object it handed out, which is
    /// also `lastScan` unless a newer scan began since.
    pub fn finish_scan(&mut self, mut scan: WatcherScan, outcome: ScanOutcome) {
        scan.finished_at = Some(now_ms());
        scan.outcome = outcome;
        if let Some(last) = self.last_scan.as_mut().filter(|s| s.id == scan.id) {
            *last = scan.clone();
        }
        if outcome == ScanOutcome::Complete {
            self.scan_incomplete = false;
            self.covered_gap_count = self.covered_gap_count.max(scan.gap_count_at_start);
            self.covered_terminal_error_count = self.covered_terminal_error_count.max(scan.terminal_error_count_at_start);
            self.last_complete_scan = Some(scan);
        } else {
            self.scan_incomplete = true;
        }
    }

    pub fn attempt_failed(&mut self, scan_started: bool, aborted: bool) {
        self.scan_incomplete = true;
        self.last_attempt_failure = Some(AttemptFailure { at: now_ms(), scan_started, aborted });
    }

    /// `attached(policy)`: `policy` is the JSON list of the accepted ignores.
    pub fn attached(&mut self, policy: &str) {
        let patterns: Vec<String> = serde_json::from_str(policy).unwrap_or_default();
        let literal_count = patterns.iter().filter(|p| !p.starts_with('/') && !p.contains('*')).count();
        let digest = Sha256::digest(policy.as_bytes());
        let fingerprint = digest.iter().map(|b| format!("{b:02x}")).collect();
        self.exclusions =
            Some(Exclusions { attached: true, literal_count, filter_count: patterns.len() - literal_count, fingerprint });
    }

    pub fn detached(&mut self) {
        if let Some(e) = self.exclusions.as_mut() {
            e.attached = false;
        }
    }

    pub fn snapshot(&self) -> WatcherRecoveryState {
        WatcherRecoveryState {
            gap_count: self.gap_count,
            terminal_error_count: self.terminal_error_count,
            covered_gap_count: self.covered_gap_count,
            outstanding_gap_count: self.gap_count - self.covered_gap_count,
            reconciliation_needed: self.scan_incomplete
                || self.last_scan.as_ref().is_some_and(|s| s.outcome == ScanOutcome::Running)
                || self.gap_count > self.covered_gap_count
                || self.terminal_error_count > self.covered_terminal_error_count,
            last_gap_at: self.last_gap_at,
            last_terminal_error_at: self.last_terminal_error_at,
            scan_count: self.scan_count,
            last_scan: self.last_scan.clone(),
            last_complete_scan: self.last_complete_scan.clone(),
            last_attempt_failure: self.last_attempt_failure.clone(),
            exclusions: self.exclusions.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_complete_scan_covers_only_gaps_seen_before_it_began() {
        let mut t = WatcherRecoveryTracker::default();
        t.error(&WatchError::coverage_gap("gap"));
        let scan = t.begin_scan();
        t.error(&WatchError::coverage_gap("gap during scan"));
        t.finish_scan(scan, ScanOutcome::Complete);
        let s = t.snapshot();
        assert_eq!((s.gap_count, s.covered_gap_count, s.outstanding_gap_count), (2, 1, 1));
        assert!(s.reconciliation_needed);
        let scan = t.begin_scan();
        t.finish_scan(scan, ScanOutcome::Complete);
        assert!(!t.snapshot().reconciliation_needed);
        t.error(&WatchError::message("terminal"));
        assert!(t.snapshot().reconciliation_needed);
    }

    #[test]
    fn exclusions_count_literals_and_filters() {
        let mut t = WatcherRecoveryTracker::default();
        t.attached(r#"["node_modules","/^a(?:\\/|$)/","**/x/**"]"#);
        let e = t.snapshot().exclusions.unwrap();
        assert_eq!((e.literal_count, e.filter_count, e.attached), (1, 2, true));
        t.detached();
        assert!(!t.snapshot().exclusions.unwrap().attached);
    }
}
