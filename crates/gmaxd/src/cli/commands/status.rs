//! `src/commands/status.ts` (the full status; `status --current` is
//! `repo_status::run_status_cli`, routed ahead of the parser as `bin.ts` does).

use super::style::{bold, cyan, dim, green, red, yellow};
use super::{ago, date_parse, embed_mode, flag, iso, legacy_notice, now_ms, opt_str, shorten_path, uncaught};
use crate::cli::footer::{format_index_state_footer, format_watch_queue, truthy};
use crate::cli::home::{cwd, global_root, shared_root};
use crate::cli::ipc;
use crate::cli::out::{json_stringify, log, to_fixed, warn};
use crate::cli::parse::Invocation;
use crate::cli::project::{find_project_root, list_projects, list_raw, pad_end};
use crate::cli::repo_status::{Audience, format_repo_context, get_repo_status, read_repo_status};
use crate::cli::store_access::{Failure, StoreRead, js_string, report_refusal, with_store_read};
use crate::generation::config::read_global_config;
use crate::generation::registry::ProjectEntry;
use crate::generation::{State, project_embedding_status};
use crate::lease::{Options, StoreLease};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

type Obj = Map<String, Value>;

/// `StatusView`.
struct View {
    watchers: HashMap<String, String>,
    chunk_counts: HashMap<String, Value>,
    health: Option<HashMap<String, Value>>,
    leases: Option<Vec<Value>>,
    daemon: Option<Obj>,
}

struct Project {
    entry: ProjectEntry,
    raw: Obj,
}

pub fn run(inv: &Invocation) -> i32 {
    if flag(inv, "current") {
        let st = get_repo_status(opt_str(inv, "cwd"));
        log(&if flag(inv, "json") { json_stringify(&Value::Object(st)) } else { format_repo_context(&st, Audience::Full) });
        return 0;
    }
    if truthy(inv.opts.get("cwd")) {
        return uncaught("--cwd requires --current");
    }
    match status(inv) {
        Ok(code) => code,
        Err(e) => uncaught(e),
    }
}

/// `isLocked(PATHS.globalRoot)`.
pub(crate) fn is_locked() -> bool {
    let Ok(text) = std::fs::read_to_string(global_root().join("LOCK")) else { return false };
    let first = text.trim().split('\n').next().unwrap_or("").trim_start();
    let digits: String = first.chars().take_while(char::is_ascii_digit).collect();
    let Ok(pid) = digits.parse::<i64>() else { return false };
    if pid <= 0 {
        return false;
    }
    if pid > i32::MAX as i64 {
        return true;
    }
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as i32, 0) == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) }
}

/// `storeInventory()`.
fn store_inventory() -> Vec<Value> {
    let Ok(raw) = std::fs::read_to_string(shared_root().join("stores.json")) else { return vec![] };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else { return vec![] };
    let stores: Vec<(String, String)> = v
        .get("stores")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|s| Some((s.get("prefix")?.as_str()?.to_string(), s.get("home")?.as_str()?.to_string()))).collect())
        .unwrap_or_default();
    let volume_of = |p: &str| {
        let r = crate::walk::node_path::resolve(p);
        let parts: Vec<&str> = r.split('/').collect();
        (parts.get(1) == Some(&"Volumes") && parts.get(2).is_some_and(|s| !s.is_empty())).then(|| format!("/Volumes/{}", parts[2]))
    };
    let mut homes: Vec<Obj> = vec![];
    for (prefix, home) in stores {
        let home = crate::walk::node_path::resolve(&home);
        if let Some(prior) = homes.iter_mut().find(|h| h["home"] == json!(home)) {
            if let Some(Value::Array(p)) = prior.get_mut("prefixes") {
                p.push(json!(prefix));
            }
            continue;
        }
        let volume = volume_of(&home).or_else(|| volume_of(&prefix));
        let mut item = Obj::new();
        item.insert("home".into(), json!(home));
        item.insert("prefixes".into(), json!([prefix]));
        item.insert("volume".into(), json!(volume));
        item.insert("state".into(), json!("mounted"));
        item.insert("projects".into(), json!([]));
        if volume.as_ref().is_some_and(|v| !std::path::Path::new(v).exists()) {
            item.insert("state".into(), json!("offline"));
        } else if !std::path::Path::new(&home).exists() {
            item.insert("state".into(), json!("uninitialized"));
        } else {
            match crate::generation::registry::load_raw(std::path::Path::new(&home)) {
                Ok(p) => {
                    item.insert("projects".into(), Value::Array(p.into_iter().map(Value::Object).collect()));
                }
                Err(e) => {
                    item.insert("state".into(), json!("error"));
                    item.insert("error".into(), json!(format!("Error: {e}")));
                }
            }
        }
        homes.push(item);
    }
    homes.into_iter().map(Value::Object).collect()
}

fn worker_threads_setting(v: Option<&Value>) -> Value {
    let Some(o) = v.filter(|v| truthy(Some(v))).and_then(Value::as_object) else { return Value::Null };
    match (o.get("value").filter(|v| v.is_number()), o.get("source").and_then(Value::as_str)) {
        (Some(value), Some(source @ ("env" | "config" | "default"))) => json!({"value": value, "source": source}),
        _ => Value::Null,
    }
}

fn embedding_configuration(v: Option<&Value>) -> Value {
    let Some(o) = v.filter(|v| truthy(Some(v))).and_then(Value::as_object) else { return Value::Null };
    let mode = o.get("embedMode").and_then(Value::as_str);
    let Some(g) = o.get("generation").filter(|g| truthy(Some(g))) else { return Value::Null };
    let is_str = |k: &str| g.get(k).is_some_and(Value::is_string);
    let dim_int = g.get("vectorDim").and_then(Value::as_f64).is_some_and(|d| d.fract() == 0.0 && d.is_finite());
    if !matches!(mode, Some("cpu" | "gpu")) || !is_str("tier") || !dim_int || !is_str("onnxModel") || !is_str("mlxModel") || !is_str("colbertModel") || !is_str("fingerprint") {
        return Value::Null;
    }
    json!({"generation": g, "embedMode": mode})
}

fn valid_lease(l: &Value) -> bool {
    l.is_object()
        && l.get("root").is_some_and(Value::is_string)
        && l.get("holder").is_some_and(Value::is_string)
        && l.get("expiresAt").and_then(Value::as_f64).is_some_and(|e| e.is_finite() && (0.0..=8_640_000_000_000_000.0).contains(&e))
}

/// `loadStatusView(projects)`.
fn load_view(projects: &[Project]) -> Result<View, Failure> {
    with_store_read(
        "status",
        StoreRead {
            daemon: &mut || ipc::send(&json!({"cmd": "status"}), None),
            render: &mut |resp| Ok(render_daemon(&resp, projects)),
            in_process: &mut || in_process(projects),
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: false,
        },
    )
}

fn render_daemon(resp: &Value, projects: &[Project]) -> View {
    let mut watchers = HashMap::new();
    let mut health = HashMap::new();
    for e in resp.get("projects").and_then(Value::as_array).into_iter().flatten() {
        if let Some(root) = e.get("root").and_then(Value::as_str) {
            let status = e.get("status").filter(|s| !s.is_null()).map_or_else(|| "watching".to_string(), js_string);
            watchers.insert(root.to_string(), status);
            if let Some(st) = e.get("indexState").filter(|v| truthy(Some(v))) {
                health.insert(root.to_string(), st.clone());
            }
        }
    }
    let paused = resp.get("service").and_then(|s| s.get("mode")).and_then(Value::as_str) == Some("paused");
    let mut chunk_counts = HashMap::new();
    if !paused {
        for p in projects {
            let stats = ipc::send(&json!({"cmd": "project-stats", "root": p.entry.root}), Some(30_000));
            if stats.get("ok") == Some(&Value::Bool(true))
                && let Some(c) = stats.get("chunks").filter(|c| c.is_number())
            {
                chunk_counts.insert(p.entry.root.clone(), c.clone());
            }
        }
    }
    let mut d = Obj::new();
    for k in ["compaction", "resources"] {
        if let Some(v) = resp.get(k) {
            d.insert(k.into(), v.clone());
        }
    }
    if let Some(s) = resp.get("service").filter(|v| truthy(Some(v))) {
        d.insert("service".into(), s.clone());
    }
    let num = |k: &str| resp.get(k).filter(|v| v.is_number()).cloned().unwrap_or(Value::Null);
    d.insert("pid".into(), num("pid"));
    d.insert("uptimeSec".into(), num("uptime"));
    d.insert("workers".into(), num("workers"));
    let wt = resp.get("workerThreads").filter(|v| truthy(Some(v))).and_then(|w| w.get("value")).filter(|v| v.is_number()).cloned();
    d.insert("workerThreads".into(), wt.unwrap_or(Value::Null));
    d.insert("workerThreadsSetting".into(), worker_threads_setting(resp.get("workerThreads")));
    d.insert("cpuConfiguration".into(), resp.get("cpuConfiguration").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null));
    if let Some(b) = resp.get("backgroundEmbedding") {
        d.insert("backgroundEmbedding".into(), b.clone());
    }
    d.insert("embeddingConfiguration".into(), embedding_configuration(resp.get("embeddingConfiguration")));
    let leases = resp.get("leases").and_then(Value::as_array).map(|a| a.iter().filter(|l| valid_lease(l)).cloned().collect());
    View { watchers, chunk_counts, health: Some(health), leases, daemon: Some(d) }
}

fn in_process(projects: &[Project]) -> Result<View, Failure> {
    let store = crate::daemon::watcher_store::WatcherStore::open(&global_root())?;
    let alive = store.list(false)?;
    let mut watchers = HashMap::new();
    for p in projects {
        if let Some(w) = alive.iter().find(|w| w.key == p.entry.root) {
            watchers.insert(p.entry.root.clone(), w.status().map_or_else(|| "undefined".to_string(), str::to_string));
        }
    }
    drop(store);
    let mut chunk_counts = HashMap::new();
    let lancedb = global_root().join("lancedb").to_string_lossy().into_owned();
    let counted = (|| -> anyhow::Result<()> {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let mut lease = StoreLease::acquire_shared(Options::new(&lancedb).role("gmax"))?;
        let result = rt.block_on(async {
            let db = crate::write::table::WriteTable::connect(&lancedb).await?;
            let table = db.ensure_table().await?;
            for p in projects {
                let root = &p.entry.root;
                let prefix = if root.ends_with('/') { root.clone() } else { format!("{root}/") };
                let n = table.count_rows(Some(crate::write::table::path_starts_with(&prefix))).await?;
                chunk_counts.insert(root.clone(), json!(n));
            }
            anyhow::Ok(())
        });
        let _ = lease.release();
        result
    })();
    if let Err(e) = counted {
        if matches!(Failure::from(e), Failure::Refused(_)) {
            return Err(Failure::lease());
        }
        warn("[status] Failed to query LanceDB for live chunk counts, using cached counts");
    }
    Ok(View { watchers, chunk_counts, health: None, leases: None, daemon: None })
}

fn d_get<'a>(view: &'a View, k: &str) -> Option<&'a Value> {
    view.daemon.as_ref().and_then(|d| d.get(k)).filter(|v| !v.is_null())
}

/// `watchLeaseSummary(root, view, now)`.
fn lease_summary(root: &str, view: &View, now: f64) -> Value {
    let Some(all) = &view.leases else { return json!({"state": "unavailable", "count": null, "latestExpiresAt": null}) };
    let leases: Vec<&Value> = all.iter().filter(|l| l["root"].as_str() == Some(root)).collect();
    let exp = |l: &&Value| l["expiresAt"].as_f64().unwrap_or(0.0);
    let live: Vec<&Value> = leases.iter().copied().filter(|l| exp(l) > now).collect();
    let state = if !live.is_empty() {
        "present"
    } else if !leases.is_empty() {
        "expired"
    } else {
        "unleased"
    };
    let pool = if live.is_empty() { &leases } else { &live };
    let latest = if leases.is_empty() { Value::Null } else { crate::search::num(pool.iter().map(exp).fold(f64::NEG_INFINITY, f64::max)) };
    json!({"state": state, "count": live.len(), "latestExpiresAt": latest})
}

/// `idleProjectReason(root, view, now)`.
fn idle_reason(root: &str, view: &View, now: f64) -> String {
    let h = view.health.as_ref().and_then(|m| m.get(root));
    let q = h.and_then(|h| h.get("queue"));
    let busy = [h.and_then(|h| h.get("indexing")), h.and_then(|h| h.get("pendingFiles"))]
        .into_iter()
        .chain(["activeFiles", "live", "catchup", "cleanup"].iter().map(|k| q.and_then(|q| q.get(*k))))
        .any(truthy);
    if busy {
        return "Index work is queued or active; no watcher is reported.".into();
    }
    let lease = lease_summary(root, view, now);
    match lease["state"].as_str() {
        Some("unavailable") => "Watch lease information unavailable; no watcher is reported.".into(),
        Some("present") => format!(
            "{} watch lease(s) reported, latest expiry {}; no watcher is reported.",
            js_string(&lease["count"]),
            iso(lease["latestExpiresAt"].as_f64().unwrap_or(f64::NAN))
        ),
        Some("expired") => "Reported watch leases expired; indexed data remains searchable.".into(),
        _ => "No live watch lease reported; indexed data remains searchable.".into(),
    }
}

/// `formatCpuConfiguration(daemon)`.
fn cpu_lines(view: &View) -> Vec<String> {
    let Some(_) = &view.daemon else { return vec!["CPU configuration: unavailable (no serving daemon)".into()] };
    let config = d_get(view, "cpuConfiguration");
    let setting = d_get(view, "workerThreadsSetting");
    let or_null = |v: Option<&Value>| v.filter(|v| !v.is_null()).cloned();
    let workers = or_null(config.and_then(|c| c.get("maxWorkers"))).or_else(|| or_null(d_get(view, "workerThreads")));
    let source = match setting.and_then(|s| s.get("source")).and_then(Value::as_str) {
        Some("default") => "automatic",
        Some("env") => "explicit: GMAX_WORKER_THREADS",
        Some("config") => "explicit: config",
        _ => "source unavailable",
    };
    let unavailable = "unavailable (not reported by daemon)";
    let mut cpu = unavailable.to_string();
    let field = |v: Option<&Value>, k: &str| v.and_then(|v| v.get(k)).cloned();
    if let Some(c) = config {
        let cap = c.get("capacity").cloned().unwrap_or(Value::Null);
        let quota_status = cap.get("quotaStatus").and_then(Value::as_str);
        let quota = match cap.get("quotaCpus") {
            Some(Value::Null) => match quota_status {
                Some("unlimited") => "unlimited".to_string(),
                Some("not-applicable") => "not applicable".to_string(),
                _ => "unavailable".to_string(),
            },
            Some(q) => format!("{} CPUs", js_string(q)),
            None => "undefined CPUs".to_string(),
        };
        let shown = |v: Option<Value>| v.filter(|v| !v.is_null()).map_or_else(|| "unavailable".to_string(), |v| js_string(&v));
        cpu = format!(
            "{} effective CPUs (affinity: {}; cgroup quota: {quota}{})",
            field(Some(&cap), "effectiveCpus").map_or_else(|| "undefined".into(), |v| js_string(&v)),
            shown(field(Some(&cap), "affinityCpus")),
            if quota_status == Some("partial") { "; quota visibility incomplete" } else { "" }
        );
    }
    let shown = |v: Option<Value>| v.filter(|v| !v.is_null()).map_or_else(|| "unavailable".to_string(), |v| js_string(&v));
    let configured = or_null(setting.and_then(|s| s.get("value"))).or_else(|| workers.clone());
    let allowance = match config {
        Some(c) => {
            let limit = c.get("backgroundIndexingLimit").cloned().unwrap_or(Value::Null);
            let one = limit.as_f64() == Some(1.0);
            format!("{} {} across all projects", js_string(&limit), if one { "file" } else { "files" })
        }
        None => unavailable.to_string(),
    };
    vec![
        format!("Daemon CPU capacity: {cpu}"),
        format!(
            "Configured workers: {} ({source}); effective: {}; automatic default: {}",
            shown(configured),
            shown(workers),
            shown(field(config, "automaticWorkerThreads"))
        ),
        format!("Background indexing allowance: {allowance}"),
    ]
}

/// `savedWorkerNotice(daemon, saved)`.
fn saved_worker_notice(view: &View, saved: Option<&Value>) -> Option<String> {
    let serving = d_get(view, "workerThreadsSetting")?;
    let value = serving.get("value").cloned().unwrap_or(Value::Null);
    let source = serving.get("source").and_then(Value::as_str).unwrap_or("");
    let label = saved.map_or_else(|| "auto".to_string(), js_string);
    let same = saved.is_some_and(|s| s.is_number() && s.as_f64() == value.as_f64());
    let v = js_string(&value);
    if source == "env" {
        if same {
            return None;
        }
        return Some(format!(
            "Saved worker setting: {label}; serving GMAX_WORKER_THREADS override: {v}. Restart alone does not make the saved setting take precedence."
        ));
    }
    if (source == "config" && !same) || (source == "default" && saved.is_some()) {
        return Some(format!(
            "Saved worker setting: {label}; serving generation: {v} ({source}). Awaiting a deliberate daemon restart: gmax watch restart. The saved value is revalidated at startup; GMAX_WORKER_THREADS takes precedence if set in the daemon's environment."
        ));
    }
    None
}

/// `projectState(project, watcher)`.
fn project_state(p: &Project, watcher: Option<&String>) -> &'static str {
    match p.entry.status.as_deref().unwrap_or("indexed") {
        "pending" => "pending",
        "error" => "error",
        _ => match watcher.map(String::as_str) {
            Some("degraded") => "degraded",
            Some("syncing") => "indexing",
            Some(_) => "watching",
            None => "idle",
        },
    }
}

/// `countWorkerProcesses(daemonPid)`.
fn count_worker_processes(pid: f64) -> Value {
    let Ok(out) = std::process::Command::new("ps").args(["-axo", "ppid=,command="]).stderr(std::process::Stdio::null()).output() else {
        return Value::Null;
    };
    if !out.status.success() {
        return Value::Null;
    }
    let n = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| {
            let mut it = l.split_whitespace();
            it.next().and_then(|p| p.parse::<f64>().ok()) == Some(pid) && it.next() == Some("gmax-worker")
        })
        .count();
    json!(n)
}

/// `formatChunks(n)`.
fn format_chunks(n: Option<&Value>) -> String {
    match n {
        Some(v) if truthy(Some(v)) => match v.as_f64() {
            Some(x) if x >= 1000.0 => format!("{}k", to_fixed(x / 1000.0, 0)),
            _ => js_string(v),
        },
        _ => "0".into(),
    }
}

/// `formatAge(isoDate)`.
fn format_age(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) if !s.is_empty() => ago(date_parse(s)),
        Some(v) if truthy(Some(v)) => ago(f64::NAN),
        _ => "never".into(),
    }
}

fn chunk_count<'a>(p: &'a Project, view: &'a View) -> Option<&'a Value> {
    view.chunk_counts.get(&p.entry.root).or_else(|| p.raw.get("chunkCount").filter(|v| !v.is_null()))
}

fn status(inv: &Invocation) -> anyhow::Result<i32> {
    let current = read_repo_status(None);
    let config = read_global_config(&global_root());
    let entries = list_projects()?;
    let raws = list_raw()?;
    let projects: Vec<Project> = entries.into_iter().zip(raws).map(|(entry, raw)| Project { entry, raw }).collect();
    let indexing = is_locked();
    let current_root = find_project_root(&cwd());
    let stores = store_inventory();

    let view = match load_view(&projects) {
        Ok(v) => v,
        Err(f) => {
            if report_refusal(&f) {
                return Ok(2);
            }
            anyhow::bail!("{}", f.message());
        }
    };
    let blocked = ipc::daemon_start_denied_reason();
    let agent = flag(inv, "agent");

    if flag(inv, "json") {
        log(&json_stringify(&build_json(&current, &stores, &view, &projects, &config, indexing, blocked.as_deref())?));
        return Ok(0);
    }

    if !agent {
        let serving = d_get(&view, "embeddingConfiguration");
        let head = match serving {
            Some(s) => format!(
                "daemon configuration: {} ({}d, {})",
                js_string(&s["generation"]["tier"]),
                js_string(&s["generation"]["vectorDim"]),
                js_string(&s["embedMode"])
            ),
            None => "daemon embedding configuration unavailable".into(),
        };
        log(&format!("\n{} · {head}{}", bold("gmax"), if indexing { yellow(" · indexing...") } else { String::new() }));
        if let Some(s) = serving {
            let model = if s["embedMode"] == json!("gpu") { &s["generation"]["mlxModel"] } else { &s["generation"]["onnxModel"] };
            log(&format!("  Embedding model (configured): {}; ColBERT: {}", js_string(model), js_string(&s["generation"]["colbertModel"])));
        }
        for line in cpu_lines(&view) {
            log(&format!("  {line}"));
        }
        if let Some(n) = saved_worker_notice(&view, config.get("workerThreads")) {
            log(&format!("  {n}"));
        }
    }

    log(&format_repo_context(&current, Audience::Full));

    let clean = |s: &str| s.replace(['\r', '\n', '\t'], " ");
    let service = d_get(&view, "service");
    if service.and_then(|s| s.get("mode")).and_then(Value::as_str) == Some("paused") {
        let reason = service.and_then(|s| s.get("reason")).filter(|r| !r.is_null()).map_or_else(|| "host pressure".to_string(), js_string);
        let reason = clean(&reason);
        log(&if agent {
            format!("daemon_service\tmode=paused\treason={reason}")
        } else {
            yellow(&format!("Bounded reads available; indexing and embeddings paused: {reason}"))
        });
    } else if let Some(b) = &blocked {
        let reason = clean(b);
        log(&if agent { format!("daemon_startup\tblocked=true\treason={reason}") } else { red(&format!("Daemon startup blocked: {reason}")) });
    }

    for store in &stores {
        let home = store["home"].as_str().unwrap_or("");
        let state = js_string(&store["state"]);
        let error = store.get("error").map(js_string);
        let ps = store["projects"].as_array().cloned().unwrap_or_default();
        let status_of = |p: &Value| p.get("status").filter(|s| !s.is_null()).map_or_else(|| "indexed".to_string(), js_string);
        if agent {
            let prefixes = store["prefixes"].as_array().map(|a| a.iter().map(js_string).collect::<Vec<_>>().join(",")).unwrap_or_default();
            log(&format!("store\t{home}\t{state}\tprefixes={prefixes}{}", error.as_ref().map(|e| format!("\terror={e}")).unwrap_or_default()));
            for p in &ps {
                let chunks = p.get("chunkCount").filter(|v| !v.is_null()).map_or_else(|| "0".to_string(), js_string);
                log(&format!("store_project\t{home}\t{}\t{chunks}\t{}\tcounts=cached", js_string(&p["name"]), status_of(p)));
            }
        } else {
            log(&format!("\nStore: {} — {state}{}", shorten_path(home), error.as_ref().map(|e| format!(" ({e})")).unwrap_or_default()));
            if state == "offline" {
                log("  Connect the drive to list its projects.");
            }
            for p in &ps {
                log(&format!("  {}  {} chunks (cached)  {}", js_string(&p["name"]), format_chunks(p.get("chunkCount")), status_of(p)));
            }
        }
    }

    if projects.is_empty() {
        log(&if agent { "(none)".to_string() } else { format!("\nNo projects added yet. Run {} to get started.\n", cyan("gmax add")) });
        return Ok(0);
    }

    let health_of = |root: &str| view.health.as_ref().and_then(|h| h.get(root));
    let mut legacy = 0;
    if agent {
        for p in &projects {
            let root = &p.entry.root;
            let st = project_state(p, view.watchers.get(root));
            let state = project_embedding_status(Some(&p.entry), &config)?.state;
            legacy += usize::from(state == State::Legacy);
            let h = health_of(root);
            let queue = h.and_then(|h| h.get("queue")).filter(|q| truthy(Some(q)));
            log(&format!(
                "{}\t{}\t{}\t{st}\tembedding={}{}{}{}",
                p.entry.name,
                format_chunks(chunk_count(p, &view)),
                format_age(p.raw.get("lastIndexed")),
                state.as_str(),
                if *root == current_root { "\tcurrent" } else { "" },
                h.filter(|h| truthy(Some(h))).map(|h| format!("\t{}", format_index_state_footer(Some(h), true).unwrap_or_default())).unwrap_or_default(),
                queue.map(|q| format!("\t{}", format_watch_queue(q))).unwrap_or_default(),
            ));
        }
        if let Some(n) = legacy_notice(legacy, true) {
            log(&n);
        }
        return Ok(0);
    }

    let name_width = projects.iter().map(|p| p.entry.name.encode_utf16().count()).max().unwrap_or(0).max(10);
    log("");
    for p in &projects {
        let root = &p.entry.root;
        let watcher = view.watchers.get(root);
        let mut status = match p.entry.status.as_deref().unwrap_or("indexed") {
            "pending" => yellow("pending"),
            "error" => red("error"),
            _ => match watcher.map(String::as_str) {
                Some("degraded") => red("degraded"),
                Some("syncing") => yellow("indexing"),
                Some(_) => green("watching"),
                None => dim("idle"),
            },
        };
        if view.leases.as_ref().is_some_and(|ls| ls.iter().any(|l| l["root"].as_str() == Some(root) && l.get("pinned") == Some(&Value::Bool(true)))) {
            status.push_str(&dim(" pinned"));
        }
        let chunks = format!("{} chunks", format_chunks(chunk_count(p, &view)));
        let age = format_age(p.raw.get("lastIndexed"));
        let state = project_embedding_status(Some(&p.entry), &config)?.state;
        legacy += usize::from(state == State::Legacy);
        let marker = if *root == current_root { cyan(" ←") } else { String::new() };
        log(&format!(
            "  {}  {}  {}  {status}  embedding:{}{marker}",
            pad_end(&p.entry.name, name_width),
            pad_end(&chunks, 12),
            pad_end(&age, 10),
            state.as_str()
        ));
        if project_state(p, watcher) == "idle" {
            log(&format!("    {}", idle_reason(root, &view, now_ms())));
        }
        if let Some(h) = format_index_state_footer(health_of(root), false) {
            log(&format!("    {h}"));
        }
        if let Some(q) = health_of(root).and_then(|h| h.get("queue")).filter(|q| truthy(Some(q))) {
            log(&format!("    queue: {}", format_watch_queue(q)));
        }
    }
    if let Some(n) = legacy_notice(legacy, false) {
        log(&format!("\n{}", yellow(&n)));
    }
    log(&format!("\n{}: {}", dim("Current"), shorten_path(&current_root)));
    log("");
    Ok(0)
}

/// `buildStatusJson(input)`.
fn build_json(current: &Obj, stores: &[Value], view: &View, projects: &[Project], config: &Obj, indexing: bool, blocked: Option<&str>) -> anyhow::Result<Value> {
    let now = now_ms();
    let mut workers_running = Value::Null;
    if view.daemon.is_some() {
        workers_running = match d_get(view, "workers") {
            Some(w) => w.clone(),
            None => d_get(view, "pid").and_then(Value::as_f64).map_or(Value::Null, count_worker_processes),
        };
    }
    let mut daemon = Obj::new();
    daemon.insert("running".into(), json!(view.daemon.is_some()));
    if let Some(b) = blocked {
        daemon.insert("startupBlockedReason".into(), json!(b));
    }
    let or_null = |k: &str| d_get(view, k).cloned().unwrap_or(Value::Null);
    daemon.insert("pid".into(), or_null("pid"));
    daemon.insert(
        "since".into(),
        d_get(view, "uptimeSec").and_then(Value::as_f64).map_or(Value::Null, |u| crate::search::num(now - u * 1000.0)),
    );
    daemon.insert("workerThreads".into(), or_null("workerThreads"));
    daemon.insert("workerThreadsSetting".into(), or_null("workerThreadsSetting"));
    daemon.insert("cpuConfiguration".into(), or_null("cpuConfiguration"));
    if let Some(b) = view.daemon.as_ref().and_then(|d| d.get("backgroundEmbedding")) {
        daemon.insert("backgroundEmbedding".into(), b.clone());
    }
    daemon.insert("embeddingConfiguration".into(), or_null("embeddingConfiguration"));
    if let Some(s) = view.daemon.as_ref().and_then(|d| d.get("service")) {
        daemon.insert("service".into(), s.clone());
    }
    for k in ["resources", "compaction"] {
        if let Some(v) = view.daemon.as_ref().and_then(|d| d.get(k)) {
            daemon.insert(k.into(), v.clone());
        }
    }
    let mut settings = Obj::new();
    settings.insert("embedMode".into(), embed_mode(config));
    for k in ["modelTier", "vectorDim"] {
        if let Some(v) = config.get(k) {
            settings.insert(k.into(), v.clone());
        }
    }
    settings.insert("queryLog".into(), json!(config.get("queryLog") == Some(&Value::Bool(true))));
    let env = std::env::var("GMAX_WORKER_THREADS").ok();
    let (value, source) = crate::daemon::commands::projects::host::resolve_worker_threads(env.as_deref(), config.get("workerThreads"), None);
    settings.insert("workerThreads".into(), json!({"value": crate::search::num(value), "source": source}));
    settings.insert("storedWorkerThreads".into(), config.get("workerThreads").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null));

    let mut list = vec![];
    for p in projects {
        let root = &p.entry.root;
        let watcher = view.watchers.get(root);
        let mut o = Obj::new();
        o.insert("name".into(), json!(p.entry.name));
        o.insert("root".into(), json!(root));
        o.insert("chunks".into(), chunk_count(p, view).cloned().unwrap_or(json!(0)));
        let indexed_at = p.raw.get("lastIndexed").and_then(Value::as_str).filter(|s| !s.is_empty()).map(date_parse).filter(|t| t.is_finite());
        o.insert("indexedAt".into(), indexed_at.map_or(Value::Null, crate::search::num));
        o.insert("state".into(), json!(project_state(p, watcher)));
        o.insert("embedding".into(), json!(project_embedding_status(Some(&p.entry), config)?.state.as_str()));
        o.insert("watchLease".into(), lease_summary(root, view, now));
        if project_state(p, watcher) == "idle" {
            o.insert("idleReason".into(), json!(idle_reason(root, view, now)));
        }
        if let Some(h) = view.health.as_ref().and_then(|h| h.get(root)) {
            o.insert("health".into(), h.clone());
        }
        list.push(Value::Object(o));
    }
    let mut out = Obj::new();
    out.insert("currentProject".into(), Value::Object(current.clone()));
    out.insert("stores".into(), Value::Array(stores.to_vec()));
    out.insert("daemon".into(), Value::Object(daemon));
    out.insert("settings".into(), Value::Object(settings));
    out.insert("workersRunning".into(), workers_running);
    out.insert("indexing".into(), json!(indexing));
    out.insert("projects".into(), Value::Array(list));
    out.insert("at".into(), crate::search::num(now));
    Ok(Value::Object(out))
}
