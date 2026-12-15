//! `LlmServer` (`src/lib/llm/server.ts`): starts, adopts, watches and stops
//! the local `llama-server`. Nothing here runs a model unless `llmEnabled`
//! is true in the gmax config and `llm-start` or a review asks for one.
//!
//! The resource budget (`resourceBudget.check`, `reserve` and `attach`):
//! off macOS `check` admits and `reserve` refuses only an invalid size (over
//! 6,144 MiB, which the default model is); on macOS both go through the
//! shared ledger in `cli::admin::budget`.

use super::config::{LlmConfig, get_llm_config};
use super::http;
use super::remote::{check_remote_host, models_answer, not_answering, probe_remote};
use crate::cli::admin::budget::{Budget, Refusal, Reservation};
use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const HEALTH_TIMEOUT: Duration = Duration::from_millis(2000);
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const STOP_GRACE_MS: u64 = 5000;
const DEFAULT_IDLE_CHECK_INTERVAL_MS: f64 = 5.0 * 60.0 * 1000.0;
/// `DEFAULT_RESOURCE_BUDGET_MB`, the largest reservation `reserve` accepts.
const DEFAULT_RESOURCE_BUDGET_MB: f64 = 6144.0;
/// `openRotatedLog`'s `MAX_LOG_BYTES`.
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Default)]
struct State {
    last_request_time: u64,
    start_time: u64,
    idle_timer: Option<tokio::task::JoinHandle<()>>,
}

pub struct LlmServer {
    config: LlmConfig,
    /// `PATHS.globalRoot`: the pid file, the log and `config.json` live here.
    home: PathBuf,
    state: Mutex<State>,
}

fn now_ms() -> u64 {
    crate::walk::watch::recovery::now_ms()
}

/// `process.kill(pid, 0)` succeeding.
fn is_alive(pid: i32) -> bool {
    crate::sys::process::kill(pid, 0).is_ok()
}

fn signal(pid: i32, sig: i32) {
    let _ = crate::sys::process::kill(pid, sig);
}

impl LlmServer {
    pub fn new(home: PathBuf) -> Result<Self> {
        Ok(Self { config: get_llm_config()?, home, state: Mutex::new(State::default()) })
    }

    #[cfg(test)]
    pub fn with_config(config: LlmConfig, home: PathBuf) -> Self {
        Self { config, home, state: Mutex::new(State::default()) }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn pid_file(&self) -> PathBuf {
        self.home.join("llm-server.pid")
    }

    fn log_file(&self) -> PathBuf {
        self.home.join("logs").join("llm-server.log")
    }

    /// `GET /v1/models` answers 200 and names the configured model (or names
    /// none, or answers with a body that does not parse).
    pub async fn healthy(&self) -> bool {
        if let Some(remote) = &self.config.remote {
            return probe_remote(remote).await.unwrap_or(false);
        }
        let Ok(res) = http::request(&self.config.address(), "GET", "/v1/models", &[], None, HEALTH_TIMEOUT).await else {
            return false;
        };
        if res.status != 200 {
            return false;
        }
        let Ok(body) = serde_json::from_slice::<Value>(&res.body) else { return true };
        let running = body.get("data").and_then(|d| d.get(0)).and_then(|m| m.get("id"));
        if let Some(running) = running.filter(|v| super::js::truthy(Some(v))) {
            let running = super::js::string(Some(running));
            let config_base = super::js::basename(&self.config.model);
            if running != config_base && !config_base.contains(&running) && !running.contains(config_base) {
                eprintln!("[llm] Model mismatch: running \"{running}\" but config expects \"{config_base}\" — will restart");
                return false;
            }
        }
        true
    }

    /// `readGlobalConfig().llmEnabled === true`.
    pub fn is_enabled(&self) -> bool {
        crate::generation::config::read_global_config(&self.home).get("llmEnabled") == Some(&Value::Bool(true))
    }

    /// Start `llama-server`, poll until ready, start the idle watchdog.
    pub async fn start(&self) -> Result<()> {
        if !self.is_enabled() {
            bail!("LLM is disabled. Run `gmax llm on` to enable.");
        }
        // A GMAX_LLM_URL server is checked, never started or adopted.
        if let Some(remote) = &self.config.remote {
            check_remote_host(remote).await?;
            if !models_answer(remote).await {
                bail!(not_answering(remote));
            }
            return Ok(());
        }
        if self.healthy().await {
            budget_check(self.read_pid()).map_err(|e| anyhow!(e.message))?;
            let now = now_ms();
            {
                let mut s = self.state();
                s.last_request_time = now;
                s.start_time = now;
            }
            self.start_idle_watchdog();
            return Ok(());
        }
        if let Some(pid) = self.read_pid().filter(|p| is_alive(*p)) {
            eprintln!("[llm] Stopping existing server (PID: {pid}) before restart");
            self.stop().await;
        }
        let binary = &self.config.binary;
        let found = std::process::Command::new("which")
            .arg(binary)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !found {
            bail!("llama-server binary not found: \"{binary}\". Install llama.cpp or set GMAX_LLM_BINARY");
        }
        let model = Path::new(&self.config.model);
        if !model.exists() {
            bail!("Model file not found: \"{}\". Set GMAX_LLM_MODEL to a valid .gguf path", self.config.model);
        }
        let size = std::fs::metadata(model)?.len() as f64;
        let mut reservation = budget_reserve((size / 1_048_576.0).ceil() + 512.0, "llm").map_err(|e| anyhow!(e.message))?;
        let log = match open_rotated_log(&self.log_file()) {
            Ok(log) => log,
            Err(e) => {
                reservation.release().map_err(|e| anyhow!(e))?;
                return Err(e);
            }
        };
        let mut args: Vec<String> = vec![
            "-m".into(),
            self.config.model.clone(),
            "--host".into(),
            self.config.host.clone(),
            "--port".into(),
            super::js::number_string(self.config.port),
            "-ngl".into(),
            super::js::number_string(self.config.ngl),
            "--ctx-size".into(),
            super::js::number_string(self.config.ctx_size),
        ];
        if !self.config.reasoning_format.is_empty() {
            args.push("--reasoning-format".into());
            args.push(self.config.reasoning_format.clone());
        }
        let child = match spawn_detached(binary, &args, log) {
            Ok(child) => child,
            Err(_) => {
                reservation.release().map_err(|e| anyhow!(e))?;
                bail!("Failed to spawn llama-server — no PID returned");
            }
        };
        let pid = child.id() as i32;
        // Node's child_process reaps an exited child; a thread waiting on it
        // does the same, so `kill(pid, 0)` fails once it is gone.
        std::thread::spawn(move || {
            let mut child = child;
            let _ = child.wait();
        });
        // Group reservations are reaped only once the whole detached group
        // is confirmed dead; a launcher exit cannot free its children.
        if let Err(e) = budget_attach(&mut reservation, pid) {
            if crate::daemon::mlx::live::terminate_process_group(pid).await {
                reservation.release().map_err(|e| anyhow!(e))?;
            }
            bail!("{}", e.message);
        }
        std::fs::write(self.pid_file(), pid.to_string())?;
        eprintln!("[llm] Starting llama-server (PID: {pid}, port: {})", super::js::number_string(self.config.port));
        let deadline = now_ms() as f64 + self.config.startup_wait_sec * 1000.0;
        while (now_ms() as f64) < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
            if !is_alive(pid) {
                bail!("llama-server process died during startup — check {}", self.log_file().display());
            }
            if self.healthy().await {
                let now = now_ms();
                {
                    let mut s = self.state();
                    s.start_time = now;
                    s.last_request_time = now;
                }
                self.start_idle_watchdog();
                eprintln!("[llm] Server ready");
                return Ok(());
            }
        }
        signal(pid, crate::sys::process::SIGKILL);
        let _ = std::fs::remove_file(self.pid_file());
        bail!(
            "llama-server startup timed out after {}s — check {}",
            super::js::number_string(self.config.startup_wait_sec),
            self.log_file().display()
        )
    }

    /// SIGTERM, up to 5 s of grace, then SIGKILL.
    pub async fn stop(&self) {
        self.stop_idle_watchdog();
        if self.config.remote.is_some() {
            return;
        }
        let Some(pid) = self.read_pid() else { return };
        if !is_alive(pid) {
            self.cleanup_pid_file();
            return;
        }
        signal(pid, crate::sys::process::SIGTERM);
        let deadline = now_ms() + STOP_GRACE_MS;
        while now_ms() < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
            if !is_alive(pid) {
                self.cleanup_pid_file();
                eprintln!("[llm] Server stopped (PID: {pid})");
                return;
            }
        }
        signal(pid, crate::sys::process::SIGKILL);
        self.cleanup_pid_file();
        eprintln!("[llm] Server force-killed (PID: {pid})");
    }

    /// Start unless already running; refuses while the LLM is off.
    pub async fn ensure(&self) -> Result<()> {
        if !self.is_enabled() {
            bail!("LLM is disabled. Run `gmax llm on` to enable.");
        }
        if self.config.remote.is_some() {
            return self.start().await;
        }
        if self.healthy().await {
            budget_check(self.read_pid()).map_err(|e| anyhow!(e.message))?;
            self.touch_idle();
            return Ok(());
        }
        self.start().await
    }

    pub fn touch_idle(&self) {
        self.state().last_request_time = now_ms();
    }

    /// `getStatus()`, in Node's key order.
    pub fn status(&self) -> Map<String, Value> {
        let pid = self.read_pid();
        let alive = pid.is_some_and(is_alive);
        let start_time = self.state().start_time;
        let mut m = Map::new();
        m.insert("running".into(), json!(alive));
        m.insert("pid".into(), if alive { json!(pid) } else { Value::Null });
        m.insert("port".into(), super::js::json_number(self.config.port));
        m.insert("model".into(), json!(self.config.model));
        let uptime = if alive && start_time != 0 { now_ms().saturating_sub(start_time) / 1000 } else { 0 };
        m.insert("uptime".into(), json!(uptime));
        m
    }

    /// The `GMAX_LLM_URL` server's `host:port`, if one is set.
    pub fn remote_host(&self) -> Option<&str> {
        self.config.remote.as_ref().map(|r| r.host.as_str())
    }

    /// `remoteStatus()`: whether the remote server's `/models` answers.
    pub async fn remote_status(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("running".into(), json!(self.healthy().await));
        m.insert("remote".into(), json!(true));
        m.insert("host".into(), json!(self.remote_host()));
        m.insert("model".into(), json!(self.config.model));
        m
    }

    fn start_idle_watchdog(&self) {
        self.stop_idle_watchdog();
        let timeout_ms = self.config.idle_timeout_min * 60.0 * 1000.0;
        let interval = Duration::from_millis(DEFAULT_IDLE_CHECK_INTERVAL_MS.min(timeout_ms) as u64);
        let task = tokio::spawn(async move {
            let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
            loop {
                tick.tick().await;
                let Some(server) = super::existing() else { return };
                if let Some(pid) = server.read_pid()
                    && !is_alive(pid)
                {
                    eprintln!("[llm] Server crashed (stale PID) — cleaning up");
                    server.cleanup_pid_file();
                    continue;
                }
                let last = server.state().last_request_time;
                if last == 0 {
                    continue;
                }
                if (now_ms().saturating_sub(last) as f64) > timeout_ms {
                    eprintln!(
                        "[llm] Server idle for {}min, shutting down",
                        super::js::number_string(server.config.idle_timeout_min)
                    );
                    server.stop_on_idle().await;
                    return;
                }
            }
        });
        self.state().idle_timer = Some(task);
    }

    /// `stop()` from inside the watchdog: the timer clears itself without
    /// aborting the task that is running it.
    async fn stop_on_idle(&self) {
        self.state().idle_timer = None;
        self.stop().await;
    }

    fn stop_idle_watchdog(&self) {
        if let Some(t) = self.state().idle_timer.take() {
            t.abort();
        }
    }

    fn read_pid(&self) -> Option<i32> {
        let raw = std::fs::read_to_string(self.pid_file()).ok()?;
        let n = super::js::parse_int(super::js::trim(&raw));
        (n.is_finite() && n > 0.0 && n <= f64::from(i32::MAX)).then_some(n as i32)
    }

    fn cleanup_pid_file(&self) {
        let _ = std::fs::remove_file(self.pid_file());
        self.state().start_time = 0;
    }
}

/// `resourceBudget.check(pid)`, `pid` being Node's `number | null`: off
/// macOS admitted, on macOS the ledger's check of the adopted process.
/// Tests never read or write the user's own ledger, here or below.
pub(crate) fn budget_check(pid: Option<i32>) -> Result<(), Refusal> {
    if cfg!(target_os = "macos") && !cfg!(test) {
        return Budget::daemon().check_pid(Some(pid.map(i64::from))).map(|_| ());
    }
    Ok(())
}

/// `resourceBudget.reserve(mb, kind)`: off macOS only the size is checked.
pub(crate) fn budget_reserve(mb: f64, kind: &str) -> Result<Reservation, Refusal> {
    if cfg!(target_os = "macos") && !cfg!(test) {
        return Budget::daemon().reserve(mb, kind);
    }
    if !mb.is_finite() || mb <= 0.0 || mb > DEFAULT_RESOURCE_BUDGET_MB {
        return Err(Refusal { message: "invalid resource reservation".into(), critical: false, admission: true });
    }
    Ok(Reservation::none())
}

/// `reservation.attach(pid, true)`: the spawned group takes the charge.
pub(crate) fn budget_attach(reservation: &mut Reservation, pid: i32) -> Result<(), Refusal> {
    if cfg!(target_os = "macos") && !cfg!(test) {
        return reservation.attach(&Budget::daemon(), i64::from(pid), true);
    }
    Ok(())
}

/// `openRotatedLog`: the folder made, the log moved to `.prev` past 5 MB,
/// then opened for appending.
pub(crate) fn open_rotated_log(path: &Path) -> Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let mut prev = path.as_os_str().to_owned();
        prev.push(".prev");
        let _ = std::fs::rename(path, prev);
    }
    Ok(std::fs::OpenOptions::new().create(true).append(true).open(path)?)
}

/// `spawn(binary, args, { detached: true, stdio: ["ignore", log, log] })`:
/// its own session, so its group outlives this process.
fn spawn_detached(binary: &str, args: &[String], log: std::fs::File) -> std::io::Result<std::process::Child> {
    let err = log.try_clone()?;
    let mut cmd = std::process::Command::new(binary);
    cmd.args(args).stdin(std::process::Stdio::null()).stdout(log).stderr(err);
    crate::sys::process::detach_session(&mut cmd);
    cmd.spawn()
}
