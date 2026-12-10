//! `store-access.ts`: the daemon-first read with Node's fallbacks, and the
//! sandbox refusals that exit 2.

use super::home::global_root;
use super::out;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};

pub const SOCKET_DENIED_MESSAGE: &str = "gmax: cannot reach the daemon socket from this sandbox. Add to Claude Code settings: \"sandbox\": {\"network\": {\"allowUnixSockets\": [\"~/.gmax/daemon.sock\"]}}";
pub const LEASE_DENIED_MESSAGE: &str = "gmax: cannot open the store from this sandbox. Add to Claude Code settings: \"sandbox\": {\"filesystem\": {\"allowWrite\": [\"~/.gmax\"]}}";

/// A command's failure as Node ends it.
#[derive(Debug)]
pub enum Failure {
    /// `StoreAccessRefused`: its message on stderr, exit 2.
    Refused(&'static str),
    /// A thrown `Error`: what the command's catch prints, exit 1.
    Error(String),
}

impl Failure {
    pub fn socket() -> Failure {
        Failure::Refused(SOCKET_DENIED_MESSAGE)
    }

    pub fn lease() -> Failure {
        Failure::Refused(LEASE_DENIED_MESSAGE)
    }

    pub fn message(&self) -> &str {
        match self {
            Failure::Refused(m) => m,
            Failure::Error(m) => m,
        }
    }
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        if let Some(io) = e.downcast_ref::<std::io::Error>()
            && is_sandbox_errno(io)
        {
            return Failure::lease();
        }
        Failure::Error(e.to_string())
    }
}

/// `reportStoreAccessRefusal`: true when it printed a refusal (exit 2).
pub fn report_refusal(f: &Failure) -> bool {
    match f {
        Failure::Refused(m) => {
            out::error(m);
            true
        }
        Failure::Error(_) => false,
    }
}

fn is_sandbox_errno(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EPERM | libc::EACCES | libc::EROFS))
}

#[derive(PartialEq, Eq, Debug)]
pub enum DaemonError {
    Ok,
    NoDaemon,
    Sandboxed,
    Other,
}

/// `classifyDaemonError`.
pub fn classify(error: Option<&Value>) -> DaemonError {
    match error {
        None | Some(Value::Null) => DaemonError::Ok,
        Some(Value::String(s)) if s.is_empty() => DaemonError::Ok,
        Some(Value::String(s)) => match s.as_str() {
            "ENOENT" | "ECONNREFUSED" => DaemonError::NoDaemon,
            "EPERM" | "EACCES" | "EROFS" => DaemonError::Sandboxed,
            _ => DaemonError::Other,
        },
        Some(_) => DaemonError::Other,
    }
}

/// `isDaemonBypassed()`.
pub fn daemon_bypassed() -> bool {
    std::env::var("GMAX_NO_DAEMON").as_deref() == Ok("1")
}

fn is_unknown_command(error: Option<&Value>) -> bool {
    error.and_then(Value::as_str).is_some_and(|s| s.starts_with("unknown command"))
}

fn is_oversize(error: Option<&Value>) -> bool {
    error.and_then(Value::as_str).is_some_and(|s| s.to_lowercase().contains("oversize"))
}

/// `defaultDaemonErrorMessage`.
pub fn default_daemon_error(name: &str, resp: &Value) -> String {
    let detail = match (resp.get("hint").and_then(Value::as_str), resp.get("error").and_then(Value::as_str)) {
        (Some(h), _) => format!(": {h}"),
        (None, Some(e)) => format!(": {e}"),
        _ => String::new(),
    };
    format!("Daemon {name} failed{detail}")
}

pub struct StoreRead<'a, T> {
    pub daemon: &'a mut dyn FnMut() -> Value,
    pub in_process: &'a mut dyn FnMut() -> Result<T, Failure>,
    pub render: &'a mut dyn FnMut(Value) -> Result<T, Failure>,
    pub fallback_on_oversize: bool,
    pub extra_fallback: Option<&'a dyn Fn(Option<&Value>) -> bool>,
    pub daemon_error_message: Option<&'a dyn Fn(&Value) -> String>,
    pub skip_daemon: bool,
}

/// `withStoreRead`. The daemon call returns `{ok: false, error}` for socket
/// failures, as `sendDaemonCommand` resolves rather than throws.
pub fn with_store_read<T>(name: &str, o: StoreRead<T>) -> Result<T, Failure> {
    if o.skip_daemon || daemon_bypassed() {
        return (o.in_process)();
    }
    let resp = (o.daemon)();
    if resp.get("ok") == Some(&Value::Bool(true)) {
        return (o.render)(resp);
    }
    let error = resp.get("error");
    let cls = classify(error);
    if cls == DaemonError::Sandboxed {
        return Err(Failure::socket());
    }
    if is_unknown_command(error) {
        return Err(Failure::Error(format!(
            "{}. The daemon is outdated or incompatible; run: gmax watch restart",
            default_daemon_error(name, &resp)
        )));
    }
    if cls == DaemonError::NoDaemon || (o.fallback_on_oversize && is_oversize(error)) || o.extra_fallback.is_some_and(|f| f(error)) {
        if std::env::var("GMAX_DEBUG").as_deref() == Ok("1") {
            out::error(&format!("[{name}] daemon path unavailable: {}", error.map(js_string).unwrap_or_else(|| "undefined".into())));
        }
        return (o.in_process)();
    }
    Err(Failure::Error(match o.daemon_error_message {
        Some(f) => f(&resp),
        None => default_daemon_error(name, &resp),
    }))
}

/// `String(v)` for a JSON value.
pub fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
        other => out::json_stringify(other),
    }
}

/// `probeStoreWritable` reduced to `storeWriteDeniedNotice`.
pub fn store_write_denied_notice() -> Option<String> {
    let dir = global_root();
    let probe = dir.join(format!(".spawn-probe-{}", std::process::id()));
    let attempt = || -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        match std::fs::create_dir(&probe) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let _ = std::fs::remove_dir(&probe);
        Ok(())
    };
    match attempt() {
        Err(e) if is_sandbox_errno(&e) => Some(LEASE_DENIED_MESSAGE.into()),
        _ => None,
    }
}

static NOTICE_PRINTED: AtomicBool = AtomicBool::new(false);

/// `warnStoreWriteDeniedOnce`.
pub fn warn_store_write_denied_once(message: &str) {
    if !NOTICE_PRINTED.swap(true, Ordering::SeqCst) {
        out::error(message);
    }
}
