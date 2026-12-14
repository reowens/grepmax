//! `src/commands/llm.ts`: `llm` and `llm status` read the daemon's
//! `llm-status`, `start` and `stop` send `llm-start` and `llm-stop`, `on` and
//! `off` set `llmEnabled` in the global config. Only the daemon starts the
//! LLM server; this side never runs a model. Node's actions end in a
//! `finally` that exits with `process.exitCode`, so a throw (a startup
//! refusal, a config that cannot be written) ends the command silently with
//! exit 0.

use super::globalcfg::{read_global_config, write_global_config};
use crate::cli::ipc;
use crate::cli::out::{error, js_number, log};
use crate::cli::parse::Invocation;
use crate::daemon::commands::llm::config::{LlmConfig, get_llm_config};
use crate::daemon::commands::llm::js;
use crate::daemon::commands::llm::remote::{self, llm_url_set, remote_status_line, remote_stop_line};
use serde_json::{Value, json};

pub fn run(inv: &Invocation) -> i32 {
    match inv.path.get(1).copied() {
        Some("start") => start(),
        Some("stop") => stop(),
        Some("on") => set_enabled(true),
        Some("off") => off(),
        _ => status(),
    }
}

fn ok(v: &Value) -> bool {
    v.get("ok") == Some(&Value::Bool(true))
}

fn enabled_word() -> &'static str {
    if read_global_config().get("llmEnabled") == Some(&Value::Bool(true)) { "enabled" } else { "disabled" }
}

/// `remoteConfig(failure)`: `GMAX_LLM_URL` set in this process, its config,
/// checked here rather than in the daemon. `Some(Err(1))` once a bad setting
/// is reported.
fn remote_config(failure: &str) -> Option<Result<LlmConfig, i32>> {
    if !llm_url_set() {
        return None;
    }
    Some(get_llm_config().map_err(|e| {
        error(&format!("{failure} {e}"));
        1
    }))
}

fn block_on<F: std::future::Future>(f: F) -> Option<F::Output> {
    Some(tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?.block_on(f))
}

/// `showStatus()`.
fn status() -> i32 {
    let enabled = enabled_word();
    match remote_config("Failed to get LLM status:") {
        Some(Err(code)) => return code,
        Some(Ok(config)) => {
            if let Some(r) = &config.remote {
                let answering = match block_on(remote::probe_remote(r)) {
                    Some(Ok(answering)) => answering,
                    Some(Err(e)) => {
                        error(&format!("Failed to get LLM status: {e}"));
                        return 1;
                    }
                    None => false,
                };
                log(&remote_status_line(enabled == "enabled", &r.host, answering));
                log(&format!("  Model: {}", config.model));
                return 0;
            }
        }
        None => {}
    }
    if !ipc::is_running(None) {
        log(&format!("LLM: {enabled} · server not running (daemon not started)"));
        return 0;
    }
    let resp = ipc::send(&json!({"cmd": "llm-status"}), None);
    if !ok(&resp) {
        error(&format!("Failed to get LLM status: {}", js::string(resp.get("error"))));
        return 1;
    }
    if js::truthy(resp.get("remote")) {
        log(&remote_status_line(enabled == "enabled", &js::string(resp.get("host")), js::truthy(resp.get("running"))));
        log(&format!("  Model: {}", js::string(resp.get("model"))));
    } else if js::truthy(resp.get("running")) {
        let model = js::basename(&js::string(resp.get("model"))).to_string();
        let uptime = js::number(resp.get("uptime"));
        let uptime = if uptime.is_nan() || uptime == 0.0 { 0.0 } else { uptime };
        log(&format!("LLM: enabled · running (PID: {}, port: {})", js::string(resp.get("pid")), js::string(resp.get("port"))));
        log(&format!("  Model: {model}"));
        log(&format!("  Uptime: {}m {}s", js_number((uptime / 60.0).floor()), js_number(uptime % 60.0)));
    } else {
        log(&format!("LLM: {enabled} · server not running"));
    }
    0
}

/// `llm start`: the daemon found or started, then its `llm-start`.
fn start() -> i32 {
    match remote_config("Failed:") {
        Some(Err(code)) => return code,
        Some(Ok(config)) => {
            if let Some(r) = &config.remote {
                let enabled = enabled_word() == "enabled";
                return match block_on(remote::remote_ready(&config, enabled)) {
                    Some(Ok(())) => {
                        log(&format!("LLM server is remote ({}) and answering (model: {})", r.host, config.model));
                        0
                    }
                    Some(Err(e)) => {
                        error(&format!("Failed: {e}"));
                        1
                    }
                    None => 1,
                };
            }
        }
        None => {}
    }
    match ipc::ensure_daemon_running() {
        Err(_) => return 0,
        Ok(false) => {
            error(&if crate::cli::store_access::daemon_bypassed() {
                "The LLM server needs the gmax daemon, and GMAX_NO_DAEMON=1 is set, so none was started; unset GMAX_NO_DAEMON to run it".to_string()
            } else {
                match super::repair::autostart_disabled_undo() {
                    Some(undo) => format!("Daemon autostart is disabled and the LLM server needs the daemon. Re-enable with: {undo}"),
                    None => "Failed to start daemon".into(),
                }
            });
            return 1;
        }
        Ok(true) => {}
    }
    log("Starting LLM server...");
    let resp = ipc::send(&json!({"cmd": "llm-start"}), Some(90_000));
    if !ok(&resp) {
        error(&format!("Failed: {}", js::string(resp.get("error"))));
        return 1;
    }
    if js::truthy(resp.get("remote")) {
        log(&format!(
            "LLM server is remote ({}) and answering (model: {})",
            js::string(resp.get("host")),
            js::string(resp.get("model"))
        ));
        return 0;
    }
    let model = js::basename(&js::string(resp.get("model"))).to_string();
    log(&format!(
        "LLM server ready (PID: {}, port: {}, model: {model})",
        js::string(resp.get("pid")),
        js::string(resp.get("port"))
    ));
    0
}

fn stop() -> i32 {
    match remote_config("Failed:") {
        Some(Err(code)) => return code,
        Some(Ok(config)) => {
            if let Some(r) = &config.remote {
                log(&remote_stop_line(&r.host));
                return 0;
            }
        }
        None => {}
    }
    if !ipc::is_running(None) {
        log("Daemon not running");
        return 0;
    }
    let resp = ipc::send(&json!({"cmd": "llm-stop"}), None);
    if !ok(&resp) {
        error(&format!("Failed: {}", js::string(resp.get("error"))));
        return 1;
    }
    if js::truthy(resp.get("remote")) {
        log(&remote_stop_line(&js::string(resp.get("host"))));
    } else {
        log("LLM server stopped");
    }
    0
}

fn off() -> i32 {
    if !llm_url_set() && ipc::is_running(None) {
        let status = ipc::send(&json!({"cmd": "llm-status"}), None);
        if ok(&status) && js::truthy(status.get("running")) && !js::truthy(status.get("remote")) {
            ipc::send(&json!({"cmd": "llm-stop"}), None);
            log("LLM server stopped.");
        }
    }
    set_enabled(false)
}

/// `config.llmEnabled = enabled; writeGlobalConfig(config)`.
fn set_enabled(enabled: bool) -> i32 {
    let mut config = read_global_config();
    config.set("llmEnabled", Some(json!(enabled)));
    if write_global_config(&config).is_err() {
        return 0;
    }
    log(if enabled {
        "LLM enabled. Use `gmax llm start` to start the server."
    } else {
        "LLM disabled. Server will not auto-start."
    });
    0
}
