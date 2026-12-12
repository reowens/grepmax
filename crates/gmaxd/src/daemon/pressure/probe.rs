//! The macOS pressure probes, from `kernel-zone.ts`: `sysctl -n
//! kern.memorystatus_vm_pressure_level` for OS memory pressure and `zprint -L
//! data.kalloc.1024` for the kernel zone that leaks, each run once under a
//! bounded budget and reported as known, unknown or unsupported. Off macOS
//! every probe answers unsupported without running anything.

use crate::generation::{js_number, js_trim};
use serde_json::{Map, Value, json};
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `ZONE_NAME`.
pub const ZONE_NAME: &str = "data.kalloc.1024";
/// `PROBE_TIMEOUT_MS`.
const PROBE_TIMEOUT_MS: u64 = 5_000;
/// `WARN_BYTES`.
const WARN_BYTES: f64 = 4.0 * 1024.0 * 1024.0 * 1024.0;
/// `CRITICAL_BYTES`.
const CRITICAL_BYTES: f64 = 8.0 * 1024.0 * 1024.0 * 1024.0;
/// The probe's `maxBuffer`.
const MAX_BUFFER: usize = 64 * 1024;

/// `KernelZoneUsage`.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneUsage {
    pub elements: f64,
    pub element_size: f64,
    pub bytes: f64,
    /// `ok`, `warn` or `critical`.
    pub pressure: &'static str,
}

/// A known memory reading: `normal`, `warn` or `critical`, and its level.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryReading {
    pub pressure: &'static str,
    pub level: u8,
}

/// What a probe found.
#[derive(Debug, Clone, PartialEq)]
pub enum Status<T> {
    Known(T),
    /// `{ status: "unsupported", reason: "unsupported-platform" }`.
    Unsupported,
    Unknown { reason: &'static str, error_code: Option<String>, exit_code: Option<i64>, signal: Option<String> },
}

/// `ProbeObservation` and its outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct Probe<T> {
    pub sampled_at_ms: f64,
    pub duration_ms: f64,
    pub output_bytes: usize,
    pub status: Status<T>,
}

pub type MemoryProbe = Probe<MemoryReading>;
pub type KernelProbe = Probe<ZoneUsage>;

impl<T> Probe<T> {
    pub fn known(&self) -> Option<&T> {
        match &self.status {
            Status::Known(v) => Some(v),
            _ => None,
        }
    }
}

/// `formatPressureProbe(result)`: the observation and, when not known, why.
pub fn format_pressure_probe<T>(p: &Probe<T>) -> String {
    let mut m = Map::new();
    let status = match &p.status {
        Status::Known(_) => "known",
        Status::Unsupported => "unsupported",
        Status::Unknown { .. } => "unknown",
    };
    m.insert("status".into(), json!(status));
    m.insert("sampledAtMs".into(), js_number(p.sampled_at_ms));
    m.insert("durationMs".into(), js_number(p.duration_ms));
    m.insert("outputBytes".into(), json!(p.output_bytes));
    match &p.status {
        Status::Known(_) => {}
        Status::Unsupported => {
            m.insert("reason".into(), json!("unsupported-platform"));
        }
        Status::Unknown { reason, error_code, exit_code, signal } => {
            m.insert("reason".into(), json!(reason));
            m.insert("errorCode".into(), json!(error_code));
            m.insert("exitCode".into(), json!(exit_code));
            m.insert("signal".into(), json!(signal));
        }
    }
    Value::Object(m).to_string()
}

/// A failed `execFileSync`: the error's `code`, `status`, `signal` and the
/// stdout captured before it failed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunError {
    pub code: Option<String>,
    pub status: Option<f64>,
    pub signal: Option<String>,
    pub stdout_bytes: usize,
}

/// `PressureProbeDeps`: the injection seam; production uses [`Deps::live`].
pub struct Deps<'a> {
    pub darwin: bool,
    pub wall_now: &'a dyn Fn() -> f64,
    pub monotonic_now: &'a dyn Fn() -> f64,
    pub run: &'a dyn Fn(&str, &[&str], u64) -> Result<String, RunError>,
}

fn wall_now() -> f64 {
    crate::maint::host::now_ms() as f64
}

fn monotonic_now() -> f64 {
    static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    START.elapsed().as_secs_f64() * 1000.0
}

impl Deps<'static> {
    pub fn live() -> Self {
        Deps { darwin: cfg!(target_os = "macos"), wall_now: &wall_now, monotonic_now: &monotonic_now, run: &run_bounded }
    }
}

/// `execFileSync(command, args, { timeout, maxBuffer: 64 KiB, stdio:
/// ["ignore", "pipe", "ignore"] })`: a timeout or a full buffer kills the
/// child with SIGTERM and fails as `ETIMEDOUT` or `ENOBUFS`; a non-zero exit
/// fails with its status, a signal with its name.
fn run_bounded(command: &str, args: &[&str], timeout_ms: u64) -> Result<String, RunError> {
    run_bounded_with(command, args, timeout_ms, MAX_BUFFER)
}

/// [`run_bounded`] with its own `maxBuffer`.
pub fn run_bounded_with(command: &str, args: &[&str], timeout_ms: u64, max_buffer: usize) -> Result<String, RunError> {
    let mut child = Command::new(command)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| RunError { code: Some(errno_code(&e)), ..Default::default() })?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(max_buffer as u64 + 1).read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut code = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() >= deadline => {
                code = Some("ETIMEDOUT".to_string());
                let _ = crate::sys::process::kill(child.id() as i32, crate::sys::process::SIGTERM);
                break child.wait().ok();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => break None,
        }
    };
    let buf = reader.join().unwrap_or_default();
    if code.is_none() && buf.len() > max_buffer {
        code = Some("ENOBUFS".to_string());
    }
    let signal = status.and_then(|s| crate::sys::process::exit_signal(&s)).map(signal_name);
    let exit = status.and_then(|s| s.code());
    let text = String::from_utf8_lossy(&buf[..buf.len().min(max_buffer)]).into_owned();
    if code.is_some() || signal.is_some() || exit != Some(0) {
        return Err(RunError {
            code,
            status: exit.map(f64::from),
            signal: signal.or_else(|| status.is_none().then(|| "SIGTERM".to_string())),
            stdout_bytes: text.len(),
        });
    }
    Ok(text)
}

fn errno_code(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::ENOENT) => "ENOENT",
        Some(libc::EACCES) => "EACCES",
        Some(libc::EPERM) => "EPERM",
        _ => "UNKNOWN",
    }
    .to_string()
}

fn signal_name(n: i32) -> String {
    match n {
        crate::sys::process::SIGTERM => "SIGTERM",
        crate::sys::process::SIGKILL => "SIGKILL",
        crate::sys::process::SIGABRT => "SIGABRT",
        crate::sys::process::SIGSEGV => "SIGSEGV",
        _ => "OTHER",
    }
    .to_string()
}

/// `PROBE_ERROR_CODES`.
const PROBE_ERROR_CODES: [&str; 6] = ["ETIMEDOUT", "ENOBUFS", "ERR_CHILD_PROCESS_STDIO_MAXBUFFER", "ENOENT", "EACCES", "EPERM"];
/// `PROBE_SIGNALS`.
const PROBE_SIGNALS: [&str; 4] = ["SIGTERM", "SIGKILL", "SIGABRT", "SIGSEGV"];

/// `boundedPressureProbe(command, args, timeout, parse)`.
fn bounded<T>(deps: &Deps, command: &str, args: &[&str], timeout: u64, parse: impl Fn(&str) -> Option<T>) -> Probe<T> {
    let sampled_at_ms = (deps.wall_now)();
    let started = (deps.monotonic_now)();
    let finish = |output_bytes: usize, status: Status<T>| Probe {
        sampled_at_ms,
        duration_ms: ((deps.monotonic_now)() - started).max(0.0),
        output_bytes,
        status,
    };
    if !deps.darwin {
        return finish(0, Status::Unsupported);
    }
    match (deps.run)(command, args, timeout) {
        Ok(output) => {
            let bytes = output.len();
            match parse(&output) {
                Some(v) => finish(bytes, Status::Known(v)),
                None => finish(bytes, Status::Unknown { reason: "parse", error_code: None, exit_code: None, signal: None }),
            }
        }
        Err(e) => {
            let error_code = e.code.map(|c| if PROBE_ERROR_CODES.contains(&c.as_str()) { c } else { "UNKNOWN".into() });
            let exit_code = e.status.filter(|s| s.fract() == 0.0).map(|s| s as i64);
            let signal = e.signal.filter(|s| PROBE_SIGNALS.contains(&s.as_str()));
            let reason = match error_code.as_deref() {
                Some("ETIMEDOUT") => "timeout",
                Some("ENOBUFS" | "ERR_CHILD_PROCESS_STDIO_MAXBUFFER") => "output-limit",
                _ if exit_code.is_some() || signal.is_some() => "exit",
                _ => "execution",
            };
            finish(e.stdout_bytes, Status::Unknown { reason, error_code, exit_code, signal })
        }
    }
}

/// `probeKernelZoneUsage(ZONE_NAME)`.
pub fn probe_kernel_zone_usage(deps: &Deps) -> KernelProbe {
    bounded(deps, "zprint", &["-L", ZONE_NAME], PROBE_TIMEOUT_MS, |output| {
        let (elements, element_size) = parse_zprint_output(output, ZONE_NAME)?;
        let bytes = elements * element_size;
        if bytes > 9_007_199_254_740_991.0 {
            return None;
        }
        Some(ZoneUsage { elements, element_size, bytes, pressure: classify_zone_pressure(bytes) })
    })
}

/// `probeMemoryPressure()`: XNU's NORMAL=1, WARN=2, CRITICAL=4; anything
/// else is unknown.
pub fn probe_memory_pressure(deps: &Deps) -> MemoryProbe {
    bounded(deps, "sysctl", &["-n", "kern.memorystatus_vm_pressure_level"], 1_000, |output| match js_trim(output) {
        "1" => Some(MemoryReading { pressure: "normal", level: 1 }),
        "2" => Some(MemoryReading { pressure: "warn", level: 2 }),
        "4" => Some(MemoryReading { pressure: "critical", level: 4 }),
        _ => None,
    })
}

/// `classifyZonePressure(bytes)`.
pub fn classify_zone_pressure(bytes: f64) -> &'static str {
    if bytes >= CRITICAL_BYTES {
        "critical"
    } else if bytes >= WARN_BYTES {
        "warn"
    } else {
        "ok"
    }
}

/// `Number(s)` for a whitespace-free field: decimal, hex, octal or binary
/// literals and `Infinity`; `None` for NaN or a missing field.
fn js_number_of(s: Option<&str>) -> Option<f64> {
    let s = s?;
    if s.is_empty() {
        return Some(0.0);
    }
    let radix = |p: &str| s.strip_prefix(p).or_else(|| s.strip_prefix(&p.to_uppercase()));
    for (prefix, r) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = radix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(r)) {
                return None;
            }
            return Some(digits.chars().fold(0.0, |n, c| n * r as f64 + c.to_digit(r).unwrap() as f64));
        }
    }
    match s {
        "Infinity" | "+Infinity" => return Some(f64::INFINITY),
        "-Infinity" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    if !s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-')) {
        return None;
    }
    s.parse::<f64>().ok()
}

/// `parseZprintOutput(output, zoneName)`: the zone's `elem size` and `cur
/// inuse` columns.
pub fn parse_zprint_output(output: &str, zone_name: &str) -> Option<(f64, f64)> {
    for line in output.split('\n') {
        let fields: Vec<&str> = js_trim(line).split(|c: char| c.is_whitespace() || c == '\u{feff}').filter(|f| !f.is_empty()).collect();
        if fields.first().copied().unwrap_or("") != zone_name {
            continue;
        }
        let integer = |v: Option<f64>| v.filter(|n| n.is_finite() && n.fract() == 0.0);
        let element_size = integer(js_number_of(fields.get(1).copied())).filter(|n| *n > 0.0)?;
        let elements = integer(js_number_of(fields.get(6).copied())).filter(|n| *n >= 0.0)?;
        return Some((elements, element_size));
    }
    None
}

/// `n.toLocaleString()` for a whole number, in the en-US grouping Node uses.
fn grouped(n: f64) -> String {
    let digits = format!("{}", n.abs() as u64);
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0.0 { format!("-{out}") } else { out }
}

/// `formatZoneUsage(usage)`.
pub fn format_zone_usage(usage: &ZoneUsage) -> String {
    let gib = usage.bytes / 1024f64.powi(3);
    format!("{ZONE_NAME} at {gib:.2}GiB ({} elements)", grouped(usage.elements))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Verbatim `zprint data.kalloc.1024` output from Node's test.
    const REAL_OUTPUT: &str = "                            elem         cur         max        cur         max         cur  alloc  alloc    \nzone name                   size        size        size      #elts       #elts       inuse   size  count    \n-------------------------------------------------------------------------------------------------------------\ndata.kalloc.1024            1024          0K          0K          0           0        3416     0K      0   ";

    fn with<R>(darwin: bool, run: &dyn Fn(&str, &[&str], u64) -> Result<String, RunError>, f: impl FnOnce(&Deps) -> R) -> R {
        let t = Cell::new(0.0);
        let wall = || 1_765_300_000_000.0;
        let mono = || {
            t.set(t.get() + 1.25);
            t.get()
        };
        f(&Deps { darwin, wall_now: &wall, monotonic_now: &mono, run })
    }

    #[test]
    fn zprint_parses_the_real_report() {
        assert_eq!(parse_zprint_output(REAL_OUTPUT, ZONE_NAME), Some((3416.0, 1024.0)));
        assert_eq!(parse_zprint_output("data.kalloc.1024 0 0K", ZONE_NAME), None);
        assert_eq!(parse_zprint_output("data.kalloc.1024 0x400 a b c d 7", ZONE_NAME), Some((7.0, 1024.0)));
        assert_eq!(parse_zprint_output("data.kalloc.1024 1024 a b c d", ZONE_NAME), None);
        assert_eq!(parse_zprint_output("data.kalloc.1024 1024 a b c d -1", ZONE_NAME), None);
        assert_eq!(parse_zprint_output("other 1024 a b c d 1", ZONE_NAME), None);
    }

    #[test]
    fn zone_classes_and_format() {
        assert_eq!(classify_zone_pressure(WARN_BYTES - 1.0), "ok");
        assert_eq!(classify_zone_pressure(WARN_BYTES), "warn");
        assert_eq!(classify_zone_pressure(CRITICAL_BYTES), "critical");
        let usage = ZoneUsage { elements: 5_255_225.0, element_size: 1024.0, bytes: 5_255_225.0 * 1024.0, pressure: "warn" };
        assert_eq!(format_zone_usage(&usage), "data.kalloc.1024 at 5.01GiB (5,255,225 elements)");
        assert_eq!(grouped(999.0), "999");
        assert_eq!(grouped(1000.0), "1,000");
    }

    /// The strings Node's `formatPressureProbe` gave for the same inputs
    /// (`~/.local/state/gmax-handover/r6-3g/node-refusals.jsonl`).
    #[test]
    fn probe_outcomes_format_as_node_does() {
        let ok = |s: &'static str| move |_: &str, _: &[&str], _: u64| Ok::<_, RunError>(s.to_string());
        let warn = with(true, &ok("2\n"), probe_memory_pressure);
        assert_eq!(warn.known(), Some(&MemoryReading { pressure: "warn", level: 2 }));
        assert_eq!(format_pressure_probe(&warn), r#"{"status":"known","sampledAtMs":1765300000000,"durationMs":1.25,"outputBytes":2}"#);
        let parse = with(true, &ok("7\n"), probe_memory_pressure);
        assert_eq!(
            format_pressure_probe(&parse),
            r#"{"status":"unknown","sampledAtMs":1765300000000,"durationMs":1.25,"outputBytes":2,"reason":"parse","errorCode":null,"exitCode":null,"signal":null}"#
        );
        let fail = |e: RunError| move |_: &str, _: &[&str], _: u64| Err::<String, _>(e.clone());
        let exit = with(true, &fail(RunError { status: Some(1.0), stdout_bytes: 3, ..Default::default() }), probe_memory_pressure);
        assert!(format_pressure_probe(&exit).ends_with(r#""outputBytes":3,"reason":"exit","errorCode":null,"exitCode":1,"signal":null}"#));
        let timeout = RunError { code: Some("ETIMEDOUT".into()), signal: Some("SIGTERM".into()), ..Default::default() };
        let timeout = with(true, &fail(timeout), probe_memory_pressure);
        assert!(format_pressure_probe(&timeout).ends_with(r#""reason":"timeout","errorCode":"ETIMEDOUT","exitCode":null,"signal":"SIGTERM"}"#));
        let full = RunError { code: Some("ENOBUFS".into()), signal: Some("SIGTERM".into()), stdout_bytes: 10, ..Default::default() };
        let full = with(true, &fail(full), probe_memory_pressure);
        assert!(format_pressure_probe(&full).ends_with(r#""outputBytes":10,"reason":"output-limit","errorCode":"ENOBUFS","exitCode":null,"signal":"SIGTERM"}"#));
        let enoent = with(true, &fail(RunError { code: Some("ENOENT".into()), ..Default::default() }), probe_memory_pressure);
        assert!(format_pressure_probe(&enoent).ends_with(r#""reason":"execution","errorCode":"ENOENT","exitCode":null,"signal":null}"#));
        let other = RunError { code: Some("EIO".into()), status: Some(2.5), signal: Some("SIGHUP".into()), stdout_bytes: 0 };
        let other = with(true, &fail(other), probe_memory_pressure);
        assert!(format_pressure_probe(&other).ends_with(r#""reason":"execution","errorCode":"UNKNOWN","exitCode":null,"signal":null}"#));
        let off = with(false, &ok("4\n"), probe_memory_pressure);
        assert_eq!(off.status, Status::Unsupported);
        let zone = with(true, &ok(REAL_OUTPUT), probe_kernel_zone_usage);
        assert_eq!(zone.known().map(|u| (u.bytes, u.pressure)), Some((3416.0 * 1024.0, "ok")));
    }

    #[test]
    fn a_live_probe_off_macos_runs_nothing() {
        if cfg!(target_os = "macos") {
            return;
        }
        assert_eq!(probe_kernel_zone_usage(&Deps::live()).status, Status::Unsupported);
        assert_eq!(probe_memory_pressure(&Deps::live()).status, Status::Unsupported);
    }

    #[test]
    fn the_bounded_runner_reports_exit_timeout_and_absence() {
        assert_eq!(run_bounded("sh", &["-c", "printf 4"], 1_000).as_deref(), Ok("4"));
        let exit = run_bounded("sh", &["-c", "printf ab; exit 3"], 1_000).unwrap_err();
        assert_eq!((exit.status, exit.code.as_deref(), exit.stdout_bytes), (Some(3.0), None, 2));
        let slow = run_bounded("sleep", &["5"], 50).unwrap_err();
        assert_eq!((slow.code.as_deref(), slow.signal.as_deref()), (Some("ETIMEDOUT"), Some("SIGTERM")));
        let missing = run_bounded("/nonexistent/gmaxd-probe", &[], 50).unwrap_err();
        assert_eq!(missing.code.as_deref(), Some("ENOENT"));
    }
}
