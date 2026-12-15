//! The macOS resource ledger: `resource-budget.ts` `ResourceBudget`
//! (`check`, `reserve`, a reservation's `attach` and `release`, the strict
//! and critical-only policies) and `host-resource.ts`
//! `sampleHostResources`, for the daemon, the LLM server and the MLX manager
//! ([`Budget::daemon`]) and for `gmax recover` ([`Budget::recovery`],
//! `recovery-admission.ts` `createRecoveryBudget`). Every host call goes
//! through [`Sampler`] and [`Budget`]'s fields, so the macOS path runs on
//! any host in tests. `registerClient` ([`Budget::register_client`]) is
//! the MCP's `client` record; `checkExisting` ([`Budget::check_existing`])
//! admits a `documents.search` query embedding. A held reservation is released when its
//! [`Held`] guard drops. A critical latch carries Node's sanitized
//! `resourceStopDiagnostics` (`pressure-diagnostics.ts`), with the
//! critical-only sample's `probes`.

use crate::cli::out::node_fs_error;
use crate::daemon::pressure::probe::{
    Deps, KernelProbe, MemoryProbe, Probe, Status, classify_zone_pressure, parse_zprint_output, probe_kernel_zone_usage, probe_memory_pressure,
    run_bounded_with,
};
use regex::Regex;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::LazyLock;

pub const HELPER_RESOURCE_RESERVE_MB: f64 = 512.0;
const DEFAULT_RESOURCE_BUDGET_MB: f64 = 6144.0;
const MAX_PROCESSES: usize = 64;
const PS_ARGS: [&str; 2] = ["-axo", "uid=,pid=,ppid=,pgid=,lstart=,comm="];

/// A refusal's message, whether it is critical, and whether it is a
/// `ResourceAdmissionError` (`admission`) rather than a file or `kill` error.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub message: String,
    pub critical: bool,
    pub admission: bool,
}

fn refuse(message: impl Into<String>) -> Refusal {
    Refusal { message: message.into(), critical: false, admission: true }
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        refuse(message)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Process {
    pub pid: i64,
    pub parent_pid: i64,
    pub group_pid: i64,
    pub start: String,
    pub role: &'static str,
    pub footprint_mb: Option<f64>,
}

impl Process {
    fn identity(&self) -> (i64, i64, i64, &str, &str) {
        (self.pid, self.parent_pid, self.group_pid, &self.start, self.role)
    }
}

/// `HostResourceSnapshot`.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub at: f64,
    pub completed_at: f64,
    pub platform: String,
    pub processes: Vec<Process>,
    pub aggregate_footprint_mb: Option<f64>,
    pub physical_free_mb: Option<f64>,
    pub swap_used_mb: Option<f64>,
    pub memory_pressure: &'static str,
    pub kernel_pressure: &'static str,
    pub kernel_bytes: Option<f64>,
    pub incomplete_reasons: Vec<String>,
    /// `pressureProbes`: set only by the critical-only sample.
    pub pressure_probes: Option<PressureProbes>,
}

/// `PressureProbes`: the 2 memory readings and the kernel reading between
/// them.
#[derive(Debug, Clone, PartialEq)]
pub struct PressureProbes {
    pub memory_initial: MemoryProbe,
    pub kernel: KernelProbe,
    pub memory_final: MemoryProbe,
}

impl PressureProbes {
    /// `probeStopDiagnostics(...).probes` through `sanitizeStopDiagnostics`'
    /// `cleanProbe`, in its key order.
    fn diagnostics(&self) -> Value {
        let memory = |r: &crate::daemon::pressure::probe::MemoryReading, m: &mut serde_json::Map<String, Value>| {
            if ["normal", "warn", "critical", "unknown", "unsupported"].contains(&r.pressure) {
                m.insert("memoryPressure".into(), json!(r.pressure));
            }
            if [1, 2, 4].contains(&r.level) {
                m.insert("memoryLevel".into(), json!(r.level));
            }
        };
        let kernel = |u: &crate::daemon::pressure::probe::ZoneUsage, m: &mut serde_json::Map<String, Value>| {
            if ["ok", "warn", "critical", "unknown", "unsupported"].contains(&u.pressure) {
                m.insert("kernelPressure".into(), json!(u.pressure));
            }
            for (key, n) in [("kernelBytes", u.bytes), ("kernelElements", u.elements), ("kernelElementSize", u.element_size)] {
                if n.is_finite() && n >= 0.0 {
                    m.insert(key.into(), json!(n));
                }
            }
        };
        json!({
            "memoryInitial": clean_probe(&self.memory_initial, memory),
            "kernel": clean_probe(&self.kernel, kernel),
            "memoryFinal": clean_probe(&self.memory_final, memory),
        })
    }
}

/// `cleanProbe(probeEvidence(p))`: the status, the bounded measurements, a
/// reason from Node's allowlist when not known, the reading when known.
fn clean_probe<T>(p: &Probe<T>, known: impl Fn(&T, &mut serde_json::Map<String, Value>)) -> Value {
    const REASONS: [&str; 6] = ["timeout", "output-limit", "exit", "execution", "parse", "unsupported-platform"];
    let mut m = serde_json::Map::new();
    m.insert(
        "status".into(),
        json!(match p.status {
            Status::Known(_) => "known",
            Status::Unsupported => "unsupported",
            Status::Unknown { .. } => "unknown",
        }),
    );
    for (key, n) in [("sampledAtMs", p.sampled_at_ms), ("durationMs", p.duration_ms)] {
        if n.is_finite() && n >= 0.0 {
            m.insert(key.into(), json!(n));
        }
    }
    m.insert("outputBytes".into(), json!(p.output_bytes));
    match &p.status {
        Status::Known(reading) => known(reading, &mut m),
        Status::Unsupported => {
            m.insert("reason".into(), json!("unsupported-platform"));
        }
        Status::Unknown { reason, .. } => {
            if REASONS.contains(reason) {
                m.insert("reason".into(), json!(reason));
            }
        }
    }
    Value::Object(m)
}

impl Snapshot {
    /// The snapshot as Node's object literal orders it.
    pub fn to_json(&self) -> Value {
        let processes: Vec<Value> = self
            .processes
            .iter()
            .map(|p| {
                json!({"pid": p.pid, "parentPid": p.parent_pid, "groupPid": p.group_pid, "start": p.start,
                    "role": p.role, "footprintMb": p.footprint_mb})
            })
            .collect();
        json!({
            "at": self.at, "completedAt": self.completed_at, "platform": self.platform, "processes": processes,
            "aggregateFootprintMb": self.aggregate_footprint_mb, "physicalFreeMb": self.physical_free_mb,
            "swapUsedMb": self.swap_used_mb, "memoryPressure": self.memory_pressure,
            "kernelPressure": self.kernel_pressure, "kernelBytes": self.kernel_bytes,
            "incompleteReasons": self.incomplete_reasons,
        })
    }
}

type Run = dyn Fn(&str, &[String], u64) -> Result<String, ()>;
type Latch = dyn Fn(&str, Option<&Value>) -> anyhow::Result<()>;

/// `ResourceSamplerDeps`, with `createRecoveryBudget`'s overrides as
/// [`Sampler::live`]'s timeouts.
pub struct Sampler {
    pub platform: String,
    pub pid: i64,
    pub uid: i64,
    pub now: Box<dyn Fn() -> f64>,
    pub monotonic: Box<dyn Fn() -> f64>,
    pub free_bytes: Box<dyn Fn() -> Option<f64>>,
    /// `kill(pid, 0)`: alive, dead (ESRCH), or `Err` when unknown.
    pub process_alive: Box<dyn Fn(i64) -> Result<bool, ()>>,
    pub run: Box<Run>,
    pub sample_timeout_ms: f64,
    pub kernel_probe_timeout_ms: f64,
    pub command_probe_timeout_ms: f64,
    pub footprint_probe_timeout_ms: f64,
    pub retry_warning_pressure: bool,
}

fn monotonic_ms() -> f64 {
    static START: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);
    START.elapsed().as_secs_f64() * 1000.0
}

fn kill0(pid: i64) -> Result<(), i32> {
    crate::sys::process::kill(pid as i32, 0).map_err(|e| e.raw_os_error().unwrap_or(0))
}

impl Sampler {
    pub fn live() -> Self {
        Sampler {
            platform: (if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS }).to_string(),
            pid: std::process::id() as i64,
            uid: crate::sys::host::uid(),
            now: Box::new(|| crate::maint::host::now_ms() as f64),
            monotonic: Box::new(monotonic_ms),
            free_bytes: Box::new(free_memory_bytes),
            process_alive: Box::new(|pid| match kill0(pid) {
                Ok(()) => Ok(true),
                Err(libc::ESRCH) => Ok(false),
                Err(_) => Err(()),
            }),
            run: Box::new(|command, args, timeout| {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                run_bounded_with(command, &args, timeout, 512 * 1024).map_err(|_| ())
            }),
            sample_timeout_ms: 8000.0,
            kernel_probe_timeout_ms: 5000.0,
            command_probe_timeout_ms: 3000.0,
            footprint_probe_timeout_ms: 3000.0,
            retry_warning_pressure: true,
        }
    }

    /// `sampleHostResources(extraPids, overrides, extraGroups)`.
    pub fn sample(&self, extra_pids: &[i64], extra_groups: &[i64]) -> Snapshot {
        let deadline = (self.monotonic)() + self.sample_timeout_ms;
        let mut observed_warning = false;
        let mut attempt = 0;
        loop {
            let mut snapshot = self.sample_once(extra_pids, extra_groups, (deadline - (self.monotonic)()).max(0.0));
            observed_warning |= snapshot.memory_pressure == "warn";
            if observed_warning && snapshot.memory_pressure == "normal" {
                snapshot.memory_pressure = "warn";
            }
            let retry = attempt == 0
                && (snapshot.memory_pressure == "normal" || (self.retry_warning_pressure && snapshot.memory_pressure == "warn"))
                && snapshot.kernel_pressure == "ok"
                && snapshot.incomplete_reasons == ["process inventory changed during sample"]
                && (self.monotonic)() < deadline;
            if !retry {
                return snapshot;
            }
            attempt += 1;
        }
    }

    fn sample_once(&self, extra_pids: &[i64], extra_groups: &[i64], timeout_ms: f64) -> Snapshot {
        let darwin = self.platform == "darwin";
        let mut s = Snapshot {
            at: (self.now)(),
            completed_at: (self.now)(),
            platform: self.platform.clone(),
            processes: vec![],
            aggregate_footprint_mb: None,
            physical_free_mb: None,
            swap_used_mb: None,
            memory_pressure: if darwin { "unknown" } else { "unsupported" },
            kernel_pressure: if darwin { "unknown" } else { "unsupported" },
            kernel_bytes: None,
            incomplete_reasons: vec![],
            pressure_probes: None,
        };
        if !darwin {
            return s;
        }
        let deadline = (self.monotonic)() + timeout_ms;
        let run = |command: &str, args: &[String], maximum: f64| -> Result<String, String> {
            let remaining = (deadline - (self.monotonic)()).floor();
            if remaining <= 0.0 {
                return Err("resource sample deadline exceeded".into());
            }
            (self.run)(command, args, maximum.min(remaining) as u64).map_err(|()| "command failed".to_string())
        };
        let strings = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        if let Some(bytes) = (self.free_bytes)().filter(|b| b.is_finite() && *b >= 0.0) {
            s.physical_free_mb = Some(bytes / 1_048_576.0);
        }
        if let Ok(out) = run("zprint", &strings(&["-L", "data.kalloc.1024"]), self.kernel_probe_timeout_ms)
            && let Some((elements, size)) = parse_zprint_output(&out, "data.kalloc.1024")
        {
            let bytes = elements * size;
            if bytes.abs() <= 9_007_199_254_740_991.0 {
                s.kernel_bytes = Some(bytes);
                s.kernel_pressure = classify_zone_pressure(bytes);
            }
        }
        static SWAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bused\s*=\s*([0-9.]+)([MG])").unwrap());
        if let Ok(out) = run("sysctl", &strings(&["-n", "vm.swapusage"]), self.command_probe_timeout_ms)
            && let Some(m) = SWAP.captures(&out)
        {
            let scale = if m[2].eq_ignore_ascii_case("G") { 1024.0 } else { 1.0 };
            if let Some(mb) = js_number(&m[1]).map(|n| n * scale).filter(|n| n.is_finite() && *n >= 0.0) {
                s.swap_used_mb = Some(mb);
            }
        }
        let inventory = || -> Result<Vec<Process>, String> {
            parse_resource_processes(&run("ps", &strings(&PS_ARGS), self.command_probe_timeout_ms)?, self.uid, self.pid, extra_pids, extra_groups)
        };
        // Node assigns `snapshot.processes` as it goes, so a failed step
        // leaves the inventory measured so far.
        let processes = &mut s.processes;
        let measured = (|| -> Result<(), String> {
            *processes = inventory()?;
            let mut args = vec!["--noCategories".to_string()];
            for p in processes.iter() {
                args.extend(["-p".to_string(), p.pid.to_string()]);
            }
            let footprints = parse_batch_footprints(&run("footprint", &args, self.footprint_probe_timeout_ms)?)?;
            let footprint = |pid: i64| footprints.iter().find(|(p, _)| *p == pid).map(|(_, mb)| *mb);
            for p in processes.iter_mut() {
                p.footprint_mb = footprint(p.pid);
            }
            let after = inventory()?;
            let ids = |v: &[Process]| v.iter().map(|p| format!("{:?}", p.identity())).collect::<Vec<_>>();
            if ids(&after) != ids(processes) {
                let changed = after.iter().any(|p| !processes.iter().any(|q| q.identity() == p.identity()));
                let mut alive_gone = false;
                if !changed {
                    for p in processes.iter().filter(|p| !after.iter().any(|q| q.pid == p.pid)) {
                        match (self.process_alive)(p.pid) {
                            Ok(false) => {}
                            Ok(true) => {
                                alive_gone = true;
                                break;
                            }
                            Err(()) => return Err("process liveness unavailable".into()),
                        }
                    }
                }
                if changed || alive_gone {
                    return Err("process inventory changed during sample".into());
                }
                *processes = after.into_iter().map(|p| Process { footprint_mb: footprint(p.pid), ..p }).collect();
            }
            if processes.iter().any(|p| p.footprint_mb.is_none()) {
                return Err("process footprint unavailable".into());
            }
            Ok(())
        })();
        match measured {
            Ok(()) => s.aggregate_footprint_mb = Some(s.processes.iter().map(|p| p.footprint_mb.unwrap_or(0.0)).sum()),
            Err(e) => {
                let known = ["process", "required", "resource"].iter().any(|p| e.starts_with(p));
                s.incomplete_reasons.push(if known { e } else { "process inventory or footprint unavailable".into() });
                s.aggregate_footprint_mb = None;
            }
        }
        if let Ok(raw) = run("sysctl", &strings(&["-n", "kern.memorystatus_vm_pressure_level"]), self.command_probe_timeout_ms) {
            s.memory_pressure = match js_trim(&raw) {
                "1" => "normal",
                "2" => "warn",
                "4" => "critical",
                _ => "unknown",
            };
        }
        let missing = [
            (s.memory_pressure == "unknown", "OS memory pressure unavailable"),
            (s.kernel_pressure == "unknown", "kernel pressure unavailable"),
            (s.physical_free_mb.is_none(), "physical free pages unavailable"),
            (s.swap_used_mb.is_none(), "swap usage unavailable"),
        ];
        s.incomplete_reasons.extend(missing.iter().filter(|(m, _)| *m).map(|(_, r)| r.to_string()));
        s.completed_at = (self.now)();
        if (self.monotonic)() > deadline {
            s.incomplete_reasons.push("resource sample deadline exceeded".into());
        }
        s
    }
}

/// `String.prototype.trim`.
fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// `Number(s)` for `[\d.]+`.
fn js_number(s: &str) -> Option<f64> {
    if s.is_empty() {
        return Some(0.0);
    }
    s.parse::<f64>().ok()
}

/// `os.freemem()`.
#[cfg(windows)]
fn free_memory_bytes() -> Option<f64> {
    crate::sys::host::free_memory_bytes()
}

/// `os.freemem()` on macOS: `vm_stat`'s free pages.
#[cfg(target_os = "macos")]
fn free_memory_bytes() -> Option<f64> {
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let out = run_bounded_with("vm_stat", &[], 3000, 64 * 1024).ok()?;
    let free = out.lines().find(|l| l.starts_with("Pages free:"))?;
    let pages: f64 = free.trim_start_matches("Pages free:").trim().trim_end_matches('.').parse().ok()?;
    Some(pages * page as f64)
}

/// `os.freemem()`.
#[cfg(all(unix, not(target_os = "macos")))]
fn free_memory_bytes() -> Option<f64> {
    let pages = unsafe { libc::sysconf(libc::_SC_AVPHYS_PAGES) };
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    (pages > 0 && page > 0).then_some(pages as f64 * page as f64)
}

/// `parseResourceProcesses`.
pub fn parse_resource_processes(output: &str, uid: i64, self_pid: i64, extra_pids: &[i64], extra_groups: &[i64]) -> Result<Vec<Process>, String> {
    static ROW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(-?[0-9]+)\s+([0-9]+)\s+([0-9]+)\s+([0-9]+)\s+(\w{3}\s+\w{3}\s+[0-9]+\s+[0-9]{2}:[0-9]{2}:[0-9]{2}\s+[0-9]{4})\s+(.+)$").unwrap()
    });
    static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
    let mut rows = vec![];
    for line in js_trim(output).split('\n') {
        let m = ROW.captures(line).ok_or("process inventory could not be parsed")?;
        let n = |i: usize| m[i].parse::<f64>().unwrap_or(f64::NAN) as i64;
        let command = js_trim(&m[6]).rsplit('/').next().unwrap_or("").to_string();
        let row = (n(1), n(2), n(3), n(4), SPACES.replace_all(&m[5], " ").into_owned(), command);
        if row.0 == uid && !(row.2 == self_pid && row.5 == "ps") {
            rows.push(row);
        }
    }
    let mut selected: Vec<Process> = vec![];
    let process = |r: &(i64, i64, i64, i64, String, String), role| Process {
        pid: r.1,
        parent_pid: r.2,
        group_pid: r.3,
        start: r.4.clone(),
        role,
        footprint_mb: None,
    };
    let put = |selected: &mut Vec<Process>, p: Process| match selected.iter_mut().find(|q| q.pid == p.pid) {
        Some(q) => *q = p,
        None => selected.push(p),
    };
    for r in &rows {
        let role = match r.5.as_str() {
            "gmax-daemon" => Some("daemon"),
            "gmax-mcp" => Some("mcp"),
            "gmax-worker" => Some("worker"),
            "gmax-embed" => Some("embedding"),
            "gmax" => Some("client"),
            _ if r.1 == self_pid => Some("client"),
            _ if extra_pids.contains(&r.1) || extra_groups.contains(&r.3) => Some("embedding"),
            _ => None,
        };
        if let Some(role) = role {
            put(&mut selected, process(r, role));
        }
    }
    let mut added = true;
    while added {
        added = false;
        for r in &rows {
            if selected.iter().any(|p| p.pid == r.1) || !selected.iter().any(|p| p.pid == r.2) {
                continue;
            }
            selected.push(process(r, "helper"));
            added = true;
        }
    }
    if !selected.iter().any(|p| p.pid == self_pid) {
        return Err("required process missing from inventory".into());
    }
    if selected.len() > MAX_PROCESSES {
        return Err("process inventory exceeds 64 processes".into());
    }
    selected.sort_by_key(|p| p.pid);
    Ok(selected)
}

/// `parseBatchFootprints`: each `[pid]: ... Footprint: n unit` line.
pub fn parse_batch_footprints(output: &str) -> Result<Vec<(i64, f64)>, String> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([0-9]+)\]:.*\bFootprint:").unwrap());
    static VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Footprint:\s*([0-9.]+)\s*(B|KB|MB|GB)\b").unwrap());
    let mut out: Vec<(i64, f64)> = vec![];
    for line in output.split('\n') {
        let Some(m) = LINE.captures(line) else { continue };
        let pid = m[1].parse::<f64>().unwrap_or(f64::NAN) as i64;
        let value = VALUE.captures(line).and_then(|v| {
            let scale = match &v[2] {
                "B" => 1.0 / 1_048_576.0,
                "KB" => 1.0 / 1024.0,
                "MB" => 1.0,
                _ => 1024.0,
            };
            js_number(&v[1]).filter(|n| n.is_finite()).map(|n| n * scale)
        });
        match value {
            Some(mb) if mb >= 0.0 && !out.iter().any(|(p, _)| *p == pid) => out.push((pid, mb)),
            _ => return Err("invalid process footprint".into()),
        }
    }
    Ok(out)
}

/// `Math.max` for 2 numbers: NaN wins.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}

/// `resolveResourceBudgetMb(GMAX_RESOURCE_BUDGET_MB)`.
fn resolve_budget_mb(raw: Option<&str>) -> Result<f64, Refusal> {
    let Some(raw) = raw else { return Ok(DEFAULT_RESOURCE_BUDGET_MB) };
    let n = crate::daemon::commands::llm::js::number(Some(&json!(raw)));
    if n.fract() != 0.0 || !n.is_finite() || !(256.0..=DEFAULT_RESOURCE_BUDGET_MB).contains(&n) {
        return Err(refuse("resource budget must be 256..6144 MiB"));
    }
    Ok(n)
}

/// `assertResourceSnapshot`.
pub fn assert_resource_snapshot(s: &Snapshot, charged: f64, budget: f64, now: f64, max_age: f64, allow_warning: bool) -> Result<(), Refusal> {
    if s.memory_pressure == "critical" || s.kernel_pressure == "critical" {
        return Err(Refusal { message: "critical host pressure; heavy work refused".into(), critical: true, admission: true });
    }
    if (s.memory_pressure == "warn" && !allow_warning) || s.kernel_pressure == "warn" {
        return Err(refuse("warning host pressure; heavy work paused"));
    }
    if s.platform != "darwin" {
        return Ok(());
    }
    if now < s.at || now - s.at > max_age || s.completed_at < s.at || s.completed_at > now {
        return Err(refuse("resource sample stale or clock changed; heavy work paused"));
    }
    if !s.incomplete_reasons.is_empty()
        || s.aggregate_footprint_mb.is_none()
        || (s.memory_pressure != "normal" && !(allow_warning && s.memory_pressure == "warn"))
        || s.kernel_pressure != "ok"
    {
        let reasons = if s.incomplete_reasons.is_empty() { "incomplete sample".into() } else { s.incomplete_reasons.join(", ") };
        return Err(refuse(format!("unknown aggregate resources; heavy work paused: {reasons}")));
    }
    if !charged.is_finite() || charged < 0.0 || !budget.is_finite() || budget <= 0.0 || charged > budget {
        let ceil = crate::cli::out::js_number(charged.ceil());
        return Err(refuse(format!("aggregate resource budget exceeded ({ceil}/{} MiB); heavy work paused", crate::cli::out::js_number(budget))));
    }
    Ok(())
}

/// A ledger record (`ReservationRecord`), in Node's key order.
/// `unverified` and `groupPid` are written only once an attach sets them.
#[derive(Debug, Clone)]
struct Record {
    pid: i64,
    start: String,
    nonce: String,
    mb: f64,
    kind: String,
    unverified: Option<bool>,
    group_pid: Option<i64>,
}

/// `ResourceBudget`: the shared ledger under `resource-budget`, with the
/// daemon's defaults ([`Budget::daemon`]) or `createRecoveryBudget`'s
/// ([`Budget::recovery`]).
pub struct Budget {
    pub root: PathBuf,
    pub platform: String,
    pub pid: i64,
    pub now: Box<dyn Fn() -> f64>,
    pub sampler: Sampler,
    /// `process.kill(pid, 0)`'s errno, `Ok` when it succeeds.
    pub signal: Box<dyn Fn(i64) -> Result<(), i32>>,
    pub quarantine: Box<dyn Fn() -> Option<String>>,
    pub latch: Box<Latch>,
    pub allow_memory_warning: Box<dyn Fn() -> bool>,
    pub budget_mb: Option<String>,
    pub sample_max_age_ms: f64,
    /// `hostGuardPolicy()`: `strict` or `critical-only`.
    pub policy: Box<dyn Fn() -> &'static str>,
    /// `sampleCriticalPressure()`, the critical-only policy's only reading.
    pub critical_sample: Box<dyn Fn() -> Snapshot>,
    /// A `gmax-mcp` process with no `client` record refuses (Node's MCP
    /// registers itself; one from before the ledger must reconnect).
    pub require_client_registration: bool,
    /// `ps -p <pid> -o lstart=` with its spaces collapsed, empty when `ps`
    /// fails, for `registerClient`'s record.
    pub process_start: Box<dyn Fn() -> String>,
}

/// A held reservation (`ResourceReservation`): plain data, so it can be
/// kept across an `await`. One with no record (off macOS, or under the
/// critical-only policy) does nothing.
#[derive(Debug, Default)]
pub struct Reservation {
    root: PathBuf,
    record: Option<Record>,
    /// The size asked for, which an attached child is charged.
    mb: f64,
    released: bool,
}

impl Reservation {
    /// The no-op reservation of a host without the ledger.
    pub fn none() -> Self {
        Reservation::default()
    }

    /// A held record named `<nonce>.json` under `root`, for the tests of
    /// a reservation's holders.
    #[cfg(test)]
    pub fn held(root: &std::path::Path, nonce: &str) -> Self {
        let record = Record { pid: 1, start: "s".into(), nonce: nonce.into(), mb: 1.0, kind: "test".into(), unverified: None, group_pid: None };
        Reservation { root: root.to_path_buf(), record: Some(record), mb: 1.0, released: false }
    }

    /// `release()`: removes the record once the child or helper has closed.
    pub fn release(&mut self) -> Result<(), String> {
        let Some(record) = self.record.as_ref().filter(|_| !self.released) else { return Ok(()) };
        let file = self.root.join(format!("{}.json", record.nonce));
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(node_fs_error(&e, "unlink", &file.to_string_lossy(), None)),
            _ => {
                self.released = true;
                Ok(())
            }
        }
    }

    /// `attach(pid, processGroup)`: moves the pending charge to the child.
    /// The record is marked unverified before the lock, so a failed check
    /// or a dead parent still accounts for the child until it is gone.
    pub fn attach(&mut self, budget: &Budget, pid: i64, process_group: bool) -> Result<(), Refusal> {
        if self.record.as_ref().is_some_and(|r| r.kind == "client") {
            return Err(refuse("client registration cannot transfer"));
        }
        if self.released {
            return Err(refuse("resource reservation released"));
        }
        let mb = self.mb;
        let Some(record) = self.record.as_mut() else { return Ok(()) };
        if pid < 1 {
            return Err(refuse("resource child PID unavailable"));
        }
        let uncertain = |r: &Record| Record {
            pid,
            start: "unverified".into(),
            mb,
            unverified: Some(true),
            group_pid: if process_group { Some(pid) } else { r.group_pid },
            ..r.clone()
        };
        *record = uncertain(record);
        budget.persist(record)?;
        budget.with_lock(|| {
            let snapshot = budget.sample(&[])?;
            let child = snapshot.processes.iter().find(|p| p.pid == pid);
            let Some(child) = child.filter(|c| c.parent_pid == budget.pid && (!process_group || c.group_pid == c.pid)) else {
                *record = uncertain(record);
                budget.persist(record)?;
                return Err(refuse("resource child identity unavailable"));
            };
            *record = Record {
                pid: child.pid,
                start: child.start.clone(),
                mb,
                unverified: Some(false),
                group_pid: if process_group { Some(child.pid) } else { record.group_pid },
                ..record.clone()
            };
            budget.persist(record)
        })
    }
}

/// A reservation released when it drops, as Node's `try { ... } finally {
/// reservation.release() }`; a failed release is logged. Plain data, so it
/// can be held across an `await`.
#[derive(Debug, Default)]
pub struct Held(pub Reservation);

impl Drop for Held {
    fn drop(&mut self) {
        if let Err(e) = self.0.release() {
            eprintln!("[resource-budget] release failed: {e}");
        }
    }
}

/// `resourceBudget.reserve(mb, kind)` for this process, held until the
/// guard drops, as an `anyhow` error when refused. Off macOS only the size
/// is checked and nothing is recorded.
pub fn hold(mb: f64, kind: &str) -> anyhow::Result<Held> {
    crate::daemon::commands::llm::server::budget_reserve(mb, kind).map(Held).map_err(|e| anyhow::anyhow!(e.message))
}

/// The live `processStart`: this process's `ps -o lstart=`, its spaces
/// collapsed as the sampler collapses them.
fn process_start() -> String {
    static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
    let pid = std::process::id().to_string();
    run_bounded_with("ps", &["-p", &pid, "-o", "lstart="], 500, 1024)
        .map(|out| SPACES.replace_all(js_trim(&out), " ").into_owned())
        .unwrap_or_default()
}

/// `process.kill(pid, 0)`'s error message.
fn kill_error(errno: i32) -> Refusal {
    let code = match errno {
        libc::ESRCH => "ESRCH".to_string(),
        libc::EPERM => "EPERM".to_string(),
        n => format!("errno {n}"),
    };
    Refusal { message: format!("kill {code}"), critical: false, admission: false }
}

/// `sampleCriticalPressure()` from 2 memory readings around 1 kernel zone
/// reading: no footprint scan and no ledger.
pub fn critical_pressure_snapshot(
    platform: &str,
    now: &dyn Fn() -> f64,
    memory: &mut dyn FnMut() -> MemoryProbe,
    kernel: &mut dyn FnMut() -> KernelProbe,
) -> Snapshot {
    let at = now();
    let first = memory();
    let zone = kernel();
    let fresh = memory();
    let critical = [&first, &fresh].iter().any(|p| p.known().is_some_and(|r| r.pressure == "critical"));
    let memory_pressure = if critical { "critical" } else { fresh.known().map_or("unknown", |r| r.pressure) };
    Snapshot {
        at,
        completed_at: now(),
        platform: platform.to_string(),
        processes: vec![],
        aggregate_footprint_mb: None,
        physical_free_mb: None,
        swap_used_mb: None,
        memory_pressure,
        kernel_pressure: zone.known().map_or("unknown", |u| u.pressure),
        kernel_bytes: zone.known().map(|u| u.bytes),
        incomplete_reasons: vec!["aggregate admission disabled by explicit critical-only policy".into()],
        pressure_probes: Some(PressureProbes { memory_initial: first, kernel: zone, memory_final: fresh }),
    }
}

/// The live `sampleCriticalPressure()`.
fn sample_critical_pressure() -> Snapshot {
    let deps = Deps::live();
    let platform = if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS };
    critical_pressure_snapshot(
        platform,
        &|| crate::maint::host::now_ms() as f64,
        &mut || probe_memory_pressure(&deps),
        &mut || probe_kernel_zone_usage(&deps),
    )
}

fn live_policy() -> &'static str {
    let env = std::env::var("GMAX_HOST_GUARD_POLICY").ok();
    crate::daemon::pressure::host_guard_policy(env.as_deref(), &crate::cli::home::shared_root())
}

impl Budget {
    /// `createRecoveryBudget()`: the strict policy, longer probes, an OS
    /// warning allowed under critical-only, no client registration.
    pub fn recovery() -> Self {
        let mut budget = Budget::daemon();
        budget.sampler = Sampler::live();
        budget.quarantine = Box::new(crate::cli::ipc::safety_stop_reason);
        budget.allow_memory_warning = Box::new(|| live_policy() == "critical-only");
        budget.sample_max_age_ms = 10_000.0;
        budget.policy = Box::new(|| "strict");
        budget.require_client_registration = false;
        budget
    }

    /// The default `resourceBudget` the daemon, the LLM server and the MLX
    /// manager use: Node's sampler defaults, a 5 s sample age, the host
    /// guard policy, `daemonStartDeniedReason` as the quarantine.
    pub fn daemon() -> Self {
        let shared = crate::cli::home::shared_root();
        let sampler = Sampler {
            sample_timeout_ms: 3000.0,
            kernel_probe_timeout_ms: 500.0,
            command_probe_timeout_ms: 500.0,
            footprint_probe_timeout_ms: 1500.0,
            retry_warning_pressure: false,
            ..Sampler::live()
        };
        Budget {
            root: shared.join("resource-budget"),
            platform: sampler.platform.clone(),
            pid: sampler.pid,
            now: Box::new(|| crate::maint::host::now_ms() as f64),
            sampler,
            signal: Box::new(kill0),
            quarantine: Box::new(crate::daemon::pressure::start_denied_reason),
            latch: Box::new(move |reason, diagnostics| crate::daemon::pressure::latch_safety_stop_with(&shared, reason, diagnostics)),
            allow_memory_warning: Box::new(|| false),
            budget_mb: std::env::var("GMAX_RESOURCE_BUDGET_MB").ok(),
            sample_max_age_ms: 5000.0,
            policy: Box::new(live_policy),
            critical_sample: Box::new(sample_critical_pressure),
            require_client_registration: true,
            process_start: Box::new(process_start),
        }
    }

    fn fs_err(e: std::io::Error, syscall: &str, path: &std::path::Path) -> Refusal {
        Refusal { admission: false, ..refuse(node_fs_error(&e, syscall, &path.to_string_lossy(), None)) }
    }

    /// `withLock`: the ledger folder checked, then `proper-lockfile` on its
    /// `admission` file, refusing at once when another session holds it.
    /// Node's `lockSync` never meets its own process; here threads take
    /// turns first, so 2 admissions in 1 daemon do not refuse each other.
    fn with_lock<T>(&self, f: impl FnOnce() -> Result<T, Refusal>) -> Result<T, Refusal> {
        use crate::sys::fs::{DirBuilderExt, OpenOptionsExt};
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
        let root = &self.root;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(root).map_err(|e| Self::fs_err(e, "mkdir", root))?;
        let stat = std::fs::symlink_metadata(root).map_err(|e| Self::fs_err(e, "lstat", root))?;
        if !stat.is_dir() {
            return Err(refuse("unverified resource budget directory"));
        }
        crate::sys::fs::set_mode(root, 0o700).map_err(|e| Self::fs_err(e, "chmod", root))?;
        let file = root.join("admission");
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(crate::sys::fs::O_NOFOLLOW)
            .open(&file)
            .map_err(|e| Self::fs_err(e, "open", &file))?;
        let lock = crate::lease::lock::lock_path(&file);
        if !crate::lease::lock::acquire(&lock, 30_000).unwrap_or(false) {
            return Err(refuse("resource admission busy or unavailable; retry later"));
        }
        let out = f();
        let _ = std::fs::remove_dir(&lock);
        out
    }

    /// `readExistingRecords`: none when the ledger folder is absent.
    fn read_existing_records(&self) -> Result<Vec<Record>, Refusal> {
        match std::fs::symlink_metadata(&self.root) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(Self::fs_err(e, "lstat", &self.root)),
            Ok(s) if !s.is_dir() => Err(refuse("unverified resource budget directory")),
            Ok(_) => self.read_records(),
        }
    }

    fn read_records(&self) -> Result<Vec<Record>, Refusal> {
        let entries: Vec<String> = std::fs::read_dir(&self.root)
            .map_err(|e| Self::fs_err(e, "scandir", &self.root))?
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect();
        if entries.iter().any(|n| n.ends_with(".tmp")) {
            return Err(refuse("interrupted resource reservation; heavy work paused"));
        }
        let files: Vec<&String> = entries.iter().filter(|n| n.ends_with(".json")).collect();
        if files.len() > 128 {
            return Err(refuse("resource reservation limit exceeded"));
        }
        let mut records = vec![];
        for name in files {
            let record = self.read_record(name).ok_or_else(|| refuse("unverified resource reservation; heavy work paused"))?;
            if record.group_pid.is_some_and(|g| g != record.pid) {
                return Err(refuse("unverified resource process group"));
            }
            records.push(record);
        }
        Ok(records)
    }

    fn read_record(&self, name: &str) -> Option<Record> {
        let file = self.root.join(name);
        let stat = std::fs::symlink_metadata(&file).ok()?;
        if !stat.is_file() || stat.len() > 4096 {
            return None;
        }
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?;
        let int = |k: &str| v.get(k).and_then(Value::as_f64).filter(|n| n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0);
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        let pid = int("pid").filter(|p| *p >= 1.0)? as i64;
        let start = text("start").filter(|s| !s.is_empty())?;
        let nonce = text("nonce").filter(|n| name == format!("{n}.json"))?;
        let mb = v.get("mb").and_then(Value::as_f64).filter(|m| *m > 0.0 && *m <= DEFAULT_RESOURCE_BUDGET_MB)?;
        let unverified = match v.get("unverified") {
            None => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(_) => return None,
        };
        let kind = text("kind")?;
        if v.get("version").and_then(Value::as_f64) != Some(1.0) {
            return None;
        }
        let group_pid = v.get("groupPid").map(|g| g.as_f64().map_or(-1, |g| g as i64));
        Some(Record { pid, start, nonce, mb, kind, unverified, group_pid })
    }

    /// `deps.sample(extraPids)`: the ledger's pids and groups are measured too.
    fn sample(&self, extra_pids: &[i64]) -> Result<Snapshot, Refusal> {
        let records = self.read_existing_records()?;
        let pids: Vec<i64> = records.iter().map(|r| r.pid).chain(extra_pids.iter().copied()).collect();
        let groups: Vec<i64> = records.iter().filter_map(|r| r.group_pid).collect();
        Ok(self.sampler.sample(&pids, &groups))
    }

    /// `records(snapshot)`: dead or reused owners are reaped; a live owner
    /// that is not measured refuses.
    fn records(&self, snapshot: &Snapshot) -> Result<Vec<Record>, Refusal> {
        let mut kept = vec![];
        for record in self.read_records()? {
            let file = self.root.join(format!("{}.json", record.nonce));
            let live = snapshot.processes.iter().find(|p| p.pid == record.pid);
            let reap = |file: &std::path::Path| std::fs::remove_file(file).map_err(|e| Self::fs_err(e, "unlink", file));
            let target = record.group_pid.map_or(record.pid, |g| -g);
            if record.unverified == Some(true) {
                if (self.signal)(target) == Err(libc::ESRCH) {
                    reap(&file)?;
                    continue;
                }
                return Err(refuse("unverified launched process; heavy work paused"));
            }
            if let Some(live) = live {
                if live.start != record.start {
                    reap(&file)?;
                    continue;
                }
                kept.push(record);
                continue;
            }
            if (self.signal)(target) == Err(libc::ESRCH) {
                reap(&file)?;
                continue;
            }
            return Err(refuse("resource reservation owner missing or unknown; heavy work paused"));
        }
        Ok(kept)
    }

    /// `charge`: a process group's reservation sits on its leader while
    /// every process in the group grows into it, so a reserved group is
    /// charged once, the larger of its members' reservations and their total
    /// footprint. Buckets add up in the order Node's `Map` keeps.
    fn charge(snapshot: &Snapshot, records: &[Record]) -> f64 {
        let groups: Vec<i64> = records.iter().filter_map(|r| r.group_pid).collect();
        let mut buckets: Vec<((bool, i64), f64, f64)> = vec![];
        for p in &snapshot.processes {
            let key = if groups.contains(&p.group_pid) {
                (true, p.group_pid)
            } else if groups.contains(&p.pid) {
                (true, p.pid)
            } else {
                (false, p.pid)
            };
            let reserved: f64 = records.iter().filter(|r| r.pid == p.pid).map(|r| r.mb).sum();
            let footprint = p.footprint_mb.unwrap_or(f64::NAN);
            match buckets.iter_mut().find(|b| b.0 == key) {
                Some(b) => {
                    b.1 += footprint;
                    b.2 += reserved;
                }
                None => buckets.push((key, 0.0 + footprint, 0.0 + reserved)),
            }
        }
        buckets.iter().fold(0.0, |sum, b| sum + js_max(b.1, b.2))
    }

    fn persist(&self, r: &Record) -> Result<(), Refusal> {
        use std::io::Write;
        use crate::sys::fs::OpenOptionsExt;
        let file = self.root.join(format!("{}.json", r.nonce));
        let temp = self.root.join(format!("{}.json.tmp", r.nonce));
        let mut body = json!({
            "version": 1, "pid": r.pid, "start": r.start, "nonce": r.nonce, "mb": r.mb, "kind": r.kind,
        });
        if let Some(unverified) = r.unverified {
            body["unverified"] = json!(unverified);
        }
        if let Some(group) = r.group_pid {
            body["groupPid"] = json!(group);
        }
        let body = crate::cli::out::json_stringify(&body);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp).map_err(|e| Self::fs_err(e, "open", &temp))?;
        f.write_all(body.as_bytes()).and_then(|()| f.sync_all()).map_err(|e| Self::fs_err(e, "write", &temp))?;
        drop(f);
        std::fs::rename(&temp, &file).map_err(|e| Self::fs_err(e, "rename", &temp))?;
        std::fs::File::open(&self.root).and_then(|d| d.sync_all()).map_err(|e| Self::fs_err(e, "fsync", &self.root))
    }

    /// `sanitizeStopDiagnostics(resourceStopDiagnostics(snapshot, policy,
    /// action, pid, kind, mb))`: the action is `reserve` with a reservation,
    /// else `check`; keys Node leaves undefined are left out.
    fn diagnostics(&self, snapshot: &Snapshot, policy: &str, reservation: Option<(&str, f64)>) -> Option<Value> {
        const KINDS: [&str; 7] = ["worker", "embedding", "native-store", "llm", "prune-helper", "prune-runtime-setup", "other"];
        if self.pid < 1 {
            return None;
        }
        let number = |n: f64| (n.is_finite() && n >= 0.0).then_some(n);
        let nullable = |n: Option<f64>| n.and_then(number);
        let mut d = serde_json::Map::new();
        d.insert("source".into(), json!("resource-admission"));
        d.insert("action".into(), json!(if reservation.is_some() { "reserve" } else { "check" }));
        d.insert("policy".into(), json!(policy));
        d.insert("pid".into(), json!(self.pid));
        if let Some((kind, mb)) = reservation {
            if !kind.is_empty() {
                d.insert("reservationKind".into(), json!(if KINDS.contains(&kind) { kind } else { "other" }));
            }
            if let Some(mb) = number(mb) {
                d.insert("reservationMb".into(), json!(mb));
            }
        }
        d.insert(
            "snapshot".into(),
            json!({
                "at": number(snapshot.at), "completedAt": number(snapshot.completed_at),
                "memoryPressure": snapshot.memory_pressure, "kernelPressure": snapshot.kernel_pressure,
                "kernelBytes": nullable(snapshot.kernel_bytes), "aggregateFootprintMb": nullable(snapshot.aggregate_footprint_mb),
                "physicalFreeMb": nullable(snapshot.physical_free_mb), "swapUsedMb": nullable(snapshot.swap_used_mb),
            }),
        );
        if let Some(probes) = &snapshot.pressure_probes {
            d.insert("probes".into(), probes.diagnostics());
        }
        Some(Value::Object(d))
    }

    /// `checked`: the snapshot against the budget; a critical refusal is
    /// latched as a safety stop with its diagnostics; then the quarantine.
    fn checked(&self, snapshot: &Snapshot, records: &[Record], reservation: Option<(&str, f64)>) -> Result<(), Refusal> {
        let budget = resolve_budget_mb(self.budget_mb.as_deref());
        let result = budget.and_then(|b| {
            assert_resource_snapshot(
                snapshot,
                Self::charge(snapshot, records),
                b,
                (self.now)(),
                self.sample_max_age_ms,
                (self.allow_memory_warning)(),
            )
        });
        let result = result.and_then(|()| {
            let legacy = snapshot.processes.iter().filter(|p| p.role == "mcp" && !records.iter().any(|r| r.pid == p.pid && r.kind == "client")).count();
            if legacy > 0 && self.require_client_registration {
                return Err(refuse(format!("{legacy} MCP client(s) need to reconnect after upgrading; heavy work paused")));
            }
            Ok(())
        });
        if let Err(mut e) = result {
            if e.critical && (self.latch)(&e.message, self.diagnostics(snapshot, "strict", reservation).as_ref()).is_err() {
                e.message.push_str("; safety stop persistence failed");
            }
            return Err(e);
        }
        match (self.quarantine)() {
            Some(denied) => Err(refuse(format!("heavy work refused: {denied}"))),
            None => Ok(()),
        }
    }

    /// `check()`: `None` off macOS.
    pub fn check(&self) -> Result<Option<Snapshot>, Refusal> {
        self.check_pid(None)
    }

    /// `check(requiredPid)`: `required` is `None` for Node's `undefined`
    /// and `Some(None)` for its `null`, an adopted process whose pid is
    /// unknown, which refuses.
    pub fn check_pid(&self, required: Option<Option<i64>>) -> Result<Option<Snapshot>, Refusal> {
        if self.platform != "darwin" {
            return Ok(None);
        }
        let required = match required {
            None => None,
            Some(Some(pid)) if pid >= 1 => Some(pid),
            Some(_) => return Err(refuse("adopted model process identity unavailable; heavy work paused")),
        };
        if (self.policy)() == "critical-only" {
            return self.check_critical_only(required, None).map(Some);
        }
        self.with_lock(|| {
            let snapshot = self.sample(required.as_slice())?;
            if let Some(pid) = required
                && !snapshot.processes.iter().any(|p| p.pid == pid)
            {
                return Err(refuse("adopted model process missing; heavy work paused"));
            }
            let records = self.records(&snapshot)?;
            self.checked(&snapshot, &records, None)?;
            Ok(Some(snapshot))
        })
    }

    /// The critical-only branch of `check`: the quarantine, the adopted
    /// process alive, 1 critical-pressure reading (a critical one latched),
    /// then the quarantine again. No ledger.
    fn check_critical_only(&self, required: Option<i64>, reservation: Option<(&str, f64)>) -> Result<Snapshot, Refusal> {
        if let Some(denied) = (self.quarantine)() {
            return Err(refuse(format!("heavy work refused: {denied}")));
        }
        if let Some(pid) = required {
            (self.signal)(pid).map_err(kill_error)?;
        }
        let snapshot = (self.critical_sample)();
        if snapshot.memory_pressure == "critical" || snapshot.kernel_pressure == "critical" {
            let mut e = Refusal { critical: true, ..refuse("critical host pressure; heavy work refused") };
            if (self.latch)(&e.message, self.diagnostics(&snapshot, "critical-only", reservation).as_ref()).is_err() {
                e.message.push_str("; safety stop persistence failed");
            }
            return Err(e);
        }
        if let Some(denied) = (self.quarantine)() {
            return Err(refuse(format!("heavy work refused: {denied}")));
        }
        Ok(snapshot)
    }

    /// `registerClient()`: a 128 MB `client` record for this MCP process,
    /// written under the lock with no pressure or quarantine check, so a
    /// session starts under warning pressure. Refused at 128 records. A
    /// no-op off macOS.
    pub fn register_client(&self) -> Result<Reservation, Refusal> {
        if self.platform != "darwin" {
            return Ok(Reservation::none());
        }
        let start = (self.process_start)();
        if start.is_empty() {
            return Err(refuse("MCP process identity unavailable"));
        }
        let record = Record {
            pid: self.pid,
            start,
            nonce: uuid::Uuid::new_v4().to_string(),
            mb: 128.0,
            kind: "client".into(),
            unverified: None,
            group_pid: None,
        };
        self.with_lock(|| {
            if self.read_records()?.len() >= 128 {
                return Err(refuse("resource reservation limit exceeded"));
            }
            self.persist(&record)
        })?;
        Ok(Reservation { root: self.root.clone(), mb: record.mb, record: Some(record), released: false })
    }

    /// `checkExisting()`: read-only admission for inference already
    /// running, under the host policy. It never makes, locks or prunes the
    /// ledger and never latches. The quarantine is checked on every host.
    pub fn check_existing(&self) -> Result<Option<Snapshot>, Refusal> {
        let containment = || (self.quarantine)().map_or(Ok(()), |_| Err(refuse("host containment")));
        containment()?;
        if self.platform != "darwin" {
            return Ok(None);
        }
        if (self.policy)() == "critical-only" {
            let snapshot = (self.critical_sample)();
            if snapshot.memory_pressure == "critical" || snapshot.kernel_pressure == "critical" {
                return Err(Refusal { critical: true, ..refuse("critical host pressure; existing inference refused") });
            }
            containment()?;
            return Ok(Some(snapshot));
        }
        let records = self.read_existing_records()?;
        let pids: Vec<i64> = records.iter().map(|r| r.pid).collect();
        let groups: Vec<i64> = records.iter().filter_map(|r| r.group_pid).collect();
        let snapshot = self.sampler.sample(&pids, &groups);
        let budget = resolve_budget_mb(self.budget_mb.as_deref())?;
        assert_resource_snapshot(
            &snapshot,
            Self::charge(&snapshot, &records),
            budget,
            (self.now)(),
            self.sample_max_age_ms,
            (self.allow_memory_warning)(),
        )?;
        containment()?;
        Ok(Some(snapshot))
    }

    /// `reserve(mb, kind)`: this process's working set plus `mb`, recorded
    /// in the ledger once admitted.
    pub fn reserve(&self, mb: f64, kind: &str) -> Result<Reservation, Refusal> {
        if !mb.is_finite() || mb <= 0.0 || mb > DEFAULT_RESOURCE_BUDGET_MB {
            return Err(refuse("invalid resource reservation"));
        }
        if self.platform != "darwin" {
            return Ok(Reservation::none());
        }
        if (self.policy)() == "critical-only" {
            self.check_critical_only(None, Some((kind, mb)))?;
            return Ok(Reservation::none());
        }
        let record = self.with_lock(|| {
            if let Some(denied) = (self.quarantine)() {
                return Err(refuse(format!("heavy work refused: {denied}")));
            }
            let snapshot = self.sample(&[])?;
            let owner = snapshot.processes.iter().find(|p| p.pid == self.pid).ok_or_else(|| refuse("resource owner identity unavailable"))?;
            let mut records = self.records(&snapshot)?;
            let reserved: f64 = records.iter().filter(|r| r.pid == owner.pid).map(|r| r.mb).sum();
            let next = Record {
                pid: owner.pid,
                start: owner.start.clone(),
                nonce: uuid::Uuid::new_v4().to_string(),
                mb: mb + js_max(0.0, owner.footprint_mb.unwrap_or(f64::NAN) - reserved),
                kind: kind.to_string(),
                unverified: None,
                group_pid: None,
            };
            records.push(next.clone());
            self.checked(&snapshot, &records, Some((kind, mb)))?;
            self.persist(&next)?;
            Ok(next)
        })?;
        Ok(Reservation { root: self.root.clone(), record: Some(record), mb, released: false })
    }
}

#[cfg(test)]
mod ledger_tests;
#[cfg(test)]
mod tests;
