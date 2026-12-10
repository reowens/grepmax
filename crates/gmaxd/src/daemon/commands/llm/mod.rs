//! The model features (R6-3d): `review`, `summarize`, `llm-start`,
//! `llm-stop` and `llm-status`, as `ipc-handler.ts` and `daemon.ts` answer
//! them. The local model server is one per daemon (`LlmServer`), made at
//! startup ([`init`]) and stopped at shutdown ([`shutdown`]).

pub mod config;
pub mod diff;
pub mod http;
pub mod js;
pub mod report;
pub mod review;
pub mod risk;
pub mod server;
pub mod tools;
#[cfg(test)]
mod tests;

use crate::daemon::{Cmd, Reply};
use futures::future::BoxFuture;
use serde_json::{Map, Value, json};
use server::LlmServer;
use std::path::PathBuf;
use std::sync::OnceLock;

static LLM: OnceLock<Option<LlmServer>> = OnceLock::new();

/// Startup step 6, `new LlmServer()`: constructed, not started. A
/// `GMAX_LLM_HOST` that is not loopback fails the start, as in Node.
pub fn init(home: PathBuf) -> anyhow::Result<()> {
    let server = LlmServer::new(home)?;
    let _ = LLM.set(Some(server));
    Ok(())
}

/// The daemon's `LlmServer`, made on first use if startup did not.
pub fn existing() -> Option<&'static LlmServer> {
    LLM.get_or_init(|| LlmServer::new(crate::generation::default_home()).ok()).as_ref()
}

/// Shutdown's "Stop LLM server if running".
pub async fn shutdown() {
    if let Some(Some(server)) = LLM.get() {
        server.stop().await;
    }
}

fn with_status(status: Map<String, Value>) -> Value {
    let mut m = Map::new();
    m.insert("ok".into(), json!(true));
    m.extend(status);
    Value::Object(m)
}

fn not_initialized() -> Value {
    json!({"ok": false, "error": "daemon not initialized"})
}

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        let line = match name {
            "summarize" => return Some(summarize(cmd)),
            "review" => review(server, cmd),
            "llm-start" => match existing() {
                None => not_initialized(),
                Some(llm) => match llm.start().await {
                    Ok(()) => with_status(llm.status()),
                    Err(e) => json!({"ok": false, "error": e.to_string()}),
                },
            },
            "llm-stop" => match existing() {
                None => not_initialized(),
                Some(llm) => {
                    llm.stop().await;
                    json!({"ok": true})
                }
            },
            "llm-status" => match existing() {
                None => not_initialized(),
                Some(llm) => with_status(llm.status()),
            },
            _ => return None,
        };
        Some(Reply::Line(line))
    })
}

/// `summarize`: `generateSummaries` is a no-op stub in Node (the summarizer
/// is disabled on purpose), so the stream is its `done` line.
fn summarize(cmd: &Cmd) -> Reply {
    if crate::js_string(cmd.get("root")).is_empty() {
        return Reply::Line(json!({"ok": false, "error": "missing root"}));
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let _ = tx.send(crate::daemon::done(json!({"ok": true, "summarized": 0, "remaining": 0})));
    Reply::Stream(rx)
}

/// `review`: answers at once; the review runs after, and its outcome only
/// reaches the log.
fn review(server: &crate::Server, cmd: &Cmd) -> Value {
    let root = crate::js_string(cmd.get("root"));
    let commit_ref = if js::truthy(cmd.get("commitRef")) { js::string(cmd.get("commitRef")) } else { "HEAD".into() };
    if root.is_empty() {
        return json!({"ok": false, "error": "missing root"});
    }
    let slot = server.store.clone();
    let home = server.home.clone();
    tokio::spawn(async move {
        let Some(llm) = existing() else {
            eprintln!("[review] daemon not initialized, skipping");
            return;
        };
        let run = async {
            llm.ensure().await?;
            let config = config::get_llm_config()?;
            let store = slot.get();
            review::review_commit(store.as_deref(), &home, &config, &commit_ref, &root).await
        };
        match run.await {
            Ok(r) => eprintln!(
                "[review] {} — {} finding(s) in {}s",
                r.commit,
                r.finding_count,
                js::number_string(r.duration)
            ),
            Err(e) => eprintln!("[review] failed: {e}"),
        }
    });
    json!({"ok": true})
}
