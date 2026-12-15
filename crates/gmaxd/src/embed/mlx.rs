//! The MLX embedding sidecar's client (`src/lib/workers/embeddings/mlx-client.ts`):
//! dense vectors from `mlx-embed-server` on `127.0.0.1:$MLX_EMBED_PORT`
//! (8100), the same requests, deadlines, health cache, cold-start retry,
//! validation and log lines as Node's. `None` from [`Client::embed`] means
//! the caller falls back to the ONNX path, as `mlxEmbed`'s `null` does.
//!
//! Node keeps this state per process, and a search or sync runs it in 2:
//! the CLI's own (the syncer's preflight) and the pool's worker. A
//! [`Client`] is 1 such process's state.

use crate::cli::out::{json_stringify, stderr};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const HOST: &str = "127.0.0.1";
const TIMEOUT_MS: u64 = 10_000;
const HEALTH_TIMEOUT_MS: u64 = 2_000;
const CHECK_INTERVAL: Duration = Duration::from_millis(30_000);
const WARNING_INTERVAL: Duration = Duration::from_millis(60_000);
const RETRY_DELAY: Duration = Duration::from_millis(3_000);
const MAX_BODY: usize = 16 * 1024 * 1024;
const FLOAT32_MAX: f64 = 3.402_823_466_385_288_6e38;

/// What a dense request asks for: `mode` is the worker's embed mode (`cpu`
/// never calls the sidecar), the rest `MlxEmbeddingOptions`.
#[derive(Clone, Debug)]
pub struct Backend {
    pub mode: String,
    pub model: String,
    pub dim: u64,
    /// `GEMMA2_CONTRACT_DIGEST` when `model` is the gemma2 model.
    pub contract: Option<String>,
}

/// Whether a worker's error is one `computeHybrid` throws as
/// `EmbeddingBackendUnavailableError`: the sidecar not answering for a
/// backend with no ONNX fallback, or stopping partway through a file.
pub fn backend_unavailable(error: &str) -> bool {
    error.starts_with("MLX embedding model ")
        && (error.ends_with(" is unavailable; ONNX fallback is disabled for this custom embedding generation")
            || error.ends_with(" became unavailable during this embedding operation"))
}

impl Backend {
    /// `isOnnxFallbackCompatible` for the generation this backend embeds
    /// for: a `small` or `standard` tier's own MLX model at its width. Never
    /// for gemma2 or a custom embedding model, whose worker throws where the
    /// sidecar answers nothing.
    pub fn onnx_fallback(&self) -> bool {
        self.contract.is_none() && crate::generation::MODEL_TIERS.iter().any(|t| t.id != "gemma2" && t.mlx_model == self.model && t.vector_dim == self.dim)
    }
}

/// `MlxHttpResult`.
#[derive(Debug, Default)]
pub struct HttpResult {
    pub ok: bool,
    pub data: Option<Value>,
    pub category: Option<&'static str>,
    pub status: Option<u16>,
    pub detail: Option<String>,
    pub ms: u128,
}

/// `parseInt(process.env.MLX_EMBED_PORT || "8100", 10)`.
fn port() -> Option<u16> {
    let raw = std::env::var("MLX_EMBED_PORT").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "8100".into());
    let n = crate::cli::read::common::parse_int(&raw);
    (n.is_finite() && (0.0..65536.0).contains(&n)).then_some(n as u16)
}

/// `s.slice(0, n)` in UTF-16 code units.
fn js_slice(s: &str, n: usize) -> String {
    let units = crate::cli::js_json::js_units(s);
    if units.len() <= n { s.to_string() } else { crate::cli::js_json::from_js_units(&units[..n]) }
}

fn failure(category: &'static str, status: Option<u16>, detail: impl Into<String>) -> HttpResult {
    HttpResult { ok: false, category: Some(category), status, detail: Some(detail.into()), ..Default::default() }
}

/// `requestMlxJSON(path, body)`: a GET, or a POST of `JSON.stringify(body)`,
/// on its own connection, under 1 deadline that also bounds a stalled body
/// (2 s for `/health`, else 10 s).
pub fn request_json(path: &str, body: Option<&Value>) -> HttpResult {
    let started = Instant::now();
    let timeout = Duration::from_millis(if path == "/health" { HEALTH_TIMEOUT_MS } else { TIMEOUT_MS });
    let mut result = exchange(path, body, started + timeout);
    result.ms = started.elapsed().as_millis();
    result
}

fn exchange(path: &str, body: Option<&Value>, deadline: Instant) -> HttpResult {
    let timed_out = || failure("timeout", None, "request deadline exceeded");
    let left = || deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero());
    let Some(port) = port() else { return failure("transport", None, "Invalid port") };
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Some(wait) = left() else { return timed_out() };
    let mut stream = match TcpStream::connect_timeout(&addr, wait) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::TimedOut => return timed_out(),
        Err(e) => return failure("transport", None, js_slice(&connect_error(&e, port), 512)),
    };
    let payload = body.map(json_stringify);
    let mut request = format!("{} {path} HTTP/1.1\r\n", if payload.is_some() { "POST" } else { "GET" });
    if let Some(p) = &payload {
        request.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", p.len()));
    }
    request.push_str(&format!("Host: {HOST}:{port}\r\nConnection: close\r\n\r\n"));
    request.push_str(payload.as_deref().unwrap_or(""));
    let _ = stream.set_write_timeout(left());
    if let Err(e) = stream.write_all(request.as_bytes()) {
        return if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) { timed_out() } else { failure("transport", None, js_slice(&e.to_string(), 512)) };
    }
    let mut raw = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    let mut head: Option<Head> = None;
    loop {
        let Some(wait) = left() else { return timed_out() };
        let _ = stream.set_read_timeout(Some(wait));
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => return timed_out(),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                let status = head.as_ref().map(|h| h.status);
                return failure("transport", status, if head.is_some() { "response aborted".into() } else { js_slice(&e.to_string(), 512) });
            }
        }
        if head.is_none() {
            head = parse_head(&raw);
        }
        if let Some(h) = &head {
            if raw.len() - h.body_at > MAX_BODY {
                return failure("protocol", Some(h.status), "response exceeds 16MiB");
            }
            if h.length.is_some_and(|len| raw.len() - h.body_at >= len) {
                break;
            }
        }
    }
    let Some(h) = head else { return failure("transport", None, "socket hang up") };
    let mut content = raw.split_off(h.body_at);
    if let Some(len) = h.length {
        if content.len() < len {
            return failure("transport", Some(h.status), "response aborted");
        }
        content.truncate(len);
    } else if h.chunked {
        match dechunk(&content) {
            Some(c) => content = c,
            None => return failure("transport", Some(h.status), "response aborted"),
        }
    }
    let text = String::from_utf8_lossy(&content);
    if h.status != 200 {
        return failure("http", Some(h.status), js_slice(&text, 512));
    }
    match crate::cli::js_json::parse(&text) {
        Some(data) => HttpResult { ok: true, data: Some(data), status: Some(200), ..Default::default() },
        None => failure("protocol", Some(200), "invalid JSON"),
    }
}

/// Node's `connect` error message for the failures a local port gives.
fn connect_error(e: &std::io::Error, port: u16) -> String {
    let code = match e.kind() {
        ErrorKind::ConnectionRefused => "ECONNREFUSED",
        ErrorKind::ConnectionReset => "ECONNRESET",
        ErrorKind::AddrNotAvailable => "EADDRNOTAVAIL",
        _ => return e.to_string(),
    };
    format!("connect {code} {HOST}:{port}")
}

struct Head {
    status: u16,
    body_at: usize,
    length: Option<usize>,
    chunked: bool,
}

fn parse_head(raw: &[u8]) -> Option<Head> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let text = String::from_utf8_lossy(&raw[..end]);
    let mut lines = text.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let (mut length, mut chunked) = (None, false);
    for line in lines {
        let Some((k, v)) = line.split_once(':') else { continue };
        match k.trim().to_ascii_lowercase().as_str() {
            "content-length" => length = v.trim().parse().ok(),
            "transfer-encoding" => chunked = v.trim().eq_ignore_ascii_case("chunked"),
            _ => {}
        }
    }
    Some(Head { status, body_at: end + 4, length: if chunked { None } else { length }, chunked })
}

fn dechunk(mut raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = raw.windows(2).position(|w| w == b"\r\n")?;
        let size = usize::from_str_radix(std::str::from_utf8(&raw[..eol]).ok()?.split(';').next()?.trim(), 16).ok()?;
        raw = &raw[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(raw.get(..size)?);
        raw = raw.get(size + 2..)?;
    }
}

/// `validateMlxEmbeddingResponse(data, textCount, expectedModel, expectedDim)`.
pub fn valid_response(data: Option<&Value>, count: usize, backend: &Backend) -> bool {
    let Some(Value::Object(o)) = data else { return false };
    let gemma = backend.contract.is_some();
    let Some(Value::String(model)) = o.get("model") else { return false };
    if *model != backend.model || (gemma && o.get("contract").and_then(Value::as_str) != backend.contract.as_deref()) {
        return false;
    }
    let Some(dim) = o.get("dim").and_then(Value::as_f64).filter(|d| d.fract() == 0.0) else { return false };
    if dim != backend.dim as f64 {
        return false;
    }
    let Some(Value::Array(vectors)) = o.get("vectors") else { return false };
    vectors.len() == count
        && vectors.iter().all(|v| {
            let Value::Array(v) = v else { return false };
            let nums: Option<Vec<f64>> = v.iter().map(Value::as_f64).collect();
            let Some(nums) = nums else { return false };
            nums.len() as f64 == dim
                && nums.iter().all(|x| x.is_finite() && x.abs() <= FLOAT32_MAX)
                && (!gemma || (nums.iter().map(|x| x * x).sum::<f64>().sqrt() - 1.0).abs() <= 0.01)
        })
}

#[derive(Default)]
struct State {
    available: Option<bool>,
    last_check: Option<Instant>,
    checked_model: Option<String>,
    last_warning: Option<Instant>,
}

/// 1 process's MLX state: the cached health answer, when it was asked, for
/// which model, and when the last failure was logged.
#[derive(Default)]
pub struct Client {
    state: Mutex<State>,
}

thread_local! {
    /// Lines [`captured`] holds back on this thread.
    static CAPTURE: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

/// A stderr line of the worker's, or a held one while [`captured`] runs.
fn warn(line: String) {
    let held = CAPTURE.with(|c| c.borrow_mut().as_mut().map(|v| v.push(line.clone())).is_some());
    if !held {
        stderr(&format!("{line}\n"));
    }
}

/// Runs `f` holding back the stderr lines the client writes on this
/// thread, for a caller that prints them in order with its own.
pub fn captured<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    let outer = CAPTURE.with(|c| c.borrow_mut().replace(Vec::new()));
    let out = f();
    let lines = CAPTURE.with(|c| std::mem::replace(&mut *c.borrow_mut(), outer)).unwrap_or_default();
    (out, lines)
}

fn debug(msg: &str) {
    if crate::walk::watch::cli::verbose() {
        warn(format!("[mlx] {msg}"));
    }
}

fn check_health(backend: &Backend) -> bool {
    let r = request_json("/health", None);
    let data = r.data.as_ref();
    let ok = r.ok
        && data.and_then(|d| d.get("model")).and_then(Value::as_str) == Some(backend.model.as_str())
        && (backend.contract.is_none() || data.and_then(|d| d.get("contract")).and_then(Value::as_str) == backend.contract.as_deref());
    let status = r.status.map_or("none".into(), |s| s.to_string());
    debug(&format!("health ok={ok} category={} status={status} ms={}", r.category.unwrap_or("none"), r.ms));
    ok
}

impl Client {
    pub const fn new() -> Self {
        Client { state: Mutex::new(State { available: None, last_check: None, checked_model: None, last_warning: None }) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `isMlxUp(expectedModel)`: a fresh answer is reused for 30 s; the
    /// first check, failing, says so on stderr, waits 3 s and asks again.
    pub fn is_up(&self, backend: &Backend) -> bool {
        let mut st = self.lock();
        self.is_up_locked(&mut st, backend)
    }

    fn is_up_locked(&self, st: &mut State, backend: &Backend) -> bool {
        let now = Instant::now();
        if let (Some(available), Some(at)) = (st.available, st.last_check)
            && st.checked_model.as_deref() == Some(backend.model.as_str())
            && now.duration_since(at) < CHECK_INTERVAL
        {
            debug(&format!("isMlxUp cached={available} age={}ms", now.duration_since(at).as_millis()));
            return available;
        }
        let mut up = check_health(backend);
        if !up && st.available.is_none() {
            warn("[mlx] Embed server not ready, retrying in 3s...".into());
            std::thread::sleep(RETRY_DELAY);
            up = check_health(backend);
            if up {
                warn("[mlx] Embed server ready".into());
            } else {
                warn("[mlx] Embed server not available after retry".into());
            }
        }
        st.available = Some(up);
        st.checked_model = Some(backend.model.clone());
        st.last_check = Some(now);
        up
    }

    /// `isMlxExistingReady(expectedModel)`: the last answer for this model
    /// was up.
    pub fn existing_ready(&self, model: &str) -> bool {
        let st = self.lock();
        st.available == Some(true) && st.checked_model.as_deref() == Some(model)
    }

    /// `mlxEmbedExisting(texts, options)`: 1 `/embed` to a sidecar already
    /// known up, with no health poll, retry or fallback. A failed or
    /// mismatched answer marks it down until other work finds it up again.
    pub fn embed_existing(&self, texts: &[&str], backend: &Backend) -> Option<Vec<Vec<f32>>> {
        if !self.existing_ready(&backend.model) {
            return None;
        }
        let mut body = serde_json::Map::new();
        body.insert("texts".into(), json!(texts));
        body.insert("expected_model".into(), json!(backend.model));
        if let Some(c) = &backend.contract {
            body.insert("expected_contract".into(), json!(c));
        }
        let r = request_json("/embed", Some(&Value::Object(body)));
        let mut st = self.lock();
        if !r.ok || !valid_response(r.data.as_ref(), texts.len(), backend) {
            st.available = Some(false);
            return None;
        }
        st.last_check = Some(Instant::now());
        Some(vectors_of(r.data.as_ref()))
    }

    /// `mlxEmbed(texts, options)`: the vectors, `None` to fall back to the
    /// ONNX path (mode `cpu`, the sidecar down, a timeout, a 5xx, 408 or
    /// 429), or an error for an answer no fallback should hide (another
    /// 4xx, a body that is not JSON, vectors or model that do not match).
    pub fn embed(&self, texts: &[&str], backend: &Backend) -> Result<Option<Vec<Vec<f32>>>> {
        if backend.mode == "cpu" {
            return Ok(None);
        }
        let mut st = self.lock();
        if !self.is_up_locked(&mut st, backend) {
            return Ok(None);
        }
        debug(&format!("embed {} texts", texts.len()));
        let mut body = serde_json::Map::new();
        body.insert("texts".into(), json!(texts));
        body.insert("expected_model".into(), json!(backend.model));
        if let Some(c) = &backend.contract {
            body.insert("expected_contract".into(), json!(c));
        }
        let r = request_json("/embed", Some(&Value::Object(body)));
        let matches = valid_response(r.data.as_ref(), texts.len(), backend);
        if !r.ok || !matches {
            let was_available = st.available != Some(false);
            st.available = Some(false);
            let now = Instant::now();
            if was_available || st.last_warning.is_none_or(|at| now.duration_since(at) >= WARNING_INTERVAL) {
                let detail = r.detail.clone().unwrap_or_else(|| {
                    let field = |k: &str| crate::daemon::commands::llm::js::string(r.data.as_ref().and_then(|d| d.get(k)));
                    format!("invalid vectors/model: dim={} model={}", field("dim"), field("model"))
                });
                let status = r.status.map_or("none".into(), |s| s.to_string());
                warn(format!(
                    "[mlx] Embed failed: category={} status={status} ms={} batch={} detail={}",
                    r.category.unwrap_or("protocol"),
                    r.ms,
                    texts.len(),
                    js_slice(&json_stringify(&json!(detail)), 600)
                ));
                st.last_warning = Some(now);
            }
            let status = r.status.unwrap_or(500);
            if (r.ok && !matches)
                || r.category == Some("protocol")
                || (r.category == Some("http") && status < 500 && status != 429 && status != 408)
            {
                let status = r.status.map_or("none".into(), |s| s.to_string());
                bail!(
                    "MLX embedding protocol failure: status={status} {}",
                    r.detail.as_deref().unwrap_or("invalid vectors or model identity")
                );
            }
            return Ok(None);
        }
        Ok(Some(vectors_of(r.data.as_ref())))
    }
}

fn vectors_of(data: Option<&Value>) -> Vec<Vec<f32>> {
    let vectors = data.and_then(|d| d.get("vectors")).and_then(Value::as_array).cloned().unwrap_or_default();
    vectors
        .iter()
        .map(|v| v.as_array().map(|v| v.iter().filter_map(Value::as_f64).map(|x| x as f32).collect()).unwrap_or_default())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> Backend {
        Backend { mode: "gpu".into(), model: "m".into(), dim: 2, contract: None }
    }

    #[test]
    fn validates_as_node_does() {
        let b = small();
        let ok = json!({"vectors": [[0.6, 0.8]], "dim": 2, "model": "m"});
        assert!(valid_response(Some(&ok), 1, &b));
        assert!(!valid_response(Some(&ok), 2, &b));
        assert!(!valid_response(Some(&json!({"vectors": [[0.6]], "dim": 1, "model": "m"})), 1, &b));
        assert!(!valid_response(Some(&json!({"vectors": [[0.6, 0.8]], "dim": 2, "model": "x"})), 1, &b));
        assert!(!valid_response(Some(&json!({"vectors": [[0.6, "a"]], "dim": 2, "model": "m"})), 1, &b));
        assert!(!valid_response(Some(&json!({"vectors": [[0.6, 1e39]], "dim": 2, "model": "m"})), 1, &b));
        assert!(!valid_response(Some(&json!({"vectors": [[0.6, 0.8]], "dim": 2.5, "model": "m"})), 1, &b));
        let gemma = Backend { contract: Some("c".into()), ..small() };
        assert!(!valid_response(Some(&ok), 1, &gemma));
        assert!(valid_response(Some(&json!({"vectors": [[0.6, 0.8]], "dim": 2, "model": "m", "contract": "c"})), 1, &gemma));
        assert!(!valid_response(Some(&json!({"vectors": [[0.6, 0.9]], "dim": 2, "model": "m", "contract": "c"})), 1, &gemma));
    }

    #[test]
    fn reads_chunked_bodies() {
        assert_eq!(dechunk(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n").as_deref(), Some(&b"abcde"[..]));
        assert_eq!(dechunk(b"3\r\nab"), None);
    }

    #[test]
    fn cpu_mode_never_calls() {
        let b = Backend { mode: "cpu".into(), ..small() };
        assert!(Client::new().embed(&["x"], &b).unwrap().is_none());
    }

    /// `isOnnxFallbackCompatible`: only a small or standard tier's own MLX
    /// model at its width may fall back to ONNX.
    #[test]
    fn falls_back_only_on_a_stock_tier() {
        let tier = |model: &str, dim: u64| Backend { mode: "gpu".into(), model: model.into(), dim, contract: None };
        assert!(tier("ibm-granite/granite-embedding-small-english-r2", 384).onnx_fallback());
        assert!(tier("ibm-granite/granite-embedding-english-r2", 768).onnx_fallback());
        assert!(!tier("ibm-granite/granite-embedding-english-r2", 384).onnx_fallback());
        assert!(!tier("me/my-mlx", 384).onnx_fallback());
        let gemma = Backend { contract: Some("c".into()), ..tier("mlx-community/embeddinggemma-2-bf16", 768) };
        assert!(!gemma.onnx_fallback());
        assert!(backend_unavailable("MLX embedding model me/my-mlx is unavailable; ONNX fallback is disabled for this custom embedding generation"));
        assert!(backend_unavailable("MLX embedding model m became unavailable during this embedding operation"));
        assert!(!backend_unavailable("Worker exited unexpectedly (code 1)"));
    }
}
