//! `handleReviewCommit`, `handleReviewReport` and `handleReviewRisk`: a
//! commit reviewed by the local model (`reviewCommit`, run here as the
//! daemon's port runs it, over the store this process opens), the
//! project's review report (`gmax review report`'s reading), and the
//! diff's symbols ranked by the graph's risk facts.

use super::exec::{self, Exec, StoreCtx};
use super::tools::{err, ok, tool_error};
use crate::cli::admin::jsobj::js_pretty;
use crate::cli::admin::review::{read_report, report_text};
use crate::cli::embed_local;
use crate::cli::home::global_root;
use crate::cli::project::{ensure_project_paths, with_local_store};
use crate::cli::store_access::{Failure, js_string};
use crate::daemon::commands::llm::config::get_llm_config;
use crate::daemon::commands::llm::{diff, js, review, risk};
use serde_json::{Map, Value, json};

/// `String(args.key || fallback)`.
fn arg_or(args: &Map<String, Value>, key: &str, fallback: &str) -> String {
    if js::truthy(args.get(key)) { js::string(args.get(key)) } else { fallback.into() }
}

/// The model tools' opening: the daemon must answer `ping`, then start (or
/// adopt) the LLM server on `llm-start`. `Some` is the refusal.
pub fn llm_unavailable(exec: &Exec) -> Option<Value> {
    let running = js::truthy(exec::send_mcp_command(exec, &json!({"cmd": "ping"}), 2_000).get("ok"));
    if !running {
        return Some(err("LLM server not available. Run `gmax llm on && gmax llm start`."));
    }
    let resp = exec::send_mcp_command(exec, &json!({"cmd": "llm-start"}), 90_000);
    if js::truthy(resp.get("ok")) {
        return None;
    }
    Some(err(&format!("LLM server not available: {}. Run `gmax llm on && gmax llm start`.", js::string(resp.get("error")))))
}

/// A runtime for model calls made with no store open.
pub fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?)
}

/// `handleReviewCommit`.
pub fn review_commit(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    let commit = arg_or(args, "commit", "HEAD");
    exec::check_cancellation()?;
    if let Some(refusal) = llm_unavailable(exec) {
        return Ok(refusal);
    }
    Ok(match run_review(exec, &commit, &ctx.root) {
        Ok(text) => ok(&text, None),
        Err(message) => err(&format!("Review failed: {message}")),
    })
}

/// `reviewCommit` and the result's text. An empty diff answers before the
/// store opens or the model's settings are read; a store that does not
/// open leaves the review without graph context, as Node's failed context
/// gathering does.
fn run_review(exec: &Exec, commit: &str, root: &str) -> Result<String, String> {
    let clean = |commit: &str, duration: f64| format!("Clean commit ({commit}) — no issues found in {}s.", js::number_string(duration));
    if diff::extract_diff(commit, root).is_none() {
        return Ok(clean(commit, 0.0));
    }
    let config = get_llm_config().map_err(|e| e.to_string())?;
    let home = global_root();
    let lancedb = ensure_project_paths(root).lancedb_dir;
    // `new Searcher(vectorDb)` comes first in the context gathering, and a
    // quarantined host's pool refuses it: the review goes on without context.
    let opened = match embed_local::spawn_denied() {
        Some(denied) => Err(Failure::Error(denied)),
        None => with_local_store(&lancedb, async |store| {
            Ok(exec::cancellable(exec, review::review_commit(Some(store), &home, &config, commit, root)).await)
        }),
    };
    let reviewed = match opened {
        Ok(r) => r,
        Err(_) => {
            let rt = runtime().map_err(|e| e.to_string())?;
            rt.block_on(exec::cancellable(exec, review::review_commit(None, &home, &config, commit, root)))
        }
    };
    let rev = reviewed.map_err(|f| f.message().to_string())?.map_err(|e| e.to_string())?;
    if rev.clean {
        return Ok(clean(&rev.commit, rev.duration));
    }
    let entry = read_report(root).and_then(|r| r.get("reviews").and_then(Value::as_array).and_then(|a| {
        a.iter().find(|e| e.get("commit") == Some(&json!(rev.commit))).cloned()
    }));
    let findings = entry.and_then(|e| e.get("findings").filter(|f| !f.is_null()).cloned()).unwrap_or(json!([]));
    Ok(js_pretty(&json!({"commit": rev.commit, "findings": findings, "duration": js::json_number(rev.duration)})))
}

/// `handleReviewReport`.
pub fn review_report(ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    Ok(match report_text(read_report(&ctx.root), js::truthy(args.get("json"))) {
        Ok(text) => ok(&text, None),
        Err(message) => err(&format!("Report failed: {message}")),
    })
}

/// `handleReviewRisk`: the diff from git here, the graph's facts (callers,
/// definition, tests) from the daemon or the selected store, churn from git.
pub fn review_risk(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let commit = arg_or(args, "commit", "HEAD");
    let root = ctx.root.clone();
    let symbols = diff::extract_diff(&commit, &root).map(|d| diff::extract_symbols(&d)).unwrap_or_default();
    if symbols.is_empty() {
        return Ok(ok("(no changed symbols in this diff)", None));
    }
    let mut payload = Map::new();
    payload.insert("symbols".into(), json!(symbols));
    let resp = match exec::graph_verb(exec, ctx, "graph.risk", &root, payload) {
        Ok(r) => r,
        Err(f) => return Ok(tool_error("Risk ranking failed", &f)),
    };
    let facts = resp.get("facts").and_then(Value::as_array).cloned().unwrap_or_default();
    let prefix = if root.ends_with('/') { root.clone() } else { format!("{root}/") };
    let inputs = facts
        .iter()
        .map(|fact| {
            let file = fact.get("file").filter(|f| js::truthy(Some(f))).map(js_string);
            risk::RiskInput {
                symbol: js::string(fact.get("symbol")),
                file: match &file {
                    Some(f) => f.strip_prefix(&prefix).unwrap_or(f).to_string(),
                    None => "(unindexed)".into(),
                },
                line: js::number(fact.get("line")),
                caller_count: fact.get("callerCount").and_then(Value::as_u64).unwrap_or(0) as usize,
                has_tests: js::truthy(fact.get("hasTests")),
                churn: diff::file_churn(file.as_deref().unwrap_or(""), &root),
            }
        })
        .collect();
    let rows = risk::compute_risk_table(inputs);
    Ok(if rows.is_empty() {
        ok("(no changed symbols in this diff)", None)
    } else {
        ok(&risk::format_risk_table(&rows, true), None)
    })
}
