//! `src/commands/setup.ts`: the setup wizard, with clack's prompts from
//! `setup_clack.rs`.
//!
//! Missing directories, models, the skiplist and grammars are downloaded
//! as Node's `ensureSetup` and `ensureGrammars` do (`download.rs`). Node's
//! grammar spinner reads stdin while a download awaits the network, so keys
//! already sent are lost then; they are drained here too. `FORCE_COLOR` is
//! not followed: clack's colors are not drawn. On a terminal the prompts
//! read keys in raw mode (`setup_clack::RawMode`).

use super::globalcfg::{config_path, default_embed_mode, read_global_config, read_index_config, write_global_config, write_setup_config};
use super::download;
use super::jsobj::Obj;
use super::setup_clack::{Keys, Outcome, Prompt, RawMode, Stdin, Ui};
use crate::cli::commands::uncaught;
use crate::cli::footer::truthy;
use crate::cli::home::{global_root, shared_root};
use crate::cli::out::{node_fs_error, stdout};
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

/// Clack's spinner `block()`, from the first turn of Node's event loop:
/// stdin's keys already sent are read and lost, and only the first gets an
/// answer (the listener is armed again only once that write completes).
/// Ctrl-C cancels the spinner and exits 0; a lone Escape waits 500 ms for
/// more of a sequence, longer than a download from a near server takes.
fn drain_keys(ui: &mut Ui) {
    let mut buf = [0u8; 65536];
    let mut first = None;
    loop {
        let mut fd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd, no timeout.
        if unsafe { libc::poll(&mut fd, 1, 0) } <= 0 {
            break;
        }
        // SAFETY: buf is valid for its length.
        let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        first.get_or_insert(buf[0]);
    }
    match first {
        None | Some(0x1b) => {}
        Some(0x03) => {
            stdout("\x1b[?25h");
            ui.spinner_stop("Canceled", false);
            ui.flush();
            std::process::exit(0);
        }
        Some(b'\r') => stdout("\x1b[1A\x1b[0K"),
        Some(_) => stdout("\x1b[1D\x1b[0K"),
    }
}

fn field<'a>(v: &'a Option<Value>, k: &str) -> Option<&'a Value> {
    v.as_ref().and_then(Value::as_object).and_then(|o| o.get(k)).filter(|v| !v.is_null())
}

fn tier(id: &str) -> &'static ModelTier {
    MODEL_TIERS.iter().find(|t| t.id == id).expect("setup offers only known tiers")
}

pub fn run(_inv: &Invocation) -> i32 {
    let mut ui = Ui::from_env();
    ui.intro("gmax setup");
    ui.flush();
    if let Err(message) = download::ensure_setup() {
        ui.cancel("Setup failed");
        ui.flush();
        return uncaught(message);
    }
    ui.spinner_start("Checking Tree-sitter grammars...");
    ui.flush();
    let fetched = match download::ensure_grammars_with(&mut || drain_keys(&mut ui)) {
        Ok(fetched) => fetched,
        Err(message) => return uncaught(message),
    };
    ui.spinner_stop("Grammars ready", fetched);
    for id in [tier(crate::generation::DEFAULT_MODEL_TIER).onnx_model, crate::embed::COLBERT_MODEL] {
        let mark = if model_dir(id).exists() { "\u{2713}" } else { "\u{2717}" };
        ui.info(&format!("{mark} {id}"));
    }
    let skiplist = model_dir(crate::embed::COLBERT_MODEL).join("skiplist.json");
    if !skiplist.exists() {
        match download::fetch_skiplist() {
            Ok(Some(body)) => match std::fs::write(&skiplist, body) {
                Ok(()) => ui.success("Skiplist downloaded"),
                Err(_) => ui.warn("Skiplist download failed"),
            },
            Ok(None) => {}
            Err(()) => ui.warn("Skiplist download failed"),
        }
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
    let Some(answer) = ({
        let _raw = RawMode::enable();
        keys.ask(&mut select, &mut ui, &mut Stdin)
    }) else {
        return 0;
    };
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
    let Some(answer) = ({
        let _raw = RawMode::enable();
        keys.ask(&mut confirm, &mut ui, &mut Stdin)
    }) else {
        return 0;
    };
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
