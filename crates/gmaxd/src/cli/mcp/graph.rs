//! `handleGetNeighbors`, `handleFindPaths` and `handleSubgraphForFiles`:
//! the graph verbs over the whole project, formatted as MCP text.

use super::exec::{self, Exec, StoreCtx, resolve_mcp_project};
use super::tools::{err, ok, tool_error};
use crate::cli::out::js_number;
use crate::cli::read::common::graph_work_note;
use crate::cli::store_access::{Failure, js_string};
use crate::daemon::commands::documents::contract::js_number as num;
use serde_json::{Map, Value, json};

/// `String(args.key || "")` for a string argument.
pub(super) fn str_arg(args: &Map<String, Value>, key: &str) -> String {
    args.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// `Math.min(Math.max(Number(v) || fallback, 1), max)`.
pub(super) fn clamp_arg(args: &Map<String, Value>, key: &str, fallback: f64, max: f64) -> f64 {
    let n = args.get(key).and_then(Value::as_f64).filter(|n| *n != 0.0 && !n.is_nan()).unwrap_or(fallback);
    n.max(1.0).min(max)
}

/// `p.startsWith(root) ? p.slice(root.length + 1) : p`.
pub(super) fn rel(p: &str, root: &str) -> String {
    match p.strip_prefix(root) {
        Some(rest) => rest.chars().skip(1).collect(),
        None => p.to_string(),
    }
}

fn arr(v: Option<&Value>) -> Vec<Value> {
    v.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `resolveRegisteredProject(args.root)`'s root, or `None` when no project
/// covers it.
pub(super) fn registered_root(ctx: &StoreCtx, args: &Map<String, Value>) -> Option<String> {
    resolve_mcp_project(args.get("root"), &ctx.root, &ctx.projects).map(|p| p.root().to_string())
}

fn direction(args: &Map<String, Value>) -> &'static str {
    if args.get("direction") == Some(&json!("callers")) { "callers" } else { "callees" }
}

/// `handleGetNeighbors`.
pub fn get_neighbors(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let symbol = str_arg(args, "symbol");
    if symbol.is_empty() {
        return Ok(err("Missing required parameter: symbol"));
    }
    let direction = direction(args);
    let max_hops = clamp_arg(args, "max_hops", 2.0, 5.0);
    let Some(root) = registered_root(ctx, args) else { return Ok(err("Project not added to gmax yet.")) };
    let mut payload = Map::new();
    payload.insert("symbol".into(), json!(symbol));
    payload.insert("direction".into(), json!(direction));
    payload.insert("maxHops".into(), num(max_hops));
    let resp = match exec::graph_verb(exec, ctx, "graph.neighbors", &root, payload) {
        Ok(r) => r,
        Err(f) => return Ok(tool_error("get_neighbors failed", &f)),
    };
    let hits = arr(resp.get("hits"));
    let work = resp.get("work");
    let hops = js_number(max_hops);
    if hits.is_empty() {
        return Ok(ok(&format!("No {direction} returned for '{symbol}' within {hops} hop(s). {}", graph_work_note(work)), None));
    }
    let mut lines = vec![format!("{direction} of {symbol} (≤{hops} hops, {} found):", hits.len())];
    for h in hits.iter().take(100) {
        let loc = match h.get("file").filter(|f| crate::cli::footer::truthy(Some(f))) {
            Some(f) => format!(" {}:{}", rel(&js_string(f), &root), js_number(h.get("line").and_then(Value::as_f64).unwrap_or(0.0) + 1.0)),
            None => " (location unavailable)".into(),
        };
        let field = |k: &str| h.get(k).map(js_string).unwrap_or_else(|| "undefined".into());
        lines.push(format!("  [{}h] {}{loc}", field("hops"), field("symbol")));
    }
    if hits.len() > 100 {
        lines.push(format!("  … and {} more", hits.len() - 100));
    }
    lines.push(graph_work_note(work));
    Ok(ok(&lines.join("\n"), None))
}

/// `handleFindPaths`.
pub fn find_paths(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let from = str_arg(args, "from");
    let to = str_arg(args, "to");
    if from.is_empty() || to.is_empty() {
        return Ok(err("Missing required parameters: from and to"));
    }
    let direction = direction(args);
    let max_hops = clamp_arg(args, "max_hops", 6.0, 10.0);
    let Some(root) = registered_root(ctx, args) else { return Ok(err("Project not added to gmax yet.")) };
    let mut payload = Map::new();
    payload.insert("from".into(), json!(from));
    payload.insert("to".into(), json!(to));
    payload.insert("direction".into(), json!(direction));
    payload.insert("maxHops".into(), num(max_hops));
    let resp = match exec::graph_verb(exec, ctx, "graph.paths", &root, payload) {
        Ok(r) => r,
        Err(f) => return Ok(tool_error("find_paths failed", &f)),
    };
    let work = resp.get("work");
    let Some(path) = resp.get("path").and_then(Value::as_array) else {
        return Ok(ok(
            &format!(
                "No {direction} path from '{from}' to '{to}' was returned within {} hops. {}",
                js_number(max_hops),
                graph_work_note(work)
            ),
            None,
        ));
    };
    let arrow = if direction == "callees" { " → " } else { " ← " };
    let hops = path.len() as i64 - 1;
    let joined = path.iter().map(js_string).collect::<Vec<_>>().join(arrow);
    let plural = if hops == 1 { "" } else { "s" };
    Ok(ok(&format!("Path ({hops} hop{plural}): {joined}\n{}", graph_work_note(work)), None))
}

/// `handleSubgraphForFiles`.
pub fn subgraph_for_files(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let files_in: Vec<String> = arr(args.get("files")).iter().map(js_string).filter(|f| !f.is_empty()).collect();
    if files_in.is_empty() {
        return Ok(err("Missing required parameter: files (non-empty array)"));
    }
    let Some(root) = registered_root(ctx, args) else { return Ok(err("Project not added to gmax yet.")) };
    Ok(subgraph(exec, ctx, &root, &files_in).unwrap_or_else(|f| tool_error("subgraph_for_files failed", &f)))
}

fn subgraph(exec: &Exec, ctx: &StoreCtx, root: &str, files_in: &[String]) -> Result<Value, Failure> {
    let opts = || crate::paths::ContainOptions { verify_existing_target: true, ..Default::default() };
    let abs = files_in
        .iter()
        .map(|f| crate::paths::resolve_contained_path(root, f, opts()).map_err(|e| Failure::Error(e.to_string())))
        .collect::<Result<Vec<_>, _>>()?;
    let mut payload = Map::new();
    payload.insert("files".into(), json!(abs));
    let resp = exec::graph_verb(exec, ctx, "graph.subgraph", root, payload)?;
    let sg = resp.get("subgraph").cloned().unwrap_or(Value::Null);
    let strings = |k: &str| arr(sg.get(k)).iter().map(js_string).collect::<Vec<_>>();
    let (files, symbols, external) = (strings("files"), strings("symbols"), strings("externalDeps"));
    let edges = arr(sg.get("internalEdges"));
    if symbols.is_empty() {
        return Ok(ok(&format!("No indexed symbols found in: {}. Check the paths and `gmax status`.", files_in.join(", ")), None));
    }
    let cap = |a: &[String], n: usize| {
        if a.len() > n { format!("{} … (+{})", a[..n].join(", "), a.len() - n) } else { a.join(", ") }
    };
    let mut lines = vec![
        format!(
            "Subgraph for {} file(s): {} symbols, {} internal edges, {} external deps",
            files.len(),
            symbols.len(),
            edges.len(),
            external.len()
        ),
        format!("Files: {}", files.iter().map(|f| rel(f, root)).collect::<Vec<_>>().join(", ")),
        String::new(),
        format!("Symbols: {}", cap(&symbols, 50)),
        String::new(),
        "Internal edges:".into(),
    ];
    let field = |e: &Value, k: &str| e.get(k).map(js_string).unwrap_or_else(|| "undefined".into());
    for e in edges.iter().take(80) {
        lines.push(format!("  {} → {}", field(e, "from"), field(e, "to")));
    }
    if edges.is_empty() {
        lines.push("  none".into());
    }
    if edges.len() > 80 {
        lines.push(format!("  … and {} more", edges.len() - 80));
    }
    lines.push(String::new());
    let deps = cap(&external, 50);
    lines.push(format!("External deps: {}", if deps.is_empty() { "none" } else { &deps }));
    Ok(ok(&lines.join("\n"), None))
}
