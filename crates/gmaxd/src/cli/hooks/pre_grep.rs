//! `plugins/grepmax/hooks/pre-grep.js`: a PreToolUse hint for Grep and Bash
//! when a search looks conceptual. It never blocks or changes the call.
//! The JS regexes are written out by hand: JavaScript's `\s` and `trim()`
//! take a different whitespace set from Rust's, and its `\b` and `\w` are
//! ASCII.

use super::input::{Crash, Dir, field, read_pre_grep_input};
use crate::cli::repo_status::read_repo_status;
use crate::cli::store_access::js_string;
use crate::walk::node_path;
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

/// JavaScript's WhiteSpace and LineTerminator, what `\s` and `trim()` match.
fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// What `.` does not match without the `s` flag.
fn line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

const CODE_KEYWORDS: [&str; 17] = [
    "class", "function", "const", "let", "var", "import", "export", "return", "extends", "implements", "interface", "type", "enum", "struct", "def", "async", "await",
];

/// `CODE_KEYWORDS.test(s)`: a keyword with an ASCII word boundary on each side.
fn has_code_keyword(s: &str) -> bool {
    CODE_KEYWORDS.iter().any(|kw| {
        s.match_indices(kw).any(|(i, _)| {
            let before = s[..i].chars().next_back().is_none_or(|c| !word_char(c));
            let after = s[i + kw.len()..].chars().next().is_none_or(|c| !word_char(c));
            before && after
        })
    })
}

/// `s.replace(WORD_FUZZ, with)`: `.?`, `-?` and `\s` with an optional `?`
/// or `*`, the light fuzz agents put inside a guessed word.
fn replace_fuzz(s: &str, with: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with(".?") || rest.starts_with("-?") {
            out.push_str(with);
            rest = &rest[2..];
        } else if rest.starts_with("\\s") {
            out.push_str(with);
            rest = &rest[2..];
            if rest.starts_with('?') || rest.starts_with('*') {
                rest = &rest[1..];
            }
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// `.replace(/^\(\?i\)/, "").replace(/^\((.*)\)$/, "$1")`.
fn strip_flag_and_parens(s: &str) -> &str {
    let s = s.strip_prefix("(?i)").unwrap_or(s);
    match s.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
        Some(inner) if !inner.contains(line_terminator) => inner,
        _ => s,
    }
}

fn plain_lowercase_word(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase())
}

/// `guessedWordCount(pattern)`: plain lowercase words in an alternation of
/// 3 or more, the shape of a grep guessing at a behavior's vocabulary.
fn guessed_word_count(pattern: &str) -> usize {
    let alternatives: Vec<&str> = strip_flag_and_parens(pattern).split('|').collect();
    if alternatives.len() < 3 {
        return 0;
    }
    alternatives
        .iter()
        .map(|alt| replace_fuzz(alt, ""))
        .filter(|word| plain_lowercase_word(word) && !has_code_keyword(word))
        .count()
}

/// `isConceptualQuery(pattern)`: 3 or more natural-language words, or an
/// alternation with 3 or more guessed plain words.
fn is_conceptual_query(pattern: &Value) -> bool {
    let Some(pattern) = pattern.as_str().filter(|p| !p.is_empty()) else { return false };
    let trimmed = pattern.trim_matches(js_space);
    if trimmed.contains('|') {
        return guessed_word_count(trimmed) >= 3;
    }
    let words = if trimmed.is_empty() { 1 } else { trimmed.split(js_space).filter(|w| !w.is_empty()).count() };
    if words < 3 {
        return false;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let regex_special = trimmed.contains(|c: char| "[](){}\\^$+*?|".contains(c));
    let camel = chars.windows(2).any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase());
    // PASCAL_CASE (`\b[A-Z][a-z]+[A-Z]`) holds only where CAMEL_CASE does.
    let snake = chars.windows(2).any(|w| w[0] == '_' && w[1].is_ascii_lowercase());
    let squeezed: String = trimmed.chars().filter(|c| !js_space(*c)).collect();
    let all_caps = !squeezed.is_empty() && squeezed.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
    !(regex_special
        || trimmed.contains('/')
        || camel
        || snake
        || has_code_keyword(trimmed)
        || all_caps
        || trimmed.contains('.')
        || trimmed.contains(['\'', '"']))
}

const VALUE_FLAGS: [&str; 29] = [
    "-g", "--glob", "-t", "--type", "-T", "--type-not", "-A", "--after-context", "-B", "--before-context", "-C", "--context", "-m", "--max-count", "-d", "--max-depth",
    "--include", "--exclude", "--exclude-dir", "--sort", "--sortr", "--color", "--colors", "-j", "--threads", "-M", "--max-columns", "--replace", "--max-filesize",
];
const NOT_A_PATTERN_SEARCH: [&str; 6] = ["--fixed-strings", "--file", "--files", "--type-list", "--help", "--version"];
const FILE_FILTER_FLAGS: [&str; 5] = ["-g", "--glob", "-t", "--type", "--include"];

fn value_flag(name: &str) -> bool {
    VALUE_FLAGS.contains(&name)
}

fn file_filter_flag(name: &str) -> bool {
    FILE_FILTER_FLAGS.contains(&name)
}

/// Whether a `/`-separated segment of `path` is one of `names`, as
/// `(^|\/)(names)(\/|$)` matches.
fn has_segment(path: &str, names: &[&str]) -> bool {
    path.split('/').any(|seg| names.contains(&seg))
}

/// `DOCS_PATH`: a search kept to docs or plans is reading prose.
fn docs_path(path: &str) -> bool {
    has_segment(path, &["doc", "docs", "plans"])
}

/// `NOT_SOURCE`: logs, data and output are filtered with a search, not
/// explored with one.
fn not_source(path: &str) -> bool {
    [".log", ".ndjson", ".jsonl", ".json", ".csv", ".txt"].iter().any(|ext| path.ends_with(ext)) || has_segment(path, &["log", "logs", "tmp"]) || path.contains('$')
}

/// `/\.\w+$/`.
fn has_extension(path: &str) -> bool {
    let tail = path.len() - path.trim_end_matches(word_char).len();
    tail > 0 && path[..path.len() - tail].ends_with('.')
}

/// `isMarkdownFilter(value)`.
fn is_markdown_filter(value: Option<&str>) -> bool {
    value.is_some_and(|v| !v.starts_with('!') && (v == "md" || v == "markdown" || v.ends_with(".md") || v.ends_with(".mdx")))
}

enum Token {
    Word(String),
    Op(String),
}

/// `shellTokens(command)`: the command's words and control operators, with
/// quotes removed.
fn shell_tokens(command: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                word.get_or_insert_with(String::new).push(c);
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
            word.get_or_insert_with(String::new);
        } else if c == '\\' {
            let w = word.get_or_insert_with(String::new);
            w.push(c);
            if let Some(next) = chars.next() {
                w.push(next);
            }
        } else if js_space(c) && c != '\n' {
            if let Some(w) = word.take() {
                tokens.push(Token::Word(w));
            }
        } else if ";&|()\n".contains(c) {
            if let Some(w) = word.take() {
                tokens.push(Token::Word(w));
            }
            let doubled = (c == '&' || c == '|') && chars.peek() == Some(&c);
            if doubled {
                chars.next();
                tokens.push(Token::Op(format!("{c}{c}")));
            } else {
                tokens.push(Token::Op(c.to_string()));
            }
        } else {
            word.get_or_insert_with(String::new).push(c);
        }
    }
    if let Some(w) = word {
        tokens.push(Token::Word(w));
    }
    tokens
}

/// The JS `pattern` variable: `null` until set, and `undefined` after reading
/// past the arguments, which `??=` still replaces but `=== null` does not.
#[derive(PartialEq)]
enum Pattern {
    Null,
    Undefined,
    Text(String),
}

impl Pattern {
    fn from(v: Option<&String>) -> Pattern {
        v.map_or(Pattern::Undefined, |s| Pattern::Text(s.clone()))
    }

    fn unset(&self) -> bool {
        !matches!(self, Pattern::Text(_))
    }
}

/// `searchPattern(head, args, cwd)`: the pattern of one rg or grep, or
/// `None` when the run is not a code search.
fn search_pattern(head: &str, args: &[String], cwd: &str) -> Option<String> {
    let mut positional: Vec<String> = Vec::new();
    let mut pattern = Pattern::Null;
    let mut file_filters: Vec<Option<String>> = Vec::new();
    let mut recursive = head == "rg";
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            positional.extend(args[i + 1..].iter().cloned());
            break;
        }
        if arg.starts_with("--") {
            let name = arg.split('=').next().unwrap_or("");
            if NOT_A_PATTERN_SEARCH.contains(&name) {
                return None;
            }
            if name == "--recursive" {
                recursive = true;
            }
            if name == "--regexp" {
                if pattern.unset() {
                    pattern = if arg.contains('=') {
                        Pattern::Text(arg[9..].to_string())
                    } else {
                        i += 1;
                        Pattern::from(args.get(i))
                    };
                }
            } else if value_flag(name) {
                let value = if arg.contains('=') {
                    Some(arg[name.len() + 1..].to_string())
                } else {
                    i += 1;
                    args.get(i).cloned()
                };
                if file_filter_flag(name) {
                    file_filters.push(value);
                }
            }
        } else if arg.starts_with('-') && arg.chars().count() > 1 {
            let prefix = arg.get(..2);
            if value_flag(arg) && arg.len() == 2 {
                i += 1;
                let value = args.get(i).cloned();
                if file_filter_flag(arg) {
                    file_filters.push(value);
                }
            } else if let Some(prefix) = prefix.filter(|p| value_flag(p)) {
                if file_filter_flag(prefix) {
                    file_filters.push(Some(arg[2..].to_string()));
                }
            } else {
                if arg.contains(['F', 'f']) {
                    return None;
                }
                if head != "rg" && arg.contains(['r', 'R']) {
                    recursive = true;
                }
                if arg.ends_with('e') && pattern.unset() {
                    i += 1;
                    pattern = Pattern::from(args.get(i));
                }
            }
        } else {
            positional.push(arg.clone());
        }
        i += 1;
    }
    if !recursive {
        return None;
    }
    if pattern == Pattern::Null {
        pattern = if positional.is_empty() { Pattern::Undefined } else { Pattern::Text(positional.remove(0)) };
    }
    if !file_filters.is_empty() && file_filters.iter().all(|f| is_markdown_filter(f.as_deref())) {
        return None;
    }
    if !positional.is_empty() && positional.iter().all(|p| docs_path(p)) {
        return None;
    }
    for path in &positional {
        if not_source(path) || has_extension(path) {
            return None;
        }
        if (path.starts_with('/') && !path.starts_with(cwd)) || path.starts_with('~') {
            return None;
        }
    }
    match pattern {
        Pattern::Text(p) => Some(p.replace("\\|", "|")),
        _ => None,
    }
}

/// `/^\w+=/`: an environment assignment ahead of the command.
fn is_assignment(word: &str) -> bool {
    let name = word.len() - word.trim_start_matches(word_char).len();
    name > 0 && word[name..].starts_with('=')
}

/// `shellSearchPatterns(command, cwd)`: the patterns of the rg and grep
/// commands that start a pipeline. A later stage filters another command's
/// output, and a heredoc body is not a command.
fn shell_search_patterns(command: Option<&Value>, cwd: &str) -> Vec<String> {
    let Some(command) = command.and_then(Value::as_str).filter(|c| !c.contains("<<")) else { return vec![] };
    let tokens = shell_tokens(command);
    fn word(t: Option<&Token>) -> Option<&str> {
        match t {
            Some(Token::Word(w)) => Some(w.as_str()),
            _ => None,
        }
    }
    let mut patterns = Vec::new();
    for i in 0..tokens.len() {
        let starts_pipeline = i == 0 || matches!(&tokens[i - 1], Token::Op(op) if op != "|");
        if !starts_pipeline || matches!(tokens[i], Token::Op(_)) {
            continue;
        }
        let mut at = i;
        while word(tokens.get(at)).is_some_and(is_assignment) {
            at += 1;
        }
        let head = word(tokens.get(at)).unwrap_or("").rsplit('/').next().unwrap_or("");
        if !matches!(head, "rg" | "grep" | "egrep") {
            continue;
        }
        let args: Vec<String> = tokens[at + 1..].iter().map_while(|t| word(Some(t)).map(str::to_string)).collect();
        if let Some(p) = search_pattern(head, &args, cwd).filter(|p| !p.is_empty()) {
            patterns.push(p);
        }
    }
    patterns
}

/// `grepIsDocsOnly(input)`: a Grep kept to docs or plans by its path, glob
/// or type.
fn grep_is_docs_only(tool_input: Option<&Value>) -> bool {
    let get = |k: &str| tool_input.and_then(|t| t.get(k)).and_then(Value::as_str);
    get("path").is_some_and(docs_path) || is_markdown_filter(get("glob")) || is_markdown_filter(get("type"))
}

/// `queryFromPattern(pattern)`: the phrase, or the plain words of a guessed
/// alternation with its fuzz turned into spaces.
fn query_from_pattern(pattern: &str) -> String {
    let body = replace_fuzz(strip_flag_and_parens(pattern.trim_matches(js_space)), " ");
    let mut words: Vec<&str> = Vec::new();
    for word in body.split(|c: char| c == '|' || js_space(c)) {
        let shaped = word.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if shaped && !has_code_keyword(word) && !words.contains(&word) {
            words.push(word);
        }
    }
    words.truncate(8);
    words.join(" ")
}

/// `os.tmpdir()`.
fn tmpdir() -> String {
    let dir = ["TMPDIR", "TMP", "TEMP"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty())).unwrap_or_else(|| "/tmp".into());
    match dir.strip_suffix('/') {
        Some(trimmed) if dir.len() > 1 => trimmed.to_string(),
        _ => dir,
    }
}

const BASH_HINT_INTERVAL_MS: f64 = 30.0 * 60.0 * 1000.0;

/// `bashHintIsDue(sessionId)`: a Bash hint shows at most once per 30
/// minutes per session.
fn bash_hint_is_due(session_id: Option<&Value>, tmp: &str) -> bool {
    let id = match session_id {
        None | Some(Value::Null) => "unknown".to_string(),
        Some(v) => js_string(v),
    };
    let id: String = id.chars().filter(|c| word_char(*c)).collect();
    let name = format!("gmax-search-hint-{id}");
    let marker = if node_path::is_absolute(tmp) { node_path::join(tmp, &name) } else { format!("{tmp}/{name}") };
    if let Ok(md) = std::fs::metadata(&marker) {
        let mtime = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64);
        if now - mtime < BASH_HINT_INTERVAL_MS {
            return false;
        }
    }
    let _ = std::fs::write(&marker, "");
    true
}

/// `main()` of `pre-grep.js`.
pub fn run() -> Result<(), Crash> {
    let input = read_pre_grep_input();
    let cwd = Dir::first_truthy(&[field(&input, "cwd")?]);
    let is_bash = input.get("tool_name").and_then(Value::as_str) == Some("Bash");
    let tool_input = input.get("tool_input");
    let patterns: Vec<Value> = if is_bash {
        shell_search_patterns(tool_input.and_then(|t| t.get("command")), &cwd.text()).into_iter().map(Value::String).collect()
    } else {
        vec![tool_input.and_then(|t| t.get("pattern")).cloned().unwrap_or(Value::Null)]
    };
    let Some(conceptual) = patterns.iter().find(|p| is_conceptual_query(p)).and_then(Value::as_str) else { return Ok(()) };
    if !is_bash && grep_is_docs_only(tool_input) {
        return Ok(());
    }
    let status = read_repo_status(Some(&cwd.status_path()?));
    let Some(hint) = status.get("cliHint").and_then(Value::as_str).filter(|h| !h.is_empty()) else { return Ok(()) };
    if is_bash && !bash_hint_is_due(input.get("session_id"), &tmpdir()) {
        return Ok(());
    }
    let query = query_from_pattern(conceptual);
    let command = if query.is_empty() {
        hint.replacen("<concept>", "<question in plain words>", 1)
    } else {
        format!("{} -m 5", hint.replacen("<concept>", &query, 1))
    };
    let exact = if is_bash { "rg" } else { "Grep" };
    let context = if status.get("houseRules") == Some(&Value::Bool(true)) {
        format!("This repo has a semantic index: when you are guessing names for a behavior, run {command} first, then Read the file:line pointers it returns. Use {exact} for exact names and honor explicit query/startup limits.")
    } else {
        format!("This repo has a semantic index: when you are guessing names for a behavior, search it first with the gmax semantic_search tool if it is in your tool list, otherwise run {command}. Then Read the file:line pointers it returns. Use {exact} for exact names.")
    };
    super::emit("PreToolUse", &context);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn conceptual(p: &str) -> bool {
        is_conceptual_query(&json!(p))
    }

    #[test]
    fn conceptual_queries_follow_the_js_rules() {
        assert!(conceptual("where is the session lease renewed"));
        assert!(conceptual("Some Pascal Case"));
        assert!(!conceptual("lease renewed"));
        assert!(!conceptual("getUserById lookup here"));
        assert!(!conceptual("import the module now"));
        assert!(conceptual("importer of modules"), "a keyword needs a word boundary");
        assert!(!conceptual("ALL CAPS HERE"));
        assert!(conceptual("(?i)keep.?alive|heartbeat|ping"));
        assert!(!conceptual("class|function|const|foo"));
        assert!(!is_conceptual_query(&json!(42)));
    }

    #[test]
    fn whitespace_is_javascripts() {
        assert!(conceptual("where\u{feff}is lease"), "U+FEFF separates words in JS");
        assert!(!conceptual("where\u{85}is lease"), "U+0085 does not");
        assert!(conceptual("\u{2028}lease renew now\u{2028}"));
    }

    #[test]
    fn fuzz_and_parens_strip_as_the_regexes_do() {
        assert_eq!(replace_fuzz("keep.?alive|dry\\s?run|a\\s*b|re-?login|x\\sy", ""), "keepalive|dryrun|ab|relogin|xy");
        assert_eq!(strip_flag_and_parens("(?i)(a|b)"), "a|b");
        assert_eq!(strip_flag_and_parens("(a|b\nc)"), "(a|b\nc)");
        assert_eq!(strip_flag_and_parens("("), "(");
        assert_eq!(query_from_pattern("(keep.?alive|NoOp|heartbeat|ping)"), "keep alive NoOp heartbeat ping");
        assert_eq!(query_from_pattern("const-thing sub-agent start"), "sub-agent start");
    }

    fn patterns(cmd: &str) -> Vec<String> {
        shell_search_patterns(Some(&json!(cmd)), "/w/repo")
    }

    #[test]
    fn shell_searches_read_like_the_js_tokenizer() {
        assert_eq!(patterns(r#"rg -n "where is it" src"#), ["where is it"]);
        assert!(patterns(r#"cat x | rg "where is it""#).is_empty());
        assert_eq!(patterns(r#"false || rg "a b c""#), ["a b c"]);
        assert_eq!(patterns(r#"FOO=1 /usr/bin/rg "a b c""#), ["a b c"]);
        assert!(patterns(r#"grep "a b c" README"#).is_empty(), "grep without -r does not recurse");
        assert_eq!(patterns(r#"grep -r "a\|b\|c" src"#), ["a|b|c"]);
        assert!(patterns("rg -g '*.md' \"a b c\"").is_empty());
        assert_eq!(patterns("rg -e x -e y"), ["x"], "a second -e is not consumed once the pattern is set");
        assert!(patterns("rg -e").is_empty());
        assert!(patterns(r#"rg "a b c" /etc"#).is_empty());
        assert_eq!(patterns(r#"rg "a b c" /w/repo/src"#), ["a b c"]);
        assert!(patterns(r#"rg "a b c" <<EOF"#).is_empty());
    }

    #[test]
    fn extensions_and_assignments() {
        assert!(has_extension("src/foo.ts"));
        assert!(!has_extension("."));
        assert!(!has_extension("src"));
        assert!(is_assignment("FOO_1=x"));
        assert!(!is_assignment("=x"));
        assert!(!is_assignment("rg"));
    }
}
