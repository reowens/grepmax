//! `handleInvestigate` and `investigate` (`src/lib/llm/investigate.ts`):
//! the local model answers a question in tool-call rounds, each tool run
//! here over the store this process opens (`src/lib/llm/tools.ts`;
//! `search` embeds the query in this process, as Node's `Searcher` does).
//! The assistant's messages go back to the model as it sent them.

use super::exec::{self, Exec, StoreCtx};
use super::review::{llm_unavailable, runtime};
use super::tools::{err, ok};
use crate::cli::admin::jsobj::js_parse;
use crate::cli::admin::review::{has_table, open_on_first_lookup};
use crate::cli::embed_local;
use crate::cli::home::global_root;
use crate::cli::project::ensure_project_paths;
use crate::cli::read::common::graph_work_note;
use crate::cli::read::search_format::doc_status_tag;
use crate::cli::store_access::Failure;
use crate::daemon::commands::llm::config::{LlmConfig, get_llm_config};
use crate::daemon::commands::llm::review::{api, strip_think_tags};
use crate::daemon::commands::llm::tools::{clamp_depth, execute_tool, rel};
use crate::daemon::commands::llm::js;
use crate::lease::StoreLease;
use crate::store::Store;
use crate::verbs::graph::builder::Builder;
use anyhow::{Result, anyhow, bail};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

pub(crate) const MAX_SEARCHES: usize = 3;

pub(crate) const SYSTEM_PROMPT: &str = "You are a code investigation agent. You answer questions about codebases by using tools to gather evidence, then synthesizing a clear answer.\n\nTools (use the right tool for the job):\n- search: Find symbols and files by meaning. Use short, specific queries (e.g. \"search handler\" not \"find the function that handles search requests\"). Returns filepath:line symbol [ROLE] — snippet.\n- peek: BEST FIRST TOOL after finding a symbol. Shows signature + callers + callees in one call. Use this to understand a symbol quickly.\n- trace: Full call graph — all callers and callees with locations. Use when peek isn't detailed enough.\n- impact: What depends on this symbol/file? Use when the question is about change effects or breakage.\n- related: Files coupled by shared symbols. Use when the question is about file relationships.\n\nStrategy:\n1. Search once or twice to find the right symbol names and file locations.\n2. IMMEDIATELY switch to peek/trace/impact once you have a symbol name. Do NOT keep searching for the same thing with different queries.\n3. Use impact when the question involves \"what would break\" or \"what depends on\".\n4. Answer as soon as you have enough evidence. You do not need to use all rounds.\n\nRules:\n- Never call search more than 3 times total. After 2 searches you should have symbol names — use peek/trace/impact from there.\n- If a tool returns \"(not found)\" or \"(no results)\", try a slightly different symbol name, not a longer description.\n- Cite specific files, line numbers, and symbol names in your answer.\n- If you cannot find the answer, say so. Do not hallucinate.\n- Be concise — 2-5 paragraphs maximum.";

pub(crate) const FORCE_FINAL_MESSAGE: &str = "You have used all available tool rounds. Synthesize your final answer now from the evidence gathered.";

/// `TOOLS`, in the order and shape the request carries them.
static TOOLS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(r#"[{"type":"function","function":{"name":"search","description":"Semantic code search — finds code by meaning. Returns filepath:line symbol [ROLE] — snippet.","parameters":{"type":"object","properties":{"query":{"type":"string","description":"Natural language search query"},"max_count":{"type":"integer","description":"Max results (default 5)"},"lang":{"type":"string","description":"Filter by extension (e.g. 'ts', 'py')"},"file":{"type":"string","description":"Filter to files matching this name"}},"required":["query"]}}},{"type":"function","function":{"name":"trace","description":"Full call graph — all callers (<-) and callees (->) with locations.","parameters":{"type":"object","properties":{"symbol":{"type":"string","description":"Symbol name to trace"},"depth":{"type":"integer","description":"Caller depth 1-3 (default 1)"}},"required":["symbol"]}}},{"type":"function","function":{"name":"peek","description":"Compact symbol overview — signature, callers, and callees.","parameters":{"type":"object","properties":{"symbol":{"type":"string","description":"Symbol name to peek at"},"depth":{"type":"integer","description":"Caller depth 1-3 (default 1)"}},"required":["symbol"]}}},{"type":"function","function":{"name":"impact","description":"Change impact — files that depend on this symbol/file, and affected tests.","parameters":{"type":"object","properties":{"target":{"type":"string","description":"Symbol name or file path"},"depth":{"type":"integer","description":"Traversal depth 1-3 (default 1)"}},"required":["target"]}}},{"type":"function","function":{"name":"related","description":"Find files related by shared symbol references.","parameters":{"type":"object","properties":{"file":{"type":"string","description":"File path relative to project root"}},"required":["file"]}}}]"#)
        .expect("TOOLS is JSON")
});

/// JavaScript's `\s`.
const JS_SPACE: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// `looksLikeRawToolCall`'s `/<tool_call\b|<\/?function[=\s>]|<parameter[=\s>]/i`.
static RAW_TOOL_CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i)<tool_call(?-u:\b)|</?function[={JS_SPACE}>]|<parameter[={JS_SPACE}>]")).expect("tool-call pattern")
});

/// `toolCallLeakHint(modelName)`.
fn tool_call_leak_hint(model: &str) -> String {
    format!(
        "The investigate tool needs a model that emits structured tool calls, but \"{model}\" returned raw tool-call markup instead. This is a known llama.cpp limitation for Qwen-XML tool-calling models — switch GMAX_LLM_MODEL to a Hermes-JSON tool-calling model (e.g. Qwen3-30B-A3B-Instruct-2507), or use review_commit / the gmax CLI search tools for this question."
    )
}

/// `finalizeAnswer(content, modelName)`.
pub(crate) fn finalize_answer(content: Option<&Value>, model: &str) -> String {
    let text = if js::truthy(content) { js::string(content) } else { String::new() };
    if !text.is_empty() && RAW_TOOL_CALL.is_match(&text) {
        return tool_call_leak_hint(model);
    }
    let stripped = strip_think_tags(&text);
    if stripped.is_empty() { "(no response)".into() } else { stripped }
}

/// `handleInvestigate`.
pub fn investigate(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    let question = if js::truthy(args.get("question")) { js::string(args.get("question")) } else { String::new() };
    if question.is_empty() {
        return Ok(err("Missing required parameter: question"));
    }
    let rounds = js::number(args.get("max_rounds"));
    let max_rounds = (if rounds == 0.0 || rounds.is_nan() { 10.0 } else { rounds }).clamp(1.0, 15.0);
    exec::check_cancellation()?;
    if let Some(refusal) = llm_unavailable(exec) {
        return Ok(refusal);
    }
    Ok(match run(exec, &question, &ctx.root, max_rounds) {
        Ok(Some(answer)) => ok(&answer, None),
        Ok(None) => err("gmax: investigate is not supported for a custom embedding model or with ONNX Runtime missing; set a stock tier with gmax config --model-tier small"),
        Err(e) => err(&format!("Investigate failed: {e}")),
    })
}

/// `investigate(opts)`: the answer, or `None` when this process cannot
/// embed a `search` as Node's worker pool would.
fn run(exec: &Exec, question: &str, root: &str, max_rounds: f64) -> Result<Option<String>> {
    let config = get_llm_config()?;
    let rt = runtime()?;
    match rt.block_on(exec::cancellable(exec, config.check_remote())) {
        Err(f) => bail!("{}", f.message()),
        Ok(checked) => checked?,
    }
    let healthy = rt.block_on(exec::cancellable(exec, api(&config, "GET", "/models", None)));
    match healthy {
        Err(f) => bail!("{}", f.message()),
        Ok(Err(_)) => bail!(cannot_connect(&config)),
        Ok(Ok(_)) => {}
    }
    let lancedb = ensure_project_paths(root).lancedb_dir;
    // `new Searcher(vectorDb)` takes the worker pool, which a quarantined
    // host refuses before any round.
    if let Some(denied) = embed_local::spawn_denied() {
        bail!(denied);
    }
    if !embed_local::could_embed_tier(&crate::generation::config::read_global_config(&global_root())) {
        return Ok(None);
    }
    let mut tools = FirstLookup { lancedb: &lancedb, root, opened: None };
    let answered = rt.block_on(exec::cancellable(exec, rounds(&config, question, max_rounds, false, &mut tools)));
    tools.close();
    match answered {
        Ok(investigated) => investigated.map(|i| Some(i.answer)),
        Err(f) => bail!("{}", f.message()),
    }
}

/// The health check's refusal: the remote server named, else the local one.
pub(crate) fn cannot_connect(config: &LlmConfig) -> String {
    match &config.remote {
        Some(r) => format!("Cannot connect to the LLM server at {} (GMAX_LLM_URL).", r.host),
        None => "Cannot connect to LLM server. Run `gmax llm on && gmax llm start`.".into(),
    }
}

/// `{role, content}` and `{role, tool_call_id, content}` messages.
pub(crate) fn message(role: &str, content: &str) -> Value {
    json!({"role": role, "content": content})
}

pub(crate) fn tool_message(call: &Value, content: &str) -> Value {
    let mut m = Map::new();
    m.insert("role".into(), json!("tool"));
    if let Some(id) = call.get("id") {
        m.insert("tool_call_id".into(), id.clone());
    }
    m.insert("content".into(), json!(content));
    Value::Object(m)
}

/// One `chat.completions.create` call: its first choice's message.
pub(crate) async fn complete(config: &LlmConfig, messages: &[Value], tools: bool) -> Result<Value> {
    let mut body = Map::new();
    body.insert("model".into(), json!(config.model_name()));
    body.insert("messages".into(), json!(messages));
    if tools {
        body.insert("tools".into(), TOOLS.clone());
        body.insert("tool_choice".into(), json!("auto"));
    }
    body.insert("max_tokens".into(), js::json_number(config.max_tokens));
    body.insert("temperature".into(), json!(0));
    let response = api(config, "POST", "/chat/completions", Some(&Value::Object(body))).await?;
    match response.get("choices").and_then(Value::as_array).and_then(|c| c.first()) {
        Some(choice) => Ok(choice.get("message").cloned().unwrap_or(Value::Null)),
        None => bail!("LLM returned empty response"),
    }
}

/// How the rounds run a tool call: over the store each caller opens its own
/// way.
pub(crate) trait Tools {
    async fn run(&mut self, name: &str, args: &Map<String, Value>) -> String;
}

/// The tools over Node's `VectorDB`, which takes its lease and opens the
/// store at the first lookup a tool makes, creating a missing table then.
/// A store that does not open is tried again at the next tool call, and the
/// call answers LanceDB's error.
pub(crate) struct FirstLookup<'a> {
    pub lancedb: &'a str,
    pub root: &'a str,
    pub opened: Option<(Store, StoreLease)>,
}

impl FirstLookup<'_> {
    /// `vectorDb.close()`: the store dropped and its lease released.
    pub fn close(&mut self) {
        if let Some((store, mut lease)) = self.opened.take() {
            drop(store);
            let _ = lease.release();
        }
    }
}

impl Tools for FirstLookup<'_> {
    async fn run(&mut self, name: &str, args: &Map<String, Value>) -> String {
        if let Some(refused) = refused(name, args) {
            return refused;
        }
        if self.opened.is_none() {
            // A search embeds its query before its first lookup, which then
            // finds no table and creates it (an empty store has no results)
            // or fails to open the store.
            let table = if name == "search" { Some(has_table(self.lancedb).await) } else { None };
            let new_table = matches!(table, Some(Ok(false)));
            if new_table || matches!(table, Some(Err(_))) {
                let encoded = embed_local::encode_only(&js::string(args.get("query")));
                encoded.print_log();
                if let Err(e) = encoded.response {
                    return format!("(error: {e})");
                }
            }
            if let Some(Err(e)) = table {
                return format!("(error: {})", lance_message(&e));
            }
            match open_on_first_lookup(self.lancedb, first_lookups(name, args)).await {
                Ok(opened) => self.opened = Some(opened),
                Err(e) => return format!("(error: {})", lance_message(&e)),
            }
            if new_table {
                return "(no results)".into();
            }
        }
        let Some((store, _)) = &self.opened else { unreachable!("opened above") };
        execute(name, args, store, self.root).await
    }
}

/// The message Node's LanceDB binding throws: the connection's own error,
/// without the `connect` context this process adds.
fn lance_message(e: &anyhow::Error) -> String {
    match e.chain().nth(1) {
        Some(source) if e.to_string() == "connect" => source.to_string(),
        _ => e.to_string(),
    }
}

/// `investigate()`'s result.
pub(crate) struct Investigated {
    pub answer: String,
    pub rounds: f64,
    pub tool_calls: usize,
}

/// `investigate()`'s rounds, for the MCP server and the CLI alike: tool calls
/// answered until the model answers without one, or the round cap forces a
/// final answer with no tools offered. With `verbose`, the CLI's trace on
/// stderr.
pub(crate) async fn rounds(config: &LlmConfig, question: &str, max_rounds: f64, verbose: bool, tools: &mut impl Tools) -> Result<Investigated> {
    let trace = |line: &str| {
        if verbose {
            crate::cli::out::stderr(&format!("{line}\n"));
        }
    };
    let model = config.model_name();
    let mut messages = vec![message("system", SYSTEM_PROMPT), message("user", question)];
    let (mut searches, mut tool_calls, mut rounds) = (0, 0, 0.0);
    let mut round = 0.0;
    while round < max_rounds {
        rounds = round + 1.0;
        let started = std::time::Instant::now();
        let reply = complete(config, &messages, true).await?;
        let ms = started.elapsed().as_millis();
        let calls = reply.get("tool_calls").and_then(Value::as_array).cloned().unwrap_or_default();
        let r = crate::cli::out::js_number(round);
        if calls.is_empty() {
            trace(&format!("[R{r}] Final answer ({ms}ms)"));
            return Ok(Investigated { answer: finalize_answer(reply.get("content"), &model), rounds, tool_calls });
        }
        trace(&format!("[R{r}] {ms}ms — {} tool call(s)", calls.len()));
        if verbose && js::truthy(reply.get("content")) {
            let reasoning = strip_think_tags(&js::string(reply.get("content")));
            if !reasoning.is_empty() {
                trace(&format!("  (reasoning) {reasoning}"));
            }
        }
        messages.push(reply);
        for call in &calls {
            if call.get("type") != Some(&json!("function")) {
                continue;
            }
            tool_calls += 1;
            let function = call.get("function");
            let name = js::string(function.and_then(|f| f.get("name")));
            let raw = js::string(function.and_then(|f| f.get("arguments")));
            let Some(parsed) = js_parse(&raw) else {
                messages.push(tool_message(call, &format!("(error: malformed arguments: {raw})")));
                continue;
            };
            if name == "search" {
                searches += 1;
                if searches > MAX_SEARCHES {
                    let limit = format!(
                        "(search limit reached — you have used {MAX_SEARCHES} searches. Use peek, trace, or impact to investigate the symbols you already found.)"
                    );
                    trace(&format!("  {name}() — BLOCKED (limit)"));
                    messages.push(tool_message(call, &limit));
                    continue;
                }
            }
            if verbose {
                trace(&format!("  {name}({})", crate::cli::out::json_stringify(&parsed)));
            }
            // Each tool reads one argument first; on `null` that read throws.
            let first = match name.as_str() {
                "search" => Some("query"),
                "trace" | "peek" => Some("symbol"),
                "impact" => Some("target"),
                "related" => Some("file"),
                _ => None,
            };
            let result = match (first, parsed.as_object()) {
                (Some(key), None) if parsed.is_null() => format!("(error: Cannot read properties of null (reading '{key}'))"),
                (_, args) => tools.run(&name, &args.cloned().unwrap_or_default()).await,
            };
            if verbose {
                let lines: Vec<&str> = result.split('\n').collect();
                for line in lines.iter().take(5) {
                    trace(&format!("    {line}"));
                }
                if lines.len() > 5 {
                    trace(&format!("    ... ({} more lines)", lines.len() - 5));
                }
            }
            messages.push(tool_message(call, &result));
        }
        round += 1.0;
    }
    trace(&format!("[R{}] Round cap reached, forcing final answer", crate::cli::out::js_number(max_rounds)));
    messages.push(message("user", FORCE_FINAL_MESSAGE));
    let reply = complete(config, &messages, false).await?;
    Ok(Investigated { answer: finalize_answer(reply.get("content"), &model), rounds: rounds + 1.0, tool_calls })
}

/// What `executeTool` answers before any lookup: an unknown tool, or the
/// first argument missing.
pub(crate) fn refused(name: &str, args: &Map<String, Value>) -> Option<String> {
    let (key, missing) = match name {
        "search" => ("query", "(error: missing query)"),
        "trace" | "peek" => ("symbol", "(error: missing symbol)"),
        "impact" => ("target", "(error: missing target)"),
        "related" => ("file", "(error: missing file)"),
        _ => return Some(format!("(error: unknown tool: {name})")),
    };
    (!js::truthy(args.get(key))).then(|| missing.to_string())
}

/// How many lookups a tool that passed [`refused`] starts at once before any
/// finishes: `impact` on a symbol looks up dependents and tests together,
/// `impact` on a file path resolves it first, the rest look up once.
pub(crate) fn first_lookups(name: &str, args: &Map<String, Value>) -> usize {
    if name != "impact" {
        return 1;
    }
    let target = js::string(args.get("target"));
    let file_like = target.contains('/') || (target.contains('.') && !target.contains(' '));
    if file_like { 1 } else { 2 }
}

/// `executeTool(name, args, ctx)`: `search` and `trace` here, the rest as
/// the review runs them; a failing tool answers `(error: …)`.
pub(crate) async fn execute(name: &str, args: &Map<String, Value>, store: &Store, root: &str) -> String {
    let out = match name {
        "search" => search(args, store, root).await,
        "trace" => trace(args, store, root).await,
        _ => return execute_tool(name, args, store, root).await,
    };
    out.unwrap_or_else(|e| format!("(error: {e})"))
}

/// `a ?? b ?? …`: the first value that is neither missing nor null.
fn coalesce<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values.iter().flatten().find(|v| !v.is_null()).copied()
}

/// `s.slice(0, n)` in UTF-16 units.
fn slice16(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

/// `executeSearch`.
async fn search(args: &Map<String, Value>, store: &Store, root: &str) -> Result<String> {
    let query = if js::truthy(args.get("query")) { js::string(args.get("query")) } else { String::new() };
    if query.is_empty() {
        return Ok("(error: missing query)".into());
    }
    let count = js::number(args.get("max_count"));
    let limit = if count == 0.0 || count.is_nan() { 5.0 } else { count }.min(10.0);
    let top_k = embed_local::top_k(limit).ok_or_else(|| anyhow!("unsupported result limit {}", js::number_string(limit)))?;
    let mut filters = Map::new();
    if js::truthy(args.get("lang")) {
        filters.insert("language".into(), json!(js::string(args.get("lang"))));
    }
    if js::truthy(args.get("file")) {
        filters.insert("file".into(), json!(js::string(args.get("file"))));
    }
    let filters = (!filters.is_empty()).then_some(Value::Object(filters));
    let prefix = crate::walk::node_path::with_sep(&root);
    if let Some(denied) = embed_local::spawn_denied() {
        bail!(denied);
    }
    let request = embed_local::Request {
        query: &query,
        top_k,
        opts: embed_local::options(root, true),
        filters: filters.as_ref(),
        path_prefix: Some(&prefix),
        own_pool: false,
    };
    let searched = embed_local::search(store, request).await;
    searched.print_log();
    let data = searched.response?.data;
    if data.is_empty() {
        return Ok("(no results)".into());
    }
    let lines: Vec<String> = data
        .iter()
        .map(|r| {
            let path = coalesce(&[r.get("metadata").and_then(|m| m.get("path")), r.get("path")]).map_or(String::new(), |p| js::string(Some(p)));
            let defs = coalesce(&[r.get("definedSymbols"), r.get("defined_symbols")]).and_then(Value::as_array);
            let first = defs.and_then(|d| d.first()).filter(|d| js::truthy(Some(d)));
            let sym = first.map_or("(anonymous)".into(), |d| js::string(Some(d)));
            let role = coalesce(&[r.get("role")]).map_or("IMPL".into(), |v| js::string(Some(v)));
            let role = slice16(&role, 4).to_uppercase();
            let start = coalesce(&[
                r.get("startLine"),
                r.get("generated_metadata").and_then(|m| m.get("start_line")),
                r.get("start_line"),
            ])
            .map_or("0".into(), |v| js::string(Some(v)));
            let text = coalesce(&[r.get("text"), r.get("content")]).map_or(String::new(), |v| js::string(Some(v)));
            let hint = slice16(text.split('\n').next().unwrap_or(""), 100);
            format!("{}:{start} {sym} [{role}]{} — {hint}", rel(&path, root), doc_status_tag(r.get("docStatus")))
        })
        .collect();
    Ok(lines.join("\n"))
}

/// `executeTrace`.
async fn trace(args: &Map<String, Value>, store: &Store, root: &str) -> Result<String> {
    let symbol = if js::truthy(args.get("symbol")) { js::string(args.get("symbol")) } else { String::new() };
    if symbol.is_empty() {
        return Ok("(error: missing symbol)".into());
    }
    let depth = clamp_depth(args.get("depth"));
    let graph = Builder::new(store, Some(root), &[]).build_graph_multi_hop(&symbol, depth, None).await?;
    let s = |v: Option<&Value>| js::string(v);
    let center = graph.get("center").filter(|c| js::truthy(Some(c)));
    let Some(center) = center else {
        return Ok(format!("(not returned)\n{}", graph_work_note(graph.get("work"))));
    };
    let at = |node: &Value| format!("{}:{}", rel(&s(node.get("file")), root), s(node.get("line")));
    let mut lines = vec![format!("{}\t{}\t{}", s(center.get("symbol")), at(center), s(center.get("role")))];
    fn walk(tree: &[Value], d: usize, lines: &mut Vec<String>, at: &dyn Fn(&Value) -> String) {
        for t in tree {
            let node = t.get("node").cloned().unwrap_or(Value::Null);
            lines.push(format!("{}<- {}\t{}", "  ".repeat(d), js::string(node.get("symbol")), at(&node)));
            walk(t.get("callers").and_then(Value::as_array).map_or(&[], Vec::as_slice), d + 1, lines, at);
        }
    }
    walk(graph.get("callerTree").and_then(Value::as_array).map_or(&[], Vec::as_slice), 0, &mut lines, &at);
    for c in graph.get("callees").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
        if js::truthy(c.get("file")) {
            lines.push(format!("-> {}\t{}", s(c.get("symbol")), at(c)));
        } else {
            lines.push(format!("-> {}\t(not indexed)", s(c.get("symbol"))));
        }
    }
    lines.push(graph_work_note(graph.get("work")));
    Ok(lines.join("\n"))
}
