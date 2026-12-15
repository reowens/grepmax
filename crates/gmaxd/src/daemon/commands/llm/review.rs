//! `reviewCommit` (`src/lib/llm/review.ts`): a commit's diff with graph
//! context and a risk table, sent once to the local model, its JSON
//! findings parsed and added to the project's review report.

use super::config::LlmConfig;
use super::diff::{self, CommitInfo};
use super::{http, js, report, risk, tools};
use crate::store::Store;
use anyhow::{Result, anyhow, bail};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const CONTEXT_CHAR_BUDGET: usize = 12_000;
const CONTEXT_TIMEOUT: Duration = Duration::from_millis(15_000);
/// The `openai` client's defaults: 10 minutes a request, 2 retries.
const CHAT_TIMEOUT: Duration = Duration::from_millis(600_000);
const MAX_RETRIES: u32 = 2;

#[derive(Debug, PartialEq)]
pub struct ReviewResult {
    pub commit: String,
    pub finding_count: usize,
    pub duration: f64,
    pub clean: bool,
}

fn block<T>(f: impl FnOnce() -> T) -> T {
    tokio::task::block_in_place(f)
}

pub async fn review_commit(
    store: Option<&Store>,
    home: &Path,
    config: &LlmConfig,
    commit_ref: &str,
    root: &str,
) -> Result<ReviewResult> {
    let context = match store {
        Some(store) => Context::Store(store),
        None => Context::Unopened,
    };
    review_commit_traced(context, home, config, commit_ref, root, false).await
}

/// Where the review's graph context comes from.
pub enum Context<'a> {
    Store(&'a Store),
    /// The store did not open: every tool fails, so nothing is gathered.
    Unopened,
    /// `new Searcher(vectorDb)` threw this (a quarantined host's pool): its
    /// `[pool]` line, and the review goes on without context.
    PoolDenied(String),
    /// Node's `VectorDB` over this store directory, as the CLI and the MCP
    /// server run it: `new Searcher` spawns the process's pool, and the
    /// store opens at the first lookup, creating a missing table.
    Cli(&'a str),
}

/// The store a `Cli` context opened: closed and its lease released when the
/// gathering ends, or when a cancelled review is dropped first.
struct Opened(Option<(Store, crate::lease::StoreLease)>);

impl Drop for Opened {
    fn drop(&mut self) {
        if let Some((store, mut lease)) = self.0.take() {
            drop(store);
            let _ = lease.release();
        }
    }
}

/// `reviewCommit({ commitRef, projectRoot, verbose })`: with `verbose`, the
/// `[review]` trace on stderr.
pub async fn review_commit_traced(
    context: Context<'_>,
    home: &Path,
    config: &LlmConfig,
    commit_ref: &str,
    root: &str,
    verbose: bool,
) -> Result<ReviewResult> {
    let trace = |line: &str| {
        if verbose {
            crate::cli::out::stderr(&format!("[review] {line}\n"));
        }
    };
    let wall_start = Instant::now();
    let Some(diff_text) = block(|| diff::extract_diff(commit_ref, root)) else {
        trace("empty diff, skipping");
        return Ok(ReviewResult { commit: commit_ref.into(), finding_count: 0, duration: 0.0, clean: true });
    };
    let info = block(|| diff::read_commit_info(commit_ref, root))?;
    trace(&format!("{} — {}", info.short, info.message));
    let changed_files = block(|| diff::extract_changed_files(commit_ref, root));
    let symbols = diff::extract_symbols(&diff_text);
    let languages = diff::detect_languages(&changed_files);
    trace(&format!("files: {}, symbols: {}, langs: {}", changed_files.len(), symbols.len(), languages.join(", ")));

    // ensureProjectPaths makes the centralized folders.
    let _ = std::fs::create_dir_all(home.join("lancedb"));
    let _ = std::fs::create_dir_all(home.join("cache"));
    let (mut context_text, mut risk_text) = (String::new(), String::new());
    let (mut opened, mut fresh, mut failed) = (Opened(None), false, false);
    let context = match context {
        Context::Cli(lancedb) => {
            crate::cli::embed_local::spawn_pool();
            // Peek, impact (dependents and tests) and the risk's 3 lookups
            // per symbol, related per file, all started before any finishes.
            // On a missing table each of them creates it and all but one
            // create fail, so no tool answers and each risk lookup keeps its
            // default.
            let lookups = 6 * symbols.len() + changed_files.len();
            // A store that does not open fails them all at once.
            if lookups > 0 {
                let table = crate::cli::admin::review::has_table(lancedb).await;
                fresh = lookups > 1 && matches!(table, Ok(false));
                if table.is_ok() {
                    opened.0 = crate::cli::admin::review::open_on_first_lookup(lancedb, lookups).await.ok();
                }
                failed = opened.0.is_none();
            }
            match &opened.0 {
                Some((store, _)) => Context::Store(store),
                None => Context::Unopened,
            }
        }
        other => other,
    };
    let gathered = match context {
        Context::Store(store) => {
            let context = async {
                if fresh { Kept::default() } else { gather(&symbols, &changed_files, store, root).await }
            };
            let (gathered, inputs) = futures::join!(context, risk::gather_risk_inputs(commit_ref, root, store));
            let rows = risk::compute_risk_table(inputs);
            if !rows.is_empty() {
                risk_text = risk::format_risk_table(&rows, false);
            }
            Some(gathered)
        }
        Context::Unopened | Context::Cli(_) => {
            // Each risk lookup over a store that failed to open keeps its
            // defaults.
            if failed {
                let rows = risk::compute_risk_table(block(|| risk::unopened_risk_inputs(commit_ref, root)));
                if !rows.is_empty() {
                    risk_text = risk::format_risk_table(&rows, false);
                }
            }
            Some(Kept::default())
        }
        Context::PoolDenied(denied) => {
            crate::cli::out::stderr(&format!("[pool] {denied}\n"));
            trace(&format!("context gathering failed: {denied}"));
            None
        }
    };
    if let Some(kept) = gathered {
        if kept.timed_out {
            trace("context gathering timed out");
        } else {
            context_text = kept.assemble();
        }
        trace(&format!("context: {} peek, {} impact, {} related", kept.peeks.len(), kept.impacts.len(), kept.related.len()));
    }
    drop(opened);

    let system = build_system_prompt(&languages);
    let user = build_user_prompt(&info, &diff_text, &symbols, &context_text, &risk_text);
    config.check_remote().await?;
    trace("calling LLM...");
    let content = match chat_content(config, &system, &user).await {
        Ok(c) => c,
        Err(e) => {
            trace(&format!("LLM call failed: {e}"));
            return Err(e);
        }
    };
    if !js::truthy(content.as_ref()) {
        trace("empty LLM response");
    }
    let (findings, summary) = parse_findings(&content_text_of(content)?)?;
    let duration = js_round_secs(wall_start.elapsed());
    let count = findings.len();
    trace(&format!("{count} finding(s) in {}s", js::number_string(duration)));
    let mut entry = Map::new();
    entry.insert("commit".into(), json!(info.short));
    entry.insert("message".into(), json!(info.message));
    entry.insert("timestamp".into(), json!(crate::generation::registry::iso_now()));
    entry.insert("duration_seconds".into(), js::json_number(duration));
    entry.insert("findings".into(), Value::Array(findings));
    entry.insert("summary".into(), json!(summary));
    entry.insert("clean".into(), json!(count == 0));
    report::append_review(home, root, Value::Object(entry));
    Ok(ReviewResult { commit: info.short, finding_count: count, duration, clean: count == 0 })
}

/// `Math.round(ms / 1000)`.
fn js_round_secs(d: Duration) -> f64 {
    let x = d.as_millis() as f64 / 1000.0;
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

/// `gatherContext`: peek and impact for each symbol and related for each
/// file, all at once, settled; `timed_out` when the 15 s
/// passed first, which keeps nothing.
async fn gather(symbols: &[String], changed_files: &[String], store: &Store, root: &str) -> Kept {
    let mut calls: Vec<(&'static str, &'static str, Map<String, Value>)> = Vec::new();
    for s in symbols {
        calls.push(("peek", "peek", Map::from_iter([("symbol".to_string(), json!(s))])));
    }
    for s in symbols {
        calls.push(("impact", "impact", Map::from_iter([("target".to_string(), json!(s)), ("depth".to_string(), json!(2))])));
    }
    for f in changed_files {
        calls.push(("related", "related", Map::from_iter([("file".to_string(), json!(f))])));
    }
    let all = futures::future::join_all(calls.iter().map(|(kind, tool, args)| async move {
        (*kind, tools::execute_tool(tool, args, store, root).await)
    }));
    match tokio::time::timeout(CONTEXT_TIMEOUT, all).await {
        Ok(settled) => Kept::from(&settled),
        Err(_) => Kept { timed_out: true, ..Default::default() },
    }
}

/// The tool results `gatherContext` keeps, by kind.
#[derive(Default)]
pub(super) struct Kept {
    peeks: Vec<String>,
    impacts: Vec<String>,
    related: Vec<String>,
    timed_out: bool,
}

impl Kept {
    pub(super) fn from(settled: &[(&str, String)]) -> Kept {
        let mut kept = Kept::default();
        for (kind, result) in settled {
            if result.starts_with('(')
                && (result.contains("not found") || result.contains("error") || result.contains("not indexed") || result.contains("none"))
            {
                continue;
            }
            match *kind {
                "peek" => kept.peeks.push(result.clone()),
                "impact" => kept.impacts.push(result.clone()),
                _ => kept.related.push(result.clone()),
            }
        }
        kept
    }

    /// The kept results in sections, within the character budget.
    pub(super) fn assemble(&self) -> String {
        let mut chars = 0;
        let mut sections: Vec<String> = Vec::new();
        if !self.peeks.is_empty() {
            let s = format!("### Callers & Dependents\n{}\n", self.peeks.join("\n"));
            chars += s.encode_utf16().count();
            sections.push(s);
        }
        if !self.impacts.is_empty() && chars < CONTEXT_CHAR_BUDGET {
            let s = format!("### Impact Analysis\n{}\n", self.impacts.join("\n"));
            chars += s.encode_utf16().count();
            sections.push(s);
        }
        if !self.related.is_empty() && chars < CONTEXT_CHAR_BUDGET {
            sections.push(format!("### Related Files\n{}\n", self.related.join("\n")));
        }
        sections.join("\n")
    }
}

pub fn build_system_prompt(languages: &[String]) -> String {
    let has = |l: &str| languages.iter().any(|x| x == l);
    let mut prompt = String::from(
        r#"You are Sentinel, a senior code reviewer analyzing git commits. You review diffs alongside codebase context (call graphs, dependents, related files) provided by a semantic search tool.

Your job is to find issues that could cause bugs, crashes, security vulnerabilities, or breaking changes at runtime. You are not a linter — ignore style, formatting, naming conventions, and minor nitpicks.

Focus on:
- Changes that break callers or dependents (evidence provided)
- Logic errors, off-by-one, incorrect conditions
- Missing error handling that could crash at runtime
- Security issues: injection, auth bypass, secrets, unsafe input
- State mutations with unprotected concurrent access
- Resource leaks: unclosed connections, missing cleanup
- API contract violations: return type changes, removed fields, changed semantics

Do not flag:
- Style or formatting
- Missing comments or documentation
- Test coverage
- Performance unless it's a clear regression (N+1, unbounded loop)
- Things the compiler/type system already catches"#,
    );
    if has("typescript") {
        prompt.push_str(
            r#"

## TypeScript Checks
- Missing `await` on async calls
- `any` type hiding real type errors
- Non-exhaustive switch on discriminated unions
- Promise fire-and-forget without error handling
- Optional chaining masking bugs where value should never be null"#,
        );
    }
    if has("swift") {
        prompt.push_str(
            r#"

## Swift Checks
- Force unwraps (`!`) outside test files
- Missing `[weak self]` in escaping closures
- Missing `@MainActor` on UI state mutations
- `try!` or `try?` silently swallowing errors
- Sendable violations in concurrent code"#,
        );
    }
    if has("kotlin") {
        prompt.push_str(
            r#"

## Kotlin Checks
- Coroutine scope leaks (GlobalScope, unstructured)
- Missing null checks on Java interop boundaries
- Fragment lifecycle violations
- Hardcoded strings that should be resources"#,
        );
    }
    prompt.push_str(
        r#"

## Thinking

Before issuing your verdict, reason through:
1. What changed in this diff?
2. What is the blast radius? (use the provided caller/dependent evidence)
3. Could this break something at runtime that the compiler won't catch?
4. Is there a security implication?

## Output Format

Respond with ONLY valid JSON. No markdown, no explanation outside the JSON.

If no issues found:
{"findings": [], "summary": "Clean commit — no runtime risks identified."}

If issues found:
{
  "findings": [
    {
      "file": "path/to/file.ts",
      "line": 42,
      "severity": "error|warning",
      "category": "breaking_change|logic_error|security|resource_leak|concurrency|missing_error_handling",
      "symbol": "functionName",
      "message": "Brief description of the issue",
      "evidence": ["CallerA.swift:34 still expects Optional<User>"],
      "suggestion": "One-line fix suggestion"
    }
  ],
  "summary": "Brief summary of all findings."
}

Severity guide:
- error: will break at runtime, security vulnerability, data loss
- warning: could break under certain conditions, smells risky

Be concise. One sentence per message. Evidence from the codebase context, not speculation."#,
    );
    prompt
}

pub fn build_user_prompt(info: &CommitInfo, diff: &str, symbols: &[String], context: &str, risk: &str) -> String {
    let mut prompt = format!("## Commit\n{} — {}\n\n## Diff\n{diff}\n\n## Codebase Context\n", info.short, info.message);
    if !symbols.is_empty() {
        prompt.push_str(&format!("### Changed Symbols\n{}\n\n", symbols.join("\n")));
    }
    if !risk.is_empty() {
        prompt.push_str(&format!("### {risk}\n\n"));
    }
    prompt.push_str(context);
    prompt.push_str(
        "\nReview this commit. Think through the blast radius using the provided context, then output your findings as JSON.",
    );
    prompt
}

/// The single chat call: `{ model, messages, max_tokens, temperature: 0 }`,
/// answering `choices[0].message.content` as the model sent it.
async fn chat_content(config: &LlmConfig, system: &str, user: &str) -> Result<Option<Value>> {
    let mut body = Map::new();
    body.insert("model".into(), json!(config.model_name()));
    body.insert("messages".into(), json!([{"role": "system", "content": system}, {"role": "user", "content": user}]));
    body.insert("max_tokens".into(), js::json_number(config.max_tokens));
    body.insert("temperature".into(), json!(0));
    let v = api(config, "POST", "/chat/completions", Some(&Value::Object(body))).await?;
    Ok(v.get("choices").and_then(|c| c.get(0)).and_then(|c| c.get("message")).and_then(|m| m.get("content")).cloned())
}

/// `content ?? ""`, any falsy content as "", then `parseFindings`'
/// `text.replace`, which only a string has.
fn content_text_of(content: Option<Value>) -> Result<String> {
    match content {
        c if !js::truthy(c.as_ref()) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s),
        _ => Err(anyhow!("text.replace is not a function")),
    }
}

/// One `openai` client call to the local server (`client.models.list()`,
/// `client.chat.completions.create(body)`): `body` sent as JSON, retried as
/// the client retries, the parsed answer of a 2xx. `path` extends the
/// base: `/v1` locally, `GMAX_LLM_URL`'s path for a remote server.
pub async fn api(config: &LlmConfig, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
    let path = &format!("{}{path}", config.base_path());
    let payload = body.map(serde_json::to_vec).transpose()?;
    let mut headers = vec![("Accept", "application/json")];
    if payload.is_some() {
        headers.push(("Content-Type", "application/json"));
    }
    headers.push(("Authorization", "Bearer local"));
    let mut retries_left = MAX_RETRIES;
    loop {
        let res = match &config.remote {
            Some(remote) => remote.request(method, path, &headers, payload.as_deref(), CHAT_TIMEOUT).await,
            None => http::request(&config.address(), method, path, &headers, payload.as_deref(), CHAT_TIMEOUT).await,
        };
        let (retry, err, after) = match res {
            // A timed-out chat already waited CHAT_TIMEOUT; sending it again
            // only multiplies the wait, so only a connection error retries.
            Err(e) if e.to_string() == "Request timed out." => (false, anyhow!("Request timed out."), None),
            Err(_) => (true, anyhow!("Connection error."), None),
            Ok(r) if (200..300).contains(&r.status) => return Ok(serde_json::from_slice(&r.body)?),
            Ok(r) => {
                let should = match r.header("x-should-retry") {
                    Some("true") => true,
                    Some("false") => false,
                    _ => matches!(r.status, 408 | 409 | 429) || r.status >= 500,
                };
                let after = retry_after_ms(&r);
                (should, anyhow!(api_error_message(r.status, &r.body)), after)
            }
        };
        if !retry || retries_left == 0 {
            return Err(err);
        }
        let wait = after.unwrap_or_else(|| default_retry_ms(retries_left));
        tokio::time::sleep(Duration::from_millis(wait as u64)).await;
        retries_left -= 1;
    }
}

/// `retry-after-ms`, else `retry-after` in seconds, if 0 to 60 s.
fn retry_after_ms(r: &http::Response) -> Option<f64> {
    let ms = r
        .header("retry-after-ms")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .or_else(|| r.header("retry-after").and_then(|v| v.trim().parse::<f64>().ok()).map(|s| s * 1000.0))?;
    (ms.is_finite() && (0.0..=60_000.0).contains(&ms)).then_some(ms)
}

/// `calculateDefaultRetryTimeoutMillis`: 0.5 s doubling to at most 8 s,
/// less up to 25% jitter.
fn default_retry_ms(retries_left: u32) -> f64 {
    let n = MAX_RETRIES - retries_left;
    let secs = (0.5 * 2f64.powi(n as i32)).min(8.0);
    let jitter = 1.0 - (f64::from(uuid::Uuid::new_v4().as_bytes()[0]) / 256.0) * 0.25;
    secs * jitter * 1000.0
}

/// `APIError.makeMessage(status, body.error, …)`.
fn api_error_message(status: u16, body: &[u8]) -> String {
    let parsed: Option<Value> = serde_json::from_slice(body).ok();
    let error = parsed.as_ref().and_then(|v| v.get("error")).filter(|e| js::truthy(Some(e)));
    let msg = match error {
        Some(e) => match e.get("message").filter(|m| js::truthy(Some(m))) {
            Some(Value::String(s)) => s.clone(),
            Some(m) => m.to_string(),
            None => e.to_string(),
        },
        None => {
            let text = String::from_utf8_lossy(body).into_owned();
            if text.is_empty() { return format!("{status} status code (no body)") } else { text }
        }
    };
    format!("{status} {msg}")
}

static THINK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<think(?:ing)?>[\s\S]*?</think(?:ing)?>").unwrap());
static FENCE_OPEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^```json[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]*\n?").unwrap()
});
static FENCE_CLOSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\n?```[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]*$").unwrap()
});

pub fn strip_think_tags(text: &str) -> String {
    js::trim(&THINK_RE.replace_all(text, "")).to_string()
}

/// `parseFindings`: the JSON as given, else between the first `{` and the
/// last `}`; anything else is an error.
pub fn parse_findings(content: &str) -> Result<(Vec<Value>, String)> {
    if content.is_empty() {
        bail!("Review inference returned empty output");
    }
    let stripped = strip_think_tags(content);
    let opened = FENCE_OPEN.replace(&stripped, "").into_owned();
    let cleaned = FENCE_CLOSE.replace(&opened, "").into_owned();
    if let Some(found) = try_parse(&cleaned) {
        return Ok(found);
    }
    // `indexOf` and `lastIndexOf` in UTF-16 units; `{` and `}` are 1 byte, so
    // byte offsets slice the same text.
    if let (Some(first), Some(last)) = (cleaned.find('{'), cleaned.rfind('}'))
        && last > first
        && let Some(found) = try_parse(&cleaned[first..=last])
    {
        return Ok(found);
    }
    bail!("Review inference returned invalid findings JSON")
}

/// One `try` block of `parseFindings`: `None` where Node's catch swallows.
fn try_parse(text: &str) -> Option<(Vec<Value>, String)> {
    let parsed: Value = serde_json::from_str(text).ok()?;
    let Some(Value::Array(raw)) = parsed.get("findings") else { return None };
    let findings = validate_findings(raw).ok()?;
    let summary = parsed.get("summary");
    let summary = if js::truthy(summary) { js::string(summary) } else { "No summary.".into() };
    Some((findings, summary))
}

pub fn validate_findings(raw: &[Value]) -> Result<Vec<Value>> {
    let mut findings = Vec::new();
    for item in raw {
        // An array is an object to `typeof`; it has no `file`, so it is
        // skipped all the same.
        let Some(f) = item.as_object() else { continue };
        if !js::truthy(f.get("file")) || !js::truthy(f.get("message")) {
            continue;
        }
        let line = js::number(f.get("line"));
        let line = if line == 0.0 || line.is_nan() { 0.0 } else { line };
        let or = |key: &str, fallback: &str| {
            let v = f.get(key);
            if js::truthy(v) { js::string(v) } else { fallback.to_string() }
        };
        let evidence: Vec<Value> = match f.get("evidence") {
            Some(Value::Array(a)) => a.iter().map(|e| json!(js::string(Some(e)))).collect(),
            _ => vec![],
        };
        let mut m = Map::new();
        m.insert("file".into(), json!(js::string(f.get("file"))));
        m.insert("line".into(), js::json_number(line));
        m.insert(
            "severity".into(),
            json!(if f.get("severity") == Some(&Value::String("error".into())) { "error" } else { "warning" }),
        );
        m.insert("category".into(), json!(or("category", "logic_error")));
        m.insert("symbol".into(), json!(or("symbol", "")));
        m.insert("message".into(), json!(js::string(f.get("message"))));
        m.insert("evidence".into(), Value::Array(evidence));
        m.insert("suggestion".into(), json!(or("suggestion", "")));
        findings.push(Value::Object(m));
    }
    if !raw.is_empty() && findings.is_empty() {
        bail!("Review inference returned no valid findings");
    }
    Ok(findings)
}
