//! What the installer ports share: Node's `which` probe, the package root,
//! file access with Node's error text, errors as Node prints them, and how
//! an installer ends (`process.exitCode`, a throw, or `process.exit`).

use crate::cli::home::cwd;
use crate::cli::out::{error, node_fs_error};
use crate::walk::node_path;
use serde_json::Value;
use std::process::{Command, Stdio};

/// `String(v)`.
pub use crate::cli::store_access::js_string as js_string_of;
use std::sync::atomic::{AtomicI32, Ordering};

/// A JavaScript error: its name, message and the own properties
/// `util.inspect` prints after the stack.
#[derive(Debug)]
pub struct JsError {
    pub name: &'static str,
    pub message: String,
    pub props: Vec<String>,
}

impl JsError {
    pub fn error(message: impl Into<String>) -> JsError {
        JsError { name: "Error", message: message.into(), props: vec![] }
    }

    pub fn type_error(message: impl Into<String>) -> JsError {
        JsError { name: "TypeError", message: message.into(), props: vec![] }
    }

    /// The `SyntaxError` `JSON.parse(text)` throws.
    pub fn json(text: &str) -> JsError {
        let message = crate::js_json::parse_error(text).unwrap_or_else(|| "Unexpected end of JSON input".into());
        JsError { name: "SyntaxError", message, props: vec![] }
    }

    /// A failed `fs` call: Node's `SystemError` with its errno properties.
    pub fn fs(e: &std::io::Error, syscall: &str, path: &str) -> JsError {
        let message = node_fs_error(e, syscall, path, None);
        let mut props = vec![];
        if let (Some(errno), Some((code, _))) = (e.raw_os_error(), message.split_once(':')) {
            props = vec![
                format!("  errno: -{errno},"),
                format!("  code: {},", js_quote(code)),
                format!("  syscall: {},", js_quote(syscall)),
                format!("  path: {}", js_quote(path)),
            ];
        }
        JsError { name: "Error", message, props }
    }

    /// `` `${err}` ``.
    pub fn text(&self) -> String {
        format!("{}: {}", self.name, self.message)
    }

    /// `util.inspect(err)` without its stack frames, which Node prints
    /// between the first line and the properties.
    pub fn inspect(&self) -> String {
        if self.props.is_empty() {
            return self.text();
        }
        format!("{}\n{}\n}}", self.text(), self.props.join("\n"))
    }
}

/// How an installer stopped early: a throw its caller sees, or
/// `process.exit(code)`, which ends the whole run.
#[derive(Debug)]
pub enum Stop {
    Throw(JsError),
    Exit(i32),
}

impl From<JsError> for Stop {
    fn from(e: JsError) -> Stop {
        Stop::Throw(e)
    }
}

static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

/// `process.exitCode = code`.
pub fn set_exit_code(code: i32) {
    EXIT_CODE.store(code, Ordering::Relaxed);
}

/// `process.exitCode`, 0 when unset.
pub fn exit_code() -> i32 {
    EXIT_CODE.load(Ordering::Relaxed)
}

/// The end of a command's action: its exit code, a throw left unhandled
/// (Node prints it and exits 1), or `process.exit`.
pub fn finish(result: Result<(), Stop>) -> i32 {
    match result {
        Ok(()) => exit_code(),
        Err(Stop::Throw(e)) => {
            error(&e.inspect());
            1
        }
        Err(Stop::Exit(code)) => code,
    }
}

/// `util.inspect` of a string.
pub fn js_quote(s: &str) -> String {
    let q = if !s.contains('\'') { '\'' } else if !s.contains('"') { '"' } else if !s.contains('`') { '`' } else { '\'' };
    let mut out = String::from(q);
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\\' => out.push_str("\\\\"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

/// `String.prototype.trim()`.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// JavaScript truthiness of a JSON value (`None` is `undefined`).
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// `typeof v` for a JSON value, as V8 names it in a TypeError.
pub fn js_type(v: &Value) -> &'static str {
    match v {
        Value::String(_) => "string",
        Value::Number(_) => "number",
        Value::Bool(_) => "boolean",
        _ => "object",
    }
}

/// `JSON.parse(text)`.
pub fn parse_json(text: &str) -> Result<Value, JsError> {
    super::jsobj::js_parse(text).ok_or_else(|| JsError::json(text))
}

/// `os.homedir()`.
pub fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// `path.join(...)`.
pub fn join(parts: &[&str]) -> String {
    parts.iter().skip(1).fold(parts[0].to_string(), |acc, p| node_path::join(&acc, p))
}

/// `path.dirname(p)`.
pub fn dirname(p: &str) -> String {
    node_path::dirname(p).to_string()
}

/// `path.resolve(p)`.
pub fn resolve(p: &str) -> String {
    crate::paths::resolve(&cwd(), p)
}

/// `getPackageRoot()`: `dist/..`, from the Node entry the CLI hands off to.
pub fn package_root() -> String {
    let entry = std::env::var("GMAX_NODE_ENTRY").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| {
        format!("{}/.local/lib/node_modules/grepmax/dist/bin.js", std::env::var("HOME").unwrap_or_default())
    });
    resolve(&dirname(&dirname(&entry)))
}

/// `fs.existsSync(p)`.
pub fn exists(p: &str) -> bool {
    std::fs::metadata(p).is_ok()
}

/// `fs.readFileSync(p, "utf-8")`.
pub fn read(p: &str) -> Result<String, JsError> {
    std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(|e| {
        if e.raw_os_error() == Some(libc::EISDIR) {
            // The read, not the open, fails, and Node names no path.
            let props = vec!["  errno: -21,".into(), "  code: 'EISDIR',".into(), "  syscall: 'read'".into()];
            return JsError { name: "Error", message: "EISDIR: illegal operation on a directory, read".into(), props };
        }
        JsError::fs(&e, "open", p)
    })
}

/// `fs.writeFileSync(p, content)`.
pub fn write(p: &str, content: &str) -> Result<(), JsError> {
    std::fs::write(p, content).map_err(|e| JsError::fs(&e, "open", p))
}

/// `fs.mkdirSync(dir, { recursive: true })`.
pub fn mkdirp(dir: &str) -> Result<(), JsError> {
    std::fs::create_dir_all(dir).map_err(|e| JsError::fs(&e, "mkdir", dir))
}

/// `fs.unlinkSync(p)`.
pub fn unlink(p: &str) -> Result<(), JsError> {
    std::fs::remove_file(p).map_err(|e| JsError::fs(&e, "unlink", p))
}

/// `fs.rmSync(p, { recursive: true, force: true })`.
pub fn rm_rf(p: &str) -> Result<(), JsError> {
    let result = match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
        Err(_) => Ok(()),
    };
    result.map_err(|e| JsError::fs(&e, "rm", p))
}

/// `execSync("which <cmd>")`: its trimmed output when it exits 0. Without
/// `pipe_stderr` the child's stderr is the terminal's, as Node's default.
pub fn which(cmd: &str, pipe_stderr: bool) -> Option<String> {
    let out = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("which {cmd}"))
        .stdin(Stdio::piped())
        .stderr(if pipe_stderr { Stdio::piped() } else { Stdio::inherit() })
        .output()
        .ok()?;
    out.status.success().then(|| js_trim(&String::from_utf8_lossy(&out.stdout)).to_string())
}

/// `commandExists(cmd)` from `plugin.ts`.
pub fn command_exists(cmd: &str) -> bool {
    which(cmd, true).is_some()
}

/// `resolveGmaxBin()`: `which gmax`, else a `gmax` beside the program as
/// invoked, else the bare name.
pub fn resolve_gmax_bin(pipe_stderr: bool) -> String {
    if let Some(bin) = which("gmax", pipe_stderr) {
        return bin;
    }
    let argv0 = std::env::args().next().unwrap_or_default();
    if argv0.contains('/') {
        let candidate = node_path::join(&dirname(&resolve(&argv0)), "gmax");
        if exists(&candidate) {
            return candidate;
        }
    }
    "gmax".into()
}

/// `loadSkill()`: the package's SKILL.md, else `fallback` joined by lines.
pub fn load_skill(fallback: &[&str]) -> String {
    let path = join(&[&package_root(), "plugins", "grepmax", "skills", "grepmax", "SKILL.md"]);
    read(&path).unwrap_or_else(|_| fallback.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_as_util_inspect() {
        assert_eq!(js_quote("a/b"), "'a/b'");
        assert_eq!(js_quote("it's"), "\"it's\"");
        assert_eq!(js_quote("x\ny"), "'x\\ny'");
    }

    #[test]
    fn truthiness() {
        assert!(!truthy(None));
        assert!(!truthy(Some(&Value::from(0))));
        assert!(!truthy(Some(&Value::from(""))));
        assert!(truthy(Some(&serde_json::json!({}))));
    }
}
