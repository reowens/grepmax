//! The host-side parts `status` prints, each from the Node helper named:
//! CPU capacity (`cpu-capacity.ts`), the worker settings (`config.ts`,
//! `WorkerPool.getCpuConfiguration`), the MLX manager's status, the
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

/// `os.availableParallelism()`: the CPUs this process may run on.
pub fn affinity_cpus() -> Option<usize> {
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::sched_getaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &mut set) };
    if r != 0 {
        return std::thread::available_parallelism().ok().map(|n| n.get());
    }
    Some(unsafe { libc::CPU_COUNT(&set) } as usize)
}

/// `os.cpus().length || 1`.
fn core_count() -> usize {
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
fn resolve_worker_threads(env: Option<&str>, config_value: Option<&Value>, cpu_budget: Option<f64>) -> (f64, &'static str) {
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

/// `DEFAULT_MLX_EMBED_MODEL`.
const DEFAULT_MLX_EMBED_MODEL: &str = "ibm-granite/granite-embedding-small-english-r2";

/// `mlxServerManager.getStatus()` for a manager never enabled: gmaxd embeds
/// on the CPU and starts no MLX server.
pub fn mlx_status() -> Value {
    let port = parse_int(&std::env::var("MLX_EMBED_PORT").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "8100".into()));
    json!({
        "enabled": false,
        "state": "stopped",
        "port": port.map(js),
        "model": DEFAULT_MLX_EMBED_MODEL,
        "pid": null,
    })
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

/// `sampleHostResources()` off macOS: nothing is probed.
pub fn host_snapshot(now_ms: i64) -> Value {
    json!({
        "at": now_ms,
        "completedAt": now_ms,
        "platform": "linux",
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
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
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
                std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))?;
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

    #[test]
    fn skipped_compaction_shape() {
        assert_eq!(
            skipped_compaction("r", 5),
            json!({"status": "skipped", "reason": "r", "at": 5, "attempts": 0, "elapsedMs": 0})
        );
    }
}
