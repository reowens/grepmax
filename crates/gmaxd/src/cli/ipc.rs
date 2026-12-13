//! `daemon-client.ts`, `daemon-launcher.ts`'s `spawnDaemon`,
//! `service-startup.ts` and `autostart.ts`: 1 JSON line to the daemon's
//! socket and 1 back, or a stream of lines ending in `done`.

use super::home::{global_root, shared_root};
use super::{out, store_access};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use crate::sys::ipc::Stream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const DEFAULT_TIMEOUT_MS: u64 = 5000;
const READY_TIMEOUT_MS: u64 = 30_000;
const READY_POLL_MS: u64 = 200;
const HEARTBEAT_FRESH_MS: u128 = 150_000;
const STREAMING_TIMEOUT_MS: u64 = 10 * 60 * 1000;
const USER_UNIT: &str = "gmax.service";

pub fn socket_path() -> PathBuf {
    global_root().join("daemon.sock")
}

/// Node's `err.code` for an I/O error.
pub fn errno_name(e: &std::io::Error) -> String {
    let code = match e.raw_os_error() {
        Some(libc::ENOENT) => "ENOENT",
        Some(libc::ECONNREFUSED) => "ECONNREFUSED",
        Some(libc::EACCES) => "EACCES",
        Some(libc::EPERM) => "EPERM",
        Some(libc::EROFS) => "EROFS",
        Some(libc::ECONNRESET) => "ECONNRESET",
        Some(libc::EPIPE) => "EPIPE",
        Some(libc::ENOTSOCK) => "ENOTSOCK",
        Some(libc::ETIMEDOUT) => "ETIMEDOUT",
        Some(libc::EAGAIN) => "EAGAIN",
        // std refuses a socket path too long for sockaddr_un before connecting;
        // libuv's connect fails with EINVAL.
        None if e.kind() == std::io::ErrorKind::InvalidInput && e.to_string().contains("SUN_LEN") => "EINVAL",
        _ => return e.to_string(),
    };
    code.into()
}

fn fail(error: &str) -> Value {
    json!({"ok": false, "error": error})
}

fn timed_out(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

/// `sendDaemonCommand`: the response, or `{ok: false, error}`.
pub fn send(cmd: &Value, timeout_ms: Option<u64>) -> Value {
    send_until(cmd, timeout_ms, None)
}

/// `sendDaemonCommand(cmd, {timeoutMs, signal})`: `aborted` is the signal,
/// read before connecting and every 20 ms while the reply is awaited; once
/// it holds, the socket is closed and the answer is `aborted`.
pub fn send_until(cmd: &Value, timeout_ms: Option<u64>, aborted: Option<&dyn Fn() -> bool>) -> Value {
    let stop = || aborted.is_some_and(|a| a());
    if stop() {
        return fail("aborted");
    }
    let timeout = Duration::from_millis(timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS));
    let deadline = Instant::now() + timeout;
    let mut socket = match Stream::connect(socket_path()) {
        Ok(s) => s,
        Err(e) => return fail(&errno_name(&e)),
    };
    if let Err(e) = socket.write_all(format!("{}\n", super::js_json::finish(cmd.to_string())).as_bytes()) {
        return fail(&errno_name(&e));
    }
    let mut buf: Vec<u8> = vec![];
    let mut chunk = [0u8; 65536];
    loop {
        if stop() {
            return fail("aborted");
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return fail("timeout");
        }
        let wait = if aborted.is_some() { left.min(Duration::from_millis(20)) } else { left };
        let _ = socket.set_read_timeout(Some(wait));
        match std::io::Read::read(&mut socket, &mut chunk) {
            Ok(0) => return fail("connection closed"),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(nl) = buf.iter().position(|&b| b == b'\n') {
                    return serde_json::from_slice(&buf[..nl]).unwrap_or_else(|_| fail("invalid response"));
                }
            }
            Err(e) if timed_out(&e) && wait < left => {}
            Err(e) if timed_out(&e) => return fail("timeout"),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return fail(&errno_name(&e)),
        }
    }
}

fn ok(v: &Value) -> bool {
    v.get("ok") == Some(&Value::Bool(true))
}

/// `isDaemonRunning`.
pub fn is_running(timeout_ms: Option<u64>) -> bool {
    ok(&send(&json!({"cmd": "ping"}), Some(timeout_ms.unwrap_or(2000))))
}

/// `isDaemonReady`: a ping that is not `ready: false`.
pub fn is_ready() -> bool {
    let r = send(&json!({"cmd": "ping"}), Some(2000));
    ok(&r) && r.get("ready") != Some(&Value::Bool(false))
}

fn process_alive(pid: i64) -> bool {
    pid > 0 && pid <= i32::MAX as i64 && crate::sys::process::kill(pid as i32, 0).is_ok()
}

/// `readDaemonPid`.
pub fn read_pid() -> Option<i64> {
    let raw = std::fs::read_to_string(global_root().join("daemon.pid")).ok()?;
    parse_int(raw.trim()).filter(|p| *p > 0)
}

/// `parseInt(s, 10)`: leading digits after an optional sign.
fn parse_int(s: &str) -> Option<i64> {
    let (neg, rest) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let n: i64 = digits.parse().ok()?;
    Some(if neg { -n } else { n })
}

/// `isDaemonHeartbeatFresh`.
pub fn heartbeat_fresh() -> bool {
    let Ok(md) = std::fs::metadata(global_root().join("daemon.lock")) else { return false };
    let Ok(age) = md.modified().map(|m| m.elapsed().unwrap_or_default()) else { return false };
    if age.as_millis() >= HEARTBEAT_FRESH_MS {
        return false;
    }
    read_pid().is_some_and(process_alive)
}

/// `isGemma2Profile(PATHS.globalRoot)`.
pub fn gemma2_profile() -> bool {
    if std::env::var("GMAX_GEMMA_PROFILE").as_deref() == Ok("1") {
        return true;
    }
    std::fs::read_to_string(global_root().join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .is_some_and(|c| c.get("modelTier").and_then(Value::as_str) == Some("gemma2"))
}

/// `safetyStopReason()`.
pub fn safety_stop_reason() -> Option<String> {
    let file = shared_root().join("safety-stop.json");
    let md = match std::fs::symlink_metadata(&file) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return None,
        Err(_) => return Some("unreadable safety stop".into()),
    };
    if !md.is_file() || md.len() > 8192 {
        return Some("unverified safety stop".into());
    }
    let Ok(raw) = std::fs::read_to_string(&file) else { return Some("unreadable safety stop".into()) };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else { return Some("unreadable safety stop".into()) };
    let reason = v.get("reason").and_then(Value::as_str).unwrap_or("");
    let at_ok = v.get("at").and_then(Value::as_f64).is_some_and(f64::is_finite);
    if v.get("schemaVersion").and_then(Value::as_f64) != Some(1.0) || !at_ok || reason.trim().is_empty() {
        return Some("unverified safety stop".into());
    }
    let units: Vec<u16> = reason.replace(['\r', '\n', '\t'], " ").encode_utf16().take(512).collect();
    Some(String::from_utf16_lossy(&units))
}

fn secondary_store() -> bool {
    std::env::var("GMAX_SECONDARY_STORE").as_deref() == Ok("1")
}

/// `autostartDisabledReason()`.
pub fn autostart_disabled_reason() -> Option<&'static str> {
    if std::env::var("GMAX_NO_AUTOSTART").as_deref() == Ok("1") {
        return Some("env");
    }
    quarantine_reason()
}

/// `autostartDisabledReason({ quarantineOnly: true })` in a secondary store:
/// every reason but the store's own `GMAX_NO_AUTOSTART`.
fn quarantine_reason() -> Option<&'static str> {
    if safety_stop_reason().is_some() {
        return Some("safety");
    }
    let mut markers = vec![global_root().join("autostart-disabled")];
    let shared = shared_root().join("autostart-disabled");
    if !markers.contains(&shared) {
        markers.push(shared);
    }
    for m in markers {
        match std::fs::symlink_metadata(&m) {
            Ok(_) => return Some("file"),
            Err(e) if e.kind() != ErrorKind::NotFound => return Some("file"),
            Err(_) => {}
        }
    }
    gemma2_profile().then_some("profile")
}

/// `daemonStartDeniedReason()`. A secondary store's own
/// `GMAX_NO_AUTOSTART` (`home::select`) keeps daemons away but is not a
/// quarantine of in-process work.
pub fn daemon_start_denied_reason() -> Option<String> {
    if let Some(s) = safety_stop_reason() {
        return Some(format!("host safety stop: {s}"));
    }
    let reason = if secondary_store() { quarantine_reason() } else { autostart_disabled_reason() };
    match reason {
        Some(r) if r != "profile" => Some("daemon startup is quarantined".into()),
        _ => None,
    }
}

/// `installedUserDaemonService()`. `Err` is its refusal.
pub fn installed_user_service() -> Result<Option<&'static str>, String> {
    let home = PathBuf::from(crate::sys::host::home_dir());
    if !cfg!(target_os = "linux") || global_root() != home.join(".gmax") || std::env::var("GMAX_SECONDARY_STORE").as_deref() == Ok("1") {
        return Ok(None);
    }
    let config_home = std::env::var("XDG_CONFIG_HOME").ok().filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    if !config_home.is_absolute() {
        return Err("Cannot verify Gmax user service: XDG_CONFIG_HOME must be absolute".into());
    }
    match std::fs::symlink_metadata(config_home.join("systemd/user").join(USER_UNIT)) {
        Ok(_) => Ok(Some(USER_UNIT)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(format!("Cannot verify {USER_UNIT}; refusing standalone startup")),
    }
}

fn systemctl(args: &[&str]) -> Result<String, String> {
    let mut child = std::process::Command::new("systemctl")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn systemctl {}", errno_name(&e)))?;
    let deadline = Instant::now() + Duration::from_millis(5000);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Command failed: systemctl {}", args.join(" ")));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!("Command failed: systemctl {}\n{}", args.join(" "), String::from_utf8_lossy(&output.stderr)));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `startUserDaemonService(name)`.
pub fn start_user_service(name: &str) -> Result<i64, String> {
    let attempt = || -> Result<i64, String> {
        systemctl(&["--user", "--no-ask-password", "start", "--job-mode=fail", name])?;
        let pid = systemctl(&["--user", "show", "--property=MainPID", "--value", name])?;
        let trimmed = pid.trim();
        let pid: f64 = if trimmed.is_empty() { 0.0 } else { trimmed.parse().unwrap_or(f64::NAN) };
        if !(pid.fract() == 0.0 && pid > 0.0 && pid < 9.007e15) {
            return Err("the service has no running MainPID".into());
        }
        Ok(pid as i64)
    };
    attempt().map_err(|mut message| {
        if let Ok(state) = systemctl(&["--user", "show", "--property=ActiveState", "--value", name])
            && state.trim() == "deactivating"
        {
            message = format!("{name} is stopping; a start would cancel that stop");
        }
        format!("Failed to start {name}: {message}; no standalone daemon was started. Inspect: systemctl --user status {name}")
    })
}

/// `spawnDaemon()`: the user service when installed, else `gmax watch
/// --daemon -b` detached with its output in `logs/daemon.log`.
pub fn spawn_daemon() -> Result<Option<i64>, String> {
    // On Windows the daemon cannot bind its socket yet (`sys::ipc`), so a
    // spawn would only be waited on; callers go on as with no daemon.
    if cfg!(windows) || gemma2_profile() || secondary_store() || daemon_start_denied_reason().is_some() {
        return Ok(None);
    }
    if let Some(unit) = installed_user_service()? {
        return start_user_service(unit).map(Some);
    }
    let spawn = || -> Result<i64, String> {
        let logs = global_root().join("logs");
        std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
        let log = std::fs::OpenOptions::new().create(true).append(true).open(logs.join("daemon.log")).map_err(|e| e.to_string())?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = crate::sys::process::gmax_cli(exe);
        cmd.args(["watch", "--daemon", "-b"])
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log);
        crate::sys::process::detach_group(&mut cmd);
        let child = cmd.spawn().map_err(|e| e.to_string())?;
        Ok(child.id() as i64)
    };
    match spawn() {
        Ok(pid) => Ok(Some(pid)),
        Err(msg) => {
            out::error(&format!("[daemon-launcher] Failed to spawn daemon: {msg}"));
            Ok(None)
        }
    }
}

/// `ensureDaemonRunning()`. `Err` is a startup refusal Node would throw.
pub fn ensure_daemon_running() -> Result<bool, String> {
    if gemma2_profile() {
        return Ok(false);
    }
    if is_ready() {
        return Ok(true);
    }
    if !is_running(None) {
        if autostart_disabled_reason().is_some() || store_access::daemon_bypassed() {
            return Ok(false);
        }
        if let Some(denied) = store_access::store_write_denied_notice() {
            store_access::warn_store_write_denied_once(&denied);
            return Ok(false);
        }
        if spawn_daemon()?.is_none() {
            return Ok(false);
        }
    }
    let deadline = Instant::now() + Duration::from_millis(READY_TIMEOUT_MS);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(READY_POLL_MS));
        if is_ready() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `sendStreamingCommand`: progress lines go to `on_progress`, heartbeats
/// reset the watchdog, `done` ends it. `Err` carries Node's error message.
pub fn send_streaming(cmd: &Value, mut on_progress: impl FnMut(&Value), timeout_ms: Option<u64>) -> Result<Value, String> {
    let timeout = Duration::from_millis(timeout_ms.unwrap_or(STREAMING_TIMEOUT_MS));
    let socket = Stream::connect(socket_path()).map_err(|e| errno_name(&e))?;
    (&socket).write_all(format!("{}\n", super::js_json::finish(cmd.to_string())).as_bytes()).map_err(|e| errno_name(&e))?;
    socket.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(&socket);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => return Err("connection closed before done".into()),
            Ok(_) => {}
            Err(e) if timed_out(&e) => return Err("streaming command timed out".into()),
            Err(e) => return Err(errno_name(&e)),
        }
        if line.last() != Some(&b'\n') {
            return Err("connection closed before done".into());
        }
        let text = &line[..line.len() - 1];
        let Ok(msg) = serde_json::from_slice::<Value>(text) else {
            let shown: String = String::from_utf8_lossy(text).chars().take(200).collect();
            out::stderr(&format!("[daemon-client] Malformed response line: {shown}\n"));
            continue;
        };
        match msg.get("type").and_then(Value::as_str) {
            Some("done") => return Ok(msg),
            Some("progress") => on_progress(&msg),
            Some("heartbeat") => {}
            _ if msg.get("ok") == Some(&Value::Bool(false)) => {
                return Err(msg.get("error").and_then(Value::as_str).unwrap_or("daemon command failed").to_string());
            }
            _ => {}
        }
    }
}
