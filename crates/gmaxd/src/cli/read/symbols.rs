//! `src/commands/symbols.ts`: the indexed symbols, most-defined first.

use super::common::*;
use crate::cli::ipc;
use crate::cli::out::{error, js_number, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, format_cli_error_guidance, pad_start, resolve_root_or_exit, with_local_store};
use crate::cli::store_access::{Failure, StoreRead, report_refusal, with_store_read};
use serde_json::{Map, Value, json};

// symbols.ts styles unconditionally, TTY or not.
fn bold(s: &str) -> String {
    format!("\x1b[1m{s}\x1b[22m")
}

fn green(s: &str) -> String {
    format!("\x1b[32m{s}\x1b[39m")
}

struct Entry {
    symbol: String,
    count: String,
    loc: String,
}

/// `${Math.max(1, e.line + 1)}`.
fn line_of(v: Option<&Value>) -> String {
    js_number((num(v) + 1.0).max(1.0))
}

/// `collectSymbols({projectRoot, limit, pathPrefix, pattern})`: `rows.symbols`
/// on the daemon, `runSymbols` against a local store when none listens. The
/// local path takes the prefix as given, without the daemon's containment check.
fn collect_symbols(project_root: &str, limit: i64, path_prefix: Option<&str>, pattern: Option<&str>) -> Result<Vec<Value>, Failure> {
    let paths = ensure_project_paths(project_root);
    let abs_prefix = path_prefix.filter(|p| !p.is_empty()).map(|p| {
        if crate::walk::node_path::is_absolute(p) { p.to_string() } else { crate::paths::resolve(project_root, p) }
    });
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("rows.symbols"));
    cmd.insert("projectRoot".into(), json!(project_root));
    if let Some(p) = &abs_prefix {
        cmd.insert("pathPrefix".into(), json!(p));
    }
    if let Some(p) = pattern {
        cmd.insert("pattern".into(), json!(p));
    }
    cmd.insert("limit".into(), json!(limit));
    let cmd = Value::Object(cmd);
    let pattern = pattern.filter(|p| !p.is_empty());
    with_store_read(
        "symbols",
        StoreRead {
            daemon: &mut || ipc::send(&cmd, Some(60_000)),
            in_process: &mut || {
                with_local_store(&paths.lancedb_dir, async |store| {
                    crate::verbs::rows::run_symbols(store, abs_prefix.as_deref(), pattern, limit as usize).await
                })
            },
            render: &mut |resp| Ok(resp.get("entries").and_then(Value::as_array).cloned().unwrap_or_default()),
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: false,
        },
    )
}

/// `formatTable(entries)`.
fn format_table(entries: &[Value]) -> String {
    if entries.is_empty() {
        return ["No symbols found.", "", "Try:", "  gmax status   — verify the project is indexed", "  gmax index    — rebuild the index"]
            .join("\n");
    }
    let rows: Vec<Entry> = entries
        .iter()
        .map(|e| Entry {
            symbol: s(e.get("symbol")),
            count: s(e.get("count")),
            loc: format!("{}:{}", s(e.get("path")), line_of(e.get("line"))),
        })
        .collect();
    let len = |x: &str| x.encode_utf16().count();
    let w_symbol = rows.iter().map(|r| len(&r.symbol)).chain([len("Symbol")]).max().unwrap_or(0);
    let w_count = rows.iter().map(|r| len(&r.count)).chain([len("Count")]).max().unwrap_or(0);
    let w_loc = rows.iter().map(|r| len(&r.loc)).chain([len("Path:Line")]).max().unwrap_or(0);
    let mut lines = vec![
        format!("{}  {}  {}", bold(&pad_end("Symbol", w_symbol)), bold(&pad_end("Count", w_count)), bold("Path:Line")),
        format!("{}  {}  {}", "-".repeat(w_symbol), "-".repeat(w_count), "-".repeat(w_loc)),
    ];
    for r in &rows {
        lines.push(format!("{}  {}{}", pad_end(&r.symbol, w_symbol), pad_end(&pad_start(&r.count, w_count), w_count + 2), r.loc));
    }
    lines.join("\n")
}

/// `formatAgent(entries, projectRoot)`.
fn format_agent(entries: &[Value], project_root: &str) -> String {
    if entries.is_empty() {
        return "(none)".into();
    }
    entries
        .iter()
        .map(|e| format!("{}\t{}:{}\t{}", s(e.get("symbol")), rel(&s(e.get("path")), project_root), line_of(e.get("line")), s(e.get("count"))))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return 1 };
    let project_root = find_project_root(&root);
    let parsed = parse_int(opt_str(inv, "limit").unwrap_or("20"));
    let limit = if parsed.is_finite() && parsed > 0.0 { parsed as i64 } else { 20 };
    let path_prefix = opt_str(inv, "path").map(str::to_string).unwrap_or_else(|| project_root.clone());
    let pattern = arg(inv, 0);
    match collect_symbols(&project_root, limit, Some(&path_prefix), pattern.as_deref()) {
        Ok(entries) => {
            if flag(inv, "agent") {
                log(&format_agent(&entries, &project_root));
            } else {
                log(&format!("{}: {}\n{}", bold("Project"), green(&project_root), format_table(&entries)));
            }
            if entries.is_empty() { 1 } else { 0 }
        }
        Err(f) => {
            if report_refusal(&f) {
                return 2;
            }
            error(&format!("Symbols failed: {}", format_cli_error_guidance(f.message())));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_pads_counts_right_then_left() {
        let entries = vec![
            json!({"symbol": "add", "count": 12, "path": "/r/a.ts", "line": 0}),
            json!({"symbol": "Calculator", "count": 3, "path": "/r/b.ts", "line": -5}),
        ];
        let t = format_table(&entries);
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines[1], "----------  -----  ---------");
        assert_eq!(lines[2], "add            12  /r/a.ts:1");
        assert_eq!(lines[3], "Calculator      3  /r/b.ts:1");
        assert_eq!(format_agent(&entries, "/r"), "add\ta.ts:1\t12\nCalculator\tb.ts:1\t3");
    }
}
