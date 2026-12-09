//! Owner liveness, ported from `defaultProbeOwner` and `probeProcessOwner`
//! in `src/lib/store/store-lease.ts`. Start times come from the same
//! `ps -p <pid> -o lstart=` call Node makes, so a marker one side writes
//! probes as `same` from the other.

use super::Owner;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeResult {
    Same,
    Dead,
    Reused,
    Unknown,
}

/// `OwnerProbeDeps`: a signal-0 check that returns the errno it failed with,
/// and a start-time lookup that is `None` when the lookup itself failed.
pub struct ProbeDeps {
    pub signal: Box<dyn Fn(f64) -> Result<(), Errno> + Send + Sync>,
    pub process_start_of: Box<dyn Fn(f64) -> Option<String> + Send + Sync>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Errno {
    Esrch,
    Eperm,
    Other,
}

pub fn default_deps() -> ProbeDeps {
    ProbeDeps { signal: Box::new(signal0), process_start_of: Box::new(|pid| ps_lstart(pid).ok()) }
}

/// `process.kill(pid, 0)`. Node refuses a pid that is not an integer before
/// any syscall (an `ERR_INVALID_ARG_TYPE`-style code), which reads as unknown.
fn signal0(pid: f64) -> Result<(), Errno> {
    if pid.fract() != 0.0 || pid < i32::MIN as f64 || pid > i32::MAX as f64 {
        return Err(Errno::Other);
    }
    if unsafe { libc::kill(pid as i32, 0) } == 0 {
        return Ok(());
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => Err(Errno::Esrch),
        Some(libc::EPERM) => Err(Errno::Eperm),
        _ => Err(Errno::Other),
    }
}

/// `execFileSync("ps", ["-p", pid, "-o", "lstart="], { timeout: 1000 }).trim()`.
/// A nonzero exit or a timeout is an error, as `execFileSync` throws.
pub fn ps_lstart(pid: f64) -> Result<String, ()> {
    let mut child = Command::new("ps")
        .args(["-p", &format_pid(pid), "-o", "lstart="])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ())?;
    let deadline = std::time::Instant::now() + Duration::from_millis(1000);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = child.wait_with_output().map_err(|_| ())?;
                if !status.success() {
                    return Err(());
                }
                return Ok(js_trim(&String::from_utf8_lossy(&out.stdout)).to_string());
            }
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(());
            }
        }
    }
}

/// `String(pid)` for the integers a pid holds.
pub fn format_pid(pid: f64) -> String {
    if pid.fract() == 0.0 && pid.abs() < 1e21 { format!("{}", pid as i64) } else { format!("{pid}") }
}

/// `String.prototype.trim`: JS whitespace and line terminators.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

static OWN_START: OnceLock<String> = OnceLock::new();
static PROCESS_T0: OnceLock<std::time::SystemTime> = OnceLock::new();

/// Marks this process's start for the `pid:<pid>:started:<ms>` fallback.
pub fn note_process_start() {
    PROCESS_T0.get_or_init(std::time::SystemTime::now);
}

/// `currentProcessStart`: `ps` lstart, cached for this process, else the
/// fallback string Node writes when `ps` cannot answer.
pub fn current_process_start(pid: f64) -> String {
    let own = pid == std::process::id() as f64;
    if own {
        if let Some(s) = OWN_START.get() {
            return s.clone();
        }
    }
    let value = ps_lstart(pid).unwrap_or_else(|_| {
        note_process_start();
        let t0 = PROCESS_T0.get().copied().unwrap_or_else(std::time::SystemTime::now);
        let ms = t0.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        format!("pid:{}:started:{ms}", format_pid(pid))
    });
    if own {
        return OWN_START.get_or_init(|| value).clone();
    }
    value
}

pub fn probe_owner(owner: &Owner, deps: &ProbeDeps) -> ProbeResult {
    let parent = probe_process(owner.pid, &owner.process_start, deps);
    if matches!(parent, ProbeResult::Dead | ProbeResult::Reused) {
        if let Some(helper) = &owner.active_helper {
            let child = probe_process(helper.pid, &helper.process_start, deps);
            return if matches!(child, ProbeResult::Same | ProbeResult::Unknown) { child } else { parent };
        }
    }
    parent
}

fn probe_process(pid: f64, process_start: &str, deps: &ProbeDeps) -> ProbeResult {
    if let Err(code) = (deps.signal)(pid) {
        match code {
            Errno::Esrch => return ProbeResult::Dead,
            // A recycled pid owned by another user: compare start times.
            Errno::Eperm => {}
            Errno::Other => return ProbeResult::Unknown,
        }
    }
    if process_start == "unverified" {
        return ProbeResult::Unknown;
    }
    if process_start.starts_with(&format!("pid:{}:started:", format_pid(pid))) {
        return ProbeResult::Same;
    }
    match (deps.process_start_of)(pid) {
        None => ProbeResult::Unknown,
        Some(start) if start.is_empty() => ProbeResult::Unknown,
        Some(start) if start == process_start => ProbeResult::Same,
        Some(_) => ProbeResult::Reused,
    }
}
