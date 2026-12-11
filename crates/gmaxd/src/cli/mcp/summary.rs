//! `handleSummarizeDirectory` and `handleSummarizeProject` in
//! `src/commands/mcp.ts`.

use crate::cli::commands::project::{counts, coverage};
use super::exec::{self, Exec, StoreCtx, resolve_mcp_project};
use super::tools::{err, ok, tool_error};
use crate::cli::out::{js_number, js_round};
use crate::cli::project::{pad_end, with_local_store};
use crate::cli::store_access::{Failure, js_string};
use crate::walk::node_path;
use serde_json::{Map, Value, json};

/// `handleSummarizeDirectory`: the summarizer is decommissioned, so after
/// the project and path checks the answer is always that it is unavailable.
pub fn summarize_directory(ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    let Some(project) = resolve_mcp_project(None, &ctx.root, &ctx.projects) else {
        return Ok(err("Project not added to gmax yet."));
    };
    if let Some(Value::String(p)) = args.get("path") {
        crate::paths::resolve_contained_path(project.root(), p, Default::default()).map_err(|e| Failure::Error(e.to_string()))?;
    }
    Ok(ok("Summarization unavailable: the LLM summarizer is deliberately disabled; no summaries were generated.", None))
}

/// `handleSummarizeProject`.
pub fn summarize_project(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    let Some(project) = resolve_mcp_project(args.get("root"), &ctx.root, &ctx.projects) else {
        return Ok(err("Project not added to gmax yet."));
    };
    Ok(overview_text(exec, ctx, project).unwrap_or_else(|f| tool_error("Project summary failed", &f)))
}

fn overview_text(exec: &Exec, ctx: &StoreCtx, project: &exec::Project) -> Result<Value, Failure> {
    let root = project.root().to_string();
    let cmd = json!({"cmd": "rows.project", "projectRoot": root});
    let overview = exec::read_store(
        ctx,
        "project",
        &mut || exec::send_mcp_command(exec, &cmd, 120_000),
        &mut || {
            exec.stage("Reading selected local store");
            with_local_store(&ctx.lancedb_dir, async |store| crate::verbs::rows::run_project(store, &root).await)
        },
        &mut |resp| Ok(resp.get("overview").cloned().unwrap_or(Value::Null)),
        None,
    )?;
    if overview.get("chunks").and_then(Value::as_f64) == Some(0.0) {
        return Ok(ok(&format!("No indexed data found for {root}. Run: gmax index --path {root}"), None));
    }
    let chunks = overview["chunks"].as_f64().unwrap_or(f64::NAN);
    let pct = |count: &Value| js_number(js_round(count.as_f64().unwrap_or(f64::NAN) / chunks * 100.0));
    let list = |k: &str| overview.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let last = match project.raw.get("lastIndexed") {
        None | Some(Value::Null) => "unknown".to_string(),
        Some(v) => js_string(v),
    };

    let mut lines = vec![
        format!("Project: {} ({root})", node_path::basename(&root)),
        format!("Last indexed: {last} • {}", counts(&overview)),
    ];
    if let Some(c) = coverage(&overview) {
        lines.push(format!("Coverage: {c}"));
    }
    lines.push(String::new());
    let langs: Vec<String> = list("extEntries").iter().map(|e| format!("{} ({}%)", js_string(&e[0]), pct(&e[1]))).collect();
    lines.push(format!("Languages: {}", langs.join(", ")));
    lines.push(String::new());
    lines.push("Directory structure:".into());
    for d in list("dirEntries") {
        lines.push(format!("  {} ({} files, {} chunks)", pad_end(&js_string(&d[0]), 25), js_string(&d[1]["files"]), js_string(&d[1]["chunks"])));
    }
    lines.push(String::new());
    let roles: Vec<String> = list("roleEntries").iter().map(|r| format!("{}% {}", pct(&r[1]), js_string(&r[0]))).collect();
    lines.push(format!("Roles: {}", roles.join(", ")));
    lines.push(String::new());
    let symbols = list("topSymbols");
    if !symbols.is_empty() {
        lines.push("Key symbols (by reference count):".into());
        for x in &symbols {
            lines.push(format!("  {} (referenced {}x)", pad_end(&js_string(&x[0]), 25), js_string(&x[1])));
        }
        lines.push(String::new());
    }
    let entries = list("entryPoints");
    if !entries.is_empty() {
        lines.push("Entry points (exported orchestration):".into());
        for e in &entries {
            lines.push(format!("  {} {}", pad_end(&js_string(&e["symbol"]), 25), js_string(&e["path"])));
        }
    }
    Ok(ok(&lines.join("\n"), None))
}

