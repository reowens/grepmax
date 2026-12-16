//! `handleRecentChanges` (the MetaCache's newest files) and
//! `handleDiffChanges` (`getChangedFiles` from `src/lib/utils/git.ts`, then
//! the indexed symbols of each changed file or a search over them).

use super::exec::{self, Exec, StoreCtx};
use super::files::{assert_embedding_compatible, current_root, locate_rows, strings};
use super::graph::{clamp_arg, registered_root};
use super::tools::{err, ok, tool_error};
use crate::cli::footer::truthy;
use crate::cli::out::js_number;
use crate::cli::read::log::exec_git;
use crate::cli::store_access::{Failure, js_string};
use crate::walk::node_path;
use indexmap::IndexSet;
use serde_json::{Map, Value, json};

/// `formatTimeAgo(ms)`.
fn format_time_ago(ms: f64) -> String {
    let sec = (ms / 1000.0).floor();
    if sec < 60.0 {
        return format!("{}s ago", js_number(sec));
    }
    let min = (sec / 60.0).floor();
    if min < 60.0 {
        return format!("{}m ago", js_number(min));
    }
    let hr = (min / 60.0).floor();
    if hr < 24.0 {
        return format!("{}h ago", js_number(hr));
    }
    format!("{}d ago", js_number((hr / 24.0).floor()))
}

/// `s.padEnd(width)` in UTF-16 units.
fn pad_end(s: &str, width: usize) -> String {
    format!("{s}{}", " ".repeat(width.saturating_sub(s.encode_utf16().count())))
}

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

// ---------- recent_changes ----------

/// `handleRecentChanges`: the store's MetaCache entries under the root,
/// newest `mtimeMs` first.
pub fn recent_changes(_exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let limit = clamp_arg(args, "limit", 20.0, 50.0);
    let Some(root) = registered_root(ctx, args) else {
        return Ok(err("Project not added to gmax yet."));
    };
    let prefix = if root.ends_with('/') { root.clone() } else { format!("{root}/") };
    let files = match meta_files(ctx, &prefix) {
        Ok(f) => f,
        Err(e) => return Ok(err(&format!("Recent changes failed: {e}"))),
    };
    let top: Vec<&(String, f64)> = files.iter().take(limit as usize).collect();
    if top.is_empty() {
        return Ok(ok(&format!("No indexed files found for {root}. Ask the person before indexing it with `gmax add`."), None));
    }
    let now = now_ms();
    let mut lines = vec![format!("Recent changes in {} ({} most recent):\n", node_path::basename(&root), top.len())];
    for (p, mtime) in top {
        let rel = p.strip_prefix(&prefix).unwrap_or(p);
        lines.push(format!("  {} {rel}", pad_end(&format_time_ago(now - mtime), 10)));
    }
    Ok(ok(&lines.join("\n"), None))
}

/// `metaCache.entries()` under `prefix`, sorted newest first (stable).
fn meta_files(ctx: &StoreCtx, prefix: &str) -> anyhow::Result<Vec<(String, f64)>> {
    let path = std::path::Path::new(&ctx.home).join("cache").join("meta.lmdb");
    let mut files = vec![];
    // Node's MetaCache creates a missing cache, which then holds nothing.
    if std::fs::symlink_metadata(&path).is_err() {
        return Ok(files);
    }
    let cache = crate::meta::MetaCache::open(&path, true)?;
    let mut visibility = crate::walk::private::ReadVisibility::default();
    cache.for_each_entry(|p, entry| {
        if p.starts_with(prefix) && visibility.allows(p) {
            files.push((p.to_string(), entry.mtime_ms().unwrap_or(f64::NAN)));
        }
        Ok(())
    })?;
    files.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    Ok(files)
}

// ---------- diff_changes ----------

/// `execFileSync`'s default `maxBuffer`, which `getChangedFiles` keeps.
const CHANGED_FILES_MAX_BUFFER: usize = 1024 * 1024;

/// `getChangedFiles(ref, cwd)`: the uncommitted (or since-`ref`) files as
/// absolute paths; any failing git call answers none, its stderr ours.
fn changed_files(reference: Option<&str>, cwd: &str) -> Vec<String> {
    let git = |args: &[&str]| exec_git(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>(), cwd, CHANGED_FILES_MAX_BUFFER);
    let output = match reference.filter(|r| !r.is_empty()) {
        Some(r) => git(&["diff", "--name-only", r]),
        None => git(&["diff", "--name-only", "HEAD"]).and_then(|unstaged| git(&["diff", "--name-only", "--cached"]).map(|staged| unstaged + &staged)),
    };
    let Some(output) = output else { return vec![] };
    let Some(top) = git(&["rev-parse", "--show-toplevel"]) else { return vec![] };
    let top = crate::rank::js_trim(&top).to_string();
    let mut visibility = crate::walk::private::ReadVisibility::default();
    let files: IndexSet<String> = output
        .split('\n')
        .map(crate::rank::js_trim)
        .filter(|f| !f.is_empty())
        .map(|f| crate::paths::resolve(&top, f))
        .filter(|f| visibility.allows(f))
        .collect();
    files.into_iter().collect()
}

/// `handleDiffChanges`.
pub fn diff_changes(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let reference = args.get("ref").and_then(Value::as_str);
    let query = args.get("query").and_then(Value::as_str);
    let limit = clamp_arg(args, "limit", 10.0, 50.0);
    let role = args.get("role").and_then(Value::as_str).map(str::to_uppercase);
    Ok(diff(exec, ctx, reference, query, limit, role.as_deref()).unwrap_or_else(|f| tool_error("Diff failed", &f)))
}

fn diff(exec: &Exec, ctx: &StoreCtx, reference: Option<&str>, query: Option<&str>, limit: f64, role: Option<&str>) -> Result<Value, Failure> {
    let Some(root) = current_root(ctx) else {
        return Ok(err("Project not added to gmax yet."));
    };
    assert_embedding_compatible(ctx, &root)?;
    let changed = changed_files(reference, &root);
    let reference = reference.filter(|r| !r.is_empty());
    if changed.is_empty() {
        return Ok(ok(
            &match reference {
                Some(r) => format!("No changes found relative to {r}."),
                None => "No uncommitted changes found.".into(),
            },
            None,
        ));
    }
    let with_slash = format!("{root}/");
    let rel = |p: &str| p.strip_prefix(&with_slash).unwrap_or(p).to_string();

    if let Some(query) = query.filter(|q| !q.is_empty()) {
        let data = search(exec, ctx, &root, query, limit)?;
        let changed: std::collections::HashSet<&String> = changed.iter().collect();
        let filtered: Vec<&Value> = data
            .iter()
            .filter(|r| changed.contains(&result_path(r)))
            .filter(|r| match role {
                Some(want) => {
                    let have = r.get("role").filter(|v| truthy(Some(v))).map(js_string).unwrap_or_default();
                    have.to_uppercase().starts_with(want)
                }
                None => true,
            })
            .collect();
        if filtered.is_empty() {
            return Ok(ok("No indexed results found in changed files for that query.", None));
        }
        let lines: Vec<String> = filtered
            .iter()
            .take(limit as usize)
            .map(|r| {
                let sym = strings(r.get("defined_symbols")).into_iter().next().unwrap_or_default();
                let role = r.get("role").filter(|v| truthy(Some(v))).map(js_string).unwrap_or_else(|| "IMPL".into());
                format!("{}:{} {sym} [{role}]", rel(&result_path(r)), js_number(result_start_line(r) + 1.0))
            })
            .collect();
        return Ok(ok(&lines.join("\n"), None));
    }

    // One matcher per changed file, sent in batches of 500.
    let mut per_file: Vec<Vec<Value>> = vec![];
    for batch in changed.chunks(500) {
        let matches = batch.iter().map(|f| json!({"kind": "path", "path": f})).collect();
        per_file.extend(locate_rows(exec, ctx, &root, &["defined_symbols", "role"], matches, Some(50), Some(false))?);
    }
    let lines: Vec<String> = changed
        .iter()
        .enumerate()
        .map(|(i, file)| {
            let symbols: Vec<String> = per_file.get(i).into_iter().flatten().flat_map(|c| strings(c.get("defined_symbols"))).collect();
            if symbols.is_empty() {
                return rel(file);
            }
            let more = if symbols.len() > 5 { "..." } else { "" };
            format!("{} ({}{more})", rel(file), symbols[..symbols.len().min(5)].join(", "))
        })
        .collect();
    let n = changed.len();
    let plural = if n == 1 { "" } else { "s" };
    let vs = reference.map(|r| format!(" (vs {r})")).unwrap_or_default();
    Ok(ok(&format!("{n} changed file{plural}{vs}:\n{}", lines.join("\n")), None))
}

/// `searchResultPath(r)`.
fn result_path(r: &Value) -> String {
    let v = r.get("path").filter(|v| !v.is_null()).or_else(|| r.get("metadata").and_then(|m| m.get("path")).filter(|v| !v.is_null()));
    v.map(js_string).unwrap_or_default()
}

/// `searchResultStartLine(r)`.
fn result_start_line(r: &Value) -> f64 {
    let v = ["startLine", "start_line"]
        .iter()
        .find_map(|k| r.get(*k).filter(|v| !v.is_null()))
        .or_else(|| r.get("generated_metadata").and_then(|g| g.get("start_line")).filter(|v| !v.is_null()));
    v.map_or(0.0, |v| v.as_f64().unwrap_or(f64::NAN))
}

/// `searchStore`'s `inProcess` branch, embedded in this process; refused
/// where `embed_local` cannot embed.
fn in_process_search(exec: &Exec, ctx: &StoreCtx, root: &str, query: &str, limit: f64, rerank: bool) -> Result<Vec<Value>, Failure> {
    exec::in_process_search(exec, ctx, root, query, limit, rerank)?.ok_or_else(|| {
        Failure::Error(format!("gmax: diff_changes's query search {}", exec::NO_LOCAL_SEARCH))
    })
}

/// `searchStore({projectRoot, query, limit, filters: {}, pathPrefix: root,
/// rerank})`'s data.
fn search(exec: &Exec, ctx: &StoreCtx, root: &str, query: &str, limit: f64) -> Result<Vec<Value>, Failure> {
    let rerank = std::env::var("GMAX_RERANK").as_deref() == Ok("1");
    let cmd = json!({
        "cmd": "search",
        "projectRoot": root,
        "query": query,
        "limit": crate::daemon::commands::documents::contract::js_number(limit),
        "filters": {},
        "pathPrefix": root,
        "rerank": rerank,
    });
    let daemon_error = |resp: &Value| {
        let parts: Vec<String> = ["error", "hint"].iter().filter_map(|k| resp.get(*k).and_then(Value::as_str)).filter(|s| !s.is_empty()).map(String::from).collect();
        if parts.is_empty() { "daemon search failed".to_string() } else { parts.join(": ") }
    };
    exec::read_store(
        ctx,
        "search",
        &mut || exec::send_mcp_command(exec, &cmd, 60_000),
        &mut || in_process_search(exec, ctx, root, query, limit, rerank),
        &mut |resp| Ok(resp.get("data").and_then(Value::as_array).cloned().unwrap_or_default()),
        Some(&daemon_error),
    )
}
