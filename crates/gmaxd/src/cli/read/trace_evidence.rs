//! The client half of `src/lib/graph/trace-evidence.ts`: a trace's coverage
//! as the daemon reports it, the display observations the CLI adds to it and
//! the `# evidence` note it prints.

use super::common::{graph_work_note, num, s};
use crate::cli::footer::truthy;
use crate::cli::out::js_number;
use serde_json::{Value, json};

/// `TRACE_COVERAGE_STAGES`.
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

/// `TraceCoverageSummary`.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub status: String,
    pub operations: f64,
    pub observed: f64,
    pub retained: f64,
    pub filtered_by_policy: f64,
    pub duplicate_rows: Option<f64>,
    pub limit: Option<f64>,
    pub limited_operations: f64,
    pub reasons: Vec<String>,
    pub omitted_exact: Option<f64>,
    pub omitted_lower_bound: f64,
}

/// `emptySummary(unknown)`.
fn empty_summary(unknown: bool) -> Summary {
    Summary {
        status: if unknown { "unknown" } else { "complete" }.into(),
        operations: 0.0,
        observed: 0.0,
        retained: 0.0,
        filtered_by_policy: 0.0,
        duplicate_rows: None,
        limit: None,
        limited_operations: 0.0,
        reasons: if unknown { vec!["legacy_metadata_unavailable".into()] } else { vec![] },
        omitted_exact: if unknown { None } else { Some(0.0) },
        omitted_lower_bound: 0.0,
    }
}

fn opt_num(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) => None,
        v => Some(num(v)),
    }
}

impl Summary {
    fn from_json(v: &Value) -> Summary {
        let omitted = v.get("omitted");
        Summary {
            status: v.get("status").and_then(Value::as_str).unwrap_or("").into(),
            operations: num(v.get("operations")),
            observed: num(v.get("observed")),
            retained: num(v.get("retained")),
            filtered_by_policy: num(v.get("filteredByPolicy")),
            duplicate_rows: opt_num(v.get("duplicateRows")),
            limit: opt_num(v.get("limit")),
            limited_operations: num(v.get("limitedOperations")),
            reasons: v
                .get("reasons")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(|r| s(Some(r))).collect())
                .unwrap_or_default(),
            omitted_exact: opt_num(omitted.and_then(|o| o.get("exact"))),
            omitted_lower_bound: num(omitted.and_then(|o| o.get("lowerBound"))),
        }
    }
}

/// `TraceCoverage`, the fields the CLI reads.
#[derive(Clone, Debug)]
pub struct Coverage {
    pub effective_depth: Value,
    pub work: Option<Value>,
    pub stages: Vec<Summary>,
}

/// `TraceCoverageObservation`.
pub struct Observation {
    pub observed: f64,
    pub retained: f64,
    pub filtered_by_policy: f64,
    pub limit: Option<f64>,
    pub limited: bool,
    pub status: Option<&'static str>,
    pub reasons: Vec<String>,
    pub omitted_exact: Option<f64>,
    pub omitted_lower_bound: f64,
}

fn index(stage: &str) -> usize {
    STAGES.iter().position(|s| *s == stage).expect("a trace coverage stage")
}

impl Coverage {
    /// `normalizeTraceMetadata(graph, effectiveDepth).coverage`: absent
    /// producer metadata never implies completeness.
    pub fn normalize(graph: &Value, effective_depth: f64) -> Coverage {
        let produced = graph.get("coverage").filter(|c| !c.is_null());
        let stages = STAGES
            .iter()
            .map(|stage| {
                match produced.and_then(|c| c.get("stages")).and_then(|s| s.get(*stage)).filter(|s| !s.is_null()) {
                    Some(v) => Summary::from_json(v),
                    None => empty_summary(true),
                }
            })
            .collect();
        match produced {
            Some(c) => Coverage {
                effective_depth: c.get("effectiveDepth").cloned().unwrap_or(Value::Null),
                work: c.get("work").cloned(),
                stages,
            },
            None => Coverage { effective_depth: json!(effective_depth as i64), work: None, stages },
        }
    }

    pub fn stage(&self, stage: &str) -> &Summary {
        &self.stages[index(stage)]
    }

    /// `addTraceCoverageObservation(coverage, stage, observation)`.
    pub fn add(&mut self, stage: &str, o: Observation) {
        let prior = &mut self.stages[index(stage)];
        let status = o.status.map(String::from).unwrap_or_else(|| {
            match o.omitted_exact {
                None => "unknown",
                Some(n) if n > 0.0 => "partial",
                Some(_) => "complete",
            }
            .into()
        });
        let either = |s: &str| prior.status == s || status == s;
        prior.status = if either("unknown") {
            "unknown"
        } else if either("partial") {
            "partial"
        } else {
            "complete"
        }
        .into();
        prior.limit = if prior.operations == 0.0 || prior.limit == o.limit { o.limit } else { None };
        prior.operations += 1.0;
        prior.observed += o.observed;
        prior.retained += o.retained;
        prior.filtered_by_policy += o.filtered_by_policy;
        prior.limited_operations += f64::from(u8::from(o.limited));
        for r in o.reasons {
            if !prior.reasons.contains(&r) {
                prior.reasons.push(r);
            }
        }
        prior.omitted_exact = match (prior.omitted_exact, o.omitted_exact) {
            (Some(a), Some(b)) => Some(a + b),
            _ => None,
        };
        prior.omitted_lower_bound += o.omitted_lower_bound;
    }

    /// `withTraceDisplayCoverage(coverage, stage, observed, retained, limit,
    /// filteredByPolicy)`.
    pub fn display(&mut self, stage: &str, observed: f64, retained: f64, limit: Option<f64>, filtered: f64) {
        let omitted = (observed - retained - filtered).max(0.0);
        if self.stage(stage).operations == 0.0 {
            self.stages[index(stage)] = empty_summary(false);
        }
        self.add(
            stage,
            Observation {
                observed,
                retained,
                filtered_by_policy: filtered,
                limit,
                limited: omitted > 0.0,
                status: None,
                reasons: if omitted > 0.0 { vec!["display_limit".into()] } else { vec![] },
                omitted_exact: Some(omitted),
                omitted_lower_bound: omitted,
            },
        );
    }
}

/// `traceEvidenceNote(coverage)`.
pub fn evidence_note(c: &Coverage) -> String {
    let mut details: Vec<String> = Vec::new();
    let mut legacy_unknown = false;
    for (stage, sm) in STAGES.iter().zip(&c.stages) {
        if sm.reasons.iter().any(|r| r == "legacy_metadata_unavailable") {
            legacy_unknown = true;
            continue;
        }
        let duplicates = sm.duplicate_rows.filter(|d| *d != 0.0 && !d.is_nan());
        if sm.status == "complete" && sm.filtered_by_policy == 0.0 && duplicates.is_none() {
            continue;
        }
        let omissions = match sm.omitted_exact {
            None => format!("omitted unknown (at least {})", js_number(sm.omitted_lower_bound)),
            Some(n) => format!("omitted {}", js_number(n)),
        };
        let reasons = if sm.reasons.iter().any(|r| r == "first_match_exhaustion_unknown") {
            "first-match candidate enumeration unprobed".to_string()
        } else {
            sm.reasons.join(", ")
        };
        details.push(format!(
            "{stage}: {}, observed {}, retained {}{}, {omissions}{}{}{}",
            sm.status,
            js_number(sm.observed),
            js_number(sm.retained),
            sm.limit.map(|l| format!(", limit {}", js_number(l))).unwrap_or_default(),
            if sm.filtered_by_policy > 0.0 {
                format!(", policy-filtered {}", js_number(sm.filtered_by_policy))
            } else {
                String::new()
            },
            duplicates.map(|d| format!(", duplicate rows {}", js_number(d))).unwrap_or_default(),
            if reasons.is_empty() { String::new() } else { format!(" ({reasons})") },
        ));
    }
    if legacy_unknown {
        details.insert(0, "legacy producer coverage unknown".into());
    }
    details.push(graph_work_note(c.work.as_ref().filter(|w| truthy(Some(w)))));
    let joined = details.join("; ");
    format!(
        "Indexed references and candidate chunks; importers are text-match candidates; legacy kinds/confidence do not prove calls or target bindings. Coverage within indexed scope and depth {}: {}.",
        s(Some(&c.effective_depth)),
        if joined.is_empty() { "complete for observed operations" } else { &joined }
    )
}

/// `traceEvidenceSummary(coverage)`.
pub fn evidence_summary(c: &Coverage) -> String {
    format!("# evidence {}", evidence_note(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete() -> Coverage {
        let stages: serde_json::Map<String, Value> = STAGES
            .iter()
            .map(|st| {
                (
                    st.to_string(),
                    json!({"status": "complete", "operations": 1, "observed": 2, "retained": 2, "filteredByPolicy": 0,
                           "limit": null, "limitedOperations": 0, "reasons": [], "omitted": {"exact": 0, "lowerBound": 0}}),
                )
            })
            .collect();
        Coverage::normalize(&json!({"coverage": {"effectiveDepth": 2, "stages": stages}}), 1.0)
    }

    fn obs(limit: Option<f64>, exact: Option<f64>, reasons: &[&str]) -> Observation {
        Observation {
            observed: 3.0,
            retained: 1.0,
            filtered_by_policy: 0.0,
            limit,
            limited: true,
            status: None,
            reasons: reasons.iter().map(|r| r.to_string()).collect(),
            omitted_exact: exact,
            omitted_lower_bound: 2.0,
        }
    }

    #[test]
    fn missing_metadata_is_legacy_unknown() {
        let c = Coverage::normalize(&json!({"center": null}), 3.0);
        assert_eq!(
            evidence_note(&c),
            "Indexed references and candidate chunks; importers are text-match candidates; legacy kinds/confidence do not prove calls or target bindings. Coverage within indexed scope and depth 3: legacy producer coverage unknown; Traversal work coverage unknown (legacy producer).."
        );
    }

    #[test]
    fn observations_merge_limit_status_and_reasons_in_order() {
        let mut c = complete();
        c.add("caller_rows", obs(Some(5.0), Some(2.0), &["b", "a"]));
        let st = c.stage("caller_rows");
        // The first observation on a stage that already ran keeps only an equal limit.
        assert_eq!(st.limit, None);
        assert_eq!(st.status, "partial");
        c.add("caller_rows", obs(None, None, &["a", "c"]));
        let st = c.stage("caller_rows");
        assert_eq!(st.status, "unknown");
        assert_eq!(st.reasons, vec!["b", "a", "c"]);
        assert_eq!(st.omitted_exact, None);
        assert_eq!(st.omitted_lower_bound, 4.0);
        assert_eq!(st.operations, 3.0);
    }

    #[test]
    fn a_nan_limit_never_equals_itself() {
        let mut c = complete();
        c.stages[index("display_callers")].operations = 0.0;
        c.display("display_callers", 4.0, 4.0, Some(f64::NAN), 0.0);
        assert!(c.stage("display_callers").limit.unwrap().is_nan());
        c.display("display_callers", 4.0, 4.0, Some(f64::NAN), 0.0);
        assert_eq!(c.stage("display_callers").limit, None);
    }

    #[test]
    fn the_note_lists_partial_and_filtered_stages() {
        let mut c = complete();
        c.stages[index("display_callers")] = empty_summary(false);
        c.stages[index("display_callers")].operations = 0.0;
        c.display("display_callers", 5.0, 2.0, Some(10.0), 1.0);
        c.stages[index("importer_files")].duplicate_rows = Some(3.0);
        let note = evidence_note(&c);
        assert!(note.contains(
            "importer_files: complete, observed 2, retained 2, omitted 0, duplicate rows 3; display_callers: partial, observed 5, retained 2, limit 10, omitted 2, policy-filtered 1 (display_limit); Traversal work coverage unknown (legacy producer)."
        ));
        assert!(note.contains("depth 2:"));
    }
}
