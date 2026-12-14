//! `src/commands/surprises.ts`: embedding-similar file pairs the static graph
//! does not connect (experimental).

use super::common::*;
use super::similar::{json_num, parse_float};
use crate::cli::ipc;
use crate::cli::out::{error, json_stringify, log, to_fixed};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, resolve_root_or_exit};
use crate::cli::store_access::{Failure, StoreRead, js_string, with_store_read};
use serde_json::{Map, Value, json};

/// `MAX_SURPRISE_ROWS` and `DEFAULT_SURPRISE_OPTIONS`.
pub(crate) const MAX_SURPRISE_ROWS: f64 = 100_000.0;
pub(crate) const DEFAULT_SAMPLE: f64 = 160.0;
pub(crate) const DEFAULT_NEIGHBORS: f64 = 20.0;
pub(crate) const DEFAULT_DIR_DEPTH: f64 = 3.0;
pub(crate) const DEFAULT_MIN_SIMILARITY: f64 = 0.0;
pub(crate) const DEFAULT_MAX_ROWS: f64 = 50_000.0;

/// surprises.ts's styles; its `dim` closes with 39, as audit.ts's does.
#[derive(Clone, Copy)]
struct SurpriseStyle {
    on: bool,
}

impl SurpriseStyle {
    fn wrap(&self, open: &str, close: &str, s: &str) -> String {
        if self.on { format!("\x1b[{open}m{s}\x1b[{close}m") } else { s.to_string() }
    }
    fn bold(&self, s: &str) -> String {
        self.wrap("1", "22", s)
    }
    fn dim(&self, s: &str) -> String {
        self.wrap("2", "39", s)
    }
    fn cyan(&self, s: &str) -> String {
        self.wrap("36", "39", s)
    }
}

/// `parseIntOption(value, fallback, max)`.
fn parse_int_option(value: Option<&str>, fallback: f64, max: f64) -> f64 {
    let parsed = parse_int(value.unwrap_or(""));
    if !parsed.is_finite() || parsed <= 0.0 { fallback } else { parsed.min(max) }
}

/// `parseFloatOption(value, fallback)`.
fn parse_float_option(value: Option<&str>, fallback: f64) -> f64 {
    let parsed = parse_float(value.unwrap_or(""));
    if parsed.is_finite() && parsed >= 0.0 { parsed } else { fallback }
}

pub(crate) fn at<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().try_fold(v, |v, k| v.get(*k))
}

pub(crate) fn text(v: &Value, keys: &[&str]) -> String {
    s(at(v, keys))
}

pub(crate) fn fixed3(v: &Value, key: &str) -> String {
    to_fixed(num(v.get(key)), 3)
}

/// `path.dirname(p)`.
fn dirname(p: &str) -> String {
    if crate::paths::windows() {
        return crate::walk::node_path::dirname(p);
    }
    let trimmed = p.trim_end_matches('/');
    if trimmed.is_empty() {
        return if p.starts_with('/') { "/".into() } else { ".".into() };
    }
    match trimmed.rfind('/') {
        None => ".".into(),
        Some(0) => "/".into(),
        Some(i) => trimmed[..i].to_string(),
    }
}

/// `directoryBucket(rel, depth)`.
fn directory_bucket(rel: &str, depth: f64) -> String {
    let dir = dirname(rel);
    if dir == "." {
        return dir;
    }
    let sep = crate::walk::node_path::sep();
    let parts: Vec<&str> = dir.split(sep).collect();
    let n = if depth.is_nan() || depth <= 0.0 { 0 } else { (depth as usize).min(parts.len()) };
    let joined = parts[..n].join(sep.encode_utf8(&mut [0; 4]));
    if joined.is_empty() { ".".into() } else { joined }
}

/// `findingBucketLabel(finding, dirDepth)`.
pub(crate) fn finding_bucket_label(f: &Value, dir_depth: f64) -> String {
    format!("{}<->{}", directory_bucket(&text(f, &["fileA"]), dir_depth), directory_bucket(&text(f, &["fileB"]), dir_depth))
}

/// `lineLabel(row)`.
pub(crate) fn line_label(row: &Value) -> String {
    let first = row.get("definedSymbols").and_then(Value::as_array).and_then(|a| a.first());
    let sym = if crate::cli::footer::truthy(first) { format!(" {}", s(first)) } else { String::new() };
    format!("{}:{}{sym}", text(row, &["relPath"]), crate::cli::out::js_number(num(row.get("startLine")) + 1.0))
}

/// `findingExamples(finding, 2)`.
fn finding_examples(f: &Value) -> Vec<Value> {
    match f.get("examples").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        Some(a) => a.iter().take(2).cloned().collect(),
        None => vec![f.get("representative").cloned().unwrap_or(Value::Null)],
    }
}

/// `formatPenaltySummary(parts)`.
pub(crate) fn format_penalty_summary(parts: Option<&Value>) -> String {
    let parts = parts.unwrap_or(&Value::Null);
    let entries: Vec<String> = [
        ("tiny", "tinyHelperPenalty"),
        ("type", "typeConstantPenalty"),
        ("wrapper", "wrapperPenalty"),
        ("generic", "genericSymbolPenalty"),
    ]
    .iter()
    .filter(|(_, key)| num(parts.get(*key)) > 0.0)
    .map(|(name, key)| format!("{name}:{}", s(parts.get(*key))))
    .collect();
    if entries.is_empty() { "none".into() } else { entries.join(",") }
}

/// `skeletonHint(finding)`.
pub(crate) fn skeleton_hint(f: &Value) -> String {
    format!(
        "gmax skeleton {} | gmax skeleton {}",
        json_stringify(f.get("fileA").unwrap_or(&Value::Null)),
        json_stringify(f.get("fileB").unwrap_or(&Value::Null))
    )
}

pub(crate) fn joined(v: Option<&Value>, sep: &str) -> String {
    v.and_then(Value::as_array)
        .map(|a| a.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(sep))
        .unwrap_or_default()
}

fn findings(r: &Value, top: f64) -> Vec<&Value> {
    r.get("findings").and_then(Value::as_array).into_iter().flatten().take(top as usize).collect()
}

/// `formatAgent(result, top)`.
fn format_agent(r: &Value, top: f64) -> String {
    let summary = r.get("summary").unwrap_or(&Value::Null);
    let dir_depth = num(at(summary, &["options", "dirDepth"]));
    let mut lines = vec![format!(
        "summary\t{}\t{}\t{}\t{}",
        text(summary, &["sampledAnchors"]),
        text(summary, &["codeRows"]),
        text(summary, &["acceptedPairs"]),
        text(summary, &["acceptedFilePairs"])
    )];
    for f in findings(r, top) {
        let pair = f.get("representative").unwrap_or(&Value::Null);
        lines.push(
            [
                "surprise".to_string(),
                fixed3(f, "score"),
                fixed3(f, "maxSimilarity"),
                text(f, &["pairCount"]),
                text(f, &["fileA"]),
                text(f, &["fileB"]),
                line_label(pair.get("source").unwrap_or(&Value::Null)),
                line_label(pair.get("target").unwrap_or(&Value::Null)),
                joined(f.get("reasons"), ","),
                format!("buckets={}", finding_bucket_label(f, dir_depth)),
                format!("top_sims={}", joined(f.get("topSimilarities"), ",")),
                format!("penalties={}", format_penalty_summary(pair.get("scoreParts"))),
                format!("next={}", skeleton_hint(f)),
            ]
            .join("\t"),
        );
    }
    lines.join("\n")
}

/// `formatHuman(result, top)`.
fn format_human(r: &Value, top: f64, st: SurpriseStyle) -> String {
    let summary = r.get("summary").unwrap_or(&Value::Null);
    let dir_depth = num(at(summary, &["options", "dirDepth"]));
    let score = |k: &str| text(summary, &["actionabilityScore", k]);
    let mut out = vec![
        format!(
            "{} {}",
            st.bold("Surprising connections"),
            st.dim("(experimental, embedding-similar but graph-disconnected file pairs)")
        ),
        st.dim(&format!(
            "  sampled {}/{} code chunks; accepted {} chunk pairs across {} file pairs",
            text(summary, &["sampledAnchors"]),
            text(summary, &["codeRows"]),
            text(summary, &["acceptedPairs"]),
            text(summary, &["acceptedFilePairs"])
        )),
        st.dim(&format!(
            "  score p50/p90/max {}/{}/{}; graph file edges filtered {}",
            score("p50"),
            score("p90"),
            score("max"),
            text(summary, &["filters", "graphEdge"])
        )),
        String::new(),
    ];
    let shown = findings(r, top);
    if r.get("findings").and_then(Value::as_array).is_none_or(Vec::is_empty) {
        out.push(st.dim("  none"));
        return out.join("\n");
    }
    for f in shown {
        let pair = f.get("representative").unwrap_or(&Value::Null);
        let source = pair.get("source").unwrap_or(&Value::Null);
        let target = pair.get("target").unwrap_or(&Value::Null);
        out.push(format!(
            "  {} sim={} pairs={}  {}",
            st.cyan(&format!("score={}", fixed3(f, "score"))),
            fixed3(f, "maxSimilarity"),
            text(f, &["pairCount"]),
            text(f, &["fileA"])
        ));
        out.push(format!("      <-> {}", text(f, &["fileB"])));
        out.push(format!("      best: {} <-> {}", line_label(source), line_label(target)));
        out.push(format!(
            "      detail: no static file edge; buckets={}; top_sims={}",
            finding_bucket_label(f, dir_depth),
            joined(f.get("topSimilarities"), ",")
        ));
        let reasons = joined(f.get("reasons"), ", ");
        out.push(format!(
            "      reasons: {}; penalties={}",
            if reasons.is_empty() { "none" } else { &reasons },
            format_penalty_summary(pair.get("scoreParts"))
        ));
        let examples = finding_examples(f);
        if examples.len() > 1 {
            let shown: Vec<String> = examples
                .iter()
                .map(|e| {
                    format!(
                        "{} <-> {}",
                        line_label(e.get("source").unwrap_or(&Value::Null)),
                        line_label(e.get("target").unwrap_or(&Value::Null))
                    )
                })
                .collect();
            out.push(format!("      examples: {}", shown.join("; ")));
        }
        out.push(format!("      next: {}", skeleton_hint(f)));
    }
    out.join("\n")
}

pub fn run(inv: &Invocation) -> i32 {
    let agent = flag(inv, "agent");
    if !flag(inv, "experimental") {
        let msg = "`gmax surprises` is experimental; rerun with --experimental.";
        error(&if agent { format!("error\texperimental_required\t{msg}") } else { msg.to_string() });
        return 1;
    }
    match surprises(inv, agent) {
        Ok(code) => code,
        Err(f) => report_failure("Surprises failed:", &f),
    }
}

fn surprises(inv: &Invocation, agent: bool) -> Result<i32, Failure> {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return Ok(1) };
    let project_root = find_project_root(&root);
    warn_stale_chunker(&project_root, agent)?;
    warn_stale_embedding(&project_root, agent)?;
    ensure_project_paths(&project_root);
    let top = parse_int_option(opt_str(inv, "top"), 20.0, 100.0);

    let scope = resolve_scope(&project_root, None, &opt_list(inv, "in"), &opt_list(inv, "exclude"))
        .map_err(|e| Failure::Error(e.to_string()))?;
    let project_prefix = if project_root.ends_with('/') { project_root.clone() } else { format!("{project_root}/") };
    let analysis_in = if !scope.in_prefixes.is_empty() {
        Some(scope.in_prefixes.clone())
    } else if scope.path_prefix != project_prefix {
        Some(vec![scope.path_prefix.clone()])
    } else {
        None
    };

    let mut options = Map::new();
    let int = |name: &str, fallback: f64, max: f64| json_num(parse_int_option(opt_str(inv, name), fallback, max));
    options.insert("sample".into(), int("sample", DEFAULT_SAMPLE, 10_000.0));
    options.insert("neighbors".into(), int("neighbors", DEFAULT_NEIGHBORS, 200.0));
    options.insert("dirDepth".into(), int("dirDepth", DEFAULT_DIR_DEPTH, 20.0));
    options.insert(
        "minSimilarity".into(),
        json_num(parse_float_option(opt_str(inv, "minSim"), DEFAULT_MIN_SIMILARITY)),
    );
    options.insert("maxRows".into(), int("maxRows", DEFAULT_MAX_ROWS, MAX_SURPRISE_ROWS));
    options.insert("includeTests".into(), json!(flag(inv, "includeTests")));
    options.insert("includeEval".into(), json!(flag(inv, "includeEval")));
    options.insert("includeGenerated".into(), json!(flag(inv, "includeGenerated")));
    if let Some(ins) = analysis_in {
        options.insert("in".into(), json!(ins));
    }
    if !scope.exclude_prefixes.is_empty() {
        options.insert("exclude".into(), json!(scope.exclude_prefixes));
    }

    let mut payload = Map::new();
    payload.insert("projectRoot".into(), json!(project_root));
    payload.insert("options".into(), Value::Object(options));
    payload.insert("top".into(), json_num(top));
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("vector.surprises"));
    cmd.extend(payload.clone());
    let cmd = Value::Object(cmd);

    let result = with_store_read(
        "surprises",
        StoreRead {
            daemon: &mut || ipc::send(&cmd, Some(300_000)),
            in_process: &mut || verb_in_process(&project_root, "vector.surprises", &payload),
            render: &mut Ok,
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: false,
        },
    )?;
    log(&if agent { format_agent(&result, top) } else { format_human(&result, top, SurpriseStyle { on: stdout_colors() }) });
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_and_float_options_fall_back_like_node() {
        assert_eq!(parse_int_option(Some("0"), 20.0, 100.0), 20.0);
        assert_eq!(parse_int_option(Some("x"), 20.0, 100.0), 20.0);
        assert_eq!(parse_int_option(Some("500"), 20.0, 100.0), 100.0);
        assert_eq!(parse_float_option(Some("-1"), 0.0), 0.0);
        assert_eq!(parse_float_option(Some("0.4"), 0.0), 0.4);
    }

    #[test]
    fn buckets_and_labels() {
        assert_eq!(directory_bucket("a/b/c/d/e.ts", 3.0), "a/b/c");
        assert_eq!(directory_bucket("e.ts", 3.0), ".");
        let row = json!({"relPath": "src/a.ts", "startLine": 4, "definedSymbols": ["run"]});
        assert_eq!(line_label(&row), "src/a.ts:5 run");
        let bare = json!({"relPath": "src/a.ts", "startLine": 0, "definedSymbols": []});
        assert_eq!(line_label(&bare), "src/a.ts:1");
    }

    #[test]
    fn penalties_list_only_positive_parts() {
        assert_eq!(format_penalty_summary(Some(&json!({"tinyHelperPenalty": 0}))), "none");
        assert_eq!(
            format_penalty_summary(Some(&json!({"tinyHelperPenalty": 0.25, "wrapperPenalty": 0.1}))),
            "tiny:0.25,wrapper:0.1"
        );
        assert_eq!(skeleton_hint(&json!({"fileA": "a.ts", "fileB": "b \"x\".ts"})), "gmax skeleton \"a.ts\" | gmax skeleton \"b \\\"x\\\".ts\"");
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn buckets_on_windows() {
        crate::paths::as_windows(|| {
            assert_eq!(directory_bucket(r"src\a\b.ts", 1.0), "src");
            assert_eq!(directory_bucket(r"src\a\b.ts", 2.0), r"src\a");
        });
    }
}
