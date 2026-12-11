//! `src/lib/review/risk.ts`: the changed symbols ranked by blast radius,
//! tests and churn, as the review's risk preamble.

use super::{diff, js};
use crate::store::Store;
use crate::verbs::graph::builder::Builder;
use crate::verbs::graph::impact;

#[derive(Clone, Debug, PartialEq)]
pub struct RiskInput {
    pub symbol: String,
    pub file: String,
    pub line: f64,
    pub caller_count: usize,
    pub has_tests: bool,
    pub churn: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RiskRow {
    pub input: RiskInput,
    pub score: f64,
}

const UNTESTED_MULTIPLIER: f64 = 2.0;

/// `Math.round`: halves go up.
fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

pub fn compute_risk_table(inputs: Vec<RiskInput>) -> Vec<RiskRow> {
    let mut rows: Vec<RiskRow> = inputs
        .into_iter()
        .map(|r| {
            let blast = r.caller_count as f64 + 1.0;
            let test_factor = if r.has_tests { 1.0 } else { UNTESTED_MULTIPLIER };
            let churn_factor = 1.0 + (r.churn + 1.0).log2();
            let score = js_round(blast * test_factor * churn_factor * 100.0) / 100.0;
            RiskRow { input: r, score }
        })
        .collect();
    rows.sort_by(|a, b| {
        let by_score = b.score - a.score;
        if by_score != 0.0 && !by_score.is_nan() {
            return by_score.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal);
        }
        b.input
            .caller_count
            .cmp(&a.input.caller_count)
            .then_with(|| crate::verbs::locale_compare(&a.input.symbol, &b.input.symbol))
    });
    rows
}

/// `formatRiskTable(rows, { agent })`.
pub fn format_risk_table(rows: &[RiskRow], agent: bool) -> String {
    if rows.is_empty() {
        return if agent { "(no changed symbols)".into() } else { "No changed symbols to rank.".into() };
    }
    if agent {
        return rows
            .iter()
            .map(|r| {
                let i = &r.input;
                format!(
                    "risk\t{}\t{}\t{}:{}\tcallers={}\ttests={}\tchurn={}",
                    js::number_string(r.score),
                    i.symbol,
                    i.file,
                    js::number_string(i.line),
                    i.caller_count,
                    if i.has_tests { "y" } else { "n" },
                    js::number_string(i.churn)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    let lines: Vec<String> = rows
        .iter()
        .map(|r| {
            let i = &r.input;
            let flag = if !i.has_tests && i.caller_count > 0 { "  ⚠ untested" } else { "" };
            format!(
                "  {:>7}  {}  ({} callers, {}, churn {})  {}:{}{flag}",
                js::number_string(r.score),
                i.symbol,
                i.caller_count,
                if i.has_tests { "tested" } else { "no tests" },
                js::number_string(i.churn),
                i.file,
                js::number_string(i.line)
            )
        })
        .collect();
    format!("Risk ranking — blast radius × tests × churn (riskiest first):\n{}", lines.join("\n"))
}

/// `gatherRiskInputs`: each symbol's callers, definition and tests from the
/// graph, and its file's churn from git; a failing lookup leaves its default.
pub async fn gather_risk_inputs(reference: &str, root: &str, store: &Store) -> Vec<RiskInput> {
    let Some(d) = diff::extract_diff(reference, root) else { return vec![] };
    let symbols = diff::extract_symbols(&d);
    if symbols.is_empty() {
        return vec![];
    }
    let slashed = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
    let builder = Builder::new(store, Some(root), &[]);
    let one = |symbol: String| {
        let builder = &builder;
        let slashed = &slashed;
        async move {
            let (callers, loc, tests) = futures::join!(
                builder.callers_of(&symbol, None),
                builder.resolve_definition(&symbol, None, None),
                impact::find_tests(store, std::slice::from_ref(&symbol), root, 1, &[], None),
            );
            let callers = callers.unwrap_or_default();
            let loc = loc.ok().flatten();
            let file = loc.as_ref().map(|l| l.file.clone()).unwrap_or_default();
            let line = loc.as_ref().map(|l| js::number(Some(&l.line))).unwrap_or(0.0);
            let churn = diff::file_churn(&file, root);
            RiskInput {
                file: if file.is_empty() {
                    "(unindexed)".into()
                } else {
                    file.strip_prefix(slashed.as_str()).unwrap_or(&file).to_string()
                },
                line,
                caller_count: callers.len(),
                has_tests: tests.is_ok_and(|t| !t.is_empty()),
                churn,
                symbol,
            }
        }
    };
    futures::future::join_all(symbols.into_iter().map(one)).await
}

/// `gatherRiskInputs` over a store that does not open: every lookup fails,
/// so each symbol keeps its defaults.
pub fn unopened_risk_inputs(reference: &str, root: &str) -> Vec<RiskInput> {
    let Some(d) = diff::extract_diff(reference, root) else { return vec![] };
    let unindexed = |symbol| RiskInput {
        symbol,
        file: "(unindexed)".into(),
        line: 0.0,
        caller_count: 0,
        has_tests: false,
        // `fileChurn("")`.
        churn: 0.0,
    };
    diff::extract_symbols(&d).into_iter().map(unindexed).collect()
}
