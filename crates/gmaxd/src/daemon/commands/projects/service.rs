//! The daemon's service: `status`, `pause` (`pauseWork`), `serviceStatus`,
//! the paused-read rules (`paused-reads.ts`) and the state `status` prints
//! that gmaxd keeps (the resource snapshot and the compaction receipt).
//! The paused gate itself is `indexing::ops::admit`.

use super::host;
use crate::daemon::commands::indexing::ops::{self, Refusal, is_paused_read};
use crate::daemon::eligibility;
use crate::generation::registry::load_registry;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::Mutex;

/// `PAUSED_RESULT_LIMIT`.
pub const PAUSED_RESULT_LIMIT: i64 = 20;
/// The answer cap a paused read verb is held to.
pub const PAUSED_ANSWER_BYTES: usize = 262_144;

fn identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// `validatePausedRead(name, payload)`.
pub fn validate_paused_read(name: &str, payload: &Map<String, Value>) -> Result<(), Refusal> {
    if !is_paused_read(name) {
        return Err(Refusal::paused(&format!("{name} needs the full service")));
    }
    if name == "graph.resolve" {
        let ok = payload
            .get("target")
            .and_then(Value::as_str)
            .is_some_and(|t| t.encode_utf16().count() <= 4096 && identifier(t));
        if !ok {
            return Err(Refusal::paused(
                "file-wide symbol enumeration is paused; use an exact symbol or bounded file lookup",
            ));
        }
    }
    if name == "rows.skeleton" && !payload.get("path").is_some_and(Value::is_string) {
        return Err(Refusal::paused("paused skeleton lookup requires an exact file path"));
    }
    if name != "rows.locate" {
        return Ok(());
    }
    let matches: &[Value] = payload.get("matches").and_then(Value::as_array).map_or(&[], |v| v.as_slice());
    // `Number(payload.limit)`; only a whole number from 1 to 20 passes.
    let limit = match payload.get("limit") {
        None => Some(PAUSED_RESULT_LIMIT as f64),
        Some(v) => js_number(v),
    };
    let limit_ok = limit.is_some_and(|l| l.fract() == 0.0 && (1.0..=PAUSED_RESULT_LIMIT as f64).contains(&l));
    let kinds_ok = matches.iter().all(|m| {
        let kind = m.get("kind").map(crate::verbs::js_to_string);
        m.is_object() && matches!(kind.as_deref(), Some("definedSymbol" | "path"))
    });
    if matches.len() > 4 || !limit_ok || payload.get("scoped") == Some(&Value::Bool(false)) || !kinds_ok {
        return Err(Refusal::paused("use at most four scoped symbol/file lookups with a limit of 20"));
    }
    Ok(())
}

/// `Number(v)` for the values a wire payload holds; `None` for NaN.
fn js_number(v: &Value) -> Option<f64> {
    match v {
        Value::Null => Some(0.0),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() { Some(0.0) } else { t.parse::<f64>().ok().filter(|f| f.is_finite()) }
        }
        Value::Array(a) if a.is_empty() => Some(0.0),
        Value::Array(a) if a.len() == 1 => js_number(&a[0]),
        _ => None,
    }
}

/// `serviceStatus()`.
pub fn service_status() -> Value {
    match ops::paused_reason() {
        None => json!({"mode": "active"}),
        Some(reason) => json!({"mode": "paused", "reason": reason}),
    }
}

/// What `status` prints that gmaxd keeps between requests.
pub struct Service {
    /// `lastResourceSnapshot`.
    snapshot: Mutex<Option<Value>>,
    /// `vectorDb.compactionStatus()`: the containment receipt recorded at
    /// startup; the paused reader starts with none.
    compaction: Mutex<Option<Value>>,
    workers: host::Workers,
}

impl Service {
    /// Startup: the worker settings and `recordMaintenanceContainment`,
    /// which leaves compaction skipped with its reason. A paused start runs
    /// no maintenance loop, so it records nothing and has no receipt.
    pub fn new(home: &Path, store_dir: &Path, paused: bool) -> Self {
        let compaction = (!paused).then(|| {
            let reason = host::record_maintenance_containment(store_dir);
            host::skipped_compaction(&reason, crate::maint::host::now_ms())
        });
        Service {
            snapshot: Mutex::new(None),
            compaction: Mutex::new(compaction),
            workers: host::workers(home),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The `status` answer, in Node's key order. A paused daemon has no worker
/// pool, so `workers` is 0 and the pool's 2 configurations are null; an
/// active one counts its in-process embedder as 1 worker.
pub fn status(server: &crate::Server) -> Value {
    let paused = ops::paused_reason().is_some();
    let entries = load_registry(&server.home).unwrap_or_default();
    let projects: Vec<Value> = server
        .projects
        .watched_roots()
        .into_iter()
        .map(|root| {
            let state = server.projects.index_state(&root, eligibility::status(&entries, &root));
            let status = if state["failedFiles"].as_u64().unwrap_or(0) > 0 || state["degraded"] == true {
                "degraded"
            } else if state["indexing"] == true {
                "syncing"
            } else {
                "watching"
            };
            json!({"root": root, "status": status, "indexState": state})
        })
        .collect();
    let leases: Vec<Value> = server.projects.list_leases().iter().map(|l| l.to_json()).collect();
    let service = &server.service;
    let mut m = Map::new();
    m.insert("backgroundEmbedding".into(), host::background_embedding(&server.home));
    m.insert("ok".into(), json!(true));
    m.insert("pid".into(), json!(std::process::id()));
    m.insert("uptime".into(), json!(server.started.elapsed().as_secs()));
    m.insert("projects".into(), Value::Array(projects));
    m.insert("leases".into(), Value::Array(leases));
    m.insert("diskPressure".into(), json!(crate::daemon::commands::indexing::fts::disk_pressure(Path::new(server.projects.store_dir()))));
    m.insert("mlx".into(), crate::daemon::mlx::status());
    m.insert("workers".into(), json!(if paused { 0 } else { 1 }));
    m.insert("resources".into(), lock(&service.snapshot).clone().unwrap_or(Value::Null));
    m.insert("compaction".into(), lock(&service.compaction).clone().unwrap_or(Value::Null));
    m.insert("versionCleanup".into(), crate::daemon::maintenance::version_status().unwrap_or(Value::Null));
    m.insert("boundedMaintenance".into(), crate::daemon::maintenance::bounded::status().unwrap_or(Value::Null));
    m.insert("workerThreads".into(), service.workers.setting.clone());
    m.insert("cpuConfiguration".into(), if paused { Value::Null } else { service.workers.cpu.clone() });
    let embedding = json!({"generation": server.generation.to_json(), "embedMode": crate::index::pool::embed_mode()});
    m.insert("embeddingConfiguration".into(), if paused { Value::Null } else { embedding });
    m.insert("service".into(), service_status());
    Value::Object(m)
}

/// `pause`: `pauseWork(reason)` answers at once with the service status;
/// the transition runs behind it. The operations running are stopped and
/// drained (`abortAndDrain`) while every watcher stops (`quiesceAll`), then
/// the LLM server stops; the compaction receipt goes with the old store
/// handle, and the `paused-transition` snapshot is taken at the end; paused
/// reads wait for it, at most 2 s each. gmaxd keeps its models and store
/// session.
pub fn pause(server: &crate::Server, cmd: &Map<String, Value>) -> Value {
    let reason = match cmd.get("reason") {
        None | Some(Value::Null) => "read-only service requested".to_string(),
        Some(v) => crate::verbs::js_to_string(v),
    };
    if ops::begin_pause(&reason) {
        eprintln!("[daemon] Heavy work paused; service stays available: {reason}");
        server.projects.set_paused();
        *lock(&server.service.compaction) = None;
        crate::daemon::maintenance::forget_version_status();
        let (projects, service, slot) = (server.projects.clone(), server.service.clone(), server.store.clone());
        tokio::spawn(async move {
            let p = projects.clone();
            let (stopped, ()) = tokio::join!(tokio::task::spawn_blocking(move || p.stop_all()), ops::drain_pause());
            if let Ok(Err(e)) = stopped {
                eprintln!("[daemon] Paused reader transition failed; status remains available: {e:#}");
            }
            crate::daemon::mlx::stop().await;
            crate::daemon::commands::llm::shutdown().await;
            let now = crate::maint::host::now_ms();
            let sampled = tokio::task::spawn_blocking(move || host::host_snapshot(now)).await.ok();
            let snapshot = host::resource_snapshot(
                host::Counters {
                    reason: "paused-transition".into(),
                    lance_cache_bytes: slot.get().map(|s| s.cache_size_bytes()),
                    workers: 0,
                    pending_files: 0,
                    operations: ops::active_count(),
                    host: sampled,
                },
                now,
            );
            eprintln!("[daemon] Resource snapshot: {snapshot}");
            *lock(&service.snapshot) = Some(snapshot);
            ops::finish_pause();
        });
    }
    json!({"ok": true, "service": service_status()})
}

/// A start paused from the beginning (`start({ readOnly })`, a quarantine
/// or host pressure): Node sets `pausedReason` before anything opens, so no
/// transition runs, and logs the `paused-startup` snapshot once started.
/// `lanceCacheMb` is 0 with no table; Node's session is not made yet, so it
/// reports 0, where gmaxd's holds the table it opened.
pub fn start_paused(server: &crate::Server, reason: &str) {
    if !ops::begin_pause(reason) {
        return;
    }
    server.projects.set_paused();
    ops::finish_pause();
    eprintln!("[daemon] Serving bounded reads; heavy work paused: {reason}");
    let now = crate::maint::host::now_ms();
    let snapshot = host::resource_snapshot(
        host::Counters {
            reason: "paused-startup".into(),
            lance_cache_bytes: Some(server.store.get().map_or(0, |s| s.cache_size_bytes())),
            workers: 0,
            pending_files: 0,
            operations: ops::active_count(),
            host: Some(host::host_snapshot(now)),
        },
        now,
    );
    eprintln!("[daemon] Resource snapshot: {snapshot}");
    *lock(&server.service.snapshot) = Some(snapshot);
}

/// A read verb under `runSharedOperation`, as `ipc-handler.ts` runs it:
/// while paused the payload passes `validatePausedRead`, `rows.locate` gets
/// the paused limit, and an answer over the paused budget is refused.
pub async fn paused_read<F, Fut>(name: &'static str, cmd: &Map<String, Value>, run: F) -> Value
where
    F: FnOnce(Map<String, Value>) -> Fut,
    Fut: std::future::Future<Output = Value>,
{
    let _op = match ops::admit(name).await {
        Ok(op) => op,
        Err(refusal) => return refusal.response(),
    };
    let paused = ops::paused_reason().is_some();
    let mut cmd = cmd.clone();
    if paused {
        if let Err(refusal) = validate_paused_read(name, &cmd) {
            return refusal.response();
        }
        if name == "rows.locate" && !cmd.contains_key("limit") {
            cmd.insert("limit".into(), json!(PAUSED_RESULT_LIMIT));
        }
    }
    let response = run(cmd).await;
    if paused && response.to_string().len() > PAUSED_ANSWER_BYTES {
        return Refusal::paused("read response exceeds the paused service budget; narrow the request").response();
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn paused_read_rules() {
        let full = "gmax is serving bounded reads; indexing and heavy work are paused: ";
        let err = |name: &str, v: Value| validate_paused_read(name, &obj(v)).err().map(|r| r.message.replace(full, ""));
        assert_eq!(err("rows.project", json!({})).as_deref(), Some("rows.project needs the full service"));
        assert_eq!(err("graph.resolve", json!({"target": "add"})), None);
        assert!(err("graph.resolve", json!({"target": "src/a.ts"})).unwrap().starts_with("file-wide"));
        assert_eq!(err("rows.skeleton", json!({"path": "a.ts"})), None);
        assert!(err("rows.skeleton", json!({})).is_some());
        assert_eq!(err("rows.locate", json!({"matches": [{"kind": "path"}], "limit": "20"})), None);
        assert!(err("rows.locate", json!({"limit": 21})).is_some());
        assert!(err("rows.locate", json!({"limit": 2.5})).is_some());
        assert!(err("rows.locate", json!({"scoped": false})).is_some());
        assert!(err("rows.locate", json!({"matches": [{"kind": "text"}]})).is_some());
        assert_eq!(err("unwatch", json!({})), None);
    }
}
