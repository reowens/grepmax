//! `gmaxd generation [--home <dir>]`: the configured embedding generation of
//! a gmax home (`GMAX_HOME`, else `~/.gmax`, when no `--home`), its mark, and
//! each registered project's state and migration target, as 1 JSON line.
//!
//! `gmaxd generation --cases <jsonl>`: 1 answer line per case line, for the
//! check against Node (`check/generation/`). A case names 1 function:
//! `{"fingerprint": identity, "contract"?: text}`, `{"resolve": input,
//! "contract"?: text}`, `{"mark": {"fingerprint", "chunkerVersion"?}}`,
//! `{"onnxFallback": identity}`, `{"canMigrate": [built, configured]}`, `{"compare": {"persisted": entry,
//! "configured": input, "chunkerVersion"?}}`, `{"entry": value}` or
//! `{"migrationTarget": {"project": entry|null, "configured": input}}`.
//! `contract` stands in for `gemma-contract.json`. Answers are `{"ok": v}` or
//! `{"error": message}`.

use super::config::read_global_config;
use super::registry::{load_registry, project_entry, project_entry_with};
use super::{
    CHUNKER_VERSION, GEMMA2, Gemma2Contract, Identity, can_migrate_in_place, compare_generation,
    compute_fingerprint_with, default_home, gemma2_contract, generation_mark, is_onnx_fallback_compatible, migration_target,
    project_embedding_status, resolve_generation, resolve_generation_with,
};
use anyhow::{Result, anyhow};
use serde_json::{Map, Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;

pub fn run(args: &[(String, String)]) -> Result<()> {
    let get = |k: &str| args.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
    if let Some(cases) = get("cases") {
        return run_cases(&cases);
    }
    let home = get("home").map(PathBuf::from).unwrap_or_else(default_home);
    println!("{}", home_status(&home));
    Ok(())
}

fn home_status(home: &std::path::Path) -> Value {
    let config = read_global_config(home);
    let mut out = Map::new();
    out.insert("home".into(), json!(home.display().to_string()));
    let configured = match resolve_generation(&config) {
        Ok(g) => {
            out.insert("configured".into(), g.to_json());
            out.insert("mark".into(), json!(generation_mark(&g.fingerprint, CHUNKER_VERSION as f64)));
            Some(g)
        }
        Err(e) => {
            out.insert("error".into(), json!(e.to_string()));
            None
        }
    };
    match load_registry(home) {
        Ok(entries) => {
            let projects: Vec<Value> = entries
                .iter()
                .map(|p| {
                    let mut m = Map::new();
                    m.insert("root".into(), json!(p.root));
                    m.insert("name".into(), json!(p.name));
                    match project_embedding_status(Some(p), &config) {
                        Ok(s) => {
                            m.insert("state".into(), json!(s.state.as_str()));
                            m.insert("built".into(), json!(s.built.map(|b| b.fingerprint)));
                        }
                        Err(e) => {
                            m.insert("error".into(), json!(e.to_string()));
                        }
                    }
                    m.insert("target".into(), json!(migration_target(Some(p), configured.as_ref())));
                    Value::Object(m)
                })
                .collect();
            out.insert("projects".into(), Value::Array(projects));
        }
        Err(e) => {
            out.insert("registryError".into(), json!(e.to_string()));
        }
    }
    Value::Object(out)
}

fn run_cases(path: &str) -> Result<()> {
    let file = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut stdout = std::io::stdout().lock();
    for line in file.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let case: Value = serde_json::from_str(&line)?;
        let answer = match answer(&case) {
            Ok(v) => json!({ "ok": v }),
            Err(e) => json!({ "error": e.to_string() }),
        };
        writeln!(stdout, "{answer}")?;
    }
    Ok(())
}

fn object(v: &Value) -> Result<&Map<String, Value>> {
    v.as_object().ok_or_else(|| anyhow!("case: expected an object"))
}

fn identity(v: &Value) -> Result<Identity> {
    let o = object(v)?;
    let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_string).ok_or_else(|| anyhow!("case: {k} must be a string"));
    Ok(Identity {
        tier: s("tier")?,
        vector_dim: o.get("vectorDim").and_then(Value::as_f64).ok_or_else(|| anyhow!("case: vectorDim must be a number"))?,
        onnx_model: s("onnxModel")?,
        mlx_model: s("mlxModel")?,
        colbert_model: s("colbertModel")?,
        onnx_profile: match o.get("onnxProfile") {
            None => None,
            Some(_) => Some(s("onnxProfile")?),
        },
    })
}

fn chunker_version(o: &Map<String, Value>) -> f64 {
    o.get("chunkerVersion").and_then(Value::as_f64).unwrap_or(CHUNKER_VERSION as f64)
}

fn answer(case: &Value) -> Result<Value> {
    let c = object(case)?;
    let contract: Option<Gemma2Contract> = c.get("contract").and_then(Value::as_str).map(gemma2_contract).transpose()?;
    let gemma = contract.as_ref().unwrap_or(&GEMMA2);
    if let Some(v) = c.get("fingerprint") {
        return Ok(json!(compute_fingerprint_with(&identity(v)?, gemma)?));
    }
    if let Some(v) = c.get("resolve") {
        return Ok(resolve_generation_with(object(v)?, gemma)?.to_json());
    }
    if let Some(v) = c.get("mark") {
        let o = object(v)?;
        let fp = o.get("fingerprint").and_then(Value::as_str).ok_or_else(|| anyhow!("case: fingerprint"))?;
        return Ok(json!(generation_mark(fp, chunker_version(o))));
    }
    if let Some(v) = c.get("onnxFallback") {
        return Ok(json!(is_onnx_fallback_compatible(&identity(v)?)));
    }
    if let Some(v) = c.get("canMigrate") {
        let pair = v.as_array().filter(|a| a.len() == 2).ok_or_else(|| anyhow!("case: canMigrate takes 2"))?;
        return Ok(json!(can_migrate_in_place(&identity(&pair[0])?, &identity(&pair[1])?)));
    }
    if let Some(v) = c.get("compare") {
        let o = object(v)?;
        let persisted = o.get("persisted").and_then(|p| project_entry_with(p, gemma)).ok_or_else(|| anyhow!("case: invalid persisted entry"))?;
        let configured = resolve_generation_with(object(o.get("configured").unwrap_or(&Value::Null))?, gemma)?;
        let (built, state) = compare_generation(&persisted, &configured, chunker_version(o), gemma)?;
        return Ok(json!({ "built": built.to_json(), "state": state.as_str() }));
    }
    if let Some(v) = c.get("entry") {
        return Ok(json!(project_entry_with(v, gemma).is_some()));
    }
    if let Some(v) = c.get("migrationTarget") {
        let o = object(v)?;
        let project = match o.get("project") {
            None | Some(Value::Null) => None,
            Some(p) => Some(project_entry(p).ok_or_else(|| anyhow!("case: invalid project entry"))?),
        };
        let configured = resolve_generation(object(o.get("configured").unwrap_or(&Value::Null))?)?;
        return Ok(json!(migration_target(project.as_ref(), Some(&configured))));
    }
    Err(anyhow!("case: no known function"))
}
