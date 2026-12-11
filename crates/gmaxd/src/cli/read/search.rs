//! `gmax search` (`src/commands/search.ts`), the root's default command.
//! Rust answers through the daemon, and with no daemon (or `GMAX_NO_DAEMON`)
//! searches in this process (`cli::embed_local`). Node's CLI runs with the
//! original arguments, decided before anything is printed, for `--sync`,
//! `--dry-run`, a per-project `gmax serve`, the colored TTY view, a
//! skeleton the daemon did not send, a `--name` pattern Rust cannot compile,
//! and, with no daemon: a model tier, mode or setup `embed_local` cannot
//! embed for, a `-m` below 1, `--skeleton` without `--agent`, a project with
//! no rows (first-run indexing), and autostart left on (`launchWatcher`
//! would start a daemon).

use crate::cli::hand_off;
use super::common::{flag, get_project, opt_list, opt_str, parse_int, resolve_scope, warn_cross_project_dim, warn_stale_chunker, warn_stale_embedding};
use super::search_libs::{format_search_warnings, parse_cli_per_file};
use super::search_render::{Render, render};
use crate::cli::home::{cwd, global_root};
use crate::cli::ipc;
use crate::cli::out;
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_git_root, find_project_root, list_projects, resolve_root_or_exit};
use crate::cli::store_access::{DaemonError, Failure, classify, daemon_bypassed, default_daemon_error};
use crate::walk::node_path;
use serde_json::{Map, Value, json};
use std::time::Instant;

/// `resolveCrossProjectScope({allProjects, projects, excludeProjects})`.
pub struct CrossProject {
    pub active: bool,
    /// `(root, name)` of each included project.
    pub roots: Vec<(String, String)>,
    pub warnings: Vec<String>,
}

fn split_names(csv: Option<&str>) -> Vec<String> {
    csv.unwrap_or("").split(',').map(|s| super::common::trim(s).to_string()).filter(|s| !s.is_empty()).collect()
}

fn resolve_cross_project(inv: &Invocation) -> Result<CrossProject, Failure> {
    let projects = opt_str(inv, "projects").filter(|p| !p.is_empty());
    if !(flag(inv, "allProjects") || projects.is_some()) {
        return Ok(CrossProject { active: false, roots: vec![], warnings: vec![] });
    }
    let all: Vec<_> = list_projects()?.into_iter().filter(|p| p.status.as_deref() != Some("error")).collect();
    let by_name = |n: &str| all.iter().rev().find(|p| p.name == n);
    let mut warnings = vec![];
    let resolve = |csv: Option<&str>| {
        let (mut found, mut missing) = (vec![], vec![]);
        for n in split_names(csv) {
            match by_name(&n) {
                Some(p) => found.push(p),
                None => missing.push(n),
            }
        }
        (found, missing)
    };
    let (excluded, ex_missing) = resolve(opt_str(inv, "excludeProjects"));
    if !ex_missing.is_empty() {
        warnings.push(format!("Unknown --exclude-projects: {}", ex_missing.join(", ")));
    }
    let excluded_root = |root: &str| excluded.iter().any(|p| p.root == root);
    let included: Vec<_> = if projects.is_some() {
        let (found, missing) = resolve(projects);
        if !missing.is_empty() {
            let names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
            warnings.push(format!("Unknown --projects: {}. Available: {}", missing.join(", "), names.join(", ")));
        }
        found.into_iter().filter(|p| !excluded_root(&p.root)).collect()
    } else {
        all.iter().filter(|p| !excluded_root(&p.root)).collect()
    };
    Ok(CrossProject { active: true, roots: included.iter().map(|p| (p.root.clone(), p.name.clone())).collect(), warnings })
}

/// `getServerForProject(root)` through `listServers()`: a live per-project
/// server for the root, or a dead entry Node would prune (a write), both of
/// which Node's CLI handles.
fn server_registry_needs_node(project_root: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(global_root().join("servers.json")) else { return false };
    let Ok(Value::Array(servers)) = serde_json::from_str::<Value>(&text) else { return false };
    servers.iter().any(|s| {
        let pid = s.get("pid").and_then(Value::as_i64).unwrap_or(0);
        // SAFETY: signal 0 only checks that the process exists.
        let alive = pid > 0 && unsafe { libc::kill(pid as i32, 0) } == 0;
        !alive || s.get("projectRoot").and_then(Value::as_str) == Some(project_root)
    })
}

/// `logQuery(entry)`: best effort, only with `queryLog` on.
fn log_query(query: &str, project: &str, results: usize, started: Instant, error: Option<&str>) {
    let config = crate::generation::config::read_global_config(&global_root());
    if !crate::cli::footer::truthy(config.get("queryLog")) {
        return;
    }
    let dir = global_root().join("logs");
    let file = dir.join("queries.jsonl");
    let _ = std::fs::create_dir_all(&dir);
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
        let _ = std::fs::rename(&file, dir.join("queries.jsonl.prev"));
    }
    let mut entry = Map::new();
    entry.insert("ts".into(), json!(crate::generation::registry::iso_now()));
    entry.insert("source".into(), json!("cli"));
    entry.insert("tool".into(), json!("search"));
    entry.insert("query".into(), json!(query));
    entry.insert("project".into(), json!(project));
    entry.insert("results".into(), json!(results));
    entry.insert("ms".into(), json!(started.elapsed().as_millis() as u64));
    if let Some(e) = error {
        entry.insert("error".into(), json!(e));
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&file) {
        let _ = writeln!(f, "{}", out::json_stringify(&Value::Object(entry)));
    }
}

/// `--seed-file`/`--seed-symbol`: comma-split, trimmed, `None` when empty.
fn split_seeds(values: Vec<String>) -> Option<Vec<String>> {
    let items: Vec<String> = values.iter().flat_map(|v| v.split(',')).map(|s| super::common::trim(s).to_string()).filter(|s| !s.is_empty()).collect();
    if items.is_empty() { None } else { Some(items) }
}

/// Whether the human view would go through `formatResults`, the colored TTY
/// formatter (cli-highlight), which only Node's CLI draws.
fn needs_tty_formatter(inv: &Invocation, cross: bool) -> bool {
    if flag(inv, "agent") || flag(inv, "compact") || flag(inv, "plain") || !out::is_tty(1) {
        return false;
    }
    cross || !(flag(inv, "skeleton") || flag(inv, "contextForLlm"))
}

/// Whether a `--name` pattern means the same to fancy-regex as to
/// JavaScript's `RegExp(name, "i")`: ASCII only, no inline groups or flags
/// beyond `(?:`, lookaround and named groups, no possessive quantifiers, no
/// POSIX classes, and only escapes both read alike. Anything else goes to
/// Node, which may also reject it and skip the filter.
fn js_compatible_pattern(p: &str) -> bool {
    if !p.is_ascii() || p.contains("[:") || ["++", "*+", "?+", "}+"].iter().any(|q| p.contains(q)) {
        return false;
    }
    let b = p.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' => {
                let Some(&c) = b.get(i + 1) else { return false };
                if c.is_ascii_alphabetic() && !b"dDwWsSbBnrtfv".contains(&c) {
                    return false;
                }
                i += 2;
                continue;
            }
            b'(' if b.get(i + 1) == Some(&b'?') => {
                let rest = &p[i + 2..];
                let named = rest.starts_with('<') && !rest.starts_with("<=") && !rest.starts_with("<!");
                if !(rest.starts_with(':') || rest.starts_with('=') || rest.starts_with('!') || rest.starts_with("<=") || rest.starts_with("<!") || named) {
                    return false;
                }
            }
            _ => {}
        }
        i += 1;
    }
    true
}

/// The search's lines held back until the hand-off is decided, then printed
/// in Node's order with the staleness hints.
struct Preamble {
    held: Vec<String>,
    stale_root: Option<String>,
    cross_roots: Vec<(String, String)>,
    agent: bool,
}

impl Preamble {
    fn emit(&mut self) -> Result<(), Failure> {
        for line in self.held.drain(..) {
            out::warn(&line);
        }
        if let Some(root) = self.stale_root.take() {
            warn_stale_chunker(&root, self.agent)?;
            warn_stale_embedding(&root, self.agent)?;
            warn_cross_project_dim(&self.cross_roots, self.agent)?;
        }
        Ok(())
    }
}

pub fn run(inv: &Invocation) -> i32 {
    let started = Instant::now();
    let pattern = super::common::arg(inv, 0).unwrap_or_default();
    let exec_path = super::common::arg(inv, 1);
    let agent = flag(inv, "agent");
    let per_file = match parse_cli_per_file(opt_str(inv, "perFile")) {
        Ok(v) => v,
        Err(msg) => {
            out::error(msg);
            return 1;
        }
    };
    if flag(inv, "sync") || flag(inv, "dryRun") {
        return hand_off();
    }
    let min_score = {
        let v = crate::cli::read::search_render::parse_float(opt_str(inv, "minScore").unwrap_or("0"));
        if v.is_finite() { v } else { 0.0 }
    };
    let cross = match resolve_cross_project(inv) {
        Ok(c) => c,
        Err(f) => return super::common::report_failure("Search failed:", &f),
    };
    let ins = opt_list(inv, "in");
    let excludes = opt_list(inv, "exclude");
    let mut pre = Preamble { held: vec![], stale_root: None, cross_roots: vec![], agent };
    if cross.active {
        let conflict = if flag(inv, "skeleton") {
            Some("--skeleton")
        } else if flag(inv, "contextForLlm") {
            Some("--context-for-llm")
        } else if flag(inv, "symbol") {
            Some("--symbol")
        } else {
            None
        };
        if let Some(c) = conflict {
            out::error(&format!("{c} is single-project; drop --all-projects/--projects or {c}."));
            return 1;
        }
        if opt_str(inv, "root").is_some_and(|r| !r.is_empty()) || exec_path.as_deref().is_some_and(|p| !p.is_empty()) || !ins.is_empty() || !excludes.is_empty() {
            out::error("--root, [path], --in, and --exclude are single-project; drop --all-projects/--projects or remove the project/path scope.");
            return 1;
        }
        pre.held.extend(cross.warnings.iter().map(|w| format!("Warning: {w}")));
        if cross.roots.is_empty() {
            for line in pre.held.drain(..) {
                out::warn(&line);
            }
            out::error("No matching indexed projects. Run `gmax status` to list them.");
            return 1;
        }
    }

    let option_root = opt_str(inv, "root").filter(|r| !r.is_empty());
    let resolved_option_root = match option_root.filter(|_| !cross.active) {
        Some(r) => match resolve_root_or_exit(Some(r)) {
            Some(resolved) => Some(find_project_root(&resolved)),
            None => return 1,
        },
        None => None,
    };
    let here = cwd();
    let cwd_project_root = find_project_root(&here);
    let server_root = resolved_option_root.clone().unwrap_or_else(|| cwd_project_root.clone());
    let cwd_git_root = if cross.active { None } else { find_git_root(&here) };
    let nested = cwd_git_root.filter(|g| option_root.is_none() && *g != cwd_project_root && node_path::is_path_within(&cwd_project_root, g));
    let exec_path = exec_path.filter(|p| !p.is_empty());
    if exec_path.is_some() && !ins.is_empty() {
        pre.held.push("Warning: --in overrides positional [path]; using --in.".into());
    }
    let scope_ins: Vec<String> = if !ins.is_empty() {
        ins.clone()
    } else if let Some(p) = &exec_path {
        vec![p.clone()]
    } else if let Some(n) = &nested {
        vec![n.clone()]
    } else {
        vec![]
    };
    let scope = match resolve_scope(&server_root, nested.as_deref(), &scope_ins, &excludes) {
        Ok(s) => s,
        Err(e) => {
            for line in pre.held.drain(..) {
                out::warn(&line);
            }
            out::error(&format!("Search failed: {e}"));
            return 1;
        }
    };
    if let Some(n) = nested.as_ref().filter(|_| ins.is_empty() && exec_path.is_none()) {
        let name = node_path::basename(&cwd_project_root).to_string();
        pre.held.push(format!(
            "Scoped to {}/ within {name}; pass --root {name} to search the whole project.",
            node_path::relative(&cwd_project_root, n)
        ));
    }
    if !cross.active && server_registry_needs_node(&server_root) {
        return hand_off();
    }

    let check_root = resolved_option_root.unwrap_or_else(|| cwd_project_root.clone());
    let project_root = if cross.active { cwd_project_root.clone() } else { check_root.clone() };
    let log_project = cwd_project_root.clone();
    ensure_project_paths(&project_root);
    let project = match get_project(&check_root) {
        Ok(p) => p,
        Err(f) => return fail(&mut pre, &f, &pattern, &log_project, started),
    };
    let Some(project) = project else {
        if let Err(f) = pre.emit() {
            return fail(&mut pre, &f, &pattern, &log_project, started);
        }
        out::error(&format!("This project hasn't been added to gmax yet.\n\nRun: gmax add {check_root}\n"));
        log_query(&pattern, &log_project, 0, started, None);
        return 1;
    };
    if project.status.as_deref() == Some("pending") {
        pre.held.push("This project is still being indexed. Results may be incomplete.\n".into());
    }
    pre.stale_root = Some(check_root.clone());
    if cross.active {
        pre.cross_roots = cross.roots.clone();
    }
    if needs_tty_formatter(inv, cross.active) {
        return hand_off();
    }
    let name_regex = match opt_str(inv, "name").filter(|n| !n.is_empty()) {
        None => None,
        Some(n) if !js_compatible_pattern(n) => return hand_off(),
        Some(n) => match fancy_regex::Regex::new(&format!("(?i){n}")) {
            Ok(r) => Some(r),
            Err(_) => return hand_off(),
        },
    };

    // assertEmbeddingSearchCompatible over the searched projects.
    let selected: Vec<String> = if cross.active { cross.roots.iter().map(|r| r.0.clone()).collect() } else { vec![project_root.clone()] };
    let config = crate::generation::config::read_global_config(&global_root());
    let mut stale_names = vec![];
    match list_projects() {
        Ok(all) => {
            for p in all.iter().filter(|p| selected.contains(&p.root)) {
                match crate::generation::project_embedding_status(Some(p), &config) {
                    Ok(st) if matches!(st.state, crate::generation::State::Stale) => stale_names.push(p.name.clone()),
                    Ok(_) => {}
                    Err(e) => return fail(&mut pre, &Failure::from(e), &pattern, &log_project, started),
                }
            }
        }
        Err(e) => return fail(&mut pre, &Failure::from(e), &pattern, &log_project, started),
    }
    if !stale_names.is_empty() {
        let msg = format!("embedding generation mismatch for {}; run gmax repair --rebuild to rebuild the whole corpus", stale_names.join(", "));
        return fail(&mut pre, &Failure::Error(msg), &pattern, &log_project, started);
    }

    let mut filters = Map::new();
    for (opt, key) in [("file", "file"), ("lang", "language"), ("role", "role")] {
        if let Some(v) = opt_str(inv, opt).filter(|v| !v.is_empty()) {
            filters.insert(key.into(), json!(v));
        }
    }
    if cross.active {
        filters.insert("projectRoots".into(), json!(selected));
    } else {
        if !scope.in_prefixes.is_empty() {
            filters.insert("inPrefixes".into(), json!(scope.in_prefixes));
        }
        if !scope.exclude_prefixes.is_empty() {
            filters.insert("excludePrefixes".into(), json!(scope.exclude_prefixes));
        }
    }
    let seed_files = split_seeds(opt_list(inv, "seedFile"));
    let seed_symbols = split_seeds(opt_list(inv, "seedSymbol"));
    let limit = parse_int(opt_str(inv, "m").unwrap_or("5"));
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!(if cross.active { "search-v2" } else { "search" }));
    cmd.insert("projectRoot".into(), json!(check_root));
    cmd.insert("query".into(), json!(pattern));
    cmd.insert("limit".into(), if limit.is_nan() { Value::Null } else { json!(limit as i64) });
    if let Some(n) = per_file {
        cmd.insert("maxPerFile".into(), json!(n));
    }
    if !filters.is_empty() {
        cmd.insert("filters".into(), Value::Object(filters));
    }
    if !cross.active {
        cmd.insert("pathPrefix".into(), json!(scope.path_prefix));
    }
    cmd.insert("rerank".into(), json!(std::env::var("GMAX_RERANK").as_deref() == Ok("1")));
    cmd.insert("explain".into(), json!(flag(inv, "explain")));
    if seed_files.is_some() || seed_symbols.is_some() {
        let mut seeds = Map::new();
        if let Some(f) = seed_files {
            seeds.insert("files".into(), json!(f));
        }
        if let Some(s) = seed_symbols {
            seeds.insert("symbols".into(), json!(s));
        }
        cmd.insert("seeds".into(), Value::Object(seeds));
    }
    cmd.insert("history".into(), json!(flag(inv, "history")));
    cmd.insert("includeSkeletons".into(), json!(flag(inv, "skeleton")));
    cmd.insert("includeGraph".into(), json!(flag(inv, "symbol")));

    let daemon = if daemon_bypassed() { None } else { Some(send_search(&Value::Object(cmd.clone()), per_file.is_some())) };
    let resp = match daemon {
        Some(resp) if resp.get("ok") == Some(&Value::Bool(true)) => resp,
        Some(resp) if classify(resp.get("error")) == DaemonError::Sandboxed => {
            return fail(&mut pre, &Failure::socket(), &pattern, &log_project, started);
        }
        Some(resp) if classify(resp.get("error")) != DaemonError::NoDaemon => {
            return fail(&mut pre, &Failure::Error(default_daemon_error("search", &resp)), &pattern, &log_project, started);
        }
        _ => {
            let local = Local { inv, cmd: &cmd, project_root: &project_root, check_root: &check_root, cross: cross.active, pending: project.status.as_deref() == Some("pending") };
            match in_process(&local, &mut pre) {
                Step::HandOff => return hand_off(),
                Step::Failed(f) => return fail(&mut pre, &f, &pattern, &log_project, started),
                Step::Answer(resp) => resp,
            }
        }
    };

    let r = Render::new(inv, &resp, min_score, name_regex.as_ref(), &pattern, &check_root, &project_root, cross.active.then_some(&cross.roots));
    if r.skeleton_needs_node() {
        return hand_off();
    }
    if let Err(f) = pre.emit() {
        return fail(&mut pre, &f, &pattern, &log_project, started);
    }
    for w in format_search_warnings(resp.get("warnings")) {
        out::warn(&if agent { format!("warn\t{w}") } else { format!("Warning: {w}") });
    }
    let (code, count) = render(&r);
    log_query(&pattern, &log_project, count, started, None);
    code
}

/// What `runSearch`'s in-process branch reads.
struct Local<'a> {
    inv: &'a Invocation,
    cmd: &'a Map<String, Value>,
    project_root: &'a str,
    /// `effectiveRoot`.
    check_root: &'a str,
    cross: bool,
    pending: bool,
}

enum Step {
    HandOff,
    Failed(Failure),
    Answer(Value),
}

/// `isLocked(paths.dataDir)`: a `LOCK` whose pid is alive.
fn is_locked() -> bool {
    let Ok(text) = std::fs::read_to_string(global_root().join("LOCK")) else { return false };
    let first = text.trim().split('\n').next().unwrap_or("").trim_start();
    let digits: String = first.chars().take_while(char::is_ascii_digit).collect();
    let Ok(pid) = digits.parse::<i64>() else { return false };
    if pid <= 0 {
        return false;
    }
    if pid > i32::MAX as i64 {
        return true;
    }
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as i32, 0) == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) }
}

/// `runSearch`'s in-process branch (`search-run.ts`): the store, the lock
/// warning, `launchWatcher`, then `Searcher.search`, with the graph
/// `renderSearchOutput` builds from the store. The response has the
/// daemon's shape. Node runs it, decided before anything prints, where
/// `embed_local` cannot embed as its worker would, for `--skeleton` (Node's
/// in-process skeletonizer), a project with no rows (first-run indexing),
/// and when `launchWatcher` could start a daemon.
fn in_process(l: &Local, pre: &mut Preamble) -> Step {
    use crate::cli::embed_local;
    let config = crate::generation::config::read_global_config(&global_root());
    let Some(top_k) = l.cmd.get("limit").and_then(Value::as_f64).and_then(embed_local::top_k) else { return Step::HandOff };
    let Ok(seeds) = crate::seed::build_seed_context(l.cmd.get("seeds")) else { return Step::HandOff };
    let agent = flag(l.inv, "agent");
    let launches = !daemon_bypassed()
        && std::env::var_os("VITEST").is_none()
        && !std::env::var("NODE_ENV").is_ok_and(|v| v.contains("test"));
    let lancedb_dir = ensure_project_paths(l.project_root).lancedb_dir;
    if !embed_local::can_embed(&config)
        || (flag(l.inv, "skeleton") && !agent && !l.cross)
        || (launches && ipc::autostart_disabled_reason().is_none())
        || !embed_local::table_exists(&lancedb_dir)
    {
        return Step::HandOff;
    }
    let bool_of = |k: &str| l.cmd.get(k) == Some(&Value::Bool(true));
    let opts = crate::search::SearchOptions {
        rerank: bool_of("rerank"),
        explain: bool_of("explain"),
        diagnostics: false,
        max_per_file: l.cmd.get("maxPerFile").and_then(Value::as_u64).map(|n| n as usize),
        history: bool_of("history"),
        project_root: Some(l.check_root.to_string()),
        seeds,
        debug_stages: false,
    };
    let filters = l.cmd.get("filters");
    let path_prefix = l.cmd.get("pathPrefix").and_then(Value::as_str);
    let query = l.cmd.get("query").and_then(Value::as_str).unwrap_or_default();
    let outcome = crate::cli::project::with_local_store(&lancedb_dir, async |store| {
        let has_rows = if l.cross {
            store.rows > 0
        } else {
            let prefix = crate::verbs::with_slash(l.check_root);
            store.table.count_rows(Some(crate::verbs::path_starts_with(&prefix))).await? > 0
        };
        if !has_rows {
            return Ok(Step::HandOff);
        }
        if let Err(f) = pre.emit() {
            return Ok(Step::Failed(f));
        }
        let locked = is_locked();
        if !agent && locked {
            out::warn("⚠️  Warning: Indexing in progress... search results may be incomplete.");
        }
        if let Some(denied) = embed_local::spawn_denied() {
            return Ok(Step::Failed(Failure::Error(denied)));
        }
        let request = embed_local::Request { query, top_k, opts, filters, path_prefix, own_pool: false };
        let searched = embed_local::search(store, request).await;
        searched.print_log();
        let result = match searched.response {
            Ok(r) => r,
            Err(e) => return Ok(Step::Failed(Failure::Error(format!("{e:#}")))),
        };
        let mut resp = Map::new();
        resp.insert("ok".into(), json!(true));
        resp.insert("data".into(), Value::Array(result.data));
        if !result.warnings.is_empty() {
            resp.insert("warnings".into(), json!(result.warnings));
        }
        if locked || l.pending {
            resp.insert("indexState".into(), json!({"indexing": true, "pendingFiles": 0}));
        }
        // `new GraphBuilder(vectorDb, effectiveRoot).buildGraphMultiHop(pattern, 1)`,
        // best effort as Node's render makes it.
        let graph = if bool_of("includeGraph") {
            crate::verbs::graph::builder::Builder::new(store, Some(l.check_root), &[]).build_graph_multi_hop(query, 1, None).await.ok()
        } else {
            None
        };
        crate::answer::attach(&mut resp, None, graph);
        Ok(Step::Answer(Value::Object(resp)))
    });
    outcome.unwrap_or_else(Step::Failed)
}

/// `sendSearchCommand`: a ping first when `--per-file` is set, refusing a
/// daemon without per-file retrieval.
fn send_search(cmd: &Value, per_file: bool) -> Value {
    if per_file {
        let ping = ipc::send(&json!({"cmd": "ping"}), Some(60_000));
        if ping.get("ok") != Some(&Value::Bool(true)) {
            return ping;
        }
        if ping.get("capabilities").and_then(|c| c.get("perFileSearch")) != Some(&json!(1)) {
            return json!({"ok": false, "error": "unsupported per-file retrieval control", "hint": "run gmax watch restart with the updated CLI"});
        }
    }
    ipc::send(cmd, Some(60_000))
}

/// The action's catch: the held lines, then the refusal or `Search failed:`.
fn fail(pre: &mut Preamble, f: &Failure, pattern: &str, project: &str, started: Instant) -> i32 {
    // A refusal from a hint ends the search there, as Node's throw does.
    let f = match pre.emit() {
        Ok(()) => f,
        Err(ref e) => {
            let code = super::common::report_failure("Search failed:", e);
            log_query(pattern, project, 0, started, Some(e.message()));
            return code;
        }
    };
    let code = super::common::report_failure("Search failed:", f);
    log_query(pattern, project, 0, started, Some(f.message()));
    code
}

#[cfg(test)]
mod tests {
    use super::js_compatible_pattern;

    #[test]
    fn name_patterns_outside_the_shared_subset_go_to_node() {
        for ok in ["^add$", "handle.*", "(?<=a)dd", "(?:get|set)\\w+", "(?<n>x)", "a{2,3}"] {
            assert!(js_compatible_pattern(ok), "{ok}");
        }
        for bad in ["(?P<n>x)", "(?>a)", "a++", "\\Afoo", "foo\\z", "(?i)x", "[[:alpha:]]", "caf\u{e9}", "é"] {
            assert!(!js_compatible_pattern(bad), "{bad}");
        }
    }
}
