//! `src/commands/similar.ts`: code whose vectors sit nearest a symbol's or a
//! file's chunk.

use super::common::*;
use crate::cli::ipc;
use crate::cli::out::{log, to_fixed};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, resolve_root_or_exit};
use crate::cli::store_access::{Failure, StoreRead, with_store_read};
use crate::paths::{ContainOptions, resolve_contained_path};
use serde_json::{Map, Value, json};

/// `Number.parseFloat(s)`: the longest decimal prefix after leading space,
/// `NaN` when there is none.
pub fn parse_float(raw: &str) -> f64 {
    let t = raw.trim_start_matches(js_space);
    let b = t.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    if t[i..].starts_with("Infinity") {
        return if b.first() == Some(&b'-') { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    let digits = |i: &mut usize| {
        let start = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        *i > start
    };
    let mut any = digits(&mut i);
    if i < b.len() && b[i] == b'.' {
        let mut j = i + 1;
        if digits(&mut j) || any {
            any = true;
            i = j;
        }
    }
    if !any {
        return f64::NAN;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        if digits(&mut j) {
            i = j;
        }
    }
    t[..i].parse().unwrap_or(f64::NAN)
}

/// `Math.min(Math.max(Number.parseInt(opts.maxCount || "5", 10), 1), 25)`.
fn limit_of(raw: Option<&str>) -> f64 {
    let parsed = parse_int(raw.filter(|r| !r.is_empty()).unwrap_or("5"));
    if parsed.is_nan() { f64::NAN } else { parsed.max(1.0).min(25.0) }
}

/// A JavaScript number as JSON: `NaN` and the infinities become `null`.
pub fn json_num(v: f64) -> Value {
    if !v.is_finite() {
        Value::Null
    } else if v.fract() == 0.0 && v.abs() < 9e15 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

/// `results.slice(0, limit)` with a possibly-`NaN` limit.
fn take_limit(rows: &[Value], limit: f64) -> &[Value] {
    let n = if limit.is_nan() { 0 } else { (limit as usize).min(rows.len()) };
    &rows[..n]
}

/// Node's `inProcess` hands `runSimilar` the raw limit; a `NaN` one reaches
/// LanceDB's binding as `k = NaN` once the source chunk is found, which the
/// binding refuses. The daemon path clamps it instead.
fn in_process(project_root: &str, wire: &Map<String, Value>, limit: f64) -> Result<Value, Failure> {
    let resp = verb_in_process(project_root, "vector.similar", wire)?;
    let found = !matches!(resp.get("status").and_then(Value::as_str), Some("not-found" | "no-vector"));
    if found && limit.is_nan() {
        return Err(Failure::Error(
            "Failed to execute query stream: GenericFailure, Invalid input, k must be positive".into(),
        ));
    }
    Ok(resp)
}

pub fn run(inv: &Invocation) -> i32 {
    match similar(inv) {
        Ok(code) => code,
        Err(f) => report_failure("Similar search failed:", &f),
    }
}

fn similar(inv: &Invocation) -> Result<i32, Failure> {
    let target = arg(inv, 0).unwrap_or_default();
    let agent = flag(inv, "agent");
    let limit = limit_of(opt_str(inv, "maxCount"));
    let threshold = {
        let t = parse_float(opt_str(inv, "threshold").filter(|t| !t.is_empty()).unwrap_or("0"));
        if t.is_nan() || t == 0.0 { 0.0 } else { t }
    };

    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return Ok(1) };
    let project_root = find_project_root(&root);
    warn_stale_chunker(&project_root, agent)?;
    warn_stale_embedding(&project_root, agent)?;
    ensure_project_paths(&project_root);

    let is_file = target.contains('/') || (target.contains('.') && !target.contains(' '));
    let abs_path = if is_file {
        let opts = ContainOptions { verify_existing_target: true, ..Default::default() };
        Some(resolve_contained_path(&project_root, &target, opts).map_err(|e| Failure::Error(e.to_string()))?)
    } else {
        None
    };
    let scope = resolve_scope(&project_root, None, &opt_list(inv, "in"), &opt_list(inv, "exclude"))
        .map_err(|e| Failure::Error(e.to_string()))?;

    let mut wire = Map::new();
    wire.insert("projectRoot".into(), json!(project_root));
    if let Some(p) = &abs_path {
        wire.insert("absPath".into(), json!(p));
    } else {
        wire.insert("symbol".into(), json!(target));
    }
    wire.insert(
        "scope".into(),
        json!({"pathPrefix": scope.path_prefix, "inPrefixes": scope.in_prefixes, "excludePrefixes": scope.exclude_prefixes}),
    );
    wire.insert("limit".into(), json_num(limit));
    wire.insert("threshold".into(), json_num(threshold));
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("vector.similar"));
    cmd.extend(wire.clone());
    let cmd = Value::Object(cmd);

    let result = with_store_read(
        "similar",
        StoreRead {
            daemon: &mut || ipc::send(&cmd, Some(60_000)),
            in_process: &mut || in_process(&project_root, &wire, limit),
            render: &mut Ok,
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: false,
        },
    )?;

    match result.get("status").and_then(Value::as_str) {
        Some("not-found") => {
            let plain = Style { on: false };
            let lines =
                if is_file { file_not_found_lines(&target, agent, plain) } else { symbol_not_found_lines(&target, agent, plain) };
            log(&lines.join("\n"));
            return Ok(1);
        }
        Some("no-vector") => {
            log("Source chunk has no embedding vector.");
            return Ok(1);
        }
        _ => {}
    }

    let rows: Vec<Value> = result.get("results").and_then(Value::as_array).cloned().unwrap_or_default();
    if rows.is_empty() {
        log(&format!("No similar code found for {target}."));
        return Ok(0);
    }
    let with_slash = crate::walk::node_path::with_sep(&project_root);
    let rel = |p: &str| p.strip_prefix(&with_slash).unwrap_or(p).to_string();
    let field = |r: &Value| {
        let sym = r.get("defined_symbols").and_then(Value::as_array).and_then(|a| a.first()).map(|v| s(Some(v)));
        let start = r.get("start_line").filter(|v| !v.is_null());
        let line = crate::cli::out::js_number(start.map_or(0.0, |v| num(Some(v))) + 1.0);
        let distance = r.get("_distance").filter(|v| !v.is_null()).map_or(0.0, |v| num(Some(v)));
        (rel(&s(r.get("path"))), line, sym.unwrap_or_default(), to_fixed(distance, 3))
    };
    let role_of = |r: &Value, fallback: &str| {
        let role = r.get("role").filter(|v| crate::cli::footer::truthy(Some(v))).map(|v| s(Some(v)));
        role.unwrap_or_else(|| fallback.to_string())
    };
    let shown = take_limit(&rows, limit);
    if agent {
        for r in shown {
            let (path, line, sym, dist) = field(r);
            let role = String::from_utf16_lossy(&role_of(r, "IMPL").encode_utf16().take(4).collect::<Vec<u16>>());
            log(&format!("{path}:{line}\t{sym}\t[{role}]\td={dist}"));
        }
    } else {
        log(&format!("Code similar to {target}:\n"));
        for r in shown {
            let (path, line, sym, dist) = field(r);
            log(&format!("  {path}:{line}  {sym}  [{}]  (distance: {dist})", role_of(r, "IMPLEMENTATION")));
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_float_takes_the_decimal_prefix() {
        assert_eq!(parse_float("0.5"), 0.5);
        assert_eq!(parse_float("  .25x"), 0.25);
        assert_eq!(parse_float("1e-1"), 0.1);
        assert_eq!(parse_float("3."), 3.0);
        assert_eq!(parse_float("2e"), 2.0);
        assert!(parse_float("x").is_nan());
        assert!(parse_float(".").is_nan());
        assert_eq!(parse_float("-Infinity"), f64::NEG_INFINITY);
    }

    #[test]
    fn limit_clamps_and_keeps_nan() {
        assert_eq!(limit_of(None), 5.0);
        assert_eq!(limit_of(Some("0")), 1.0);
        assert_eq!(limit_of(Some("99")), 25.0);
        assert!(limit_of(Some("x")).is_nan());
        assert!(take_limit(&[json!(1)], f64::NAN).is_empty());
    }
}
