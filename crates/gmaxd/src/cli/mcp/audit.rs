//! `handleAudit`, over the `graph.audit` verb.

use super::exec::{self, Exec, StoreCtx};
use super::graph::registered_root;
use super::tools::{err, ok, tool_error};
use crate::cli::footer::truthy;
use crate::cli::out::js_number;
use crate::cli::read::audit::bounded_agent_list;
use crate::cli::store_access::{Failure, js_string};
use crate::daemon::commands::documents::contract::js_number as num;
use serde_json::{Map, Value};

fn s(v: Option<&Value>) -> String {
    v.map(js_string).unwrap_or_else(|| "undefined".into())
}

fn n(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(f64::NAN)
}

fn list(v: &Value, key: &str) -> Vec<Value> {
    v.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `handleAudit`.
pub fn audit(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let Some(root) = registered_root(ctx, args) else { return Ok(err("Project not added to gmax yet.")) };
    let top = args.get("top").and_then(Value::as_f64).filter(|n| *n != 0.0 && !n.is_nan()).unwrap_or(10.0).max(1.0).min(50.0);
    Ok(report(exec, ctx, &root, top).unwrap_or_else(|f| tool_error("Audit failed", &f)))
}

fn report(exec: &Exec, ctx: &StoreCtx, root: &str, top: f64) -> Result<Value, Failure> {
    let mut payload = Map::new();
    payload.insert("top".into(), num(top));
    let resp = exec::graph_verb(exec, ctx, "graph.audit", root, payload)?;
    let Some(audit) = resp.get("audit").filter(|a| truthy(Some(a))) else {
        return Ok(ok(&format!("No indexed data found for {root}. Run: gmax index --path {root}"), None));
    };
    let at = |v: &Value| format!("{}:{}", s(v.get("file")), js_number(n(v.get("line")) + 1.0));
    let mut lines = vec![format!(
        "Audit — {} chunks across {} files",
        s(audit.get("scannedChunks")),
        s(audit.get("scannedFiles"))
    )];
    if truthy(audit.get("ambiguousSymbols")) {
        lines.push(format!("Unresolved symbol names omitted: {}", s(audit.get("ambiguousSymbols"))));
    }
    lines.push(String::new());
    lines.push("God nodes (most depended-upon symbols):".into());
    let gods = list(audit, "godNodes");
    for g in &gods {
        lines.push(format!(
            "  {} — {} files, {} refs ({})",
            s(g.get("symbol")),
            s(g.get("inboundFiles")),
            s(g.get("totalRefs")),
            at(g)
        ));
    }
    if gods.is_empty() {
        lines.push("  none".into());
    }
    lines.push(String::new());
    lines.push("Hub files (most depended-upon files):".into());
    let hubs = list(audit, "hubFiles");
    for h in &hubs {
        lines.push(format!(
            "  {} — {} dependents, {} defs, fan-out {}",
            s(h.get("file")),
            s(h.get("dependents")),
            s(h.get("defines")),
            s(h.get("fanOut"))
        ));
    }
    if hubs.is_empty() {
        lines.push("  none".into());
    }
    lines.push(String::new());
    lines.push("File dependency cycles (symbol-derived):".into());
    let cycles = list(audit, "fileCycles");
    for c in &cycles {
        let files: Vec<String> = list(c, "files").iter().map(js_string).collect();
        let (text, omitted) = bounded_agent_list(&files);
        lines.push(format!(
            "  {text} - {} files, {} internal edges; omitted_files={omitted}",
            files.len(),
            s(c.get("edgeCount"))
        ));
    }
    if cycles.is_empty() {
        lines.push("  none".into());
    }
    lines.push(String::new());
    let dead_total = n(audit.get("deadTotal"));
    lines.push(format!(
        "Dead-code candidates ({} non-exported symbols with zero inbound refs):",
        s(audit.get("deadTotal"))
    ));
    let dead = list(audit, "deadCandidates");
    for d in &dead {
        lines.push(format!("  {} ({})", s(d.get("symbol")), at(d)));
    }
    if dead.is_empty() {
        lines.push("  none".into());
    }
    if dead_total > dead.len() as f64 {
        lines.push(format!("  … and {} more", js_number(dead_total - dead.len() as f64)));
    }
    lines.push(String::new());
    lines.push(
        "Static call graph: dynamic dispatch, reflection, eval, and type-position-only references are invisible. Dead candidates are hypotheses — verify with the `dead` tool before removing."
            .into(),
    );
    Ok(ok(&lines.join("\n"), None))
}
