//! `watch` (`requestWatch`), `unwatch` (`releaseWatch`) and `project-stats`
//! (`projectStats`).

use super::startup::active_config;
use crate::daemon::commands::indexing::{Ctx, ops};
use crate::daemon::projects::leases::{DEFAULT_LEASE_TTL_MS, LeaseRequest};
use crate::daemon::{Cmd, Reply};
use crate::generation::registry::{get_project, get_project_raw};
use crate::index::sync::distinct_paths_for_prefix;
use crate::write::table::{WriteTable, path_starts_with};
use anyhow::{Result, anyhow};
use serde_json::{Value, json};

fn failed(e: impl std::fmt::Display) -> Value {
    json!({"ok": false, "error": e.to_string()})
}

/// The lease a `watch` asks for: `holder` only when a non-empty string
/// (`lease.holder || "cli"`), `pid` and `ttlMs` only when numbers, `pinned`
/// only when exactly `true`.
pub fn lease_request(cmd: &Cmd) -> LeaseRequest {
    let holder = cmd.get("holder").and_then(Value::as_str).filter(|h| !h.is_empty()).unwrap_or("cli");
    LeaseRequest {
        holder: holder.to_string(),
        pid: cmd.get("pid").and_then(Value::as_f64),
        ttl_ms: cmd.get("ttlMs").and_then(Value::as_f64).unwrap_or(DEFAULT_LEASE_TTL_MS),
        pinned: cmd.get("pinned") == Some(&Value::Bool(true)),
    }
}

/// `requestWatch`: the lease at once; a root not watched yet is watched
/// under its project lock and a shared `watch` operation. A paused daemon
/// only takes the lease.
pub async fn watch(ctx: &Ctx, root: String, cmd: &Cmd) -> Reply {
    let lease = lease_request(cmd);
    let pinned = lease.pinned;
    let locked = if ops::paused_reason().is_some() || ctx.projects.is_watched(&root) {
        None
    } else {
        let lock = ops::project_lock(&root).await;
        match ops::admit("watch").await {
            Ok(op) => Some((lock, op)),
            Err(refusal) => return Reply::Line(refusal.response()),
        }
    };
    let projects = ctx.projects.clone();
    let outcome = tokio::task::spawn_blocking(move || projects.request_watch(&root, &lease)).await;
    drop(locked);
    match outcome.map_err(|e| anyhow!("{e}")).and_then(|r| r) {
        Ok(()) => {
            let mut answer = json!({"ok": true, "pid": std::process::id()});
            if pinned {
                answer["pinned"] = json!(true);
            }
            Reply::Line(answer)
        }
        Err(e) => Reply::Line(failed(format!("{e:#}"))),
    }
}

/// `releaseWatch`: the holder's lease (every lease when `holder` is not a
/// string) goes; a watched root that nothing wants any more is unwatched
/// under its project lock and a shared `unwatch` operation.
pub async fn unwatch(ctx: &Ctx, root: String, cmd: &Cmd) -> Reply {
    let holder = cmd.get("holder").and_then(Value::as_str).map(str::to_string);
    let locked = if ctx.projects.is_watched(&root) {
        let lock = ops::project_lock(&root).await;
        match ops::admit("unwatch").await {
            Ok(op) => Some((lock, op)),
            Err(refusal) => return Reply::Line(refusal.response()),
        }
    } else {
        None
    };
    let projects = ctx.projects.clone();
    let outcome = tokio::task::spawn_blocking(move || projects.release_watch(&root, holder.as_deref())).await;
    drop(locked);
    match outcome.map_err(|e| anyhow!("{e}")).and_then(|r| r) {
        Ok(()) => Reply::Line(json!({"ok": true})),
        Err(e) => Reply::Line(failed(format!("{e:#}"))),
    }
}

/// `project-stats`: the registry check, then `projectStats` in a shared
/// `project-stats` operation.
pub async fn project_stats(ctx: &Ctx, root: &str) -> Reply {
    if crate::walk::private::blocked(root) {
        return Reply::Line(failed(crate::walk::private::READ_REFUSAL));
    }
    match get_project(&ctx.home, root) {
        Ok(Some(_)) => {}
        Ok(None) => return Reply::Line(failed("project not registered")),
        Err(e) => return Reply::Line(failed(format!("{e:#}"))),
    }
    let _op = match ops::admit("project-stats").await {
        Ok(op) => op,
        Err(refusal) => return Reply::Line(refusal.response()),
    };
    Reply::Line(stats(ctx, root).await.unwrap_or_else(|e| failed(format!("{e:#}"))))
}

async fn stats(ctx: &Ctx, root: &str) -> Result<Value> {
    if ctx.slot.get().is_none() {
        anyhow::bail!("daemon resources not ready");
    }
    let (Some(project), Some(raw)) = (get_project(&ctx.home, root)?, get_project_raw(&ctx.home, root)?) else {
        anyhow::bail!("project not registered");
    };
    let Some(config) = active_config() else { anyhow::bail!("daemon resources not ready") };
    let identity = crate::generation::project_embedding_status(Some(&project), config)?;
    let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
    let db = WriteTable::connect(ctx.projects.store_dir()).await?;
    let table = db.ensure_table().await?;
    let chunks = table.count_rows(Some(path_starts_with(&prefix))).await?;
    let files = distinct_paths_for_prefix(&db, &prefix).await?.len();
    let mut answer = serde_json::Map::new();
    answer.insert("ok".into(), json!(true));
    answer.insert("files".into(), json!(files));
    answer.insert("chunks".into(), json!(chunks));
    for (key, from) in [("vectorDim", "vectorDim"), ("modelTier", "modelTier"), ("embedMode", "embedMode"), ("indexedAt", "lastIndexed")]
    {
        if let Some(v) = raw.get(from) {
            let v = match v.as_f64() {
                Some(n) if v.is_number() => crate::generation::js_number(n),
                _ => v.clone(),
            };
            answer.insert(key.into(), v);
        }
    }
    answer.insert("watching".into(), json!(ctx.projects.is_watched(root)));
    answer.insert("configuredEmbedding".into(), identity.configured.to_json());
    answer.insert("builtEmbedding".into(), identity.built.as_ref().map_or(Value::Null, |g| g.to_json()));
    answer.insert("embeddingState".into(), json!(identity.state.as_str()));
    Ok(Value::Object(answer))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(v: Value) -> Cmd {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn a_lease_takes_only_the_fields_of_the_right_type() {
        let l = lease_request(&cmd(json!({"holder": "mcp", "pid": 42, "ttlMs": 1000, "pinned": true})));
        assert_eq!((l.holder.as_str(), l.pid, l.ttl_ms, l.pinned), ("mcp", Some(42.0), 1000.0, true));
        let l = lease_request(&cmd(json!({"holder": "", "pid": "42", "ttlMs": "9", "pinned": "true"})));
        assert_eq!((l.holder.as_str(), l.pid, l.ttl_ms, l.pinned), ("cli", None, DEFAULT_LEASE_TTL_MS, false));
        let l = lease_request(&cmd(json!({"holder": 7, "pinned": 1})));
        assert_eq!((l.holder.as_str(), l.pinned), ("cli", false));
    }
}
