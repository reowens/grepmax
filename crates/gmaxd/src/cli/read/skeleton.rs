//! `src/commands/skeleton.ts`: a file's signatures without bodies, found by
//! path, by symbol or by a search query. Query mode with no daemon searches
//! in this process (`embed_local::search_project`), and `--sync` with no daemon syncs
//! in this process too (`index_local::local_sync`). Refused with no daemon:
//! a sync where the embedding generation does not resolve
//! (`embed_local::could_sync`). A first run downloads the models first (`ensureSetup`,
//! `cli::admin::download`). A store with no table gets one, as Node's first
//! lookup makes it.

use crate::cli::refuse;
use super::common::*;
use crate::chunk::{js, skeleton::file_skeleton};
use crate::cli::home::cwd;
use crate::cli::ipc;
use crate::cli::out::log;
use crate::cli::parse::Invocation;
use crate::cli::embed_local;
use crate::cli::project::{ensure_project_paths, find_project_root};
use crate::cli::store_access::{Failure, StoreRead, with_store_read};
use crate::paths::{ContainOptions, resolve, resolve_contained_path};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// `os.homedir()/.gmax`, where Node keeps models and grammars.
pub(super) fn models_home() -> PathBuf {
    PathBuf::from(crate::sys::host::home_dir()).join(".gmax")
}

/// `isFilePath(target)`.
fn is_file_path(target: &str) -> bool {
    if target.contains('/') || target.contains('\\') {
        return true;
    }
    match target.rfind('.') {
        Some(i) => {
            let ext = &target[i + 1..];
            (1..=10).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        }
        None => false,
    }
}

/// `isSymbolLike(target)`.
fn is_symbol_like(target: &str) -> bool {
    let mut bytes = target.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_') && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn verify() -> ContainOptions {
    ContainOptions { verify_existing_target: true, ..Default::default() }
}

/// `resolveContainedExistingPath(root, target)`.
pub(super) fn existing_path(root: &str, target: &str) -> Option<String> {
    let base = cwd();
    let first = if crate::walk::node_path::is_absolute(target) { resolve(target, "") } else { resolve(&base, target) };
    [first, resolve(root, target)]
        .into_iter()
        .filter(|c| Path::new(c).exists())
        .find_map(|c| resolve_contained_path(root, &c, verify()).ok())
}

/// `resolveContainedExistingPath(root, t) ?? resolveContainedPath(root, t, {verifyExistingTarget})`.
fn target_path(root: &str, target: &str) -> Result<String, Failure> {
    match existing_path(root, target) {
        Some(p) => Ok(p),
        None => resolve_contained_path(root, target, verify()).map_err(|e| Failure::Error(e.to_string())),
    }
}

/// `readContainedTextFileSync(projectRoot, filePath)`.
pub(super) fn read_contained_text(root: &str, file: &str) -> Result<String, Failure> {
    use std::io::Read;
    use crate::sys::fs::{MetadataExt, OpenOptionsExt};
    let err = |m: &str| Failure::Error(m.to_string());
    let resolved = resolve_contained_path(root, file, verify()).map_err(|e| Failure::Error(e.to_string()))?;
    let admit = || {
        let canonical = crate::walk::node_path::realpath(&resolved)
            .map_err(|e| Failure::Error(crate::cli::out::node_fs_error(&e, "open", &resolved, None)))?;
        if !crate::walk::private::source_readable(&resolved, &canonical) {
            return Err(err(crate::walk::private::READ_REFUSAL));
        }
        Ok(())
    };
    admit()?;
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(crate::sys::fs::O_NOFOLLOW)
        .open(&resolved)
        .map_err(|e| Failure::Error(crate::cli::out::node_fs_error(&e, "open", &resolved, None)))?;
    let before = f.metadata().map_err(|e| Failure::Error(e.to_string()))?;
    if !before.is_file() {
        return Err(err("Path is not a regular file"));
    }
    if before.len() > 2 * 1024 * 1024 {
        return Err(err("File exceeds maximum allowed size"));
    }
    let mut buf = Vec::with_capacity(before.len() as usize);
    f.by_ref().take(before.len()).read_to_end(&mut buf).map_err(|e| Failure::Error(e.to_string()))?;
    if (buf.len() as u64) < before.len() {
        return Err(err("Unexpected end of file during read"));
    }
    let after = f.metadata().map_err(|e| Failure::Error(e.to_string()))?;
    if before.mtime_nsec() != after.mtime_nsec() || before.mtime() != after.mtime() || before.len() != after.len() {
        return Err(err("File changed during read"));
    }
    resolve_contained_path(root, &resolved, verify()).map_err(|e| Failure::Error(e.to_string()))?;
    let lstat = std::fs::symlink_metadata(&resolved).map_err(|e| Failure::Error(e.to_string()))?;
    let current = std::fs::metadata(&resolved).map_err(|e| Failure::Error(e.to_string()))?;
    if lstat.file_type().is_symlink() || current.dev() != after.dev() || current.ino() != after.ino() {
        return Err(err("File identity changed during read"));
    }
    admit()?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

pub(super) struct SkelResult {
    pub(super) success: bool,
    pub(super) skeleton: String,
    pub(super) tokens: usize,
    error: Option<String>,
}

/// `Math.ceil(s.length / 4)`, counted in UTF-16 units.
fn token_estimate(s: &str) -> usize {
    s.encode_utf16().count().div_ceil(4)
}

/// `getLanguageByExtension(ext)` for the languages with no grammar.
fn grammarless_language(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".md" | ".mdx" => "markdown",
        ".yml" | ".yaml" => "yaml",
        ".css" => "css",
        ".html" => "html",
        _ => return None,
    })
}

/// `createFallbackResult(filePath, content, reason)`.
fn fallback(file: &str, content: &str, reason: String) -> SkelResult {
    let lines: Vec<&str> = content.split('\n').collect();
    let truncated = lines.len() > 30;
    let mut preview = vec![
        format!("// Skeleton unavailable: {reason}"),
        format!("// File: {file}"),
        format!("// Showing first {} lines{}", lines.len().min(30), if truncated { " (truncated)" } else { "" }),
        String::new(),
    ];
    preview.extend(lines.iter().take(30).map(|l| l.to_string()));
    if truncated {
        preview.push(String::new());
        preview.push(format!("// ... {} more lines", lines.len() - 30));
    }
    let skeleton = preview.join("\n");
    SkelResult { success: false, tokens: token_estimate(&skeleton), skeleton, error: Some(reason) }
}

/// `Skeletonizer.skeletonizeFile(filePath, content, {includeSummary: true})`.
/// The command's `--no-summary` never reaches it: commander stores the flag
/// as `summary`, and the command reads `noSummary`.
pub(super) fn skeletonize_file(file: &str, content: &str) -> SkelResult {
    let ext = js::extname(file).to_lowercase();
    let Some(grammar) = crate::chunk::chunker::grammar_for(&ext) else {
        let reason = match grammarless_language(&ext) {
            Some(id) => format!("No TreeSitter grammar for {id}"),
            None => format!("Unknown file extension: {ext}"),
        };
        return fallback(file, content, reason);
    };
    if !models_home().join("grammars").join(format!("tree-sitter-{}.wasm", grammar.name)).exists() {
        return fallback(file, content, "Failed to load grammar".into());
    }
    let skeleton = file_skeleton(file, &js::u16s(content), None);
    if skeleton.is_empty() {
        return fallback(file, content, "No functions/methods found".into());
    }
    let body = skeleton.split_once('\n').map(|(_, b)| b).unwrap_or("");
    SkelResult { success: true, tokens: token_estimate(body), skeleton, error: None }
}

/// `boundedAgentText(text)` from `agent-budget.ts`: at most 120 lines and
/// 6000 UTF-16 units, with the loss counted.
pub fn bounded_agent_text(text: &str) -> String {
    const MAX_CHARS: usize = 6000;
    const MAX_LINES: usize = 120;
    let units: Vec<u16> = text.encode_utf16().collect();
    let lines: Vec<&[u16]> = units.split(|&u| u == 0x0A).collect();
    let line_limited: Vec<u16> = lines.iter().take(MAX_LINES).copied().collect::<Vec<_>>().join(&0x0A);
    let mut end = line_limited.len().min(MAX_CHARS);
    let high = |u: u16| (0xD800..=0xDBFF).contains(&u);
    let low = |u: u16| (0xDC00..=0xDFFF).contains(&u);
    if end > 0 && high(line_limited[end - 1]) && line_limited.get(end).is_some_and(|&u| low(u)) {
        end -= 1;
    }
    let excerpt = &line_limited[..end];
    if excerpt.len() == units.len() {
        return text.to_string();
    }
    let shown = if excerpt.is_empty() { 0 } else { excerpt.split(|&u| u == 0x0A).count() };
    format!(
        "{}\n… omitted {} lines, {} characters",
        String::from_utf16_lossy(excerpt),
        lines.len().saturating_sub(shown),
        units.len() - excerpt.len()
    )
}

/// `outputResult(result, options)`.
fn output_result(r: &SkelResult, json_out: bool, agent: bool) {
    if json_out {
        let mut o = Map::new();
        o.insert("success".into(), json!(r.success));
        o.insert("skeleton".into(), json!(r.skeleton));
        o.insert("tokens".into(), json!(r.tokens));
        if let Some(e) = &r.error {
            o.insert("error".into(), json!(e));
        }
        log(&serde_json::to_string_pretty(&Value::Object(o)).unwrap_or_default());
    } else {
        log(&if agent { bounded_agent_text(&r.skeleton) } else { r.skeleton.clone() });
    }
}

fn cached_result(skeleton: String) -> SkelResult {
    SkelResult { success: true, tokens: token_estimate(&skeleton), skeleton, error: None }
}

struct Lookup {
    path: Option<String>,
    skeleton: Option<String>,
}

/// `vectorDb.ensureTable()`, which Node's in-process lookup runs first: a
/// store with no table gets one.
fn ensure_table(root: &str) -> Result<(), Failure> {
    let dir = ensure_project_paths(root).lancedb_dir;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(anyhow::Error::from)?;
    rt.block_on(async {
        if crate::cli::admin::review::has_table(&dir).await? {
            return Ok(());
        }
        if crate::meta::store_mutation_denied_reason().is_some() {
            anyhow::bail!("gmax store is quarantined and has no existing table");
        }
        let mut db = crate::write::table::WriteTable::connect(&dir).await?;
        db.vector_dim = embed_local::table_dim(&crate::generation::config::read_global_config(&crate::cli::home::global_root()));
        db.ensure_table().await.map(drop)
    })?;
    Ok(())
}

/// `lookupSkeleton(projectRoot, lancedbDir, {path, symbol})`: `rows.skeleton`.
fn lookup_skeleton(root: &str, path: Option<&str>, symbol: Option<&str>) -> Result<Lookup, Failure> {
    let mut payload = Map::new();
    payload.insert("projectRoot".into(), json!(root));
    if let Some(p) = path {
        payload.insert("path".into(), json!(p));
    }
    if let Some(s) = symbol {
        payload.insert("symbol".into(), json!(s));
    }
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("rows.skeleton"));
    cmd.extend(payload.clone());
    let cmd = Value::Object(cmd);
    fn lookup_of(resp: Value) -> Result<Lookup, Failure> {
        let text = |k: &str| resp.get(k).filter(|v| !v.is_null()).map(|v| s(Some(v)));
        Ok(Lookup { path: text("path"), skeleton: text("skeleton") })
    }
    with_store_read(
        "skeleton",
        StoreRead {
            daemon: &mut || ipc::send(&cmd, Some(30_000)),
            in_process: &mut || {
                ensure_table(root)?;
                verb_in_process(root, "rows.skeleton", &payload).and_then(lookup_of)
            },
            render: &mut |resp| lookup_of(resp),
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: false,
        },
    )
}

/// `searchFiles(projectRoot, lancedbDir, query, limit)`: the daemon's
/// `search`, else `Searcher.search` in this process, whose failures (the
/// query's embedding, the worker's refusal) end the command as Node's do.
fn search_files(root: &str, query: &str, limit: i64) -> Result<Vec<Value>, Failure> {
    let cmd = json!({"cmd": "search", "projectRoot": root, "query": query, "limit": limit, "pathPrefix": root});
    with_store_read(
        "skeleton search",
        StoreRead {
            daemon: &mut || ipc::send(&cmd, Some(60_000)),
            in_process: &mut || embed_local::search_project(root, query, limit as f64, false),
            render: &mut |resp| Ok(resp.get("data").and_then(Value::as_array).cloned().unwrap_or_default()),
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: false,
        },
    )
}

/// `syncIndex`: the daemon's `ensure-project` with its progress, or with no
/// daemon `initialSync` in this process (`index_local::local_sync`) and the
/// registry stamp under the project's name, else its basename. `false` when
/// that sync is one gmaxd cannot embed for, which the caller refuses.
fn sync_index(root: &str) -> Result<bool, Failure> {
    use crate::cli::admin::index_local::{Progress, Spinner, local_sync, stamp};
    use std::sync::{Arc, Mutex};
    let spinner = Spinner::new();
    let progress = Arc::new(Mutex::new(Progress::new(root)));
    if super::common::get_project(root)?.is_some_and(|p| p.status.as_deref() == Some("registered")) {
        return Err(Failure::Error("Registered without indexing. Run gmax index to start indexing.".into()));
    }
    let cmd = json!({"cmd": "ensure-project", "root": root});
    let mut unsupported = false;
    with_store_read(
        "skeleton sync",
        StoreRead {
            daemon: &mut || {
                let streamed = ipc::send_streaming(
                    &cmd,
                    |msg| {
                        if let Ok(mut p) = progress.lock() {
                            p.message(msg);
                        }
                    },
                    None,
                );
                match streamed {
                    Ok(Value::Object(mut done)) => {
                        let ok = done.get("ok") != Some(&Value::Bool(false));
                        done.insert("ok".into(), json!(ok));
                        Value::Object(done)
                    }
                    Ok(_) => json!({"ok": true}),
                    Err(e) => json!({"ok": false, "error": e}),
                }
            },
            render: &mut |_| {
                spinner.succeed("Sync complete");
                Ok(())
            },
            in_process: &mut || {
                let config = crate::generation::config::read_global_config(&crate::cli::home::global_root());
                if !embed_local::can_sync(&config) {
                    unsupported = true;
                    return Ok(());
                }
                let synced = local_sync(root, false, false, None, progress.clone()).map_err(|e| Failure::Error(e.to_string()))?;
                let r = &synced.result;
                if r.degraded {
                    spinner.warn(&format!("Sync incomplete: {} scan error(s), {} file failure(s)", r.scan_errors, r.failed_files));
                    return Ok(());
                }
                let home = crate::cli::home::global_root();
                let existing = crate::generation::registry::get_project_raw(&home, root).map_err(|e| Failure::Error(e.to_string()))?;
                let name = existing
                    .as_ref()
                    .and_then(|e| e.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| crate::walk::node_path::basename(root).to_string());
                stamp(root, &name, &synced, crate::generation::CHUNKER_VERSION as f64).map_err(|e| Failure::Error(e.to_string()))?;
                spinner.succeed("Sync complete");
                Ok(())
            },
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: false,
        },
    )?;
    Ok(!unsupported)
}

pub fn run(inv: &Invocation) -> i32 {
    if let Err(message) = crate::cli::admin::download::ensure_setup() {
        return report_failure("Error:", &Failure::Error(message));
    }
    match skeleton(inv) {
        Ok(code) => code,
        Err(f) => report_failure("Error:", &f),
    }
}

fn skeleton(inv: &Invocation) -> Result<i32, Failure> {
    let target = arg(inv, 0).unwrap_or_default();
    let json_out = flag(inv, "json");
    let agent = flag(inv, "agent");
    let here = cwd();
    if crate::walk::private::blocked(&here) {
        return Err(Failure::Error(crate::walk::private::READ_REFUSAL.into()));
    }
    let project_root = find_project_root(&here);
    ensure_project_paths(&project_root);
    let root = project_root.as_str();
    if flag(inv, "sync") && !sync_index(root)? {
        let config = crate::generation::config::read_global_config(&crate::cli::home::global_root());
        return Ok(refuse(&format!("skeleton --sync with no daemon running is not supported here: {}", embed_local::cannot_sync(&config))));
    }

    let resolved = target_path(root, &target)?;
    if Path::new(&resolved).is_dir() {
        crate::cli::out::error(
            &[
                "skeleton expects a file or symbol, not a directory.",
                "Try:",
                "  gmax skeleton src/foo.ts        # one file's structure",
                "  gmax search \"<topic>\" --agent   # find relevant files first",
            ]
            .join("\n"),
        );
        return Ok(1);
    }

    if target.contains(',') {
        for t in target.split(',').map(trim).filter(|t| !t.is_empty()) {
            let file = target_path(root, t)?;
            if !Path::new(&file).exists() {
                crate::cli::out::error(&format!("Not found: {t}"));
                continue;
            }
            let content = read_contained_text(root, &file)?;
            output_result(&skeletonize_file(&file, &content), json_out, agent);
        }
        return Ok(0);
    }

    if is_file_path(&target) {
        let file = resolved;
        if !Path::new(&file).exists() {
            crate::cli::out::error(&format!("File not found: {file}"));
            return Ok(1);
        }
        if let Some(cached) = lookup_skeleton(root, Some(&file), None)?.skeleton.filter(|s| !s.is_empty()) {
            output_result(&cached_result(cached), json_out, agent);
            return Ok(0);
        }
        let content = read_contained_text(root, &file)?;
        output_result(&skeletonize_file(&file, &content), json_out, agent);
        return Ok(0);
    }

    if is_symbol_like(&target) {
        let found = lookup_skeleton(root, None, Some(&target))?;
        let Some(found_path) = found.path.filter(|p| !p.is_empty()) else {
            crate::cli::out::error(&format!("Symbol not found in index: {target}"));
            crate::cli::out::error("Try running 'gmax index' first or use a search query.");
            return Ok(1);
        };
        let file = resolve_contained_path(root, &found_path, verify()).map_err(|e| Failure::Error(e.to_string()))?;
        if !Path::new(&file).exists() {
            crate::cli::out::error(&format!("File not found: {file}"));
            return Ok(1);
        }
        if let Some(cached) = found.skeleton.filter(|s| !s.is_empty()) {
            output_result(&cached_result(cached), json_out, agent);
            return Ok(0);
        }
        let content = read_contained_text(root, &file)?;
        output_result(&skeletonize_file(&file, &content), json_out, agent);
        return Ok(0);
    }

    let parsed = parse_int(opt_str(inv, "limit").unwrap_or("3"));
    let limit = (if parsed.is_nan() || parsed == 0.0 { 3.0 } else { parsed }).min(10.0) as i64;
    let data = search_files(root, &target, limit)?;
    if data.is_empty() {
        crate::cli::out::error(&format!("No results found for: {target}"));
        return Ok(1);
    }
    let mut files: Vec<String> = vec![];
    for r in &data {
        let p = r.get("metadata").and_then(|m| m.get("path")).filter(|p| crate::cli::footer::truthy(Some(p))).map(|p| s(Some(p)));
        if let Some(p) = p
            && !files.contains(&p)
        {
            files.push(p);
            if files.len() as i64 >= limit {
                break;
            }
        }
    }

    let mut results: Vec<(String, SkelResult)> = vec![];
    for file in files {
        let Ok(abs) = resolve_contained_path(root, &file, verify()) else {
            let reason = "File outside selected project";
            let skeleton = format!("// {reason}: {file}");
            results.push((file, SkelResult { success: false, skeleton, tokens: 0, error: Some(reason.into()) }));
            continue;
        };
        if !Path::new(&abs).exists() {
            let skeleton = format!("// File not found: {file}");
            results.push((file, SkelResult { success: false, skeleton, tokens: 0, error: Some("File not found".into()) }));
            continue;
        }
        if let Some(cached) = lookup_skeleton(root, Some(&abs), None)?.skeleton.filter(|s| !s.is_empty()) {
            results.push((file, cached_result(cached)));
            continue;
        }
        let content = read_contained_text(root, &abs)?;
        results.push((file, skeletonize_file(&abs, &content)));
    }

    if json_out {
        let list: Vec<Value> = results
            .iter()
            .map(|(file, r)| {
                let mut o = Map::new();
                o.insert("file".into(), json!(file));
                o.insert("skeleton".into(), json!(r.skeleton));
                o.insert("tokens".into(), json!(r.tokens));
                if let Some(e) = &r.error {
                    o.insert("error".into(), json!(e));
                }
                Value::Object(o)
            })
            .collect();
        log(&serde_json::to_string_pretty(&Value::Array(list)).unwrap_or_default());
    } else {
        for (_, r) in &results {
            log(&if agent { bounded_agent_text(&r.skeleton) } else { r.skeleton.clone() });
            log("");
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_kinds() {
        assert!(is_file_path("src/a.ts"));
        assert!(is_file_path("a.ts"));
        assert!(!is_file_path("a."));
        assert!(!is_file_path("a.abcdefghijk"));
        assert!(!is_file_path("Calculator"));
        assert!(is_symbol_like("_Calc9"));
        assert!(!is_symbol_like("9calc"));
        assert!(!is_symbol_like("auth logic"));
        assert!(!is_symbol_like(""));
    }

    #[test]
    fn bounded_text_counts_what_it_drops() {
        assert_eq!(bounded_agent_text("a\nb"), "a\nb");
        let long: String = (0..130).map(|i| format!("l{i}")).collect::<Vec<_>>().join("\n");
        let out = bounded_agent_text(&long);
        assert!(out.ends_with("… omitted 10 lines, 50 characters"), "{out}");
        let wide = "x".repeat(5999) + "😀";
        assert_eq!(bounded_agent_text(&wide), format!("{}\n… omitted 0 lines, 2 characters", "x".repeat(5999)));
    }

    #[test]
    fn fallback_previews_30_lines() {
        let content: String = (0..32).map(|i| i.to_string()).collect::<Vec<_>>().join("\n");
        let r = fallback("/r/a.md", &content, "No TreeSitter grammar for markdown".into());
        assert!(r.skeleton.starts_with("// Skeleton unavailable: No TreeSitter grammar for markdown\n// File: /r/a.md\n// Showing first 30 lines (truncated)\n\n0\n"));
        assert!(r.skeleton.ends_with("29\n\n// ... 2 more lines"));
        assert!(!r.success);
    }
}
