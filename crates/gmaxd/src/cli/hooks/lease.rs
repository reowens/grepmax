//! `plugins/grepmax/hooks/watch-lease.js`: a session's watch lease, taken at
//! startup, renewed on activity and released at SessionEnd, over the
//! daemon's 1-line socket protocol. Claude hooks use `~/.gmax`. Droid and OpenCode use the
//! active Gmax home. The lease protocol has its own retry and autostart rules.

use super::input::{Crash, Dir, process_cwd};
use crate::cli::footer::truthy;
use crate::cli::out::js_number;
use crate::walk::node_path;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Read, Write};
use crate::sys::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use crate::sys::ipc::Stream;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SESSION_LEASE_TTL_MS: u64 = 4 * 60 * 60 * 1000;
const SESSION_RENEW_INTERVAL_MS: f64 = (SESSION_LEASE_TTL_MS / 4) as f64;
const LEASE_REPLY_MS: u64 = 400;
const STATE_LOCK_DEADLINE_MS: f64 = 5000.0;

/// `Date.now()`.
fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0)
}

/// `stat.<x>timeMs`: seconds and nanoseconds folded as Node folds them.
fn time_ms(sec: i64, nsec: i64) -> f64 {
    sec as f64 * 1000.0 + nsec as f64 / 1e6
}

fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn errno(e: &std::io::Error) -> Option<i32> {
    e.raw_os_error()
}

/// `~/.gmax` with `~` from `HOME`, as `os.homedir()` reads it.
pub struct Leases {
    gmax: String,
    wait_for_start: bool,
}

impl Leases {
    pub fn from_env() -> Leases {
        Leases::at(&node_path::join(&crate::sys::host::home_dir(), ".gmax"))
    }

    pub fn at(gmax: &str) -> Leases {
        Leases { gmax: gmax.to_string(), wait_for_start: false }
    }

    pub fn active_home() -> Leases {
        Leases { gmax: crate::cli::home::global_root().to_string_lossy().into_owned(), wait_for_start: true }
    }

    fn socket(&self) -> String {
        crate::sys::ipc::address_str(&self.gmax)
    }

    /// `socketIdentity()`. A named pipe has no file to stat, so on Windows
    /// the daemon is told apart by `daemon.pid`, which each daemon writes
    /// anew as it starts listening.
    fn socket_identity(&self) -> Option<String> {
        #[cfg(unix)]
        let md = std::fs::metadata(self.socket()).ok()?;
        #[cfg(windows)]
        let md = std::fs::metadata(node_path::join(&self.gmax, "daemon.pid")).ok()?;
        Some(identity(&md))
    }

    /// `withSessionLeaseState(holder, root, action)`: runs `action` holding
    /// the state file's lock, or without a file when the lease directory
    /// cannot be made. `Ok(false)` when the lock stays held to the deadline.
    fn with_state(&self, holder: &str, root: &str, mut action: impl FnMut(Option<&str>) -> Result<bool, Crash>) -> Result<bool, Crash> {
        let deadline = now_ms() + STATE_LOCK_DEADLINE_MS;
        let key = state_key(holder, root);
        let dir = node_path::join(&self.gmax, "hook-watch-leases");
        let file = node_path::join(&dir, &format!("{key}.json"));
        let lock = node_path::join(&dir, &format!("{key}.lock"));
        loop {
            if std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).is_err() {
                return action(None);
            }
            match std::fs::DirBuilder::new().mode(0o700).create(&lock) {
                Ok(()) => break,
                Err(e) if errno(&e) == Some(libc::EEXIST) => {}
                Err(_) => return action(None),
            }
            reclaim_dead_lock(&lock);
            if now_ms() >= deadline {
                return Ok(false);
            }
            sleep_ms(25);
        }
        let owner = node_path::join(&lock, &std::process::id().to_string());
        let created = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&owner);
        // A crash leaves the lock behind, as Node's uncaught throw skips its `finally`.
        let result = if created.is_ok() { action(Some(&file))? } else { false };
        if std::fs::remove_file(&owner).is_ok() {
            let _ = std::fs::remove_dir(&lock);
        }
        Ok(result)
    }

    /// `ensureSessionLease(input, dir, { allowStart, throttle })`: reuse a
    /// lease-capable daemon; start one only after a definite absent socket.
    pub fn ensure(&self, input: &Value, dir: &Dir, allow_start: bool, throttle: bool) -> Result<bool, Crash> {
        let holder = session_holder(input);
        let root = self.registered_root_for(dir);
        let (Some(holder), Some(root)) = (holder, root) else { return Ok(false) };
        if self.autostart_disabled() {
            return Ok(false);
        }
        self.with_state(&holder, &root, |file| {
            let daemon = self.socket_identity();
            if throttle && lease_renewed_recently(file, daemon.as_deref()) {
                return Ok(true);
            }
            forget(file);
            let renewed_at = now_ms();
            let ok = self.ensure_daemon_lease(input, dir, allow_start)?;
            let current = self.socket_identity();
            if let (true, Some(file), Some(current)) = (ok, file, current.as_deref())
                && daemon.as_deref().is_none_or(|d| d == current)
            {
                let body = json!({"daemon": current, "renewedAt": renewed_at});
                let _ = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(file)
                    .and_then(|mut f| f.write_all(crate::cli::out::json_stringify(&body).as_bytes()));
            }
            Ok(ok)
        })
    }

    /// `ensureDaemonLease(input, dir, allowStart)`.
    fn ensure_daemon_lease(&self, input: &Value, dir: &Dir, allow_start: bool) -> Result<bool, Crash> {
        let started = Instant::now();
        let ping = self.send_once(&json!({"cmd": "ping"}), 500)?;
        if ping.ok {
            if !truthy(ping.resp.get("capabilities").and_then(|c| c.get("watchLeases"))) {
                return Ok(false);
            }
            let elapsed = started.elapsed().as_millis() as u64;
            return self.acquire(input, dir, LEASE_REPLY_MS.saturating_sub(elapsed).max(100));
        }
        // Busy, initializing, denied and timed-out sockets belong to an
        // existing daemon. Never start a writer or replace that process here.
        if !allow_start || !ping.absent {
            return Ok(false);
        }
        if let Dir::Path(cwd) = dir {
            if self.wait_for_start {
                // These hosts have no activity hook to retry after a cold start.
                // Reuse this native executable and wait for lease support.
                let Ok(exe) = std::env::current_exe() else { return Ok(false) };
                spawn_daemon(crate::sys::process::gmax_cli(exe), cwd);
                let ready = self.send_line(&json!({"cmd":"ping"}), 2500)?;
                if truthy(ready.as_ref().and_then(|r| r.pointer("/capabilities/watchLeases")))
                    && !self.autostart_disabled()
                {
                    return self.acquire(input, dir, LEASE_REPLY_MS);
                }
            } else {
                spawn_daemon(std::process::Command::new("gmax"), cwd);
            }
        }
        // A cold daemon takes seconds to answer; later activity takes the lease.
        Ok(false)
    }

    /// `acquireSessionLease(input, dir, deadlineMs)`.
    fn acquire(&self, input: &Value, dir: &Dir, deadline_ms: u64) -> Result<bool, Crash> {
        let (Some(holder), Some(root)) = (session_holder(input), self.registered_root_for(dir)) else { return Ok(false) };
        let cmd = json!({"cmd": "watch", "root": root, "holder": holder, "ttlMs": SESSION_LEASE_TTL_MS});
        Ok(self.send_line(&cmd, deadline_ms)?.is_some())
    }

    /// `releaseSessionLeases(input, dir)`.
    pub fn release(&self, input: &Value, dir: &Dir) -> Result<bool, Crash> {
        let (Some(holder), Some(root)) = (session_holder(input), self.registered_root_for(dir)) else { return Ok(false) };
        self.with_state(&holder, &root, |file| {
            forget(file);
            self.release_daemon_lease(&root, &holder)
        })
    }

    /// `releaseDaemonLease(root, holder)`: only against a daemon that
    /// understands leases, since an older one reads `unwatch` as "stop
    /// watching for everyone".
    fn release_daemon_lease(&self, root: &str, holder: &str) -> Result<bool, Crash> {
        let ping = self.send_line(&json!({"cmd": "ping"}), 1000)?;
        if !truthy(ping.as_ref().and_then(|p| p.get("capabilities")).and_then(|c| c.get("watchLeases"))) {
            return Ok(false);
        }
        Ok(self.send_line(&json!({"cmd": "unwatch", "root": root, "holder": holder}), 1000)?.is_some())
    }

    /// `isAutostartDisabled()`.
    pub fn autostart_disabled(&self) -> bool {
        if crate::storage::ordinary(&self.gmax).is_err()
            || std::env::var("GMAX_HOME").is_ok_and(|h| !h.is_empty() && crate::storage::ordinary(h).is_err())
        {
            return true;
        }
        let env_is = |k: &str| std::env::var(k).as_deref() == Ok("1");
        if env_is("GMAX_NO_AUTOSTART") || env_is("GMAX_NO_DAEMON") || env_is("GMAX_GEMMA_PROFILE") {
            return true;
        }
        if let Some(home) = std::env::var("GMAX_HOME").ok().filter(|h| !h.is_empty())
            && let Ok(raw) = std::fs::read(std::path::Path::new(&home).join("config.json"))
            && let Ok(config) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&raw))
            && config.get("modelTier").and_then(Value::as_str) == Some("gemma2")
        {
            return true;
        }
        marker_present_or_unknown(&node_path::join(&self.gmax, "autostart-disabled"))
            || marker_present_or_unknown(&node_path::join(&self.gmax, "safety-stop.json"))
    }

    /// `registeredRootFor(dir)`: the most specific registered project
    /// containing `dir`, from the raw registry with no realpath.
    pub fn registered_root_for(&self, dir: &Dir) -> Option<String> {
        let Dir::Path(dir) = dir else { return None };
        crate::storage::ordinary(&self.gmax).ok()?;
        let raw = std::fs::read(node_path::join(&self.gmax, "projects.json")).ok()?;
        let projects: Value = serde_json::from_str(&String::from_utf8_lossy(&raw)).ok()?;
        let cwd = process_cwd();
        let resolved = crate::paths::resolve(&cwd, dir);
        if crate::walk::private::blocked(&resolved) {
            return None;
        }
        let mut matches: Vec<_> = projects
            .as_array()?
            .iter()
            .filter_map(|p| Some((p.get("root")?.as_str()?, p.get("status").and_then(Value::as_str))))
            .filter(|(root, _)| is_within(&crate::paths::resolve(&cwd, root), &resolved))
            .collect();
        matches.sort_by_key(|(root, _)| std::cmp::Reverse(root.encode_utf16().count()));
        let &(root, status) = matches.first()?;
        (status != Some("registered") && !crate::walk::private::blocked(root)).then(|| root.to_string())
    }

    /// `sendOnce(cmd, timeoutMs)`.
    fn send_once(&self, cmd: &Value, timeout_ms: u64) -> Result<Sent, Crash> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let refused = |e: &std::io::Error| matches!(errno(e), Some(libc::ENOENT | libc::ECONNREFUSED));
        let mut socket = match Stream::connect(self.socket()) {
            Ok(s) => s,
            Err(e) => return Ok(Sent::failed(refused(&e))),
        };
        if let Err(e) = socket.write_all(format!("{}\n", crate::cli::out::json_stringify(cmd)).as_bytes()) {
            return Ok(Sent::failed(refused(&e)));
        }
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 65536];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(Sent::failed(false));
            }
            let _ = socket.set_read_timeout(Some(left));
            match socket.read(&mut chunk) {
                // No `end` handler: a socket that closes unanswered waits out the timer.
                Ok(0) => {
                    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                    return Ok(Sent::failed(false));
                }
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Ok(Sent::failed(false)),
                Err(e) => return Ok(Sent::failed(refused(&e))),
            }
            let Some(nl) = buf.iter().position(|&b| b == b'\n') else { continue };
            let resp = serde_json::from_str::<Value>(&String::from_utf8_lossy(&buf[..nl])).unwrap_or_else(|_| json!({}));
            if resp.is_null() {
                return Err(Crash("TypeError: Cannot read properties of null (reading 'ok')".into()));
            }
            let ok = resp.get("ok") == Some(&Value::Bool(true));
            let retry = resp.get("error").and_then(Value::as_str) == Some("daemon initializing");
            return Ok(Sent { ok, resp, absent: false, retry });
        }
    }

    /// `sendDaemonLine(cmd, deadlineMs)`: retries while the daemon is still
    /// coming up. `None` for no answer.
    fn send_line(&self, cmd: &Value, deadline_ms: u64) -> Result<Option<Value>, Crash> {
        let deadline = Instant::now() + Duration::from_millis(deadline_ms);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
            if remaining == 0 {
                return Ok(None);
            }
            let result = self.send_once(cmd, remaining.min(2000))?;
            if result.ok {
                return Ok(Some(result.resp));
            }
            if !result.retry {
                return Ok(None);
            }
            sleep_ms(200);
        }
    }
}

/// One `sendOnce` result. `absent` is a definite missing socket.
struct Sent {
    ok: bool,
    resp: Value,
    absent: bool,
    retry: bool,
}

impl Sent {
    fn failed(absent: bool) -> Sent {
        Sent { ok: false, resp: Value::Null, absent, retry: absent }
    }
}

// The lease key compares timestamp strings verbatim. For fractional
// milliseconds the JSON formatter breaks shortest-decimal ties to even
// like JS, whereas Rust Display can choose the higher last digit.
fn socket_ctime_ms(sec: i64, nsec: i64) -> String {
    let ms = time_ms(sec, nsec);
    if ms.fract() == 0.0 {
        js_number(ms)
    } else {
        Value::from(ms).to_string()
    }
}

/// `${stat.dev}:${stat.ino}:${stat.ctimeMs}`.
fn identity(md: &std::fs::Metadata) -> String {
    format!("{}:{}:{}", js_number(md.dev() as f64), js_number(md.ino() as f64), socket_ctime_ms(md.ctime(), md.ctime_nsec()))
}

/// The state file's name: sha256 of `JSON.stringify([holder, root])`.
fn state_key(holder: &str, root: &str) -> String {
    let text = crate::cli::out::json_stringify(&json!([holder, root]));
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The contention branch of `withSessionLeaseState`: only a dead hook's
/// lock is reclaimed, since live hooks finish within the IPC budget.
fn reclaim_dead_lock(lock: &str) {
    let Ok(entries) = std::fs::read_dir(lock) else { return };
    let owners: Vec<String> = entries.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    if owners.is_empty() {
        if let Ok(md) = std::fs::metadata(lock)
            && now_ms() - time_ms(md.mtime(), md.mtime_nsec()) > 30_000.0
        {
            let _ = std::fs::remove_dir(lock);
        }
    } else if owners.len() == 1 && !owners[0].is_empty() && owners[0].bytes().all(|b| b.is_ascii_digit()) {
        // `process.kill` throws ERR_INVALID_ARG_TYPE, not ESRCH, past int32.
        let Some(pid) = owners[0].parse::<f64>().ok().filter(|p| *p <= i32::MAX as f64) else { return };
        let dead = crate::sys::process::kill(pid as i32, 0).is_err_and(|e| crate::sys::process::no_such_process(&e));
        if dead && std::fs::remove_file(node_path::join(lock, &owners[0])).is_ok() {
            let _ = std::fs::remove_dir(lock);
        }
    }
}

/// `leaseRenewedRecently(file, daemon)`.
fn lease_renewed_recently(file: Option<&str>, daemon: Option<&str>) -> bool {
    let (Some(file), Some(daemon)) = (file, daemon) else { return false };
    let Ok(raw) = std::fs::read(file) else { return false };
    let Ok(state) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&raw)) else { return false };
    let Some(renewed_at) = state.get("renewedAt").and_then(Value::as_f64) else { return false };
    let age = now_ms() - renewed_at;
    state.get("daemon").and_then(Value::as_str) == Some(daemon) && renewed_at.is_finite() && age >= 0.0 && age < SESSION_RENEW_INTERVAL_MS
}

/// `forgetSessionLease(file)`.
fn forget(file: Option<&str>) {
    if let Some(file) = file {
        let _ = std::fs::remove_file(file);
    }
}

/// `markerPresentOrUnknown(file)`: anything but ENOENT counts as present.
fn marker_present_or_unknown(file: &str) -> bool {
    match std::fs::symlink_metadata(file) {
        Ok(_) => true,
        Err(e) => errno(&e) != Some(libc::ENOENT),
    }
}

/// `sessionHolder(input)`.
fn session_holder(input: &Value) -> Option<String> {
    input.get("session_id").and_then(Value::as_str).filter(|id| !id.is_empty()).map(|id| format!("session:{id}"))
}

/// `isWithin(root, dir)` of `watch-lease.js`.
fn is_within(root: &str, dir: &str) -> bool {
    let rel = node_path::relative(root, dir);
    rel.is_empty() || (!rel.starts_with("..") && !node_path::is_absolute(&rel))
}

/// `spawn("gmax", ["watch", "--daemon", "-b"], { detached, stdio: "ignore",
/// cwd })` with `GMAX_DAEMON_START_ONLY=1`, not waited on. A failure to
/// start is ignored, as the JS catches it.
fn spawn_daemon(mut cmd: std::process::Command, cwd: &str) {
    use std::process::Stdio;
    cmd.args(["watch", "--daemon", "-b"])
        .current_dir(cwd)
        .env("GMAX_DAEMON_START_ONLY", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::sys::process::detach_session(&mut cmd);
    let _ = cmd.spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_keys_match_node() {
        // node -e 'crypto.createHash("sha256").update(JSON.stringify(k)).digest("hex")'
        assert_eq!(state_key("session:abc", "/r"), "7598e1d0e40c621bbd5102489119d34bd06387c022f8cb1c766f103569dee4b5");
        assert_eq!(state_key("session:a\"b\\c\u{e9}\u{2028}\u{1}", "/tmp/q\u{fc}'x"), "9661f2c06873b3e5efd262e4dead97b74bcf2633e3fe8a5ca317b76ca9f245b4");
    }

    #[test]
    fn times_fold_as_node_does() {
        assert_eq!(socket_ctime_ms(1765400000, 123456789), "1765400000123.4568");
        assert_eq!(socket_ctime_ms(1765400000, 0), "1765400000000");
        assert_eq!(socket_ctime_ms(1797400284, 125_781_250), "1797400284125.7812");
        assert_eq!(socket_ctime_ms(1797400326, 434_906_250), "1797400326434.9062");
    }

    #[test]
    fn within_rejects_a_dotdot_prefixed_name() {
        assert!(is_within("/a", "/a"));
        assert!(is_within("/a", "/a/b"));
        assert!(!is_within("/a", "/b"));
        assert!(!is_within("/a/b", "/a/..b"), "path.relative gives ../..b");
    }

    fn scratch(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("gmaxd-hook-lease-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    }

    #[test]
    fn registered_root_is_the_most_specific_raw_root() {
        let gmax = scratch("roots");
        std::fs::write(
            format!("{gmax}/projects.json"),
            r#"[{"root":"/w/repo"},{"root":"/w/repo/pkg/"},null,{"root":5},"x",{"root":"/w/repo2"}]"#,
        )
        .unwrap();
        let l = Leases::at(&gmax);
        let dir = |p: &str| Dir::Path(p.into());
        assert_eq!(l.registered_root_for(&dir("/w/repo/pkg/a")).as_deref(), Some("/w/repo/pkg/"));
        assert_eq!(l.registered_root_for(&dir("/w/repo/sub")).as_deref(), Some("/w/repo"));
        assert_eq!(l.registered_root_for(&dir("/w/other")), None);
        assert_eq!(l.registered_root_for(&Dir::Other(json!(3))), None);
        std::fs::write(format!("{gmax}/projects.json"), r#"{"root":"/w/repo"}"#).unwrap();
        assert_eq!(l.registered_root_for(&dir("/w/repo")), None);
        let _ = std::fs::remove_dir_all(&gmax);
    }

    #[test]
    fn a_recent_state_needs_the_same_daemon_and_a_number() {
        let gmax = scratch("state");
        let file = format!("{gmax}/s.json");
        let now = now_ms();
        std::fs::write(&file, format!(r#"{{"daemon":"1:2:3","renewedAt":{}}}"#, now - 1000.0)).unwrap();
        assert!(lease_renewed_recently(Some(&file), Some("1:2:3")));
        assert!(!lease_renewed_recently(Some(&file), Some("1:2:4")));
        assert!(!lease_renewed_recently(None, Some("1:2:3")));
        std::fs::write(&file, format!(r#"{{"daemon":"1:2:3","renewedAt":"{now}"}}"#)).unwrap();
        assert!(!lease_renewed_recently(Some(&file), Some("1:2:3")));
        std::fs::write(&file, format!(r#"{{"daemon":"1:2:3","renewedAt":{}}}"#, now + 60_000.0)).unwrap();
        assert!(!lease_renewed_recently(Some(&file), Some("1:2:3")), "a future time is not recent");
        let _ = std::fs::remove_dir_all(&gmax);
    }

    #[test]
    fn a_dead_owners_lock_is_reclaimed_and_a_live_one_kept() {
        let gmax = scratch("lock");
        let lock = format!("{gmax}/k.lock");
        std::fs::create_dir_all(&lock).unwrap();
        std::fs::write(format!("{lock}/99999999"), "").unwrap();
        reclaim_dead_lock(&lock);
        assert!(!std::path::Path::new(&lock).exists());
        std::fs::create_dir_all(&lock).unwrap();
        std::fs::write(format!("{lock}/{}", std::process::id()), "").unwrap();
        reclaim_dead_lock(&lock);
        assert!(std::path::Path::new(&lock).exists());
        let _ = std::fs::remove_dir_all(&gmax);
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn within_on_windows() {
        crate::paths::as_windows(|| {
            assert!(is_within(r"C:\w\repo", r"C:\w\repo\src"));
            assert!(!is_within(r"C:\w\repo", r"D:\w\repo"));
        });
    }
}
