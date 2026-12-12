//! `src/commands/compact.ts`: `compactStore`'s refusals that need no store
//! read, then `maint::compact::compact` in process (disk floor, exclusive
//! lease, rewrite, index rebuild, verification, restore). SIGINT and SIGTERM
//! abort it where Node's AbortController would.

use super::{opt_arg, store_mutation_check};
use crate::cli::commands::flag;
use crate::cli::out::{error, json_stringify, log, node_fs_error};
use crate::cli::parse::Invocation;
use crate::daemon::commands::llm::js;
use crate::walk::node_path;
use serde_json::json;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_FRAGMENT_BYTES: f64 = crate::maint::compact::MAX_FRAGMENT_BYTES;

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
    match refuse(inv).and_then(|(store, target)| compact(&store, target)) {
        Ok(report) => {
            log(&json_stringify(&report));
            0
        }
        Err(message) => failed(&message),
    }
}

fn compact(store: &str, target: f64) -> Result<serde_json::Value, String> {
    use tokio::signal::unix::{SignalKind, signal};
    let floor = super::doctor::gb_env_bytes("GMAX_DISK_CRITICAL_GB", 5.0);
    crate::cli::project::install_lance_log();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(|e| e.to_string())?;
    let abort = Arc::new(AtomicBool::new(false));
    rt.block_on(async {
        let (mut int, mut term) = (signal(SignalKind::interrupt()), signal(SignalKind::terminate()));
        let flag = abort.clone();
        tokio::spawn(async move {
            if let (Ok(int), Ok(term)) = (int.as_mut(), term.as_mut()) {
                // `process.once`: the signal that fired gets its default
                // action back, so a second one ends the process.
                let fired = tokio::select! {
                    _ = int.recv() => libc::SIGINT,
                    _ = term.recv() => libc::SIGTERM,
                };
                flag.store(true, Ordering::SeqCst);
                unsafe { libc::signal(fired, libc::SIG_DFL) };
            }
        });
        crate::maint::compact::compact(std::path::Path::new(store), target, floor, abort.clone()).await
    })
}

/// `compactStore` up to its disk check: `--once`, `localStore`, the target
/// size and `assertStoreMutationAllowed`; the store's real path and the
/// target in bytes.
fn refuse(inv: &Invocation) -> Result<(String, f64), String> {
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
    let real = std::fs::canonicalize(&store).map_err(|e| node_fs_error(&e, "realpath", &store, None))?;
    let target = js::number(inv.opts.get("targetMib")) * 1024.0 * 1024.0;
    if !target.is_finite() || !(1.0..=MAX_FRAGMENT_BYTES).contains(&target) {
        return Err(format!("Fragment target must be between 1 byte and {} bytes", MAX_FRAGMENT_BYTES as u64));
    }
    store_mutation_check()?;
    Ok((real.to_string_lossy().into_owned(), target))
}
