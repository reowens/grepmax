//! `handlePeekSymbol`, over `peekSymbolGraph`'s `graph.peek` verb.

use super::exec::{self, Exec, StoreCtx};
use super::graph::{registered_root, rel, str_arg};
use super::tools::{err, ok, tool_error};
use crate::cli::out::js_number;
use crate::cli::read::common::{graph_work_note, read_utf8, resolve_contained_file};
use crate::cli::read::peek::js_slice;
use crate::cli::store_access::{Failure, js_string};
use crate::daemon::commands::documents::contract::js_number as num;
use serde_json::{Map, Value, json};

const MAX_CALLERS: usize = 5;
const MAX_CALLEES: usize = 8;

fn s(v: Option<&Value>) -> String {
    v.map(js_string).unwrap_or_else(|| "undefined".into())
}

fn line(v: &Value) -> f64 {
    v.get("line").and_then(Value::as_f64).unwrap_or(0.0)
}

/// `a ?? b` for a metadata field.
fn or_line(v: Option<&Value>, fallback: f64) -> f64 {
    match v {
        None | Some(Value::Null) => fallback,
        Some(x) => x.as_f64().unwrap_or(f64::NAN),
    }
}

fn arr(v: Option<&Value>) -> Vec<Value> {
    v.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `handlePeekSymbol`.
pub fn peek_symbol(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let symbol = str_arg(args, "symbol");
    if symbol.is_empty() {
        return Ok(err("Missing required parameter: symbol"));
    }
    Ok(peek(exec, ctx, args, &symbol).unwrap_or_else(|f| tool_error("Peek failed", &f)))
}

fn peek(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>, symbol: &str) -> Result<Value, Failure> {
    let Some(root) = registered_root(ctx, args) else { return Ok(err("Project not added to gmax yet.")) };
    let depth = args.get("depth").and_then(Value::as_f64).filter(|n| *n != 0.0 && !n.is_nan()).unwrap_or(1.0).max(1.0).min(3.0);
    let mut payload = Map::new();
    payload.insert("target".into(), json!(symbol));
    payload.insert("depth".into(), num(depth));
    payload.insert("includeTests".into(), json!(false));
    let resp = exec::graph_verb(exec, ctx, "graph.peek", &root, payload)?;
    let peek = resp.get("peek").cloned().unwrap_or(Value::Null);
    let graph = &peek["graph"];
    let Some(center) = graph.get("center").filter(|c| crate::cli::footer::truthy(Some(c))) else {
        return Ok(ok(
            &format!(
                "Symbol '{symbol}' not found in the index. Check `gmax status` to see which projects are indexed, or try `gmax search {symbol}` to find similar symbols."
            ),
            None,
        ));
    };
    let meta = peek.get("meta").filter(|m| !m.is_null());
    let exported = meta.and_then(|m| m.get("isExported")).filter(|v| !v.is_null()).is_some_and(|v| crate::cli::footer::truthy(Some(v)));
    let start = or_line(meta.and_then(|m| m.get("startLine")), line(center));
    let end = or_line(meta.and_then(|m| m.get("endLine")), line(center));

    let mut sig_text = "(source not available)".to_string();
    let mut body_lines = 0;
    let file = s(center.get("file"));
    if let Some(content) = resolve_contained_file(&root, &file).and_then(|p| read_utf8(&p)) {
        let lines: Vec<&str> = content.split('\n').collect();
        let chunk = js_slice(&lines, start, end + 1.0);
        body_lines = chunk.len();
        let mut sig: Vec<&str> = vec![];
        for l in &chunk {
            sig.push(l);
            if l.contains('{') || l.contains("=>") {
                break;
            }
        }
        sig_text = crate::rank::js_trim(&sig.join("\n")).to_string();
    }

    let callers: Vec<Value> = if depth > 1.0 {
        fn walk(trees: &[Value], flat: &mut Vec<Value>) {
            for t in trees {
                flat.push(t["node"].clone());
                walk(&arr(t.get("callers")), flat);
            }
        }
        let mut flat = vec![];
        walk(&arr(peek.get("callerTree")), &mut flat);
        flat
    } else {
        arr(graph.get("callers"))
    };

    let exported = if exported { ", exported" } else { "" };
    let mut parts = vec![
        format!("{}  {}:{}  [{}{exported}]", s(center.get("symbol")), rel(&file, &root), js_number(line(center) + 1.0), s(center.get("role"))),
        String::new(),
        format!("  {sig_text}"),
    ];
    if body_lines > 3 {
        parts.push(format!("    // ... ({body_lines} lines total)"));
    }
    parts.push(String::new());

    let located = |c: &Value| {
        c.get("file").filter(|f| crate::cli::footer::truthy(Some(f))).map(|f| format!("{}:{}", rel(&js_string(f), &root), js_number(line(c) + 1.0)))
    };
    if callers.is_empty() {
        parts.push("No known callers.".into());
    } else {
        parts.push(format!("callers ({}):", callers.len()));
        for c in callers.iter().take(MAX_CALLERS) {
            let loc = located(c).unwrap_or_else(|| "(not indexed)".into());
            let tag = match c.get("edgeKind").and_then(Value::as_str) {
                Some(k @ ("member" | "type")) => format!(" ({k})"),
                _ => String::new(),
            };
            parts.push(format!("  <- {}  {loc}{tag}", s(c.get("symbol"))));
        }
        if callers.len() > MAX_CALLERS {
            parts.push(format!("  ... and {} more", callers.len() - MAX_CALLERS));
        }
    }
    parts.push(String::new());

    let callees = arr(graph.get("callees"));
    if callees.is_empty() {
        parts.push("No known callees.".into());
    } else {
        parts.push(format!("callees ({}):", callees.len()));
        for c in callees.iter().take(MAX_CALLEES) {
            let loc = located(c).unwrap_or_else(|| {
                if c.get("resolution") == Some(&json!("ambiguous-member")) { "(receiver unresolved)" } else { "(not indexed)" }.into()
            });
            parts.push(format!("  -> {}  {loc}", s(c.get("symbol"))));
        }
        if callees.len() > MAX_CALLEES {
            parts.push(format!("  ... and {} more", callees.len() - MAX_CALLEES));
        }
    }
    if depth > 1.0 {
        parts.push(format!("Caller {}", graph_work_note(peek.get("callerWork"))));
    }
    Ok(ok(&parts.join("\n"), None))
}
