//! `handleCodeSkeleton` and `handleExtractSymbol`, with the helpers they
//! use: `annotateSkeletonLines`, `extractSymbolsFromSkeleton`,
//! `boundedAgentText`, `Skeletonizer.skeletonizeFile`'s outcome and
//! `extractImportsFromContent`.

use crate::cli::read::search_libs::extract_imports_from_content;
use super::exec::{self, Exec, StoreCtx, resolve_mcp_project};
use super::tools::{err, ok, tool_error};
use crate::cli::ipc;
use crate::cli::store_access::{Failure, js_string};
use crate::rank::js_trim;
use crate::walk::node_path;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

/// `String(args.key || "")` for a string argument.
fn str_arg(args: &Map<String, Value>, key: &str) -> String {
    args.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn len16(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `s.slice(0, n)` in UTF-16 units.
fn head16(s: &str, n: usize) -> String {
    String::from_utf16_lossy(&s.encode_utf16().take(n).collect::<Vec<u16>>())
}

/// `fs.readFileSync(p, "utf-8")`.
fn read_utf8(p: &str) -> std::io::Result<String> {
    std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// `p.startsWith(root) ? p.slice(root.length + 1) : p`.
fn rel(p: &str, root: &str) -> String {
    match p.strip_prefix(root) {
        Some(rest) => rest.chars().skip(1).collect(),
        None => p.to_string(),
    }
}

/// Node's error text for a failed `fs` call on `path`.
fn fs_error(e: &std::io::Error, syscall: &str, path: &str) -> String {
    let code = ipc::errno_name(e);
    let what = match e.kind() {
        std::io::ErrorKind::NotFound => "no such file or directory",
        std::io::ErrorKind::PermissionDenied => "permission denied",
        _ => "operation failed",
    };
    format!("{code}: {what}, {syscall} '{path}'")
}

/// `resolveContainedFile(root, input)`: the canonical path of an existing
/// regular file inside the root, or the error it throws.
pub fn resolve_contained_file(root: &str, input: &str) -> Result<String, String> {
    let candidate = crate::paths::contained(root, input).map_err(|e| e.to_string())?;
    let resolved_root = node_path::resolve(root);
    let canonical_root = std::fs::canonicalize(&resolved_root).map_err(|e| fs_error(&e, "realpath", &resolved_root))?;
    let canonical = std::fs::canonicalize(&candidate).map_err(|e| fs_error(&e, "realpath", &candidate))?;
    if !canonical.starts_with(&canonical_root) || !std::fs::metadata(&canonical).is_ok_and(|m| m.is_file()) {
        return Err(format!("Path is outside project root: {candidate}"));
    }
    Ok(canonical.to_string_lossy().into_owned())
}

// ---------- skeleton helpers ----------

/// `annotateSkeletonLines(skeleton, source)`: each code line of the
/// skeleton prefixed with its source line number.
fn annotate_skeleton_lines(skeleton: &str, source: &str) -> String {
    let source_lines: Vec<&str> = source.split('\n').collect();
    let mut used = vec![false; source_lines.len()];
    skeleton
        .split('\n')
        .map(|line| {
            let trimmed = js_trim(line);
            if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with("/*") {
                return line.to_string();
            }
            let needle = head16(trimmed, 40);
            for (i, s) in source_lines.iter().enumerate() {
                if !used[i] && s.contains(&needle) {
                    used[i] = true;
                    return format!("{:>4}│{line}", i + 1);
                }
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

static NUMBERED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*([0-9]+)│([^\n\r\u2028\u2029]+)").unwrap());
static KIND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?-u:\b)(class|interface|type|function|def|fn|func)(?-u:\b)").unwrap());
static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:function|class|interface|type|def|fn|func)\s+([0-9A-Za-z_]+)").unwrap());
static CALLED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:async\s+)?([0-9A-Za-z_]+)\s*[(<]").unwrap());
static TRAILING_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\{?\s*//[^\n\r\u2028\u2029]*$").unwrap());

/// `extractSymbolsFromSkeleton(annotated)`.
fn extract_symbols_from_skeleton(annotated: &str) -> Vec<Value> {
    annotated
        .split('\n')
        .filter_map(|l| {
            let m = NUMBERED.captures(l)?;
            let line: f64 = m[1].parse().ok()?;
            let sig = js_trim(&m[2]);
            let kind = KIND.captures(sig).map(|c| c[1].to_string()).unwrap_or_else(|| "other".into());
            let name = NAMED.captures(sig).or_else(|| CALLED.captures(sig)).map(|c| c[1].to_string())?;
            if name == "unknown" {
                return None;
            }
            let signature = js_trim(&TRAILING_COMMENT.replacen(sig, 1, "")).to_string();
            Some(json!({"name": name, "line": crate::daemon::commands::documents::contract::js_number(line),
                "signature": signature, "type": kind, "exported": sig.contains("export ")}))
        })
        .collect()
}

/// `boundedAgentText(text)`: at most 120 lines and 6,000 UTF-16 units, with
/// the loss counted.
fn bounded_agent_text(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let lines = text.split('\n').count();
    let limited: Vec<u16> = text.split('\n').take(120).collect::<Vec<_>>().join("\n").encode_utf16().collect();
    let mut end = limited.len().min(6000);
    let high = |u: u16| (0xD800..=0xDBFF).contains(&u);
    let low = |u: u16| (0xDC00..=0xDFFF).contains(&u);
    if end > 0 && high(limited[end - 1]) && limited.get(end).is_some_and(|u| low(*u)) {
        end -= 1;
    }
    if end == units.len() {
        return text.to_string();
    }
    let excerpt = String::from_utf16_lossy(&limited[..end]);
    let shown = if end == 0 { 0 } else { excerpt.split('\n').count() };
    format!("{excerpt}\n… omitted {} lines, {} characters", lines.saturating_sub(shown), units.len() - end)
}

/// `getLanguageByExtension(ext)`: the language id and whether it has a
/// tree-sitter grammar.
fn language_by_extension(ext: &str) -> Option<(&'static str, bool)> {
    Some(match ext {
        ".ts" => ("typescript", true),
        ".tsx" => ("tsx", true),
        ".js" | ".jsx" | ".mjs" | ".cjs" => ("javascript", true),
        ".py" => ("python", true),
        ".go" => ("go", true),
        ".rs" => ("rust", true),
        ".cpp" | ".hpp" | ".cc" | ".cxx" => ("cpp", true),
        ".c" | ".h" => ("c", true),
        ".java" => ("java", true),
        ".cs" => ("c_sharp", true),
        ".rb" => ("ruby", true),
        ".php" => ("php", true),
        ".swift" => ("swift", true),
        ".kt" | ".kts" => ("kotlin", true),
        ".scala" | ".sc" => ("scala", true),
        ".lua" => ("lua", true),
        ".json" => ("json", true),
        ".md" | ".mdx" => ("markdown", false),
        ".yml" | ".yaml" => ("yaml", false),
        ".css" => ("css", false),
        ".html" => ("html", false),
        ".sh" => ("bash", true),
        _ => return None,
    })
}

/// `skeletonizeFile(path, content)`: `Ok((skeleton, tokenEstimate,
/// language))`, or `Err(reason)` where Node returns its fallback result.
fn skeletonize_file(abs: &str, content: &str) -> Result<(String, usize, &'static str), String> {
    let ext = node_path::extname(abs).to_lowercase();
    let Some((id, grammar)) = language_by_extension(&ext) else {
        return Err(format!("Unknown file extension: {ext}"));
    };
    if !grammar {
        return Err(format!("No TreeSitter grammar for {id}"));
    }
    let src: Vec<u16> = content.encode_utf16().collect();
    let skeleton = crate::chunk::skeleton::file_skeleton(abs, &src, None);
    if skeleton.is_empty() {
        return Err("No functions/methods found".into());
    }
    let body = skeleton.split_once('\n').map(|(_, b)| b).unwrap_or("");
    Ok((skeleton.clone(), len16(body).div_ceil(4), id))
}

/// `lookupSkeleton(root, {path})`: the stored skeleton, if any.
fn lookup_skeleton(exec: &Exec, ctx: &StoreCtx, root: &str, path: &str) -> Result<Option<String>, Failure> {
    let cmd = json!({"cmd": "rows.skeleton", "projectRoot": root, "path": path});
    let mut payload = Map::new();
    payload.insert("projectRoot".into(), json!(root));
    payload.insert("path".into(), json!(path));
    exec::read_store(
        ctx,
        "skeleton",
        &mut || exec::send_mcp_command(exec, &cmd, 30_000),
        &mut || exec::local_store(exec, ctx, "rows.skeleton", &payload).map(|r| r.get("skeleton").and_then(Value::as_str).map(String::from)),
        &mut |resp| Ok(resp.get("skeleton").and_then(Value::as_str).map(String::from)),
        None,
    )
}

/// `isIndexableFile(path)`, statting the file for its size.
fn is_indexable(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|m| crate::walk::patterns::is_indexable_file(path, m.len()))
}

/// `handleCodeSkeleton`.
pub fn code_skeleton(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    let target = str_arg(args, "target");
    if target.is_empty() {
        return Ok(err("Missing required parameter: target"));
    }
    let Some(root) = resolve_mcp_project(None, &ctx.root, &ctx.projects).map(|p| p.root().to_string()) else {
        return Ok(err("Project not added to gmax yet. Ask the person before indexing it with `gmax add`."));
    };
    exec::ensure_watcher(ctx, Some(&root));
    let limit = args.get("limit").and_then(Value::as_f64).filter(|n| *n != 0.0 && !n.is_nan()).unwrap_or(10.0);
    let file_limit = limit.clamp(1.0, 20.0) as usize;

    let targets: Vec<String> = if target.contains(',') {
        target.split(',').map(|t| js_trim(t).to_string()).filter(|t| !t.is_empty()).collect()
    } else {
        let opts = crate::paths::ContainOptions { verify_existing_target: true, ..Default::default() };
        let abs = crate::paths::resolve_contained_path(&root, &target, opts).map_err(|e| Failure::Error(e.to_string()))?;
        if std::fs::metadata(&abs).is_ok_and(|m| m.is_dir()) {
            let mut entries: Vec<(String, bool)> = std::fs::read_dir(&abs)
                .map_err(|e| Failure::Error(fs_error(&e, "scandir", &abs)))?
                .filter_map(|e| e.ok())
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.file_type().is_ok_and(|t| t.is_file())))
                .collect();
            entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            let files: Vec<String> = entries
                .into_iter()
                .filter(|(name, file)| *file && is_indexable(&node_path::join(&abs, name)))
                .map(|(name, _)| node_path::relative(&root, &node_path::join(&abs, &name)))
                .take(file_limit)
                .collect();
            if files.is_empty() {
                return Ok(err(&format!("No indexable files found in {target}")));
            }
            files
        } else {
            vec![target.clone()]
        }
    };

    let json_format = args.get("format").and_then(Value::as_str).unwrap_or("text") == "json";
    let mut parts: Vec<String> = vec![];
    let mut files: Vec<Value> = vec![];
    for t in &targets {
        let Ok(abs) = resolve_contained_file(&root, t) else {
            if !json_format {
                parts.push(format!("// {t} — file not found"));
            }
            continue;
        };
        let source = read_utf8(&abs).unwrap_or_default();
        let (mut skeleton, mut tokens, mut language) = (String::new(), 0usize, "");
        if let Ok(Some(cached)) = lookup_skeleton(exec, ctx, &root, &abs)
            && !cached.is_empty()
        {
            tokens = len16(&cached).div_ceil(4);
            skeleton = cached;
        }
        if skeleton.is_empty() {
            let content = if source.is_empty() {
                match read_utf8(&abs) {
                    Ok(c) => c,
                    Err(e) => {
                        if !json_format {
                            parts.push(format!("// {t} — error: {}", fs_error(&e, "open", &abs)));
                        }
                        continue;
                    }
                }
            } else {
                source.clone()
            };
            match skeletonize_file(&abs, &content) {
                Ok((s, n, id)) => (skeleton, tokens, language) = (s, n, id),
                Err(reason) => {
                    if !json_format {
                        parts.push(format!("// {t} — skeleton failed: {reason}"));
                    }
                    continue;
                }
            }
        }
        let annotated = if source.is_empty() { skeleton } else { annotate_skeleton_lines(&skeleton, &source) };
        if json_format {
            let language =
                if language.is_empty() { node_path::extname(t).chars().skip(1).collect::<String>() } else { language.to_string() };
            files.push(json!({"file": t, "language": language, "tokenEstimate": tokens,
                "symbols": extract_symbols_from_skeleton(&annotated)}));
        } else {
            parts.push(format!("// {t} (~{tokens} tokens)\n\n{}", bounded_agent_text(&annotated)));
        }
    }
    if json_format {
        let output = if files.len() == 1 { files.remove(0) } else { json!({"files": files}) };
        return Ok(ok(&serde_json::to_string_pretty(&output).unwrap_or_default(), None));
    }
    Ok(ok(&parts.join("\n\n---\n\n"), None))
}

/// `Number(v || 0)` for a row's line field.
fn line_of(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) if !s.is_empty() => js_trim(s).parse().unwrap_or(f64::NAN),
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    }
}

fn truthy(v: Option<&Value>) -> bool {
    crate::cli::footer::truthy(v)
}

/// `handleExtractSymbol`.
pub fn extract_symbol(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let symbol = str_arg(args, "symbol");
    if symbol.is_empty() {
        return Ok(err("Missing required parameter: symbol"));
    }
    Ok(extract(exec, ctx, args, &symbol).unwrap_or_else(|f| tool_error("Extract failed", &f)))
}

fn extract(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>, symbol: &str) -> Result<Value, Failure> {
    let Some(root) = resolve_mcp_project(args.get("root"), &ctx.root, &ctx.projects).map(|p| p.root().to_string()) else {
        return Ok(err("Project not added to gmax yet."));
    };
    exec.stage("Locating indexed rows");
    let mut payload = Map::new();
    payload.insert("projectRoot".into(), json!(root));
    payload.insert("scope".into(), exec::project_scope_wire(&root));
    payload.insert("select".into(), json!(["path", "start_line", "end_line", "role", "is_exported", "defined_symbols"]));
    payload.insert("matches".into(), json!([{"kind": "definedSymbol", "symbol": symbol}]));
    payload.insert("limit".into(), json!(10));
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("rows.locate"));
    cmd.extend(payload.clone());
    let cmd = Value::Object(cmd);
    let groups = exec::read_store(
        ctx,
        "locate",
        &mut || ipc::send(&cmd, Some(60_000)),
        &mut || exec::verb_in_process(&ctx.lancedb_dir, "rows.locate", &payload),
        &mut |resp| Ok(resp),
        None,
    )?;
    let rows: Vec<Value> = groups.get("rows").and_then(|r| r.get(0)).and_then(Value::as_array).cloned().unwrap_or_default();
    if rows.is_empty() {
        return Ok(ok(
            &format!(
                "Symbol '{symbol}' not found in the index. Check `gmax status` to see which projects are indexed, or try `gmax search {symbol}` to find similar symbols."
            ),
            None,
        ));
    }
    let priority = |r: &Value| match r.get("role").map(js_string).as_deref() {
        Some("ORCHESTRATION") => 3,
        Some("DEFINITION") => 2,
        Some("IMPLEMENTATION") => 1,
        _ => 0,
    };
    let first = |r: &Value| i32::from(r.get("defined_symbols").and_then(Value::as_array).and_then(|d| d.first()) == Some(&json!(symbol)));
    let mut sorted = rows;
    sorted.sort_by(|a, b| (first(b) - first(a)).cmp(&0).then((priority(b) - priority(a)).cmp(&0)));

    let best = &sorted[0];
    let file = resolve_contained_file(&root, &best.get("path").map(js_string).unwrap_or_else(|| "undefined".into())).map_err(Failure::Error)?;
    let start = line_of(best.get("start_line"));
    let end = line_of(best.get("end_line"));
    let role = best.get("role").filter(|r| truthy(Some(r))).map(js_string).unwrap_or_else(|| "IMPLEMENTATION".into());
    let content = read_utf8(&file).map_err(|e| Failure::Error(fs_error(&e, "open", &file)))?;
    let all: Vec<&str> = content.split('\n').collect();
    let from = if start.is_nan() { 0 } else { start.max(0.0) as usize };
    let to = if end.is_nan() { 0 } else { ((end + 1.0).max(0.0) as usize).min(all.len()) };
    let body = if from < to { all[from..to].join("\n") } else { String::new() };
    let num = crate::cli::out::js_number;

    let mut parts: Vec<String> = vec![];
    if args.get("include_imports").is_some_and(|v| truthy(Some(v))) {
        let imports = extract_imports_from_content(&content);
        if !imports.is_empty() {
            parts.push(imports);
            parts.push(String::new());
        }
    }
    let exported = if truthy(best.get("is_exported")) { ", exported" } else { "" };
    parts.push(format!("// {}:{}-{} [{role}{exported}]", rel(&file, &root), num(start + 1.0), num(end + 1.0)));
    parts.push(body);
    let others: Vec<String> = sorted
        .iter()
        .skip(1)
        .take(3)
        .map(|r| format!("{}:{}", rel(&r.get("path").map(js_string).unwrap_or_default(), &root), num(line_of(r.get("start_line")) + 1.0)))
        .collect();
    if !others.is_empty() {
        parts.push(String::new());
        parts.push(format!("Also defined in: {}", others.join(", ")));
    }
    Ok(ok(&parts.join("\n"), None))
}
