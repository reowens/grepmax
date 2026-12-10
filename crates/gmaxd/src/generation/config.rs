//! `readGlobalConfig(home)` in `src/lib/index/index-config.ts`, for the
//! fields the generation reads (`modelTier`, `vectorDim`, `mlxModel`).
//!
//! Node parses `<home>/config.json` and sets `embedMode` on the result when
//! it is falsy; anything that throws on the way (no file, bad JSON, `null`,
//! or a string, number or boolean, whose property assignment throws in
//! strict mode) gives the default config. An array passes through, so its
//! missing `modelTier` fails later as an unknown tier; here it reads as an
//! empty object, which fails the same way.

use super::{DEFAULT_MODEL_TIER, model_tier};
use serde_json::{Map, Value, json};
use std::path::Path;

pub fn read_global_config(home: &Path) -> Map<String, Value> {
    let parsed = std::fs::read(home.join("config.json"))
        .ok()
        .and_then(|bytes| serde_json::from_str::<Value>(&String::from_utf8_lossy(&bytes)).ok());
    match parsed {
        Some(Value::Object(obj)) => obj,
        Some(Value::Array(_)) => Map::new(),
        _ => default_config(),
    }
}

/// The config Node returns when the file is missing or unreadable. `embedMode`
/// is left out: the generation does not read it.
pub fn default_config() -> Map<String, Value> {
    let tier = model_tier(DEFAULT_MODEL_TIER).expect("the default tier exists");
    let mut obj = Map::new();
    obj.insert("modelTier".into(), json!(DEFAULT_MODEL_TIER));
    obj.insert("vectorDim".into(), json!(tier.vector_dim));
    obj
}
