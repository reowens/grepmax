//! `handleSemanticSearch` in `src/commands/mcp.ts`: the daemon's `search`
//! (or `search-v2` across projects), else searched in this process
//! (`exec::local_search`), then MCP's pointer or detail text with the
//! `structuredContent` matches. Node's worker stands in only where
//! `embed_local` cannot embed with no daemon, and a `name_pattern` outside
//! what Rust's regex reads as JavaScript does is not ported either.

use super::context::{end_line, result_path, search_error, start_line};
use super::exec::{self, Exec, StoreCtx, resolve_mcp_project};
use super::graph::{clamp_arg, rel};
use super::tools::{err, ok, tool_error};
use crate::cli::footer::{format_index_state_footer, truthy};
use crate::cli::out::js_number;
use crate::cli::read::common::{contained_file, read_utf8, resolve_scope};
use crate::cli::read::peek::js_slice;
use crate::cli::read::search::{cross_project_scope, js_compatible_pattern};
use crate::cli::read::search_format::{doc_status_tag, format_agent_search_results, js_prefix};
use crate::cli::read::search_libs::extract_imports;
use crate::cli::store_access::{Failure, js_string};
use crate::daemon::commands::documents::contract::js_number as wire;
use crate::rank::js_trim;
use crate::walk::node_path;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

fn not_ported(what: &str) -> Value {
    err(&format!("gmax: semantic_search {what} is not ported to the Rust MCP server; unset GMAX_RUST_MCP to use Node's"))
}

/// `isExplicitCrossProjectSearch(args)`.
fn search_all(args: &Map<String, Value>) -> bool {
    let set = |k: &str| args.get(k).and_then(Value::as_str).is_some_and(|s| !js_trim(s).is_empty());
    args.get("scope") == Some(&json!("all")) || set("projects") || set("exclude_projects")
}

fn str_opt<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// `typeof args[key] === "number" ? args[key] : 0`.
fn number_arg(args: &Map<String, Value>, key: &str) -> f64 {
    args.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// JavaScript's `Math.max` and `Math.min`: NaN in, NaN out.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}

fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}

/// `chunkAbsPath(chunk)`: `path || metadata.path || ""`.
fn chunk_abs_path(r: &Value) -> String {
    let p = r.get("path").filter(|v| truthy(Some(v))).or_else(|| r.get("metadata").and_then(|m| m.get("path")).filter(|v| truthy(Some(v))));
    p.map(js_string).unwrap_or_default()
}

/// `toStringArray(a ?? b)`.
fn string_array(r: &Value, a: &str, b: &str) -> Vec<String> {
    let v = r.get(a).filter(|v| !v.is_null()).or_else(|| r.get(b));
    match v {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(String::from).collect(),
        _ => vec![],
    }
}

/// `chunkSymbols(chunk)`.
fn chunk_symbols(r: &Value) -> Vec<String> {
    string_array(r, "definedSymbols", "defined_symbols")
}

/// `new RegExp(namePattern, "i")`, `None` where JavaScript throws and the
/// filter is skipped; `Err` for a pattern Rust may read otherwise.
fn name_regex(pattern: &str) -> Result<Option<fancy_regex::Regex>, ()> {
    if pattern.is_empty() {
        return Ok(None);
    }
    if !js_compatible_pattern(pattern) {
        return Err(());
    }
    match fancy_regex::Regex::new(&format!("(?i){pattern}")) {
        Ok(re) => Ok(Some(re)),
        Err(_) if js_rejects(pattern) => Ok(None),
        Err(_) => Err(()),
    }
}

/// Whether JavaScript's `RegExp` throws for a pattern Rust also refused:
/// a group left open or closed twice, an open class, a trailing backslash
/// or a quantifier with nothing to repeat at the start.
fn js_rejects(pattern: &str) -> bool {
    let (mut depth, mut class, mut escaped) = (0i32, false, false);
    for c in pattern.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' if !class => class = true,
            ']' if class => class = false,
            '(' if !class => depth += 1,
            ')' if !class => {
                depth -= 1;
                if depth < 0 {
                    return true;
                }
            }
            _ => {}
        }
    }
    depth != 0 || class || escaped || pattern.starts_with(['*', '+', '?'])
}

fn name_matches(regex: Option<&fancy_regex::Regex>, symbols: &[String]) -> bool {
    regex.is_none_or(|re| symbols.iter().any(|s| re.is_match(s).unwrap_or(false)))
}

/// `resolveMcpSourceFile(roots, candidate)`.
fn source_file(roots: &[String], candidate: &str) -> Option<String> {
    roots.iter().find_map(|root| contained_file(root, candidate).ok())
}

/// `searchStore`'s answer: its rows and warnings.
struct Found {
    data: Vec<Value>,
    warnings: Vec<String>,
}

/// `handleSemanticSearch`.
pub fn semantic_search(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    let query = match args.get("query") {
        Some(v) if truthy(Some(v)) => js_string(v),
        _ => String::new(),
    };
    if query.is_empty() {
        return Ok(err("Missing required parameter: query"));
    }
    let all = search_all(args);
    let limit = clamp_arg(args, "limit", 3.0, 50.0);
    let proj = resolve_mcp_project(args.get("root"), &ctx.root, &ctx.projects);
    let resolved_root = proj.map_or_else(|| ctx.root.clone(), |p| p.root().to_string());

    if all && (args.contains_key("root") || args.contains_key("path") || args.contains_key("exclude")) {
        return Ok(err("root, path, and exclude are single-project filters; omit them for cross-project search."));
    }
    if !all {
        let Some(proj) = proj else {
            if matches!(args.get("root"), Some(Value::String(_))) {
                return Ok(err("Project not added to gmax yet. Ask the person before indexing it with `gmax add`."));
            }
            let indexed = ctx
                .projects
                .iter()
                .filter(|p| {
                    let count = p.raw.get("chunkCount").filter(|v| !v.is_null()).map_or(0.0, |v| crate::cli::read::common::num(Some(v)));
                    p.raw.get("status") != Some(&json!("pending")) && count > 0.0
                })
                .count();
            if indexed == 0 {
                return Ok(err("No indexed projects yet. Ask the person before indexing a repo with `gmax add`."));
            }
            let here = crate::cli::project::find_project_root(&crate::cli::home::cwd());
            return Ok(err(&format!(
                "{}/ isn't an indexed gmax project. Pass scope:\"all\" to search all {indexed} indexed project(s), projects:\"name\" to target specific ones, or cd into an indexed project.",
                node_path::basename(&here)
            )));
        };
        if proj.raw.get("status") == Some(&json!("pending")) || proj.raw.get("chunkCount") == Some(&json!(0)) {
            return Ok(err("Project not indexed yet. It is registered; search works once indexing finishes (see `gmax status`)."));
        }
        exec::ensure_watcher(ctx, Some(&resolved_root));
    }
    Ok(search(exec, ctx, args, &query, all, limit, &resolved_root).unwrap_or_else(|f| tool_error("Search failed", &f)))
}

fn search(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>, query: &str, all: bool, limit: f64, root: &str) -> Result<Value, Failure> {
    let mut path_prefix = None;
    let mut filters = Map::new();
    let mut scope = None;
    if !all {
        let list = |k: &str| str_opt(args, k).map(|s| vec![s.to_string()]).unwrap_or_default();
        let s = resolve_scope(root, None, &list("path"), &list("exclude")).map_err(|e| Failure::Error(e.to_string()))?;
        path_prefix = Some(s.path_prefix.clone());
        scope = Some(s);
    }
    for (arg, key) in [("file", "file"), ("language", "language"), ("role", "role")] {
        if let Some(v) = str_opt(args, arg).filter(|v| !v.is_empty()) {
            filters.insert(key.into(), json!(v));
        }
    }
    if all {
        let projects = str_opt(args, "projects").filter(|p| !p.is_empty());
        let registered: Vec<_> = ctx.projects.iter().map(|p| p.entry.clone()).collect();
        let cross = cross_project_scope(projects, str_opt(args, "exclude_projects"), &registered);
        if cross.roots.is_empty() {
            return Ok(err("No matching indexed projects."));
        }
        filters.insert("projectRoots".into(), json!(cross.roots.iter().map(|r| &r.0).collect::<Vec<_>>()));
    } else if let Some(s) = &scope {
        if !s.in_prefixes.is_empty() {
            filters.insert("inPrefixes".into(), json!(s.in_prefixes));
        }
        if !s.exclude_prefixes.is_empty() {
            filters.insert("excludePrefixes".into(), json!(s.exclude_prefixes));
        }
    }
    let allowed: Vec<String> = match filters.get("projectRoots") {
        Some(Value::Array(roots)) => roots.iter().filter_map(Value::as_str).map(String::from).collect(),
        _ if all => vec![],
        _ => vec![root.to_string()],
    };

    // assertEmbeddingSearchCompatible over the selected projects.
    let mut stale = vec![];
    for p in ctx.projects.iter().filter(|p| allowed.iter().any(|r| r == p.root())) {
        let status = crate::generation::project_embedding_status(Some(&p.entry), &ctx.config).map_err(|e| Failure::Error(e.to_string()))?;
        if matches!(status.state, crate::generation::State::Stale) {
            stale.push(p.name().to_string());
        }
    }
    if !stale.is_empty() {
        return Err(Failure::Error(format!(
            "embedding generation mismatch for {}; run gmax repair --rebuild to rebuild the whole corpus",
            stale.join(", ")
        )));
    }

    let seed_list = |key: &str| -> Option<Vec<String>> {
        let items: Vec<String> = str_opt(args, key).unwrap_or("").split(',').map(|s| js_trim(s).to_string()).filter(|s| !s.is_empty()).collect();
        (!items.is_empty()).then_some(items)
    };
    let (seed_files, seed_symbols) = (seed_list("seed_files"), seed_list("seed_symbols"));
    let seeds = (seed_files.is_some() || seed_symbols.is_some()).then(|| {
        let mut m = Map::new();
        if let Some(f) = seed_files {
            m.insert("files".into(), json!(f));
        }
        if let Some(s) = seed_symbols {
            m.insert("symbols".into(), json!(s));
        }
        Value::Object(m)
    });
    let filters = (!filters.is_empty()).then_some(Value::Object(filters));
    let rerank = std::env::var("GMAX_RERANK").as_deref() == Ok("1");
    let history = args.get("history") == Some(&Value::Bool(true));

    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!(if all { "search-v2" } else { "search" }));
    cmd.insert("projectRoot".into(), json!(root));
    cmd.insert("query".into(), json!(query));
    cmd.insert("limit".into(), wire(limit));
    if let Some(f) = &filters {
        cmd.insert("filters".into(), f.clone());
    }
    if let Some(p) = &path_prefix {
        cmd.insert("pathPrefix".into(), json!(p));
    }
    cmd.insert("rerank".into(), json!(rerank));
    if let Some(s) = &seeds {
        cmd.insert("seeds".into(), s.clone());
    }
    cmd.insert("history".into(), json!(history));
    let cmd = Value::Object(cmd);

    let mut in_process = || {
        let opts = crate::search::SearchOptions {
            rerank,
            explain: false,
            diagnostics: false,
            max_per_file: None,
            history,
            project_root: Some(root.to_string()),
            seeds: crate::seed::build_seed_context(seeds.as_ref()).map_err(Failure::Error)?,
            debug_stages: false,
        };
        let found = exec::local_search(exec, ctx, query, limit, opts, filters.as_ref(), path_prefix.as_deref())?;
        Ok(found.map(|r| Found { data: r.data, warnings: r.warnings }))
    };
    let mut render = |resp: Value| {
        let mut warnings: Vec<String> = resp.get("warnings").and_then(Value::as_array).map(|w| w.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default();
        if let Some(health) = format_index_state_footer(resp.get("indexState"), true) {
            warnings.push(health);
        }
        Ok(Some(Found { data: resp.get("data").and_then(Value::as_array).cloned().unwrap_or_default(), warnings }))
    };
    let found = exec::read_store(ctx, "search", &mut || exec::send_mcp_command(exec, &cmd, 60_000), &mut in_process, &mut render, Some(&search_error))?;
    let Some(Found { data, warnings }) = found else { return Ok(not_ported("without the daemon for this embedding setup")) };
    let data: Vec<Value> = data
        .into_iter()
        .filter(|r| {
            let candidate = chunk_abs_path(r);
            !candidate.is_empty() && allowed.iter().any(|root| node_path::is_path_within(root, &candidate))
        })
        .collect();
    let notes: Vec<&String> = warnings.iter().filter(|w| !w.is_empty()).collect();
    let structured = |matches: &[&Value]| structured_search(query, &allowed, &notes, matches);
    let prefix_notes = |body: &str| {
        if notes.is_empty() { body.to_string() } else { format!("{}\n\n{body}", notes.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n")) }
    };
    if data.is_empty() {
        return Ok(ok(
            &prefix_notes("No matches found. Try broadening your query, using fewer keywords, or check `gmax status` to verify the project is indexed."),
            Some(structured(&[])),
        ));
    }

    let min_score = number_arg(args, "min_score");
    let max_per_file = number_arg(args, "max_per_file");
    let detail = str_opt(args, "detail").unwrap_or("pointer");
    let include_imports = truthy(args.get("include_imports"));
    let mode = str_opt(args, "mode").unwrap_or("default");
    let Ok(regex) = name_regex(str_opt(args, "name_pattern").unwrap_or("")) else {
        return Ok(not_ported("with a name_pattern outside the patterns Rust reads as JavaScript does"));
    };
    let mut imports: HashMap<String, String> = HashMap::new();
    let mut imports_for = |abs: &str| -> String {
        if !include_imports || abs.is_empty() {
            return String::new();
        }
        let Some(source) = source_file(&allowed, abs) else { return String::new() };
        imports.entry(abs.to_string()).or_insert_with(|| extract_imports(&source)).clone()
    };

    if detail == "pointer" && mode != "symbol" {
        // filterMcpSearchResults
        let mut counts: HashMap<String, f64> = HashMap::new();
        let kept: Vec<&Value> = data
            .iter()
            .filter(|r| min_score <= 0.0 || r.get("score").and_then(Value::as_f64).is_none_or(|s| s >= min_score))
            .filter(|r| {
                if max_per_file <= 0.0 {
                    return true;
                }
                let count = counts.entry(chunk_abs_path(r)).or_insert(0.0);
                if *count >= max_per_file {
                    return false;
                }
                *count += 1.0;
                true
            })
            .filter(|r| name_matches(regex.as_ref(), &chunk_symbols(r)))
            .collect();
        let rows: Vec<Value> = kept.iter().map(|r| (*r).clone()).collect();
        let hook: Option<&mut dyn FnMut(&str) -> String> = if include_imports { Some(&mut imports_for) } else { None };
        let output = format_agent_search_results(&rows, root, query, false, hook);
        return Ok(ok(&prefix_notes(&output), Some(structured(&kept))));
    }

    let context_n = args.get("context_lines").and_then(Value::as_f64).map_or(0.0, |n| n.clamp(0.0, 20.0));
    let mut results: Vec<(&Value, String, String, f64, Vec<String>)> = data
        .iter()
        .map(|r| {
            let abs = result_path(r);
            let text = result_text(r, &abs, root, detail, context_n, &allowed, include_imports, &mut imports_for);
            let score = r.get("score").and_then(Value::as_f64).unwrap_or(0.0);
            (r, abs, text, score, string_array(r, "definedSymbols", "defined_symbols"))
        })
        .collect();
    if min_score > 0.0 {
        results.retain(|r| r.3 >= min_score);
    }
    if max_per_file > 0.0 {
        let mut counts: HashMap<String, f64> = HashMap::new();
        results.retain(|r| {
            let count = counts.entry(r.1.clone()).or_insert(0.0);
            if *count >= max_per_file {
                return false;
            }
            *count += 1.0;
            true
        });
    }
    results.retain(|r| name_matches(regex.as_ref(), &r.4));
    let mut output = results.iter().map(|r| r.2.as_str()).collect::<Vec<_>>().join("\n\n");
    if mode == "symbol"
        && !all
        && let Some(graph) = call_graph(exec, ctx, root, query)
    {
        output.push_str(&format!("\n{graph}"));
    }
    let rows: Vec<&Value> = results.iter().map(|r| r.0).collect();
    Ok(ok(&prefix_notes(&output), Some(structured(&rows))))
}

/// One result's text in the `code`, `full` and symbol views.
#[allow(clippy::too_many_arguments)]
fn result_text(
    r: &Value,
    abs: &str,
    root: &str,
    detail: &str,
    context_n: f64,
    allowed: &[String],
    include_imports: bool,
    imports_for: &mut dyn FnMut(&str) -> String,
) -> String {
    let rel_path = rel(abs, root);
    let start = start_line(r);
    let end = end_line(r, start);
    let defs = string_array(r, "definedSymbols", "defined_symbols");
    let refs = string_array(r, "referenced_symbols", "referencedSymbols");
    let symbol = defs.first().filter(|s| !s.is_empty()).cloned().unwrap_or_else(|| "(anonymous)".into());
    let role = match r.get("role") {
        None | Some(Value::Null) => "IMPL".to_string(),
        Some(v) => js_prefix(&js_string(v), 4).to_uppercase(),
    };
    let exported = if truthy(r.get("is_exported")) { "exported " } else { "" };
    let complexity = match r.get("complexity").and_then(Value::as_f64) {
        Some(c) if c > 0.0 => format!(" C:{}", js_number((c + 0.5).floor())),
        _ => String::new(),
    };
    let parent = r.get("parent_symbol").filter(|v| truthy(Some(v))).map(|v| format!("parent:{} ", js_string(v))).unwrap_or_default();
    let calls = if refs.is_empty() { String::new() } else { format!("calls:{}", refs.iter().take(8).cloned().collect::<Vec<_>>().join(",")) };
    let line1 = format!(
        "{symbol} [{exported}{role}{complexity}]{} {rel_path}:{}-{}",
        doc_status_tag(r.get("docStatus")),
        js_number(start + 1.0),
        js_number(end + 1.0)
    );
    let summary = r.get("summary").filter(|v| truthy(Some(v))).map(|v| format!("  {}", js_string(v))).unwrap_or_default();
    let line2 = if parent.is_empty() && calls.is_empty() { String::new() } else { format!("  {parent}{calls}") };

    let mut snippet = String::new();
    if detail == "code" || detail == "full" {
        if context_n > 0.0
            && !abs.is_empty()
            && let Some(content) = source_file(allowed, abs).and_then(|p| read_utf8(&p))
        {
            let lines: Vec<&str> = content.split('\n').collect();
            let from = js_max(0.0, start - context_n);
            let to = js_min(lines.len() as f64, end + 1.0 + context_n);
            let shown: Vec<String> =
                js_slice(&lines, from, to).iter().enumerate().map(|(i, l)| format!("{}│{l}", js_number(from + i as f64 + 1.0))).collect();
            snippet = format!("\n{}", shown.join("\n"));
        }
        if snippet.is_empty() {
            let raw = ["content", "text"].iter().find_map(|k| r.get(*k).and_then(Value::as_str)).unwrap_or("");
            let all_lines: Vec<&str> = raw.split('\n').collect();
            let shown = if detail == "full" { &all_lines[..] } else { &all_lines[..all_lines.len().min(4)] };
            let shown: Vec<String> = shown.iter().enumerate().map(|(i, l)| format!("{}│{l}", js_number(start + i as f64 + 1.0))).collect();
            snippet = format!("\n{}", shown.join("\n"));
        }
    }
    let mut text = line1;
    if !summary.is_empty() {
        text.push_str(&format!("\n{summary}"));
    }
    if !line2.is_empty() {
        text.push_str(&format!("\n{line2}"));
    }
    text.push_str(&snippet);
    if include_imports && !abs.is_empty() {
        let imports = imports_for(abs);
        if !imports.is_empty() {
            text = format!("imports:\n{imports}\n\n{text}");
        }
    }
    text
}

/// `structuredSearch(matches)`.
fn structured_search(query: &str, roots: &[String], warnings: &[&String], matches: &[&Value]) -> Value {
    let matches: Vec<Value> = matches
        .iter()
        .map(|r| {
            let start = start_line(r);
            json!({
                "path": chunk_abs_path(r),
                "startLine": wire(start + 1.0),
                "endLine": wire(end_line(r, start) + 1.0),
                "symbols": chunk_symbols(r),
                "role": r.get("role").filter(|v| !v.is_null()).map_or_else(|| "IMPLEMENTATION".to_string(), js_string),
                "docStatus": r.get("docStatus").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
                "score": r.get("score").and_then(Value::as_f64).filter(|s| s.is_finite()).map_or(Value::Null, wire),
            })
        })
        .collect();
    json!({"schemaVersion": 1, "query": query, "roots": roots, "warnings": warnings, "matches": matches})
}

/// Symbol mode's `--- Call graph ---` block over `peekSymbolGraph(root,
/// query, 1)`; `None` when the graph has no center or the read fails.
fn call_graph(exec: &Exec, ctx: &StoreCtx, root: &str, query: &str) -> Option<String> {
    let mut payload = Map::new();
    payload.insert("target".into(), json!(query));
    payload.insert("depth".into(), json!(1));
    payload.insert("includeTests".into(), json!(false));
    let resp = exec::graph_verb(exec, ctx, "graph.peek", root, payload).ok()?;
    let graph = resp.get("peek")?.get("graph")?;
    let center = graph.get("center").filter(|c| truthy(Some(c)))?;
    let at = |v: &Value| -> Option<String> {
        let file = v.get("file")?.as_str()?;
        Some(format!("{}:{}", rel(file, root), js_number(crate::cli::read::common::num(v.get("line")) + 1.0)))
    };
    let s = |v: &Value, k: &str| crate::cli::read::common::s(v.get(k));
    let mut lines = vec![String::new(), "--- Call graph ---".to_string(), format!("{} [{}] {}", s(center, "symbol"), s(center, "role"), at(center)?)];
    let callers = graph.get("callers")?.as_array()?;
    if !callers.is_empty() {
        lines.push("Callers:".into());
        for caller in callers {
            lines.push(format!("  <- {} {}", s(caller, "symbol"), at(caller)?));
        }
    }
    let callees = graph.get("callees")?.as_array()?;
    if !callees.is_empty() {
        lines.push("Calls:".into());
        for callee in callees.iter().take(15) {
            if truthy(callee.get("file")) {
                lines.push(format!("  -> {} {}", s(callee, "symbol"), at(callee)?));
            } else {
                let why = if callee.get("resolution") == Some(&json!("ambiguous-member")) { "receiver unresolved" } else { "not indexed" };
                lines.push(format!("  -> {} ({why})", s(callee, "symbol")));
            }
        }
    }
    Some(lines.join("\n"))
}
