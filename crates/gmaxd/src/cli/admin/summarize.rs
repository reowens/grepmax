//! `src/commands/summarize.ts`: the daemon's `summarize` stream when a daemon
//! runs, else Node's direct mode, whose `generateSummaries` is a stub that
//! summarizes nothing. Neither side loads a model (see the HARD STOP in
//! CLAUDE.md); the spinner prints only on a TTY.

use super::index_local::Spinner;
use super::opt;
use crate::cli::home::cwd;
use crate::cli::ipc;
use crate::cli::parse::Invocation;
use crate::cli::project::ensure_project_paths;
use serde_json::{Value, json};

pub fn run(inv: &Invocation) -> i32 {
    let paths = ensure_project_paths(&cwd());
    let prefix = opt(inv, "path").map(|p| format!("{}/", crate::paths::resolve(&cwd(), p)));
    let spinner = Spinner::new();
    if !ipc::is_running(None) {
        // `generateSummaries` returns { summarized: 0, remaining: 0 }.
        spinner.succeed("All chunks already have summaries (or summarizer unavailable)");
        return 0;
    }
    let mut cmd = json!({"cmd": "summarize", "root": paths.root});
    if let Some(prefix) = prefix.filter(|p| !p.is_empty()) {
        cmd["pathPrefix"] = json!(prefix);
    }
    let done = ipc::send_streaming(&cmd, |_| {}, None).and_then(|done| {
        if done.get("ok") == Some(&Value::Bool(true)) {
            Ok(done)
        } else {
            Err(done.get("error").and_then(Value::as_str).unwrap_or("daemon summarize failed").to_string())
        }
    });
    match done {
        Ok(done) => {
            let count = |k: &str| done.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            let (summarized, remaining) = (count("summarized"), count("remaining"));
            if summarized > 0.0 {
                let more = if remaining > 0.0 { format!(" ({}+ remaining — run again)", crate::cli::out::js_number(remaining)) } else { String::new() };
                spinner.succeed(&format!("Summarized {} chunks{more}", crate::cli::out::js_number(summarized)));
            } else {
                spinner.succeed("All chunks already have summaries (or summarizer unavailable)");
            }
            0
        }
        Err(message) => {
            spinner.fail(&format!("Summarization failed: {message}"));
            1
        }
    }
}
