//! `documents.status` and `documents.search` (`Daemon.documentSearch` in
//! `daemon.ts`, the shared-operation path): [`contract`] is
//! `document-contract.ts`, [`handler`] is `handleDocumentSearch`, and
//! [`ServerDeps`] supplies the daemon's side.
//!
//! Both run as the coordinator's shared `documents` operation; refused
//! busy (while `repair` is pending or running), they answer `state: busy`.
//! Paused, both answer `host_pressure` before any other check but the
//! contract version, as Node's `state()` does; documents never take the
//! paused read gate.
//!
//! The query embeds only on a backend already up, as Node's
//! `encodeQueryExisting` does: on the CPU, or with an `embedMode` other than
//! `cpu` only while the pool's MLX client last found the sidecar up for the
//! model (`isMlxExistingReady`); in `gpu` mode the dense vector is then 1
//! `/embed` with no health poll, retry or ONNX fallback
//! (`mlx::Client::embed_existing`).
//!
//! Differs from Node: gmaxd has no worker pool, so an active query state is
//! never `busy`, and `cancelled` never appears (a closed connection does
//! not stop a request);
//! the configuration check compares the configured generation with the one
//! gmaxd embeds, not the embed mode or MLX model the daemon started with.

pub mod contract;
pub mod handler;
#[cfg(test)]
mod tests;

use crate::daemon::commands::indexing::ops;
use crate::daemon::{Cmd, Reply};
use crate::generation::registry::{get_project, get_project_raw};
use crate::generation::{CHUNKER_VERSION, GEMMA2, State, compare_generation};
use crate::meta::MetaEntry;
use contract::Fail;
use futures::future::BoxFuture;
use handler::Row;
use lancedb::DistanceType;
use lancedb::query::{ExecutableQuery, QueryBase, QueryExecutionOptions, Select};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        if name != "documents.status" && name != "documents.search" {
            return None;
        }
        // `operations.runShared("documents")`: not the paused gate, and a
        // busy coordinator answers `state: busy`.
        let _op = match ops::shared("documents").await {
            Ok(op) => op,
            Err(refusal) => {
                let state = if refusal.code == Some("DAEMON_BUSY") { "busy" } else { "index_unavailable" };
                return Some(Reply::Line(serde_json::json!({"ok": false, "state": state})));
            }
        };
        Some(Reply::Line(handler::handle(&ServerDeps { server }, cmd).await))
    })
}

pub struct ServerDeps<'a> {
    server: &'a crate::Server,
}

fn fail_of(e: impl std::fmt::Display) -> Fail {
    format!("{e:#}")
}

impl handler::Deps for ServerDeps<'_> {
    fn home(&self) -> String {
        self.server.home.to_string_lossy().into_owned()
    }

    fn stores_file(&self) -> PathBuf {
        PathBuf::from(crate::sys::host::home_dir()).join(".gmax").join("stores.json")
    }

    fn secondary_store(&self) -> bool {
        std::env::var("GMAX_SECONDARY_STORE").as_deref() == Ok("1")
    }

    /// `host_pressure` while paused or under `daemonStartDeniedReason()`
    /// (the safety stop or a startup quarantine, the inputs of
    /// `storeMutationDeniedReason`), `store_unavailable` without the store or
    /// MetaCache, and `embedding_mismatch` when the configured generation is
    /// not the one gmaxd embeds.
    fn state(&self) -> String {
        if ops::paused_reason().is_some() || crate::meta::store_mutation_denied_reason().is_some() {
            "host_pressure"
        } else if self.server.store.get().is_none() || self.server.projects.meta().is_err() {
            "store_unavailable"
        } else if crate::generation::configured_mark(&self.server.home).is_err() {
            "embedding_mismatch"
        } else {
            "ready"
        }
        .into()
    }

    /// `resourceGenerationId()`: the store and MetaCache open before the
    /// socket listens and are never replaced, so generation 1; a pause drops
    /// the resources (`this.resources = null`), so none.
    fn generation(&self) -> Option<f64> {
        ops::paused_reason().is_none().then_some(1.0)
    }

    fn embedding_state(&self, wire_root: &str) -> Result<String, Fail> {
        let Some(project) = get_project(&self.server.home, wire_root).map_err(fail_of)? else {
            return Ok("no_index".into());
        };
        if project.status.as_deref() != Some("indexed") {
            return Ok("no_index".into());
        }
        Ok(match compare_generation(&project, &self.server.generation, CHUNKER_VERSION as f64, &GEMMA2) {
            Ok((_, State::Stale)) | Err(_) => "embedding_mismatch",
            Ok(_) => "ready",
        }
        .into())
    }

    fn meta(&self, file: &str) -> Result<Option<MetaEntry>, Fail> {
        self.server.projects.meta().map_err(|_| contract::fail("store_unavailable"))?.get(file).map_err(fail_of)
    }

    /// `workerPool?.existingQueryState() ?? "embedding_unavailable"`: a
    /// pause destroys the worker pool, and a worker is query-ready in a
    /// mode other than `cpu` only while MLX is known up for its model.
    fn query_state(&self) -> String {
        let ready = ops::paused_reason().is_none()
            && (cpu_onnx()
                || crate::index::pool::mlx().is_some_and(|(client, backend)| client.existing_ready(&backend.model)));
        if ready { "ready" } else { "embedding_unavailable" }.into()
    }

    /// `encodeQuery(query, existingOnly)`: first the existing-only
    /// admission, `checkExisting` between 2 containment checks, refused as
    /// `host_pressure` (Node runs it in the pool's dispatch and again in the
    /// worker; gmaxd has no pool, so once); then in `gpu` mode the sidecar
    /// alone, else the ONNX model.
    fn encode(&self, query: &str) -> Result<Vec<f32>, Fail> {
        let denied = crate::daemon::pressure::start_denied_reason;
        if denied().is_some() || crate::cli::admin::budget::Budget::daemon().check_existing().is_err() || denied().is_some() {
            return Err(contract::fail("host_pressure"));
        }
        if crate::index::pool::embed_mode() == "cpu" {
            // A custom generation never falls back to ONNX, `cpu` mode included.
            if !cpu_onnx() {
                return Err(contract::fail("embedding_unavailable"));
            }
            return self.server.encoder.embedder().dense(query).map_err(fail_of);
        }
        let Some((client, backend)) = crate::index::pool::mlx().filter(|(c, b)| c.existing_ready(&b.model)) else {
            return Err(contract::fail("embedding_unavailable"));
        };
        if backend.mode != "gpu" {
            return self.server.encoder.embedder().dense(query).map_err(fail_of);
        }
        client
            .embed_existing(&[query], backend)
            .and_then(|v| v.into_iter().next())
            .ok_or_else(|| contract::fail("embedding_unavailable"))
    }

    /// `table.vectorSearch(dense).distanceType("cosine").where(filter)`, the
    /// 4 columns, `limit`, and the time left as the query's timeout. As in
    /// Node, no index bypass or probe settings are given.
    async fn vector_search(&self, dense: Vec<f32>, filter: String, limit: usize, timeout: Duration) -> Result<Vec<Row>, Fail> {
        let store = self.server.store.get().ok_or_else(|| contract::fail("store_unavailable"))?;
        let cols: Vec<(String, String)> =
            ["path", "start_line", "end_line", "_distance"].iter().map(|c| (c.to_string(), c.to_string())).collect();
        let q = store
            .table
            .query()
            .nearest_to(dense)
            .map_err(fail_of)?
            .distance_type(DistanceType::Cosine)
            .only_if(filter)
            .select(Select::dynamic(&cols))
            .limit(limit);
        let mut options = QueryExecutionOptions::default();
        options.timeout = Some(timeout);
        let started = std::time::Instant::now();
        let batches = async {
            use futures::TryStreamExt;
            q.execute_with_options(options).await?.try_collect::<Vec<_>>().await
        }
        .await
        .map_err(|e| if started.elapsed() >= timeout { contract::fail("timeout") } else { fail_of(e) })?;
        Ok(crate::verbs::json_rows(&batches))
    }

    /// `Daemon.indexState(root)`.
    fn index_state(&self, root: &str) -> Value {
        let status = get_project(&self.server.home, root).ok().flatten().and_then(|p| p.status);
        self.server.projects.index_state(root, status.as_deref())
    }

    fn last_indexed(&self, root: &str) -> Result<Option<Value>, Fail> {
        Ok(get_project_raw(&self.server.home, root).map_err(fail_of)?.and_then(|e| e.get("lastIndexed").cloned()))
    }
}

/// `cpu` mode with a generation the ONNX model may embed for: a stock tier,
/// never a custom MLX model or gemma2 (`Backend::onnx_fallback`).
fn cpu_onnx() -> bool {
    crate::index::pool::embed_mode() == "cpu" && crate::index::pool::mlx().is_none_or(|(_, backend)| backend.onnx_fallback())
}
