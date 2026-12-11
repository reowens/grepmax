//! `src/commands/investigate.ts` up to the model: the root, the daemon and
//! its `llm-start`. Once the LLM server answers, the question loop
//! (`src/lib/llm/investigate.ts`, which runs in the CLI process against the
//! LLM server) has no Rust equivalent and goes to Node.

use super::{js_str, opt};
use crate::cli::ipc;
use crate::cli::out::error;
use crate::cli::parse::Invocation;
use crate::cli::project::resolve_root_or_exit;
use serde_json::{Value, json};

pub fn run(inv: &Invocation) -> i32 {
    if resolve_root_or_exit(opt(inv, "root")).is_none() {
        return 1;
    }
    match ipc::ensure_daemon_running() {
        Err(message) => {
            error(&format!("Investigate failed: {message}"));
            return 1;
        }
        Ok(false) => {
            // `daemonRequiredRefusal("gmax investigate") ?? "Failed to start daemon"`.
            error(if crate::cli::store_access::daemon_bypassed() {
                "gmax investigate needs the gmax daemon, and GMAX_NO_DAEMON=1 is set, so none was started; unset GMAX_NO_DAEMON to run it"
            } else {
                "Failed to start daemon"
            });
            return 1;
        }
        Ok(true) => {}
    }
    let started = ipc::send(&json!({"cmd": "llm-start"}), Some(90_000));
    if started.get("ok") != Some(&Value::Bool(true)) {
        error(&format!("LLM server error: {}", js_str(started.get("error"))));
        error("Run `gmax llm on` to enable the LLM server.");
        return 1;
    }
    crate::cli::hand_off()
}
