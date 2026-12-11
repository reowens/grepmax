//! `src/commands/project.ts`.

use super::flag;
use crate::cli::footer::truthy;
use crate::cli::ipc;
use crate::cli::out::{error, js_round, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, format_cli_error_guidance, list_raw, pad_end, resolve_root_or_exit, with_local_store};
use crate::cli::store_access::{Failure, StoreRead, js_string, report_refusal, with_store_read};
use crate::walk::node_path;
use serde_json::{Value, json};

pub fn run(inv: &Invocation) -> i32 {
    match summary(inv) {
        Ok(code) => code,
        Err(f) => {
            if !report_refusal(&f) {
                error(&format!("Project summary failed: {}", format_cli_error_guidance(f.message())));
            }
            if matches!(f, Failure::Refused(_)) { 2 } else { 1 }
        }
    }
}

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v.get(k).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn s(v: &Value) -> String {
    js_string(v)
}

/// `projectCounts(overview)`.
pub(crate) fn counts(o: &Value) -> String {
    let q = if truthy(o.get("sampled")) { "sampled " } else { "" };
    format!("{} {q}chunks • {} {q}files", s(&o["chunks"]), s(&o["files"]))
}

/// `projectCoverageNotice(overview)`.
pub(crate) fn coverage(o: &Value) -> Option<String> {
    if !truthy(o.get("sampled")) {
        return None;
    }
    let total = match o.get("totalChunks") {
        None => "total chunk count unavailable".to_string(),
        Some(t) => format!("{} total chunks", s(t)),
    };
    Some(format!(
        "partial: {} sampled chunks, {} sampled files; {total}; all breakdowns below describe the sample",
        s(&o["chunks"]),
        s(&o["files"])
    ))
}

fn percent(count: &Value, chunks: f64) -> String {
    crate::cli::out::js_number(js_round(count.as_f64().unwrap_or(f64::NAN) / chunks * 100.0))
}

fn summary(inv: &Invocation) -> Result<i32, Failure> {
    let Some(resolved) = resolve_root_or_exit(super::opt_str(inv, "root")) else { return Ok(1) };
    let root = find_project_root(&resolved);
    let name = node_path::basename(&root).to_string();
    let paths = ensure_project_paths(&root);

    let overview = with_store_read(
        "project",
        StoreRead {
            daemon: &mut || ipc::send(&json!({"cmd": "rows.project", "projectRoot": root}), Some(120_000)),
            render: &mut |resp| Ok(resp.get("overview").cloned().unwrap_or(Value::Null)),
            in_process: &mut || with_local_store(&paths.lancedb_dir, async |store| crate::verbs::rows::run_project(store, &root).await),
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: false,
        },
    )?;

    if overview.get("chunks").and_then(Value::as_f64) == Some(0.0) {
        log(&format!("No indexed data found for {root}. Run: gmax index --path {root}"));
        return Ok(1);
    }
    let raw = list_raw()?;
    let last = raw
        .iter()
        .find(|p| p.get("root").and_then(Value::as_str) == Some(root.as_str()))
        .and_then(|p| p.get("lastIndexed"))
        .filter(|v| !v.is_null())
        .map_or_else(|| "unknown".to_string(), s);
    let chunks = overview["chunks"].as_f64().unwrap_or(f64::NAN);
    let ext = arr(&overview, "extEntries");
    let dirs = arr(&overview, "dirEntries");
    let roles = arr(&overview, "roleEntries");
    let symbols = arr(&overview, "topSymbols");
    let entries = arr(&overview, "entryPoints");
    let cov = coverage(&overview);

    if flag(inv, "agent") {
        log(&format!("name\t{name}"));
        log(&format!("root\t{root}"));
        if let Some(c) = &cov {
            log(&format!("coverage\t{c}"));
        }
        log(&format!("chunks\t{}", s(&overview["chunks"])));
        log(&format!("files\t{}", s(&overview["files"])));
        log(&format!("last_indexed\t{last}"));
        log(&format!("languages\t{}", ext.iter().map(|e| s(&e[0])).collect::<Vec<_>>().join(",")));
        log(&format!("top_dirs\t{}", dirs.iter().take(8).map(|d| s(&d[0])).collect::<Vec<_>>().join(",")));
        if !symbols.is_empty() {
            log(&format!("key_symbols\t{}", symbols.iter().map(|x| s(&x[0])).collect::<Vec<_>>().join(",")));
        }
        if !entries.is_empty() {
            log(&format!("entry_points\t{}", entries.iter().map(|e| s(&e["symbol"])).collect::<Vec<_>>().join(",")));
        }
        return Ok(0);
    }

    log(&format!("Project: {name} ({root})"));
    log(&format!("Last indexed: {last} • {}\n", counts(&overview)));
    if let Some(c) = &cov {
        log(&format!("Coverage: {c}\n"));
    }
    log(&format!(
        "Languages: {}\n",
        ext.iter().map(|e| format!("{} ({}%)", s(&e[0]), percent(&e[1], chunks))).collect::<Vec<_>>().join(", ")
    ));
    log("Directory structure:");
    for d in &dirs {
        log(&format!("  {} ({} files, {} chunks)", pad_end(&s(&d[0]), 25), s(&d[1]["files"]), s(&d[1]["chunks"])));
    }
    log(&format!(
        "\nRoles: {}\n",
        roles.iter().map(|r| format!("{}% {}", percent(&r[1], chunks), s(&r[0]))).collect::<Vec<_>>().join(", ")
    ));
    if !symbols.is_empty() {
        log("Key symbols (by reference count):");
        for x in &symbols {
            log(&format!("  {} (referenced {}x)", pad_end(&s(&x[0]), 25), s(&x[1])));
        }
    }
    if !entries.is_empty() {
        log("\nEntry points (exported orchestration):");
        for e in &entries {
            log(&format!("  {} {}", pad_end(&s(&e["symbol"]), 25), s(&e["path"])));
        }
    }
    Ok(0)
}
