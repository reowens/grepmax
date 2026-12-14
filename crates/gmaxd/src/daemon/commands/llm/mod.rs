//! The model features (R6-3d): `review`, `summarize`, `llm-start`,
//! `llm-stop` and `llm-status`, as `ipc-handler.ts` and `daemon.ts` answer
//! them. The local model server is one per daemon (`LlmServer`), made at
//! startup ([`init`]) and stopped at shutdown ([`shutdown`]).

pub mod config;
pub mod diff;
pub mod http;
pub mod js;
pub mod remote;
pub mod report;
pub mod review;
pub mod risk;
pub mod server;
pub mod tools;
#[cfg(test)]
mod tests;

use crate::daemon::commands::indexing::ops;
use crate::daemon::{Cmd, Reply};
use futures::future::BoxFuture;
use serde_json::{Map, Value, json};
use server::LlmServer;
use std::path::PathBuf;
use std::sync::OnceLock;

static LLM: OnceLock<Result<LlmServer, String>> = OnceLock::new();

/// Startup step 6, `new LlmServer()`: constructed, not started. A bad chat
/// setting (`GMAX_LLM_HOST` not loopback, a bad `GMAX_LLM_URL`) turns chat
/// off with its error, as in Node; search and indexing run.
pub fn init(home: PathBuf) {
    let server = LlmServer::new(home).map_err(|e| e.to_string());
    if let Err(e) = &server {
        eprintln!("[llm] chat is off: {e}");
    }
    let _ = LLM.set(server);
}

fn made() -> &'static Result<LlmServer, String> {
    LLM.get_or_init(|| LlmServer::new(crate::generation::default_home()).map_err(|e| e.to_string()))
}

/// The daemon's `LlmServer`, made on first use if startup did not.
pub fn existing() -> Option<&'static LlmServer> {
    made().as_ref().ok()
}

/// Shutdown's "Stop LLM server if running".
pub async fn shutdown() {
    if let Some(Ok(server)) = LLM.get() {
        server.stop().await;
    }
}

fn with_status(status: Map<String, Value>) -> Value {
    let mut m = Map::new();
    m.insert("ok".into(), json!(true));
    m.extend(status);
    Value::Object(m)
}

/// `llmUnavailable()`: the bad setting's error, else "daemon not initialized".
fn not_initialized() -> Value {
    let error = made().as_ref().err().map_or("daemon not initialized", String::as_str);
    json!({"ok": false, "error": error})
}

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        let line = match name {
            "summarize" => return Some(summarize(server, cmd)),
            "review" => review(server, cmd),
            "llm-start" => match existing() {
                None => not_initialized(),
                Some(llm) => match ops::admit("llm-start").await {
                    Err(refusal) => refusal.response(),
                    Ok(_op) => match llm.start().await {
                        Ok(()) => {
                            crate::daemon::control::idle::touch();
                            if llm.remote_host().is_some() {
                                with_status(llm.remote_status().await)
                            } else {
                                with_status(llm.status())
                            }
                        }
                        Err(e) => json!({"ok": false, "error": e.to_string()}),
                    },
                },
            },
            "llm-stop" => match existing() {
                None => not_initialized(),
                Some(llm) => match ops::admit("llm-stop").await {
                    Err(refusal) => refusal.response(),
                    Ok(_op) => {
                        llm.stop().await;
                        match llm.remote_host() {
                            Some(host) => json!({"ok": true, "remote": true, "host": host}),
                            None => json!({"ok": true}),
                        }
                    }
                },
            },
            "llm-status" => match existing() {
                None => not_initialized(),
                Some(llm) if llm.remote_host().is_some() => with_status(llm.remote_status().await),
                Some(llm) => with_status(llm.status()),
            },
            _ => return None,
        };
        Some(Reply::Line(line))
    })
}

/// `summarize`: under the project's lock and a shared `summarize-project`
/// operation, as `summarizeProject` runs it. `generateSummaries` is a no-op
/// stub in Node (the summarizer is disabled on purpose), so the stream is its
/// `done` line. A connection closed while waiting gives up, as the abort on
/// `close` does.
fn summarize(server: &crate::Server, cmd: &Cmd) -> Reply {
    let root = crate::js_string(cmd.get("root"));
    if root.is_empty() {
        return Reply::Line(json!({"ok": false, "error": "missing root"}));
    }
    let slot = server.store.clone();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        tokio::select! {
            line = summarize_done(&root, || slot.get().is_some()) => { let _ = tx.send(crate::daemon::done(line)); }
            _ = tx.closed() => {}
        }
    });
    Reply::Stream(rx)
}

/// The `done` line, once the lock and the operation are held.
/// A pause that begins before the lock comes answers `Aborted`.
async fn summarize_done(root: &str, ready: impl FnOnce() -> bool) -> Value {
    let request = ops::request();
    let _lock = match request.project_lock(root).await {
        Ok(lock) => lock,
        Err(refusal) => return refusal.response(),
    };
    let _op = match request.admit("summarize-project").await {
        Ok(op) => op,
        Err(refusal) => return refusal.response(),
    };
    if !ready() {
        return json!({"ok": false, "error": "daemon resources not ready"});
    }
    json!({"ok": true, "summarized": 0, "remaining": 0})
}

/// `review`: answers at once; the review runs after, as a shared `review`
/// operation (no project lock, as in Node), and its outcome only reaches
/// the log.
fn review(server: &crate::Server, cmd: &Cmd) -> Value {
    let root = crate::js_string(cmd.get("root"));
    let commit_ref = if js::truthy(cmd.get("commitRef")) { js::string(cmd.get("commitRef")) } else { "HEAD".into() };
    if root.is_empty() {
        return json!({"ok": false, "error": "missing root"});
    }
    let slot = server.store.clone();
    let home = server.home.clone();
    tokio::spawn(async move {
        let _op = match ops::admit("review").await {
            Ok(op) => op,
            Err(refusal) => {
                eprintln!("[review] {refusal}");
                return;
            }
        };
        crate::daemon::control::idle::touch();
        let Some(llm) = existing() else {
            match made() {
                Err(e) => eprintln!("[review] failed: {e}"),
                Ok(_) => eprintln!("[review] daemon not initialized, skipping"),
            }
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
