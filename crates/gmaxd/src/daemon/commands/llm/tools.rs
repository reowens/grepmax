//! The `peek`, `impact` and `related` tools of `src/lib/llm/tools.ts`, the 3
//! a review gathers context with. `search` and `trace` serve only
//! `investigate`, which runs in the CLI and MCP processes, not the daemon
//! (`cli::mcp::investigate`).

use super::js;
use crate::store::Store;
use crate::verbs::escape_sql;
use crate::verbs::graph::builder::{Builder, arr, query, rs};
use crate::verbs::graph::impact;
use anyhow::Result;
use indexmap::{IndexMap, IndexSet};
use serde_json::Value;
use std::collections::HashSet;

/// `rel(absPath, root)`.
pub fn rel(abs: &str, root: &str) -> String {
    if abs.starts_with(root) { abs.get(root.len() + 1..).unwrap_or("").to_string() } else { abs.to_string() }
}

/// `Math.min(Math.max(Number(d) || 1, 1), 3)`.
pub fn clamp_depth(d: Option<&Value>) -> i64 {
    let n = js::number(d);
    let n = if n == 0.0 || n.is_nan() { 1.0 } else { n };
    n.clamp(1.0, 3.0) as i64
}

/// A number field plus 1, printed as JavaScript prints it.
fn plus_one(v: &Value) -> String {
    js::number_string(js::number(Some(v)) + 1.0)
}

/// `executeTool(name, args, ctx)`: a failing tool answers `(error: …)`.
pub async fn execute_tool(name: &str, args: &serde_json::Map<String, Value>, store: &Store, root: &str) -> String {
    let out = match name {
        "peek" => peek(args, store, root).await,
        "impact" => impact(args, store, root).await,
        "related" => related(args, store, root).await,
        _ => return format!("(error: unknown tool: {name})"),
    };
    out.unwrap_or_else(|e| format!("(error: {e})"))
}

async fn peek(args: &serde_json::Map<String, Value>, store: &Store, root: &str) -> Result<String> {
    let symbol = if js::truthy(args.get("symbol")) { js::string(args.get("symbol")) } else { String::new() };
    if symbol.is_empty() {
        return Ok("(error: missing symbol)".into());
    }
    let graph = Builder::new(store, Some(root), &[]).build_graph(&symbol, None, None).await?;
    let Some(center) = graph.center else { return Ok("(not found)".into()) };
    let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
    let meta = query(
        store,
        &["is_exported", "start_line", "end_line"],
        &format!(
            "array_contains(defined_symbols, '{}') AND starts_with(path, '{}')",
            escape_sql(&symbol),
            escape_sql(&prefix)
        ),
        Some(1),
    )
    .await?;
    let first = meta.first();
    let exported = first.is_some_and(|r| js::truthy(r.get("is_exported")));
    let line_of = |key: &str| match first {
        Some(r) => {
            let v = r.get(key);
            if js::truthy(v) { js::number(v) } else { 0.0 }
        }
        None => js::number(Some(&center.line)),
    };
    let (start_line, end_line) = (line_of("start_line"), line_of("end_line"));
    let mut sig = "(source not available)".to_string();
    if let Ok(content) = crate::walk::private::read_source(&center.file) {
        let content = String::from_utf8_lossy(&content);
        let file_lines: Vec<&str> = content.split('\n').collect();
        let chunk = js_slice(&file_lines, start_line, end_line + 1.0);
        let mut first_line = None;
        for line in chunk {
            first_line.get_or_insert(*line);
            if line.contains('{') || line.contains("=>") {
                break;
            }
        }
        if let Some(l) = first_line.map(js::trim).filter(|l| !l.is_empty()) {
            sig = l.to_string();
        }
    }
    let mut lines = vec![
        format!(
            "{}\t{}:{}\t{}\t{}",
            center.symbol,
            rel(&center.file, root),
            plus_one(&center.line),
            center.role,
            if exported { "exported" } else { "" }
        ),
        format!("sig: {sig}"),
    ];
    let located = |c: &crate::verbs::graph::builder::Node| {
        if c.file.is_empty() { "(not indexed)".to_string() } else { format!("{}:{}", rel(&c.file, root), plus_one(&c.line)) }
    };
    for c in graph.callers.iter().take(5) {
        lines.push(format!("<- {}\t{}", c.symbol, located(c)));
    }
    if graph.callers.len() > 5 {
        lines.push(format!("<- ... {} more", graph.callers.len() - 5));
    }
    for c in graph.callees.iter().take(8) {
        lines.push(format!("-> {}\t{}", c.symbol, located(c)));
    }
    if graph.callees.len() > 8 {
        lines.push(format!("-> ... {} more", graph.callees.len() - 8));
    }
    Ok(lines.join("\n"))
}

/// `Array.prototype.slice(start, end)` with integral bounds.
fn js_slice<'a, T>(items: &'a [T], start: f64, end: f64) -> &'a [T] {
    let len = items.len() as f64;
    let bound = |v: f64| {
        let v = if v.is_nan() { 0.0 } else { v.trunc() };
        (if v < 0.0 { (len + v).max(0.0) } else { v.min(len) }) as usize
    };
    let (s, e) = (bound(start), bound(end));
    if s >= e { &items[0..0] } else { &items[s..e] }
}

async fn impact(args: &serde_json::Map<String, Value>, store: &Store, root: &str) -> Result<String> {
    let target = if js::truthy(args.get("target")) { js::string(args.get("target")) } else { String::new() };
    if target.is_empty() {
        return Ok("(error: missing target)".into());
    }
    let depth = clamp_depth(args.get("depth"));
    let resolved = impact::resolve_target_symbols(store, &target, root).await?;
    if resolved.symbols.is_empty() {
        return Ok("(not found)".into());
    }
    let exclude: Option<HashSet<String>> =
        resolved.resolved_as_file.then(|| HashSet::from([crate::paths::resolve(root, &target)]));
    let (deps, tests) = futures::join!(
        impact::find_dependents_detailed(store, &resolved.symbols, root, exclude.as_ref(), 10, &[], resolved.families.as_ref()),
        impact::find_tests(store, &resolved.symbols, root, depth, &[], resolved.families.as_ref()),
    );
    let (deps, tests) = (deps?, tests?);
    if deps.is_empty() && tests.is_empty() {
        return Ok("(no impact detected)".into());
    }
    let mut lines = Vec::new();
    for d in &deps {
        lines.push(format!("dep: {}\t{}", rel(&d.file, root), d.symbols.len()));
    }
    for t in &tests {
        let hops = if t.hops == 0 { "direct".to_string() } else { format!("{} hop{}", t.hops, if t.hops > 1 { "s" } else { "" }) };
        lines.push(format!("test: {}:{}\t{}\t{hops}", rel(&t.file, root), js::string(Some(&t.line)), t.symbol));
    }
    Ok(lines.join("\n"))
}

async fn related(args: &serde_json::Map<String, Value>, store: &Store, root: &str) -> Result<String> {
    let file = if js::truthy(args.get("file")) { js::string(args.get("file")) } else { String::new() };
    if file.is_empty() {
        return Ok("(error: missing file)".into());
    }
    let abs = crate::paths::resolve(root, &file);
    let chunks = query(
        store,
        &["defined_symbols", "referenced_symbols", "type_referenced_symbols"],
        &format!("path = '{}'", escape_sql(&abs)),
        None,
    )
    .await?;
    if chunks.is_empty() {
        return Ok("(file not indexed)".into());
    }
    let mut defined: IndexSet<String> = IndexSet::new();
    let mut referenced: IndexSet<String> = IndexSet::new();
    for c in &chunks {
        defined.extend(arr(c, "defined_symbols"));
        referenced.extend(arr(c, "referenced_symbols"));
        referenced.extend(arr(c, "type_referenced_symbols"));
    }
    let mut dep_counts: IndexMap<String, usize> = IndexMap::new();
    for sym in &referenced {
        if defined.contains(sym) {
            continue;
        }
        let rows =
            query(store, &["path"], &format!("array_contains(defined_symbols, '{}')", escape_sql(sym)), Some(3)).await?;
        for row in &rows {
            let p = rs(row, "path");
            if p != abs {
                *dep_counts.entry(p).or_default() += 1;
            }
        }
    }
    let mut rev_counts: IndexMap<String, usize> = IndexMap::new();
    for sym in &defined {
        let e = escape_sql(sym);
        let rows = query(
            store,
            &["path"],
            &format!("(array_contains(referenced_symbols, '{e}') OR array_contains(type_referenced_symbols, '{e}'))"),
            Some(20),
        )
        .await?;
        for row in &rows {
            let p = rs(row, "path");
            if p != abs {
                *rev_counts.entry(p).or_default() += 1;
            }
        }
    }
    let top = |m: IndexMap<String, usize>| {
        let mut v: Vec<(String, usize)> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.truncate(10);
        v
    };
    let (deps, revs) = (top(dep_counts), top(rev_counts));
    if deps.is_empty() && revs.is_empty() {
        return Ok("(none)".into());
    }
    let mut lines = Vec::new();
    for (p, n) in deps {
        lines.push(format!("dep: {}\t{n}", rel(&p, root)));
    }
    for (p, n) in revs {
        lines.push(format!("rev: {}\t{n}", rel(&p, root)));
    }
    Ok(lines.join("\n"))
}
