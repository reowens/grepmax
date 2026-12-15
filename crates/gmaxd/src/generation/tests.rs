use super::config::read_global_config;
use super::registry::{load_registry, project_entry};
use super::*;
use serde_json::json;

/// The default setup's fingerprint, the one in every R6-2d3 fixture entry.
const SMALL_FP: &str = "3d8b95d90d95246f40018889cc2978a72a355633b333b09fcb812a5121810e17";

fn small() -> Identity {
    Identity {
        tier: "small".into(),
        vector_dim: 384.0,
        onnx_model: "onnx-community/granite-embedding-small-english-r2-ONNX".into(),
        mlx_model: "ibm-granite/granite-embedding-small-english-r2".into(),
        colbert_model: COLBERT_MODEL.into(),
        onnx_profile: Some(ONNX_PROFILE.clone()),
    }
}

fn config(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("gmaxd-generation-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn default_fingerprint_and_mark() {
    assert_eq!(compute_fingerprint(&small()).unwrap(), SMALL_FP);
    let g = resolve_generation(&config(json!({"modelTier": "small"}))).unwrap();
    assert_eq!(g.fingerprint, SMALL_FP);
    assert_eq!(generation_mark(&g.fingerprint, CHUNKER_VERSION as f64), format!("{SMALL_FP}/chunker-7"));
    assert_eq!(generation_mark(SMALL_FP, 7.5), format!("{SMALL_FP}/chunker-7.5"));
    assert_eq!(generation_mark(SMALL_FP, 1e21), format!("{SMALL_FP}/chunker-1e+21"));
}

#[test]
fn every_input_moves_the_fingerprint() {
    let base = compute_fingerprint(&small()).unwrap();
    let mut seen = std::collections::HashSet::from([base]);
    let variants: Vec<Box<dyn Fn(&mut Identity)>> = vec![
        Box::new(|i| i.onnx_profile = Some("dense=model_quantized.onnx;colbert=1-per-call".into())),
        Box::new(|i| i.onnx_profile = None),
        Box::new(|i| i.onnx_model = "onnx-community/other-ONNX".into()),
        Box::new(|i| i.mlx_model = "me/my-mlx".into()),
        Box::new(|i| i.colbert_model = "x/y".into()),
        Box::new(|i| i.vector_dim = 768.0),
    ];
    for v in variants {
        let mut i = small();
        v(&mut i);
        assert!(seen.insert(compute_fingerprint(&i).unwrap()));
    }
}

#[test]
fn gemma2_takes_the_contract_digest() {
    let gemma = resolve_generation(&config(json!({"modelTier": "gemma2"}))).unwrap();
    assert_eq!(gemma.identity.onnx_profile, None);
    let text = include_str!("../../../../mlx-embed-server/gemma-contract.json");
    let mut changed: Value = serde_json::from_str(text).unwrap();
    changed["files"]["model.safetensors"] = json!("0".repeat(64));
    let other = gemma2_contract(&changed.to_string()).unwrap();
    assert_ne!(other.digest, GEMMA2.digest);
    let moved = compute_fingerprint_with(&gemma.identity, &other).unwrap();
    assert_ne!(moved, gemma.fingerprint);
    // The small tier does not read the contract.
    assert_eq!(compute_fingerprint_with(&small(), &other).unwrap(), SMALL_FP);
}

#[test]
fn resolve_errors_match_node() {
    let err = |v: Value| resolve_generation(&config(v)).unwrap_err().to_string();
    assert_eq!(err(json!({"modelTier": "large"})), "Unknown model tier: large");
    assert_eq!(err(json!({})), "Unknown model tier: undefined");
    assert_eq!(err(json!({"modelTier": "small", "vectorDim": 768})), "Vector dimension 768 contradicts model tier small (384)");
    assert_eq!(err(json!({"modelTier": "small", "mlxModel": " a "})), "MLX model must not contain surrounding whitespace");
    assert_eq!(err(json!({"modelTier": "small", "mlxModel": GEMMA2.model})), "The pinned Gemma model requires the gemma2 tier");
    assert!(resolve_generation(&config(json!({"modelTier": ["small"]}))).is_ok());
}

fn entry(extra: Value) -> ProjectEntry {
    let mut v = json!({
        "root": "/r/p", "name": "p", "vectorDim": 384, "modelTier": "small", "embedMode": "cpu",
        "lastIndexed": "2026-12-09T00:00:00.000Z", "status": "indexed",
        "embedModel": small().onnx_model, "mlxModel": small().mlx_model, "colbertModel": COLBERT_MODEL,
        "onnxProfile": *ONNX_PROFILE, "embeddingFingerprint": SMALL_FP,
    });
    for (k, val) in extra.as_object().unwrap() {
        if val.is_null() {
            v.as_object_mut().unwrap().remove(k);
        } else {
            v[k] = val.clone();
        }
    }
    project_entry(&v).expect("valid entry")
}

#[test]
fn compare_states() {
    let configured = resolve_generation(&config(json!({"modelTier": "small"}))).unwrap();
    let state = |e: &ProjectEntry| compare_generation(e, &configured, 7.0, &GEMMA2).unwrap().1;
    assert_eq!(state(&entry(json!({"chunkerVersion": 7}))), State::Current);
    assert_eq!(state(&entry(json!({"chunkerVersion": 6}))), State::Migrating);
    let legacy = json!({"embedModel": null, "mlxModel": null, "colbertModel": null, "onnxProfile": null, "embeddingFingerprint": null});
    assert_eq!(state(&entry(legacy)), State::Legacy);
    let mut old = small();
    old.onnx_profile = None;
    let old_fp = compute_fingerprint(&old).unwrap();
    let migrating = entry(json!({"onnxProfile": null, "embeddingFingerprint": old_fp}));
    assert_eq!(state(&migrating), State::Migrating);
    assert_eq!(migration_target(Some(&migrating), Some(&configured)), Some(format!("{SMALL_FP}/chunker-7")));
    assert_eq!(migration_target(Some(&entry(json!({}))), Some(&configured)), None);
    let standard = resolve_generation(&config(json!({"modelTier": "standard"}))).unwrap();
    let i = &standard.identity;
    let stale = entry(json!({
        "modelTier": "standard", "vectorDim": 768, "embedModel": i.onnx_model, "mlxModel": i.mlx_model,
        "embeddingFingerprint": standard.fingerprint,
    }));
    assert_eq!(state(&stale), State::Stale);
    assert_eq!(migration_target(Some(&stale), Some(&configured)), None);
}

#[test]
fn registry_entries_are_checked() {
    let good = json!({"root": "/r", "name": "n", "vectorDim": 384, "modelTier": "small", "embedMode": "cpu", "lastIndexed": "t"});
    assert!(project_entry(&good).is_some());
    let mut bad = good.clone();
    bad["rebuildId"] = Value::Null;
    assert!(project_entry(&bad).is_none());
    let mut bad = good.clone();
    bad["embedModel"] = json!("x/y");
    assert!(project_entry(&bad).is_none());
    let mut bad = good.clone();
    bad["embeddingFingerprint"] = json!("0".repeat(64));
    assert!(project_entry(&bad).is_none());

    let home = scratch("registry");
    assert_eq!(load_registry(&home).unwrap(), vec![]);
    std::fs::write(home.join("projects.json"), "{}").unwrap();
    assert!(load_registry(&home).unwrap_err().to_string().ends_with("expected an array"));
    std::fs::write(home.join("projects.json"), json!([good, {"root": ""}]).to_string()).unwrap();
    assert!(load_registry(&home).unwrap_err().to_string().starts_with("Invalid project registry entry at index 1 in "));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn global_config_reads_as_node() {
    let home = scratch("config");
    let tier = |h: &std::path::Path| read_global_config(h).get("modelTier").cloned();
    assert_eq!(tier(&home), Some(json!("small")));
    for (text, want) in [
        (r#"{"modelTier":"standard"}"#, Some(json!("standard"))),
        ("{", Some(json!("small"))),
        ("null", Some(json!("small"))),
        ("42", Some(json!("small"))),
        ("[]", None),
        ("\u{FEFF}{\"modelTier\":\"standard\"}", Some(json!("small"))),
    ] {
        std::fs::write(home.join("config.json"), text).unwrap();
        assert_eq!(tier(&home), want, "{text}");
    }
    std::fs::write(home.join("config.json"), "null").unwrap();
    assert_eq!(configured_mark(&home).unwrap(), format!("{SMALL_FP}/chunker-7"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn js_numbers() {
    assert_eq!(js_number_string(384.0), "384");
    assert_eq!(js_number_string(384.25), "384.25");
    assert_eq!(js_number_string(1e21), "1e+21");
    assert_eq!(js_number_string(1e-7), "1e-7");
    assert_eq!(js_stringify(&serde_json::from_str::<Value>("[384.0, 1.5, \"a\\u001fb\"]").unwrap()), "[384,1.5,\"a\\u001fb\"]");
}

#[test]
fn the_embedder_runs_the_default_generation() {
    let g = embedder_generation();
    assert_eq!(g.fingerprint, SMALL_FP);
    assert_eq!(g.identity.onnx_model, crate::embed::DENSE_MODEL);
    assert_eq!(g.identity.colbert_model, crate::embed::COLBERT_MODEL);
    assert_eq!(g.identity.vector_dim, crate::embed::VECTOR_DIM as f64);
    let home = scratch("embedder");
    std::fs::write(home.join("config.json"), r#"{"modelTier":"standard"}"#).unwrap();
    assert!(configured_mark(&home).unwrap_err().to_string().starts_with("Worker pool embedding generation does not match sync"));
    std::fs::write(home.join("config.json"), r#"{"modelTier":"small","mlxModel":"me/my-mlx"}"#).unwrap();
    assert!(configured_mark(&home).is_err());
    std::fs::write(home.join("config.json"), r#"{"modelTier":"small","vectorDim":384}"#).unwrap();
    assert_eq!(configured_mark(&home).unwrap(), format!("{SMALL_FP}/chunker-7"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn onnx_fallback() {
    assert!(is_onnx_fallback_compatible(&small()));
    let mut i = small();
    i.mlx_model = "me/mlx".into();
    assert!(!is_onnx_fallback_compatible(&i));
    let mut i = small();
    i.onnx_profile = None;
    assert!(!is_onnx_fallback_compatible(&i));
    let gemma = resolve_generation(&config(json!({"modelTier": "gemma2"}))).unwrap();
    assert!(!is_onnx_fallback_compatible(&gemma.identity));
}

/// `gemma2Query` answers, from Node's function on the shipped contract.
#[test]
fn gemma2_query_routes_documentation_without_tests_to_question_answering() {
    let code = "task: code retrieval | query: ";
    let docs = "task: question answering | query: ";
    for (text, prefix) in [
        ("add two numbers", code),
        ("where are the docs for setup", docs),
        ("README", docs),
        ("the setup guide", docs),
        ("guide me through setup", code),
        ("docs for the unit tests", code),
        ("Docs", docs),
        ("user guide?", docs),
    ] {
        assert_eq!(gemma2_query(text), format!("{prefix}{text}"), "{text}");
    }
}

/// `gemma2Document` answers, from Node's function: the title is the
/// project's folder name and the file's path inside it.
#[test]
fn gemma2_document_titles_a_chunk_with_its_project_path() {
    let doc = |root: &str, file: &str| gemma2_document("fn a() {}", root, file).map_err(|e| e.to_string());
    assert_eq!(doc("/w/repo", "/w/repo/src/a.ts").unwrap(), "title: repo/src/a.ts | text: fn a() {}");
    assert_eq!(doc("/w/repo/", "src/deep/b.py").unwrap(), "title: repo/src/deep/b.py | text: fn a() {}");
    assert_eq!(doc("/w/repo", "/w/repo/./x/../README.md").unwrap(), "title: repo/README.md | text: fn a() {}");
    let outside = "Gemma document must belong to its project";
    assert_eq!(doc("/w/repo", "/w/other/a.ts").unwrap_err(), outside);
    assert_eq!(doc("/w/repo", "/w/repo").unwrap_err(), outside);
    assert_eq!(doc("/w/repo", "/w").unwrap_err(), outside);
    assert_eq!(doc("/w/repo", "/w/repo-two/a.ts").unwrap_err(), outside);
}
