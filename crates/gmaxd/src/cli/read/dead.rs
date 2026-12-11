//! `src/commands/dead.ts`: whether a symbol has any inbound callers.

use super::common::*;
use crate::cli::out::{js_number, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{find_project_root, resolve_root_or_exit};
use crate::cli::store_access::Failure;
use serde_json::{Map, Value, json};

const TOP_CALLERS: usize = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Status {
    Dead,
    PublicExport,
    Live,
}

struct DeadResult {
    status: Status,
    symbol: String,
    def_path: String,
    def_line: f64,
    caller_count: f64,
    top_callers: Vec<(String, f64)>,
}

/// `statusLabel(status)`.
fn status_label(status: Status) -> &'static str {
    match status {
        Status::Dead => "DEAD",
        Status::PublicExport => "PUBLIC EXPORT",
        Status::Live => "LIVE",
    }
}

fn loc(file: &str, line: f64, root: &str) -> String {
    format!("{}:{}", rel(file, root), js_number(line + 1.0))
}

/// `formatHuman(r, projectRoot)`.
fn format_human(r: &DeadResult, root: &str, st: Style) -> String {
    let def_loc = loc(&r.def_path, r.def_line, root);
    match r.status {
        Status::Dead => format!("{}  {def_loc} defines {}", st.red(&st.bold("DEAD")), st.bold(&r.symbol)),
        Status::PublicExport => format!(
            "{}  {def_loc} defines {} {}",
            st.yellow(&st.bold("PUBLIC EXPORT")),
            st.bold(&r.symbol),
            st.dim("— no internal callers found; check external usage")
        ),
        Status::Live => {
            let count = r.caller_count;
            let tail = format!(
                "— {} inbound caller{} (top {}):",
                js_number(count),
                if count == 1.0 { "" } else { "s" },
                TOP_CALLERS.min(r.top_callers.len())
            );
            let mut lines =
                vec![format!("{}  {def_loc} defines {} {}", st.green(&st.bold("LIVE")), st.bold(&r.symbol), st.dim(&tail))];
            for (file, line) in &r.top_callers {
                lines.push(format!("  {}", loc(file, *line, root)));
            }
            lines.join("\n")
        }
    }
}

/// `formatAgent(r, projectRoot)`.
fn format_agent(r: &DeadResult, root: &str) -> String {
    let callers: Vec<String> = r.top_callers.iter().map(|(f, l)| loc(f, *l, root)).collect();
    [
        status_label(r.status).to_string(),
        loc(&r.def_path, r.def_line, root),
        js_number(r.caller_count),
        callers.join(","),
    ]
    .join("\t")
}

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return 1 };
    match dead(inv, &root) {
        Ok(code) => code,
        Err(f) => report_failure("Dead check failed:", &f),
    }
}

fn dead(inv: &Invocation, root: &str) -> Result<i32, Failure> {
    let symbol = arg(inv, 0).unwrap_or_default();
    let agent = flag(inv, "agent");
    let project_root = find_project_root(root);
    warn_stale_chunker(&project_root, agent)?;
    warn_stale_embedding(&project_root, agent)?;
    let scope = resolve_scope(&project_root, None, &opt_list(inv, "in"), &opt_list(inv, "exclude"))
        .map_err(|e| Failure::Error(e.to_string()))?;

    let mut payload = Map::new();
    payload.insert("target".into(), json!(symbol));
    let resp = call_graph_verb(&project_root, &scope, "graph.dead", payload)?;
    let facts = resp.get("dead").cloned().unwrap_or(Value::Null);

    if facts.get("found") != Some(&Value::Bool(true)) {
        log(&symbol_not_found_lines(&symbol, agent, Style { on: false }).join("\n"));
        return Ok(1);
    }
    let caller_count = num(facts.get("callerCount"));
    let status = if caller_count == 0.0 {
        if facts.get("isExported") == Some(&Value::Bool(true)) { Status::PublicExport } else { Status::Dead }
    } else {
        Status::Live
    };
    let result = DeadResult {
        status,
        symbol,
        def_path: s(facts.get("defPath")),
        def_line: num(facts.get("defLine")),
        caller_count,
        top_callers: facts
            .get("topCallers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|c| (s(c.get("file")), num(c.get("line"))))
            .collect(),
    };
    log(&if agent { format_agent(&result, &project_root) } else { format_human(&result, &project_root, Style::stdout()) });
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(status: Status, callers: usize) -> DeadResult {
        DeadResult {
            status,
            symbol: "add".into(),
            def_path: "/r/src/math.ts".into(),
            def_line: 0.0,
            caller_count: callers as f64,
            top_callers: (0..callers.min(3)).map(|i| (format!("/r/src/f{i}.ts"), i as f64)).collect(),
        }
    }

    #[test]
    fn human_live_names_the_count_and_top_callers() {
        let st = Style { on: false };
        assert_eq!(
            format_human(&result(Status::Live, 1), "/r", st),
            "LIVE  src/math.ts:1 defines add — 1 inbound caller (top 1):\n  src/f0.ts:1"
        );
        assert!(format_human(&result(Status::Live, 5), "/r", st).contains("— 5 inbound callers (top 3):"));
    }

    #[test]
    fn agent_line_is_four_tab_fields() {
        assert_eq!(format_agent(&result(Status::Dead, 0), "/r"), "DEAD\tsrc/math.ts:1\t0\t");
        assert_eq!(format_agent(&result(Status::PublicExport, 0), "/r"), "PUBLIC EXPORT\tsrc/math.ts:1\t0\t");
        assert_eq!(format_agent(&result(Status::Live, 2), "/r"), "LIVE\tsrc/math.ts:1\t2\tsrc/f0.ts:1,src/f1.ts:2");
    }
}
