//! R6-4d, the project and admin commands (`add`, `index`, `watch`,
//! `doctor`, the installers and the rest). A name listed in `COMMANDS` runs
//! here; any other runs Node's CLI.

pub(crate) mod add;
pub(crate) mod budget;
mod compact;
mod config;
mod daemon_restart;
mod decline;
pub(crate) mod download;
mod doctor;
mod fts_refresh;
mod globalcfg;
mod index;
pub(crate) mod index_local;
mod install_claude;
mod install_codex;
mod install_droid;
mod install_opencode;
mod install_plugin;
pub(crate) mod install_util;
mod investigate;
pub(crate) mod jsobj;
mod llm;
mod no_daemon;
// Shared by the admin commands; add, index and watch use what remove does not.
#[allow(dead_code)]
mod procs;
mod recover;
mod remove;
mod repair;
pub(crate) mod review;
pub(crate) mod serve;
mod setup;
mod setup_clack;
mod summarize;
mod watch;
mod watch_ctl;
mod watch_project;
mod torn_store;

use super::parse::Invocation;
use crate::cli::store_access::js_string;
use serde_json::Value;

pub const COMMANDS: &[&str] = &["add", "compact", "config", "decline", "doctor", "fts-refresh", "index", "install-claude-code", "install-codex", "install-droid", "install-opencode", "investigate", "llm", "plugin", "recover", "remove", "repair", "review", "serve", "setup", "summarize", "uninstall-droid", "uninstall-opencode", "watch"];

pub fn run(inv: &Invocation) -> i32 {
    match inv.cmd.name.as_str() {
        // `plugin`, `llm` and `review` subcommands share leaf names with top-level
        // commands.
        _ if inv.path.first() == Some(&"plugin") => install_plugin::run(inv),
        _ if inv.path.first() == Some(&"llm") => llm::run(inv),
        _ if inv.path.first() == Some(&"review") => review::run(inv),
        _ if inv.path.first() == Some(&"serve") => serve::run(inv),
        _ if inv.path.first() == Some(&"watch") => watch::run(inv),
        "add" => add::run(inv),
        "compact" => compact::run(inv),
        "config" => config::run(inv),
        "decline" => decline::run(inv),
        "doctor" => doctor::run(inv),
        "fts-refresh" => fts_refresh::run(inv),
        "index" => index::run(inv),
        "investigate" => investigate::run(inv),
        "recover" => recover::run(inv),
        "remove" => remove::run(inv),
        "repair" => repair::run(inv),
        "setup" => setup::run(inv),
        "summarize" => summarize::run(inv),
        "watch" => watch::run(inv),
        "install-claude-code" => install_claude::run(),
        "install-codex" => install_codex::run(),
        "install-droid" => install_droid::install_cmd(),
        "uninstall-droid" => install_droid::uninstall_cmd(),
        "install-opencode" => install_opencode::install_cmd(),
        "uninstall-opencode" => install_opencode::uninstall_cmd(),
        other => unreachable!("{other} is not a ported admin command"),
    }
}

/// `opts.<name>` when it is a string (commander leaves an unset option
/// undefined).
pub fn opt<'a>(inv: &'a Invocation, name: &str) -> Option<&'a str> {
    inv.opts.get(name).and_then(Value::as_str)
}

/// The command's `index`th declared argument, when given.
pub fn opt_arg(inv: &Invocation, index: usize) -> Option<&str> {
    inv.args.get(index).and_then(Value::as_str)
}

/// `` `${v}` `` for a value that may be undefined.
pub fn js_str(v: Option<&Value>) -> String {
    v.map(js_string).unwrap_or_else(|| "undefined".into())
}

pub use super::out::node_fs_error;

/// `path.basename(p)`.
pub fn basename(p: &str) -> String {
    crate::walk::node_path::basename(p).to_string()
}

/// `` ` (${chunkCount.toLocaleString()} chunks)` `` when the count is truthy.
pub fn chunk_suffix(count: Option<&Value>) -> String {
    match count.and_then(Value::as_f64) {
        Some(n) if n != 0.0 && !n.is_nan() => {
            let text = if n.fract() == 0.0 && n.abs() < 9e15 { crate::cli::out::locale_int(n as i64) } else { crate::cli::out::js_number(n) };
            format!(" ({text} chunks)")
        }
        _ => String::new(),
    }
}

/// `assertStoreMutationAllowed()`: its throw's message.
pub fn store_mutation_check() -> Result<(), String> {
    match crate::meta::store_mutation_denied_reason() {
        Some(reason) => Err(format!("gmax store mutation blocked: {reason}")),
        None => Ok(()),
    }
}

/// A write through `new VectorDB(lancedbDir)`: the store under a shared
/// lease, opened in-process for `f`.
pub fn local_store_write<T>(
    lancedb_dir: &str,
    f: impl AsyncFnOnce(&crate::write::table::WriteTable) -> anyhow::Result<T>,
) -> Result<T, String> {
    use crate::lease::{Options, StoreLease};
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(|e| e.to_string())?;
    let mut lease = StoreLease::acquire_shared(Options::new(lancedb_dir).role("gmax")).map_err(|e| e.to_string())?;
    let result = rt.block_on(async {
        let table = crate::write::table::WriteTable::connect(lancedb_dir).await?;
        f(&table).await
    });
    let _ = lease.release();
    result.map_err(|e| e.to_string())
}
