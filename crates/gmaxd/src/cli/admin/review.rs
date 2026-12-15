//! `src/commands/review.ts`. `--risk` ranks the diff's symbols through
//! `src/lib/review/risk.ts` on the store opened in-process, `--background`
//! queues the daemon's `review`, and `report`, `clear` and `install` run
//! here with `src/lib/llm/report.ts`. The foreground review asks the
//! daemon's `llm-start`, then runs `reviewCommit` (`src/lib/llm/review.ts`)
//! here as the daemon's port does, with its `-v` trace, over the store this
//! process opens. Nothing goes to Node.

use super::jsobj::{js_parse, js_pretty};
use super::{js_str, node_fs_error, opt, opt_arg};
use crate::cli::home::{cwd, global_root};
use crate::cli::ipc;
use crate::cli::out::{error, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, resolve_root_or_exit, with_local_store};
use crate::cli::store_access::daemon_bypassed;
use crate::cli::mcp::review::runtime;
use crate::daemon::commands::llm::config::get_llm_config;
use crate::daemon::commands::llm::remote::check_remote_llm;
use crate::daemon::commands::llm::review::{Context, ReviewResult, review_commit_traced};
use crate::daemon::commands::llm::{diff, js, report, risk};
use crate::store::Store;
use crate::walk::node_path;
use serde_json::{Value, json};
use std::process::{Command, Stdio};

pub fn run(inv: &Invocation) -> i32 {
    match inv.path.get(1).copied() {
        Some("report") => report_cmd(inv),
        Some("clear") => clear(inv),
        Some("install") => install(inv),
        _ => review(inv),
    }
}

/// `findProjectRoot(resolveRootOrExit(opts.root))`, `None` once the error
/// is printed.
fn project_root(inv: &Invocation) -> Option<String> {
    resolve_root_or_exit(opt(inv, "root")).map(|root| find_project_root(&root))
}

fn ok(v: &Value) -> bool {
    v.get("ok") == Some(&Value::Bool(true))
}

/// `ensureDaemonRunning()` with `daemonRequiredRefusal(what) ?? "Failed to
/// start daemon"`; `Err` is the exit code once the message is printed.
fn daemon(what: &str) -> Result<(), i32> {
    match ipc::ensure_daemon_running() {
        Err(message) => {
            error(&format!("Review failed: {message}"));
            Err(1)
        }
        Ok(false) => {
            error(&if daemon_bypassed() {
                format!("{what} needs the gmax daemon, and GMAX_NO_DAEMON=1 is set, so none was started; unset GMAX_NO_DAEMON to run it")
            } else {
                "Failed to start daemon".into()
            });
            Err(1)
        }
        Ok(true) => Ok(()),
    }
}

fn review(inv: &Invocation) -> i32 {
    let Some(root) = project_root(inv) else { return 1 };
    let commit_ref = opt(inv, "commit").unwrap_or("HEAD");
    if js::truthy(inv.opts.get("risk")) {
        return risk_ranking(&root, commit_ref, js::truthy(inv.opts.get("agent")));
    }
    if js::truthy(inv.opts.get("background")) {
        let remote = check_remote_llm();
        if let Some(Err(e)) = &remote {
            error(&format!("LLM server error: {e}"));
            return 1;
        }
        if let Err(code) = daemon("gmax review --background") {
            return code;
        }
        if remote.is_some() && !js::truthy(ipc::send(&json!({"cmd": "llm-status"}), None).get("remote")) {
            error(&format!("LLM server error: {}", crate::daemon::commands::llm::remote::daemon_lacks_url()));
            return 1;
        }
        let resp = ipc::send(&json!({"cmd": "review", "root": root, "commitRef": commit_ref}), Some(5_000));
        if !ok(&resp) {
            error(&format!("Review failed: {}", js_str(resp.get("error"))));
            return 1;
        }
        log(&format!("Review queued for {commit_ref}"));
        return 0;
    }
    let remote = check_remote_llm();
    if let Some(Err(e)) = &remote {
        error(&format!("LLM server error: {e}"));
        return 1;
    }
    if let Err(code) = daemon("gmax review") {
        return code;
    }
    match remote {
        Some(_) => {}
        None => {
            let started = ipc::send(&json!({"cmd": "llm-start"}), Some(90_000));
            if !ok(&started) {
                error(&format!("LLM server error: {}", js_str(started.get("error"))));
                error("Run `gmax llm on` to enable the LLM server.");
                return 1;
            }
        }
    }
    match foreground(&root, commit_ref, js::truthy(inv.opts.get("verbose"))) {
        Ok(r) if r.clean => log(&format!("{} — clean ({}s)", r.commit, js::number_string(r.duration))),
        Ok(r) => {
            log(&format!("{} — {} finding(s) ({}s)", r.commit, r.finding_count, js::number_string(r.duration)));
            log("Run `gmax review report` to see details.");
        }
        Err(e) => {
            error(&format!("Review failed: {e}"));
            return 1;
        }
    }
    0
}

/// `reviewCommit({ commitRef, projectRoot, verbose })`, as the MCP server's
/// `review_commit` runs it: an empty diff answers before the store opens or
/// the model's settings are read, the store opens at the context's first
/// lookup, a store that does not open leaves the review without graph
/// context, and a quarantined host's pool refuses the context gathering.
fn foreground(root: &str, commit_ref: &str, verbose: bool) -> anyhow::Result<ReviewResult> {
    if diff::extract_diff(commit_ref, root).is_none() {
        if verbose {
            crate::cli::out::stderr("[review] empty diff, skipping\n");
        }
        return Ok(ReviewResult { commit: commit_ref.into(), finding_count: 0, duration: 0.0, clean: true });
    }
    let (config, home) = (get_llm_config()?, global_root());
    if let Some(reason) = ipc::daemon_start_denied_reason() {
        let denied = Context::PoolDenied(format!("Worker spawn denied: {reason}"));
        return runtime()?.block_on(review_commit_traced(denied, &home, &config, commit_ref, root, verbose));
    }
    let lancedb = ensure_project_paths(root).lancedb_dir;
    runtime()?.block_on(review_commit_traced(Context::Cli(&lancedb), &home, &config, commit_ref, root, verbose))
}

/// `--risk`: Node's `VectorDB` connects only when a symbol is looked up, and
/// each lookup that fails leaves its default, so a diff with no symbols
/// never opens the store and a store that will not open ranks every symbol
/// as unindexed.
fn risk_ranking(root: &str, commit_ref: &str, agent: bool) -> i32 {
    let paths = ensure_project_paths(root);
    let symbols = diff::extract_diff(commit_ref, root).map(|d| diff::extract_symbols(&d)).unwrap_or_default();
    let inputs = if symbols.is_empty() {
        vec![]
    } else {
        create_missing_table_now(&paths.lancedb_dir, 3 * symbols.len());
        with_local_store(&paths.lancedb_dir, async |store| Ok(risk::gather_risk_inputs(commit_ref, root, store).await))
            .unwrap_or_else(|_| {
                symbols
                    .into_iter()
                    .map(|symbol| risk::RiskInput {
                        symbol,
                        file: "(unindexed)".into(),
                        line: 0.0,
                        caller_count: 0,
                        has_tests: false,
                        churn: 0.0,
                    })
                    .collect()
            })
    };
    let rows = risk::compute_risk_table(inputs);
    log(&risk::format_risk_table(&rows, agent));
    if rows.is_empty() { 1 } else { 0 }
}

/// `ensureTable()` as each of Node's lookups (callers, location, tests per
/// symbol) runs it on a store with no table, under a lease of its own. A
/// store whose mutation is refused, or whose disk is critically low, is left
/// without one.
fn create_missing_table_now(lancedb_dir: &str, lookups: usize) {
    use crate::lease::{Options, StoreLease};
    let Ok(rt) = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() else { return };
    let Ok(mut lease) = StoreLease::acquire_shared(Options::new(lancedb_dir).role("gmax")) else { return };
    // `VectorDB.getDb`'s `native-store` reservation; a refusal opens nothing.
    if let Ok(_held) = crate::cli::admin::budget::hold(crate::store::cache_mb() as f64, "native-store") {
        let _ = rt.block_on(create_missing_table(lancedb_dir, lookups));
    }
    let _ = lease.release();
}

/// Node's `VectorDB` at its first lookup (`getDb`, then `ensureTable`): the
/// shared lease, then the table, created when missing, then the store. The
/// caller releases the lease when done.
pub(crate) async fn open_on_first_lookup(lancedb_dir: &str, lookups: usize) -> anyhow::Result<(Store, crate::lease::StoreLease)> {
    use crate::lease::{Options, StoreLease};
    crate::cli::project::install_lance_log();
    let mut lease = StoreLease::acquire_shared(Options::new(lancedb_dir).role("gmax"))?;
    let opened = async {
        create_missing_table(lancedb_dir, lookups).await?;
        Store::open(lancedb_dir).await
    };
    match opened.await {
        Ok(store) => Ok((store, lease)),
        Err(e) => {
            let _ = lease.release();
            Err(e)
        }
    }
}

/// Whether the store already has its table; the connection's error when
/// the store does not open.
pub(crate) async fn has_table(lancedb_dir: &str) -> anyhow::Result<bool> {
    let table = crate::write::table::WriteTable::connect(lancedb_dir).await?;
    Ok(matches!(table.open_existing().await, Ok(Some(_))))
}

/// `ensureTable()` as each of `lookups` concurrent lookups runs it on a
/// store with no table: all of them find it missing and log the create, one
/// of them makes it. A refused mutation or a critically low disk answers
/// its refusal and makes none.
pub(crate) async fn create_missing_table(lancedb_dir: &str, lookups: usize) -> anyhow::Result<()> {
    let mut table = crate::write::table::WriteTable::connect(lancedb_dir).await?;
    if table.open_existing().await?.is_some() {
        return Ok(());
    }
    crate::daemon::commands::indexing::fts::write_gate(std::path::Path::new(lancedb_dir))?;
    let dim = super::globalcfg::read_global_config().get("vectorDim").and_then(Value::as_f64).unwrap_or(384.0);
    table.vector_dim = dim as i32;
    for _ in 1..lookups {
        crate::cli::out::error(&format!("[db] Creating table ({}d)", js::number_string(dim)));
    }
    table.ensure_table().await.map(drop)
}

/// `readReport(projectRoot)`: `None` when the file cannot be read or parsed.
pub(crate) fn read_report(root: &str) -> Option<Value> {
    let bytes = std::fs::read(report::report_path(&global_root(), root)).ok()?;
    js_parse(&String::from_utf8_lossy(&bytes))
}

fn report_cmd(inv: &Invocation) -> i32 {
    let Some(root) = project_root(inv) else { return 1 };
    match report_text(read_report(&root), js::truthy(inv.opts.get("json"))) {
        Ok(text) => {
            log(&text);
            0
        }
        Err(message) => {
            error(&format!("Report failed: {message}"));
            1
        }
    }
}

/// The report command's output: `Err` is the TypeError Node throws on a
/// report of the wrong shape.
pub(crate) fn report_text(report: Option<Value>, as_json: bool) -> Result<String, String> {
    let report = match report {
        Some(r) if js::truthy(Some(&r)) => r,
        _ => return Ok("No review findings yet.".into()),
    };
    let reviews = get(Some(&report), "reviews")?;
    if is_zero(get(reviews.as_ref(), "length")?) {
        return Ok("No review findings yet.".into());
    }
    if as_json {
        return Ok(js_pretty(&report));
    }
    format_report_text(&report)
}

/// `v.key` on a parsed JSON value: `None` is `undefined`; reading from
/// `undefined` or `null` is Node's TypeError.
fn get(v: Option<&Value>, key: &str) -> Result<Option<Value>, String> {
    match v {
        None => Err(format!("Cannot read properties of undefined (reading '{key}')")),
        Some(Value::Null) => Err(format!("Cannot read properties of null (reading '{key}')")),
        Some(Value::Object(m)) => Ok(m.get(key).cloned()),
        Some(Value::Array(a)) if key == "length" => Ok(Some(json!(a.len()))),
        Some(Value::String(s)) if key == "length" => Ok(Some(json!(s.encode_utf16().count()))),
        Some(_) => Ok(None),
    }
}

/// `v === 0`.
fn is_zero(v: Option<Value>) -> bool {
    v.and_then(|v| v.as_f64()) == Some(0.0)
}

/// `for (const x of v)`, where `expr` is `v`'s source text.
fn iter(v: Option<&Value>, expr: &str) -> Result<Vec<Value>, String> {
    match v {
        Some(Value::Array(a)) => Ok(a.clone()),
        Some(Value::String(s)) => Ok(s.chars().map(|c| json!(c.to_string())).collect()),
        _ => Err(format!("{expr} is not iterable")),
    }
}

/// `${v}`.
fn text(v: &Option<Value>) -> String {
    js_str(v.as_ref())
}

/// `formatReportText(report)`.
fn format_report_text(report: &Value) -> Result<String, String> {
    let summary = get(Some(report), "summary")?;
    let s = |k: &str| get(summary.as_ref(), k).map(|v| text(&v));
    let mut lines = vec!["=== Review Report ===".to_string()];
    let head = format!(
        "{} commit(s) reviewed — {} finding(s) ({} error, {} warning)",
        s("commits_reviewed")?,
        s("total_findings")?,
        s("errors")?,
        s("warnings")?
    );
    lines.push(head);
    lines.push(String::new());
    for rev in iter(get(Some(report), "reviews")?.as_ref(), "report.reviews")? {
        let r = |k: &str| get(Some(&rev), k).map(|v| text(&v));
        let line = format!("--- {} — {} ({}s) ---", r("commit")?, r("message")?, r("duration_seconds")?);
        lines.push(line);
        let findings = get(Some(&rev), "findings")?;
        if is_zero(get(findings.as_ref(), "length")?) {
            lines.push("  clean".into());
        } else {
            for f in iter(findings.as_ref(), "rev.findings")? {
                let g = |k: &str| get(Some(&f), k);
                let tag = if g("severity")? == Some(json!("error")) { "ERROR" } else { "WARN " };
                let at = format!("  {tag}  {}:{} [{}]", text(&g("file")?), text(&g("line")?), text(&g("category")?));
                lines.push(at);
                lines.push(format!("         {}", text(&g("message")?)));
                for e in iter(g("evidence")?.as_ref(), "f.evidence")? {
                    lines.push(format!("         > {}", js::string(Some(&e))));
                }
                let suggestion = g("suggestion")?;
                if js::truthy(suggestion.as_ref()) {
                    lines.push(format!("         fix: {}", text(&suggestion)));
                }
            }
        }
        lines.push(String::new());
    }
    Ok(lines.join("\n"))
}

/// `clearReport(projectRoot)`: the file removed, any error ignored.
fn clear(inv: &Invocation) -> i32 {
    let Some(root) = project_root(inv) else { return 1 };
    let _ = std::fs::remove_file(report::report_path(&global_root(), &root));
    log("Report cleared.");
    0
}

/// `execFileSync(cmd, args, { encoding: "utf-8" }).trim()`: git's and
/// which's stderr pass through; `None` when it fails or exits non-zero.
fn exec_trimmed(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).stdin(Stdio::piped()).stderr(Stdio::inherit()).output().ok()?;
    out.status.success().then(|| js::trim(&String::from_utf8_lossy(&out.stdout)).to_string())
}

fn install(inv: &Invocation) -> i32 {
    let target = match opt_arg(inv, 0).filter(|d| !d.is_empty()) {
        Some(dir) => crate::paths::resolve(&cwd(), dir),
        None => match exec_trimmed("git", &["rev-parse", "--show-toplevel"]) {
            Some(top) => top,
            None => {
                error("Not in a git repo and no directory specified.");
                return 1;
            }
        },
    };
    let hooks = node_path::join(&node_path::join(&target, ".git"), "hooks");
    if !std::path::Path::new(&hooks).exists() {
        error(&format!("Not a git repo: {target}"));
        return 1;
    }
    match install_hook(&target, &hooks) {
        Ok(()) => 0,
        Err(message) => {
            error(&format!("Install failed: {message}"));
            1
        }
    }
}

/// The hook written over any earlier one, which is backed up first unless
/// it already runs `gmax review`. Node's `writeFileSync` mode applies only
/// to a new file.
fn install_hook(target: &str, hooks: &str) -> Result<(), String> {
    use std::io::Write;
    use crate::sys::fs::OpenOptionsExt;
    let hook = node_path::join(hooks, "post-commit");
    if std::path::Path::new(&hook).exists() {
        let existing = std::fs::read(&hook).map_err(|e| match e.raw_os_error() {
            Some(libc::EISDIR) => "EISDIR: illegal operation on a directory, read".into(),
            _ => node_fs_error(&e, "open", &hook, None),
        })?;
        if !String::from_utf8_lossy(&existing).contains("gmax review") {
            let backup = format!("{hook}.gmax-backup");
            std::fs::copy(&hook, &backup).map_err(|e| node_fs_error(&e, "copyfile", &hook, Some(&backup)))?;
            log("Backed up existing post-commit hook.");
        }
    }
    let gmax = exec_trimmed("which", &["gmax"]).unwrap_or_else(|| "gmax".into());
    let body = format!(
        "#!/usr/bin/env bash\n# gmax review — async code review on commit\n# Always exits 0 to never block git\n\"{gmax}\" review --commit HEAD --background --root \"{target}\" || true\n"
    );
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o755)
        .open(&hook)
        .and_then(|mut f| f.write_all(body.as_bytes()))
        .map_err(|e| node_fs_error(&e, "open", &hook, None))?;
    log(&format!("Installed post-commit hook in {target}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_text_follows_node() {
        assert_eq!(report_text(None, false).unwrap(), "No review findings yet.");
        assert_eq!(report_text(Some(json!({"reviews": []})), true).unwrap(), "No review findings yet.");
        assert_eq!(report_text(Some(json!({})), false).unwrap_err(), "Cannot read properties of undefined (reading 'length')");
        let report = json!({
            "session_start": "x",
            "reviews": [
                {"commit": "abc", "message": "m", "duration_seconds": 1.5, "findings": [], "summary": "", "clean": true},
                {"commit": "def", "message": "n", "duration_seconds": 2, "findings": [
                    {"file": "a.ts", "line": 3, "severity": "error", "category": "security", "symbol": "s", "message": "bad", "evidence": ["e1"], "suggestion": "fix it"},
                    {"file": "b.ts", "line": 4, "severity": "warning", "category": "logic_error", "symbol": "t", "message": "meh", "evidence": [], "suggestion": ""}
                ], "summary": "", "clean": false}
            ],
            "summary": {"commits_reviewed": 2, "total_findings": 2, "errors": 1, "warnings": 1}
        });
        assert_eq!(
            report_text(Some(report), false).unwrap(),
            "=== Review Report ===\n2 commit(s) reviewed — 2 finding(s) (1 error, 1 warning)\n\n--- abc — m (1.5s) ---\n  clean\n\n--- def — n (2s) ---\n  ERROR  a.ts:3 [security]\n         bad\n         > e1\n         fix: fix it\n  WARN   b.ts:4 [logic_error]\n         meh\n"
        );
    }
}
