//! `src/lib/llm/diff.ts`: a commit's diff, metadata, changed files and
//! churn from git, and the symbols and languages a diff touches.

use anyhow::{Result, bail};
use regex::Regex;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub const DIFF_MAX_LINES: usize = 500;
pub const SYMBOL_MAX: usize = 10;
/// `execFileSync`'s default `maxBuffer`.
const MAX_BUFFER: usize = 1024 * 1024;
const GIT_TIMEOUT: Duration = Duration::from_millis(10_000);

const KEYWORD_SKIP: &[&str] = &[
    "public", "private", "internal", "protected", "open", "final", "static", "override", "class", "struct", "enum",
    "func", "function", "def", "const", "let", "var", "export", "async", "await", "import", "return", "if", "else",
    "for", "while", "switch", "case", "guard", "interface", "abstract", "sealed", "data", "suspend", "inline",
    "typealias", "extension", "protocol", "throws", "mutating", "nonmutating", "convenience", "required", "weak",
    "unowned", "lazy", "dynamic", "optional", "objc", "nonisolated", "isolated", "consuming", "borrowing",
];

/// JavaScript's `\s`.
const JS_SPACE: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

static DECL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?:function|class|struct|enum|interface|func|def){JS_SPACE}+([a-zA-Z_][a-zA-Z0-9_]*)")).unwrap()
});
static IDENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-zA-Z_][a-zA-Z0-9_]*").unwrap());
static HUNK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^@@[^@]*@@{JS_SPACE}*")).unwrap());
static LANG_MAP: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"\.(ts|tsx|js|jsx)$", "typescript"),
        (r"\.swift$", "swift"),
        (r"\.(kt|kts)$", "kotlin"),
        (r"\.py$", "python"),
        (r"\.go$", "go"),
        (r"\.rs$", "rust"),
    ]
    .into_iter()
    .map(|(re, lang)| (Regex::new(re).unwrap(), lang))
    .collect()
});

#[derive(Clone, Debug, PartialEq)]
pub struct CommitInfo {
    pub hash: String,
    pub short: String,
    pub message: String,
    pub author: String,
    pub date: String,
}

/// `execFileSync("git", args, { cwd: root, timeout: 10 s })`: the output, or
/// an error on a failed exit, a timeout, or more than 1 MiB of output.
fn git(args: &[&str], root: &str) -> Result<String> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    drop(child.stdin.take());
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(MAX_BUFFER as u64 + 1).read_to_end(&mut buf);
        buf
    });
    let err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
    });
    let started = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break Some(s);
        }
        if started.elapsed() > GIT_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let buf = out.join().unwrap_or_default();
    let _ = err.join();
    match status {
        None => bail!("spawnSync git ETIMEDOUT"),
        Some(_) if buf.len() > MAX_BUFFER => bail!("spawnSync git ENOBUFS"),
        Some(s) if !s.success() => bail!("Command failed: git {}", args.join(" ")),
        Some(_) => Ok(String::from_utf8_lossy(&buf).into_owned()),
    }
}

/// The unified diff of a commit, cut at 500 lines; `None` for an empty diff
/// or a ref git refuses.
pub fn extract_diff(reference: &str, root: &str) -> Option<String> {
    let raw = git(&["diff-tree", "-p", "--no-commit-id", reference], root).ok()?;
    if super::js::trim(&raw).is_empty() {
        return None;
    }
    let lines: Vec<&str> = raw.split('\n').collect();
    if lines.len() <= DIFF_MAX_LINES {
        return Some(raw);
    }
    let mut truncated: Vec<String> = lines[..DIFF_MAX_LINES].iter().map(|s| s.to_string()).collect();
    truncated.push(String::new());
    truncated.push(format!("... [truncated — {} total lines, showing first {DIFF_MAX_LINES}]", lines.len()));
    Some(truncated.join("\n"))
}

/// `readCommitInfo`: errors when git refuses the ref.
pub fn read_commit_info(reference: &str, root: &str) -> Result<CommitInfo> {
    let raw = git(&["log", "-1", "--format=%H|%h|%s|%an|%ai", reference], root)?;
    let parts: Vec<&str> = super::js::trim(&raw).split('|').collect();
    let n = parts.len();
    let at = |i: Option<usize>| i.and_then(|i| parts.get(i)).map(|s| s.to_string()).unwrap_or_else(|| "undefined".into());
    Ok(CommitInfo {
        hash: at(Some(0)),
        short: at(Some(1)),
        message: if n > 4 { parts[2..n - 2].join("|") } else { String::new() },
        author: at(n.checked_sub(2)),
        date: at(n.checked_sub(1)),
    })
}

pub fn extract_changed_files(reference: &str, root: &str) -> Vec<String> {
    match git(&["diff-tree", "--no-commit-id", "--name-only", "-r", reference], root) {
        Ok(raw) => super::js::trim(&raw).split('\n').filter(|s| !s.is_empty()).map(str::to_string).collect(),
        Err(_) => vec![],
    }
}

/// `fileChurn`: commits that touched the file; 0 on any error.
pub fn file_churn(file: &str, root: &str) -> f64 {
    if file.is_empty() {
        return 0.0;
    }
    let rel = if file.starts_with(root) {
        let cut = if root.ends_with('/') { root.len() } else { root.len() + 1 };
        file.get(cut..).unwrap_or("")
    } else {
        file
    };
    match git(&["rev-list", "--count", "HEAD", "--", rel], root) {
        Ok(raw) => {
            let n = super::js::parse_int(super::js::trim(&raw));
            if n.is_finite() { n } else { 0.0 }
        }
        Err(_) => 0.0,
    }
}

/// `extractSymbols`: the last identifier of each hunk header's context, then
/// names declared on added lines; 2 characters or more, at most 10.
pub fn extract_symbols(diff: &str) -> Vec<String> {
    let mut symbols: indexmap::IndexSet<String> = indexmap::IndexSet::new();
    for line in diff.split('\n') {
        if line.starts_with("@@") {
            let ctx = HUNK_RE.replace(line, "");
            if ctx.is_empty() {
                continue;
            }
            let last = IDENT_RE.find_iter(&ctx).map(|m| m.as_str()).filter(|w| !KEYWORD_SKIP.contains(w)).last();
            if let Some(ident) = last {
                symbols.insert(ident.to_string());
            }
            continue;
        }
        if line.starts_with('+') && !line.starts_with("+++") {
            for c in DECL_RE.captures_iter(line) {
                symbols.insert(c[1].to_string());
            }
        }
    }
    symbols.into_iter().filter(|s| s.encode_utf16().count() >= 2).take(SYMBOL_MAX).collect()
}

pub fn detect_languages(files: &[String]) -> Vec<String> {
    let mut langs: indexmap::IndexSet<String> = indexmap::IndexSet::new();
    for file in files {
        if let Some((_, lang)) = LANG_MAP.iter().find(|(re, _)| re.is_match(file)) {
            langs.insert(lang.to_string());
        }
    }
    langs.into_iter().collect()
}
