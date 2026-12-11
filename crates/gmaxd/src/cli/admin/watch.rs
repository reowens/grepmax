//! `src/commands/watch.ts`: the startup refusals, then `--daemon` in the
//! foreground. With `gmaxd` set in `config.json` it execs `gmaxd serve` as
//! `execRustDaemonIfSwitched` (`lib/utils/rust-daemon.ts`) does; without it
//! Node's daemon runs. `--daemon -b` (version check, restart, start) and the
//! per-project watcher run in Node.

use super::index_local::{hand_off, onnx_runtime_library};
use super::opt;
use crate::cli::commands::flag;
use crate::cli::home::{global_root, shared_root};
use crate::cli::ipc;
use crate::cli::out::error;
use crate::cli::parse::Invocation;
use crate::cli::store_access::daemon_bypassed;
use serde_json::Value;
use std::path::Path;

pub fn run(inv: &Invocation) -> i32 {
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
    if !daemon || flag(inv, "background") {
        if daemon && opt(inv, "path").is_some_and(|p| !p.is_empty()) {
            error("Error: --daemon watches all projects globally; --path is not allowed with --daemon");
            return 1;
        }
        return hand_off();
    }
    if opt(inv, "path").is_some_and(|p| !p.is_empty()) {
        error("Error: --daemon watches all projects globally; --path is not allowed with --daemon");
        return 1;
    }
    let config = crate::generation::config::read_global_config(&global_root());
    let Some(binary) = config.get("gmaxd").and_then(Value::as_str).filter(|v| !v.trim().is_empty()) else {
        return hand_off();
    };
    match exec_rust_daemon(binary, read_only) {
        Err(message) => {
            error(&format!("gmax: {message}; no daemon was started"));
            2
        }
    }
}

/// The Node package's version, from the `package.json` beside its CLI entry.
fn node_package_version() -> Result<String, String> {
    let entry = std::env::var("GMAX_NODE_ENTRY").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| {
        format!("{}/.local/lib/node_modules/grepmax/dist/bin.js", std::env::var("HOME").unwrap_or_default())
    });
    let file = Path::new(&entry).parent().and_then(Path::parent).map(|d| d.join("package.json")).unwrap_or_default();
    let raw = std::fs::read_to_string(&file).map_err(|e| super::node_fs_error(&e, "open", &file.display().to_string(), None))?;
    let v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    Ok(v.get("version").map(crate::cli::store_access::js_string).unwrap_or_else(|| "undefined".into()))
}

/// `execRustDaemonIfSwitched({ version, readOnly })` once `gmaxd` is set:
/// returns only with its refusal.
fn exec_rust_daemon(binary: &str, read_only: bool) -> Result<std::convert::Infallible, String> {
    use std::os::unix::process::CommandExt;
    let place = format!("config.json sets gmaxd to {binary}");
    if !cfg!(target_os = "linux") {
        return Err(format!("{place}, but gmaxd runs only on Linux"));
    }
    if read_only {
        return Err(format!(
            "{place}, and gmaxd has no read-only start; remove gmaxd from config.json to start Node's read-only daemon"
        ));
    }
    if !binary.starts_with('/') {
        return Err(format!("{place}, which is not an absolute path"));
    }
    let c = std::ffi::CString::new(binary).map_err(|e| e.to_string())?;
    // SAFETY: access(2) on a NUL-terminated path.
    if unsafe { libc::access(c.as_ptr(), libc::X_OK) } != 0 {
        return Err(format!("{place}, which is not an executable file"));
    }
    let ort_lib = onnx_runtime_library();
    if !Path::new(&ort_lib).exists() {
        return Err(format!("{place}, but ONNX Runtime is missing at {ort_lib}"));
    }
    let version = node_package_version()?;
    let root = global_root();
    let path = |p: std::path::PathBuf| p.display().to_string();
    let err = std::process::Command::new(binary)
        .arg0(binary)
        .args(["serve", "--store", &path(root.join("lancedb")), "--socket", &path(ipc::socket_path())])
        .args(["--models", &path(shared_root().join("models")), "--ort-lib", &ort_lib])
        .args(["--meta", &path(root.join("cache").join("meta.lmdb")), "--control", "1", "--daemon-version", &version])
        .exec();
    Err(err.to_string())
}
