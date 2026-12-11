//! `src/commands/setup.ts`: the setup wizard, with clack's prompts from
//! `setup_clack.rs`.
//!
//! Hand-offs to Node, decided before anything prints:
//! - a model, the ColBERT `skiplist.json` or a grammar at its pinned hash is
//!   missing, or a gmax directory is (`ensureSetup` and `ensureGrammars`
//!   would create or download it);
//! - stdin or stdout is a TTY (raw-mode keys and the terminal's own size);
//! - `FORCE_COLOR` is set (clack's colors).

use super::globalcfg::{config_path, default_embed_mode, read_global_config, read_index_config, write_global_config, write_setup_config};
use super::index_local::setup_ready;
use super::jsobj::Obj;
use super::setup_clack::{Keys, Outcome, Prompt, Stdin, Ui};
use crate::cli::commands::uncaught;
use crate::cli::footer::truthy;
use crate::cli::home::{global_root, shared_root};
use crate::cli::out::{is_tty, node_fs_error};
use crate::cli::parse::Invocation;
use crate::cli::store_access::js_string;
use crate::generation::{MODEL_TIERS, ModelTier};
use serde_json::{Value, json};
use std::path::PathBuf;

/// `MODEL_TIERS` labels for the tiers setup offers, in `Object.values` order.
const OFFERED: [(&str, &str); 2] = [
    ("small", "granite-small (384d, 47M params, fast)"),
    ("standard", "granite-r2 (768d, 149M params, better quality)"),
];

fn model_dir(id: &str) -> PathBuf {
    id.split('/').fold(shared_root().join("models"), |p, s| p.join(s))
}

/// Whether a step before the first prompt has no Rust equivalent.
fn needs_node() -> bool {
    is_tty(0)
        || is_tty(1)
        || std::env::var_os("FORCE_COLOR").is_some()
        || !setup_ready()
        || !model_dir(crate::embed::COLBERT_MODEL).join("skiplist.json").exists()
}

fn field<'a>(v: &'a Option<Value>, k: &str) -> Option<&'a Value> {
    v.as_ref().and_then(Value::as_object).and_then(|o| o.get(k)).filter(|v| !v.is_null())
}

fn tier(id: &str) -> &'static ModelTier {
    MODEL_TIERS.iter().find(|t| t.id == id).expect("setup offers only known tiers")
}

pub fn run(_inv: &Invocation) -> i32 {
    if needs_node() {
        return crate::cli::hand_off();
    }
    let mut ui = Ui::from_env();
    ui.intro("gmax setup");
    ui.spinner("Checking Tree-sitter grammars...", "Grammars ready");
    for id in [tier(crate::generation::DEFAULT_MODEL_TIER).onnx_model, crate::embed::COLBERT_MODEL] {
        let mark = if model_dir(id).exists() { "\u{2713}" } else { "\u{2717}" };
        ui.info(&format!("{mark} {id}"));
    }
    ui.flush();

    // `ensureProjectPaths(process.cwd())`.
    for dir in [global_root().join("lancedb"), global_root().join("cache")] {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return uncaught(node_fs_error(&e, "mkdir", &dir.to_string_lossy(), None));
        }
    }
    let existing = read_index_config(&config_path());
    let global = read_global_config();

    let stored = field(&existing, "modelTier").or(global.get("modelTier").filter(|v| !v.is_null()));
    let initial = match stored {
        Some(Value::String(t)) if t == "gemma2" => Some(0),
        Some(Value::String(t)) => OFFERED.iter().position(|(id, _)| id == t),
        Some(_) => None,
        None => Some(0),
    };
    let options = OFFERED
        .iter()
        .map(|(id, label)| (label.to_string(), if *id == "standard" { "32GB+ RAM recommended" } else { "recommended" }.to_string()))
        .collect();
    let mut keys = Keys::default();
    let mut select = Prompt::select("Model size", options, initial);
    let Some(answer) = keys.ask(&mut select, &mut ui, &mut Stdin) else { return 0 };
    if answer == Outcome::Cancel {
        ui.cancel("Setup cancelled");
        ui.flush();
        return 0;
    }
    let (tier_id, label) = OFFERED[select.value()];
    let selected = tier(tier_id);

    let embed_mode = field(&existing, "embedMode").cloned().unwrap_or_else(|| json!(default_embed_mode()));
    ui.info(if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "Apple Silicon detected \u{2014} using GPU acceleration (MLX)"
    } else {
        "Using CPU embeddings (ONNX)"
    });
    let gpu = embed_mode.as_str() == Some("gpu");
    let mlx_model = gpu.then(|| json!(selected.mlx_model));

    if let Err(e) = write_setup_config(&config_path(), embed_mode.clone(), mlx_model.clone(), Some(json!(tier_id))) {
        ui.flush();
        return uncaught(node_fs_error(&e, "open", &config_path().to_string_lossy(), None));
    }
    let mut config = Obj::new();
    config.set("modelTier", Some(json!(tier_id)));
    config.set("vectorDim", Some(json!(selected.vector_dim)));
    config.set("embedMode", Some(embed_mode.clone()));
    config.set("mlxModel", mlx_model);
    if let Err(e) = write_global_config(&config) {
        ui.flush();
        return uncaught(node_fs_error(&e, "open", &config_path().to_string_lossy(), None));
    }

    if truthy(field(&existing, "indexedAt")) {
        let stored_tier = existing.as_ref().and_then(Value::as_object).and_then(|o| o.get("modelTier"));
        if stored_tier != Some(&json!(tier_id)) {
            let from = field(&existing, "vectorDim").map_or_else(|| "384".to_string(), js_string);
            ui.warn(&format!(
                "Model tier changed ({from}d \u{2192} {}d). Existing indexes are preserved and search is blocked until you run 'gmax repair --rebuild'.",
                selected.vector_dim
            ));
        } else if field(&existing, "embedMode").is_none() {
            ui.warn("Embedding mode changed. Restart the gmax daemon to apply the new settings.");
        }
    }

    let mut confirm = Prompt::confirm("Install plugins for detected clients?", true);
    let Some(answer) = keys.ask(&mut confirm, &mut ui, &mut Stdin) else { return 0 };
    if answer == Outcome::Submit && confirm.value() == 1 {
        ui.flush();
        if let Err(code) = super::install_plugin::install_all() {
            return code;
        }
    }
    ui.outro(&format!("Ready \u{2014} {label}, {} mode", if gpu { "GPU" } else { "CPU" }));
    ui.flush();
    0
}
