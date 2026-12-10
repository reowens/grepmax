//! `ping` and `shutdown`. The connection loop stops the server after it
//! writes the `shutdown` answer.

use crate::daemon::{Cmd, Reply};
use futures::future::BoxFuture;
use serde_json::json;

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, _cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        match name {
            "ping" => Some(Reply::Line(json!({
                "ok": true,
                "ready": true,
                "pid": std::process::id(),
                "uptime": server.started.elapsed().as_secs(),
                "version": concat!("gmaxd ", env!("CARGO_PKG_VERSION")),
                "capabilities": {"searchDiagnostics": 1, "perFileSearch": 1},
            }))),
            "shutdown" => Some(Reply::Line(json!({"ok": true}))),
            _ => None,
        }
    })
}
