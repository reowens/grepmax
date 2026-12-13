//! `MlxServerManager` (`src/lib/daemon/mlx-server-manager.ts`): starts,
//! adopts, health-checks, restarts and stops the `mlx-embed-server` sidecar
//! the daemon's files and queries embed on (`embed/mlx.rs`). Node runs it
//! only on Apple Silicon with `embedMode` `gpu` and the daemon not paused
//! ([`start`]); everywhere else the manager stays disabled and its status
//! reads `stopped`.
//!
//! Every host call goes through [`Deps`], so the tests run each lifecycle
//! with a fake child, health probe and clock. A child's `error` and `exit`
//! events are [`Child::event`]; the live child is reaped by a thread, as
//! Node's `child_process` reaps it.
//!
//! The resource budget is the LLM server's port of it: off darwin `check`
//! and `reserve` admit; on macOS they go through the shared ledger, and the
//! spawned group takes the reservation (`attach`), which is released once
//! that group has stopped.

#[cfg(test)]
mod tests;

use crate::cli::admin::budget::Reservation;
use futures::future::BoxFuture;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const STARTUP_ATTEMPTS: usize = 30;
const STARTUP_POLL_MS: u64 = 1_000;
/// `EMBEDDING_RESOURCE_RESERVE_MB`.
const EMBEDDING_RESOURCE_RESERVE_MB: f64 = 1024.0;
/// `DEFAULT_MLX_EMBED_MODEL`.
pub const DEFAULT_MLX_EMBED_MODEL: &str = "ibm-granite/granite-embedding-small-english-r2";

/// `MlxHealthResult`.
#[derive(Clone, Debug, PartialEq)]
pub enum Health {
    Healthy { model: String, owner: Option<String> },
    Unavailable(String),
}

/// What a child reported since it was spawned: `Some(Some(message))` its
/// `error` event, `Some(None)` its `exit`.
pub trait Child: Send + Sync {
    fn pid(&self) -> i32;
    fn event(&self) -> Option<Option<String>>;
}

/// A refusal from the budget; `admission` is a `ResourceAdmissionError`.
pub struct BudgetRefusal {
    pub message: String,
    pub admission: bool,
}

/// `MlxServerManagerDeps`, with the budget, the server folder and the spawn's
/// log behind it too.
pub trait Deps: Send + Sync {
    fn shutting_down(&self) -> bool;
    fn probe_health(&self, port: Option<u16>) -> BoxFuture<'_, Health>;
    fn port_pid(&self, port: Option<u16>) -> Option<i32>;
    fn server_dir(&self) -> Option<PathBuf>;
    /// `openRotatedLog(PATHS.logsDir/mlx-embed-server.log)`; the parent's
    /// descriptor closes when the returned file drops.
    fn open_log(&self) -> std::io::Result<Option<std::fs::File>>;
    /// `spawn("uv", ["run", "python", "server.py"], { cwd, detached, stdio, env })`.
    fn spawn(&self, dir: &Path, env: &[(String, String)], log: Option<&std::fs::File>) -> Result<Arc<dyn Child>, String>;
    /// `terminateProcessGroup(pid)`: true once the group is gone.
    fn terminate_group(&self, child: Arc<dyn Child>) -> BoxFuture<'_, bool>;
    fn sleep(&self, ms: u64) -> BoxFuture<'_, ()>;
    fn owner_token(&self) -> String;
    fn assert_expansion_admission(&self) -> Result<(), String>;
    fn budget_check(&self, pid: Option<i32>) -> Result<(), String>;
    fn budget_reserve(&self, mb: f64) -> Result<Reservation, BudgetRefusal>;
    /// `reservation.attach(pid, true)`: the spawned group takes the charge.
    fn budget_attach(&self, reservation: &mut Reservation, pid: i32) -> Result<(), BudgetRefusal>;
    /// `resolveMlxHfHome(model)`.
    fn hf_home(&self, model: &str) -> String;
    fn now_ms(&self) -> u64;
}

struct Owned {
    child: Arc<dyn Child>,
    pid: i32,
    owner: String,
    last_healthy_at: u64,
    reservation: Reservation,
}

enum Stable {
    Stopped,
    Owned(Owned),
    Adopted { last_healthy_at: u64 },
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Probing,
    Starting,
    Stopping,
    Failed,
}

struct Inner {
    stable: Stable,
    phase: Option<Phase>,
    enabled: bool,
    desired_model: String,
    last_error: Option<String>,
}

pub struct MlxServerManager {
    deps: Box<dyn Deps>,
    inner: Mutex<Inner>,
    ensure_lock: tokio::sync::Mutex<()>,
    ensure_done: AtomicU64,
    ensure_result: Mutex<Result<(), String>>,
    stop_lock: tokio::sync::Mutex<()>,
    stop_done: AtomicU64,
    stops_running: AtomicUsize,
}

/// `parseInt(process.env.MLX_EMBED_PORT || "8100", 10)`, `None` for `NaN`.
fn port_value() -> Option<f64> {
    let raw = std::env::var("MLX_EMBED_PORT").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "8100".into());
    let n = crate::cli::read::common::parse_int(&raw);
    n.is_finite().then_some(n)
}

fn port() -> Option<u16> {
    port_value().filter(|n| (0.0..65536.0).contains(n)).map(|n| n as u16)
}

impl MlxServerManager {
    pub fn new(deps: Box<dyn Deps>) -> Self {
        MlxServerManager {
            deps,
            inner: Mutex::new(Inner {
                stable: Stable::Stopped,
                phase: None,
                enabled: false,
                desired_model: DEFAULT_MLX_EMBED_MODEL.into(),
                last_error: None,
            }),
            ensure_lock: tokio::sync::Mutex::new(()),
            ensure_done: AtomicU64::new(0),
            ensure_result: Mutex::new(Ok(())),
            stop_lock: tokio::sync::Mutex::new(()),
            stop_done: AtomicU64::new(0),
            stops_running: AtomicUsize::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // `trackOwnedExit`: an owned server that exited or failed is gone.
        if let Stable::Owned(o) = &inner.stable
            && let Some(event) = o.child.event()
        {
            if let Some(message) = event {
                eprintln!("[daemon] MLX embed server process error: {message}");
                inner.last_error = Some(message);
            }
            inner.stable = Stable::Stopped;
        }
        inner
    }

    fn should_stop(&self) -> bool {
        !self.lock().enabled || self.deps.shutting_down()
    }

    fn fail(&self, error: String) {
        let mut s = self.lock();
        s.last_error = Some(error);
        s.phase = Some(Phase::Failed);
    }

    /// `terminateOwned(server)` for the server already owned.
    async fn terminate_owned(&self, child: Arc<dyn Child>) {
        self.terminate_owned_with(child, None).await;
    }

    /// `terminateOwned(server)`: the reservation (the owned server's, or a
    /// starting child's) is released only once its group has stopped.
    async fn terminate_owned_with(&self, child: Arc<dyn Child>, mut reservation: Option<Reservation>) {
        let pid = child.pid();
        let stopped = self.deps.terminate_group(child.clone()).await;
        if !stopped {
            eprintln!("[daemon] Failed to fully stop owned MLX process group {pid}");
        }
        let mut s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(&s.stable, Stable::Owned(o) if Arc::ptr_eq(&o.child, &child))
            && let Stable::Owned(o) = std::mem::replace(&mut s.stable, Stable::Stopped)
        {
            reservation = reservation.or(Some(o.reservation));
        }
        drop(s);
        if stopped && let Some(mut reservation) = reservation {
            let _ = reservation.release();
        }
    }

    fn owned_child(&self) -> Option<Arc<dyn Child>> {
        match &self.lock().stable {
            Stable::Owned(o) => Some(o.child.clone()),
            _ => None,
        }
    }

    /// `checkMlxHealth()`: the heartbeat's probe, restarting a server that
    /// stopped answering.
    pub async fn check_health(&self) -> Result<(), String> {
        let model = {
            let s = self.lock();
            if !s.enabled {
                return Ok(());
            }
            s.desired_model.clone()
        };
        if self.deps.shutting_down() {
            return Ok(());
        }
        self.ensure(Some(&model)).await
    }

    /// `ensureMlxServer(model)`: concurrent calls share 1 flight.
    pub async fn ensure(&self, model: Option<&str>) -> Result<(), String> {
        {
            let mut s = self.lock();
            s.enabled = true;
            if let Some(m) = model {
                s.desired_model = m.to_string();
            }
        }
        if self.stops_running.load(Ordering::SeqCst) > 0 || self.deps.shutting_down() {
            return Ok(());
        }
        let seen = self.ensure_done.load(Ordering::SeqCst);
        let _flight = self.ensure_lock.lock().await;
        if self.ensure_done.load(Ordering::SeqCst) != seen {
            return self.ensure_result.lock().unwrap_or_else(|e| e.into_inner()).clone();
        }
        let desired = self.lock().desired_model.clone();
        let result = self.ensure_internal(&desired).await;
        {
            let mut s = self.lock();
            if matches!(s.phase, Some(Phase::Probing | Phase::Starting)) {
                s.phase = None;
            }
        }
        *self.ensure_result.lock().unwrap_or_else(|e| e.into_inner()) = result.clone();
        self.ensure_done.fetch_add(1, Ordering::SeqCst);
        result
    }

    async fn ensure_internal(&self, model: &str) -> Result<(), String> {
        self.lock().phase = Some(Phase::Probing);
        let port = port();
        let port_text = port_value().map_or("NaN".into(), crate::daemon::commands::llm::js::number_string);
        let health = self.deps.probe_health(port).await;
        if self.should_stop() {
            return Ok(());
        }

        if let Health::Healthy { model: served, owner } = &health {
            if served != model {
                if let Some(child) = self.owned_child() {
                    self.terminate_owned(child).await;
                }
                let error = format!("port {port_text} serves model {served}, expected {model}");
                eprintln!("[daemon] MLX {error}; leaving it untouched");
                self.fail(error);
                return Ok(());
            }
            {
                let now = self.deps.now_ms();
                let mut s = self.lock();
                if let Stable::Owned(o) = &mut s.stable
                    && owner.as_deref() == Some(o.owner.as_str())
                {
                    o.last_healthy_at = now;
                    return Ok(());
                }
            }
            self.deps.budget_check(self.deps.port_pid(port))?;
            if let Some(child) = self.owned_child() {
                self.terminate_owned(child).await;
            }
            let now = self.deps.now_ms();
            let mut s = self.lock();
            s.stable = Stable::Adopted { last_healthy_at: now };
            s.last_error = None;
            drop(s);
            println!("[daemon] Adopted matching MLX embed server");
            return Ok(());
        }

        match self.owned_child() {
            Some(child) => self.terminate_owned(child).await,
            None => self.lock().stable = Stable::Stopped,
        }
        if self.should_stop() {
            return Ok(());
        }

        if let Some(occupant) = self.deps.port_pid(port) {
            let error = format!("port {port_text} is occupied by unrecognized PID {occupant}");
            eprintln!("[daemon] MLX {error}; leaving it untouched");
            self.fail(error);
            return Ok(());
        }

        let Some(dir) = self.deps.server_dir() else {
            eprintln!("[daemon] MLX embed server not found — falling back to CPU embeddings");
            self.fail("MLX embed server not found".into());
            return Ok(());
        };

        // A refusal disables automatic retries until an explicit admitted
        // ensure, and never opens the log or forks.
        if let Err(e) = self.deps.assert_expansion_admission() {
            let error = format!("MLX expansion admission refused: {e}");
            eprintln!("[daemon] {error}");
            let mut s = self.lock();
            s.enabled = false;
            s.phase = Some(Phase::Failed);
            s.last_error = Some(error.clone());
            return Err(error);
        }
        if self.should_stop() {
            return Ok(());
        }

        let owner = self.deps.owner_token();
        let log = self.deps.open_log().map_err(|e| e.to_string())?;
        let env = vec![
            ("MLX_EMBED_MODEL".to_string(), model.to_string()),
            ("GMAX_EMBED_OWNER_TOKEN".to_string(), owner.clone()),
            ("HF_HOME".to_string(), self.deps.hf_home(model)),
        ];
        self.lock().phase = Some(Phase::Starting);
        let spawned = match self.deps.budget_reserve(EMBEDDING_RESOURCE_RESERVE_MB) {
            Err(refusal) => {
                if refusal.admission {
                    self.lock().enabled = false;
                }
                Err(refusal.message)
            }
            Ok(mut reservation) => match self.deps.spawn(&dir, &env, log.as_ref()) {
                Ok(child) => Ok((child, reservation)),
                Err(e) => {
                    // No child was created, so there is no group to keep charged.
                    let _ = reservation.release();
                    Err(e)
                }
            },
        };
        // The parent's copy of the log closes whether or not the spawn worked.
        drop(log);
        let (child, mut reservation) = match spawned {
            Ok(spawned) => spawned,
            Err(error) => {
                eprintln!("[daemon] MLX embed server failed to spawn: {error} — falling back to CPU embeddings");
                self.fail(error);
                return Ok(());
            }
        };
        if let Err(refusal) = self.deps.budget_attach(&mut reservation, child.pid()) {
            if self.deps.terminate_group(child.clone()).await {
                let _ = reservation.release();
            }
            if refusal.admission {
                self.lock().enabled = false;
            }
            eprintln!("[daemon] MLX embed server failed to spawn: {} — falling back to CPU embeddings", refusal.message);
            self.fail(refusal.message);
            return Ok(());
        }

        let pid = child.pid();
        println!("[daemon] Starting MLX embed server (PID: {pid})");
        let mut startup_error: Option<String> = None;
        for _ in 0..STARTUP_ATTEMPTS {
            self.deps.sleep(STARTUP_POLL_MS).await;
            match child.event() {
                Some(Some(message)) => {
                    startup_error = Some(message);
                    break;
                }
                Some(None) => break,
                None => {}
            }
            if self.should_stop() {
                break;
            }
            let Health::Healthy { model: served, owner: ready_owner } = self.deps.probe_health(port).await else {
                continue;
            };
            if served != model {
                self.lock().last_error = Some(format!("port {port_text} serves model {served}, expected {model}"));
                break;
            }
            if ready_owner.as_deref() != Some(owner.as_str()) {
                self.terminate_owned_with(child.clone(), Some(reservation)).await;
                self.deps.budget_check(self.deps.port_pid(port))?;
                let now = self.deps.now_ms();
                self.lock().stable = Stable::Adopted { last_healthy_at: now };
                println!("[daemon] Adopted matching MLX server that won startup race");
                return Ok(());
            }
            let now = self.deps.now_ms();
            let mut s = self.lock();
            s.stable = Stable::Owned(Owned { child, pid, owner, last_healthy_at: now, reservation });
            s.last_error = None;
            drop(s);
            println!("[daemon] MLX embed server ready");
            return Ok(());
        }

        self.terminate_owned_with(child, Some(reservation)).await;
        let stopping = self.should_stop();
        let error = startup_error.unwrap_or_else(|| if stopping { "MLX startup cancelled" } else { "MLX startup timed out" }.into());
        let mut s = self.lock();
        s.last_error = Some(error.clone());
        if !stopping {
            s.phase = Some(Phase::Failed);
            drop(s);
            eprintln!("[daemon] {error} — falling back to CPU embeddings");
        }
        Ok(())
    }

    /// `stopMlxServer()`: waits for a running ensure, then stops only a
    /// server this daemon owns; concurrent calls share 1 flight.
    pub async fn stop(&self) {
        {
            let mut s = self.lock();
            s.enabled = false;
            s.phase = Some(Phase::Stopping);
        }
        self.stops_running.fetch_add(1, Ordering::SeqCst);
        let seen = self.stop_done.load(Ordering::SeqCst);
        let flight = self.stop_lock.lock().await;
        if self.stop_done.load(Ordering::SeqCst) == seen {
            drop(self.ensure_lock.lock().await);
            match self.owned_child() {
                Some(child) => {
                    let pid = child.pid();
                    self.terminate_owned(child).await;
                    println!("[daemon] Stopped owned MLX embed server (PID: {pid})");
                }
                None => self.lock().stable = Stable::Stopped,
            }
            let mut s = self.lock();
            s.last_error = None;
            s.phase = None;
            drop(s);
            self.stop_done.fetch_add(1, Ordering::SeqCst);
        }
        drop(flight);
        self.stops_running.fetch_sub(1, Ordering::SeqCst);
    }

    /// `getStatus()`, in Node's key order.
    pub fn status(&self) -> Value {
        let s = self.lock();
        let state = match (s.phase, &s.stable) {
            (Some(Phase::Probing), _) => "probing",
            (Some(Phase::Starting), _) => "starting",
            (Some(Phase::Stopping), _) => "stopping",
            (Some(Phase::Failed), _) => "failed",
            (None, Stable::Owned(_)) => "owned-ready",
            (None, Stable::Adopted { .. }) => "adopted-ready",
            (None, Stable::Stopped) => "stopped",
        };
        let mut m = Map::new();
        m.insert("enabled".into(), json!(s.enabled));
        m.insert("state".into(), json!(state));
        m.insert("port".into(), port_value().map_or(Value::Null, crate::generation::js_number));
        m.insert("model".into(), json!(s.desired_model));
        m.insert("pid".into(), if let Stable::Owned(o) = &s.stable { json!(o.pid) } else { Value::Null });
        let last_healthy_at = match &s.stable {
            Stable::Owned(o) => Some(o.last_healthy_at),
            Stable::Adopted { last_healthy_at } => Some(*last_healthy_at),
            Stable::Stopped => None,
        };
        if let Some(at) = last_healthy_at {
            m.insert("lastHealthyAt".into(), json!(at));
        }
        if let Some(e) = s.last_error.as_ref().filter(|e| !e.is_empty()) {
            m.insert("error".into(), json!(e));
        }
        Value::Object(m)
    }
}

static MANAGER: OnceLock<MlxServerManager> = OnceLock::new();
static TICK: AtomicU64 = AtomicU64::new(0);

fn manager() -> &'static MlxServerManager {
    MANAGER.get_or_init(|| MlxServerManager::new(Box::new(live::Live)))
}

/// The daemon's MLX status (`getMlxStatus()`).
pub fn status() -> Value {
    manager().status()
}

/// Startup step 6b: on Apple Silicon with `embedMode` `gpu` and the daemon
/// not paused, `ensureAdmittedMlxServer(globalConfig.mlxModel)`. A refusal
/// fails startup, as in Node.
pub async fn start(config: &Map<String, Value>, paused: bool) -> anyhow::Result<()> {
    let apple_silicon = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    if paused || !apple_silicon || crate::index::pool::embed_mode() != "gpu" {
        return Ok(());
    }
    ensure_admitted(config.get("mlxModel").and_then(Value::as_str)).await.map_err(anyhow::Error::msg)
}

/// `ensureAdmittedMlxServer(model)`.
async fn ensure_admitted(model: Option<&str>) -> Result<(), String> {
    crate::daemon::pressure::assert_heavy_operation_admission("mlx-start")?;
    manager().ensure(model).await
}

/// The heartbeat's MLX step, every 5th active tick: probe the server and
/// respawn one that stopped answering.
pub fn heartbeat() {
    if crate::daemon::commands::indexing::ops::paused_reason().is_some() || crate::daemon::pressure::stopping() {
        return;
    }
    if !TICK.fetch_add(1, Ordering::SeqCst).wrapping_add(1).is_multiple_of(5) {
        return;
    }
    tokio::spawn(async {
        if let Err(e) = manager().check_health().await {
            eprintln!("[daemon] MLX health/restart refused: {e}");
        }
    });
}

/// `stopMlxServer()` for a pause or shutdown.
pub async fn stop() {
    if let Some(m) = MANAGER.get() {
        m.stop().await;
    }
}

pub(crate) mod live;
