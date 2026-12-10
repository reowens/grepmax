//! The home's daemon control state, as Node's `Daemon.start()` and
//! `shutdown()` keep it (`daemon.ts` steps 1, 3 and 9): `daemon.pid` and
//! `daemon.draining` checked before anything opens (`assertStartupAvailable`),
//! the exclusive `daemon.lock` (proper-lockfile 4.1.2's `lock(file,
//! { retries: 0, stale: 120_000 })`, its `daemon.lock.lock` mtime refreshed
//! every 60 s), the socket made 0600 and `daemon.pid` written after it
//! listens, `daemon.lock`'s mtime refreshed every 60 s as the heartbeat does,
//! and at shutdown the draining marker written before the socket, the pid and
//! the lock go, then cleared once the drain ends.
//!
//! `serve --control 1` turns this on, as the CLI's launcher passes it; the
//! fixture replays and harnesses on side sockets run without it. With it the
//! daemon also keeps proper-lockfile's lock fresh and reacts to a
//! compromised lock as Node's `onCompromised` does ([`keeper`]), shuts down
//! when idle ([`idle`]) and rotates `logs/daemon.log` on each heartbeat
//! ([`log_rotate`]).

pub mod idle;
mod keeper;
pub mod log_rotate;

use anyhow::{Result, bail};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::lease::lock::{acquire, lock_path, set_times};
use crate::lease::now_ms;

/// `stale` in the daemon's `lockfile.lock` options.
const LOCK_STALE_MS: i64 = 120_000;
/// proper-lockfile's `update`, `stale / 2`, and `HEARTBEAT_INTERVAL_MS`.
const REFRESH_MS: u64 = 60_000;
/// `DRAIN_GRACE_MS` in `daemon-client.ts`.
const DRAIN_GRACE_MS: i64 = 90_000;
/// `onCompromised`'s `setTimeout(() => process.exit(1), 10_000)`.
const COMPROMISED_EXIT_MS: u64 = 10_000;
const COMPROMISED_LINE: &str = "[daemon] Lock compromised \u{2014} another daemon took over. Shutting down.";

/// The version `ping` answers when the launcher passed `--daemon-version`.
static VERSION: OnceLock<String> = OnceLock::new();

pub fn set_version(v: String) {
    let _ = VERSION.set(v);
}

pub fn version() -> Option<&'static str> {
    VERSION.get().map(String::as_str)
}

/// The paths `PATHS` gives these markers in a home.
pub struct Paths {
    pub home: PathBuf,
    pub socket: PathBuf,
    pub pid: PathBuf,
    pub lock: PathBuf,
    pub draining: PathBuf,
}

impl Paths {
    pub fn new(home: &Path, socket: &Path) -> Paths {
        Paths {
            home: home.to_path_buf(),
            socket: socket.to_path_buf(),
            pid: home.join("daemon.pid"),
            lock: home.join("daemon.lock"),
            draining: home.join("daemon.draining"),
        }
    }
}

pub struct Control {
    paths: Paths,
    lock_dir: PathBuf,
    /// `ownsControlState`.
    owned: Arc<AtomicBool>,
    /// Set once `onCompromised` ran: the main loop shuts down.
    compromised: Arc<AtomicBool>,
    listening: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    refresher: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

pub enum Start {
    Owned(Control),
    /// ELOCKED: "Another daemon is already running", which exits 0.
    Locked,
}

impl Control {
    /// Steps 1's preflight and lock: the markers, the home made 0700, the
    /// lock taken, the markers checked again under it.
    pub fn acquire(paths: Paths) -> Result<Start> {
        assert_startup_available(&paths)?;
        std::fs::create_dir_all(&paths.home)?;
        set_mode(&paths.home, 0o700)?;
        std::fs::OpenOptions::new().create(true).append(true).open(&paths.lock)?;
        let lock_dir = lock_path(&std::fs::canonicalize(&paths.lock)?);
        if !acquire(&lock_dir, LOCK_STALE_MS)? {
            return Ok(Start::Locked);
        }
        let keeper = match keeper::Keeper::new(lock_dir.clone(), LOCK_STALE_MS) {
            Ok(k) => k,
            Err(e) => {
                let _ = std::fs::remove_dir(&lock_dir);
                return Err(e.into());
            }
        };
        let control = Control {
            paths,
            lock_dir,
            owned: Arc::new(AtomicBool::new(true)),
            compromised: Arc::new(AtomicBool::new(false)),
            listening: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            refresher: std::sync::Mutex::new(None),
        };
        // The previous owner releases its lock before its drain ends.
        assert_startup_available(&control.paths)?;
        control.start_refresher(keeper, REFRESH_MS);
        Ok(Start::Owned(control))
    }

    /// proper-lockfile's update timer on the lock directory (`update` ms
    /// after the lock, then after each update, or 1 s after a failure to
    /// retry), and the heartbeat's `daemon.lock` mtime every `update` ms once
    /// the socket listens.
    fn start_refresher(&self, mut keeper: keeper::Keeper, update: u64) {
        let (lock, listening, stop, owned, compromised) = (
            self.paths.lock.clone(),
            self.listening.clone(),
            self.stop.clone(),
            self.owned.clone(),
            self.compromised.clone(),
        );
        let handle = std::thread::spawn(move || {
            let tick = update.min(250);
            let (mut delay, mut waited, mut beat) = (update, 0, 0);
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(tick));
                waited += tick;
                beat += tick;
                if beat >= update {
                    beat = 0;
                    if listening.load(Ordering::SeqCst) {
                        let _ = set_times(&lock, now_ms());
                    }
                }
                if waited < delay {
                    continue;
                }
                waited = 0;
                match keeper.update() {
                    keeper::Step::Updated => delay = update,
                    keeper::Step::Retry => delay = keeper::RETRY_MS,
                    keeper::Step::Compromised(_) => {
                        on_compromised(&owned, &compromised);
                        return;
                    }
                }
            }
        });
        *self.refresher.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    /// Whether this daemon still owns the home's control state: false after
    /// its lock was compromised, so its shutdown writes no draining marker
    /// and leaves `daemon.pid`, the lock and the watcher store's daemon entry
    /// to their new owner.
    pub fn owns(&self) -> bool {
        self.owned.load(Ordering::SeqCst)
    }

    /// Whether the lock was compromised: the daemon shuts down, then exits 0.
    pub fn compromised(&self) -> bool {
        self.compromised.load(Ordering::SeqCst)
    }

    /// The heartbeat's `rotateLogFds(path.join(PATHS.logsDir, "daemon.log"))`.
    pub fn rotate_logs(&self) {
        log_rotate::rotate_log_fds(&log_rotate::daemon_log(&self.paths.home));
    }

    /// Steps 2 and 3 after `listen`: the socket 0600, then `daemon.pid`
    /// through a temp file and a rename.
    pub fn listening(&self) -> Result<()> {
        set_mode(&self.paths.socket, 0o600)?;
        let pid = std::process::id();
        let mut temp = self.paths.pid.as_os_str().to_owned();
        temp.push(format!(".tmp-{pid}"));
        std::fs::write(&temp, pid.to_string())?;
        std::fs::rename(&temp, &self.paths.pid)?;
        self.listening.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Shutdown's start: the draining marker, then the socket and the pid
    /// gone, then the lock released.
    pub fn begin_shutdown(&self) {
        if !self.owned.load(Ordering::SeqCst) {
            return;
        }
        let marker = format!("{{\"pid\":{},\"ts\":{}}}", std::process::id(), now_ms());
        let _ = std::fs::create_dir_all(&self.paths.home);
        let _ = std::fs::write(&self.paths.draining, marker);
        self.release();
    }

    fn release(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.refresher.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = h.join();
        }
        let _ = std::fs::remove_file(&self.paths.socket);
        let _ = std::fs::remove_file(&self.paths.pid);
        // A lock found compromised meanwhile is not ours to remove.
        if self.compromised() {
            return;
        }
        if let Err(e) = std::fs::remove_dir(&self.lock_dir) {
            if e.kind() != io::ErrorKind::NotFound {
                eprintln!("[daemon] could not release {}: {e}", self.lock_dir.display());
            }
        }
    }

    /// Shutdown's end: the drain is over, so the marker goes.
    pub fn finish(&self) {
        if self.owned.swap(false, Ordering::SeqCst) {
            let _ = std::fs::remove_file(&self.paths.draining);
        }
    }
}

impl Drop for Control {
    /// A start that fails after the lock leaves no marker behind, as Node's
    /// failed start runs `shutdown()`.
    fn drop(&mut self) {
        if self.owned.load(Ordering::SeqCst) {
            self.begin_shutdown();
            self.finish();
        }
    }
}

/// `onCompromised`: the control state is no longer ours, the line, a forced
/// exit 1 after 10 s, and shutdown (the main loop sees the flag).
fn on_compromised(owned: &AtomicBool, compromised: &AtomicBool) {
    owned.store(false, Ordering::SeqCst);
    eprintln!("{COMPROMISED_LINE}");
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(COMPROMISED_EXIT_MS));
        std::process::exit(1);
    });
    compromised.store(true, Ordering::SeqCst);
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

fn process_may_exist(pid: i64) -> Result<bool, io::Error> {
    if pid <= 0 || pid > i64::from(i32::MAX) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    if unsafe { libc::kill(pid as libc::pid_t, 0) } == 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::ESRCH) { Ok(false) } else { Err(e) }
}

/// `isDaemonDraining(pid)`: a marker naming that pid, at most 90 s old,
/// and the process still there.
fn is_draining(paths: &Paths, pid: i64) -> bool {
    let Ok(text) = std::fs::read_to_string(&paths.draining) else { return false };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return false };
    if v.get("pid").and_then(serde_json::Value::as_f64) != Some(pid as f64) {
        return false;
    }
    let Some(ts) = v.get("ts").and_then(serde_json::Value::as_f64) else { return false };
    if now_ms() as f64 - ts > DRAIN_GRACE_MS as f64 {
        return false;
    }
    process_may_exist(pid).unwrap_or(true)
}

/// `waitForDaemonDrain`: polls every 100 ms up to 90 s for the exit.
fn wait_for_exit(pid: i64) -> bool {
    let deadline = now_ms() + DRAIN_GRACE_MS;
    while now_ms() < deadline {
        if matches!(process_may_exist(pid), Ok(false)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// `probeDaemonSocket() === "absent"`: no socket, or a refused connection.
fn socket_absent(socket: &Path) -> bool {
    match std::os::unix::net::UnixStream::connect(socket) {
        Ok(_) => false,
        Err(e) => matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused),
    }
}

/// `ProcessManager.assertStartupAvailable`: home-local arbitration only.
pub fn assert_startup_available(paths: &Paths) -> Result<()> {
    for (file, json) in [(&paths.pid, false), (&paths.draining, true)] {
        let refused = || anyhow::anyhow!("Cannot verify daemon marker {}; startup refused", file.display());
        let meta = match std::fs::symlink_metadata(file) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(refused()),
        };
        if !meta.is_file() {
            return Err(refused());
        }
        let Ok(text) = std::fs::read_to_string(file) else { return Err(refused()) };
        let text = text.trim();
        let pid = if json {
            serde_json::from_str::<serde_json::Value>(text)
                .ok()
                .and_then(|v| v.get("pid").and_then(serde_json::Value::as_f64))
                .filter(|p| p.fract() == 0.0 && *p > 0.0 && *p <= 9_007_199_254_740_991.0)
                .map(|p| p as i64)
        } else if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
            text.parse::<i64>().ok().filter(|p| *p > 0)
        } else {
            None
        };
        let Some(pid) = pid else {
            // An empty or unparsable pid marker is set aside only when
            // nothing answers on the socket.
            if !json && socket_absent(&paths.socket) {
                let mut target = file.as_os_str().to_owned();
                target.push(format!(".unverified-{}", now_ms()));
                if std::fs::rename(file, &target).is_ok() {
                    eprintln!(
                        "[daemon] Set aside unverifiable marker {} as {}; no daemon answers on the socket",
                        file.display(),
                        PathBuf::from(target).display()
                    );
                    continue;
                }
            }
            return Err(refused());
        };
        if pid == i64::from(std::process::id()) {
            continue;
        }
        match process_may_exist(pid) {
            Ok(false) => continue,
            Ok(true) => {}
            Err(_) => bail!("Cannot verify daemon PID {pid}; startup refused"),
        }
        if is_draining(paths, pid) && wait_for_exit(pid) {
            continue;
        }
        bail!(
            "Daemon PID {pid} still exists for this Gmax home; startup refused. Request shutdown through its socket and wait for exit."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
