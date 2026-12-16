//! `src/commands/index.ts`: a registered project reindexed through the
//! daemon's `index`, or in-process when no daemon may be started or none
//! came up (any watcher covering it stopped first and started again after).
//! A run with no daemon on an embedding generation that does not resolve is
//! refused before anything is written (`no_daemon::refusal`); missing models
//! and grammars are downloaded first (`download.rs`).

use super::add::{Launch, daemon_unavailable, launch_watcher, watcher_covering};
use super::index_local::{Progress, Spinner, local_sync, stamp};
use super::procs::{is_process_running, unregister_watcher};
use super::{basename, js_str, opt, store_mutation_check};
use crate::cli::commands::flag;
use crate::cli::home::{cwd, global_root};
use crate::cli::ipc;
use crate::cli::out::{error, js_number, log, warn};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, format_cli_error_guidance};
use crate::generation::registry::get_project_raw;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

static STOP: OnceLock<Arc<AtomicBool>> = OnceLock::new();

extern "C" fn on_signal(_: libc::c_int) {
    if let Some(stop) = STOP.get() {
        stop.store(true, Ordering::SeqCst);
    }
}

/// The command's SIGINT and SIGTERM listeners: the first one aborts an
/// in-process sync, and neither ends the process.
fn install_signals() -> Arc<AtomicBool> {
    let stop = STOP.get_or_init(|| Arc::new(AtomicBool::new(false))).clone();
    // SAFETY: the handler only stores to an atomic it reads through OnceLock.
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
    }
    stop
}

pub fn run(inv: &Invocation) -> i32 {
    match index(inv) {
        Ok(code) => code,
        Err(message) => {
            error(&format!("Failed to index: {}", format_cli_error_guidance(&message)));
            1
        }
    }
}

/// `${v ?? 0}`.
fn or_zero(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "0".into(),
        v => js_str(v),
    }
}

fn index(inv: &Invocation) -> Result<i32, String> {
    let stop = install_signals();
    store_mutation_check()?;
    if let Some(missing) = super::index_local::onnx_runtime_missing() {
        return Err(missing);
    }
    if daemon_unavailable() && !super::no_daemon::indexes_in_process() {
        return Ok(super::no_daemon::refusal("index"));
    }
    let (dry_run, reset) = (flag(inv, "dryRun"), flag(inv, "reset"));
    let index_root = match opt(inv, "path").filter(|p| !p.is_empty()) {
        Some(p) => crate::paths::resolve(&cwd(), p),
        None => cwd(),
    };
    let root = find_project_root(&index_root);
    if crate::walk::private::blocked(&index_root) || crate::walk::private::blocked(&root) {
        return Err(crate::walk::private::REFUSAL.into());
    }
    super::download::ensure_setup()?;
    let Some(existing) = get_project_raw(&global_root(), &root).map_err(|e| e.to_string())? else {
        error(&format!("This project hasn't been added yet.\n\nRun: gmax add {root}\n"));
        return Ok(1);
    };
    let chunker_version = if reset || existing.get("status").and_then(Value::as_str) == Some("registered") {
        crate::generation::CHUNKER_VERSION as f64
    } else {
        existing.get("chunkerVersion").and_then(Value::as_f64).unwrap_or(1.0)
    };
    if reset {
        log("Resetting index...");
    }
    super::download::ensure_grammars()?;

    let spinner = Spinner::new();
    let progress = Arc::new(Mutex::new(Progress::new(&root).verbose(flag(inv, "verbose"))));
    if ipc::ensure_daemon_running()? {
        let cmd = json!({"cmd": "index", "root": root, "reset": reset, "dryRun": dry_run});
        let done = ipc::send_streaming(
            &cmd,
            |msg| {
                if let Ok(mut p) = progress.lock() {
                    p.message(msg);
                }
            },
            None,
        )
        .and_then(|done| {
            if done.get("ok") == Some(&Value::Bool(true)) {
                Ok(done)
            } else {
                Err(done.get("error").and_then(Value::as_str).unwrap_or("daemon index failed").to_string())
            }
        });
        let done = done.inspect_err(|_| spinner.fail("Indexing failed"))?;
        let field = |k: &str| js_str(done.get(k));
        if dry_run {
            spinner.succeed(&format!("Dry run complete({} / {}) • would have indexed {} ", field("processed"), field("total"), field("indexed")));
            return Ok(0);
        }
        if done.get("degraded") == Some(&Value::Bool(true)) {
            spinner.warn(&format!("Indexing incomplete • {} scan errors • {} failed", or_zero(done.get("scanErrors")), or_zero(done.get("failedFiles"))));
            return Ok(1);
        }
        let failed = done.get("failedFiles").and_then(Value::as_f64).unwrap_or(0.0);
        let suffix = if failed > 0.0 { format!(" • {} failed", js_number(failed)) } else { String::new() };
        spinner.succeed(&format!("Indexing complete({} / {}) • indexed {}{suffix} ", field("processed"), field("total"), field("indexed")));
        return Ok(0);
    }

    // Node's direct mode: no daemon may be started, or it did not come up.
    if let Some(notice) = super::no_daemon::notice() {
        log(&notice);
    }
    ensure_project_paths(&root);
    let mut restart = false;
    if let Some(w) = watcher_covering(&root) {
        let key = super::procs::list_watchers().into_iter().find(|i| i.pid() == Some(w.pid)).map(|i| i.key).unwrap_or_default();
        log(&format!("Stopping watcher (PID: {}) for {}...", js_number(w.pid), basename(&key)));
        if w.pid.fract() == 0.0 && w.pid > 0.0 {
            let _ = crate::sys::process::kill(w.pid as i32, crate::sys::process::SIGTERM);
        }
        for _ in 0..50 {
            if !is_process_running(w.pid) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        unregister_watcher(w.pid);
        restart = true;
    }
    let outcome = local_sync(&root, reset, dry_run, Some(stop.clone()), progress.clone());
    let aborted = stop.load(Ordering::SeqCst);
    let result = (|| -> Result<i32, String> {
        if aborted {
            let indexed = match &outcome {
                Ok(s) => s.result.indexed as f64,
                Err(_) => progress.lock().map(|p| p.indexed).unwrap_or(0.0),
            };
            spinner.warn(&format!("Indexing interrupted — partial progress saved ({} indexed)", js_number(indexed)));
            return Ok(0);
        }
        let synced = outcome.map_err(|e| e.to_string())?;
        let r = &synced.result;
        if dry_run {
            spinner.succeed(&format!("Dry run complete({} / {}) • would have indexed {} ", r.processed, r.processed, r.indexed));
            log(&format!(
                "Dry run: would have indexed {} files in total, would have indexed {} changed or new files",
                r.processed, r.indexed
            ));
            return Ok(0);
        }
        if r.degraded {
            spinner.warn(&format!("Indexing incomplete • {} scan errors • {} failed", r.scan_errors, r.failed_files));
            return Ok(1);
        }
        stamp(&root, &basename(&root), &synced, chunker_version).map_err(|e| e.to_string())?;
        let suffix = if r.failed_files > 0 { format!(" • {} failed", r.failed_files) } else { String::new() };
        spinner.succeed(&format!("Indexing complete({} / {}) • indexed {}{suffix} ", r.processed, r.processed, r.indexed));
        Ok(0)
    })();
    if result.is_err() {
        spinner.fail("Indexing failed");
    }
    if restart {
        match launch_watcher(&root) {
            Launch::Started(pid) => log(&format!("Restarted watcher for {} (PID: {})", basename(&root), js_number(pid))),
            Launch::SpawnFailed(message) => warn(&format!("[index] {message}")),
            Launch::Other => {}
        }
    }
    result
}
