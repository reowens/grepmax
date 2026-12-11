//! `handleFindTests`, `handleRelatedFiles`, `handleFindSimilar` and
//! `handleSurprisingConnections`: the tools that read one target's tests,
//! its neighboring files, or code near it by embedding.

use super::exec::{self, Exec, StoreCtx, resolve_mcp_project};
use super::graph::{clamp_arg, registered_root, str_arg};
use super::tools::{err, ok, tool_error};
use crate::cli::footer::truthy;
use crate::cli::ipc;
use crate::cli::out::{js_number, to_fixed};
use crate::cli::read::common::{num, s, store_verb};
use crate::cli::read::peek::hop_label_agent;
use crate::cli::read::surprises as surprise;
use crate::cli::store_access::{Failure, js_string};
use crate::daemon::commands::documents::contract::js_number as json_num;
use crate::paths::{ContainOptions, resolve_contained_path};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

/// `p.startsWith(`${root}/`) ? p.slice(root.length + 1) : p`.
pub(super) fn rel(p: &str, root: &str) -> String {
    p.strip_prefix(root).and_then(|r| r.strip_prefix('/')).map_or_else(|| p.to_string(), String::from)
}

/// `s.padEnd(width)`, counted in UTF-16 units as JavaScript counts them.
fn pad_end(s: &str, width: usize) -> String {
    let len = s.encode_utf16().count();
    format!("{s}{}", " ".repeat(width.saturating_sub(len)))
}

pub(super) fn contained(root: &str, target: &str, verify: bool) -> Result<String, Failure> {
    let opts = ContainOptions { verify_existing_target: verify, ..Default::default() };
    resolve_contained_path(root, target, opts).map_err(|e| Failure::Error(e.to_string()))
}

/// `containMcpTarget(root, target)`.
pub(super) fn contain_mcp_target(root: &str, target: &str) -> Result<String, Failure> {
    if target.starts_with('/') || target.contains('/') || target.contains('\\') {
        contained(root, target, false)
    } else {
        Ok(target.to_string())
    }
}

pub(super) fn current_root(ctx: &StoreCtx) -> Option<String> {
    resolve_mcp_project(None, &ctx.root, &ctx.projects).map(|p| p.root().to_string())
}

/// `locateRows(root, {select, matches, limit, scoped})`: one `rows.locate`
/// read, one result array per matcher.
pub(super) fn locate_rows(
    exec: &Exec,
    ctx: &StoreCtx,
    root: &str,
    select: &[&str],
    matches: Vec<Value>,
    limit: Option<u64>,
    scoped: Option<bool>,
) -> Result<Vec<Vec<Value>>, Failure> {
    exec.stage("Locating indexed rows");
    if matches.is_empty() {
        return Ok(vec![]);
    }
    let mut payload = Map::new();
    payload.insert("projectRoot".into(), json!(root));
    payload.insert("scope".into(), exec::project_scope_wire(root));
    payload.insert("select".into(), json!(select));
    payload.insert("matches".into(), Value::Array(matches));
    if let Some(l) = limit {
        payload.insert("limit".into(), json!(l));
    }
    if let Some(sc) = scoped {
        payload.insert("scoped".into(), json!(sc));
    }
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("rows.locate"));
    cmd.extend(payload.clone());
    let cmd = Value::Object(cmd);
    let resp = exec::read_store(
        ctx,
        "locate",
        &mut || ipc::send(&cmd, Some(60_000)),
        &mut || store_verb(&ctx.lancedb_dir, "rows.locate", &payload),
        &mut Ok,
        None,
    )?;
    Ok(resp
        .get("rows")
        .and_then(Value::as_array)
        .map(|groups| groups.iter().map(|g| g.as_array().cloned().unwrap_or_default()).collect())
        .unwrap_or_default())
}

/// `toStringArray(v)`.
pub(super) fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

// ---------- find_tests ----------

/// `handleFindTests`.
pub fn find_tests(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let target = str_arg(args, "target");
    if target.is_empty() {
        return Ok(err("Missing required parameter: target"));
    }
    let depth = clamp_arg(args, "depth", 1.0, 3.0);
    Ok(tests_for(exec, ctx, &target, depth).unwrap_or_else(|f| tool_error("Find tests failed", &f)))
}

fn tests_for(exec: &Exec, ctx: &StoreCtx, target: &str, depth: f64) -> Result<Value, Failure> {
    let Some(root) = current_root(ctx) else {
        return Ok(err("Project not added to gmax yet."));
    };
    let scoped = contain_mcp_target(&root, target)?;
    let mut payload = Map::new();
    payload.insert("target".into(), json!(scoped));
    let resolved = exec::graph_verb(exec, ctx, "graph.resolve", &root, payload)?;
    let symbols: Vec<String> = resolved.get("symbols").and_then(Value::as_array).into_iter().flatten().map(js_string).collect();
    if symbols.is_empty() {
        return Ok(ok(&format!("No symbols found for: {target}"), None));
    }
    let families = resolved.get("symbolFamilies").filter(|f| !f.is_null()).cloned().unwrap_or(Value::Null);
    let mut payload = Map::new();
    payload.insert("symbols".into(), json!(symbols));
    payload.insert("depth".into(), json_num(depth));
    payload.insert("families".into(), families);
    let tests = exec::graph_verb(exec, ctx, "graph.tests", &root, payload)?;
    let hits: Vec<Value> = tests.get("hits").and_then(Value::as_array).cloned().unwrap_or_default();
    if hits.is_empty() {
        return Ok(ok(&format!("No tests found for {target}."), None));
    }
    let lines: Vec<String> = hits
        .iter()
        .map(|t| {
            let hop = hop_label_agent(num(t.get("hops")), truthy(t.get("evidence")));
            format!("{}:{} {} ({hop})", rel(&s(t.get("file")), &root), js_number(num(t.get("line")) + 1.0), s(t.get("symbol")))
        })
        .collect();
    Ok(ok(&format!("Tests for {target}:\n{}", lines.join("\n")), None))
}

// ---------- related_files ----------

/// `handleRelatedFiles`. The path check sits outside the handler's `try`,
/// so its failure is the wrapper's `Tool failed`.
pub fn related_files(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let file = str_arg(args, "file");
    if file.is_empty() {
        return Ok(err("Missing required parameter: file"));
    }
    let limit = clamp_arg(args, "limit", 10.0, 25.0);
    let Some(root) = current_root(ctx) else {
        return Ok(err("Project not added to gmax yet."));
    };
    let abs_path = contained(&root, &file, true)?;
    Ok(related(exec, ctx, &file, &root, &abs_path, limit).unwrap_or_else(|f| tool_error("Related files failed", &f)))
}

fn count_paths(groups: &[Vec<Value>], own: &str) -> IndexMap<String, u64> {
    let mut counts = IndexMap::new();
    for row in groups.iter().flatten() {
        let p = row.get("path").filter(|p| truthy(Some(p))).map(js_string).unwrap_or_default();
        if p != own {
            *counts.entry(p).or_insert(0) += 1;
        }
    }
    counts
}

fn top(counts: IndexMap<String, u64>, limit: f64) -> Vec<(String, u64)> {
    let mut list: Vec<(String, u64)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1));
    list.truncate(limit as usize);
    list
}

fn related(exec: &Exec, ctx: &StoreCtx, file: &str, root: &str, abs_path: &str, limit: f64) -> Result<Value, Failure> {
    // The file's own chunks, unscoped: the file was named explicitly.
    let own = locate_rows(
        exec,
        ctx,
        root,
        &["defined_symbols", "referenced_symbols"],
        vec![json!({"kind": "path", "path": abs_path})],
        None,
        Some(false),
    )?;
    let chunks = own.into_iter().next().unwrap_or_default();
    if chunks.is_empty() {
        return Ok(ok(
            &format!(
                "File not found in index: {file}. Check that the path is relative to the project root. Run `gmax status` to see indexed projects."
            ),
            None,
        ));
    }
    let mut defined = indexmap::IndexSet::new();
    let mut referenced = indexmap::IndexSet::new();
    for chunk in &chunks {
        defined.extend(strings(chunk.get("defined_symbols")));
        referenced.extend(strings(chunk.get("referenced_symbols")));
    }
    let dep_matches = referenced
        .iter()
        .filter(|s| !defined.contains(*s))
        .map(|symbol| json!({"kind": "definedSymbol", "symbol": symbol}))
        .collect();
    let deps = locate_rows(exec, ctx, root, &["path"], dep_matches, Some(3), None)?;
    let rev_matches = defined.iter().map(|symbol| json!({"kind": "referencedSymbol", "symbol": symbol})).collect();
    let revs = locate_rows(exec, ctx, root, &["path"], rev_matches, Some(20), None)?;

    let mut lines = vec![format!("Related files for {file}:\n")];
    section(&mut lines, top(count_paths(&deps, abs_path), limit), root, "Dependencies (files this imports/calls):", "Dependencies: none found");
    lines.push(String::new());
    section(&mut lines, top(count_paths(&revs, abs_path), limit), root, "Dependents (files that call this):", "Dependents: none found");
    Ok(ok(&lines.join("\n"), None))
}

fn section(lines: &mut Vec<String>, list: Vec<(String, u64)>, root: &str, heading: &str, none: &str) {
    if list.is_empty() {
        lines.push(none.to_string());
        return;
    }
    lines.push(heading.to_string());
    for (p, count) in list {
        let plural = if count > 1 { "s" } else { "" };
        lines.push(format!("  {} ({count} shared symbol{plural})", pad_end(&rel(&p, root), 40)));
    }
}

// ---------- find_similar ----------

/// `assertEmbeddingSearchCompatible([proj], storeConfig())`.
pub(super) fn assert_embedding_compatible(ctx: &StoreCtx, root: &str) -> Result<(), Failure> {
    let Some(project) = ctx.projects.iter().find(|p| p.root() == root) else { return Ok(()) };
    let status = crate::generation::project_embedding_status(Some(&project.entry), &ctx.config).map_err(|e| Failure::Error(e.to_string()))?;
    if matches!(status.state, crate::generation::State::Stale) {
        return Err(Failure::Error(format!(
            "embedding generation mismatch for {}; run gmax repair --rebuild to rebuild the whole corpus",
            project.name()
        )));
    }
    Ok(())
}

/// `handleFindSimilar`.
pub fn find_similar(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let target = str_arg(args, "target");
    if target.is_empty() {
        return Ok(err("Missing required parameter: target"));
    }
    let limit = clamp_arg(args, "limit", 5.0, 25.0);
    let threshold = args.get("threshold").and_then(Value::as_f64).filter(|t| !t.is_nan()).unwrap_or(0.0);
    Ok(similar(exec, ctx, &target, limit, threshold).unwrap_or_else(|f| tool_error("Similar search failed", &f)))
}

fn similar(exec: &Exec, ctx: &StoreCtx, target: &str, limit: f64, threshold: f64) -> Result<Value, Failure> {
    let Some(root) = current_root(ctx) else {
        return Ok(err("Project not added to gmax yet."));
    };
    assert_embedding_compatible(ctx, &root)?;
    let is_file = target.contains('/') || (target.contains('.') && !target.contains(' '));
    let mut payload = Map::new();
    payload.insert("projectRoot".into(), json!(root));
    if is_file {
        payload.insert("absPath".into(), json!(contained(&root, target, false)?));
    } else {
        payload.insert("symbol".into(), json!(target));
    }
    payload.insert("scope".into(), exec::project_scope_wire(&root));
    payload.insert("limit".into(), json_num(limit));
    payload.insert("threshold".into(), json_num(threshold));
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("vector.similar"));
    cmd.extend(payload.clone());
    let cmd = Value::Object(cmd);
    let result = exec::read_store(
        ctx,
        "similar",
        &mut || exec::send_mcp_command(exec, &cmd, 60_000),
        &mut || exec::local_store(exec, ctx, "vector.similar", &payload),
        &mut Ok,
        None,
    )?;

    match result.get("status").and_then(Value::as_str) {
        Some("not-found") => {
            let what = if is_file { "File" } else { "Symbol" };
            return Ok(ok(&format!("{what} not found: {target}"), None));
        }
        Some("no-vector") => return Ok(ok("Source chunk has no embedding.", None)),
        _ => {}
    }
    let rows: Vec<Value> = result.get("results").and_then(Value::as_array).cloned().unwrap_or_default();
    if rows.is_empty() {
        return Ok(ok(&format!("No similar code found for {target}."), None));
    }
    let lines: Vec<String> = rows
        .iter()
        .take(limit as usize)
        .map(|r| {
            let sym = r.get("defined_symbols").and_then(|d| d.get(0)).filter(|v| !v.is_null()).map(js_string).unwrap_or_default();
            let role = r.get("role").filter(|v| truthy(Some(v))).map(js_string).unwrap_or_else(|| "IMPL".into());
            format!(
                "{}:{} {sym} [{role}] d={}",
                rel(&s(r.get("path")), &root),
                js_number(num(r.get("start_line")) + 1.0),
                to_fixed(num(r.get("_distance")), 3)
            )
        })
        .collect();
    Ok(ok(&format!("Similar to {target}:\n{}", lines.join("\n")), None))
}

// ---------- surprising_connections ----------

/// `handleSurprisingConnections`.
pub fn surprising_connections(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    if args.get("experimental") != Some(&Value::Bool(true)) {
        return Ok(err("surprising_connections is experimental; pass experimental:true."));
    }
    let Some(root) = registered_root(ctx, args) else {
        return Ok(err("Project not added to gmax yet."));
    };
    let top = clamp_arg(args, "top", 10.0, 100.0);
    let number = |key: &str| args.get(key).and_then(Value::as_f64).filter(|n| *n != 0.0 && !n.is_nan());
    let mut options = Map::new();
    options.insert("sample".into(), json_num(clamp_arg(args, "sample", surprise::DEFAULT_SAMPLE, 10_000.0)));
    options.insert("neighbors".into(), json_num(clamp_arg(args, "neighbors", surprise::DEFAULT_NEIGHBORS, 200.0)));
    options.insert("dirDepth".into(), json_num(clamp_arg(args, "dir_depth", surprise::DEFAULT_DIR_DEPTH, 20.0)));
    options.insert(
        "minSimilarity".into(),
        json_num(number("min_similarity").unwrap_or(surprise::DEFAULT_MIN_SIMILARITY).max(0.0)),
    );
    options.insert("maxRows".into(), json_num(clamp_arg(args, "max_rows", surprise::DEFAULT_MAX_ROWS, surprise::MAX_SURPRISE_ROWS)));
    for (key, arg) in [("includeTests", "include_tests"), ("includeEval", "include_eval"), ("includeGenerated", "include_generated")] {
        options.insert(key.into(), json!(truthy(args.get(arg))));
    }
    for key in ["in", "exclude"] {
        if let Some(Value::String(v)) = args.get(key) {
            options.insert(key.into(), json!([v]));
        }
    }
    let mut payload = Map::new();
    payload.insert("projectRoot".into(), json!(root));
    payload.insert("options".into(), Value::Object(options));
    payload.insert("top".into(), json_num(top));
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("vector.surprises"));
    cmd.extend(payload.clone());
    let cmd = Value::Object(cmd);
    let result = exec::read_store(
        ctx,
        "surprises",
        &mut || exec::send_mcp_command(exec, &cmd, 120_000),
        &mut || exec::local_store(exec, ctx, "vector.surprises", &payload),
        &mut Ok,
        None,
    );
    Ok(match result {
        Ok(r) => ok(&format_surprising_connections(&r, top), None),
        Err(f) => tool_error("Surprising connections failed", &f),
    })
}

/// `formatMcpSurprisingConnections(result, top)`.
fn format_surprising_connections(r: &Value, top: f64) -> String {
    let summary = r.get("summary").unwrap_or(&Value::Null);
    let dir_depth = num(surprise::at(summary, &["options", "dirDepth"]));
    let mut lines = vec![
        [
            "summary".to_string(),
            format!("sampled={}", surprise::text(summary, &["sampledAnchors"])),
            format!("code={}", surprise::text(summary, &["codeRows"])),
            format!("pairs={}", surprise::text(summary, &["acceptedPairs"])),
            format!("file_pairs={}", surprise::text(summary, &["acceptedFilePairs"])),
            format!("score_p90={}", surprise::text(summary, &["actionabilityScore", "p90"])),
        ]
        .join("\t"),
    ];
    let findings: Vec<&Value> = r.get("findings").and_then(Value::as_array).into_iter().flatten().collect();
    for f in findings.iter().take(top as usize) {
        let pair = f.get("representative").unwrap_or(&Value::Null);
        lines.push(
            [
                "surprise".to_string(),
                surprise::fixed3(f, "score"),
                surprise::fixed3(f, "maxSimilarity"),
                surprise::text(f, &["pairCount"]),
                surprise::text(f, &["fileA"]),
                surprise::text(f, &["fileB"]),
                surprise::line_label(pair.get("source").unwrap_or(&Value::Null)),
                surprise::line_label(pair.get("target").unwrap_or(&Value::Null)),
                surprise::joined(f.get("reasons"), ","),
                format!("buckets={}", surprise::finding_bucket_label(f, dir_depth)),
                format!("top_sims={}", surprise::joined(f.get("topSimilarities"), ",")),
                format!("penalties={}", surprise::format_penalty_summary(pair.get("scoreParts"))),
                format!("next={}", surprise::skeleton_hint(f)),
            ]
            .join("\t"),
        );
    }
    if findings.is_empty() {
        lines.push("none".into());
    }
    lines.join("\n")
}
