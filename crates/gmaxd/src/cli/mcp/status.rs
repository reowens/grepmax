//! `handleIndexStatus`: the repo context, the store's totals summed per
//! project (`indexTotals`), the embedding identity, the watcher and the last
//! compaction, as text and as `structuredContent`.

use super::exec::{self, Exec, StoreCtx, resolve_mcp_project};
use super::tools::{ok, tool_error};
use crate::cli::footer::{format_index_state_footer, format_watch_queue, truthy};
use crate::cli::home::global_root;
use crate::cli::out::js_number;
use crate::cli::repo_status::{Audience, format_repo_context, read_repo_status};
use crate::cli::store_access::{Failure, js_string};
use crate::daemon::commands::documents::contract::js_number as num;
use crate::lease::{Options, StoreLease};
use crate::walk::node_path;
use serde_json::{Map, Value, json};

/// `handleIndexStatus`.
pub fn index_status(exec: &Exec, ctx: &StoreCtx, _args: &Map<String, Value>) -> Result<Value, Failure> {
    Ok(status(exec, ctx).unwrap_or_else(|f| tool_error("Status check failed", &f)))
}

fn status(exec: &Exec, ctx: &StoreCtx) -> Result<Value, Failure> {
    let current = resolve_mcp_project(None, &ctx.root, &ctx.projects);
    let identity = crate::generation::project_embedding_status(current.map(|p| &p.entry), &ctx.config).map_err(|e| Failure::Error(e.to_string()))?;
    let (chunks, files) = index_totals(exec, ctx)?;

    let daemon = if ctx.secondary {
        json!({"ok": true, "projects": []})
    } else {
        exec::check_cancellation()?;
        exec.stage("Daemon: status");
        exec::check_cancellation()?;
        exec::send(&json!({"cmd": "status"}), None)
    };
    let daemon_ok = truthy(daemon.get("ok"));
    let daemon_project = daemon
        .get("projects")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|p| current.is_some_and(|c| p.get("root") == Some(&json!(c.root()))));
    // Only use the registry when no daemon answered.
    let watcher = if daemon_ok { None } else { watcher_covering(&ctx.root) };
    let project_status = |p: &Value| p.get("status").filter(|v| !v.is_null()).map(js_string);
    let index_state = daemon_project.and_then(|p| p.get("indexState")).filter(|v| !v.is_null());

    let mut watcher_line = "Watcher: not running".to_string();
    if let Some(w) = &watcher {
        let status = w.status.clone().unwrap_or_else(|| "unknown".into());
        let reindex = w
            .last_reindex
            .filter(|t| *t != 0.0 && !t.is_nan())
            .map(|t| format!("last reindex: {}m ago", js_number(js_round((now_ms() - t) / 60_000.0))))
            .unwrap_or_default();
        watcher_line = format!(
            "Watcher: {status} ({}/){}",
            node_path::basename(&w.project_root),
            if reindex.is_empty() { String::new() } else { format!(" {reindex}") }
        );
        if status == "syncing" {
            watcher_line.push_str(" — search results may be incomplete");
        }
    }
    if let Some(p) = daemon_project {
        let root = p.get("root").map(js_string).unwrap_or_default();
        watcher_line = format!("Watcher: {} ({}/)", project_status(p).unwrap_or_else(|| "unknown".into()), node_path::basename(&root));
        if let Some(health) = format_index_state_footer(index_state, true) {
            watcher_line.push_str(&format!("\n{health}"));
        }
        if let Some(q) = index_state.and_then(|s| s.get("queue")).filter(|q| truthy(Some(q))) {
            watcher_line.push_str(&format!("\nQueue: {}", format_watch_queue(q)));
        }
    }

    let compaction = parse_compaction(daemon.get("compaction"));
    let label = |g: &crate::generation::Generation| {
        let fp: String = String::from_utf16_lossy(&g.fingerprint.encode_utf16().take(12).collect::<Vec<u16>>());
        format!("{} {}d [{fp}]", g.identity.tier, js_number(g.identity.vector_dim))
    };
    let embed_mode = js_string(&crate::cli::commands::embed_mode(&ctx.config));
    let last_indexed = current.and_then(|p| p.raw.get("lastIndexed")).filter(|v| truthy(Some(v))).map(|v| format!("Last indexed: {}", js_string(v)));
    let lines: Vec<String> = [
        Some(format_repo_context(&read_repo_status(Some(&ctx.root)), Audience::Full)),
        Some(format!("Index: {} ({} chunks, {} files)", ctx.lancedb_dir, js_number(chunks), js_number(files))),
        Some(format!("Configured embedding: {} ({embed_mode})", label(&identity.configured))),
        Some(match &identity.built {
            Some(b) => format!("Built embedding: {} ({})", label(b), identity.state.as_str()),
            None => "Built embedding: unbuilt".into(),
        }),
        last_indexed,
        Some(watcher_line),
        compaction.as_ref().map(format_compaction_status),
        Some(format!("Projects: {} indexed (call list_projects for names + per-project chunk counts)", ctx.projects.len())),
    ]
    .into_iter()
    .flatten()
    .filter(|l| !l.is_empty())
    .collect();

    let generation = |g: &crate::generation::Generation| {
        json!({"tier": g.identity.tier, "vectorDim": num(g.identity.vector_dim), "fingerprint": g.fingerprint})
    };
    let watcher_status = daemon_project
        .and_then(project_status)
        .or_else(|| watcher.as_ref().and_then(|w| w.status.clone()))
        .unwrap_or_else(|| if ctx.secondary || !daemon_ok { "unobserved".into() } else { "not_running".into() });
    let structured = json!({
        "schemaVersion": 1,
        "root": ctx.root,
        "store": ctx.lancedb_dir,
        "secondary": ctx.secondary,
        "chunks": num(chunks),
        "files": num(files),
        "projects": ctx.projects.len(),
        "embedding": {
            "state": identity.state.as_str(),
            "migration": index_state.and_then(|s| s.get("migration")).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
            "configured": generation(&identity.configured),
            "built": identity.built.as_ref().map_or(Value::Null, generation),
        },
        "watcher": {
            "status": watcher_status,
            "indexState": index_state.cloned().unwrap_or(Value::Null),
        },
        "compaction": compaction.map_or(Value::Null, Value::Object),
    });
    Ok(ok(&lines.join("\n"), Some(structured)))
}

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// `Math.round(x)`: halves round up.
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

// ---------- indexTotals ----------

/// `indexTotals(projects)`: `project-stats` per project, summed; a failed
/// project adds nothing, and a cancel stops the loop at the next project.
fn index_totals(exec: &Exec, ctx: &StoreCtx) -> Result<(f64, f64), Failure> {
    let (mut chunks, mut files) = (0.0, 0.0);
    for p in &ctx.projects {
        exec::check_cancellation()?;
        let root = p.root().to_string();
        let cmd = json!({"cmd": "project-stats", "root": root});
        let number = |resp: &Value, k: &str| resp.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let totals = exec::read_store(
            ctx,
            "project-stats",
            &mut || exec::send_mcp_command(exec, &cmd, 30_000),
            &mut || {
                exec::local_stage(exec)?;
                local_totals(&ctx.lancedb_dir, &root).map_err(Failure::from)
            },
            &mut |resp| Ok((number(&resp, "chunks"), number(&resp, "files"))),
            None,
        )
        .unwrap_or((0.0, 0.0));
        chunks += totals.0;
        files += totals.1;
    }
    Ok((chunks, files))
}

/// `countRowsForPath(prefix)` and `countDistinctFilesForPath(prefix)` over
/// the selected store, under a shared lease.
fn local_totals(lancedb_dir: &str, root: &str) -> anyhow::Result<(f64, f64)> {
    let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let mut lease = StoreLease::acquire_shared(Options::new(lancedb_dir).role("gmax"))?;
    let result = rt.block_on(async {
        let db = crate::write::table::WriteTable::connect(lancedb_dir).await?;
        let table = db.ensure_table().await?;
        let chunks = table.count_rows(Some(crate::write::table::path_starts_with(&prefix))).await?;
        let files = crate::index::sync::distinct_paths_for_prefix(&db, &prefix).await?.len();
        anyhow::Ok((chunks as f64, files as f64))
    });
    let _ = lease.release();
    result
}

// ---------- the watcher registry ----------

struct Watcher {
    status: Option<String>,
    project_root: String,
    last_reindex: Option<f64>,
}

/// `getWatcherCoveringPath(dir)`: the first live registry entry whose root
/// covers `dir`.
fn watcher_covering(dir: &str) -> Option<Watcher> {
    use crate::meta::codec::JsValue;
    let resolved = if dir.ends_with('/') { dir.to_string() } else { format!("{dir}/") };
    let store = crate::daemon::watcher_store::WatcherStore::open(&global_root()).ok()?;
    let entries = store.list(true).ok()?;
    let info = entries.into_iter().find(|w| {
        let prefix = if w.key.ends_with('/') { w.key.clone() } else { format!("{}/", w.key) };
        resolved.starts_with(&prefix) && w.alive()
    })?;
    let field = |name: &str| info.fields.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    let text = |v: Option<JsValue>| match v {
        Some(JsValue::Str(s)) => Some(s),
        _ => None,
    };
    Some(Watcher {
        status: info.status().map(String::from),
        project_root: text(field("projectRoot")).unwrap_or_default(),
        last_reindex: match field("lastReindex") {
            Some(JsValue::Number(n)) => Some(n),
            _ => None,
        },
    })
}

// ---------- compaction ----------

const COMPACTION_NUMBERS: [&str; 7] =
    ["logicalBytes", "diskBytesBefore", "diskBytesAfter", "freeBytesBefore", "freeBytesAfter", "bytesReclaimed", "netBytesReclaimed"];

/// `parseCompactionResult(value)` checked, then `compactionSchema.safeParse`
/// for `structuredContent`: the schema's keys in its order, unknown ones
/// dropped; `None` when either would refuse it.
fn parse_compaction(v: Option<&Value>) -> Option<Map<String, Value>> {
    let r = v.filter(|v| v.is_object())?;
    let finite = |k: &str| r.get(k).and_then(Value::as_f64).is_some_and(f64::is_finite);
    let status_ok = matches!(r.get("status").and_then(Value::as_str), Some("completed" | "skipped" | "failed"));
    let at_ok = r.get("at").and_then(Value::as_f64).is_some_and(|a| a.abs() <= 8.64e15);
    let optional_str = |k: &str| matches!(r.get(k), None | Some(Value::String(_)));
    if !(status_ok && finite("at") && at_ok && finite("attempts") && finite("elapsedMs") && optional_str("reason")) {
        return None;
    }
    let mut out = Map::new();
    for k in ["status", "at", "attempts", "elapsedMs", "reason"] {
        if let Some(v) = r.get(k) {
            out.insert(k.into(), v.clone());
        }
    }
    for k in COMPACTION_NUMBERS {
        match r.get(k) {
            None => {}
            Some(n @ Value::Number(_)) => {
                out.insert(k.into(), n.clone());
            }
            Some(_) => return None,
        }
    }
    match r.get("cleanupPasses") {
        None => {}
        Some(n) if n.as_f64().is_some_and(|p| p == 0.0 || p == 1.0) => {
            out.insert("cleanupPasses".into(), n.clone());
        }
        Some(_) => return None,
    }
    if !optional_str("cleanupReason") {
        return None;
    }
    if let Some(v) = r.get("cleanupReason") {
        out.insert("cleanupReason".into(), v.clone());
    }
    Some(out)
}

/// `formatCompactionStatus(value)`.
fn format_compaction_status(r: &Map<String, Value>) -> String {
    let n = |k: &str| js_number(r.get(k).and_then(Value::as_f64).unwrap_or(f64::NAN));
    let reason = r.get("reason").and_then(Value::as_str).map(|s| {
        let flat: String = s.chars().map(|c| if matches!(c, '\r' | '\n' | '\t') { ' ' } else { c }).collect();
        String::from_utf16_lossy(&flat.encode_utf16().take(512).collect::<Vec<u16>>())
    });
    format!(
        "Last compaction: {} at {} ({} attempts, {}ms){}",
        r.get("status").map(js_string).unwrap_or_default(),
        crate::cli::commands::iso(r.get("at").and_then(Value::as_f64).unwrap_or(f64::NAN)),
        n("attempts"),
        n("elapsedMs"),
        reason.filter(|s| !s.is_empty()).map(|s| format!(" — {s}")).unwrap_or_default()
    )
}
