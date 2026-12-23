//! The review's pure steps against Node's answers on the same inputs
//! (`check/llm/node-expected.json`, written by `check/llm/node-expected.ts`),
//! and the model server's config, status and refusals with no model.

use super::config::{LlmConfig, from_env};
use super::diff::{self, CommitInfo};
use super::risk::{self, RiskInput};
use super::{report, review, server::LlmServer};
use serde_json::{Value, json};

fn expected() -> Value {
    serde_json::from_str(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/check/llm/node-expected.json"))).unwrap()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect()
}

/// serde_json refuses a number past f64's range, where `JSON.parse` reads
/// Infinity; the case falls to "invalid findings JSON" in gmaxd.
const KNOWN_PARSE_DIFFERENCES: &[&str] = &[r#"{"findings":[{"file":"f","message":"m","line":1e400}]}"#];

#[test]
fn system_prompts_equal_node() {
    for case in expected()["systemPrompts"].as_array().unwrap() {
        assert_eq!(review::build_system_prompt(&strings(&case["langs"])), case["prompt"].as_str().unwrap(), "{}", case["langs"]);
    }
}

#[test]
fn user_prompts_equal_node() {
    for case in expected()["userPrompts"].as_array().unwrap() {
        let i = &case["info"];
        let info = CommitInfo {
            hash: i["hash"].as_str().unwrap().into(),
            short: i["short"].as_str().unwrap().into(),
            message: i["message"].as_str().unwrap().into(),
            author: i["author"].as_str().unwrap().into(),
            date: i["date"].as_str().unwrap().into(),
        };
        let got = review::build_user_prompt(
            &info,
            case["diff"].as_str().unwrap(),
            &strings(&case["symbols"]),
            case["context"].as_str().unwrap(),
            case["risk"].as_str().unwrap(),
        );
        assert_eq!(got, case["prompt"].as_str().unwrap());
    }
}

#[test]
fn parse_findings_equals_node() {
    let mut checked = 0;
    for case in expected()["parse"].as_array().unwrap() {
        let content = case["content"].as_str().unwrap();
        let got = match review::parse_findings(content) {
            Ok((findings, summary)) => json!({"result": {"findings": findings, "summary": summary}}),
            Err(e) => json!({"error": e.to_string()}),
        };
        let want = match case.get("error") {
            Some(e) => json!({"error": e}),
            None => json!({"result": case["result"]}),
        };
        if KNOWN_PARSE_DIFFERENCES.contains(&content) {
            assert_eq!(got, json!({"error": "Review inference returned invalid findings JSON"}));
            assert_ne!(got, want);
            continue;
        }
        assert_eq!(got, want, "content {content:?}");
        checked += 1;
    }
    assert!(checked >= 14);
}

#[test]
fn symbols_and_languages_equal_node() {
    let e = expected();
    for case in e["symbols"].as_array().unwrap() {
        assert_eq!(diff::extract_symbols(case["diff"].as_str().unwrap()), strings(&case["symbols"]));
    }
    for case in e["languages"].as_array().unwrap() {
        assert_eq!(diff::detect_languages(&strings(&case["files"])), strings(&case["languages"]));
    }
}

#[test]
fn risk_table_equals_node() {
    let e = &expected()["risk"];
    let inputs: Vec<RiskInput> = e["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| RiskInput {
            symbol: r["symbol"].as_str().unwrap().into(),
            file: r["file"].as_str().unwrap().into(),
            line: r["line"].as_f64().unwrap(),
            caller_count: r["callerCount"].as_u64().unwrap() as usize,
            has_tests: r["hasTests"].as_bool().unwrap(),
            churn: r["churn"].as_f64().unwrap(),
        })
        .collect();
    let rows = risk::compute_risk_table(inputs);
    let order: Vec<&str> = rows.iter().map(|r| r.input.symbol.as_str()).collect();
    let want: Vec<&str> = e["rows"].as_array().unwrap().iter().map(|r| r["symbol"].as_str().unwrap()).collect();
    assert_eq!(order, want);
    for (r, w) in rows.iter().zip(e["rows"].as_array().unwrap()) {
        assert_eq!(r.score, w["score"].as_f64().unwrap());
    }
    assert_eq!(risk::format_risk_table(&rows, false), e["human"].as_str().unwrap());
    assert_eq!(risk::format_risk_table(&rows, true), e["agent"].as_str().unwrap());
    assert_eq!(risk::format_risk_table(&[], false), e["empty"][0].as_str().unwrap());
    assert_eq!(risk::format_risk_table(&[], true), e["empty"][1].as_str().unwrap());
}

#[test]
fn context_sections_follow_the_budget_and_skip_failures() {
    let big = "x".repeat(12_001);
    let settled = vec![
        ("peek", big.clone()),
        ("peek", "(not found)".to_string()),
        ("impact", "dep: a\t1".to_string()),
        ("related", "(none)".to_string()),
        ("related", "(file not indexed)".to_string()),
    ];
    assert_eq!(review::Kept::from(&settled).assemble(), format!("### Callers & Dependents\n{big}\n"));
    let small = vec![("impact", "dep: a\t1".to_string()), ("related", "rev: b\t2".to_string()), ("peek", "p".to_string())];
    assert_eq!(
        review::Kept::from(&small).assemble(),
        "### Callers & Dependents\np\n\n### Impact Analysis\ndep: a\t1\n\n### Related Files\nrev: b\t2\n"
    );
}

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let owned: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |k| owned.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone())
}

#[test]
fn config_reads_env_as_node() {
    let c = from_env(&env(&[])).unwrap();
    assert_eq!((c.host.as_str(), c.port, c.ctx_size, c.max_tokens), ("127.0.0.1", 8079.0, 16384.0, 8192.0));
    assert_eq!(c.reasoning_format, "deepseek");
    assert_eq!(c.model_name(), "Qwen3.5-35B-A3B-Q4_K_M");
    let c = from_env(&env(&[("GMAX_LLM_HOST", "localhost"), ("GMAX_LLM_PORT", " 12ab"), ("GMAX_LLM_NGL", "0"), ("GMAX_LLM_REASONING_FORMAT", "")]))
        .unwrap();
    assert_eq!((c.host.as_str(), c.port, c.ngl, c.reasoning_format.as_str()), ("127.0.0.1", 12.0, 99.0, ""));
    assert_eq!(from_env(&env(&[("GMAX_LLM_HOST", "::1")])).unwrap().address(), "[::1]:8079");
    for bad in ["10.0.0.1", "127.0.0.01", "0.0.0.0", "example.com", "127.1"] {
        let err = from_env(&env(&[("GMAX_LLM_HOST", bad)])).unwrap_err().to_string();
        assert_eq!(err, "gmax is local-only: GMAX_LLM_HOST must be a loopback address", "{bad}");
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("gmaxd-llm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn off_config(home: &std::path::Path) -> LlmConfig {
    let model = home.join("no-model.gguf").to_string_lossy().into_owned();
    let binary = home.join("no-llama-server").to_string_lossy().into_owned();
    from_env(&env(&[("GMAX_LLM_MODEL", &model), ("GMAX_LLM_BINARY", &binary), ("GMAX_LLM_PORT", "9")])).unwrap()
}

/// The fixtures' case: no `llmEnabled`, nothing on port 9, no model.
#[tokio::test]
async fn status_start_stop_with_the_llm_off() {
    let home = scratch("off");
    let llm = LlmServer::with_config(off_config(&home), home.clone());
    let status = Value::Object(llm.status());
    assert_eq!(
        status,
        json!({"running": false, "pid": null, "port": 9, "model": home.join("no-model.gguf").to_string_lossy(), "uptime": 0})
    );
    assert_eq!(llm.start().await.unwrap_err().to_string(), "LLM is disabled. Run `gmax llm on` to enable.");
    assert_eq!(llm.ensure().await.unwrap_err().to_string(), "LLM is disabled. Run `gmax llm on` to enable.");
    llm.stop().await;
    // On, still no binary: refused before anything is spawned.
    std::fs::write(home.join("config.json"), r#"{"llmEnabled": true}"#).unwrap();
    let err = llm.start().await.unwrap_err().to_string();
    assert!(err.starts_with("llama-server binary not found: \""), "{err}");
    // A stale pid file is cleared by stop.
    std::fs::write(home.join("llm-server.pid"), "999999999").unwrap();
    llm.stop().await;
    assert!(!home.join("llm-server.pid").exists());
}

#[test]
fn report_appends_and_recounts() {
    let home = scratch("report");
    let root = "/tmp/some/project";
    let path = report::report_path(&home, root);
    assert_eq!(path.file_name().unwrap().to_string_lossy(), "review-ff952f6a6f554ce9.json");
    let finding = |sev: &str| json!({"file": "a", "line": 1, "severity": sev, "category": "logic_error", "symbol": "", "message": "m", "evidence": [], "suggestion": ""});
    report::append_review(&home, root, json!({"commit": "a", "findings": [finding("error"), finding("warning")]}));
    report::append_review(&home, root, json!({"commit": "b", "findings": []}));
    let r: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(r["summary"], json!({"commits_reviewed": 2, "total_findings": 2, "errors": 1, "warnings": 1}));
    assert_eq!(r["reviews"].as_array().unwrap().len(), 2);
}

/// `summarize` waits for its project's lock, then runs as a shared
/// `summarize-project` operation; no store answers Node's not-ready line.
#[tokio::test]
async fn summarize_takes_the_project_lock_and_a_shared_operation() {
    use crate::daemon::commands::indexing::ops;
    let root = "/tmp/r6-3d/summarize-lock";
    let held = ops::project_lock(root).await;
    let waiting = tokio::spawn(super::summarize_done(root, || true));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!waiting.is_finished());
    // Another project's summarize is not held up.
    assert_eq!(super::summarize_done("/tmp/r6-3d/other", || true).await, json!({"ok": true, "summarized": 0, "remaining": 0}));
    drop(held);
    assert_eq!(waiting.await.unwrap(), json!({"ok": true, "summarized": 0, "remaining": 0}));
    assert!(!ops::any_active(&["summarize-project"]));
    assert_eq!(super::summarize_done(root, || false).await, json!({"ok": false, "error": "daemon resources not ready"}));
}

#[test]
fn url_unset_leaves_the_local_settings() {
    let c = from_env(&env(&[])).unwrap();
    assert_eq!(c.remote, None);
    assert_eq!((c.address().as_str(), c.base_path()), ("127.0.0.1:8079", "/v1"));
}

#[test]
fn url_sends_the_model_as_given_to_its_base() {
    let c = from_env(&env(&[("GMAX_LLM_URL", "http://server.example.ts.net:11434/v1/"), ("GMAX_LLM_MODEL", "gemma4:26b")])).unwrap();
    assert_eq!(c.model_name(), "gemma4:26b");
    assert_eq!((c.address().as_str(), c.base_path()), ("server.example.ts.net:11434", "/v1"));
    assert_eq!(c.remote.unwrap().base, "http://server.example.ts.net:11434/v1");
    let err = from_env(&env(&[("GMAX_LLM_URL", "http://10.0.0.5:11434/v1")])).unwrap_err().to_string();
    assert_eq!(err, "GMAX_LLM_URL needs GMAX_LLM_MODEL, the model name the server lists");
    let err = from_env(&env(&[("GMAX_LLM_URL", "http://8.8.8.8/v1"), ("GMAX_LLM_MODEL", "m")])).unwrap_err().to_string();
    assert!(err.starts_with("GMAX_LLM_URL must point at a private network"), "{err}");
}

/// A loopback stand-in for the remote server: answers `/v1/models` with
/// `status`, 404 elsewhere.
async fn models_server(status: u16) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut buf = vec![0u8; 4096];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]);
            let code = if head.starts_with("GET /v1/models ") { status } else { 404 };
            let body = r#"{"object":"list","data":[{"id":"other"},{"id":"gemma4:26b"}]}"#;
            let reply = format!("HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = s.write_all(reply.as_bytes()).await;
        }
    });
    (addr, task)
}

fn remote_server(home: &std::path::Path, addr: std::net::SocketAddr) -> LlmServer {
    let url = format!("http://{addr}/v1");
    let config = from_env(&env(&[("GMAX_LLM_URL", &url), ("GMAX_LLM_MODEL", "gemma4:26b"), ("GMAX_LLM_BINARY", "/no/llama-server")])).unwrap();
    std::fs::write(home.join("config.json"), r#"{"llmEnabled": true}"#).unwrap();
    LlmServer::with_config(config, home.to_path_buf())
}

#[tokio::test]
async fn url_checks_the_remote_server_instead_of_starting_one() {
    let home = scratch("remote-up");
    let (addr, task) = models_server(200).await;
    let llm = remote_server(&home, addr);
    // The local path would refuse here: its binary does not exist.
    llm.start().await.unwrap();
    llm.ensure().await.unwrap();
    assert!(!home.join("llm-server.pid").exists());
    assert_eq!(
        Value::Object(llm.remote_status().await),
        json!({"running": true, "remote": true, "host": addr.to_string(), "model": "gemma4:26b"})
    );
    // A pid file from an earlier local server is left alone.
    std::fs::write(home.join("llm-server.pid"), "999999999").unwrap();
    llm.stop().await;
    assert!(home.join("llm-server.pid").exists());
    task.abort();
}

#[tokio::test]
async fn url_refuses_to_start_when_the_remote_server_does_not_answer() {
    let home = scratch("remote-down");
    let (addr, task) = models_server(503).await;
    let llm = remote_server(&home, addr);
    let err = llm.start().await.unwrap_err().to_string();
    assert_eq!(err, format!("the LLM server at {addr} (GMAX_LLM_URL) is not answering"));
    assert!(!js_truthy(&Value::Object(llm.remote_status().await)["running"]));
    std::fs::write(home.join("config.json"), "{}").unwrap();
    assert_eq!(llm.start().await.unwrap_err().to_string(), "LLM is disabled. Run `gmax llm on` to enable.");
    task.abort();
}

fn js_truthy(v: &Value) -> bool {
    super::js::truthy(Some(v))
}
