//! What every hook shares: stdin read as the JS reads it, the directory a
//! hook passes on (`input.cwd || process.cwd()`), and Node's uncaught errors.

use crate::cli::footer::truthy;
use crate::cli::store_access::js_string;
use serde_json::{Map, Value};
use std::io::Read;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A TypeError Node leaves uncaught: it prints the stack and exits 1, and
/// nothing after the throw runs. The text is the stack's error line.
#[derive(Debug, PartialEq)]
pub struct Crash(pub String);

/// `input.<key>` on whatever `JSON.parse` returned: `null` throws.
pub fn field<'a>(input: &'a Value, key: &str) -> Result<Option<&'a Value>, Crash> {
    if input.is_null() {
        return Err(Crash(format!("TypeError: Cannot read properties of null (reading '{key}')")));
    }
    Ok(input.get(key))
}

/// Stdin as utf-8 text, until it ends or `timeout` passes. `None` is a
/// timeout; with `keep_partial` it carries what arrived by then.
fn read_stdin(timeout: Duration, keep_partial: bool) -> Option<String> {
    let data = Arc::new(Mutex::new(Vec::new()));
    let (done, ended) = mpsc::channel();
    let sink = Arc::clone(&data);
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut chunk = [0u8; 65536];
        loop {
            match stdin.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => sink.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&chunk[..n]),
            }
        }
        let _ = done.send(());
    });
    let finished = ended.recv_timeout(timeout).is_ok();
    if !finished && !keep_partial {
        return None;
    }
    let bytes = data.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_or_empty(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| Value::Object(Map::new()))
}

/// `readHookInput(timeoutMs)` of `watch-lease.js`: what arrived by the
/// timeout is parsed too, and anything unparseable is `{}`.
pub fn read_hook_input(timeout_ms: u64) -> Value {
    let text = read_stdin(Duration::from_millis(timeout_ms), true).unwrap_or_default();
    if text.is_empty() { Value::Object(Map::new()) } else { parse_or_empty(&text) }
}

/// `readStdin()` of `pre-grep.js`: `{}` at the 1 s timeout.
pub fn read_pre_grep_input() -> Value {
    match read_stdin(Duration::from_millis(1000), false) {
        Some(text) => parse_or_empty(&text),
        None => Value::Object(Map::new()),
    }
}

/// `process.cwd()`.
pub fn process_cwd() -> String {
    std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "/".into())
}

/// The directory a hook passes on: the first truthy candidate, else
/// `process.cwd()`. JSON can make it a non-string, which `path.resolve`
/// rejects where the JS reaches it.
#[derive(Debug, Clone)]
pub enum Dir {
    Path(String),
    Other(Value),
}

impl Dir {
    /// `a || b || process.cwd()`.
    pub fn first_truthy(candidates: &[Option<&Value>]) -> Dir {
        match candidates.iter().find(|v| truthy(**v)) {
            Some(Some(v)) => Dir::of(v),
            _ => Dir::Path(process_cwd()),
        }
    }

    pub fn of(v: &Value) -> Dir {
        match v {
            Value::String(s) => Dir::Path(s.clone()),
            other => Dir::Other(other.clone()),
        }
    }

    /// `String(dir)`, as `String.prototype.startsWith` reads it.
    pub fn text(&self) -> String {
        match self {
            Dir::Path(p) => p.clone(),
            Dir::Other(v) => js_string(v),
        }
    }

    /// The path `repo-status.js` reads. A non-string throws in
    /// `canonical(dir)`. A relative path that does not exist resolves against
    /// the process cwd here, as `path.resolve` does, because the shared
    /// `canonical` falls back to resolving against `/`.
    pub fn status_path(&self) -> Result<String, Crash> {
        match self {
            Dir::Path(p) => Ok(p.clone()),
            Dir::Other(v) => Err(Crash(format!(
                "TypeError [ERR_INVALID_ARG_TYPE]: The \"paths[0]\" argument must be of type string. Received {}",
                received(v)
            ))),
        }
    }
}

/// How Node's ERR_INVALID_ARG_TYPE names a value that is not a string.
fn received(v: &Value) -> String {
    match v {
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0);
            let shown = if f == 0.0 && f.is_sign_negative() { "-0".into() } else { crate::cli::out::js_number(f) };
            format!("type number ({shown})")
        }
        Value::Bool(b) => format!("type boolean ({b})"),
        Value::Array(_) => "an instance of Array".into(),
        Value::Object(_) => "an instance of Object".into(),
        Value::Null => "null".into(),
        Value::String(s) => format!("type string ('{s}')"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dir_takes_the_first_truthy_candidate() {
        let a = json!("");
        let b = json!("/x");
        assert!(matches!(Dir::first_truthy(&[Some(&a), Some(&b)]), Dir::Path(p) if p == "/x"));
        let zero = json!(0);
        assert!(matches!(Dir::first_truthy(&[Some(&zero), None]), Dir::Path(p) if p == process_cwd()));
        let n = json!(7);
        assert!(matches!(Dir::first_truthy(&[Some(&n)]), Dir::Other(_)));
    }

    #[test]
    fn non_string_dirs_throw_as_path_resolve_does() {
        let cases = [
            (json!(7), "Received type number (7)"),
            (json!(true), "Received type boolean (true)"),
            (json!(["x"]), "Received an instance of Array"),
            (json!({"a": 1}), "Received an instance of Object"),
            (json!(1e21), "Received type number (1e+21)"),
        ];
        for (v, tail) in cases {
            let Err(Crash(line)) = Dir::of(&v).status_path() else { panic!("{v} did not throw") };
            assert!(line.starts_with("TypeError [ERR_INVALID_ARG_TYPE]: The \"paths[0]\" argument must be of type string. "));
            assert!(line.ends_with(tail), "{line}");
        }
    }

    #[test]
    fn null_input_throws_on_the_first_read() {
        assert_eq!(field(&Value::Null, "cwd"), Err(Crash("TypeError: Cannot read properties of null (reading 'cwd')".into())));
        assert_eq!(field(&json!([1]), "cwd"), Ok(None));
        assert_eq!(field(&json!("text"), "cwd"), Ok(None));
    }
}
