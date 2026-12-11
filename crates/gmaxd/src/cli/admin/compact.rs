//! `src/commands/compact.ts`: `compactStore`'s refusals that need no store
//! read. The rewrite itself (disk floor, exclusive lease, rewrite, index
//! rebuild, verification) has no Rust equivalent and goes to Node.

use super::{opt_arg, store_mutation_check};
use crate::cli::commands::flag;
use crate::cli::out::{error, json_stringify, node_fs_error};
use crate::cli::parse::Invocation;
use crate::daemon::commands::llm::js;
use crate::walk::node_path;
use serde_json::json;

const MAX_FRAGMENT_BYTES: f64 = 32.0 * 1024.0 * 1024.0;

/// The action's catch: `{"outcome":"failed","error":...}` on stderr, exit 1.
pub(super) fn failed(message: &str) -> i32 {
    error(&json_stringify(&json!({"outcome": "failed", "error": message})));
    1
}

/// `fs.lstatSync(p, { throwIfNoEntry: false })`: `Ok(None)` when it is absent.
pub(super) fn lstat_quiet(p: &str) -> Result<Option<std::fs::Metadata>, String> {
    match std::fs::symlink_metadata(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR)) => Ok(None),
        Err(e) => Err(node_fs_error(&e, "lstat", p, None)),
    }
}

pub fn run(inv: &Invocation) -> i32 {
    match refuse(inv) {
        Ok(()) => crate::cli::hand_off(),
        Err(message) => failed(&message),
    }
}

/// `compactStore` up to its disk check: `--once`, `localStore`, the target
/// size and `assertStoreMutationAllowed`.
fn refuse(inv: &Invocation) -> Result<(), String> {
    if !flag(inv, "once") {
        return Err("gmax compact runs only as a supervised --once run".into());
    }
    let store = crate::paths::resolve(&crate::cli::home::cwd(), opt_arg(inv, 0).unwrap_or(""));
    let table = node_path::join(&store, "chunks.lance");
    for dir in [&store, &table] {
        let dir_ok = lstat_quiet(dir)?.is_some_and(|m| m.is_dir());
        if !dir_ok {
            return Err(format!("Compaction needs a local store directory holding chunks.lance: {dir}"));
        }
    }
    std::fs::canonicalize(&store).map_err(|e| node_fs_error(&e, "realpath", &store, None))?;
    let target = js::number(inv.opts.get("targetMib")) * 1024.0 * 1024.0;
    if !target.is_finite() || !(1.0..=MAX_FRAGMENT_BYTES).contains(&target) {
        return Err(format!("Fragment target must be between 1 byte and {} bytes", MAX_FRAGMENT_BYTES as u64));
    }
    store_mutation_check()
}
