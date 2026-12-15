//! The host-side parts `status` prints, each from the Node helper named:
//! CPU capacity (`cpu-capacity.ts`), the worker settings (`config.ts`,
//! `WorkerPool.getCpuConfiguration`), the
//! background-embedding route, the host and resource snapshots (`host-resource.ts`, `resource-snapshot.ts`) and the
//! maintenance containment receipt (`maintenance-policy.ts`).

use crate::maint::cleanup::FULL_TABLE_MAINTENANCE_DISABLED_REASON;
use crate::maint::host as mhost;
use serde_json::{Map, Value, json};
use std::path::Path;

/// `CpuCapacity` from `detectCpuCapacity` on Linux. `read` reads a file.
pub fn cpu_capacity(affinity: Option<usize>, read: &dyn Fn(&str) -> Option<String>) -> Value {
    let affinity_cpus = affinity.map(|n| n.max(1) as f64);
    let mut quota: Option<f64> = None;
    let mut effective = affinity_cpus.unwrap_or(1.0);
    let finish = |quota: Option<f64>, status: &str, effective: f64| {
        json!({
            "affinityCpus": affinity_cpus.map(js),
            "quotaCpus": quota.map(js),
            "quotaStatus": status,
            "effectiveCpus": js(effective),
        })
    };
    let Some(cgroup) = read("/proc/self/cgroup") else { return finish(None, "unavailable", effective) };
    let Some(relative) = cgroup.split('\n').find_map(|l| l.strip_prefix("0::")).map(str::to_string) else {
        return finish(None, "unavailable", effective);
    };
    if !relative.starts_with('/') || relative.split('/').any(|p| p == "..") {
        return finish(None, "unavailable", effective);
    }
    let root = "/sys/fs/cgroup";
    let (mut readable, mut incomplete) = (false, false);
    let mut current = crate::walk::node_path::resolve(&format!("{root}{relative}"));
    while current == root || current.starts_with(&format!("{root}/")) {
        match read(&format!("{current}/cpu.max")) {
            Some(text) => {
                let mut parts = text.split_whitespace();
                let (q, p) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
                let safe = |s: &str| s.parse::<f64>().ok().filter(|v| *v <= 9_007_199_254_740_991.0);
                if digits(q) && digits(p) {
                    match (safe(q), safe(p)) {
                        (Some(q), Some(p)) if q > 0.0 && p > 0.0 => {
                            readable = true;
                            quota = Some(quota.unwrap_or(f64::INFINITY).min(q / p));
                            effective = effective.min((q / p).floor().max(1.0));
                        }
                        _ => incomplete = true,
                    }
                } else if q == "max" && digits(p) && safe(p).is_some_and(|p| p > 0.0) {
                    readable = true;
                } else {
                    incomplete = true;
                }
            }
            None => incomplete = true,
        }
        if current == root {
            break;
        }
        current = crate::walk::node_path::dirname(&current);
    }
    let status = if !readable {
        "unavailable"
    } else if incomplete {
        "partial"
    } else if quota.is_none() {
        "unlimited"
    } else {
        "limited"
    };
    finish(quota, status, effective)
}

fn js(v: f64) -> Value {
    crate::generation::js_number(v)
}

/// `os.availableParallelism()` on Linux: libuv 1.52.1's
/// `uv_available_parallelism`, the affinity count lowered to the cgroup CPU
/// limit `uv__get_constrained_cpu` reads.
pub fn affinity_cpus() -> Option<usize> {
    Some(available_parallelism(affinity_count(), &slurp))
}

/// libuv's count on Windows, where no cgroup lowers it.
#[cfg(windows)]
fn affinity_count() -> i64 {
    crate::sys::host::cpu_count()
}

/// `sched_getaffinity`'s count, or `sysconf(_SC_NPROCESSORS_ONLN)`.
#[cfg(target_os = "linux")]
fn affinity_count() -> i64 {
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    if unsafe { libc::sched_getaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &mut set) } == 0 {
        return unsafe { libc::CPU_COUNT(&set) } as i64;
    }
    unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) as i64 }
}

/// libuv's count on macOS, which has no affinity call:
/// `sysconf(_SC_NPROCESSORS_ONLN)`.
#[cfg(all(unix, not(target_os = "linux")))]
fn affinity_count() -> i64 {
    unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) as i64 }
}

fn available_parallelism(mut rc: i64, slurp: &dyn Fn(&[u8], usize) -> Option<Vec<u8>>) -> usize {
    if let Some(quota) = constrained_cpu(slurp)
        && quota > 0
        && quota < rc
    {
        rc = quota;
    }
    rc.max(1) as usize
}

/// `uv__slurp(file, buf, len)`: 1 read of at most `len - 1` bytes, as a C
/// string.
fn slurp(file: &[u8], len: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut f = std::fs::File::open(crate::sys::fs::path_from_bytes(file)?).ok()?;
    let mut buf = vec![0u8; len - 1];
    let n = loop {
        match f.read(&mut buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            r => break r.ok()?,
        }
    };
    buf.truncate(n);
    Some(c_str(buf))
}

fn c_str(mut b: Vec<u8>) -> Vec<u8> {
    if let Some(i) = b.iter().position(|&c| c == 0) {
        b.truncate(i);
    }
    b
}

/// `snprintf` into a buffer of `size` bytes.
fn fit(mut b: Vec<u8>, size: usize) -> Vec<u8> {
    b.truncate(size - 1);
    b
}

fn until_newline(b: &[u8]) -> &[u8] {
    &b[..b.iter().position(|&c| c == b'\n').unwrap_or(b.len())]
}

/// `sscanf`'s `%lld` from `at`: spaces, a sign and base-10 digits, held at
/// the `long long` bounds; the value and where it stopped.
fn scan_ll(b: &[u8], at: usize) -> Option<(i64, usize)> {
    let mut i = at;
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    let neg = match b.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let start = i;
    let mut n: i64 = 0;
    while let Some(d) = b.get(i).filter(|c| c.is_ascii_digit()) {
        let d = (d - b'0') as i64;
        n = if neg { n.saturating_mul(10).saturating_sub(d) } else { n.saturating_mul(10).saturating_add(d) };
        i += 1;
    }
    (i > start).then_some((n, i))
}

/// `uv__get_constrained_cpu`: `None` where libuv returns an error.
fn constrained_cpu(slurp: &dyn Fn(&[u8], usize) -> Option<Vec<u8>>) -> Option<i64> {
    let cgroup = slurp(b"/proc/self/cgroup", 1024)?;
    if cgroup.starts_with(b"0::/") { cgroupv2_cpu(&cgroup, slurp) } else { cgroupv1_cpu(&cgroup, slurp) }
}

/// `uv__get_cgroupv2_constrained_cpu`: each limited level overwrites the
/// quota, so the level nearest the root wins.
fn cgroupv2_cpu(cgroup: &[u8], slurp: &dyn Fn(&[u8], usize) -> Option<Vec<u8>>) -> Option<i64> {
    const MOUNT: &[u8] = b"/sys/fs/cgroup";
    let relative = until_newline(&cgroup[4..]);
    let under = |tail: &[u8]| [MOUNT, b"/", relative, tail].concat();
    slurp(&fit(under(b"/cgroup.controllers"), 256), 1024)?;
    let mut path = fit(under(b""), 256);
    let mut quota = 0i64;
    while path.starts_with(MOUNT) {
        if let Some(text) = slurp(&[&path[..], b"/cpu.max"].concat(), 16)
            && !text.starts_with(b"max")
            && let Some((limit, at)) = scan_ll(&text, 0)
            && let Some((period, _)) = scan_ll(&text, at)
            && period != 0
        {
            quota = limit.wrapping_div(period);
            if quota == 0 {
                quota = 1;
            }
        }
        let Some(slash) = path.iter().rposition(|&c| c == b'/') else { break };
        if path == MOUNT {
            break;
        }
        path.truncate(slash);
    }
    Some(quota)
}

/// `uv__get_cgroupv1_constrained_cpu`, with its path taken from just after
/// the first `:cpu,`.
fn cgroupv1_cpu(cgroup: &[u8], slurp: &dyn Fn(&[u8], usize) -> Option<Vec<u8>>) -> Option<i64> {
    let at = cgroup.windows(5).position(|w| w == b":cpu,")? + 5;
    let controller = until_newline(&cgroup[at..]);
    let read = |file: &[u8]| {
        let text = slurp(&fit([b"/sys/fs/cgroup/", controller, b"/", file].concat(), 256), 1024)?;
        scan_ll(&text, 0).map(|(n, _)| n)
    };
    let quota = read(b"cpu.cfs_quota_us")?;
    let period = read(b"cpu.cfs_period_us")?;
    (period != 0).then(|| quota.wrapping_div(period))
}

/// `os.cpus().length || 1`.
pub fn core_count() -> usize {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .map(|t| t.lines().filter(|l| l.starts_with("processor")).count())
        .filter(|n| *n > 0)
        .unwrap_or(1)
}

pub fn read_text(file: &str) -> Option<String> {
    std::fs::read_to_string(file).ok()
}

/// `Number.parseInt(s, 10)`: leading whitespace, a sign and the digits that
/// follow; `None` for NaN.
fn parse_int(s: &str) -> Option<f64> {
    let t = s.trim_start();
    let (neg, rest) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let n = digits.parse::<f64>().ok()?;
    Some(if neg { -n } else { n })
}

/// `defaultWorkerThreads(cores)`.
fn default_worker_threads(cores: f64) -> f64 {
    let target = 4f64.min(2f64.max((cores * 0.5).floor()));
    1f64.max(target.min(cores))
}

/// `parseWorkerThreads(value, cores)`.
fn parse_worker_threads(value: Option<&Value>, cores: f64) -> Option<f64> {
    let n = match value? {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) if !s.trim().is_empty() && s.trim().bytes().all(|b| b.is_ascii_digit()) => s.trim().parse().ok()?,
        _ => return None,
    };
    (n.fract() == 0.0 && n >= 1.0 && n <= cores).then_some(n)
}

/// `resolveWorkerThreads({ env, configValue, cpuBudget })` as
/// `{ value, source }`.
pub fn resolve_worker_threads(env: Option<&str>, config_value: Option<&Value>, cpu_budget: Option<f64>) -> (f64, &'static str) {
    let cores = core_count() as f64;
    if let Some(n) = env.and_then(parse_int).filter(|n| *n > 0.0) {
        return (n, "env");
    }
    if let Some(n) = parse_worker_threads(config_value, cores) {
        return (n, "config");
    }
    let budget = cpu_budget.unwrap_or_else(|| effective_cpus(&cpu_capacity(affinity_cpus(), &read_text)));
    let available = if budget.is_finite() { cores.min(1f64.max(budget.floor())) } else { cores };
    (default_worker_threads(available), "default")
}

fn effective_cpus(capacity: &Value) -> f64 {
    capacity["effectiveCpus"].as_f64().unwrap_or(1.0)
}

/// What the daemon resolves once at start: `WORKER_THREADS_SETTING` and the
/// pool's `getCpuConfiguration()`.
pub struct Workers {
    pub setting: Value,
    pub cpu: Value,
}

/// `WORKER_THREADS_SETTING` (read at load) and the pool's CPU configuration
/// from `new WorkerPool()`, for the daemon home `home`.
pub fn workers(home: &Path) -> Workers {
    let config_value = std::fs::read_to_string(home.join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("workerThreads").cloned());
    let env = std::env::var("GMAX_WORKER_THREADS").ok();
    let (value, source) = resolve_worker_threads(env.as_deref(), config_value.as_ref(), None);
    let capacity = cpu_capacity(affinity_cpus(), &read_text);
    let effective = effective_cpus(&capacity);
    let cap = effective.floor().max(1.0);
    let max_workers = if value.max(1.0) <= cap { value.max(1.0) } else { cap };
    let file_cpu_limit = (effective - 1.0).max(1.0);
    let automatic = resolve_worker_threads(None, None, Some(effective)).0;
    let background = file_cpu_limit.min((max_workers - 1.0).max(1.0));
    Workers {
        setting: json!({"value": js(value), "source": source}),
        cpu: json!({
            "capacity": capacity,
            "maxWorkers": js(max_workers),
            "automaticWorkerThreads": js(automatic),
            "backgroundIndexingLimit": js(background),
        }),
    }
}

/// The pool's `GMAX_ONNX_THREADS` for its workers, as `new WorkerPool()` sets
/// it once: `onnxThreadsFor(effectiveCpus, backgroundIndexingLimit())`. It
/// replaces an inherited `GMAX_ONNX_THREADS`, as the pool's embedding
/// environment does over `process.env` at each fork.
pub fn pool_onnx_threads(home: &Path) -> usize {
    let w = workers(home);
    let background = w.cpu["backgroundIndexingLimit"].as_f64().unwrap_or(1.0);
    crate::embed::onnx_threads_for(effective_cpus(&w.cpu["capacity"]), background)
}

/// `backgroundEmbeddingStatus()`: a local route answers local and idle.
/// gmaxd refuses every other route (`background_embedding_refusal`), so
/// that refusal is the remote state's reason.
pub fn background_embedding(home: &Path) -> Value {
    match crate::walk::watch::control::background_embedding_refusal(home) {
        None => json!({"mode": "local", "state": "local", "active": false}),
        Some(reason) => json!({"mode": "remote", "state": "error", "active": false, "reason": reason}),
    }
}

/// `sampleHostResources()` with its default deps, as `logResourceSnapshot`
/// takes it at a paused reason: probed on macOS, nothing probed elsewhere.
/// The macOS sample runs commands for up to 3 s.
pub fn host_snapshot(now_ms: i64) -> Value {
    if cfg!(target_os = "macos") {
        let sampler = crate::cli::admin::budget::Sampler {
            sample_timeout_ms: 3000.0,
            kernel_probe_timeout_ms: 500.0,
            command_probe_timeout_ms: 500.0,
            footprint_probe_timeout_ms: 1500.0,
            retry_warning_pressure: false,
            ..crate::cli::admin::budget::Sampler::live()
        };
        return sampler.sample(&[], &[]).to_json();
    }
    let platform = match std::env::consts::OS {
        "windows" => "win32",
        other => other,
    };
    json!({
        "at": now_ms,
        "completedAt": now_ms,
        "platform": platform,
        "processes": [],
        "aggregateFootprintMb": null,
        "physicalFreeMb": null,
        "swapUsedMb": null,
        "memoryPressure": "unsupported",
        "kernelPressure": "unsupported",
        "kernelBytes": null,
        "incompleteReasons": [],
    })
}

/// The counters `buildResourceSnapshot` takes.
pub struct Counters {
    pub reason: String,
    pub lance_cache_bytes: Option<u64>,
    pub workers: usize,
    pub pending_files: usize,
    pub operations: usize,
    pub host: Option<Value>,
}

/// `buildResourceSnapshot(counters)`. Node's V8 heap, external and array
/// buffer figures have no counterpart in a Rust process: heap is the
/// process's anonymous memory and the other 2 are 0.
pub fn resource_snapshot(c: Counters, now_ms: i64) -> Value {
    let mb = |bytes: u64| ((bytes as f64) / 1024.0 / 1024.0).round();
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let kb = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(0)
            * 1024
    };
    let mut m = Map::new();
    m.insert("at".into(), json!(now_ms));
    m.insert("reason".into(), json!(c.reason));
    m.insert("footprintMb".into(), Value::Null);
    m.insert("rssMb".into(), js(mb(kb("VmRSS:"))));
    m.insert("heapUsedMb".into(), js(mb(kb("RssAnon:"))));
    m.insert("externalMb".into(), js(0.0));
    m.insert("arrayBuffersMb".into(), js(0.0));
    m.insert("lanceCacheMb".into(), c.lance_cache_bytes.map_or(Value::Null, |b| js(mb(b))));
    m.insert("workers".into(), json!(c.workers));
    m.insert("pendingFiles".into(), json!(c.pending_files));
    m.insert("operations".into(), json!(c.operations));
    m.insert("maintenance".into(), json!(false));
    if let Some(h) = c.host {
        m.insert("host".into(), h);
    }
    Value::Object(m)
}

/// `skippedCompaction(reason)`.
pub fn skipped_compaction(reason: &str, now_ms: i64) -> Value {
    json!({"status": "skipped", "reason": reason, "at": now_ms, "attempts": 0, "elapsedMs": 0})
}

/// `recordMaintenanceContainment(storeDir)`: keep a valid zero-rewrite
/// receipt, else write a fresh one; any failure still answers disabled.
pub fn record_maintenance_containment(store_dir: &Path) -> String {
    let recorded = (|| -> anyhow::Result<()> {
        use crate::sys::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(store_dir)?;
        let identity = mhost::realpath(store_dir)?;
        let id = mhost::identity_string(&identity);
        let target = identity.join(".gmax-maintenance-policy.json");
        if let Some(previous) = mhost::read_receipt(&target, false)? {
            let kept = previous["schemaVersion"] == 1
                && previous["storeIdentity"].as_str() == Some(&id)
                && previous["mode"] == "disabled"
                && previous["rewriteBudgetBytes"] == 0
                && previous["cleanupPending"].is_boolean()
                && previous["reason"] == FULL_TABLE_MAINTENANCE_DISABLED_REASON;
            if kept {
                crate::sys::fs::set_mode(&target, 0o600)?;
                return Ok(());
            }
        }
        let policy = json!({
            "schemaVersion": 1,
            "storeIdentity": id,
            "mode": "disabled",
            "reason": FULL_TABLE_MAINTENANCE_DISABLED_REASON,
            "recordedAt": mhost::now_ms(),
            "rewriteBudgetBytes": 0,
            "cleanupPending": true,
        });
        mhost::write_receipt(&identity, &target, |u| identity.join(format!(".gmax-maintenance-{u}.tmp")), &policy)
    })();
    match recorded {
        Ok(()) => FULL_TABLE_MAINTENANCE_DISABLED_REASON.to_string(),
        Err(_) => format!("{FULL_TABLE_MAINTENANCE_DISABLED_REASON}; persistent policy unavailable or invalid (still disabled)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader(files: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |f| files.iter().find(|(k, _)| *k == f).map(|(_, v)| v.to_string())
    }

    #[test]
    fn cpu_capacity_reads_the_cgroup_chain() {
        let limited = reader(&[
            ("/proc/self/cgroup", "0::/user.slice/run.scope\n"),
            ("/sys/fs/cgroup/user.slice/run.scope/cpu.max", "400000 100000\n"),
            ("/sys/fs/cgroup/user.slice/cpu.max", "max 100000\n"),
            ("/sys/fs/cgroup/cpu.max", "max 100000\n"),
        ]);
        assert_eq!(
            cpu_capacity(Some(16), &limited),
            json!({"affinityCpus": 16, "quotaCpus": 4, "quotaStatus": "limited", "effectiveCpus": 4})
        );
        let partial = reader(&[("/proc/self/cgroup", "0::/a\n"), ("/sys/fs/cgroup/cpu.max", "max 100000\n")]);
        assert_eq!(
            cpu_capacity(Some(8), &partial),
            json!({"affinityCpus": 8, "quotaCpus": null, "quotaStatus": "partial", "effectiveCpus": 8})
        );
        assert_eq!(cpu_capacity(Some(2), &reader(&[]))["quotaStatus"], "unavailable");
    }

    fn slurper(files: &'static [(&'static str, &'static str)]) -> impl Fn(&[u8], usize) -> Option<Vec<u8>> {
        move |f, len| {
            let text = files.iter().find(|(k, _)| k.as_bytes() == f)?.1.as_bytes();
            Some(c_str(text[..text.len().min(len - 1)].to_vec()))
        }
    }

    const SCOPE: &str = "0::/user.slice/run.scope\n";
    const CONTROLLERS: (&str, &str) = ("/sys/fs/cgroup/user.slice/run.scope/cgroup.controllers", "cpu memory\n");

    #[test]
    fn available_parallelism_reads_cgroup_v2_as_libuv_does() {
        let limited = slurper(&[
            ("/proc/self/cgroup", SCOPE),
            CONTROLLERS,
            ("/sys/fs/cgroup/user.slice/run.scope/cpu.max", "400000 100000\n"),
            ("/sys/fs/cgroup/user.slice/cpu.max", "max 100000\n"),
        ]);
        assert_eq!(available_parallelism(24, &limited), 4);
        let nested = slurper(&[
            ("/proc/self/cgroup", SCOPE),
            CONTROLLERS,
            ("/sys/fs/cgroup/user.slice/run.scope/cpu.max", "200000 100000\n"),
            ("/sys/fs/cgroup/user.slice/cpu.max", "800000 100000\n"),
        ]);
        assert_eq!(available_parallelism(24, &nested), 8, "the level nearest the root wins");
        let fraction = slurper(&[
            ("/proc/self/cgroup", SCOPE),
            CONTROLLERS,
            ("/sys/fs/cgroup/user.slice/run.scope/cpu.max", "50000 100000\n"),
        ]);
        assert_eq!(available_parallelism(24, &fraction), 1);
        assert_eq!(available_parallelism(3, &limited), 3, "a quota at or above the count leaves it");
        let no_controllers = slurper(&[
            ("/proc/self/cgroup", SCOPE),
            ("/sys/fs/cgroup/user.slice/run.scope/cpu.max", "400000 100000\n"),
        ]);
        assert_eq!(available_parallelism(24, &no_controllers), 24);
        let skipped = slurper(&[
            ("/proc/self/cgroup", SCOPE),
            CONTROLLERS,
            ("/sys/fs/cgroup/user.slice/run.scope/cpu.max", "12345678901234567 100000\n"),
            ("/sys/fs/cgroup/user.slice/cpu.max", "200000 0\n"),
            ("/sys/fs/cgroup/cpu.max", "maxed\n"),
        ]);
        assert_eq!(available_parallelism(24, &skipped), 24, "a cut-off, zero-period or max line is skipped");
        let later_line = slurper(&[("/proc/self/cgroup", "1:name=x:/\n0::/user.slice/run.scope\n"), CONTROLLERS]);
        assert_eq!(constrained_cpu(&later_line), None, "only a file starting with 0::/ is v2");
        assert_eq!(available_parallelism(0, &slurper(&[])), 1);
    }

    #[test]
    fn available_parallelism_reads_cgroup_v1_as_libuv_does() {
        let v1 = slurper(&[
            ("/proc/self/cgroup", "4:cpu,cpuacct:/a\n"),
            ("/sys/fs/cgroup/cpuacct:/a/cpu.cfs_quota_us", "300000\n"),
            ("/sys/fs/cgroup/cpuacct:/a/cpu.cfs_period_us", "100000\n"),
        ]);
        assert_eq!(available_parallelism(24, &v1), 3);
        let unlimited = slurper(&[
            ("/proc/self/cgroup", "4:cpu,cpuacct:/a\n"),
            ("/sys/fs/cgroup/cpuacct:/a/cpu.cfs_quota_us", "-1\n"),
            ("/sys/fs/cgroup/cpuacct:/a/cpu.cfs_period_us", "100000\n"),
        ]);
        assert_eq!(available_parallelism(24, &unlimited), 24);
    }

    #[test]
    fn skipped_compaction_shape() {
        assert_eq!(
            skipped_compaction("r", 5),
            json!({"status": "skipped", "reason": "r", "at": 5, "attempts": 0, "elapsedMs": 0})
        );
    }
}
