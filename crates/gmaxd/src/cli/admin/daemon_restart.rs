//! Starting and replacing the daemon from the CLI: `spawnDaemonProcess`
//! (`src/lib/utils/daemon-launcher.ts`), `restartDaemon` and
//! `formatRestartResult` (`daemon-restart.ts`), `systemdServiceUnit`
//! (`service-unit.ts`) and the daemon-client checks they use.

use crate::cli::home::global_root;
use crate::cli::ipc;
use crate::cli::out::js_number;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const EXIT_TIMEOUT_MS: u128 = 90_000;
const READY_TIMEOUT_MS: u128 = 60_000;
const POLL_MS: u64 = 200;
const DRAIN_GRACE_MS: f64 = 90_000.0;
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// `daemonProcessMayExist(pid)`: only ESRCH proves absence.
pub fn may_exist(pid: f64) -> bool {
    if !(pid.fract() == 0.0 && pid > 0.0 && pid <= i32::MAX as f64) {
        return true;
    }
    match crate::sys::process::kill(pid as i32, 0) {
        Ok(()) => true,
        Err(e) => !crate::sys::process::no_such_process(&e),
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0)
}

/// `isDaemonDraining(pid)`: a `daemon.draining` marker naming `pid`, at most
/// 90 s old, and the process still there.
pub fn is_draining(pid: i64) -> bool {
    let Ok(text) = std::fs::read_to_string(global_root().join("daemon.draining")) else { return false };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return false };
    if v.get("pid").and_then(Value::as_f64) != Some(pid as f64) {
        return false;
    }
    match v.get("ts").and_then(Value::as_f64) {
        Some(ts) if now_ms() - ts <= DRAIN_GRACE_MS => {}
        _ => return false,
    }
    pid > 0 && pid <= i32::MAX as i64 && crate::sys::process::kill(pid as i32, 0).is_ok()
}

/// A systemd unit whose main process is the daemon.
pub struct ServiceUnit {
    pub name: String,
    pub restart: String,
}

/// `systemdServiceUnit(pid)`: the unit whose own `ExecStart` is `pid`
/// (`SYSTEMD_EXEC_PID` names it), from its cgroup.
pub fn systemd_service_unit(pid: &str) -> Option<ServiceUnit> {
    let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    unit_of(pid, &String::from_utf8_lossy(&environ), &cgroup)
}

fn unit_of(pid: &str, environ: &str, cgroup: &str) -> Option<ServiceUnit> {
    let exec_pid = environ.split('\0').find_map(|e| e.strip_prefix("SYSTEMD_EXEC_PID="))?;
    if exec_pid != pid {
        return None;
    }
    let unified = cgroup.split('\n').find_map(|l| l.strip_prefix("0::"))?;
    let segments: Vec<&str> = unified.split('/').filter(|s| !s.is_empty()).collect();
    let name = segments.last()?;
    if !name.ends_with(".service") {
        return None;
    }
    let user = segments.iter().any(|s| {
        s.strip_prefix("user@").and_then(|r| r.strip_suffix(".service")).is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
    });
    Some(ServiceUnit { name: name.to_string(), restart: format!("systemctl {}restart {name}", if user { "--user " } else { "" }) })
}

/// `openRotatedLog(logPath)`: the parent made, the log moved to `.prev` past
/// 5 MB, then opened for appending.
pub(super) fn open_rotated_log(file: &std::path::Path) -> std::io::Result<std::fs::File> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(file).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let mut prev = file.as_os_str().to_owned();
        prev.push(".prev");
        let _ = std::fs::rename(file, prev);
    }
    std::fs::OpenOptions::new().create(true).append(true).open(file)
}

/// What `spawnDaemonProcess` started.
pub struct Started {
    pub pid: f64,
    pub log_file: PathBuf,
    pub service: Option<&'static str>,
}

/// `spawnDaemonProcess({ readOnly })`: the user unit when installed, else
/// this binary's `gmax watch --daemon` detached in its own session, its
/// output in `logs/daemon.log`. `Err` is the message Node throws.
pub fn spawn_daemon_process(read_only: bool) -> Result<Started, String> {
    if ipc::gemma2_profile() {
        return Err("Gemma profiles run in-process; daemon startup is disabled".into());
    }
    if let Some(denied) = ipc::daemon_start_denied_reason()
        && !read_only
    {
        return Err(format!("gmax: {denied}"));
    }
    let log_file = global_root().join("logs").join("daemon.log");
    if let Some(unit) = ipc::installed_user_service()? {
        if read_only {
            return Err(format!("{unit} owns daemon startup; configure read-only service with the host operator before starting it"));
        }
        let pid = ipc::start_user_service(unit)?;
        return Ok(Started { pid: pid as f64, log_file, service: Some(unit) });
    }
    super::watch::daemon_command(read_only)?;
    let out = open_rotated_log(&log_file).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = crate::sys::process::gmax_cli(exe);
    cmd.args(["watch", "--daemon"]);
    if read_only {
        cmd.arg("--read-only");
    }
    cmd.env("GMAX_BACKGROUND", "true")
        .stdin(std::process::Stdio::null())
        .stdout(out.try_clone().map_err(|e| e.to_string())?)
        .stderr(out);
    crate::sys::process::detach_session(&mut cmd);
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let pid = served_pid(child);
    #[cfg(unix)]
    let pid = child.id();
    Ok(Started { pid: pid as f64, log_file, service: None })
}

/// Windows has no exec: the `watch --daemon` just started runs the daemon
/// (or Node's CLI) as its child and waits on it, so the pid `daemon.pid`
/// names and `ping` answers with is that child's. Waits up to 5 s for it;
/// a launcher that exits first, or never starts one, gives its own pid.
#[cfg(windows)]
fn served_pid(mut launcher: std::process::Child) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(pid) = crate::sys::process::child_of(launcher.id()) {
            return pid;
        }
        if launcher.try_wait().ok().flatten().is_some() || Instant::now() >= deadline {
            return launcher.id();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `restartDaemon`'s result.
#[derive(Default)]
pub struct RestartResult {
    pub ok: bool,
    pub previous_pid: Option<f64>,
    pub stopped_via_ipc: bool,
    pub pid: Option<f64>,
    pub version: Option<String>,
    pub workers: Option<f64>,
    pub worker_threads: Option<f64>,
    pub adopted: bool,
    pub ready_ms: Option<u128>,
    pub error: Option<String>,
}

/// `pidOf(resp)`: a safe positive integer.
fn pid_of(resp: &Value) -> Option<f64> {
    resp.get("pid").and_then(Value::as_f64).filter(|p| p.fract() == 0.0 && *p > 0.0 && *p <= 9_007_199_254_740_991.0)
}

fn ok(resp: &Value) -> bool {
    resp.get("ok") == Some(&Value::Bool(true))
}

/// `restartDaemon(deps)`: the old daemon asked to shut down with `shutdown`
/// and waited for, then 1 successor from `spawn`, unless another caller
/// started one in the gap.
pub fn restart_daemon(shutdown: &Value, read_only: bool, spawn: impl FnOnce() -> Option<f64>) -> RestartResult {
    let ping = |ms: u64| ipc::send(&json!({"cmd": "ping"}), Some(ms));
    let live_from_files = || if ipc::heartbeat_fresh() { ipc::read_pid().map(|p| p as f64) } else { None };
    let sleep = || std::thread::sleep(Duration::from_millis(POLL_MS));
    let mut result = RestartResult::default();

    if let Err(message) = super::watch::daemon_command(read_only) {
        result.error = Some(message);
        return result;
    }
    let first = ping(5000);
    let previous = if ok(&first) { pid_of(&first).or_else(live_from_files) } else { live_from_files() };
    result.previous_pid = previous;
    if ok(&first) && previous.is_none() {
        result.error = Some("a daemon answered but did not name its PID; stop it with `gmax watch stop` first".into());
        return result;
    }

    if let Some(prev) = previous {
        if !ok(&ipc::send(shutdown, Some(10_000))) {
            result.error = Some(format!(
                "the daemon (PID {}) did not acknowledge shutdown; no process was signalled and no replacement was started",
                js_number(prev)
            ));
            return result;
        }
        result.stopped_via_ipc = true;
        let started = Instant::now();
        while may_exist(prev) {
            if started.elapsed().as_millis() >= EXIT_TIMEOUT_MS {
                result.error = Some(format!(
                    "the daemon (PID {}) did not exit within {}s; it is still running and no second daemon was started",
                    js_number(prev),
                    EXIT_TIMEOUT_MS / 1000
                ));
                return result;
            }
            sleep();
        }
    }

    let started_at = Instant::now();
    let gap = ping(2000);
    let mut spawned = None;
    if ok(&gap) && pid_of(&gap) != previous {
        result.adopted = true;
    } else {
        match spawn() {
            Some(pid) => spawned = Some(pid),
            None => {
                result.error = Some("the new daemon could not be spawned".into());
                return result;
            }
        }
    }

    loop {
        let resp = ping(2000);
        let pid = pid_of(&resp);
        if ok(&resp) && pid.is_some() && pid != previous {
            if resp.get("ready") != Some(&Value::Bool(false)) {
                result.pid = pid;
                result.version = resp.get("version").and_then(Value::as_str).map(str::to_string);
                if spawned.is_some() && pid != spawned {
                    result.adopted = true;
                }
                break;
            }
        } else if let Some(child) = spawned
            && !ok(&resp)
            && !may_exist(child)
        {
            result.error = Some(format!("the new daemon (PID {}) exited during startup; see ~/.gmax/logs/daemon.log", js_number(child)));
            return result;
        }
        if started_at.elapsed().as_millis() >= READY_TIMEOUT_MS {
            let which = spawned.map(|p| format!(" (PID {})", js_number(p))).unwrap_or_default();
            result.error = Some(format!("the new daemon did not become ready within {}s{which}", READY_TIMEOUT_MS / 1000));
            result.pid = spawned;
            return result;
        }
        sleep();
    }
    result.ready_ms = Some(started_at.elapsed().as_millis());

    let status = ipc::send(&json!({"cmd": "status"}), None);
    if ok(&status) {
        result.workers = status.get("workers").and_then(Value::as_f64);
        result.worker_threads = status.get("workerThreads").and_then(|t| t.get("value")).and_then(Value::as_f64);
    }
    result.ok = true;
    result
}

/// `formatRestartResult(r)`.
pub fn format_restart_result(r: &RestartResult) -> String {
    let mut lines = vec![];
    if let Some(prev) = r.previous_pid.filter(|_| r.ok) {
        lines.push(format!("Stopped daemon (PID {}).", js_number(prev)));
    } else if r.ok || r.pid.is_some() {
        lines.push("No daemon was running.".into());
    }
    if !r.ok {
        lines.push(format!("Restart failed: {}.", r.error.as_deref().unwrap_or("unknown error")));
        return lines.join("\n");
    }
    let mut parts = vec![format!("PID {}", r.pid.map_or_else(|| "null".into(), js_number))];
    if let Some(v) = r.version.as_deref().filter(|v| !v.is_empty()) {
        parts.push(format!("v{v}"));
    }
    if let Some(t) = r.worker_threads {
        parts.push(format!("{} worker threads", js_number(t)));
    }
    if let Some(w) = r.workers {
        parts.push(format!("{} worker{} running", js_number(w), if w == 1.0 { "" } else { "s" }));
    }
    if let Some(ms) = r.ready_ms {
        // `(ms / 1000).toFixed(1)`: a tie rounds up.
        let tenths = (ms + 50) / 100;
        parts.push(format!("ready in {}.{}s", tenths / 10, tenths % 10));
    }
    let lead = if r.adopted { "Daemon already started by another caller" } else { "Daemon started" };
    lines.push(format!("{lead} ({}).", parts.join(", ")));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_lines_match_node() {
        let r = RestartResult {
            ok: true,
            previous_pid: Some(12.0),
            pid: Some(34.0),
            version: Some("0.26.127".into()),
            workers: Some(1.0),
            worker_threads: Some(2.0),
            ready_ms: Some(1250),
            ..Default::default()
        };
        assert_eq!(format_restart_result(&r), "Stopped daemon (PID 12).\nDaemon started (PID 34, v0.26.127, 2 worker threads, 1 worker running, ready in 1.3s).");
        let failed = RestartResult { pid: Some(9.0), error: Some("the new daemon did not become ready within 60s (PID 9)".into()), ..Default::default() };
        assert_eq!(format_restart_result(&failed), "No daemon was running.\nRestart failed: the new daemon did not become ready within 60s (PID 9).");
        let refused = RestartResult { previous_pid: Some(5.0), error: Some("x".into()), ..Default::default() };
        assert_eq!(format_restart_result(&refused), "Restart failed: x.");
        let adopted = RestartResult { ok: true, pid: Some(7.0), adopted: true, ready_ms: Some(49), ..Default::default() };
        assert_eq!(format_restart_result(&adopted), "No daemon was running.\nDaemon already started by another caller (PID 7, ready in 0.0s).");
    }

    #[test]
    fn units_as_node_reads_them() {
        let user = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/gmax.service\n";
        let u = unit_of("42", "PATH=/usr/bin\0SYSTEMD_EXEC_PID=42\0", user).expect("a user unit");
        assert_eq!((u.name.as_str(), u.restart.as_str()), ("gmax.service", "systemctl --user restart gmax.service"));
        let system = unit_of("42", "SYSTEMD_EXEC_PID=42\0", "0::/system.slice/gmax.service\n").expect("a system unit");
        assert_eq!(system.restart, "systemctl restart gmax.service");
        assert!(unit_of("42", "SYSTEMD_EXEC_PID=7\0", user).is_none(), "a daemon spawned inside another service");
        let scope = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-terminal-1.scope\n";
        assert!(unit_of("42", "SYSTEMD_EXEC_PID=42\0", scope).is_none());
        assert!(unit_of("43", "", "").is_none());
    }
}
