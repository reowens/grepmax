//! `handleListSymbols` and `handleDead`, with `deadResult` (`mcp-results.ts`).

use super::exec::{self, Exec, StoreCtx, resolve_mcp_project};
use super::graph::{registered_root, rel, str_arg};
use super::tools::{err, ok, tool_error};
use crate::cli::footer::truthy;
use crate::cli::out::js_number;
use crate::cli::store_access::{Failure, js_string};
use crate::daemon::commands::documents::contract::js_number as num;
use serde_json::{Map, Value, json};

fn s(v: Option<&Value>) -> String {
    v.map(js_string).unwrap_or_else(|| "undefined".into())
}

fn n(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(f64::NAN)
}

/// `handleListSymbols`.
pub fn list_symbols(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let pattern = args.get("pattern").and_then(Value::as_str);
    let limit = args.get("limit").and_then(Value::as_f64).filter(|n| *n != 0.0 && !n.is_nan()).unwrap_or(20.0).max(1.0).min(100.0);
    let path = args.get("path").and_then(Value::as_str);
    let Some(root) = resolve_mcp_project(None, &ctx.root, &ctx.projects).map(|p| p.root().to_string()) else {
        return Ok(err("Project not added to gmax yet. Ask the person before indexing it with `gmax add`."));
    };
    Ok(list(exec, ctx, &root, pattern, limit, path).unwrap_or_else(|f| tool_error("Symbol listing failed", &f)))
}

fn list(exec: &Exec, ctx: &StoreCtx, root: &str, pattern: Option<&str>, limit: f64, path: Option<&str>) -> Result<Value, Failure> {
    let prefix = match path.filter(|p| !p.is_empty()) {
        Some(p) => crate::paths::resolve_contained_path(root, p, Default::default()).map_err(|e| Failure::Error(e.to_string()))?,
        None if root.ends_with('/') => root.to_string(),
        None => format!("{root}/"),
    };
    let mut payload = Map::new();
    payload.insert("projectRoot".into(), json!(root));
    payload.insert("pathPrefix".into(), json!(prefix));
    if let Some(p) = pattern {
        payload.insert("pattern".into(), json!(p));
    }
    payload.insert("limit".into(), num(limit));
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("rows.symbols"));
    cmd.extend(payload.clone());
    let cmd = Value::Object(cmd);
    let entries = exec::read_store(
        ctx,
        "symbols",
        &mut || exec::send_mcp_command(exec, &cmd, 60_000),
        &mut || exec::local_store(exec, ctx, "rows.symbols", &payload),
        &mut Ok,
        None,
    )?;
    let entries = entries.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
    if entries.is_empty() {
        return Ok(ok("No symbols found. Run `gmax status` to verify the project is indexed, or `gmax index` to rebuild.", None));
    }
    let lines: Vec<String> = entries
        .iter()
        .map(|e| {
            let role = e.get("role").filter(|r| truthy(Some(r))).map(|r| {
                let units: Vec<u16> = js_string(r).encode_utf16().take(4).collect();
                format!(" [{}]", String::from_utf16_lossy(&units))
            });
            let exported = if truthy(e.get("exported")) { " exported" } else { "" };
            let line = js_number(1f64.max(n(e.get("line")) + 1.0));
            format!("{}{}{exported}\t{}:{line}", s(e.get("symbol")), role.unwrap_or_default(), rel(&s(e.get("path")), root))
        })
        .collect();
    Ok(ok(&lines.join("\n"), None))
}

/// `deadResult(symbol, root, facts)`: a fact the verb left out stays out.
fn dead_result(symbol: &str, root: &str, facts: &Value) -> Value {
    let found = truthy(facts.get("found"));
    let callers = n(facts.get("callerCount"));
    let exported = facts.get("isExported");
    let status = if !found {
        "not_found"
    } else if callers > 0.0 {
        "live"
    } else if truthy(exported) {
        "public_export"
    } else {
        "dead"
    };
    let mut out = Map::new();
    out.insert("schemaVersion".into(), json!(1));
    out.insert("symbol".into(), json!(symbol));
    out.insert("root".into(), json!(root));
    out.insert("status".into(), json!(status));
    let definition = found.then(|| {
        let mut d = Map::new();
        if let Some(p) = facts.get("defPath") {
            d.insert("path".into(), p.clone());
        }
        d.insert("line".into(), num(n(facts.get("defLine")) + 1.0));
        Value::Object(d)
    });
    out.insert("definition".into(), definition.unwrap_or(Value::Null));
    if let Some(e) = exported {
        out.insert("isExported".into(), e.clone());
    }
    if let Some(c) = facts.get("callerCount") {
        out.insert("callerCount".into(), c.clone());
    }
    let top = facts.get("topCallers").and_then(Value::as_array).cloned().unwrap_or_default();
    let callers: Vec<Value> = top
        .iter()
        .map(|c| {
            let mut m = Map::new();
            if let Some(f) = c.get("file") {
                m.insert("path".into(), f.clone());
            }
            m.insert("line".into(), num(n(c.get("line")) + 1.0));
            Value::Object(m)
        })
        .collect();
    out.insert("callers".into(), Value::Array(callers));
    out.insert("approximate".into(), json!(true));
    Value::Object(out)
}

/// `handleDead`.
pub fn dead(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let symbol = str_arg(args, "symbol");
    if symbol.is_empty() {
        return Ok(err("Missing required parameter: symbol"));
    }
    Ok(dead_check(exec, ctx, args, &symbol).unwrap_or_else(|f| tool_error("Dead check failed", &f)))
}

fn dead_check(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>, symbol: &str) -> Result<Value, Failure> {
    let Some(root) = registered_root(ctx, args) else { return Ok(err("Project not added to gmax yet.")) };
    let mut payload = Map::new();
    payload.insert("target".into(), json!(symbol));
    let resp = exec::graph_verb(exec, ctx, "graph.dead", &root, payload)?;
    let facts = resp.get("dead").cloned().unwrap_or(Value::Null);
    let structured = dead_result(symbol, &root, &facts);
    if !truthy(facts.get("found")) {
        return Ok(ok(
            &format!(
                "Symbol '{symbol}' not found in the index. Check `gmax status` to see which projects are indexed, or try `gmax search {symbol}` to find similar symbols."
            ),
            Some(structured),
        ));
    }
    let def = format!("{}:{}", rel(&s(facts.get("defPath")), &root), js_number(n(facts.get("defLine")) + 1.0));
    let count = n(facts.get("callerCount"));
    if count == 0.0 {
        if truthy(facts.get("isExported")) {
            return Ok(ok(
                &format!("PUBLIC EXPORT  {def} defines {symbol} — no internal callers found; check external usage"),
                Some(structured),
            ));
        }
        return Ok(ok(&format!("DEAD  {def} defines {symbol}"), Some(structured)));
    }
    let top = facts.get("topCallers").and_then(Value::as_array).cloned().unwrap_or_default();
    let plural = if count == 1.0 { "" } else { "s" };
    let mut lines = vec![format!("LIVE  {def} defines {symbol} — {} inbound caller{plural} (top {}):", js_number(count), top.len())];
    for c in &top {
        lines.push(format!("  {}:{}", rel(&s(c.get("file")), &root), js_number(n(c.get("line")) + 1.0)));
    }
    Ok(ok(&lines.join("\n"), Some(structured)))
}
