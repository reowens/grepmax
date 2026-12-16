//! `gmax search` (`src/commands/search.ts`), the root's default command.
//! Rust answers through the daemon, and with no daemon (or `GMAX_NO_DAEMON`)
//! searches in this process (`cli::embed_local`), as `--sync` and
//! `--dry-run` always do, syncing first for those and for a project with no
//! rows (first-run indexing, `index_local::local_sync`). With no daemon, an
//! embedding generation that does not resolve is refused before anything is
//! printed (`embed_local::could_embed_tier`); a sync on the gemma2 tier runs
//! as Node's does, its worker refusing at start off the profile; a
//! custom MLX model embeds on the sidecar alone, as Node's worker does, and
//! a missing ONNX Runtime fails the query in the worker. Missing models are
//! downloaded first, as Node's `ensureSetup` does. On a terminal the human view is the plain one, as `--plain`
//! prints it. A skeleton neither the daemon nor the store holds is drawn
//! here (`search_render::output_skeletons`). With autostart on, the
//! in-process path starts the watcher as Node's does
//! (`admin::add::launch_watcher`). A per-project `gmax serve` registered for
//! the root answers over HTTP (`search_server`); an unreadable `servers.json`
//! is refused as `serve status` refuses it.

use crate::cli::refuse;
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
    Ok(cross_project_scope(projects, opt_str(inv, "excludeProjects"), &list_projects()?))
}

/// `resolveCrossProjectScope` once it is active, over `registered`;
/// `projects` is the option when it is a non-empty string.
pub fn cross_project_scope(projects: Option<&str>, exclude: Option<&str>, registered: &[crate::generation::registry::ProjectEntry]) -> CrossProject {
    let all: Vec<_> = registered.iter().filter(|p| p.readable() && !crate::walk::private::blocked(&p.root)).collect();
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
    let (excluded, ex_missing) = resolve(exclude);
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
    CrossProject { active: true, roots: included.iter().map(|p| (p.root.clone(), p.name.clone())).collect(), warnings }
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
    // `--sync` and `--dry-run` skip the daemon and run in this process.
    let (sync, dry_run) = (flag(inv, "sync"), flag(inv, "dryRun"));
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
    if option_root.is_none() && crate::walk::private::blocked(&here) {
        out::error(crate::walk::private::READ_REFUSAL);
        return 1;
    }
    let cwd_project_root = find_project_root(&here);
    let server_root = resolved_option_root.clone().unwrap_or_else(|| cwd_project_root.clone());
    if !cross.active && crate::walk::private::blocked(&server_root) {
        out::error(crate::walk::private::READ_REFUSAL);
        return 1;
    }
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
    // `new RegExp(name, "i")`, the filter skipped where it throws.
    let name_regex = opt_str(inv, "name").filter(|n| !n.is_empty()).and_then(crate::cli::js_regex::new_regexp_i);
    if !cross.active {
        use crate::cli::admin::serve::{list_servers, server_for_project};
        let server = match list_servers() {
            Ok(servers) => server_for_project(&servers, &server_root),
            Err(e) => {
                for line in pre.held.drain(..) {
                    out::warn(&line);
                }
                out::error(&e);
                return 1;
            }
        };
        if let Some(server) = server {
            let exec_path = exec_path.as_ref().filter(|_| ins.is_empty()).map(|_| scope.path_prefix.strip_suffix('/').unwrap_or(&scope.path_prefix).to_string());
            let ask = super::search_server::ServerSearch {
                inv,
                port: server.get("port"),
                pattern: &pattern,
                exec_path: exec_path.filter(|p| !p.is_empty()),
                root: &server_root,
                per_file,
                min_score,
            };
            // Node prints these before asking; they wait here until the
            // server answers, so a later hand-off cannot print them twice.
            let held = &mut pre.held;
            if let Some(code) = ask.run(|| {
                for line in held.drain(..) {
                    out::warn(&line);
                }
            }) {
                return code;
            }
        }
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
    if project.status.as_deref() == Some("registered") {
        out::error("Registered without indexing. Run gmax index to start indexing.");
        return 1;
    }
    if project.status.as_deref() == Some("pending") {
        pre.held.push("This project is still being indexed. Results may be incomplete.\n".into());
    }
    pre.stale_root = Some(check_root.clone());
    if cross.active {
        pre.cross_roots = cross.roots.clone();
    }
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

    let daemon = if daemon_bypassed() || sync || dry_run { None } else { Some(send_search(&Value::Object(cmd.clone()), per_file.is_some())) };
    let mut resp = match daemon {
        Some(resp) if resp.get("ok") == Some(&Value::Bool(true)) => resp,
        Some(resp) if classify(resp.get("error")) == DaemonError::Sandboxed => {
            return fail(&mut pre, &Failure::socket(), &pattern, &log_project, started);
        }
        Some(resp) if classify(resp.get("error")) != DaemonError::NoDaemon => {
            return fail(&mut pre, &Failure::Error(default_daemon_error("search", &resp)), &pattern, &log_project, started);
        }
        _ => {
            // Node's `crossProject` for the row check also counts `--exclude-projects`.
            let any_rows = cross.active || opt_str(inv, "excludeProjects").is_some_and(|e| !e.is_empty());
            let local = Local {
                inv,
                cmd: &cmd,
                project_root: &project_root,
                check_root: &check_root,
                cross: cross.active,
                any_rows,
                pending: project.status.as_deref() == Some("pending"),
                sync,
                dry_run,
            };
            match in_process(&local, &mut pre) {
                Step::Refused(why) => return refuse(&why),
                Step::Failed(f) => return fail(&mut pre, &f, &pattern, &log_project, started),
                Step::Answer(resp) => resp,
                Step::DryRun => {
                    log_query(&pattern, &log_project, 0, started, None);
                    return 0;
                }
            }
        }
    };
    if let Some(data) = resp.get_mut("data").and_then(Value::as_array_mut) {
        super::common::retain_visible_chunks(data);
    }

    let r = Render::new(inv, &resp, min_score, name_regex.as_ref(), &pattern, &check_root, &project_root, cross.active.then_some(&cross.roots));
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
    /// Node's `crossProject` for the row check: `hasAnyRows()`.
    any_rows: bool,
    pending: bool,
    sync: bool,
    dry_run: bool,
}

enum Step {
    /// A case gmax does not support, refused before anything prints.
    Refused(String),
    Failed(Failure),
    Answer(Value),
    /// A dry-run sync printed its summary; nothing is searched.
    DryRun,
}

/// LanceDB's refusal of the `limit(NaN)` a `-m` that is not a number reaches.
pub(crate) const NAN_LIMIT_ERROR: &str = "Failed to execute query stream: GenericFailure, Invalid input, k must be positive";

/// `runSearch`'s in-process branch (`search-run.ts`): the store, the lock
/// warning, the sync (`--sync`, or a project with no rows: first-run
/// indexing), `launchWatcher`, then `Searcher.search`, with the graph
/// `renderSearchOutput` builds from the store. The response has the
/// daemon's shape. Where `embed_local` could not embed as Node's worker
/// would, it is refused before anything prints; missing models are
/// downloaded after the preamble.
/// `--skeleton` gets the store's skeletons (`getStoredSkeleton`). Before
/// searching it calls `launchWatcher(projectRoot)`, which may start a
/// daemon, unless the daemon is bypassed or a test runner is set.
fn in_process(l: &Local, pre: &mut Preamble) -> Step {
    use crate::cli::embed_local;
    use crate::cli::project::with_local_store;
    let config = crate::generation::config::read_global_config(&global_root());
    // The CLI's seeds are lists of strings, which `buildSeedContext` reads whole.
    let seeds = match crate::seed::build_seed_context(l.cmd.get("seeds")) {
        Ok(seeds) => seeds,
        Err(e) => return Step::Failed(Failure::Error(e)),
    };
    let agent = flag(l.inv, "agent");
    let launches = !daemon_bypassed()
        && std::env::var_os("VITEST").is_none()
        && !std::env::var("NODE_ENV").is_ok_and(|v| v.contains("test"));
    let lancedb_dir = ensure_project_paths(l.project_root).lancedb_dir;
    if let Some(missing) = crate::cli::admin::index_local::onnx_runtime_missing() {
        return Step::Failed(Failure::Error(missing));
    }
    // `new Searcher` builds the pool, which throws on a generation that does
    // not resolve, as context and skeleton fail.
    if let Some(e) = embed_local::generation_error(&config) {
        return Step::Failed(Failure::Error(e));
    }
    let has_table = embed_local::table_exists(&lancedb_dir);
    let has_rows = if !has_table {
        false
    } else {
        let counted = with_local_store(&lancedb_dir, async |store| {
            Ok(if l.any_rows {
                store.rows > 0
            } else {
                let prefix = crate::verbs::with_slash(l.check_root);
                store.table.count_rows(Some(crate::verbs::path_starts_with(&prefix))).await? > 0
            })
        });
        match counted {
            Ok(b) => b,
            Err(f) => return Step::Failed(f),
        }
    };
    let needs_sync = l.sync || !has_rows;
    if needs_sync && !embed_local::could_sync(&config) {
        let what = if l.sync { "search --sync" } else { "a first search that indexes the project" };
        return Step::Refused(format!("{what} with no daemon running is not supported here: {}", embed_local::cannot_sync(&config)));
    }
    // `parseInt(options.m, 10)`, a whole number `Searcher.search` carries;
    // `None` is NaN, which the search refuses.
    let top_k = l.cmd.get("limit").and_then(Value::as_f64);

    if let Err(f) = pre.emit() {
        return Step::Failed(f);
    }
    // `ensureSetup()`: the in-process path downloads missing models first.
    if let Err(message) = crate::cli::admin::download::ensure_setup() {
        return Step::Failed(Failure::Error(message));
    }
    let locked = crate::cli::commands::status::is_locked();
    if !agent && locked {
        out::warn("⚠️  Warning: Indexing in progress... search results may be incomplete.");
    }
    // `hasRowsForPath` opens the table, creating it when there is none.
    if !has_table && let Err(f) = create_table(&lancedb_dir) {
        return Step::Failed(f);
    }
    if needs_sync {
        match sync_first(l, &lancedb_dir) {
            Ok(true) => return Step::DryRun,
            Ok(false) => {}
            Err(f) => return Step::Failed(f),
        }
    }
    if launches && let crate::cli::admin::add::Launch::SpawnFailed(message) = crate::cli::admin::add::launch_watcher(l.project_root) {
        out::warn(&format!("[search] {message}"));
    }
    if let Some(denied) = embed_local::spawn_denied() {
        return Step::Failed(Failure::Error(denied));
    }
    let query = l.cmd.get("query").and_then(Value::as_str).unwrap_or_default();
    let Some(top_k) = top_k else {
        // The query is embedded, then the store refuses the limit.
        let encoded = embed_local::encode_only(query);
        encoded.print_log();
        return Step::Failed(Failure::Error(match encoded.response {
            Ok(()) => NAN_LIMIT_ERROR.into(),
            Err(e) => format!("{e:#}"),
        }));
    };
    // `outputSkeletons` with the store open: `getStoredSkeleton` for each file.
    let stored_skeletons = flag(l.inv, "skeleton") && !agent && !l.cross;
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
    let outcome = with_local_store(&lancedb_dir, async |store| {
        let request = embed_local::Request { query, top_k: 0, opts, filters, path_prefix, own_pool: false };
        let searched = embed_local::search_at(store, request, top_k).await;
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
        let skeletons = if stored_skeletons { Some(stored_skeletons_for(store, l.project_root, &resp).await) } else { None };
        crate::answer::attach(&mut resp, skeletons, graph);
        Ok(Step::Answer(Value::Object(resp)))
    });
    outcome.unwrap_or_else(Step::Failed)
}

/// `vectorDb.ensureTable()` on a store with no table, under the shared
/// lease `withLocalStore` takes first, whose `<store>.lease` folder stays.
fn create_table(lancedb_dir: &str) -> Result<(), Failure> {
    let mut lease = crate::lease::StoreLease::acquire_shared(crate::lease::Options::new(lancedb_dir).role("gmax"))?;
    let created = create_table_leased(lancedb_dir);
    let _ = lease.release();
    created
}

fn create_table_leased(lancedb_dir: &str) -> Result<(), Failure> {
    if crate::meta::store_mutation_denied_reason().is_some() {
        return Err(Failure::Error("gmax store is quarantined and has no existing table".into()));
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(anyhow::Error::from)?;
    rt.block_on(async {
        let mut db = crate::write::table::WriteTable::connect(lancedb_dir).await?;
        db.vector_dim = crate::cli::embed_local::table_dim(&crate::generation::config::read_global_config(&crate::cli::home::global_root()));
        db.ensure_table().await.map(drop)
    })?;
    Ok(())
}

/// The sync `runSearch` runs before searching: `initialSync` in this
/// process (`index_local::local_sync`), stopped after 60 s when stdout is
/// not a terminal, then `createFTSIndex`, which only adopts an existing
/// index, and the registry stamp. `Ok(true)` after a dry run.
fn sync_first(l: &Local, lancedb_dir: &str) -> Result<bool, Failure> {
    use crate::cli::admin::index_local::{Progress, Spinner, local_sync, stamp};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    let root = l.project_root;
    let spinner = Spinner::new();
    let progress = Arc::new(Mutex::new(Progress::new(root)));
    let stop = Arc::new(AtomicBool::new(false));
    if !out::is_tty(1) {
        let stop = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(60));
            stop.store(true, Ordering::SeqCst);
        });
    }
    let failed = |message: String| {
        spinner.fail("Indexing failed");
        Failure::Error(message)
    };
    let synced = local_sync(root, false, l.dry_run, Some(stop.clone()), progress).map_err(|e| failed(e.to_string()))?;
    let r = &synced.result;
    let (processed, indexed) = (r.processed, r.indexed);
    if stop.load(Ordering::SeqCst) {
        spinner.warn(&format!("Indexing timed out ({processed}/{processed}). Results may be partial."));
    }
    if l.dry_run {
        spinner.succeed(&format!("Dry run complete ({processed}/{processed}) • would have indexed {indexed}"));
        out::log(&format!("Dry run: would have indexed {processed} files in total, would have indexed {indexed} changed or new files"));
        return Ok(true);
    }
    let fts_missing = crate::cli::project::with_local_store(lancedb_dir, async |store| Ok(store.fts_index_missing)).map_err(|f| failed(f.message().to_string()))?;
    if fts_missing {
        return Err(failed("[vector-db] FTS index not built yet; this process is not the index owner".into()));
    }
    if r.degraded {
        spinner.warn(&format!(
            "Indexing incomplete ({processed}/{processed}) • {} scan errors • {} failed. Results may be partial.",
            r.scan_errors, r.failed_files
        ));
        return Ok(false);
    }
    stamp(root, node_path::basename(root), &synced, crate::generation::CHUNKER_VERSION as f64).map_err(|e| failed(e.to_string()))?;
    let done = if l.sync { "Indexing" } else { "Initial indexing" };
    spinner.succeed(&format!("{done} complete ({processed}/{processed}) • indexed {indexed}"));
    Ok(false)
}

/// `getStoredSkeleton(db, resolveContainedFile(projectRoot, path))` for each
/// distinct `metadata.path` of the answer, keyed by the resolved path, for
/// `outputSkeletons` to find as it finds the daemon's.
async fn stored_skeletons_for(store: &crate::store::Store, project_root: &str, resp: &Map<String, Value>) -> Map<String, Value> {
    let mut found = Map::new();
    let paths = resp.get("data").and_then(Value::as_array).into_iter().flatten().filter_map(|r| r.get("metadata")?.get("path")?.as_str());
    for p in paths {
        let Some(abs) = super::common::resolve_contained_file(project_root, p) else { continue };
        if found.contains_key(&abs) {
            continue;
        }
        if let Some(sk) = crate::verbs::rows::stored_skeleton(store, &abs).await {
            found.insert(abs, Value::String(sk));
        }
    }
    found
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
