//! `handleBuildContext` in `src/commands/mcp.ts`: a token-budgeted topic
//! summary over the daemon's `search` verb, else searched in this process
//! (`exec::in_process_search`).

use super::exec::{self, Exec, StoreCtx, resolve_mcp_project};
use super::tools::{err, ok, tool_error};
use crate::cli::footer::truthy;
use crate::cli::out::js_number;
use crate::cli::read::common::{contained_file, num, read_utf8};
use crate::cli::read::context::{estimate_tokens, rel, slice_bounds};
use crate::cli::read::search_libs::pack_by_budget;
use crate::cli::store_access::{Failure, js_string};
use serde_json::{Map, Value, json};

/// With no daemon the topic is embedded in this process; Node's worker
/// stands in only where `embed_local` cannot (another model tier or mode, no
/// ONNX Runtime or models, a limit it cannot carry).
const NO_DAEMON: &str =
    "gmax: build_context without the daemon is not ported to the Rust MCP server for this embedding setup; set GMAX_RUST_MCP=0 to use Node's";

/// `Number(v) || fallback`.
fn number_or(v: Option<&Value>, fallback: f64) -> f64 {
    let n = v.map_or(f64::NAN, |v| num(Some(v)));
    if n.is_nan() || n == 0.0 { fallback } else { n }
}

/// The first of `values` that is neither missing nor null (`??`).
fn nullish<'a>(values: impl IntoIterator<Item = Option<&'a Value>>) -> Option<&'a Value> {
    values.into_iter().flatten().find(|v| !v.is_null())
}

/// `searchResultPath(r)`.
pub(super) fn result_path(r: &Value) -> String {
    nullish([r.get("path"), r.get("metadata").and_then(|m| m.get("path"))]).map(js_string).unwrap_or_default()
}

/// `searchResultStartLine(r)`.
pub(super) fn start_line(r: &Value) -> f64 {
    let meta = r.get("generated_metadata").and_then(|m| m.get("start_line"));
    nullish([r.get("startLine"), r.get("start_line"), meta]).map_or(0.0, |v| num(Some(v)))
}

/// `searchResultEndLine(r, fallbackStart)`.
pub(super) fn end_line(r: &Value, fallback: f64) -> f64 {
    let meta = r.get("generated_metadata").and_then(|m| m.get("end_line"));
    nullish([r.get("endLine"), r.get("end_line"), meta]).map_or(fallback, |v| num(Some(v)))
}

/// `toStringArray(r.defined_symbols)?.[0] ?? ""`.
fn first_symbol(r: &Value) -> String {
    let symbols = r.get("defined_symbols").and_then(Value::as_array);
    symbols.and_then(|a| a.iter().find_map(Value::as_str)).unwrap_or("").to_string()
}

/// A whole number goes on the wire as an integer, as JSON.stringify writes it.
fn wire_number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9e15 { json!(n as i64) } else { json!(n) }
}

/// `handleBuildContext`.
pub fn build_context(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let topic = match args.get("topic") {
        Some(v) if truthy(Some(v)) => js_string(v),
        _ => String::new(),
    };
    if topic.is_empty() {
        return Ok(err("Missing required parameter: topic"));
    }
    let budget = number_or(args.get("budget"), 4000.0).max(500.0);
    let limit = number_or(args.get("limit"), 10.0).max(1.0).min(25.0);
    Ok(context(exec, ctx, &topic, budget, limit).unwrap_or_else(|f| tool_error("Context generation failed", &f)))
}

fn context(exec: &Exec, ctx: &StoreCtx, topic: &str, budget: f64, limit: f64) -> Result<Value, Failure> {
    let Some(project) = resolve_mcp_project(None, &ctx.root, &ctx.projects) else {
        return Ok(err("Project not added to gmax yet."));
    };
    let root = project.root().to_string();
    // assertEmbeddingSearchCompatible([proj], storeConfig())
    let status = crate::generation::project_embedding_status(Some(&project.entry), &ctx.config).map_err(|e| Failure::Error(e.to_string()))?;
    if matches!(status.state, crate::generation::State::Stale) {
        return Err(Failure::Error(format!(
            "embedding generation mismatch for {}; run gmax repair --rebuild to rebuild the whole corpus",
            project.name()
        )));
    }
    let rerank = std::env::var("GMAX_RERANK").as_deref() == Ok("1");
    let cmd = json!({
        "cmd": "search",
        "projectRoot": root,
        "query": topic,
        "limit": wire_number(limit),
        "filters": {},
        "pathPrefix": root,
        "rerank": rerank,
    });
    let data = exec::read_store(
        ctx,
        "search",
        &mut || exec::send_mcp_command(exec, &cmd, 60_000),
        &mut || exec::in_process_search(exec, ctx, &root, topic, limit, rerank),
        &mut |resp| Ok(Some(resp.get("data").and_then(Value::as_array).cloned().unwrap_or_default())),
        Some(&search_error),
    )?;
    let Some(data) = data else { return Ok(err(NO_DAEMON)) };
    if data.is_empty() {
        return Ok(ok(&format!("No results found for \"{topic}\"."), None));
    }

    let mut sections = vec![];
    let ep_lines = data.iter().take(5).map(|r| {
        let role = r.get("role").filter(|v| truthy(Some(v))).map_or_else(|| "IMPL".to_string(), js_string);
        format!("{}:{} {} [{role}]", rel(&root, &result_path(r)), js_number(start_line(r) + 1.0), first_symbol(r))
    });
    // Reserve the footer and its separator before packing any content.
    let b = js_number(budget);
    let content_budget = budget - estimate_tokens(&format!("\n\n(~{b}/{b} tokens)"));
    let mut ep_section = "## Entry Points".to_string();
    for line in ep_lines {
        let candidate = format!("{ep_section}\n{line}");
        if estimate_tokens(&candidate) <= content_budget {
            ep_section = candidate;
        }
    }
    let mut tokens_used = estimate_tokens(&ep_section);
    sections.push(ep_section);

    let blobs: Vec<Option<String>> = data.iter().take(3).map(|r| body_blob(&root, r)).collect();
    let candidates: Vec<(f64, f64)> = blobs
        .iter()
        .enumerate()
        .map(|(i, blob)| (blob.as_ref().map_or(f64::INFINITY, |b| estimate_tokens(&format!("\n{b}"))), (blobs.len() - i) as f64))
        .collect();
    // packByBudget(..., {atLeastOne: false}): the forced pick is the only
    // one over the budget, so drop it.
    let room = content_budget - tokens_used;
    let packed = pack_by_budget(&candidates, room);
    if packed.tokens_used <= room {
        for i in packed.selected {
            sections.push(blobs[i].clone().unwrap_or_default());
        }
        tokens_used += packed.tokens_used;
    }
    sections.push(format!("\n(~{}/{b} tokens)", js_number(tokens_used)));
    Ok(ok(&sections.join("\n"), None))
}

/// `searchStore`'s `daemonErrorMessage`: the error and hint that are
/// non-empty strings, joined.
pub(super) fn search_error(resp: &Value) -> String {
    let parts: Vec<&str> = [resp.get("error"), resp.get("hint")].into_iter().flatten().filter_map(Value::as_str).filter(|s| !s.is_empty()).collect();
    if parts.is_empty() { "daemon search failed".into() } else { parts.join(": ") }
}

/// One body blob: the chunk's lines under a header; `None` when the file is
/// outside the root or unreadable.
fn body_blob(root: &str, r: &Value) -> Option<String> {
    let abs = result_path(r);
    let start = start_line(r);
    let end = end_line(r, start);
    let source = contained_file(root, &abs).ok()?;
    let content = read_utf8(&source)?;
    let lines: Vec<&str> = content.split('\n').collect();
    let (a, z) = slice_bounds(lines.len(), start, end + 1.0);
    Some(format!("\n--- {}:{} {} ---\n{}", rel(root, &abs), js_number(start + 1.0), first_symbol(r), lines[a..z].join("\n")))
}
