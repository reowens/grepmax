//! `index-state-footer.ts`: the watch queue line and the index footer, in
//! both forms, with JavaScript's truthiness on the daemon's JSON.

use super::store_access::js_string;
use serde_json::Value;

/// JavaScript truthiness.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        _ => true,
    }
}

/// `${v}` for a field that may be missing (`undefined`).
fn tpl(v: Option<&Value>) -> String {
    v.map(js_string).unwrap_or_else(|| "undefined".into())
}

/// `formatWatchQueue(queue)`.
pub fn format_watch_queue(q: &Value) -> String {
    let age = match q.get("oldestLiveEditAgeMs") {
        Some(Value::Null) => "none".to_string(),
        Some(v) => match v.as_f64() {
            Some(ms) => format!("{}s", super::out::js_number((ms / 1000.0).ceil())),
            None => "NaNs".into(),
        },
        None => "NaNs".into(),
    };
    format!(
        "live={} catchup={} cleanup={} active={} oldestLiveEdit={age}",
        tpl(q.get("live")),
        tpl(q.get("catchup")),
        tpl(q.get("cleanup")),
        tpl(q.get("activeFiles")),
    )
}

/// `formatIndexStateFooter(state, { agent })`.
pub fn format_index_state_footer(state: Option<&Value>, agent: bool) -> Option<String> {
    let s = state.filter(|v| truthy(Some(v)))?;
    let get = |k: &str| s.get(k);
    let mode = get("watcherMode").and_then(Value::as_str);
    let mut issues: Vec<String> = vec![];
    if truthy(get("failedFiles")) {
        issues.push(format!("{} files failed", tpl(get("failedFiles"))));
    }
    if truthy(get("degraded")) && !truthy(get("failedFiles")) && mode != Some("degraded") {
        issues.push("reconciliation incomplete".into());
    }
    if mode == Some("polling") {
        issues.push("polling; changes may lag up to 5min".into());
    }
    if mode == Some("recovering") {
        issues.push("watcher recovering".into());
    }
    if mode == Some("degraded") {
        let reason = match get("watcherReason") {
            None | Some(Value::Null) => "coverage incomplete".to_string(),
            Some(v) => js_string(v),
        };
        issues.push(format!("watcher degraded: {reason}"));
    }
    let migration = get("migration").filter(|m| !m.is_null());
    let files_left = migration.and_then(|m| m.get("filesLeft")).filter(|v| !v.is_null());
    let migrating = files_left.and_then(Value::as_f64).unwrap_or(0.0) > 0.0;
    if truthy(get("catchupRunning")) && !migrating {
        issues.push("reconciling filesystem changes".into());
    }
    if !issues.is_empty() {
        let next = if truthy(get("failedFiles")) || truthy(get("degraded")) {
            "inspect gmax watch status; retry after recovery"
        } else {
            "retry after reconciliation"
        };
        return Some(if agent {
            format!("[index: {} · results may be incomplete · {next}]", issues.join(" · "))
        } else {
            format!("Index: {} — results may be incomplete; {next}.", issues.join("; "))
        });
    }
    if !truthy(get("indexing")) {
        return None;
    }
    let pending = tpl(get("pendingFiles"));
    if truthy(get("verifying")) {
        let one = get("pendingFiles").and_then(Value::as_f64) == Some(1.0);
        return Some(if agent {
            format!("[index: verifying ~{pending} files · coverage not yet verified]")
        } else {
            format!("Index verifying {pending} file{} — coverage is not yet verified.", if one { "" } else { "s" })
        });
    }
    if let Some(m) = migration
        && m.get("filesLeft").and_then(Value::as_f64).is_some_and(|l| l > 0.0)
    {
        let done = tpl(m.get("filesDone"));
        let left = tpl(m.get("filesLeft"));
        let failed = match m.get("filesFailed") {
            None | Some(Value::Null) => None,
            Some(v) => truthy(Some(v)).then(|| js_string(v)),
        };
        return Some(if agent {
            format!(
                "[index: migrating embeddings · {done} files done · {left} left{} · results may be incomplete — retry for full coverage]",
                failed.as_ref().map(|f| format!(" · {f} failed")).unwrap_or_default()
            )
        } else {
            format!(
                "⚠️  Index moving to a new embedding generation ({done} files done, {left} left{}) — results may be incomplete.",
                failed.as_ref().map(|f| format!(", {f} failed")).unwrap_or_default()
            )
        });
    }
    let count = get("pendingFiles").and_then(Value::as_f64).is_some_and(|n| n > 0.0).then(|| format!("~{pending} files pending"));
    if agent {
        let mut parts = vec!["index: syncing".to_string()];
        if let Some(c) = &count {
            parts.push(c.clone());
        }
        parts.push("results may be incomplete — retry for full coverage".into());
        return Some(format!("[{}]", parts.join(" · ")));
    }
    let detail = count.map(|c| format!(" ({c})")).unwrap_or_default();
    Some(format!("⚠️  Index still syncing{detail} — results may be incomplete."))
}
