//! `index-config.ts` as the CLI uses it: `readGlobalConfig`,
//! `writeGlobalConfig`, `readIndexConfig` and `writeSetupConfig`, on
//! `PATHS.globalRoot/config.json`, with JavaScript's spread and `undefined`.

use super::jsobj::{Obj, js_parse, js_pretty};
use crate::cli::footer::truthy;
use crate::cli::home::global_root;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub fn config_path() -> PathBuf {
    global_root().join("config.json")
}

/// The platform's default `embedMode`.
pub fn default_embed_mode() -> &'static str {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) { "gpu" } else { "cpu" }
}

/// `readGlobalConfig()`: the parsed file with `embedMode` filled in when it
/// is falsy; the small tier's defaults when reading, parsing or that
/// assignment throws (no file, bad JSON, `null` or a primitive).
pub fn read_global_config() -> Obj {
    read_global_config_at(&config_path())
}

pub fn read_global_config_at(file: &Path) -> Obj {
    let parsed = std::fs::read(file).ok().and_then(|b| js_parse(&String::from_utf8_lossy(&b)));
    match parsed {
        Some(v @ (Value::Object(_) | Value::Array(_))) => {
            let mut o = Obj::spread_of(&v);
            if !truthy(o.get("embedMode")) {
                o.set("embedMode", Some(json!(default_embed_mode())));
            }
            o
        }
        _ => {
            let mut o = Obj::new();
            o.set("modelTier", Some(json!("small")));
            o.set("vectorDim", Some(json!(384)));
            o.set("embedMode", Some(json!(default_embed_mode())));
            o
        }
    }
}

fn write_json(file: &Path, o: &Obj) -> std::io::Result<()> {
    std::fs::write(file, format!("{}\n", js_pretty(&Value::Object(o.to_map()))))
}

/// `writeGlobalConfig(config)`: merged over what is stored; `queryLog` and
/// `llmEnabled` keep their stored values when `config` leaves them undefined.
pub fn write_global_config(config: &Obj) -> std::io::Result<()> {
    let existing = read_global_config();
    let mut merged = existing.spread(config);
    for key in ["queryLog", "llmEnabled"] {
        if config.get(key).is_none() {
            merged.set(key, existing.get(key).cloned());
        }
    }
    std::fs::create_dir_all(global_root())?;
    write_json(&config_path(), &merged)
}

/// `readIndexConfig(path)`: the parsed value, `None` when it throws.
pub fn read_index_config(file: &Path) -> Option<Value> {
    let text = std::fs::read(file).ok()?;
    js_parse(&String::from_utf8_lossy(&text))
}

/// `writeSetupConfig(path, { embedMode, mlxModel, modelTier })`, called with
/// `mlxModel` always present (undefined deletes it).
pub fn write_setup_config(file: &Path, embed_mode: Value, mlx_model: Option<Value>, model_tier: Option<Value>) -> std::io::Result<()> {
    let existing = read_index_config(file).unwrap_or(Value::Null);
    let mut config = Obj::spread_of(&existing);
    config.set("embedMode", Some(embed_mode));
    match mlx_model {
        None => config.delete("mlxModel"),
        Some(m) => config.set("mlxModel", Some(m)),
    }
    if let Some(t) = model_tier {
        config.set("modelTier", Some(t));
    }
    write_json(file, &config)
}
