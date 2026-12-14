//! `src/commands/remove.ts`: confirm, then the daemon's `remove`, or with no
//! daemon stop the project's watcher and delete its rows and MetaCache
//! entries in-process; the registry entry and `.gmax.json` go either way.

use super::procs::{kill_process, unregister_watcher, watcher_for_project};
use super::{basename, chunk_suffix, local_store_write, opt_arg, store_mutation_check};
use crate::cli::commands::flag;
use crate::cli::home::{cwd, global_root};
use crate::cli::ipc;
use crate::cli::out::{error, log, stdout};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, format_cli_error_guidance, resolve_project_root};
use crate::generation::registry::{get_project_raw, remove_project};
use serde_json::{Value, json};

/// `confirm(message)`: the question on stdout, 1 line from stdin. `None`
/// when stdin closes first: Node's question never answers and the process
/// ends with nothing more.
fn confirm(message: &str) -> Option<bool> {
    stdout(&format!("{message} [y/N] "));
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim_end_matches(['\n', '\r']).to_lowercase() == "y"),
    }
}

pub fn run(inv: &Invocation) -> i32 {
    match remove(inv) {
        Ok(code) => code,
        Err(message) => {
            error(&format!("Failed to remove project: {}", format_cli_error_guidance(&message)));
            1
        }
    }
}

fn remove(inv: &Invocation) -> Result<i32, String> {
    store_mutation_check()?;
    let target = match opt_arg(inv, 0).filter(|d| !d.is_empty()) {
        Some(dir) => match resolve_project_root(dir) {
            Ok(r) => r,
            Err(e) => {
                error(&e.to_string());
                return Ok(1);
            }
        },
        None => cwd(),
    };
    let root = find_project_root(&target);
    let name = basename(&root);
    let Some(project) = get_project_raw(&global_root(), &root).map_err(|e| e.to_string())? else {
        log(&format!("{name} is not in the gmax index."));
        return Ok(0);
    };
    let chunks = chunk_suffix(project.get("chunkCount"));

    if !flag(inv, "force") {
        match confirm(&format!("Remove {name}{chunks} from the index? This deletes all indexed data.")) {
            None => return Ok(0),
            Some(false) => {
                log("Cancelled.");
                return Ok(0);
            }
            Some(true) => {}
        }
    }

    if ipc::is_running(None) {
        let done = ipc::send_streaming(&json!({"cmd": "remove", "root": root}), |_| {}, None)?;
        if done.get("ok") != Some(&Value::Bool(true)) {
            return Err(done.get("error").and_then(Value::as_str).unwrap_or("daemon remove failed").to_string());
        }
    } else {
        if let Some(w) = watcher_for_project(&root) {
            log(&format!("Stopping watcher (PID: {})...", crate::cli::out::js_number(w.pid)));
            kill_process(w.pid);
            unregister_watcher(w.pid);
        }
        let paths = ensure_project_paths(&root);
        let prefix = if root.ends_with('/') { root.clone() } else { format!("{root}/") };
        local_store_write(&paths.lancedb_dir, async |table| table.delete_paths_with_prefix(&prefix).await)?;
        let meta = crate::index::cli::open_meta(&crate::walk::node_path::join(&paths.cache_dir, "meta.lmdb")).map_err(|e| e.to_string())?;
        for key in meta.keys_with_prefix(&prefix).map_err(|e| e.to_string())? {
            meta.delete(&key).map_err(|e| e.to_string())?;
        }
    }

    remove_project(&global_root(), &root).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(crate::walk::node_path::join(&root, ".gmax.json"));
    log(&format!("Removed {name}{chunks}."));
    Ok(0)
}
