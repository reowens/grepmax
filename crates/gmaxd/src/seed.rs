//! Seeding (`src/lib/search/seed-weight.ts`): files the agent has open and
//! symbols it is discussing lift matching candidates' fusion scores, but only
//! when the candidate already ranked near the top of the vector or full-text
//! retriever, so an off-topic seed file is never pulled in.

use crate::rank::{js_parse_float, js_trim};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeedParams {
    pub file_weight: f64,
    pub symbol_def_weight: f64,
    pub symbol_ref_weight: f64,
    pub max_rank: f64,
}

pub const DEFAULT_SEED_PARAMS: SeedParams =
    SeedParams { file_weight: 0.02, symbol_def_weight: 0.02, symbol_ref_weight: 0.006, max_rank: 8.0 };

/// `seedParamsFromEnv`, with the environment read through `env`.
pub fn seed_params(env: impl Fn(&str) -> Option<String>) -> SeedParams {
    let num = |name: &str, fallback: f64, min: f64| {
        let v = js_parse_float(&env(name).unwrap_or_default());
        if v.is_finite() && v >= min { v } else { fallback }
    };
    let d = DEFAULT_SEED_PARAMS;
    SeedParams {
        file_weight: num("GMAX_SEED_FILE_W", d.file_weight, 0.0),
        symbol_def_weight: num("GMAX_SEED_SYMBOL_DEF_W", d.symbol_def_weight, 0.0),
        symbol_ref_weight: num("GMAX_SEED_SYMBOL_REF_W", d.symbol_ref_weight, 0.0),
        max_rank: num("GMAX_SEED_MAX_RANK", d.max_rank, 1.0),
    }
}

pub fn seed_params_from_env() -> SeedParams {
    seed_params(|name| std::env::var(name).ok())
}

#[derive(Debug, Default, Clone)]
pub struct SeedContext {
    pub file_suffixes: Vec<String>,
    pub symbols: HashSet<String>,
    pub active: bool,
}

/// `buildSeedContext` over the request's `seeds` object. Node throws a
/// TypeError inside the search when `files` or `symbols` is not an array of
/// strings, which the handler answers as `search_failed`; this returns that
/// case as an error.
pub fn build_seed_context(spec: Option<&Value>) -> Result<SeedContext, String> {
    let list = |key: &str| -> Result<Vec<String>, String> {
        match spec.and_then(|s| s.get(key)) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| v.as_str().map(String::from).ok_or_else(|| format!("seeds.{key} must hold only strings")))
                .collect(),
            Some(_) => Err(format!("seeds.{key} must be an array")),
        }
    };
    let file_suffixes: Vec<String> = list("files")?
        .iter()
        .map(|f| {
            let f = js_trim(f).to_lowercase();
            let stripped = f.strip_prefix("./").or_else(|| f.strip_prefix('/')).unwrap_or(&f);
            stripped.to_string()
        })
        .filter(|f| !f.is_empty())
        .collect();
    let symbols: HashSet<String> =
        list("symbols")?.iter().map(|s| js_trim(s).to_string()).filter(|s| !s.is_empty()).collect();
    let active = !file_suffixes.is_empty() || !symbols.is_empty();
    Ok(SeedContext { file_suffixes, symbols, active })
}

/// `matchesSeedFile`.
pub fn matches_seed_file(ctx: &SeedContext, candidate_path: &str) -> bool {
    if ctx.file_suffixes.is_empty() {
        return false;
    }
    let p = candidate_path.to_lowercase();
    ctx.file_suffixes.iter().any(|s| p.ends_with(&format!("/{s}")) || p == *s || p.ends_with(s.as_str()))
}

/// `matchesSeedSymbol`: (defines a seed symbol, references one).
pub fn matches_seed_symbol(ctx: &SeedContext, defined: &[String], referenced: &[String]) -> (bool, bool) {
    if ctx.symbols.is_empty() {
        return (false, false);
    }
    (defined.iter().any(|s| ctx.symbols.contains(s)), referenced.iter().any(|s| ctx.symbols.contains(s)))
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SeedMatch {
    pub file: bool,
    pub symbol_def: bool,
    pub symbol_ref: bool,
}

/// `seedBoost`: the bonus added to a candidate's fusion score. `best_rank` is
/// its best 1-indexed retriever rank, infinity when it has none.
pub fn seed_boost(m: SeedMatch, best_rank: f64, p: &SeedParams) -> f64 {
    if !m.file && !m.symbol_def && !m.symbol_ref {
        return 0.0;
    }
    if !(best_rank >= 1.0) || best_rank > p.max_rank {
        return 0.0;
    }
    let mut bonus = if m.file { p.file_weight } else { 0.0 };
    if m.symbol_def {
        bonus += p.symbol_def_weight;
    } else if m.symbol_ref {
        bonus += p.symbol_ref_weight;
    }
    bonus
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx(v: Value) -> SeedContext {
        build_seed_context(Some(&v)).unwrap()
    }

    // The cases of tests/seed-weight.test.ts.
    #[test]
    fn context_is_inert_without_seeds() {
        assert!(!build_seed_context(None).unwrap().active);
        assert!(!ctx(json!({})).active);
        assert!(!ctx(json!({"files": [], "symbols": []})).active);
    }

    #[test]
    fn context_normalizes_files_and_symbols() {
        let c = ctx(json!({"files": ["./src/Lib/Server.ts", "/abs/Path.ts", "  ", ""]}));
        assert_eq!(c.file_suffixes, vec!["src/lib/server.ts", "abs/path.ts"]);
        assert!(c.active);
        let c = ctx(json!({"symbols": ["LlmServer", " ", "WorkerPool"]}));
        let mut s: Vec<_> = c.symbols.into_iter().collect();
        s.sort();
        assert_eq!(s, vec!["LlmServer", "WorkerPool"]);
        assert!(build_seed_context(Some(&json!({"files": "a.ts"}))).is_err());
        assert!(build_seed_context(Some(&json!({"symbols": [1]}))).is_err());
    }

    #[test]
    fn file_matching() {
        let c = ctx(json!({"files": ["src/lib/llm/server.ts"]}));
        assert!(matches_seed_file(&c, "/Users/x/proj/src/lib/llm/server.ts"));
        assert!(matches_seed_file(&c, "/Users/x/proj/SRC/LIB/LLM/Server.ts"));
        assert!(!matches_seed_file(&c, "/Users/x/proj/src/lib/http/server.ts"));
        assert!(!matches_seed_file(&ctx(json!({"symbols": ["X"]})), "/a/b.ts"));
    }

    #[test]
    fn symbol_matching() {
        let c = ctx(json!({"symbols": ["LlmServer"]}));
        let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(matches_seed_symbol(&c, &v(&["LlmServer"]), &[]), (true, false));
        assert_eq!(matches_seed_symbol(&c, &v(&["Other"]), &v(&["LlmServer"])), (false, true));
        assert_eq!(matches_seed_symbol(&c, &v(&["LlmServer"]), &v(&["LlmServer"])), (true, true));
        assert_eq!(matches_seed_symbol(&ctx(json!({"files": ["a.ts"]})), &v(&["LlmServer"]), &[]), (false, false));
    }

    #[test]
    fn boost_gating_and_weights() {
        let p = DEFAULT_SEED_PARAMS;
        let m = |file, symbol_def, symbol_ref| SeedMatch { file, symbol_def, symbol_ref };
        assert_eq!(seed_boost(m(false, false, false), 1.0, &p), 0.0);
        assert_eq!(seed_boost(m(true, false, false), p.max_rank + 1.0, &p), 0.0);
        assert_eq!(seed_boost(m(true, false, false), 0.0, &p), 0.0);
        assert_eq!(seed_boost(m(true, false, false), f64::INFINITY, &p), 0.0);
        assert_eq!(seed_boost(m(true, false, false), 1.0, &p), p.file_weight);
        assert_eq!(seed_boost(m(true, false, false), p.max_rank, &p), p.file_weight);
        assert_eq!(seed_boost(m(false, true, false), 1.0, &p), p.symbol_def_weight);
        assert_eq!(seed_boost(m(false, false, true), 1.0, &p), p.symbol_ref_weight);
        assert_eq!(seed_boost(m(false, true, true), 1.0, &p), p.symbol_def_weight);
        assert_eq!(seed_boost(m(true, true, false), 1.0, &p), p.file_weight + p.symbol_def_weight);
    }

    #[test]
    fn params_from_env() {
        assert_eq!(seed_params(|_| None), DEFAULT_SEED_PARAMS);
        assert_eq!(seed_params(|k| (k == "GMAX_SEED_MAX_RANK").then(|| "nope".into())), DEFAULT_SEED_PARAMS);
        let p = seed_params(|k| {
            Some(
                match k {
                    "GMAX_SEED_FILE_W" => "0.05",
                    "GMAX_SEED_SYMBOL_DEF_W" => "0.04",
                    "GMAX_SEED_SYMBOL_REF_W" => "0.01",
                    _ => "8",
                }
                .into(),
            )
        });
        assert_eq!(
            p,
            SeedParams { file_weight: 0.05, symbol_def_weight: 0.04, symbol_ref_weight: 0.01, max_rank: 8.0 }
        );
    }
}
