//! `src/commands/investigate.ts`: the root, the daemon and its `llm-start`,
//! then `investigate()` (`src/lib/llm/investigate.ts`), whose rounds are the
//! MCP server's (`cli/mcp/investigate.rs`), with the CLI's round cap, its
//! `-v` trace and a store opened at the first lookup a tool makes.
//!
//! Hand-off to Node: an embedding setup this process cannot embed a
//! `search` for (a tier other than CPU, another `embedMode`, missing
//! models), decided after `llm-start` and before anything prints.

use super::review::{has_table, open_on_first_lookup};
use super::{js_str, opt, opt_arg};
use crate::cli::embed_local;
use crate::cli::footer::truthy;
use crate::cli::home::global_root;
use crate::cli::ipc;
use crate::cli::mcp::investigate::{Investigated, Tools, execute, first_lookups, refused, rounds};
use crate::cli::mcp::review::runtime;
use crate::cli::out::{error, js_number, log, stderr, to_fixed};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, resolve_root_or_exit};
use crate::daemon::commands::llm::config::get_llm_config;
use crate::daemon::commands::llm::js;
use crate::daemon::commands::llm::review::api;
use crate::lease::StoreLease;
use crate::store::Store;
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};
use std::time::Instant;

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt(inv, "root")) else { return 1 };
    let project_root = find_project_root(&root);
    let max_rounds = max_rounds(opt(inv, "rounds"));
    match ipc::ensure_daemon_running() {
        Err(message) => {
            error(&format!("Investigate failed: {message}"));
            return 1;
        }
        Ok(false) => {
            // `daemonRequiredRefusal("gmax investigate") ?? "Failed to start daemon"`.
            error(if crate::cli::store_access::daemon_bypassed() {
                "gmax investigate needs the gmax daemon, and GMAX_NO_DAEMON=1 is set, so none was started; unset GMAX_NO_DAEMON to run it"
            } else {
                "Failed to start daemon"
            });
            return 1;
        }
        Ok(true) => {}
    }
    let started = ipc::send(&json!({"cmd": "llm-start"}), Some(90_000));
    if started.get("ok") != Some(&Value::Bool(true)) {
        error(&format!("LLM server error: {}", js_str(started.get("error"))));
        error("Run `gmax llm on` to enable the LLM server.");
        return 1;
    }
    if !embed_local::can_embed(&crate::generation::config::read_global_config(&global_root())) {
        return crate::cli::hand_off();
    }
    let question = opt_arg(inv, 0).unwrap_or("");
    let verbose = truthy(inv.opts.get("verbose"));
    match investigate(question, &project_root, max_rounds, verbose) {
        Ok((result, wall)) => {
            log(&result.answer);
            if verbose {
                stderr("\n--- metrics ---\n");
                stderr(&format!("rounds:     {}\n", js_number(result.rounds)));
                stderr(&format!("tool calls: {}\n", result.tool_calls));
                stderr(&format!("wall time:  {}s\n", to_fixed(wall.elapsed().as_millis() as f64 / 1000.0, 1)));
            }
            0
        }
        Err(e) => {
            error(&format!("Investigate failed: {e}"));
            1
        }
    }
}

/// `Math.min(Math.max(Number.parseInt(opts.rounds || "10", 10), 1), 20)`,
/// NaN kept.
fn max_rounds(rounds: Option<&str>) -> f64 {
    let n = crate::cli::read::common::parse_int(rounds.filter(|r| !r.is_empty()).unwrap_or("10"));
    if n.is_nan() { n } else { n.clamp(1.0, 20.0) }
}

/// `investigate({ question, projectRoot, maxRounds, verbose })`: the answer,
/// the rounds used, the function calls made and when the rounds began.
fn investigate(question: &str, root: &str, max_rounds: f64, verbose: bool) -> Result<(Investigated, Instant)> {
    let config = get_llm_config()?;
    let rt = runtime()?;
    if rt.block_on(api(&config, "GET", "/v1/models", None)).is_err() {
        bail!("Cannot connect to LLM server. Run `gmax llm on && gmax llm start`.");
    }
    let lancedb = ensure_project_paths(root).lancedb_dir;
    let wall = Instant::now();
    // `new Searcher(vectorDb)` takes the worker pool, which a quarantined
    // host refuses before any round.
    if let Some(denied) = embed_local::spawn_denied() {
        bail!(denied);
    }
    embed_local::spawn_pool();
    let mut tools = FirstLookup { lancedb: &lancedb, root, opened: None };
    let investigated = rt.block_on(rounds(&config, question, max_rounds, verbose, &mut tools));
    if let Some((store, mut lease)) = tools.opened.take() {
        drop(store);
        let _ = lease.release();
    }
    Ok((investigated?, wall))
}

/// The tools over Node's `VectorDB`, which takes its lease and opens the
/// store at the first lookup a tool makes, creating a missing table then.
struct FirstLookup<'a> {
    lancedb: &'a str,
    root: &'a str,
    opened: Option<(Store, StoreLease)>,
}

impl Tools for FirstLookup<'_> {
    async fn run(&mut self, name: &str, args: &Map<String, Value>) -> String {
        if let Some(refused) = refused(name, args) {
            return refused;
        }
        if self.opened.is_none() {
            // A search embeds its query before its first lookup, which then
            // finds no table and creates it: an empty store has no results.
            let new_table = name == "search" && !has_table(self.lancedb).await;
            if new_table {
                let encoded = embed_local::encode_only(&js::string(args.get("query")));
                encoded.print_log();
                if let Err(e) = encoded.response {
                    return format!("(error: {e})");
                }
            }
            match open_on_first_lookup(self.lancedb, first_lookups(name, args)).await {
                Ok(opened) => self.opened = Some(opened),
                Err(e) => return format!("(error: {e})"),
            }
            if new_table {
                return "(no results)".into();
            }
        }
        let Some((store, _)) = &self.opened else { unreachable!("opened above") };
        execute(name, args, store, self.root).await
    }
}
