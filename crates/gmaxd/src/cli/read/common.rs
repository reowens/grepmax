//! What the read commands share: option access, the TTY styles, scope
//! resolution (`scope-filter.ts`), the staleness hints (`stale-hint.ts`),
//! the graph verb call (`callGraphVerb`) and the not-found lines
//! (`agent-errors.ts`).

use crate::cli::footer::truthy;
use crate::cli::home::global_root;
use crate::cli::ipc;
use crate::cli::out;
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, list_projects, with_local_store};
use crate::cli::store_access::{Failure, StoreRead, with_store_read};
use crate::generation::registry::ProjectEntry;
use crate::paths;
use crate::verbs::Scope;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub fn flag(inv: &Invocation, name: &str) -> bool {
    truthy(inv.opts.get(name))
}

pub fn opt_str<'a>(inv: &'a Invocation, name: &str) -> Option<&'a str> {
    inv.opts.get(name).and_then(Value::as_str)
}

/// A repeatable option's values (`--in a --in b`), empty when absent.
pub fn opt_list(inv: &Invocation, name: &str) -> Vec<String> {
    match inv.opts.get(name) {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => vec![],
    }
}

/// The command's first argument as a string.
pub fn arg(inv: &Invocation, i: usize) -> Option<String> {
    inv.args.get(i).and_then(Value::as_str).map(String::from)
}

/// `process.stdout.isTTY && !process.env.NO_COLOR`.
pub fn stdout_colors() -> bool {
    out::is_tty(1) && std::env::var("NO_COLOR").map_or(true, |v| v.is_empty())
}

/// The ANSI styles the read commands print with when stdout is a TTY.
#[derive(Clone, Copy)]
pub struct Style {
    pub on: bool,
}

impl Style {
    pub fn stdout() -> Style {
        Style { on: stdout_colors() }
    }
    fn wrap(&self, open: &str, close: &str, s: &str) -> String {
        if self.on { format!("\x1b[{open}m{s}\x1b[{close}m") } else { s.to_string() }
    }
    pub fn bold(&self, s: &str) -> String {
        self.wrap("1", "22", s)
    }
    pub fn dim(&self, s: &str) -> String {
        self.wrap("2", "22", s)
    }
    pub fn red(&self, s: &str) -> String {
        self.wrap("31", "39", s)
    }
    pub fn green(&self, s: &str) -> String {
        self.wrap("32", "39", s)
    }
    pub fn yellow(&self, s: &str) -> String {
        self.wrap("33", "39", s)
    }
    pub fn blue(&self, s: &str) -> String {
        self.wrap("34", "39", s)
    }
    pub fn cyan(&self, s: &str) -> String {
        self.wrap("36", "39", s)
    }
}

/// `p.startsWith(root) ? p.slice(root.length + 1) : p`.
pub fn rel(p: &str, root: &str) -> String {
    match p.strip_prefix(root) {
        Some(rest) => rest.chars().skip(1).collect(),
        None => p.to_string(),
    }
}

/// `getProject(root)`.
pub fn get_project(root: &str) -> Result<Option<ProjectEntry>, Failure> {
    Ok(list_projects()?.into_iter().find(|p| p.root == root))
}

/// `isDaemonReadableProject(root)`.
pub fn daemon_readable(root: &str) -> Result<bool, Failure> {
    Ok(!crate::walk::private::blocked(root) && get_project(root)?.is_some_and(|p| p.readable()))
}

// ---------- scope-filter.ts ----------

/// `toArray`: comma-separated values within each occurrence, trimmed.
fn to_array(values: &[String]) -> Vec<String> {
    values
        .iter()
        .flat_map(|v| v.split(','))
        .map(|v| crate::rank::js_trim(v).to_string())
        .filter(|v| !v.is_empty())
        .collect()
}

fn join_subpath(project_root: &str, base: &str, sub: &str) -> Result<String, paths::PathContainmentError> {
    let absolute = crate::walk::node_path::is_absolute(sub);
    let mut candidate = if absolute { paths::resolve("/", sub) } else { paths::resolve(base, sub) };
    if !absolute
        && paths::resolve(base, "") != paths::resolve(project_root, "")
        && !Path::new(&candidate).exists()
        && Path::new(&paths::resolve(project_root, sub)).exists()
    {
        candidate = paths::resolve(project_root, sub);
    }
    let resolved = paths::contained(project_root, &candidate)?;
    Ok(crate::walk::node_path::with_sep(&resolved))
}

/// `resolveScope({projectRoot, base, in, exclude})`.
pub fn resolve_scope(
    project_root: &str,
    base: Option<&str>,
    ins: &[String],
    excludes: &[String],
) -> Result<Scope, paths::PathContainmentError> {
    let base = base.unwrap_or(project_root);
    let project_prefix = if project_root.ends_with('/') { project_root.to_string() } else { format!("{project_root}/") };
    let mut in_all = to_array(ins).iter().map(|v| join_subpath(project_root, base, v)).collect::<Result<Vec<_>, _>>()?;
    let exclude_prefixes = to_array(excludes).iter().map(|v| join_subpath(project_root, base, v)).collect::<Result<Vec<_>, _>>()?;
    if in_all.len() == 1 {
        return Ok(Scope { path_prefix: in_all.remove(0), in_prefixes: vec![], exclude_prefixes });
    }
    Ok(Scope { path_prefix: project_prefix, in_prefixes: in_all, exclude_prefixes })
}

/// The MCP server's text for a failed `fs` call on `path`.
pub fn fs_error(e: &std::io::Error, syscall: &str, path: &str) -> String {
    let code = ipc::errno_name(e);
    let what = match e.kind() {
        std::io::ErrorKind::NotFound => "no such file or directory",
        std::io::ErrorKind::PermissionDenied => "permission denied",
        _ => "operation failed",
    };
    format!("{code}: {what}, {syscall} '{path}'")
}

/// `resolveContainedFile(root, input)`: the canonical path of an existing
/// regular file inside the root, or the error it throws.
pub fn contained_file(root: &str, input: &str) -> Result<String, String> {
    let candidate = paths::contained(root, input).map_err(|e| e.to_string())?;
    let resolved_root = crate::walk::node_path::resolve(root);
    let canonical_root = crate::walk::node_path::realpath(&resolved_root).map_err(|e| fs_error(&e, "realpath", &resolved_root))?;
    let canonical = crate::walk::node_path::realpath(&candidate).map_err(|e| fs_error(&e, "realpath", &candidate))?;
    if !Path::new(&canonical).starts_with(&canonical_root) || !std::fs::metadata(&canonical).is_ok_and(|m| m.is_file()) {
        return Err(format!("Path is outside project root: {candidate}"));
    }
    if !crate::walk::private::source_readable(&candidate, &canonical) {
        return Err(crate::walk::private::READ_REFUSAL.into());
    }
    Ok(canonical)
}

/// `contained_file` where the caller only needs to know it resolved.
pub fn resolve_contained_file(root: &str, input: &str) -> Option<String> {
    contained_file(root, input).ok()
}

/// `fs.readFileSync(p, "utf-8")`.
pub fn read_utf8(p: &str) -> Option<String> {
    crate::walk::private::read_source(p).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

pub fn retain_visible_chunks(data: &mut Vec<Value>) {
    let mut visibility = crate::walk::private::ReadVisibility::default();
    data.retain(|row| row.get("metadata").and_then(|m| m.get("path")).and_then(Value::as_str)
        .is_some_and(|path| visibility.allows(path)));
}

// ---------- stale-hint.ts ----------

static CHUNKER_EMITTED: AtomicBool = AtomicBool::new(false);
static EMBEDDING_EMITTED: AtomicBool = AtomicBool::new(false);
static CROSS_DIM_EMITTED: AtomicBool = AtomicBool::new(false);

fn hints_silenced() -> bool {
    std::env::var("GMAX_NO_STALE_HINT").as_deref() == Ok("1")
}

const CHUNKER_VERSION: f64 = crate::generation::CHUNKER_VERSION as f64;

/// `CHUNKER_VERSION_HISTORY` in `src/config.ts`.
const CHUNKER_HISTORY: &[(f64, bool, &str)] = &[
    (2.0, true, "sub-chunk symbol scoping; graph overcounted callers before this."),
    (3.0, false, "type-position edges; dead/trace miss type-only callers until reindex."),
    (4.0, false, "member-call edges recorded separately (obj.method()); substrate for receiver-aware call resolution, no query effect until reindex."),
    (5.0, false, "decorated TS/TSX classes expose method chunks and symbols, including method decorators; reindex to recover missing methods."),
    (6.0, false, "chunk boundaries follow headings, blank lines and line content, so an edit re-embeds only nearby chunks; until a reindex, the first edit to each file re-embeds all of it."),
    (7.0, true, "Swift parses with tree-sitter-swift 0.7.4 and every parse in a long-lived process matches a first parse; U+FEFF and U+0085 split as the model's tokenizer splits them; Rust type references omit a chunk's own generic parameters and Scala files with XML literals parse. Every file re-embeds once during the in-place migration."),
];

/// `maybeWarnStaleChunker(projectRoot, {agent})`.
pub fn warn_stale_chunker(project_root: &str, agent: bool) -> Result<(), Failure> {
    if CHUNKER_EMITTED.load(Ordering::SeqCst) || project_root.is_empty() || hints_silenced() {
        return Ok(());
    }
    let Some(project) = get_project(project_root)? else { return Ok(()) };
    if project.status.as_deref().is_some_and(|s| s != "indexed") || project.chunker_version.is_some() {
        return Ok(());
    }
    // describeChunkerGap(undefined): an unstamped index counts as version 1.
    let from = 1.0;
    if from >= CHUNKER_VERSION {
        return Ok(());
    }
    let missed: Vec<&(f64, bool, &str)> = CHUNKER_HISTORY.iter().filter(|h| h.0 > from && h.0 <= CHUNKER_VERSION).collect();
    let breaking = missed.iter().any(|h| h.1);
    let notes: Vec<&str> = missed.iter().map(|h| h.2).collect();
    CHUNKER_EMITTED.store(true, Ordering::SeqCst);
    let name = if project.name.is_empty() { project_root.to_string() } else { project.name.clone() };
    let (n, to) = (out::js_number(from), out::js_number(CHUNKER_VERSION));
    let severity = if breaking { "breaking" } else { "additive" };
    if agent {
        out::stderr(&format!(
            "stale_chunker\tproject={name}\tindexed_v={n}\tcurrent_v={to}\tseverity={severity}\tnote={}\tfix=gmax index --reset\n",
            notes.join("; ")
        ));
    } else {
        let label = if breaking { "WARN" } else { "hint" };
        out::stderr(&format!(
            "{label}  gmax: '{name}' indexed by chunker v{n} (now v{to}) — {} Run 'gmax index --reset' to refresh. (silence: GMAX_NO_STALE_HINT=1)\n",
            notes.join(" ")
        ));
    }
    Ok(())
}

/// `maybeWarnStaleEmbedding(projectRoot, {agent})`.
pub fn warn_stale_embedding(project_root: &str, agent: bool) -> Result<(), Failure> {
    if EMBEDDING_EMITTED.load(Ordering::SeqCst) || project_root.is_empty() || hints_silenced() {
        return Ok(());
    }
    let Some(project) = get_project(project_root)? else { return Ok(()) };
    if project.status.as_deref().is_some_and(|s| s != "indexed") {
        return Ok(());
    }
    let config = crate::generation::config::read_global_config(&global_root());
    let status = crate::generation::project_embedding_status(Some(&project), &config)?;
    let Some(built) = status.built.filter(|_| matches!(status.state, crate::generation::State::Stale)) else {
        return Ok(());
    };
    EMBEDDING_EMITTED.store(true, Ordering::SeqCst);
    let name = if project.name.is_empty() { project_root.to_string() } else { project.name.clone() };
    let cfg = &status.configured;
    let dim = |g: &crate::generation::Generation| out::js_number(g.identity.vector_dim);
    if agent {
        out::stderr(&format!(
            "stale_embedding\tproject={name}\tindexed_model={}\tcurrent_model={}\tindexed_dim={}\tcurrent_dim={}\tindexed_fingerprint={}\tcurrent_fingerprint={}\tseverity=breaking\tfix=gmax repair --rebuild\n",
            built.identity.tier,
            cfg.identity.tier,
            dim(&built),
            dim(cfg),
            built.fingerprint,
            cfg.fingerprint
        ));
    } else {
        out::stderr(&format!(
            "WARN  gmax: '{name}' uses a stale embedding generation ({} {}d → {} {}d). Run 'gmax repair --rebuild' to rebuild the whole corpus. (silence: GMAX_NO_STALE_HINT=1)\n",
            built.identity.tier,
            dim(&built),
            cfg.identity.tier,
            dim(cfg)
        ));
    }
    Ok(())
}

/// `maybeWarnCrossProjectDim(roots, {agent})`.
pub fn warn_cross_project_dim(roots: &[(String, String)], agent: bool) -> Result<(), Failure> {
    if CROSS_DIM_EMITTED.load(Ordering::SeqCst) || hints_silenced() || roots.is_empty() {
        return Ok(());
    }
    let config = crate::generation::config::read_global_config(&global_root());
    let tier_dim = |t: &str| crate::generation::MODEL_TIERS.iter().find(|m| m.id == t).map(|m| m.vector_dim as f64);
    let current = config
        .get("vectorDim")
        .and_then(Value::as_f64)
        .or_else(|| tier_dim(config.get("modelTier").and_then(Value::as_str).unwrap_or(crate::generation::DEFAULT_MODEL_TIER)))
        .unwrap_or(384.0);
    let projects = list_projects()?;
    let mut dims = vec![current];
    let mut mismatched: Vec<(String, f64)> = vec![];
    for (root, name) in roots {
        let Some(p) = projects.iter().find(|p| &p.root == root) else { continue };
        let dim = p.vector_dim;
        if !dims.contains(&dim) {
            dims.push(dim);
        }
        if dim != current {
            mismatched.push((if p.name.is_empty() { name.clone() } else { p.name.clone() }, dim));
        }
    }
    if dims.len() <= 1 {
        return Ok(());
    }
    CROSS_DIM_EMITTED.store(true, Ordering::SeqCst);
    let n = out::js_number;
    if agent {
        let list: Vec<String> = mismatched.iter().map(|(name, d)| format!("{name}:{}", n(*d))).collect();
        out::stderr(&format!(
            "stale_embedding_crossdim\tquery_dim={}\tmismatched={}\tfix=re-embed or --exclude-projects\n",
            n(current),
            list.join(",")
        ));
    } else {
        let list: Vec<String> = mismatched.iter().map(|(name, d)| format!("{name} ({}d)", n(*d))).collect();
        out::stderr(&format!(
            "WARN  gmax: cross-project search mixes embedding dims (query {}d) — {} return invalid scores. Re-embed them or drop with --exclude-projects. (silence: GMAX_NO_STALE_HINT=1)\n",
            n(current),
            list.join(", ")
        ));
    }
    Ok(())
}

// ---------- callGraphVerb ----------

/// `encodeScope(projectRoot, scope)` with `inPrefixesOf`.
pub fn encode_scope(project_root: &str, scope: &Scope) -> Map<String, Value> {
    let with_slash = if project_root.ends_with('/') { project_root.to_string() } else { format!("{project_root}/") };
    let ins = if !scope.in_prefixes.is_empty() {
        scope.in_prefixes.clone()
    } else if scope.path_prefix == with_slash {
        vec![]
    } else {
        vec![scope.path_prefix.clone()]
    };
    let mut m = Map::new();
    m.insert("projectRoot".into(), json!(project_root));
    m.insert("inPrefixes".into(), json!(ins));
    m.insert("excludePrefixes".into(), json!(scope.exclude_prefixes));
    m
}

/// `GRAPH_VERB_TIMEOUT_MS`.
pub const GRAPH_VERB_TIMEOUT_MS: u64 = 60_000;

/// Run a read verb against a locally opened store: the same handler the
/// daemon runs, as Node's `inProcess` runs the same `runGraph*`. Node skips
/// the registry check there, so an unreadable root is answered with a
/// private registry that names it.
pub fn verb_in_process(project_root: &str, verb: &str, payload: &Map<String, Value>) -> Result<Value, Failure> {
    store_verb(&ensure_project_paths(project_root).lancedb_dir, verb, payload)
}

/// A read verb over the store at `lancedb_dir`, opened for this call; an
/// answer that is not `ok` is its error.
pub fn store_verb(lancedb_dir: &str, verb: &str, payload: &Map<String, Value>) -> Result<Value, Failure> {
    let resp = with_local_store(lancedb_dir, async |store| {
        let ctx = crate::verbs::Ctx { store: Ok(store), home: None };
        Ok(crate::verbs::dispatch(&ctx, verb, payload).await.unwrap_or(Value::Null))
    })?;
    if resp.get("ok") == Some(&Value::Bool(true)) {
        Ok(resp)
    } else {
        Err(Failure::Error(resp.get("error").and_then(Value::as_str).unwrap_or("Unknown error").to_string()))
    }
}

/// `callGraphVerb(verb, {projectRoot, scope, payload, render, inProcess})`.
pub fn call_graph_verb(project_root: &str, scope: &Scope, verb: &str, payload: Map<String, Value>) -> Result<Value, Failure> {
    let mut wire = encode_scope(project_root, scope);
    wire.extend(payload);
    let skip = !daemon_readable(project_root)?;
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!(verb));
    cmd.extend(wire.clone());
    let cmd = Value::Object(cmd);
    with_store_read(
        verb,
        StoreRead {
            daemon: &mut || ipc::send(&cmd, Some(GRAPH_VERB_TIMEOUT_MS)),
            in_process: &mut || verb_in_process(project_root, verb, &wire),
            render: &mut Ok,
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: skip,
        },
    )
}

/// The end of a read command's catch: a refusal is its own line and exit 2,
/// anything else `<prefix> <message>` and exit 1.
pub fn report_failure(prefix: &str, f: &Failure) -> i32 {
    if crate::cli::store_access::report_refusal(f) {
        return 2;
    }
    out::error(&format!("{prefix} {}", f.message()));
    1
}

// ---------- agent-errors.ts ----------

/// `symbolNotFoundLines(symbol, {agent, dim, bold})`.
pub fn symbol_not_found_lines(symbol: &str, agent: bool, s: Style) -> Vec<String> {
    if agent {
        return vec![
            format!("Symbol not found: {symbol}"),
            format!("next: gmax status (indexed projects) · gmax search {symbol} (fuzzy match)"),
        ];
    }
    vec![
        format!("Symbol not found: {}", s.bold(symbol)),
        String::new(),
        s.dim("Possible reasons:"),
        s.dim("  • The symbol doesn't exist in any indexed project"),
        s.dim("  • The containing file hasn't been indexed yet"),
        s.dim("  • The name is spelled differently in the source"),
        String::new(),
        s.dim("Try:"),
        s.dim("  gmax status          — see which projects are indexed"),
        s.dim("  gmax search <name>   — fuzzy search for similar symbols"),
    ]
}

/// `fileNotFoundLines(file, {agent, dim, bold})`.
pub fn file_not_found_lines(file: &str, agent: bool, s: Style) -> Vec<String> {
    if agent {
        return vec![
            format!("File not found in index: {file}"),
            "next: use a path relative to the project root · gmax status · gmax add <project> (if untracked)".into(),
        ];
    }
    vec![
        format!("File not found in index: {}", s.bold(file)),
        String::new(),
        s.dim("Try:"),
        s.dim("  ensure the path is relative to the project root"),
        s.dim("  gmax status          — see which projects are indexed"),
        s.dim("  gmax add <project>   — index a project that isn't tracked yet"),
    ]
}

// ---------- small JS helpers ----------

/// `Number(v)` for a JSON value read from a row or a response.
pub fn num(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Null) => 0.0,
        Some(Value::String(s)) => crate::daemon::commands::llm::js::string_to_number(s),
        _ => f64::NAN,
    }
}

/// `String(v)` for a JSON value.
pub fn s(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(v) => crate::cli::store_access::js_string(v),
    }
}

/// `Number.parseInt(s, 10)`, `NaN` when it has no leading digits.
pub fn parse_int(s: &str) -> f64 {
    crate::verbs::parse_int(s).unwrap_or(f64::NAN)
}

/// `str.padEnd(n)`.
pub fn pad_end(s: &str, n: usize) -> String {
    crate::cli::project::pad_end(s, n)
}

/// `languageOf(filePath)` from `language.ts`.
pub fn language_of(file: &str) -> String {
    let ext = crate::walk::node_path::extname(file).to_lowercase();
    let known = match ext.as_str() {
        ".ts" | ".tsx" => "ts",
        ".js" | ".jsx" | ".mjs" | ".cjs" => "js",
        ".py" => "py",
        ".swift" => "swift",
        ".kt" | ".kts" => "kotlin",
        ".go" => "go",
        ".rs" => "rust",
        ".rb" => "ruby",
        ".java" => "java",
        ".c" | ".h" => "c",
        ".cpp" | ".cc" | ".hpp" => "cpp",
        ".cs" => "csharp",
        ".php" => "php",
        ".lua" => "lua",
        ".sh" | ".bash" | ".zsh" => "bash",
        ".sql" => "sql",
        ".md" | ".mdx" => "md",
        ".json" => "json",
        ".yaml" | ".yml" => "yaml",
        ".toml" => "toml",
        _ => "",
    };
    if !known.is_empty() {
        return known.into();
    }
    let fallback = ext.strip_prefix('.').unwrap_or(&ext);
    if fallback.is_empty() { "unknown".into() } else { fallback.into() }
}

/// `graphWorkNote(work)` from `work-budget.ts`.
pub fn graph_work_note(work: Option<&Value>) -> String {
    let Some(w) = work.filter(|w| truthy(Some(w))) else {
        return "Traversal work coverage unknown (legacy producer).".into();
    };
    let reasons: Vec<String> = w.get("reasons").and_then(Value::as_array).map(|a| a.iter().map(|r| s(Some(r))).collect()).unwrap_or_default();
    let c = |k: &str| s(w.get("counts").and_then(|c| c.get(k)));
    format!(
        "Traversal {}: {}{}; {} visited, {} edges examined, {} rows fetched, {} queries.",
        s(w.get("status")),
        s(w.get("outcome")),
        if reasons.is_empty() { String::new() } else { format!(" ({})", reasons.join(", ")) },
        c("visitedNodes"),
        c("examinedEdges"),
        c("fetchedRows"),
        c("queries")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_strips_the_root_and_its_separator() {
        assert_eq!(rel("/a/b/c.ts", "/a/b"), "c.ts");
        assert_eq!(rel("/x/c.ts", "/a/b"), "/x/c.ts");
    }

    #[test]
    fn languages_follow_the_extension_table() {
        assert_eq!(language_of("/a/b.TSX"), "ts");
        assert_eq!(language_of("/a/b.zig"), "zig");
        assert_eq!(language_of("/a/Makefile"), "unknown");
    }

    #[test]
    fn work_note_reads_a_summary() {
        let w = json!({"status": "complete", "outcome": "finished", "reasons": [], "counts": {"visitedNodes": 3, "examinedEdges": 4, "fetchedRows": 5, "queries": 2}});
        assert_eq!(graph_work_note(Some(&w)), "Traversal complete: finished; 3 visited, 4 edges examined, 5 rows fetched, 2 queries.");
        assert_eq!(graph_work_note(None), "Traversal work coverage unknown (legacy producer).");
    }
}

/// JavaScript's `\s` and `String.prototype.trim` set: Rust's `White_Space`
/// plus U+FEFF, minus U+0085.
pub fn js_space(c: char) -> bool {
    c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}')
}

/// `s.trim()`.
pub fn trim(s: &str) -> &str {
    s.trim_matches(js_space)
}

/// `s.replace(/\s+/g, " ")`.
pub fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_space = false;
    for c in s.chars() {
        if js_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// `n + 1` printed as JavaScript prints it, for a 0-based line.
pub fn line1(v: Option<&Value>) -> String {
    out::js_number(num(v) + 1.0)
}

// ---------- readRows, withFooterTimeout ----------

/// `readRows({name, projectRoot, scope, select, matches, limit})` from
/// `rows-handler.ts`: `rows.locate` on the daemon, the same verb in-process
/// when none is listening. One row list per match.
pub fn read_rows(name: &str, project_root: &str, scope: &Scope, select: &[&str], matches: Value, limit: Option<u64>) -> Result<Vec<Vec<Value>>, Failure> {
    if matches.as_array().is_some_and(|m| m.is_empty()) {
        return Ok(vec![]);
    }
    let mut payload = Map::new();
    payload.insert("projectRoot".into(), json!(project_root));
    payload.insert(
        "scope".into(),
        json!({"pathPrefix": scope.path_prefix, "inPrefixes": scope.in_prefixes, "excludePrefixes": scope.exclude_prefixes}),
    );
    payload.insert("select".into(), json!(select));
    payload.insert("matches".into(), matches);
    if let Some(limit) = limit {
        payload.insert("limit".into(), json!(limit));
    }
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("rows.locate"));
    cmd.extend(payload.clone());
    let cmd = Value::Object(cmd);
    let rows_of = |resp: Value| -> Vec<Vec<Value>> {
        resp.get("rows")
            .and_then(Value::as_array)
            .map(|groups| groups.iter().map(|g| g.as_array().cloned().unwrap_or_default()).collect())
            .unwrap_or_default()
    };
    with_store_read(
        name,
        StoreRead {
            daemon: &mut || ipc::send(&cmd, Some(60_000)),
            in_process: &mut || verb_in_process(project_root, "rows.locate", &payload).map(rows_of),
            render: &mut |resp| Ok(rows_of(resp)),
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: false,
        },
    )
}

/// `readRows({..., scoped: false})`: the same `rows.locate` with the path
/// scope left off, for a file named outright. In-process, Node calls
/// `runLocate` without the handler's containment check, so a path outside
/// the root matches nothing there rather than failing.
pub fn read_rows_unscoped(name: &str, project_root: &str, scope: &Scope, select: &[&str], matches: Value, limit: Option<u64>) -> Result<Vec<Vec<Value>>, Failure> {
    if matches.as_array().is_some_and(|m| m.is_empty()) {
        return Ok(vec![]);
    }
    let mut payload = Map::new();
    payload.insert("projectRoot".into(), json!(project_root));
    payload.insert(
        "scope".into(),
        json!({"pathPrefix": scope.path_prefix, "inPrefixes": scope.in_prefixes, "excludePrefixes": scope.exclude_prefixes}),
    );
    payload.insert("select".into(), json!(select));
    payload.insert("matches".into(), matches);
    if let Some(limit) = limit {
        payload.insert("limit".into(), json!(limit));
    }
    payload.insert("scoped".into(), json!(false));
    let all: Vec<Value> = payload["matches"].as_array().cloned().unwrap_or_default();
    let inside = |m: &Value| m.get("kind") != Some(&json!("path")) || paths::contained(project_root, m.get("path").and_then(Value::as_str).unwrap_or("")).is_ok();
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("rows.locate"));
    cmd.extend(payload.clone());
    let cmd = Value::Object(cmd);
    let rows_of = |resp: Value| -> Vec<Vec<Value>> {
        resp.get("rows")
            .and_then(Value::as_array)
            .map(|groups| groups.iter().map(|g| g.as_array().cloned().unwrap_or_default()).collect())
            .unwrap_or_default()
    };
    with_store_read(
        name,
        StoreRead {
            daemon: &mut || ipc::send(&cmd, Some(60_000)),
            in_process: &mut || {
                let kept: Vec<Value> = all.iter().filter(|m| inside(m)).cloned().collect();
                let mut found = if kept.is_empty() {
                    vec![]
                } else {
                    let mut local = payload.clone();
                    local.insert("matches".into(), Value::Array(kept));
                    verb_in_process(project_root, "rows.locate", &local).map(rows_of)?
                }
                .into_iter();
                Ok(all.iter().map(|m| if inside(m) { found.next().unwrap_or_default() } else { vec![] }).collect())
            },
            render: &mut |resp| Ok(rows_of(resp)),
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: false,
        },
    )
}

/// `FOOTER_TIMEOUT_MS` in `tests-footer.ts`.
pub const FOOTER_TIMEOUT_MS: u64 = 1500;

/// `withFooterTimeout(p)`: `None` when the lookup has not finished in
/// `FOOTER_TIMEOUT_MS`; a lookup that fails first is that failure.
pub fn with_footer_timeout<T: Send + 'static>(f: impl FnOnce() -> Result<T, Failure> + Send + 'static) -> Result<Option<T>, Failure> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(std::time::Duration::from_millis(FOOTER_TIMEOUT_MS)) {
        Ok(r) => r.map(Some),
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn subpath_on_windows() {
        crate::paths::as_windows(|| {
            assert_eq!(join_subpath(r"C:\p", r"C:\p", "src").unwrap(), r"C:\p\src\");
            assert_eq!(join_subpath(r"C:\p", r"C:\p", r"C:\p\lib").unwrap(), r"C:\p\lib\");
            assert!(join_subpath(r"C:\p", r"C:\p", r"D:\x").is_err());
        });
    }
}
