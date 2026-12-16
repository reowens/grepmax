//! First-run downloads as Node makes them: `ensureSetup`
//! (`setup-helpers.ts`, the download worker and transformers.js 4.3.2's
//! file cache) and `ensureGrammars(console.log, { silent: true })`
//! (`grammar-loader.ts`). The two models, ColBERT's `skiplist.json` and
//! every Tree-sitter grammar; the Swift grammar is copied from the
//! package's `grammars/` folder.
//!
//! `GMAX_DOWNLOAD_ORIGIN` sends each request to `<origin>/<host>/<path>`
//! (the harnesses' loopback stub); messages keep the https URL.

use crate::cli::home::{global_root, shared_root};
use crate::cli::out::{node_fs_error, stderr, stdout};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A JavaScript error as `console.error` prints its first line.
#[derive(Debug)]
pub struct JsError {
    pub name: String,
    pub message: String,
}

impl JsError {
    fn new(name: &str, message: impl Into<String>) -> JsError {
        JsError { name: name.into(), message: message.into() }
    }
}

impl std::fmt::Display for JsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.message)
    }
}

pub enum Source {
    Url(&'static str),
    Bundled(&'static str),
}

pub struct Grammar {
    pub name: &'static str,
    pub source: Source,
    pub sha256: &'static str,
}

const fn url(name: &'static str, url: &'static str, sha256: &'static str) -> Grammar {
    Grammar { name, source: Source::Url(url), sha256 }
}

/// `LANGUAGES`' grammars in `ensureGrammars`' order (`src/lib/core/languages.ts`).
pub const GRAMMARS: &[Grammar] = &[
    url("typescript", "https://github.com/tree-sitter/tree-sitter-typescript/releases/download/v0.23.2/tree-sitter-typescript.wasm", "778025db5a8be0e70f8ccc3671e486dfeddd048c25d9e8a70c26de2e1bf6f97d"),
    url("tsx", "https://github.com/tree-sitter/tree-sitter-typescript/releases/download/v0.23.2/tree-sitter-tsx.wasm", "79e5da75ea62855a0cd67177685f0164eac87d5f630b3cbe1e0a099751ad30f8"),
    url("python", "https://github.com/tree-sitter/tree-sitter-python/releases/download/v0.25.0/tree-sitter-python.wasm", "16108b50df4ee9a30168794252ab55e7c93bfc5765d7fa0aa3e335752c515f47"),
    url("go", "https://github.com/tree-sitter/tree-sitter-go/releases/download/v0.25.0/tree-sitter-go.wasm", "9504573f352b20be7f2f1911754d710622aedc15afff16d5ed8fb5645681aee7"),
    url("rust", "https://github.com/tree-sitter/tree-sitter-rust/releases/download/v0.24.2/tree-sitter-rust.wasm", "24c89bd9252255e4aebbcbd7d2d308bd92c86dd95a130fdc80efa49577b8d738"),
    url("cpp", "https://github.com/tree-sitter/tree-sitter-cpp/releases/download/v0.23.4/tree-sitter-cpp.wasm", "174eb0deb75b2ec7881bcacda9f995648d8e683956e5c2267e69ab6dc503fcbf"),
    url("c", "https://github.com/tree-sitter/tree-sitter-c/releases/download/v0.24.2/tree-sitter-c.wasm", "83e8d7902b9d7f8c7c5cd4bd9acb5c7eb5faf42c09f85546b183964d3b5f48f9"),
    url("java", "https://github.com/tree-sitter/tree-sitter-java/releases/download/v0.23.5/tree-sitter-java.wasm", "4fdeac4ca6ca089f06c6f7e562abcac1733cd465728cc7031ebb73c2019122c4"),
    url("c_sharp", "https://github.com/tree-sitter/tree-sitter-c-sharp/releases/download/v0.24.0/tree-sitter-c_sharp.wasm", "e137386fcdfc2562a058f8048c76ab77b0663a318cb62d8026cd4d2e94944231"),
    url("ruby", "https://github.com/tree-sitter/tree-sitter-ruby/releases/download/v0.23.1/tree-sitter-ruby.wasm", "09a96427d7c72f0613ed470cd9812223fc4a91d6a9c025c0235cc6bd59ff96f4"),
    url("php", "https://github.com/tree-sitter/tree-sitter-php/releases/download/v0.25.2/tree-sitter-php.wasm", "481279390e8643a5072d86662c393961102ee97f69feaedf34082a3a88f223ec"),
    Grammar { name: "swift", source: Source::Bundled("tree-sitter-swift.wasm"), sha256: "a27a5ac9039a3b44729f3d4da146c13ba3825725b29f043328725452156bfd83" },
    url("kotlin", "https://github.com/fwcd/tree-sitter-kotlin/releases/download/0.3.8/tree-sitter-kotlin.wasm", "c624e7443b371c28adc5d81674e73067564c12555ebe3ed96a6c8db814b7602d"),
    url("scala", "https://github.com/tree-sitter/tree-sitter-scala/releases/download/v0.26.14/tree-sitter-scala.wasm", "ad2a586a7f8d0ef83b4d2d51bbb06ab1e79e509bc2c81c8accb78f25fa295f3b"),
    url("lua", "https://github.com/tree-sitter-grammars/tree-sitter-lua/releases/download/v0.5.0/tree-sitter-lua.wasm", "df08a1704e504c70b8dba4a3e6f8e0c99a4fb94e1b1693d2969f53141d09f0d4"),
    url("json", "https://github.com/tree-sitter/tree-sitter-json/releases/download/v0.24.8/tree-sitter-json.wasm", "d2119fb98d5912719b13f9458574f8608d2d29dfbe45f6be1f860ea1fe2a2405"),
    url("bash", "https://github.com/tree-sitter/tree-sitter-bash/releases/download/v0.25.1/tree-sitter-bash.wasm", "8292919c88a0f7d3fb31d0cd0253ca5a9531bc1ede82b0537f2c63dd8abe6a7a"),
];

/// `os.homedir()/.gmax`, where Node's worker and grammar loader write.
pub fn models_home() -> PathBuf {
    PathBuf::from(crate::sys::host::home_dir()).join(".gmax")
}

fn under(base: PathBuf, rel: &str) -> PathBuf {
    rel.split('/').fold(base, |p, s| p.join(s))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `dest` holds the grammar at its pinned hash.
pub fn grammar_current(dest: &Path, grammar: &Grammar) -> bool {
    std::fs::read(dest).is_ok_and(|bytes| sha256_hex(&bytes) == grammar.sha256)
}

// ---------- HTTP ----------

struct Response {
    status: u16,
    body: Vec<u8>,
}

impl Response {
    /// `response.statusText`.
    fn status_text(&self) -> &'static str {
        reqwest::StatusCode::from_u16(self.status).ok().and_then(|s| s.canonical_reason()).unwrap_or("")
    }
}

enum FetchError {
    Timeout,
    Failed,
}

/// `fetch(url)` with Node's undici: redirects followed, the whole body read.
fn get(url: &str, user_agent: &str, timeout: Option<Duration>, token: Option<String>) -> Result<Response, FetchError> {
    let target = match std::env::var("GMAX_DOWNLOAD_ORIGIN") {
        Ok(origin) if !origin.is_empty() => url.strip_prefix("https://").map_or_else(|| url.to_string(), |rest| format!("{origin}/{rest}")),
        _ => url.to_string(),
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_| FetchError::Failed)?;
    rt.block_on(async {
        let mut builder = reqwest::Client::builder().user_agent(user_agent);
        if let Some(t) = timeout {
            builder = builder.timeout(t);
        }
        let client = builder.build().map_err(|_| FetchError::Failed)?;
        let mut request = client.get(&target);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let classify = |e: reqwest::Error| if e.is_timeout() { FetchError::Timeout } else { FetchError::Failed };
        let response = request.send().await.map_err(classify)?;
        let status = response.status().as_u16();
        let body = response.bytes().await.map_err(classify)?.to_vec();
        Ok(Response { status, body })
    })
}

fn fetch_failed() -> JsError {
    JsError::new("TypeError", "fetch failed")
}

// ---------- Models (ensureSetup) ----------

const DOWNLOAD_TIMEOUT_MS: u64 = 5 * 60 * 1000;

fn dense_model() -> &'static str {
    crate::generation::model_tier(crate::generation::DEFAULT_MODEL_TIER).expect("the default tier exists").onnx_model
}

/// `areModelsDownloaded()`.
pub fn models_present() -> bool {
    let models = models_home().join("models");
    under(models.clone(), dense_model()).join("onnx").join("model_quantized.onnx").exists() && under(models, crate::embed::COLBERT_MODEL).exists()
}

/// transformers.js' `getFetchHeaders`: its user agent, and `HF_TOKEN` for
/// huggingface.co.
fn transformers_agent() -> String {
    let ci = std::env::var("TESTING_REMOTELY").is_ok_and(|v| !v.is_empty());
    format!("transformers.js/4.3.2; is_ci/{ci};")
}

fn hf_token() -> Option<String> {
    std::env::var("HF_TOKEN").ok().or_else(|| std::env::var("HF_ACCESS_TOKEN").ok())
}

/// `handleError(status, remoteURL, true)`.
fn hub_error(status: u16, remote: &str) -> JsError {
    let message = match status {
        400 => "Bad request error occurred while trying to load file".to_string(),
        401 => "Unauthorized access to file".into(),
        403 => "Forbidden access to file".into(),
        404 => "Could not locate file".into(),
        408 => "Request timeout error occurred while trying to load file".into(),
        500 => "Internal server error error occurred while trying to load file".into(),
        502 => "Bad gateway error occurred while trying to load file".into(),
        503 => "Service unavailable error occurred while trying to load file".into(),
        504 => "Gateway timeout error occurred while trying to load file".into(),
        s => format!("Error ({s}) occurred while trying to load file"),
    };
    let name = if matches!(status, 401 | 403 | 404) { "ModelFileNotFoundError" } else { "Error" };
    JsError::new(name, format!("{message}: \"{remote}\"."))
}

/// `FileCache.put`: a temp file beside the target, renamed over it.
fn write_cached(path: &Path, body: &[u8]) -> Result<(), JsError> {
    let fs_error = |e: std::io::Error, syscall: &str, p: &Path| JsError::new("Error", node_fs_error(&e, syscall, &p.to_string_lossy(), None));
    let parent = path.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(parent).map_err(|e| fs_error(e, "mkdir", parent))?;
    let suffix = format!("{:x}", uuid::Uuid::new_v4().as_u128() as u32);
    let tmp = PathBuf::from(format!("{}.tmp.{}.{suffix}", path.display(), std::process::id()));
    if let Err(e) = std::fs::write(&tmp, body) {
        let _ = std::fs::remove_file(&tmp);
        return Err(fs_error(e, "open", &tmp));
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        fs_error(e, "rename", &tmp)
    })
}

/// `getModelFile(id, file)` through the file cache: a cached file is used
/// as it is, a missing one is downloaded.
fn model_file(id: &str, file: &str, deadline: Instant) -> Result<PathBuf, JsError> {
    let path = under(under(models_home().join("models"), id), file);
    if path.exists() {
        return Ok(path);
    }
    let remote = format!("https://huggingface.co/{id}/resolve/main/{file}");
    let timed_out = || JsError::new("Error", format!("Download timed out after {DOWNLOAD_TIMEOUT_MS} ms"));
    let left = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()).ok_or_else(timed_out)?;
    let response = get(&remote, &transformers_agent(), Some(left), hf_token()).map_err(|e| match e {
        FetchError::Timeout => timed_out(),
        FetchError::Failed => fetch_failed(),
    })?;
    if response.status != 200 {
        return Err(hub_error(response.status, &remote));
    }
    write_cached(&path, &response.body)?;
    Ok(path)
}

/// `+value`, for `use_external_data_format`.
fn js_plus(v: &serde_json::Value) -> f64 {
    use serde_json::Value;
    match v {
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) if s.trim().is_empty() => 0.0,
        Value::String(s) => s.trim().parse().unwrap_or(f64::NAN),
        Value::Null => 0.0,
        _ => f64::NAN,
    }
}

/// `pipeline("feature-extraction", id, { dtype })` as far as it downloads:
/// the config, then the tokenizer files, the model and its external data.
fn download_model(id: &str, suffix: &str) -> Result<(), JsError> {
    let deadline = Instant::now() + Duration::from_millis(DOWNLOAD_TIMEOUT_MS);
    let config_path = model_file(id, "config.json", deadline)?;
    let config: serde_json::Value = std::fs::read(&config_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let full = format!("model{suffix}.onnx");
    let chunks = match config.get("transformers.js_config").and_then(|c| c.get("use_external_data_format")) {
        None | Some(serde_json::Value::Null) => 0.0,
        Some(serde_json::Value::Object(o)) => o.get(&full).or_else(|| o.get("model")).map_or(0.0, js_plus),
        Some(v) => js_plus(v),
    };
    if chunks > 100.0 {
        return Err(JsError::new("Error", format!("The number of external data chunks ({}) exceeds the maximum allowed value (100).", crate::cli::out::js_number(chunks))));
    }
    let mut files = vec!["tokenizer_config.json".to_string(), format!("onnx/{full}")];
    let mut i = 0.0;
    while i < chunks {
        files.push(if i == 0.0 { format!("onnx/{full}_data") } else { format!("onnx/{full}_data_{i}") });
        i += 1.0;
    }
    files.push("tokenizer.json".into());
    for file in files {
        model_file(id, &file, deadline)?;
    }
    Ok(())
}

/// The worker's `downloadExtraFile(colbert, "skiplist.json")`: a failure
/// is only a warning.
fn worker_skiplist() -> Result<(), JsError> {
    let dir = under(models_home().join("models"), crate::embed::COLBERT_MODEL);
    std::fs::create_dir_all(&dir).map_err(|e| JsError::new("Error", node_fs_error(&e, "mkdir", &dir.to_string_lossy(), None)))?;
    let dest = dir.join("skiplist.json");
    if std::fs::metadata(&dest).is_ok_and(|m| m.len() > 0) {
        return Ok(());
    }
    let remote = format!("https://huggingface.co/{}/resolve/main/skiplist.json", crate::embed::COLBERT_MODEL);
    let failure = match get(&remote, "node", None, None) {
        Ok(r) if (200..300).contains(&r.status) => match std::fs::write(&dest, &r.body) {
            Ok(()) => return Ok(()),
            Err(e) => node_fs_error(&e, "open", &dest.to_string_lossy(), None),
        },
        Ok(r) => format!("HTTP {}: {}", r.status, r.status_text()),
        Err(_) => "fetch failed".into(),
    };
    stderr(&format!("\u{26A0}\u{FE0F} Failed to download skiplist.json from {remote}: {failure}\n"));
    Ok(())
}

/// The download worker: both models, then the skiplist.
fn download_models() -> Result<(), JsError> {
    download_model(dense_model(), "_quantized")?;
    download_model(crate::embed::COLBERT_MODEL, "_int8")?;
    worker_skiplist()
}

/// log-symbols' success and error marks (`TERM=linux` has no Unicode).
fn marks() -> (&'static str, &'static str) {
    if std::env::var("TERM").as_deref() == Ok("linux") { ("\u{221A}", "\u{00D7}") } else { ("\u{2714}", "\u{2716}") }
}

/// `ensureSetup()` with its ora lines on stderr (ora's non-TTY form);
/// `Err` holds the thrown error's message.
pub fn ensure_setup() -> Result<(), String> {
    let (ok, fail) = marks();
    let shared = shared_root();
    let dirs = [global_root(), shared.join("models"), shared.join("grammars")];
    if dirs.iter().any(|d| !d.exists()) {
        stderr("- Preparing gmax directories...\n");
        for dir in dirs.iter().filter(|d| !d.exists()) {
            if let Err(e) = std::fs::create_dir_all(dir) {
                stderr(&format!("{fail} Failed to prepare directories\n"));
                return Err(node_fs_error(&e, "mkdir", &dir.to_string_lossy(), None));
            }
        }
        stderr(&format!("{ok} Directories ready\n"));
    }
    if !models_present() {
        stderr("- Downloading models (first run)...\n");
        if let Err(e) = download_models() {
            stderr(&format!("Worker failed to download models: {e}\n"));
            stderr(&format!("{fail} Failed to download models\n"));
            return Err(e.message);
        }
        stderr(&format!("{ok} Models downloaded and ready\n"));
    }
    Ok(())
}

// ---------- Grammars (ensureGrammars) ----------

/// The package's `grammars/` folder (`cli::package_root`).
fn bundled_dir() -> PathBuf {
    PathBuf::from(crate::cli::package_root()).join("grammars")
}

/// A musl build can run with no Node package beside it, so it carries the
/// Swift grammar itself for when the package's copy is missing.
#[cfg(target_env = "musl")]
fn built_in(file: &str) -> Option<Vec<u8>> {
    (file == "tree-sitter-swift.wasm").then(|| include_bytes!("../../../../../grammars/tree-sitter-swift.wasm").to_vec())
}

#[cfg(not(target_env = "musl"))]
fn built_in(_file: &str) -> Option<Vec<u8>> {
    None
}

/// `downloadFile(url)`: 3 tries, 500 ms then 1 s apart, 30 s each.
fn download_file(url: &str) -> Result<Vec<u8>, JsError> {
    let mut attempt = 1;
    loop {
        let result = match get(url, "gmax", Some(Duration::from_secs(30)), None) {
            Ok(r) if (200..300).contains(&r.status) => return Ok(r.body),
            Ok(r) => JsError::new("Error", format!("Failed to download {url}: HTTP {}", r.status)),
            Err(FetchError::Timeout) => JsError::new("TimeoutError", "The operation was aborted due to timeout"),
            Err(FetchError::Failed) => fetch_failed(),
        };
        if attempt == 3 {
            return Err(result);
        }
        std::thread::sleep(Duration::from_millis(attempt * 500));
        attempt += 1;
    }
}

/// `ensureGrammars(console.log, { silent: true })`: each grammar missing
/// or not at its pinned hash is fetched, checked and written. Returns
/// whether any was fetched over the network (an await Node's event loop
/// turns on); `Err` is a thrown error's message.
pub fn ensure_grammars() -> Result<bool, String> {
    ensure_grammars_with(&mut || {})
}

/// [`ensure_grammars`], calling `first_fetch` once, before the first
/// network request: the first turn of Node's event loop.
pub fn ensure_grammars_with(first_fetch: &mut dyn FnMut()) -> Result<bool, String> {
    let dir = models_home().join("grammars");
    if !dir.exists() {
        std::fs::create_dir_all(&dir).map_err(|e| node_fs_error(&e, "mkdir", &dir.to_string_lossy(), None))?;
    }
    let mut fetched = false;
    for grammar in GRAMMARS {
        let dest = dir.join(format!("tree-sitter-{}.wasm", grammar.name));
        if dest.exists() && grammar_current(&dest, grammar) {
            continue;
        }
        let verb = match grammar.source {
            _ if dest.exists() => "Updating",
            Source::Bundled(_) => "Installing",
            Source::Url(_) => "Downloading",
        };
        stdout(&format!("\u{2B07} {verb} {} grammar... ", grammar.name));
        let bytes = match (&grammar.source, crate::assets::current()) {
            (Source::Bundled(file), Some(payload)) => payload.grammar(file).map_err(|e| JsError::new("Error", format!("{e:#}"))),
            (Source::Bundled(file), None) => {
                let path = bundled_dir().join(file);
                std::fs::read(&path)
                    .or_else(|e| built_in(file).ok_or(e))
                    .map_err(|e| JsError::new("Error", node_fs_error(&e, "open", &path.to_string_lossy(), None)))
            }
            (Source::Url(url), _) => {
                if !fetched {
                    first_fetch();
                }
                fetched = true;
                download_file(url)
            }
        };
        let written = bytes
            .and_then(|b| {
                if sha256_hex(&b) == grammar.sha256 {
                    Ok(b)
                } else {
                    Err(JsError::new("Error", format!("{} grammar does not match its pinned sha256", grammar.name)))
                }
            })
            .and_then(|b| {
                let tmp = PathBuf::from(format!("{}.{}.tmp", dest.display(), std::process::id()));
                std::fs::write(&tmp, b).map_err(|e| JsError::new("Error", node_fs_error(&e, "open", &tmp.to_string_lossy(), None)))?;
                std::fs::rename(&tmp, &dest).map_err(|e| JsError::new("Error", node_fs_error(&e, "rename", &tmp.to_string_lossy(), Some(&dest.to_string_lossy()))))
            });
        match written {
            Ok(()) => stdout("Done\n"),
            Err(e) => {
                stdout("Failed\n");
                stderr(&format!("  Error installing {}: {e}\n", grammar.name));
            }
        }
    }
    Ok(fetched)
}

/// `setup`'s own skiplist step: the body when the server answers 2xx,
/// `None` for another status, `Err` when the request fails.
pub fn fetch_skiplist() -> Result<Option<Vec<u8>>, ()> {
    let remote = format!("https://huggingface.co/{}/resolve/main/skiplist.json", crate::embed::COLBERT_MODEL);
    match get(&remote, "node", None, None) {
        Ok(r) if (200..300).contains(&r.status) => Ok(Some(r.body)),
        Ok(_) => Ok(None),
        Err(_) => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_errors_name_the_https_url() {
        let e = hub_error(404, "https://huggingface.co/a/b/resolve/main/config.json");
        assert_eq!(e.to_string(), "ModelFileNotFoundError: Could not locate file: \"https://huggingface.co/a/b/resolve/main/config.json\".");
        assert_eq!(hub_error(418, "u").to_string(), "Error: Error (418) occurred while trying to load file: \"u\".");
    }

    #[test]
    fn external_data_counts_read_as_plus() {
        assert_eq!(js_plus(&serde_json::json!(true)), 1.0);
        assert_eq!(js_plus(&serde_json::json!("2")), 2.0);
        assert!(js_plus(&serde_json::json!({})).is_nan());
    }
}
