//! `gmax watch` with no `--daemon`: the per-project watcher
//! (`src/commands/watch.ts`, "Per-project mode"), which `launch_watcher`
//! falls back to as `gmax watch --path <root> -b`. A live watcher on the
//! root or a folder above it is reported, `-b` starts this binary again in
//! its own session with its output in `logs/watch-<name>.log`, and an
//! unregistered root is refused. The foreground watcher (`fg`) runs here:
//! the initial sync of an unindexed root, `startWatcher` over the real
//! processor, the watcher store entry with its heartbeat and nested
//! `indexState`, the 30-minute idle stop and the stop on SIGINT or SIGTERM.
//! It runs the configured `small` or `standard` tier, through the MLX
//! sidecar first for an embed mode other than `cpu`, after downloading
//! missing models; a custom MLX model runs on the sidecar alone, its files
//! deferred while the sidecar does not answer, as Node's worker and batch
//! processor do. Only an embedding generation that does not resolve is
//! refused (`embed_local::could_sync`).

use super::opt;
use super::procs::{is_process_running, watcher_covering_path};
use crate::cli::commands::flag;
use crate::cli::home::{cwd, global_root};
use crate::cli::out::{error, js_number, log};
use crate::cli::parse::Invocation;
use crate::walk::node_path::basename;

pub fn run(inv: &Invocation) -> i32 {
    let root = match opt(inv, "path") {
        Some(p) => crate::paths::resolve(&cwd(), p),
        None => crate::cli::project::find_project_root(&cwd()),
    };
    if crate::walk::private::blocked(&root) {
        error(crate::walk::private::REFUSAL);
        return 1;
    }
    let project = crate::generation::registry::get_project(&global_root(), &root);
    if matches!(&project, Ok(Some(p)) if p.status.as_deref() == Some("registered")) {
        error("Registered without indexing. Run gmax index to start indexing.");
        return 1;
    }
    let name = basename(&root).to_string();
    if let Some((existing, pid)) = watcher_covering_path(&root)
        && is_process_running(pid)
    {
        log(&format!("Watcher already running for {} (PID: {})", basename(&existing), js_number(pid)));
        return 0;
    }
    if flag(inv, "background") {
        return background(&name);
    }
    if !matches!(project, Ok(Some(_))) {
        error(&format!("[watch:{name}] Project not registered. Run: gmax add {root}"));
        return 1;
    }
    let config = crate::generation::config::read_global_config(&global_root());
    if !crate::cli::embed_local::could_sync(&config) {
        return crate::cli::refuse(&format!("watch for one project is not supported here: {}", crate::cli::embed_local::cannot_sync(&config)));
    }
    // Node's watcher starts and fails each file in its worker; this one loads
    // its embedder at start, so it refuses instead.
    if let Some(e) = crate::cli::embed_local::ort_load_error() {
        return crate::cli::refuse(&format!("watch for one project needs ONNX Runtime: {e}"));
    }
    if let Err(message) = super::download::ensure_setup() {
        error(&message);
        return 1;
    }
    fg::run(&root, &name, inv.opts.get("idleTimeout") != Some(&serde_json::Value::Bool(false)))
}

mod fg;

/// `-b`: the same command line without `-b` or `--background`, detached in
/// its own session with `GMAX_BACKGROUND=true`.
fn background(name: &str) -> i32 {
    let args: Vec<String> = crate::cli::original_argv().into_iter().filter(|a| a != "-b" && a != "--background").collect();
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    let log_file = global_root().join("logs").join(format!("watch-{safe}.log"));
    let started = (|| -> std::io::Result<u32> {
        let out = super::daemon_restart::open_rotated_log(&log_file)?;
        let mut cmd = crate::sys::process::gmax_cli(std::env::current_exe()?);
        cmd.args(&args).env("GMAX_BACKGROUND", "true").stdin(std::process::Stdio::null()).stdout(out.try_clone()?).stderr(out);
        crate::sys::process::detach_session(&mut cmd);
        Ok(cmd.spawn()?.id())
    })();
    match started {
        Ok(pid) => {
            log(&format!("Watcher started for {name} (PID: {pid}, log: {})", log_file.display()));
            0
        }
        Err(e) => {
            error(&format!("Failed to start watcher for {name}: {e}"));
            1
        }
    }
}
