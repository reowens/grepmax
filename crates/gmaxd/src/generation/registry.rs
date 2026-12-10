//! The project registry as `src/lib/utils/project-registry.ts` reads it:
//! `<home>/projects.json`, an array of entries each checked by
//! `isProjectEntry`. Read only; the registry is written by Node.

use super::{GEMMA2, Gemma2Contract, Identity, compute_fingerprint_with, js_trim, resolve_generation_with};
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};
use std::path::Path;

/// `ProjectEntry`, the fields the generation reads plus the required ones.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectEntry {
    pub root: String,
    pub name: String,
    pub vector_dim: f64,
    pub model_tier: String,
    pub status: Option<String>,
    pub chunker_version: Option<f64>,
    pub embed_model: Option<String>,
    pub mlx_model: Option<String>,
    pub colbert_model: Option<String>,
    pub onnx_profile: Option<String>,
    pub embedding_fingerprint: Option<String>,
}

fn finite_number(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// `optionalNonEmptyString`: absent, or a non-empty string equal to its trim.
/// A JSON `null` is not absent.
fn optional_non_empty(v: Option<&Value>) -> bool {
    match v {
        None => true,
        Some(Value::String(s)) => !s.is_empty() && js_trim(s) == s,
        Some(_) => false,
    }
}

fn opt_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_string)
}

fn is_fingerprint_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `isProjectEntry`, returning the typed entry when it holds.
pub fn project_entry(entry: &Value) -> Option<ProjectEntry> {
    project_entry_with(entry, &GEMMA2)
}

/// `isProjectEntry` against a given gemma2 contract.
pub fn project_entry_with(entry: &Value, gemma: &Gemma2Contract) -> Option<ProjectEntry> {
    let v = entry.as_object()?;
    let non_empty = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let is_str = |k: &str| v.get(k).is_some_and(Value::is_string);
    let root = non_empty("root")?;
    let name = non_empty("name")?;
    let vector_dim = finite_number(v.get("vectorDim")).filter(|n| *n > 0.0)?;
    if !(is_str("modelTier") && is_str("embedMode") && is_str("lastIndexed")) {
        return None;
    }
    let status = match v.get("status") {
        None => None,
        Some(Value::String(s)) if matches!(s.as_str(), "pending" | "indexed" | "error") => Some(s.clone()),
        Some(_) => return None,
    };
    if v.get("chunkCount").is_some() && !finite_number(v.get("chunkCount")).is_some_and(|n| n >= 0.0) {
        return None;
    }
    let chunker_version = match v.get("chunkerVersion") {
        None => None,
        Some(c) => Some(finite_number(Some(c)).filter(|n| n.fract() == 0.0 && *n >= 0.0)?),
    };
    for k in ["embedModel", "mlxModel", "colbertModel", "onnxProfile", "rebuildId"] {
        if !optional_non_empty(v.get(k)) {
            return None;
        }
    }
    let embedding_fingerprint = match v.get("embeddingFingerprint") {
        None => None,
        Some(Value::String(s)) if is_fingerprint_hex(s) => Some(s.clone()),
        Some(_) => return None,
    };
    let out = ProjectEntry {
        root,
        name,
        vector_dim,
        model_tier: opt_str(v.get("modelTier"))?,
        status,
        chunker_version,
        embed_model: opt_str(v.get("embedModel")),
        mlx_model: opt_str(v.get("mlxModel")),
        colbert_model: opt_str(v.get("colbertModel")),
        onnx_profile: opt_str(v.get("onnxProfile")),
        embedding_fingerprint,
    };
    if let Some(fp) = &out.embedding_fingerprint {
        let (Some(onnx), Some(mlx), Some(colbert)) = (&out.embed_model, &out.mlx_model, &out.colbert_model) else {
            return None;
        };
        let identity = Identity {
            tier: out.model_tier.clone(),
            vector_dim: out.vector_dim,
            onnx_model: onnx.clone(),
            mlx_model: mlx.clone(),
            colbert_model: colbert.clone(),
            onnx_profile: out.onnx_profile.clone(),
        };
        return (compute_fingerprint_with(&identity, gemma).ok()? == *fp).then_some(out);
    }
    // Unstamped records predate exact generation identities: the old tier
    // sanity checks.
    let mut input = Map::new();
    input.insert("modelTier".into(), json!(out.model_tier));
    input.insert("vectorDim".into(), super::js_number(out.vector_dim));
    if let Some(mlx) = &out.mlx_model {
        input.insert("mlxModel".into(), json!(mlx));
    }
    let generation = resolve_generation_with(&input, gemma).ok()?;
    let g = &generation.identity;
    let differs = |mine: &Option<String>, theirs: &str| mine.as_deref().is_some_and(|m| m != theirs);
    if differs(&out.embed_model, &g.onnx_model) || differs(&out.mlx_model, &g.mlx_model) || differs(&out.colbert_model, &g.colbert_model) {
        return None;
    }
    Some(out)
}

/// `loadRegistry(<home>/projects.json)`: no file is an empty registry; an
/// unreadable file, bad JSON, a non-array or an invalid entry is an error.
pub fn load_registry(home: &Path) -> Result<Vec<ProjectEntry>> {
    let path = home.join("projects.json");
    let shown = path.display();
    let raw = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => bail!("Failed to read project registry {shown}: {e}"),
    };
    let parsed: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => bail!("Invalid project registry JSON {shown}: {e}"),
    };
    let Value::Array(entries) = parsed else {
        bail!("Invalid project registry {shown}: expected an array");
    };
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| match project_entry(entry) {
            Some(e) => Ok(e),
            None => bail!("Invalid project registry entry at index {index} in {shown}"),
        })
        .collect()
}
