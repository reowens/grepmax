//! `src/lib/index/index-config.ts`: which models built an index, the user's
//! setup preferences, and the model-mismatch check. JSON objects keep unknown
//! keys and their order, as `JSON.parse` and spreading do in Node. The global
//! config lives at `<GMAX_HOME or ~/.gmax>/config.json`; callers pass that
//! folder, since this crate never reads the live `~/.gmax` on its own.

use serde_json::{Map, Value, json};
use std::path::Path;

pub struct ModelTier {
    pub id: &'static str,
    pub onnx_model: &'static str,
    pub vector_dim: u64,
}

pub const MODEL_TIERS: &[ModelTier] = &[
    ModelTier { id: "small", onnx_model: "onnx-community/granite-embedding-small-english-r2-ONNX", vector_dim: 384 },
    ModelTier { id: "gemma2", onnx_model: "disabled:embeddinggemma-2-mlx-only", vector_dim: 768 },
    ModelTier { id: "standard", onnx_model: "onnx-community/granite-embedding-english-r2-ONNX", vector_dim: 768 },
];
pub const DEFAULT_MODEL_TIER: &str = "small";
pub const COLBERT_MODEL: &str = "ryandono/mxbai-edge-colbert-v0-17m-onnx-int8";

fn tier(name: &str) -> &'static ModelTier {
    MODEL_TIERS
        .iter()
        .find(|t| t.id == name)
        .unwrap_or_else(|| MODEL_TIERS.iter().find(|t| t.id == DEFAULT_MODEL_TIER).unwrap())
}

fn default_embed_mode() -> &'static str {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) { "gpu" } else { "cpu" }
}

/// `readGlobalConfig(home)`: the parsed object with `embedMode` defaulted, or
/// the default tier when the file is missing or unreadable.
pub fn read_global_config(global_root: &Path) -> Map<String, Value> {
    let parsed = std::fs::read_to_string(global_root.join("config.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    match parsed {
        Some(Value::Object(mut obj)) => {
            if !obj.get("embedMode").is_some_and(truthy) {
                obj.insert("embedMode".into(), json!(default_embed_mode()));
            }
            obj
        }
        _ => {
            let t = tier(DEFAULT_MODEL_TIER);
            let mut obj = Map::new();
            obj.insert("modelTier".into(), json!(DEFAULT_MODEL_TIER));
            obj.insert("vectorDim".into(), json!(t.vector_dim));
            obj.insert("embedMode".into(), json!(default_embed_mode()));
            obj
        }
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn pretty(v: &Value) -> String {
    format!("{}\n", serde_json::to_string_pretty(v).unwrap_or_default())
}

/// `writeGlobalConfig(config)`: merged over what is stored; `queryLog` and
/// `llmEnabled` keep their stored values when the caller leaves them out.
pub fn write_global_config(global_root: &Path, config: &Map<String, Value>) -> std::io::Result<()> {
    let existing = read_global_config(global_root);
    let mut merged = existing.clone();
    for (k, v) in config {
        merged.insert(k.clone(), v.clone());
    }
    for key in ["queryLog", "llmEnabled"] {
        if !config.contains_key(key) {
            match existing.get(key) {
                Some(v) => merged.insert(key.into(), v.clone()),
                None => merged.remove(key),
            };
        }
    }
    std::fs::create_dir_all(global_root)?;
    std::fs::write(global_root.join("config.json"), pretty(&Value::Object(merged)))
}

pub struct ModelIds {
    pub embed: &'static str,
    pub colbert: &'static str,
    pub vector_dim: u64,
}

/// `getModelIdsForTier`.
pub fn model_ids_for_tier(tier_name: &str) -> ModelIds {
    let t = tier(tier_name);
    ModelIds { embed: t.onnx_model, colbert: COLBERT_MODEL, vector_dim: t.vector_dim }
}

/// `readIndexConfig`: the parsed JSON value, or None when missing or invalid.
pub fn read_index_config(config_path: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(config_path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn field<'a>(v: &'a Option<Value>, key: &str) -> Option<&'a Value> {
    v.as_ref().and_then(|v| v.get(key)).filter(|v| !v.is_null())
}

/// `writeIndexConfig(configPath, extra)`, with `indexed_at` the ISO time.
pub fn write_index_config(
    config_path: &Path,
    global_root: &Path,
    extra: &Map<String, Value>,
    indexed_at: &str,
) -> std::io::Result<()> {
    let existing = read_index_config(config_path);
    let global = read_global_config(global_root);
    let tier_name =
        field(&existing, "modelTier").or_else(|| global.get("modelTier")).and_then(|v| v.as_str()).unwrap_or("");
    let ids = model_ids_for_tier(tier_name);
    let mut config = Map::new();
    let mut put = |k: &str, v: Option<Value>| {
        if let Some(v) = v {
            config.insert(k.into(), v);
        }
    };
    put("embedMode", field(&existing, "embedMode").or_else(|| global.get("embedMode")).cloned());
    put("mlxModel", field(&existing, "mlxModel").or_else(|| global.get("mlxModel")).cloned());
    let tier_value = field(&existing, "modelTier").or_else(|| global.get("modelTier")).cloned();
    put("modelTier", tier_value);
    put("queryLog", field(&existing, "queryLog").or_else(|| global.get("queryLog")).cloned());
    put("llmEnabled", field(&existing, "llmEnabled").or_else(|| global.get("llmEnabled")).cloned());
    put("embedModel", Some(json!(ids.embed)));
    put("colbertModel", Some(json!(ids.colbert)));
    put("vectorDim", Some(json!(ids.vector_dim)));
    put("indexedAt", Some(json!(indexed_at)));
    for (k, v) in extra {
        config.insert(k.clone(), v.clone());
    }
    std::fs::write(config_path, pretty(&Value::Object(config)))
}

/// `writeSetupConfig`: only the user's preferences. `mlx_model` is
/// `Some(None)` to remove the stored model, `None` to leave it.
pub fn write_setup_config(
    config_path: &Path,
    embed_mode: &str,
    mlx_model: Option<Option<&str>>,
    model_tier: Option<&str>,
) -> std::io::Result<()> {
    let mut config = match read_index_config(config_path) {
        Some(Value::Object(o)) => o,
        _ => Map::new(),
    };
    config.insert("embedMode".into(), json!(embed_mode));
    match mlx_model {
        Some(None) => {
            config.remove("mlxModel");
        }
        Some(Some(m)) => {
            config.insert("mlxModel".into(), json!(m));
        }
        None => {}
    }
    if let Some(t) = model_tier {
        config.insert("modelTier".into(), json!(t));
    }
    std::fs::write(config_path, pretty(&Value::Object(config)))
}

/// `checkModelMismatch`: the stored index was built by other models than the
/// global tier names.
pub fn check_model_mismatch(config_path: &Path, global_root: &Path) -> bool {
    let Some(stored) = read_index_config(config_path) else { return false };
    let global = read_global_config(global_root);
    let ids = model_ids_for_tier(global.get("modelTier").and_then(|v| v.as_str()).unwrap_or(""));
    let s = |k: &str| stored.get(k).filter(|v| truthy(v));
    if s("embedModel").is_some_and(|v| v.as_str() != Some(ids.embed)) {
        return true;
    }
    if s("colbertModel").is_some_and(|v| v.as_str() != Some(ids.colbert)) {
        return true;
    }
    if let Some(dim) = stored.get("vectorDim")
        && !dim.is_null()
        && dim.as_f64() != Some(ids.vector_dim as f64)
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mismatch_follows_the_global_tier() {
        let dir = std::env::temp_dir().join(format!("gmaxd-index-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("index-config.json");
        assert!(!check_model_mismatch(&cfg, &dir), "no stored config is the first index");
        write_index_config(&cfg, &dir, &Map::new(), "2026-12-09T00:00:00.000Z").unwrap();
        assert!(!check_model_mismatch(&cfg, &dir));
        let mut g = Map::new();
        g.insert("modelTier".into(), json!("standard"));
        write_global_config(&dir, &g).unwrap();
        assert!(check_model_mismatch(&cfg, &dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
