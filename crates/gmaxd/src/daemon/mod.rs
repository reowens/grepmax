//! The daemon's command dispatch, `handleCommand` in
//! `src/lib/daemon/ipc-handler.ts`: one JSON request line in, then either one
//! answer line or, for a streaming command, progress lines and a `done` line.
//!
//! Each command group lives in its own file under `commands/` and exposes a
//! [`Handler`]: it answers `Some(reply)` for the commands it owns and `None`
//! for every other name. `commands::GROUPS` lists the groups in the order
//! they are asked; a new group adds its `pub mod` line and its `handle` line
//! there, before `verbs`, which answers last as Node's `default:` branch does.

pub mod commands;
pub mod control;
pub mod eligibility;
pub mod maintenance;
pub mod migration;
pub mod mlx;
pub mod paused;
pub mod pending;
pub mod pressure;
pub mod projects;
pub mod store_slot;
pub mod watcher_store;

use futures::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

pub type Cmd = Map<String, Value>;

pub enum Reply {
    /// One answer line; the connection ends after it.
    Line(Value),
    /// A streaming command (`startStreaming`): every value received is
    /// written as its own line, with a heartbeat line every 5 s while none
    /// arrives, and the connection ends when the sender is dropped. The
    /// handler sees a closed connection as `sender.is_closed()`, Node's
    /// abort on the socket's `close`.
    Stream(UnboundedReceiver<Value>),
}

/// One command group: `Some` for a command it owns, `None` otherwise.
pub type Handler = for<'a> fn(&'a crate::Server, &'a str, &'a Cmd) -> BoxFuture<'a, Option<Reply>>;

/// `handleCommand`: the first group that owns `cmd.cmd` answers.
pub async fn dispatch(server: &crate::Server, cmd: &Cmd) -> Reply {
    let name = match cmd.get("cmd") {
        Some(Value::String(s)) => s.clone(),
        None => return unknown("undefined"),
        Some(other) => other.to_string(),
    };
    for handle in commands::GROUPS {
        if let Some(reply) = handle(server, &name, cmd).await {
            return reply;
        }
    }
    unknown(&name)
}

fn unknown(name: &str) -> Reply {
    Reply::Line(json!({"ok": false, "error": format!("unknown command: {name}")}))
}

/// `{ type: "progress", ...data }`, `writeProgress`'s line.
pub fn progress(data: Value) -> Value {
    typed("progress", data)
}

/// `{ type: "done", ...data }`, `writeDone`'s line.
pub fn done(data: Value) -> Value {
    typed("done", data)
}

fn typed(kind: &str, data: Value) -> Value {
    let mut m = Map::new();
    m.insert("type".into(), json!(kind));
    if let Value::Object(fields) = data {
        for (k, v) in fields {
            m.insert(k, v);
        }
    }
    Value::Object(m)
}
