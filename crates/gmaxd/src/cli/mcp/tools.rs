//! The ported tools behind `tool()`'s wrapper in `src/commands/mcp.ts`,
//! and `list_projects` (`handleListProjects`).

use super::exec::{self, Exec, Project, StoreCtx, resolve_mcp_project};
use super::{audit, graph, impact, peek, reads, symbols, trace};
use super::{context, summary};
use super::files;
use super::history;
use super::{investigate, review};
use super::semantic;
use super::status;
use crate::cli::home::global_root;
use crate::cli::store_access::{Failure, js_string};
use crate::walk::node_path;
use serde_json::{Map, Value, json};

/// The tools this server answers; every other one is not ported yet.
pub const PORTED: &[&str] = &[
    "list_projects",
    "code_skeleton",
    "extract_symbol",
    "trace_calls",
    "get_neighbors",
    "find_paths",
    "subgraph_for_files",
    "peek_symbol",
    "list_symbols",
    "dead",
    "audit",
    "impact_analysis",
    "summarize_directory",
    "summarize_project",
    "build_context",
    "find_tests",
    "related_files",
    "find_similar",
    "surprising_connections",
    "recent_changes",
    "diff_changes",
    "index_status",
    "investigate",
    "review_commit",
    "review_report",
    "review_risk",
    "semantic_search",
];

/// `ok(text, structuredContent)`.
pub fn ok(text: &str, structured: Option<Value>) -> Value {
    let mut r = json!({"content": [{"type": "text", "text": text}]});
    if let Some(s) = structured {
        r["structuredContent"] = s;
    }
    r
}

/// `err(text)`.
pub fn err(text: &str) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": true})
}

/// `toolError(prefix, e)`: a store-access refusal passes through verbatim.
pub fn tool_error(prefix: &str, f: &Failure) -> Value {
    match f {
        Failure::Refused(m) => err(m),
        Failure::Error(m) => err(&format!("{prefix}: {m}")),
    }
}

/// `tool(name, ...)`'s handler wrapper: the `root` argument picks the
/// store context, then the handler runs as one `Starting <name>` stage. A
/// cancel before the handler resolves fails the call with its reason, logged
/// against `target` (`checkMcpCancellation` first, and `mcpOperation`'s
/// checks around the stage).
pub fn call(name: &str, mut args: Map<String, Value>, exec: &Exec) -> Value {
    let start = std::time::Instant::now();
    let cwd = crate::cli::home::cwd();
    if !args.contains_key("root") && crate::walk::private::blocked(&cwd) {
        return err(crate::walk::private::READ_REFUSAL);
    }
    let project_root = crate::cli::project::find_project_root(&cwd);
    let mut target = project_root.clone();
    if let Err(e) = exec.check() {
        return failed(name, &args, start, &e, &target);
    }
    if let Some(Value::String(r)) = args.get("root") {
        let raw = crate::rank::js_trim(r);
        if !raw.is_empty() {
            if node_path::is_absolute(raw) || raw.contains(node_path::sep()) {
                target = node_path::resolve(raw);
            } else {
                let mut projects = match exec::list_projects(&global_root()) {
                    Ok(p) => p,
                    Err(e) => return failed(name, &args, start, &e, &target),
                };
                let inventory = match exec::store_inventory() {
                    Ok(stores) => stores,
                    Err(e) => return err(&format!("Tool failed: {e}")),
                };
                projects.extend(inventory.into_iter().flat_map(|s| s.projects));
                let mut unique: Vec<Project> = vec![];
                for p in projects {
                    if !unique.iter().any(|u| u.root() == p.root()) {
                        unique.push(p);
                    }
                }
                match resolve_mcp_project(Some(&json!(raw)), &project_root, &unique) {
                    Some(p) => target = p.root().to_string(),
                    None => return err(&format!("Unknown or ambiguous registered project: {raw}. Use list_projects or an exact root.")),
                }
            }
        }
    }
    let mut ctx = match exec::store_context(&target) {
        Ok(c) => c,
        Err(e) => return failed(name, &args, start, &e, &target),
    };
    if let Some(requested) = args.get("root").cloned() {
        let Some(selected) = resolve_mcp_project(Some(&requested), &ctx.root, &ctx.projects).map(|p| p.root().to_string()) else {
            return err(&format!(
                "Unknown registered project: {}. Use list_projects to select a project name or exact root.",
                js_string(&requested)
            ));
        };
        args.insert("root".into(), json!(selected));
        ctx.root = selected;
    }
    if let Err(e) = exec.check() {
        return failed(name, &args, start, &e, &target);
    }
    exec.stage(&format!("Starting {name}"));
    let result = match name {
        "list_projects" => list_projects(&ctx, &args),
        "code_skeleton" => reads::code_skeleton(exec, &ctx, &args),
        "extract_symbol" => reads::extract_symbol(exec, &ctx, &args),
        "trace_calls" => trace::trace_calls(exec, &ctx, &args),
        "get_neighbors" => graph::get_neighbors(exec, &ctx, &args),
        "find_paths" => graph::find_paths(exec, &ctx, &args),
        "subgraph_for_files" => graph::subgraph_for_files(exec, &ctx, &args),
        "peek_symbol" => peek::peek_symbol(exec, &ctx, &args),
        "list_symbols" => symbols::list_symbols(exec, &ctx, &args),
        "dead" => symbols::dead(exec, &ctx, &args),
        "audit" => audit::audit(exec, &ctx, &args),
        "impact_analysis" => impact::impact_analysis(exec, &ctx, &args),
        "summarize_directory" => summary::summarize_directory(&ctx, &args),
        "summarize_project" => summary::summarize_project(exec, &ctx, &args),
        "build_context" => context::build_context(exec, &ctx, &args),
        "find_tests" => files::find_tests(exec, &ctx, &args),
        "related_files" => files::related_files(exec, &ctx, &args),
        "find_similar" => files::find_similar(exec, &ctx, &args),
        "surprising_connections" => files::surprising_connections(exec, &ctx, &args),
        "recent_changes" => history::recent_changes(exec, &ctx, &args),
        "diff_changes" => history::diff_changes(exec, &ctx, &args),
        "index_status" => status::index_status(exec, &ctx, &args),
        "investigate" => investigate::investigate(exec, &ctx, &args),
        "review_commit" => review::review_commit(exec, &ctx, &args),
        "review_report" => review::review_report(&ctx, &args),
        "review_risk" => review::review_risk(exec, &ctx, &args),
        "semantic_search" => semantic::semantic_search(exec, &ctx, &args),
        other => unreachable!("{other} is not a ported tool"),
    };
    if let Err(e) = exec.check() {
        return failed(name, &args, start, &e, &target);
    }
    let result = result.unwrap_or_else(|f| tool_error("Tool failed", &f));
    exec::log_tool_call(name, &args, start, &result, &ctx.root);
    result
}

fn failed(name: &str, args: &Map<String, Value>, start: std::time::Instant, message: &str, root: &str) -> Value {
    let result = err(&format!("Tool failed: {message}"));
    if !matches!(message, crate::storage::REFUSAL | crate::storage::ROUTE_ERROR | crate::walk::private::READ_REFUSAL) {
        exec::log_tool_call(name, args, start, &result, root);
    }
    result
}

/// `handleListProjects`.
fn list_projects(ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    Ok(list_projects_text(ctx, args).unwrap_or_else(|m| err(&format!("Listing projects failed: {m}"))))
}

fn list_projects_text(ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, String> {
    let inventory = if args.contains_key("root") { vec![] } else { exec::store_inventory()? };
    let mut projects: Vec<&Project> = ctx.projects.iter().collect();
    projects.extend(inventory.iter().filter(|s| s.home != ctx.home).flat_map(|s| s.projects.iter()));
    if projects.is_empty() && inventory.is_empty() {
        return Ok(ok("No projects indexed yet. Ask the person before indexing a repo with `gmax add`.", None));
    }
    let current = resolve_mcp_project(None, &ctx.root, &ctx.projects).map(|p| p.name().to_string());
    let mut lines = vec![];
    for p in &projects {
        let here = if current.as_deref() == Some(p.name()) { " (current)" } else { "" };
        let chunks = match p.raw.get("chunkCount") {
            Some(Value::Number(n)) => format!("\t({} chunks)", crate::cli::out::js_number(n.as_f64().unwrap_or(0.0))),
            _ => String::new(),
        };
        let matching = inventory.iter().find(|s| s.projects.iter().any(|q| q.root() == p.root()));
        let config = match matching {
            Some(s) => crate::generation::config::read_global_config(std::path::Path::new(&s.home)),
            None => ctx.config.clone(),
        };
        let state = crate::generation::project_embedding_status(Some(&p.entry), &config).map_err(|e| e.to_string())?.state;
        let status = p.raw.get("status").map(js_string).unwrap_or_else(|| "undefined".into());
        lines.push(format!("{}{here}\t{}\t{status}\tembedding={}{chunks}", p.name(), p.root(), state.as_str()));
    }
    let stores: String = inventory
        .iter()
        .filter(|s| s.state != "mounted")
        .map(|s| format!("\nStore {}: {}{}", s.home, s.state, s.error.as_ref().map(|e| format!(" — {e}")).unwrap_or_default()))
        .collect();
    Ok(ok(
        &format!(
            "{} indexed project(s). Pass a name to semantic_search via projects:\"name\", or use scope:\"all\".\n\n{}{stores}",
            projects.len(),
            lines.join("\n")
        ),
        None,
    ))
}
