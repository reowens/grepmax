//! The manager's host calls: `/health` over `embed/mlx.rs`, `lsof` for the
//! port's owner, `uv run python server.py` in its own session, the group
//! stopped as `terminateProcessGroup` stops it, and `resolveMlxHfHome`.

use super::{BudgetRefusal, Child, Deps, Health, Reservation};
use futures::future::BoxFuture;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub struct Live;

struct LiveChild {
    pid: i32,
    exited: Arc<AtomicBool>,
}

impl Child for LiveChild {
    fn pid(&self) -> i32 {
        self.pid
    }

    fn event(&self) -> Option<Option<String>> {
        self.exited.load(Ordering::SeqCst).then_some(None)
    }
}

fn home() -> PathBuf {
    crate::generation::default_home()
}

/// `process.kill(-pgid, 0)` succeeding.
fn group_running(pgid: i32) -> bool {
    match crate::sys::process::kill(group(pgid), 0) {
        Ok(()) => true,
        Err(e) => e.raw_os_error() == Some(libc::EPERM),
    }
}

fn group(pgid: i32) -> i32 {
    if cfg!(unix) { -pgid } else { pgid }
}

/// `terminateProcessGroup(pgid)`: SIGTERM, 3 s, SIGKILL, 1 s.
pub(crate) async fn terminate_process_group(pgid: i32) -> bool {
    use crate::sys::process::{SIGKILL, kill, no_such_process};
    use libc::SIGTERM;
    async fn wait_for_exit(pgid: i32, timeout_ms: u64) -> bool {
        for _ in 0..timeout_ms.div_ceil(100).max(1) {
            if !group_running(pgid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        !group_running(pgid)
    }
    if let Err(e) = kill(group(pgid), SIGTERM) {
        return no_such_process(&e);
    }
    if wait_for_exit(pgid, 3_000).await {
        return true;
    }
    if let Err(e) = kill(group(pgid), SIGKILL)
        && no_such_process(&e)
    {
        return true;
    }
    wait_for_exit(pgid, 1_000).await
}

fn has_snapshot(model_dir: &Path) -> bool {
    std::fs::read_dir(model_dir.join("snapshots")).is_ok_and(|mut d| d.next().is_some())
}

fn debug(msg: &str) {
    if crate::walk::watch::cli::verbose() {
        eprintln!("[mlx] {msg}");
    }
}

/// `resolveMlxHfHome(modelId)`: `~/.gmax/hf`, seeded once from the inherited
/// HF cache when the model is there.
pub fn resolve_hf_home(model: &str, local: &Path) -> String {
    let hub = local.join("hub");
    let name = format!("models--{}", model.replace('/', "--"));
    let local_model = hub.join(&name);
    let _ = std::fs::create_dir_all(&hub);
    if has_snapshot(&local_model) {
        return local.display().to_string();
    }
    let inherited = std::env::var_os("HF_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(crate::sys::host::home_dir()).join(".cache").join("huggingface"));
    let source = inherited.join("hub").join(&name);
    let tmp = hub.join(format!(".seed-{name}"));
    if has_snapshot(&source) {
        let _ = std::fs::remove_dir_all(&tmp);
        let copied = std::process::Command::new("cp")
            .arg("-R")
            .arg(&source)
            .arg(&tmp)
            .status()
            .map_err(|e| e.to_string())
            .and_then(|s| if s.success() { Ok(()) } else { Err(format!("Command failed: cp -R {} {}", source.display(), tmp.display())) })
            .and_then(|()| std::fs::rename(&tmp, &local_model).map_err(|e| e.to_string()));
        match copied {
            Ok(()) => debug(&format!("seeded local HF cache for {model} from {}", source.display())),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp);
                debug(&format!("local HF cache seed failed ({e}) — model will download on first server start"));
            }
        }
    }
    local.display().to_string()
}

impl Deps for Live {
    fn shutting_down(&self) -> bool {
        crate::daemon::pressure::stopping()
    }

    fn probe_health(&self, port: Option<u16>) -> BoxFuture<'_, Health> {
        Box::pin(async move {
            if port.is_none() {
                return Health::Unavailable("invalid port".into());
            }
            let r = tokio::task::spawn_blocking(|| crate::embed::mlx::request_json("/health", None)).await;
            let Ok(r) = r else { return Health::Unavailable("health probe failed".into()) };
            if r.status != Some(200) {
                return Health::Unavailable(r.detail.unwrap_or_else(|| "health status unknown".into()));
            }
            let data = r.data.unwrap_or(Value::Null);
            match (data.get("status").and_then(Value::as_str), data.get("model").and_then(Value::as_str)) {
                (Some("ok"), Some(model)) => Health::Healthy {
                    model: model.to_string(),
                    owner: data.get("owner").and_then(Value::as_str).map(str::to_string),
                },
                _ => Health::Unavailable("invalid health body".into()),
            }
        })
    }

    fn port_pid(&self, port: Option<u16>) -> Option<i32> {
        let out = std::process::Command::new("lsof")
            .args(["-nP", &format!("-tiTCP:{}", port?), "-sTCP:LISTEN"])
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        String::from_utf8_lossy(&out.stdout).trim().lines().next()?.trim().parse().ok()
    }

    fn server_dir(&self) -> Option<PathBuf> {
        if let Some(payload) = crate::assets::current() {
            return payload.mlx().unwrap_or_else(|e| {
                eprintln!("[daemon] MLX unavailable: {e:#}");
                None
            });
        }
        let root = PathBuf::from(crate::cli::admin::install_util::package_root());
        [root.join("mlx-embed-server"), root.join("dist").join("mlx-embed-server")]
            .into_iter()
            .find(|dir| dir.join("server.py").exists())
    }

    fn open_log(&self) -> std::io::Result<Option<std::fs::File>> {
        crate::daemon::commands::llm::server::open_rotated_log(&home().join("logs").join("mlx-embed-server.log"))
            .map(Some)
            .map_err(std::io::Error::other)
    }

    fn spawn(&self, dir: &Path, env: &[(String, String)], log: Option<&std::fs::File>) -> Result<Arc<dyn Child>, String> {
        let mut cmd = std::process::Command::new("uv");
        cmd.args(["run", "python", "server.py"]).current_dir(dir).stdin(std::process::Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        match log.map(|f| (f.try_clone(), f.try_clone())) {
            Some((Ok(out), Ok(err))) => {
                cmd.stdout(out).stderr(err);
            }
            _ => {
                cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            }
        }
        crate::sys::process::detach_session(&mut cmd);
        // Node's spawn of a missing or unrunnable `uv` returns a child with no PID.
        let mut child = cmd.spawn().map_err(|_| "spawned MLX process has no PID".to_string())?;
        let pid = child.id() as i32;
        let exited = Arc::new(AtomicBool::new(false));
        let flag = exited.clone();
        // Node's child_process reaps an exited child; this thread does the
        // same, so the group check fails once it is gone.
        std::thread::spawn(move || {
            let _ = child.wait();
            flag.store(true, Ordering::SeqCst);
        });
        Ok(Arc::new(LiveChild { pid, exited }))
    }

    fn terminate_group(&self, child: Arc<dyn Child>) -> BoxFuture<'_, bool> {
        Box::pin(terminate_process_group(child.pid()))
    }

    fn sleep(&self, ms: u64) -> BoxFuture<'_, ()> {
        Box::pin(tokio::time::sleep(Duration::from_millis(ms)))
    }

    fn owner_token(&self) -> String {
        uuid::Uuid::new_v4().to_string()
    }

    fn assert_expansion_admission(&self) -> Result<(), String> {
        crate::daemon::pressure::assert_heavy_operation_admission("mlx-start")
    }

    fn budget_check(&self, pid: Option<i32>) -> Result<(), String> {
        crate::daemon::commands::llm::server::budget_check(pid).map_err(|e| e.message)
    }

    fn budget_reserve(&self, mb: f64) -> Result<Reservation, BudgetRefusal> {
        crate::daemon::commands::llm::server::budget_reserve(mb, "embedding")
            .map_err(|e| BudgetRefusal { message: e.message, admission: e.admission })
    }

    fn budget_attach(&self, reservation: &mut Reservation, pid: i32) -> Result<(), BudgetRefusal> {
        crate::daemon::commands::llm::server::budget_attach(reservation, pid)
            .map_err(|e| BudgetRefusal { message: e.message, admission: e.admission })
    }

    fn hf_home(&self, model: &str) -> String {
        resolve_hf_home(model, &home().join("hf"))
    }

    fn now_ms(&self) -> u64 {
        crate::walk::watch::recovery::now_ms()
    }
}
