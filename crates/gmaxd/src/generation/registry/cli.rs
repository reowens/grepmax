//! `gmaxd registry --home <dir> --op <json>`: 1 registry operation, answered
//! as 1 JSON line, for the check in `check/projects/` that runs the same
//! operations through Node's `project-registry.ts`.
//!
//! - `{"op":"register","entry":{...}}`
//! - `{"op":"stamp","root","name"?,"embedMode","chunkCount","chunkerVersion","indexedAt"?,
//!   "expectedFingerprint"?,"expectedRebuildId"?}`, stamped with the small tier's generation
//! - `{"op":"remove","root"}`
//! - `{"op":"list"}`
//!
//! The answer is `{"ok":true,"entries"|"entry":...}` or `{"ok":false,"error","code"?}`.

use super::{FullSyncStamp, RegistryConflict, load_raw, register_project, remove_project, stamp_project_full_sync};
use crate::generation::embedder_generation;
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::path::Path;

fn expectation(op: &Value, key: &str) -> Option<Option<String>> {
    op.get(key).map(|v| v.as_str().map(str::to_string))
}

fn apply(home: &Path, op: &Value) -> Result<Value> {
    let str_of = |k: &str| op.get(k).and_then(Value::as_str).map(str::to_string);
    match op.get("op").and_then(Value::as_str) {
        Some("register") => {
            let entry = op.get("entry").and_then(Value::as_object).ok_or_else(|| anyhow!("entry must be an object"))?;
            register_project(home, entry)?;
            Ok(json!({"ok": true}))
        }
        Some("stamp") => {
            let stamp = FullSyncStamp {
                root: str_of("root").ok_or_else(|| anyhow!("root is required"))?,
                name: str_of("name"),
                generation: embedder_generation(),
                embed_mode: str_of("embedMode").unwrap_or_else(|| "cpu".into()),
                chunk_count: op.get("chunkCount").and_then(Value::as_f64).unwrap_or(0.0),
                chunker_version: op.get("chunkerVersion").and_then(Value::as_f64).unwrap_or(0.0),
                indexed_at: str_of("indexedAt"),
                expected_fingerprint: expectation(op, "expectedFingerprint"),
                expected_rebuild_id: expectation(op, "expectedRebuildId"),
            };
            Ok(json!({"ok": true, "entry": stamp_project_full_sync(home, &stamp)?}))
        }
        Some("remove") => {
            remove_project(home, &str_of("root").ok_or_else(|| anyhow!("root is required"))?)?;
            Ok(json!({"ok": true}))
        }
        Some("list") => Ok(json!({"ok": true, "entries": load_raw(home)?})),
        other => Err(anyhow!("unknown op {other:?}")),
    }
}

pub fn run(args: &[(String, String)]) -> Result<()> {
    let get = |k: &str| args.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()).ok_or_else(|| anyhow!("--{k} is required"));
    let home = get("home")?;
    let op: Value = serde_json::from_str(&get("op")?)?;
    let answer = match apply(Path::new(&home), &op) {
        Ok(v) => v,
        Err(e) => match e.downcast_ref::<RegistryConflict>() {
            Some(c) => json!({"ok": false, "error": c.0, "code": RegistryConflict::CODE}),
            None => json!({"ok": false, "error": e.to_string()}),
        },
    };
    println!("{answer}");
    Ok(())
}
