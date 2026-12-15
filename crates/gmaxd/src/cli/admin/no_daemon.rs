//! `add` and `index` when no daemon may be started (`ensureDaemonRunning()`
//! answers false without trying): Node's direct mode, run in-process, with
//! the notice it prints first (`daemonBypassNotice() ??
//! autostartDisabledNotice()`, `src/lib/utils/autostart.ts`).

use crate::cli::home::global_root;
use crate::cli::ipc;
use crate::cli::store_access::daemon_bypassed;

/// Whether this process indexes as Node's direct mode would: the global
/// config's embedding generation resolves (`embed_local::could_sync`). On
/// the gemma2 tier, or the gemma2 profile, the pool's worker refuses at
/// start off the profile and each file fails, as in Node. Otherwise
/// [`refusal`].
pub fn indexes_in_process() -> bool {
    crate::cli::embed_local::could_sync(&crate::generation::config::read_global_config(&global_root()))
}

/// `command` refused where [`indexes_in_process`] is false: exit 2.
pub fn refusal(command: &str) -> i32 {
    let config = crate::generation::config::read_global_config(&global_root());
    let why = crate::cli::embed_local::cannot_sync(&config);
    crate::cli::refuse(&format!("{command} with no daemon running is not supported here: {why}"))
}

/// `autostartDisabledNotice()`.
fn autostart_disabled_notice() -> Option<String> {
    if let Some(safety) = ipc::safety_stop_reason() {
        return Some(format!(
            "Gmax is paused by a persistent host safety stop: {safety}. Mutations remain blocked until containment is reviewed."
        ));
    }
    let reason = ipc::autostart_disabled_reason();
    if reason == Some("profile") {
        return Some("Gemma profile: running in-process, without a daemon or watcher. Run gmax index after source changes.".into());
    }
    if std::env::var("GMAX_SECONDARY_STORE").as_deref() == Ok("1") {
        return Some(format!(
            "This project's index lives in {} on an external drive — running in-process, not watched. Run `gmax index` after changing it.",
            global_root().display()
        ));
    }
    let undo = match reason? {
        "safety" => "review the persistent host safety stop before resuming".to_string(),
        "env" => "unset GMAX_NO_AUTOSTART".to_string(),
        _ => format!("rm {}", global_root().join("autostart-disabled").display()),
    };
    Some(format!("Daemon autostart is disabled — running in-process. Re-enable with: {undo}"))
}

/// `daemonBypassNotice() ?? autostartDisabledNotice()`.
pub fn notice() -> Option<String> {
    if daemon_bypassed() {
        return Some("GMAX_NO_DAEMON=1 is set, so gmax started no daemon or watcher".into());
    }
    autostart_disabled_notice()
}
