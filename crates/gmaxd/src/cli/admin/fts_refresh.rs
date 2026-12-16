//! `src/commands/fts-refresh.ts`: `refreshFtsStore` with Node's messages for
//! the table, the receipt and the quarantine, then `maint::fts::refresh` in
//! process for `--check` and `--run` (Rust's native batch in place of
//! Node's `fts.py` helper).

use super::compact::{failed, lstat_quiet};
use super::opt;
use crate::cli::commands::flag;
use crate::cli::out::{json_stringify, log, node_fs_error};
use crate::cli::parse::Invocation;
use crate::daemon::commands::llm::js;
use crate::maint::{fts, host};
use crate::walk::node_path;
use serde_json::{Value, json};
use crate::sys::fs::MetadataExt;
use std::path::Path;

pub fn run(inv: &Invocation) -> i32 {
    match refresh(inv) {
        Ok(report) => {
            log(&json_stringify(&report));
            0
        }
        Err(message) => failed(&message),
    }
}

/// `localTable`: an existing `chunks.lance` directory, not a symlink; its
/// real path.
fn local_table(input: &str) -> Result<String, String> {
    let table = crate::paths::resolve(&crate::cli::home::cwd(), input);
    let stat = std::fs::symlink_metadata(&table).map_err(|e| node_fs_error(&e, "lstat", &table, None))?;
    if !stat.is_dir() || node_path::basename(&table) != "chunks.lance" {
        return Err("FTS refresh requires an existing local chunks.lance directory".into());
    }
    let real = std::fs::canonicalize(&table).map_err(|e| node_fs_error(&e, "realpath", &table, None))?;
    Ok(real.to_string_lossy().into_owned())
}

/// `readFtsRefreshState`: the file checks and `JSON.parse` with Node's
/// messages, then `fts::read_state` for the fields and the uncertain reading.
pub(super) fn read_state(store: &str) -> Result<Option<Value>, String> {
    let file = node_path::join(store, ".gmax-fts-refresh.json");
    let Some(stat) = lstat_quiet(&file)? else { return Ok(None) };
    if !stat.is_file() || stat.nlink() != 1 || stat.len() > 16 * 1024 {
        return Err("FTS refresh state is unverified or oversized".into());
    }
    let text = std::fs::read_to_string(&file).map_err(|e| node_fs_error(&e, "open", &file, None))?;
    if let Err(e) = serde_json::from_str::<Value>(&text) {
        return Err(crate::js_json::parse_error(&text).unwrap_or_else(|| e.to_string()));
    }
    fts::read_state(Path::new(store)).map_err(|e| format!("{e:#}"))
}

fn refresh(inv: &Invocation) -> Result<Value, String> {
    let input = opt(inv, "table").unwrap_or("");
    crate::storage::ordinary(input).map_err(|e| e.to_string())?;
    let table = local_table(input)?;
    let store = node_path::dirname(&table);
    let state = read_state(&store)?;
    let (run, check) = (flag(inv, "run"), flag(inv, "check"));
    if !run && !check {
        return Ok(json!({"outcome": "status", "table": table, "state": state, "fullTableRewriting": "disabled"}));
    }
    let version = js::number(inv.opts.get("expectedVersion"));
    if !(version >= 1.0 && version.fract() == 0.0 && version <= 9_007_199_254_740_991.0) {
        return Err("FTS refresh requires a positive --expected-version".into());
    }
    if run && check {
        return Err("Choose either --check or --run".into());
    }
    // `check(store)` as far as Node words it: the quarantine markers in the
    // store's home read "quarantined" here, not the maintenance message.
    if !cfg!(target_os = "linux") {
        return Err("Explicit FTS refresh is currently qualified for Linux only".into());
    }
    super::store_mutation_check()?;
    for name in ["safety-stop.json", "autostart-disabled"] {
        if lstat_quiet(&node_path::join(&node_path::dirname(&store), name))?.is_some() {
            return Err("FTS refresh target store is quarantined".into());
        }
    }
    host::apply_limits(true).map_err(|e| format!("{e:#}"))?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().map_err(|e| e.to_string())?;
    let request = fts::Request { run, check, expected_version: Some(version as u64), acknowledge_uncertain: opt(inv, "acknowledgeUncertain").map(str::to_string), interruptible: true };
    rt.block_on(fts::refresh(Path::new(&store), request)).map_err(|e| format!("{e:#}"))
}
