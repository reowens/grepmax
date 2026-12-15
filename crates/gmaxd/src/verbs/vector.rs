//! `vector.similar` and `vector.surprises` (`src/lib/daemon/vector-handler.ts`).

use super::*;
use lancedb::query::{QueryBase, Select, VectorQuery};

/// `configureAnnVectorQuery` (`src/lib/store/ann-config.ts`).
pub fn configure_ann(q: VectorQuery) -> VectorQuery {
    let q = q.column("vector");
    if std::env::var("GMAX_ANN").as_deref() != Ok("1") {
        return q.bypass_vector_index();
    }
    let pos = |name: &str, fallback: usize| match crate::rank::env_int(name) {
        Some(n) if n > 0 => n as usize,
        _ => fallback,
    };
    let minimum = pos("GMAX_ANN_NPROBES", 20);
    let maximum = minimum.max(pos("GMAX_ANN_MAX_NPROBES", 200));
    // Both are positive, which is all the setters check.
    q.minimum_nprobes(minimum).and_then(|q| q.maximum_nprobes(Some(maximum))).expect("positive nprobes")
}

pub async fn similar(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let root = assert_readable_project(ctx, payload.get("projectRoot"))?;
    let scope = resolve_wire_scope(&root, payload.get("scope"))?;
    let abs_path = match non_empty_str(payload.get("absPath")) {
        Some(p) => Some(crate::paths::contained(&root, &p)?),
        None => None,
    };
    let symbol = non_empty_str(payload.get("symbol"));
    if abs_path.is_none() && symbol.is_none() {
        return Err(VerbError::new("missing target"));
    }
    let limit = clamp_int(payload.get("limit"), 5, 1, 25) as usize;
    let threshold = payload.get("threshold").and_then(|v| v.as_f64()).filter(|v| v.is_finite()).unwrap_or(0.0);
    crate::daemon::control::idle::touch();

    let source_filter = match &abs_path {
        Some(p) => format!("path = '{}'", escape_sql(p)),
        None => format!(
            "array_contains(defined_symbols, '{}') AND {}",
            escape_sql(symbol.as_deref().unwrap_or("")),
            path_starts_with(&crate::walk::node_path::with_sep(&root))
        ),
    };
    let source_rows =
        select_rows(ctx.store()?, &["vector", "path", "defined_symbols", "start_line"], Some(&source_filter), Some(1)).await?;
    let Some(source) = source_rows.first() else {
        return Ok(json!({"ok": true, "status": "not-found"}));
    };
    let vector: Vec<f32> = to_arr(source.get("vector")).iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect();
    let source_path = str_or_empty(source.get("path"));
    if vector.is_empty() {
        return Ok(json!({"ok": true, "status": "no-vector"}));
    }
    let cols: Vec<(String, String)> = ["path", "start_line", "end_line", "defined_symbols", "role", "content", "_distance"]
        .iter()
        .map(|c| (c.to_string(), c.to_string()))
        .collect();
    let q = configure_ann(ctx.store()?.table.query().nearest_to(vector)?)
        .select(Select::dynamic(&cols))
        .only_if(scope_where(&scope, None))
        .limit(limit + 5);
    let rows = json_rows(&collect(&q).await?);
    let results: Vec<Value> = rows
        .iter()
        .filter(|r| {
            if r.get("path").and_then(|v| v.as_str()) == Some(source_path.as_str())
                && r.get("start_line") == source.get("start_line")
            {
                return false;
            }
            if threshold > 0.0 {
                let d = num_or_zero(r.get("_distance"));
                let sim = 1.0 / (1.0 + if d.is_nan() { 0.0 } else { d });
                if sim < threshold {
                    return false;
                }
            }
            true
        })
        .map(|r| {
            let n = |k: &str| crate::search::num(r.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0));
            let s = |k: &str| r.get(k).filter(|v| !v.is_null()).map(js_to_string).unwrap_or_default();
            json!({
                "path": s("path"),
                "start_line": n("start_line"),
                "end_line": n("end_line"),
                "defined_symbols": to_arr(r.get("defined_symbols")),
                "role": s("role"),
                "_distance": n("_distance"),
            })
        })
        .collect();
    Ok(json!({"ok": true, "status": "ok", "results": results}))
}
