//! `src/commands/watch.ts`: the startup refusals, then `--daemon`. In the
//! foreground it execs `gmaxd serve`: the binary `config.json`'s `gmaxd`
//! names, as `execRustDaemonIfSwitched` (`lib/utils/rust-daemon.ts`) does,
//! or with no key this binary itself. `--daemon -b` checks the running
//! daemon's version and restarts it on a mismatch, or starts one through
//! `spawnDaemonProcess`. With no key a `--read-only` start execs
//! `gmaxd serve --read-only 1`, paused from the start as Node's
//! `daemon.start({ readOnly: true })` is. The per-project watcher (no
//! `--daemon`) is `watch_project.rs`, the subcommands `watch_ctl.rs`.

use super::daemon_restart::{format_restart_result, is_draining, may_exist, restart_daemon, spawn_daemon_process, systemd_service_unit};
use super::index_local::onnx_runtime_library;
use super::{js_str, opt};
use crate::cli::commands::{flag, uncaught};
use crate::cli::home::{global_root, shared_root};
use crate::cli::ipc;
use crate::cli::out::{error, js_number, log};
use crate::cli::parse::Invocation;
use crate::cli::store_access::daemon_bypassed;
use serde_json::{Value, json};
use std::path::Path;

/// A busy daemon misses the 2-second ping but still answers a pause once
/// it is free.
const READ_ONLY_PAUSE_TIMEOUT_MS: u64 = 30_000;

pub fn run(inv: &Invocation) -> i32 {
    if inv.path.len() > 1 {
        return super::watch_ctl::run(inv);
    }
    let (daemon, read_only) = (flag(inv, "daemon"), flag(inv, "readOnly"));
    if ipc::gemma2_profile() {
        error("Gemma profiles run in-process; daemon and watcher startup are disabled. Run gmax index explicitly.");
        return 2;
    }
    if read_only && !daemon {
        error("gmax: --read-only requires --daemon");
        return 2;
    }
    if daemon_bypassed() {
        error("gmax: GMAX_NO_DAEMON=1 is set, so gmax started no daemon or watcher; unset GMAX_NO_DAEMON to start one");
        return 2;
    }
    if let Some(denied) = ipc::daemon_start_denied_reason()
        && !read_only
    {
        error(&format!("gmax: {denied}; preserving containment"));
        return 2;
    }
    if std::env::var("GMAX_SECONDARY_STORE").as_deref() == Ok("1") {
        error("gmax: this project's index lives on an external drive and runs in-process; it is never watched. Run `gmax index` after changing it.");
        return 2;
    }
    if !daemon {
        return super::watch_project::run(inv);
    }
    if opt(inv, "path").is_some_and(|p| !p.is_empty()) {
        error("Error: --daemon watches all projects globally; --path is not allowed with --daemon");
        return 1;
    }
    if flag(inv, "background") {
        return background(read_only);
    }
    let config = crate::generation::config::read_global_config(&global_root());
    let keyed = config.get("gmaxd").and_then(Value::as_str).filter(|v| !v.trim().is_empty());
    let result = match keyed {
        Some(binary) => exec_rust_daemon(binary, read_only),
        None => exec_self(read_only),
    };
    match result {
        Err(message) => {
            error(&format!("gmax: {message}; no daemon was started"));
            2
        }
    }
}

/// `gmaxd serve`'s argv after the program for this home, owning its
/// control state (`rustDaemonArgv`), with the CLI's version for `ping`,
/// and `--read-only 1` for a read-only start.
fn serve_args(ort_lib: &str, read_only: bool) -> Vec<String> {
    let root = global_root();
    let path = |p: std::path::PathBuf| p.display().to_string();
    let mut args = vec![
        "serve".into(),
        "--store".into(),
        path(root.join("lancedb")),
        "--socket".into(),
        path(ipc::socket_path()),
        "--models".into(),
        path(shared_root().join("models")),
        "--ort-lib".into(),
        ort_lib.into(),
        "--meta".into(),
        path(root.join("cache").join("meta.lmdb")),
        "--control".into(),
        "1".into(),
        "--daemon-version".into(),
        crate::cli::table::version().into(),
    ];
    if read_only {
        args.extend(["--read-only".into(), "1".into()]);
    }
    args
}

/// `execRustDaemonIfSwitched({ version, readOnly })` once `gmaxd` is set:
/// returns only with its refusal; a read-only start passes `--read-only 1`. argv0 is `gmaxd` whatever the file is
/// named, as in `exec_self`: one named `gmax` would otherwise run the CLI.
/// Node refuses off Linux; on Windows, where Node's daemon has no socket,
/// the named binary runs as this process's child, as `exec_self` does.
fn exec_rust_daemon(binary: &str, read_only: bool) -> Result<std::convert::Infallible, String> {
    let place = format!("config.json sets gmaxd to {binary}");
    if !cfg!(any(target_os = "linux", windows)) {
        return Err(format!("{place}, but gmaxd runs only on Linux"));
    }
    if !crate::walk::node_path::is_absolute(binary) {
        return Err(format!("{place}, which is not an absolute path"));
    }
    #[cfg(unix)]
    {
        let c = std::ffi::CString::new(binary).map_err(|e| e.to_string())?;
        // SAFETY: access(2) on a NUL-terminated path.
        if unsafe { libc::access(c.as_ptr(), libc::X_OK) } != 0 {
            return Err(format!("{place}, which is not an executable file"));
        }
    }
    if cfg!(windows) && !Path::new(binary).is_file() {
        return Err(format!("{place}, which is not an executable file"));
    }
    // A read-only start opens no model, so it needs no ONNX Runtime.
    let ort_lib = onnx_runtime_library();
    if !read_only && !Path::new(&ort_lib).exists() {
        return Err(format!("{place}, but ONNX Runtime is missing at {ort_lib}"));
    }
    let mut cmd = crate::sys::process::gmaxd(binary);
    if cfg!(windows) && std::env::var("GMAX_BACKGROUND").as_deref() == Ok("true") {
        crate::sys::process::hide_window(&mut cmd);
    }
    let err = crate::sys::process::exec(cmd.args(serve_args(&ort_lib, read_only)));
    Err(err.to_string())
}

/// With no `gmaxd` key, this binary becomes the daemon, read-only or not
/// (a read-only start, like Node's, needs no ONNX Runtime or models)
/// and on every platform: the same PID, cgroup, environment and stdio. Its argv0 is `gmaxd`, so a binary
/// installed as `gmax` still runs `serve` rather than the CLI. Windows has
/// no exec: the daemon runs as this process's child to its end
/// (`sys::process::exec`), with no console window of its own when started
/// in the background.
fn exec_self(read_only: bool) -> Result<std::convert::Infallible, String> {
    let ort_lib = onnx_runtime_library();
    if !read_only && !Path::new(&ort_lib).exists() {
        return Err(super::index_local::onnx_runtime_missing().unwrap_or_else(|| format!("ONNX Runtime is missing at {ort_lib}")));
    }
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this gmax binary: {e}"))?;
    let mut cmd = crate::sys::process::gmaxd(&exe);
    if cfg!(windows) && std::env::var("GMAX_BACKGROUND").as_deref() == Ok("true") {
        crate::sys::process::hide_window(&mut cmd);
    }
    let err = crate::sys::process::exec(cmd.args(serve_args(&ort_lib, read_only)));
    Err(format!("{}: {err}", exe.display()))
}

/// `sendDaemonCommand({ cmd: "pause", reason }, { timeoutMs: 30_000 })`.
fn pause_for_read_only() -> Value {
    ipc::send(&json!({"cmd": "pause", "reason": "read-only service requested"}), Some(READ_ONLY_PAUSE_TIMEOUT_MS))
}

fn ok(v: &Value) -> bool {
    v.get("ok") == Some(&Value::Bool(true))
}

/// `watch --daemon -b`: nothing when a daemon of this version answers (a
/// read-only request pauses it), a refusal when a unit runs a daemon of
/// another version, a restart when the CLI started it, nothing when a busy
/// daemon holds the PID file, and otherwise a new daemon.
fn background(read_only: bool) -> i32 {
    let start_only = std::env::var("GMAX_DAEMON_START_ONLY").as_deref() == Ok("1");
    // Plugin hooks are implicit starts: quarantine is checked again here, and
    // their launch is never a version-upgrade restart.
    if start_only && ipc::autostart_disabled_reason().is_some() {
        return 0;
    }
    if ipc::is_running(None) {
        if start_only {
            return 0;
        }
        let cli_version = crate::cli::table::version();
        let resp = ipc::send(&json!({"cmd": "ping"}), None);
        let version = resp.get("version");
        if version.and_then(Value::as_str).is_some_and(|v| !v.is_empty() && v == cli_version) {
            if read_only {
                let paused = pause_for_read_only();
                if !ok(&paused) {
                    return uncaught(js_str(paused.get("error")));
                }
            }
            return 0;
        }
        let pid = match resp.get("pid") {
            Some(p @ Value::Number(_)) => js_str(Some(p)),
            _ => js_number(ipc::read_pid().unwrap_or(0) as f64),
        };
        if let Some(unit) = systemd_service_unit(&pid) {
            error(&format!(
                "Daemon version mismatch ({} → {cli_version}); the daemon runs as {}, which holds its limits. Restart it with: {}",
                js_str(version),
                unit.name,
                unit.restart
            ));
            return 2;
        }
        log(&format!("Daemon version mismatch ({} → {cli_version}), restarting...", js_str(version)));
        let ppid = crate::sys::process::parent_pid();
        let shutdown = json!({
            "cmd": "shutdown",
            "reason": "version-mismatch",
            "from_pid": std::process::id(),
            "from_ppid": ppid,
            "from_version": cli_version,
            "from_argv": std::env::args().take(4).collect::<Vec<_>>(),
        });
        let result = restart_daemon(&shutdown, || spawn_daemon_process(read_only).ok().map(|s| s.pid));
        log(&format_restart_result(&result));
        return if result.ok { 0 } else { 1 };
    }
    // The ping failed, but a fresh heartbeat or a live PID in daemon.pid
    // means a daemon too busy to answer; a second one would refuse startup
    // for that PID, so none is spawned unless it is draining.
    let peer = ipc::read_pid();
    let shown = peer.map_or_else(|| "?".to_string(), |p| p.to_string());
    if ipc::heartbeat_fresh() || peer.is_some_and(|p| may_exist(p as f64) && !is_draining(p)) {
        if !read_only {
            if !start_only {
                log(&format!("Daemon PID {shown} is running but busy; not starting another"));
            }
            return 0;
        }
        let paused = pause_for_read_only();
        if !ok(&paused) {
            error(&format!(
                "gmax: daemon PID {shown} is running but did not accept the read-only pause within {}s ({}); nothing was started",
                READ_ONLY_PAUSE_TIMEOUT_MS / 1000,
                js_str(paused.get("error"))
            ));
            return 1;
        }
        log(&format!("Daemon PID {shown} paused for read-only service"));
        return 0;
    }
    match spawn_daemon_process(read_only) {
        Err(message) => {
            error(&format!("Failed to start daemon: {message}"));
            1
        }
        Ok(started) => {
            log(&match started.service {
                Some(service) => format!("Daemon started via {service} (PID: {}; logs: journalctl --user -u {service})", js_number(started.pid)),
                None => format!("Daemon started (PID: {}, log: {})", js_number(started.pid), started.log_file.display()),
            });
            0
        }
    }
}
