//! `src/commands/audit.ts`: god nodes, hub files, file cycles and dead-code
//! candidates for the indexed project.

use super::common::*;
use crate::cli::footer::truthy;
use crate::cli::out::{js_number, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{find_project_root, resolve_root_or_exit};
use crate::cli::store_access::Failure;
use serde_json::{Map, Value, json};

/// audit.ts's own styles: its `dim` closes with the foreground reset (39),
/// not the intensity reset, and the port keeps those bytes.
#[derive(Clone, Copy)]
struct AuditStyle {
    on: bool,
}

impl AuditStyle {
    fn wrap(&self, open: &str, close: &str, s: &str) -> String {
        if self.on { format!("\x1b[{open}m{s}\x1b[{close}m") } else { s.to_string() }
    }
    fn bold(&self, s: &str) -> String {
        self.wrap("1", "22", s)
    }
    fn dim(&self, s: &str) -> String {
        self.wrap("2", "39", s)
    }
    fn red(&self, s: &str) -> String {
        self.wrap("31", "39", s)
    }
    fn cyan(&self, s: &str) -> String {
        self.wrap("36", "39", s)
    }
}

fn list<'a>(r: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    r.get(key).and_then(Value::as_array).into_iter().flatten()
}

fn n(v: &Value, key: &str) -> String {
    js_number(num(v.get(key)))
}

fn at(v: &Value) -> String {
    format!("{}:{}", s(v.get("file")), js_number(num(v.get("line")) + 1.0))
}

fn files_of(c: &Value) -> Vec<String> {
    list(c, "files").map(|f| s(Some(f))).collect()
}

/// `formatCycle(files)`.
fn format_cycle(files: &[String]) -> String {
    if files.len() > 6 {
        let mut shown = files[..6].to_vec();
        shown.push(format!("... {} more", files.len() - 6));
        shown.join(", ")
    } else {
        files.join(", ")
    }
}

/// `boundedAgentList(items)` from `agent-budget.ts`: at most 8 escaped items
/// and 1000 UTF-16 units, with the count left out.
pub fn bounded_agent_list(items: &[String]) -> (String, usize) {
    const MAX_ITEMS: usize = 8;
    const MAX_CHARS: usize = 1000;
    let mut shown: Vec<String> = Vec::new();
    let mut length = 0;
    for item in items.iter().take(MAX_ITEMS) {
        let field = item.replace('\\', "\\\\").replace('\t', "\\t").replace('\r', "\\r").replace('\n', "\\n");
        let next = length + field.encode_utf16().count() + usize::from(!shown.is_empty());
        if next > MAX_CHARS {
            break;
        }
        shown.push(field);
        length = next;
    }
    let omitted = items.len() - shown.len();
    (shown.join(","), omitted)
}

/// `formatHuman(r)`.
fn format_human(r: &Value, st: AuditStyle) -> String {
    let mut out = vec![format!(
        "{} {}",
        st.bold("Audit"),
        st.dim(&format!("— {} chunks across {} files", n(r, "scannedChunks"), n(r, "scannedFiles")))
    )];
    if truthy(r.get("ambiguousSymbols")) {
        out.push(format!("Unresolved symbol names omitted: {}", s(r.get("ambiguousSymbols"))));
    }
    out.push(String::new());
    out.push(st.bold("God nodes") + &st.dim(" (most depended-upon symbols)"));
    let gods: Vec<&Value> = list(r, "godNodes").collect();
    if gods.is_empty() {
        out.push(st.dim("  none"));
    }
    for g in gods {
        let def_files = num(g.get("defFiles"));
        let ambiguous = if def_files > 1.0 {
            st.dim(&format!("  ~defined in {} files, location is a guess", js_number(def_files)))
        } else {
            String::new()
        };
        out.push(format!(
            "  {} {}, {} refs  {}{ambiguous}",
            st.cyan(&pad_end(&s(g.get("symbol")), 28)),
            st.dim(&format!("{} files", n(g, "inboundFiles"))),
            n(g, "totalRefs"),
            st.dim(&at(g))
        ));
    }

    out.push(String::new());
    out.push(st.bold("Hub files") + &st.dim(" (most depended-upon files)"));
    let hubs: Vec<&Value> = list(r, "hubFiles").collect();
    if hubs.is_empty() {
        out.push(st.dim("  none"));
    }
    for h in hubs {
        out.push(format!(
            "  {} {}",
            pad_end(&s(h.get("file")), 44),
            st.dim(&format!("{} dependents, {} defs, fan-out {}", n(h, "dependents"), n(h, "defines"), n(h, "fanOut")))
        ));
    }

    out.push(String::new());
    out.push(st.bold("File dependency cycles") + &st.dim(" (symbol-derived, bounded SCCs)"));
    let cycles: Vec<&Value> = list(r, "fileCycles").collect();
    if cycles.is_empty() {
        out.push(st.dim("  none"));
    }
    for c in cycles {
        let files = files_of(c);
        out.push(format!(
            "  {}  {}",
            format_cycle(&files),
            st.dim(&format!("{} files, {} internal edges", files.len(), n(c, "edgeCount")))
        ));
    }

    out.push(String::new());
    let dead_total = num(r.get("deadTotal"));
    out.push(
        st.bold("Dead-code candidates")
            + &st.dim(&format!(" ({} non-exported symbols with zero inbound refs)", js_number(dead_total))),
    );
    let dead: Vec<&Value> = list(r, "deadCandidates").collect();
    if dead.is_empty() {
        out.push(st.dim("  none"));
    } else {
        for d in &dead {
            out.push(format!("  {} {}", st.red(&pad_end(&s(d.get("symbol")), 28)), st.dim(&at(d))));
        }
        if dead_total > dead.len() as f64 {
            out.push(st.dim(&format!("  … and {} more", js_number(dead_total - dead.len() as f64))));
        }
    }

    out.push(String::new());
    out.push(st.dim(
        "Static call graph: dynamic dispatch, reflection, eval, and string-built call sites are invisible. \
         Dead candidates are hypotheses — verify with `gmax dead <symbol>` and `grep` before removing.",
    ));
    out.join("\n")
}

/// `formatAgent(r)`.
fn format_agent(r: &Value) -> String {
    let mut lines = vec![
        format!("scanned\t{}\t{}", n(r, "scannedChunks"), n(r, "scannedFiles")),
        format!(
            "ambiguous_symbols_omitted\t{}",
            match r.get("ambiguousSymbols") {
                None | Some(Value::Null) => "0".to_string(),
                v => s(v),
            }
        ),
    ];
    for g in list(r, "godNodes") {
        let def_files = num(g.get("defFiles"));
        let ambiguous = if def_files > 1.0 { format!("\tdefs={}", js_number(def_files)) } else { String::new() };
        lines.push(format!(
            "god\t{}\t{}\t{}\t{}{ambiguous}",
            s(g.get("symbol")),
            at(g),
            n(g, "inboundFiles"),
            n(g, "totalRefs")
        ));
    }
    for h in list(r, "hubFiles") {
        lines.push(format!("hub\t{}\t{}\t{}\t{}", s(h.get("file")), n(h, "dependents"), n(h, "defines"), n(h, "fanOut")));
    }
    for c in list(r, "fileCycles") {
        let files = files_of(c);
        let (text, omitted) = bounded_agent_list(&files);
        lines.push(format!("cycle\t{text}\t{}\t{}\tomitted_files={omitted}", files.len(), n(c, "edgeCount")));
    }
    for d in list(r, "deadCandidates") {
        lines.push(format!("dead\t{}\t{}", s(d.get("symbol")), at(d)));
    }
    lines.push(format!("dead_total\t{}", n(r, "deadTotal")));
    lines.join("\n")
}

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return 1 };
    match audit(inv, &root) {
        Ok(code) => code,
        Err(f) => report_failure("Audit failed:", &f),
    }
}

/// `Math.max(1, Number.parseInt(opts.top, 10) || 10)`.
fn top_of(raw: Option<&str>) -> Value {
    let parsed = parse_int(raw.unwrap_or("10"));
    let top = if parsed.is_nan() || parsed == 0.0 { 10.0 } else { parsed.max(1.0) };
    if top.fract() == 0.0 && top.abs() < 9e15 { json!(top as i64) } else { json!(top) }
}

fn audit(inv: &Invocation, root: &str) -> Result<i32, Failure> {
    let agent = flag(inv, "agent");
    let project_root = find_project_root(root);
    let scope = resolve_scope(&project_root, None, &opt_list(inv, "in"), &opt_list(inv, "exclude"))
        .map_err(|e| Failure::Error(e.to_string()))?;

    let mut payload = Map::new();
    payload.insert("top".into(), top_of(opt_str(inv, "top")));
    let resp = call_graph_verb(&project_root, &scope, "graph.audit", payload)?;
    let result = resp.get("audit").cloned().unwrap_or(Value::Null);
    if result.is_null() {
        log(&if agent {
            "(no indexed data)".to_string()
        } else {
            format!("No indexed data for {project_root}. Run: gmax index --path {project_root}")
        });
        return Ok(1);
    }
    log(&if agent { format_agent(&result) } else { format_human(&result, AuditStyle { on: stdout_colors() }) });
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_follows_parse_int_or_ten() {
        assert_eq!(top_of(None), json!(10));
        assert_eq!(top_of(Some("0")), json!(10));
        assert_eq!(top_of(Some("x")), json!(10));
        assert_eq!(top_of(Some("-4")), json!(1));
        assert_eq!(top_of(Some("3.9")), json!(3));
    }

    #[test]
    fn bounded_list_escapes_and_caps_at_eight() {
        let items: Vec<String> = (0..10).map(|i| format!("f{i}")).collect();
        assert_eq!(bounded_agent_list(&items), ("f0,f1,f2,f3,f4,f5,f6,f7".to_string(), 2));
        assert_eq!(bounded_agent_list(&["a\tb".to_string()]).0, "a\\tb");
    }

    #[test]
    fn cycle_shows_six_then_the_rest_as_a_count() {
        let files: Vec<String> = (0..8).map(|i| format!("f{i}")).collect();
        assert_eq!(format_cycle(&files), "f0, f1, f2, f3, f4, f5, ... 2 more");
    }

    #[test]
    fn colored_dim_closes_with_39() {
        assert_eq!(AuditStyle { on: true }.dim("x"), "\x1b[2mx\x1b[39m");
    }
}
