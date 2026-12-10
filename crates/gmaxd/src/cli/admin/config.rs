//! `src/commands/config.ts`: show the configuration, or update the embed
//! mode, model tier, query log, worker threads and house rules.

use super::globalcfg::{config_path, read_global_config, write_global_config, write_setup_config};
use super::jsobj::Obj;
use super::{js_str, opt};
use crate::cli::commands::legacy_notice;
use crate::cli::footer::truthy;
use crate::cli::home::{cwd, global_root};
use crate::cli::out::{error, js_number, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, pad_end};
use crate::daemon::commands::projects::host::{affinity_cpus, cpu_capacity, read_text, resolve_worker_threads};
use crate::generation::registry::{ProjectEntry, get_project_raw, project_entry};
use crate::generation::{ModelTier, State, model_tier, project_embedding_status};
use serde_json::{Value, json};

/// `MODEL_TIERS[name] ?? MODEL_TIERS.small`.
fn tier_or_small(name: Option<&Value>) -> &'static ModelTier {
    name.and_then(Value::as_str).and_then(model_tier).or_else(|| model_tier("small")).expect("the small tier exists")
}

/// `MODEL_TIER_PARAMS`: the `params` field `config.ts` prints.
fn tier_params(id: &str) -> &'static str {
    match id {
        "standard" => "149M",
        "gemma2" => "271M text",
        _ => "47M",
    }
}

pub use crate::daemon::commands::projects::host::core_count;

/// `parseWorkerThreads(value, cores)` for a typed string.
fn parse_worker_threads(raw: &str, cores: usize) -> Option<u64> {
    let t = raw.trim();
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: f64 = t.parse().ok()?;
    (n >= 1.0 && n <= cores as f64).then_some(n as u64)
}

/// `defaultWorkerThreads()`, on the unrounded effective CPU count.
fn default_worker_threads() -> f64 {
    let cores = cpu_capacity(affinity_cpus(), &read_text)["effectiveCpus"].as_f64().unwrap_or(1.0);
    let target = 4f64.min(2f64.max((cores * 0.5).floor()));
    1f64.max(target.min(cores))
}

/// `assertGemma2Profile` on Linux: a gemma2 tier always refuses here.
fn assert_gemma2_profile(model_tier: Option<&Value>) -> Result<(), &'static str> {
    let gemma = model_tier == Some(&json!("gemma2"));
    if std::env::var("GMAX_GEMMA_PROFILE").as_deref() == Ok("1") && !gemma {
        return Err("Gemma profile requires the configured gemma2 tier; run gmax config --model-tier gemma2 --embed-mode gpu");
    }
    if gemma {
        return Err(
            "Gemma requires Apple Silicon GPU, GMAX_GEMMA_PROFILE=1, a separate GMAX_HOME and a separate MLX_EMBED_PORT (for example 18100); keep the Small profile unchanged",
        );
    }
    Ok(())
}

fn tier_keys() -> String {
    crate::generation::MODEL_TIERS.iter().map(|t| t.id).collect::<Vec<_>>().join(" or ")
}

pub fn run(inv: &Invocation) -> i32 {
    match config(inv) {
        Ok(code) => code,
        Err(e) => crate::cli::commands::uncaught(e),
    }
}

fn config(inv: &Invocation) -> anyhow::Result<i32> {
    let embed = opt(inv, "embedMode");
    let tier_opt = opt(inv, "modelTier");
    let query_log = opt(inv, "queryLog");
    let threads_opt = opt(inv, "workerThreads");
    let house = opt(inv, "houseRules");

    let mut global = read_global_config();
    ensure_project_paths(&cwd());
    let root = find_project_root(&cwd());
    let raw = get_project_raw(&global_root(), &root)?;
    let project: Option<ProjectEntry> = raw.as_ref().and_then(|r| project_entry(&Value::Object(r.clone())));
    let last_indexed = raw.as_ref().and_then(|r| r.get("lastIndexed")).filter(|v| truthy(Some(v))).cloned();

    let has_updates = embed.is_some() || tier_opt.is_some() || query_log.is_some() || threads_opt.is_some() || house.is_some();
    if !has_updates {
        let tier = tier_or_small(global.get("modelTier"));
        log(&format!("gmax configuration ({}/config.json)\n", global_root().display()));
        log(&format!("  Model tier:  {} ({}d, {})", js_str(global.get("modelTier")), tier.vector_dim, tier_params(tier.id)));
        log(&format!("  Embed mode:  {}", js_str(global.get("embedMode"))));
        let gpu = global.get("embedMode") == Some(&json!("gpu"));
        log(&format!("  Embed model: {}", if gpu { tier.mlx_model } else { tier.onnx_model }));
        let identity = project_embedding_status(project.as_ref(), &global.to_map())?;
        let label = |fp: &str| fp.chars().take(12).collect::<String>();
        let c = &identity.configured;
        log(&format!("  Configured:  {} {}d [{}]", c.identity.tier, js_number(c.identity.vector_dim), label(&c.fingerprint)));
        if let Some(b) = &identity.built {
            let built_label = if identity.state == State::Legacy { "Built (inferred):" } else { "Built:" };
            log(&format!(
                "  {} {} {}d [{}] ({})",
                pad_end(built_label, 18),
                b.identity.tier,
                js_number(b.identity.vector_dim),
                label(&b.fingerprint),
                identity.state.as_str()
            ));
            if identity.state == State::Legacy
                && let Some(notice) = legacy_notice(1, false)
            {
                log(&format!("  {notice}"));
            }
        }
        log(&format!("  Query log:   {}", if truthy(global.get("queryLog")) { "on" } else { "off" }));
        let env = std::env::var("GMAX_WORKER_THREADS").ok();
        let (value, source) = resolve_worker_threads(env.as_deref(), global.get("workerThreads"), None);
        log(&format!("  Worker threads: {} ({source})", js_number(value)));
        log(&format!("  House rules: {}", if truthy(global.get("houseRules")) { "on" } else { "off" }));
        if let Some(l) = &last_indexed {
            log(&format!("  Last indexed: {}", js_str(Some(l))));
        }
        log("\nTo change: gmax config --embed-mode <cpu|gpu> --model-tier <small|standard|gemma2> --query-log <on|off> --worker-threads <n|auto>");
        return Ok(0);
    }

    if let Some(h) = house {
        if h != "on" && h != "off" {
            error(&format!("Invalid house-rules value: {h} (use on or off)"));
            return Ok(1);
        }
        let enabled = h == "on";
        let mut next = global.clone();
        next.set("houseRules", Some(json!(enabled)));
        write_global_config(&next)?;
        global.set("houseRules", Some(json!(enabled)));
        log(&format!("House rules {}. New agent sessions pick it up.", if enabled { "on" } else { "off" }));
        if query_log.is_none() && threads_opt.is_none() && !nonempty(embed) && !nonempty(tier_opt) {
            return Ok(0);
        }
    }

    if let Some(e) = embed.filter(|e| !e.is_empty())
        && e != "cpu"
        && e != "gpu"
    {
        error(&format!("Invalid embed mode: {e} (use cpu or gpu)"));
        return Ok(1);
    }
    if let Some(t) = tier_opt.filter(|t| !t.is_empty())
        && model_tier(t).is_none()
    {
        error(&format!("Invalid model tier: {t} (use {})", tier_keys()));
        return Ok(1);
    }

    let tier_value = tier_opt.map(|t| json!(t)).or_else(|| global.get("modelTier").cloned());
    if let Err(message) = assert_gemma2_profile(tier_value.as_ref()) {
        error(message);
        return Ok(1);
    }

    if let Some(typed) = threads_opt {
        let cores = core_count();
        let raw = typed.trim().to_lowercase();
        let value = if raw == "auto" {
            None
        } else {
            match parse_worker_threads(&raw, cores) {
                Some(n) => Some(n),
                None => {
                    error(&format!("Invalid worker threads: {typed} (use a whole number from 1 to {cores}, or auto)"));
                    return Ok(1);
                }
            }
        };
        let value_json = value.map(|n| json!(n));
        let mut next = global.clone();
        next.set("workerThreads", value_json.clone());
        write_global_config(&next)?;
        global.set("workerThreads", value_json.clone());
        let env = std::env::var("GMAX_WORKER_THREADS").ok();
        let (_, source) = resolve_worker_threads(env.as_deref(), value_json.as_ref(), None);
        match value {
            None => log(&format!("Worker threads set to auto ({} on this machine).", js_number(default_worker_threads()))),
            Some(n) => log(&format!("Worker threads set to {n}.")),
        }
        if source == "env" {
            log(&format!("GMAX_WORKER_THREADS={} is set in this shell and overrides it here.", env.unwrap_or_default()));
        }
        let gemma = tier_opt.map(|t| json!(t)).or_else(|| global.get("modelTier").cloned()) == Some(json!("gemma2"));
        log(if gemma {
            "Takes effect on the next in-process Gemma command."
        } else {
            "Takes effect when the gmax daemon restarts: gmax watch stop, then gmax watch --daemon -b."
        });
        if query_log.is_none() && !nonempty(embed) && !nonempty(tier_opt) {
            return Ok(0);
        }
    }

    if let Some(q) = query_log {
        if q != "on" && q != "off" {
            error(&format!("Invalid query-log value: {q} (use on or off)"));
            return Ok(1);
        }
        let enabled = q == "on";
        let mut next = global.clone();
        next.set("queryLog", Some(json!(enabled)));
        write_global_config(&next)?;
        log(&format!("Query logging {}. Logs at ~/.gmax/logs/queries.jsonl", if enabled { "enabled" } else { "disabled" }));
        if !nonempty(embed) && !nonempty(tier_opt) {
            return Ok(0);
        }
        global.assign(&read_global_config());
    }

    let new_tier = tier_opt.map(|t| json!(t)).or_else(|| global.get("modelTier").cloned());
    let new_mode = embed.map(|e| json!(e)).or_else(|| global.get("embedMode").cloned());
    let tier = tier_or_small(new_tier.as_ref());
    let tier_changed = new_tier.as_ref() != global.get("modelTier");
    let gpu = new_mode == Some(json!("gpu"));
    let mlx = gpu.then(|| json!(tier.mlx_model));

    let mut next = Obj::new();
    next.set("modelTier", new_tier.clone());
    next.set("vectorDim", Some(json!(tier.vector_dim)));
    next.set("embedMode", new_mode.clone());
    next.set("mlxModel", mlx.clone());
    next.set("queryLog", global.get("queryLog").cloned());
    next.set("workerThreads", global.get("workerThreads").cloned());
    write_global_config(&next)?;
    write_setup_config(&config_path(), new_mode.clone().unwrap_or(Value::Null), mlx, new_tier.clone())?;

    log(&format!("Updated: embed-mode={}, model-tier={} ({}d)", js_str(new_mode.as_ref()), js_str(new_tier.as_ref()), tier.vector_dim));
    let new_is_gemma = new_tier == Some(json!("gemma2"));
    if tier_changed && (!new_is_gemma || last_indexed.is_some()) {
        log(&format!(
            "Model tier changed ({}d → {}d). Existing indexes are preserved and search is blocked until you run 'gmax repair --rebuild'.",
            js_str(global.get("vectorDim")),
            tier.vector_dim
        ));
    }
    if new_is_gemma {
        log("Gemma profile runs in-process. Start its separate embedding service, then run gmax add . to build the separate index.");
    }
    Ok(0)
}

fn nonempty(v: Option<&str>) -> bool {
    v.is_some_and(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_worker_threads_follow_parse_worker_threads() {
        assert_eq!(parse_worker_threads("2", 4), Some(2));
        assert_eq!(parse_worker_threads(" 004 ", 4), Some(4));
        assert_eq!(parse_worker_threads("5", 4), None);
        assert_eq!(parse_worker_threads("0", 4), None);
        assert_eq!(parse_worker_threads("1.0", 4), None);
        assert_eq!(parse_worker_threads("", 4), None);
        assert_eq!(parse_worker_threads("99999999999999999999999", 4), None);
    }
}
