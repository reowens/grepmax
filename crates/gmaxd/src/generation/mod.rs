//! `src/lib/index/embedding-generation.ts`: the embedding fingerprint a store
//! is built at, the generation mark each MetaCache entry records
//! (`<fingerprint>/chunker-<CHUNKER_VERSION>`), and the comparison that says
//! a built project is current, legacy, migrating or stale.
//!
//! The fingerprint reads no model file. Its inputs are the tier, the vector
//! size, the ONNX, MLX and ColBERT model ids, `ONNX_PROFILE`, and for the
//! gemma2 tier the SHA-256 of `mlx-embed-server/gemma-contract.json` as
//! `JSON.stringify` writes it (that file's `files` map is where model file
//! hashes enter). The contract is compiled in, as Node loads it from the
//! package at start.
//!
//! Every function here takes its folder or value; nothing reads `GMAX_HOME`
//! or `HOME` but `default_home`.

pub mod cli;
pub mod config;
pub mod project;
pub mod registry;
#[cfg(test)]
mod tests;

use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::LazyLock;

pub use registry::ProjectEntry;

/// The dense weights file the ONNX path loads from `<onnxModel>/onnx/`.
pub const ONNX_DENSE_FILE: &str = "model_quantized.onnx";

/// `ONNX_PROFILE`.
pub static ONNX_PROFILE: LazyLock<String> =
    LazyLock::new(|| format!("dense={ONNX_DENSE_FILE};sep256;colbert=1-per-call"));

/// `CONFIG.CHUNKER_VERSION`.
pub const CHUNKER_VERSION: u32 = crate::chunk::CHUNKER_VERSION;

/// `MODEL_TIERS` in `src/config.ts`, in its key order.
pub struct ModelTier {
    pub id: &'static str,
    pub onnx_model: &'static str,
    pub mlx_model: &'static str,
    pub vector_dim: u64,
}

pub const MODEL_TIERS: &[ModelTier] = &[
    ModelTier {
        id: "small",
        onnx_model: "onnx-community/granite-embedding-small-english-r2-ONNX",
        mlx_model: "ibm-granite/granite-embedding-small-english-r2",
        vector_dim: 384,
    },
    ModelTier {
        id: "gemma2",
        onnx_model: "disabled:embeddinggemma-2-mlx-only",
        mlx_model: "mlx-community/embeddinggemma-2-bf16",
        vector_dim: 768,
    },
    ModelTier {
        id: "standard",
        onnx_model: "onnx-community/granite-embedding-english-r2-ONNX",
        mlx_model: "ibm-granite/granite-embedding-english-r2",
        vector_dim: 768,
    },
];

pub const DEFAULT_MODEL_TIER: &str = "small";

/// `MODEL_IDS.colbert`.
pub const COLBERT_MODEL: &str = "ryandono/mxbai-edge-colbert-v0-17m-onnx-int8";

pub fn model_tier(name: &str) -> Option<&'static ModelTier> {
    MODEL_TIERS.iter().find(|t| t.id == name)
}

const GEMMA2_CONTRACT: &str = include_str!("../../../../mlx-embed-server/gemma-contract.json");

/// The gemma2 contract's model id and digest, as `gemma2.ts` computes them.
pub struct Gemma2Contract {
    pub model: String,
    pub digest: String,
}

/// `GEMMA2_MODEL` and `GEMMA2_CONTRACT_DIGEST` for a contract's text:
/// `sha256(JSON.stringify(require(contract)))`.
pub fn gemma2_contract(text: &str) -> Result<Gemma2Contract> {
    let value: Value = serde_json::from_str(text)?;
    let model = value.get("model").and_then(Value::as_str).unwrap_or_default().to_string();
    let digest = hex(&Sha256::digest(js_stringify(&value).as_bytes()));
    Ok(Gemma2Contract { model, digest })
}

pub static GEMMA2: LazyLock<Gemma2Contract> =
    LazyLock::new(|| gemma2_contract(GEMMA2_CONTRACT).expect("the shipped gemma contract parses"));

/// `gemma2Query(text)`: the contract's question-answering prefix for a query
/// that asks for documentation and not tests, else its code-retrieval
/// prefix, each pattern read as `new RegExp(pattern, "i")`.
pub fn gemma2_query(text: &str) -> String {
    let value: Value = serde_json::from_str(GEMMA2_CONTRACT).unwrap_or(Value::Null);
    let field = |k: &str| value.get(k).and_then(Value::as_str).unwrap_or_default();
    let test = |k: &str| {
        crate::cli::js_regex::new_regexp_i(field(k)).is_some_and(|re| re.is_match(text))
    };
    let documentation = test("queryDocumentationPattern");
    let tests = test("queryTestsPattern");
    let prefix = if documentation && !tests { field("queryDocument") } else { field("queryCode") };
    format!("{prefix}{text}")
}

/// `gemma2Document(text, projectRoot, file)`: what the sidecar embeds for a
/// chunk on the gemma2 tier, titled `<project folder>/<posix path in it>`.
/// A file that is not inside its project, or is the project itself, fails.
pub fn gemma2_document(text: &str, project_root: &str, file: &str) -> Result<String> {
    use crate::walk::node_path;
    let relative = node_path::relative(project_root, &crate::paths::resolve(project_root, file));
    if relative.is_empty() || !node_path::rel_inside(&relative) {
        bail!("Gemma document must belong to its project");
    }
    Ok(format!("title: {}/{} | text: {text}", node_path::basename(project_root), node_path::to_slash(relative)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `EmbeddingGenerationIdentity`. `vector_dim` is a JavaScript number.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub tier: String,
    pub vector_dim: f64,
    pub onnx_model: String,
    pub mlx_model: String,
    pub colbert_model: String,
    pub onnx_profile: Option<String>,
}

/// `EmbeddingGenerationConfig`: an identity and its fingerprint.
#[derive(Debug, Clone, PartialEq)]
pub struct Generation {
    pub identity: Identity,
    pub fingerprint: String,
}

impl Generation {
    /// The object Node holds, in its key order.
    pub fn to_json(&self) -> Value {
        let i = &self.identity;
        let mut m = Map::new();
        m.insert("tier".into(), json!(i.tier));
        m.insert("vectorDim".into(), js_number(i.vector_dim));
        m.insert("onnxModel".into(), json!(i.onnx_model));
        m.insert("mlxModel".into(), json!(i.mlx_model));
        m.insert("colbertModel".into(), json!(i.colbert_model));
        if let Some(p) = &i.onnx_profile {
            m.insert("onnxProfile".into(), json!(p));
        }
        m.insert("fingerprint".into(), json!(self.fingerprint));
        Value::Object(m)
    }
}

/// `EmbeddingIdentityState`, plus `unbuilt` from `projectEmbeddingStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Current,
    Legacy,
    Migrating,
    Stale,
    Unbuilt,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Current => "current",
            State::Legacy => "legacy",
            State::Migrating => "migrating",
            State::Stale => "stale",
            State::Unbuilt => "unbuilt",
        }
    }
}

/// JavaScript's `String.prototype.trim` whitespace: Unicode spaces and line
/// terminators plus U+FEFF, but not U+0085.
fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}'
            | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

pub(crate) fn js_trim(s: &str) -> &str {
    s.trim_matches(js_space)
}

/// `Number.prototype.toString` for the numbers a JSON file can hold.
pub(crate) fn js_number_string(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    let abs = v.abs();
    if (1e-6..1e21).contains(&abs) {
        // Rust's shortest round-trip digits, in plain notation, as JavaScript
        // writes numbers in this range.
        let s = format!("{v}");
        return s;
    }
    let e = format!("{v:e}");
    let (mantissa, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    format!("{mantissa}e{}{}", if exp < 0 { "-" } else { "+" }, exp.abs())
}

/// A JavaScript number as the JSON value `JSON.stringify` writes for it.
pub(crate) fn js_number(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0 {
        json!(v as i64)
    } else {
        serde_json::Number::from_f64(v).map(Value::Number).unwrap_or(Value::Null)
    }
}

/// `String(value)` for a JSON value; `None` is `undefined`.
pub(crate) fn js_string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => js_number_string(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|e| match e {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// `JSON.stringify` for parsed JSON: numbers as JavaScript writes them,
/// strings escaped as serde_json and JavaScript both escape them.
pub(crate) fn js_stringify(v: &Value) -> String {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => {
                if f.is_finite() {
                    js_number_string(f)
                } else {
                    "null".into()
                }
            }
            _ => n.to_string(),
        },
        Value::Array(a) => format!("[{}]", a.iter().map(js_stringify).collect::<Vec<_>>().join(",")),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}:{}", serde_json::to_string(k).unwrap_or_default(), js_stringify(v)))
                .collect::<Vec<_>>()
                .join(",")
        ),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// `requireModelId`.
fn require_model_id<'a>(label: &str, value: &'a str) -> Result<&'a str> {
    let normalized = js_trim(value);
    if normalized.is_empty() {
        bail!("{label} must be a non-empty model ID");
    }
    if normalized != value {
        bail!("{label} must not contain surrounding whitespace");
    }
    Ok(value)
}

/// `computeEmbeddingFingerprint`.
pub fn compute_fingerprint(identity: &Identity) -> Result<String> {
    compute_fingerprint_with(identity, &GEMMA2)
}

/// `computeEmbeddingFingerprint` against a given gemma2 contract.
pub fn compute_fingerprint_with(identity: &Identity, gemma: &Gemma2Contract) -> Result<String> {
    let dim = identity.vector_dim;
    if !(dim.is_finite() && dim.fract() == 0.0) || dim <= 0.0 {
        bail!("Embedding vector dimension must be a positive integer");
    }
    if identity.mlx_model == gemma.model && identity.tier != "gemma2" {
        bail!("The pinned Gemma model requires the gemma2 tier");
    }
    let mut canonical = vec![
        json!("gmax-embedding-generation-v1"),
        json!(require_model_id("Model tier", &identity.tier)?),
        js_number(dim),
        json!(require_model_id("ONNX model", &identity.onnx_model)?),
        json!(require_model_id("MLX model", &identity.mlx_model)?),
        json!(require_model_id("ColBERT model", &identity.colbert_model)?),
    ];
    if let Some(profile) = &identity.onnx_profile {
        canonical.push(json!(require_model_id("ONNX profile", profile)?));
    }
    if identity.tier == "gemma2" {
        let gemma_onnx = model_tier("gemma2").map(|t| t.onnx_model).unwrap_or_default();
        if identity.mlx_model != gemma.model || identity.onnx_model != gemma_onnx || dim != 768.0 {
            bail!("Gemma requires its pinned text-only MLX identity");
        }
        canonical.push(json!(gemma.digest));
    }
    Ok(hex(&Sha256::digest(js_stringify(&Value::Array(canonical)).as_bytes())))
}

/// `resolveEmbeddingGeneration(input)`, reading `modelTier`, `vectorDim` and
/// `mlxModel` from the object as Node reads them from the config.
pub fn resolve_generation(input: &Map<String, Value>) -> Result<Generation> {
    resolve_generation_with(input, &GEMMA2)
}

pub fn resolve_generation_with(input: &Map<String, Value>, gemma: &Gemma2Contract) -> Result<Generation> {
    let tier_value = input.get("modelTier");
    let tier = model_tier(&js_string(tier_value))
        .filter(|_| tier_value.is_some())
        .ok_or_else(|| anyhow!("Unknown model tier: {}", js_string(tier_value)))?;
    if let Some(dim) = input.get("vectorDim") {
        if dim.as_f64() != Some(tier.vector_dim as f64) {
            bail!(
                "Vector dimension {} contradicts model tier {} ({})",
                js_string(Some(dim)),
                js_string(tier_value),
                tier.vector_dim
            );
        }
    }
    let mlx_model = match input.get("mlxModel") {
        None | Some(Value::Null) => tier.mlx_model.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => bail!("value.trim is not a function"),
    };
    require_model_id("MLX model", &mlx_model)?;
    let identity = Identity {
        tier: tier.id.to_string(),
        vector_dim: tier.vector_dim as f64,
        onnx_model: tier.onnx_model.to_string(),
        mlx_model,
        colbert_model: COLBERT_MODEL.to_string(),
        // Gemma never runs the ONNX dense or ColBERT encoders, so their
        // profile is not part of its identity.
        onnx_profile: (tier.id != "gemma2").then(|| ONNX_PROFILE.clone()),
    };
    let fingerprint = compute_fingerprint_with(&identity, gemma)?;
    Ok(Generation { identity, fingerprint })
}

/// `parseEmbeddingGeneration` for an identity whose fields are already typed.
pub fn parse_generation(identity: Identity, fingerprint: &str, gemma: &Gemma2Contract) -> Result<Generation> {
    if fingerprint != compute_fingerprint_with(&identity, gemma)? {
        bail!("Embedding generation identity is inconsistent");
    }
    Ok(Generation { identity, fingerprint: fingerprint.to_string() })
}

/// `isOnnxFallbackCompatible`: whether the ONNX path may stand in for MLX.
pub fn is_onnx_fallback_compatible(generation: &Identity) -> bool {
    let Some(tier) = model_tier(&generation.tier) else { return false };
    generation.tier != "gemma2"
        && tier.vector_dim as f64 == generation.vector_dim
        && tier.onnx_model == generation.onnx_model
        && tier.mlx_model == generation.mlx_model
        && generation.onnx_profile.as_deref() == Some(ONNX_PROFILE.as_str())
}

/// `canMigrateInPlace`.
pub fn can_migrate_in_place(built: &Identity, configured: &Identity) -> bool {
    built.tier == configured.tier
        && built.vector_dim == configured.vector_dim
        && built.onnx_model == configured.onnx_model
        && built.mlx_model == configured.mlx_model
        && built.colbert_model == configured.colbert_model
}

/// `embeddingGenerationMark`.
pub fn generation_mark(fingerprint: &str, chunker_version: f64) -> String {
    format!("{fingerprint}/chunker-{}", js_number_string(chunker_version))
}

/// `compareEmbeddingGeneration`.
pub fn compare_generation(
    persisted: &ProjectEntry,
    configured: &Generation,
    chunker_version: f64,
    gemma: &Gemma2Contract,
) -> Result<(Generation, State)> {
    let exact = match (&persisted.embedding_fingerprint, &persisted.embed_model, &persisted.mlx_model, &persisted.colbert_model) {
        (Some(fp), Some(onnx), Some(mlx), Some(colbert)) => Some((fp, onnx, mlx, colbert)),
        _ => None,
    };
    let built = match exact {
        Some((fp, onnx, mlx, colbert)) => parse_generation(
            Identity {
                tier: persisted.model_tier.clone(),
                vector_dim: persisted.vector_dim,
                onnx_model: onnx.clone(),
                mlx_model: mlx.clone(),
                colbert_model: colbert.clone(),
                onnx_profile: persisted.onnx_profile.clone(),
            },
            fp,
            gemma,
        )?,
        None => {
            let mut input = Map::new();
            input.insert("modelTier".into(), json!(persisted.model_tier));
            input.insert("vectorDim".into(), js_number(persisted.vector_dim));
            if let Some(mlx) = &persisted.mlx_model {
                input.insert("mlxModel".into(), json!(mlx));
            }
            resolve_generation_with(&input, gemma)?
        }
    };
    let chunker_behind = persisted.chunker_version.is_some_and(|v| v < chunker_version);
    let fingerprint_differs =
        persisted.embedding_fingerprint.as_deref().unwrap_or(&built.fingerprint) != configured.fingerprint;
    // A Gemma store stamped while its fingerprint still carried the ONNX
    // profile holds the same vectors: Gemma never runs that path.
    let gemma_profile_only =
        built.identity.tier == "gemma2" && can_migrate_in_place(&built.identity, &configured.identity);
    let state = if fingerprint_differs && !gemma_profile_only {
        if can_migrate_in_place(&built.identity, &configured.identity) { State::Migrating } else { State::Stale }
    } else if chunker_behind {
        State::Migrating
    } else if persisted.embedding_fingerprint.as_deref().is_some_and(|f| !f.is_empty()) {
        State::Current
    } else {
        State::Legacy
    };
    Ok((built, state))
}

/// `ProjectEmbeddingStatus`.
pub struct ProjectStatus {
    pub configured: Generation,
    pub built: Option<Generation>,
    pub state: State,
}

/// `projectEmbeddingStatus(project, config)`.
pub fn project_embedding_status(project: Option<&ProjectEntry>, config: &Map<String, Value>) -> Result<ProjectStatus> {
    let configured = resolve_generation(config)?;
    match project {
        Some(p) if p.status.as_deref() == Some("indexed") => {
            let (built, state) = compare_generation(p, &configured, CHUNKER_VERSION as f64, &GEMMA2)?;
            Ok(ProjectStatus { configured, built: Some(built), state })
        }
        _ => Ok(ProjectStatus { configured, built: None, state: State::Unbuilt }),
    }
}

/// `migrationTarget(project, generation)`: the mark every file of a project
/// migrating in place must carry, else `None`.
pub fn migration_target(project: Option<&ProjectEntry>, generation: Option<&Generation>) -> Option<String> {
    let (project, generation) = (project?, generation?);
    if project.status.as_deref() != Some("indexed") {
        return None;
    }
    match compare_generation(project, generation, CHUNKER_VERSION as f64, &GEMMA2) {
        Ok((_, State::Migrating)) => Some(generation_mark(&generation.fingerprint, CHUNKER_VERSION as f64)),
        _ => None,
    }
}

/// `PATHS.globalRoot`: `GMAX_HOME` resolved, else `~/.gmax`.
pub fn default_home() -> PathBuf {
    crate::pagerank::global_root()
}

/// The generation `crate::embed::Embedder` runs: the small tier's dense
/// model and ColBERT on ONNX at `ONNX_PROFILE`, on the CPU.
pub fn embedder_generation() -> Generation {
    let mut input = Map::new();
    input.insert("modelTier".into(), json!(DEFAULT_MODEL_TIER));
    resolve_generation(&input).expect("the default tier resolves")
}

/// The mark `gmaxd index` and `serve --watch` write on each entry when none
/// is given: `embeddingGenerationMark(resolveEmbeddingGeneration(readGlobalConfig()))`.
/// As `initialSync` refuses a worker pool on another generation
/// (`syncer.ts`), a configured generation the embedder does not run is an
/// error, not a mark on rows it did not make.
pub fn configured_mark(home: &std::path::Path) -> Result<String> {
    configured_mark_for(home, &embedder_generation())
}

/// [`configured_mark`] for a process whose embedder runs `embedder`: the
/// CLI's in-process sync, which loads the configured tier's own model.
pub fn configured_mark_for(home: &std::path::Path, embedder: &Generation) -> Result<String> {
    let config = config::read_global_config(home);
    let generation = resolve_generation(&config)?;
    if embedder.fingerprint != generation.fingerprint {
        bail!(
            "Worker pool embedding generation does not match sync: {} configures {} ({}), gmaxd embeds {} ({})",
            home.join("config.json").display(),
            generation.identity.tier,
            &generation.fingerprint[..12],
            embedder.identity.tier,
            &embedder.fingerprint[..12]
        );
    }
    Ok(generation_mark(&generation.fingerprint, CHUNKER_VERSION as f64))
}
