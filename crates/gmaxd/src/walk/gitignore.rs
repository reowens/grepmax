//! The `ignore` npm package, 7.0.17 (`node_modules/ignore/index.js`), as
//! gmax uses it: `ignore().add(patterns)` and `.ignores(path)`. Each rule is
//! turned into the same regular expression source the JavaScript builds, then
//! compiled with `fancy_regex` (the sources use lookahead). `checkIgnore` and
//! `checkRegex` are left out: gmax never calls them.
//!
//! The library's default is `ignoreCase: true`, so every rule compiles with
//! `(?i)`. JavaScript's non-Unicode `i` folds only through `toUpperCase` and
//! never maps a non-ASCII letter onto ASCII; Rust folds by Unicode simple case
//! folding, so `ſ` and the Kelvin sign also match `s` and `k` here. JavaScript
//! also counts UTF-16 units, so `?` matches half of an astral character there.

use fancy_regex::{Captures, Regex};
use std::collections::HashMap;
use std::sync::LazyLock;

const BOM: char = '\u{FEFF}';
const PLACEHOLDER: char = '\u{0000}';
const TRAILING_WILDCARD: char = '\u{E000}';
const TRAILING_DOUBLESTAR: char = '\u{E001}';
const NEVER_MATCH: &str = "[]";
const WILDCARD: &str = "[^\\/]*";
const NON_SLASH: &str = "(?!\\/)";
const CLASS_MEMBERS_TO_ESCAPE: &str = "\\]^-[";

fn re(src: &str) -> Regex {
    Regex::new(src).expect("static regex")
}

static REGEX_LITERAL_SPECIAL: LazyLock<Regex> = LazyLock::new(|| re(r"[.*+?()\[\]{}^$|\\/]"));
static REGEX_ANCHORED_GLOBSTAR: LazyLock<Regex> = LazyLock::new(|| re(r"^/\*{2,}$"));
static REGEX_INNER_SLASH: LazyLock<Regex> = LazyLock::new(|| re(r"/(?!$)"));
static REGEX_RESTORE_PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| re("\u{0000}(\\d+)\u{0000}"));
static REGEX_REPLACE_TRAILING_WILDCARD: LazyLock<Regex> = LazyLock::new(|| re("(^|\\\\/)?\u{E000}$"));
static REGEX_REPLACE_TRAILING_DOUBLESTAR: LazyLock<Regex> = LazyLock::new(|| re("\u{E001}$"));

fn posix_class(name: &str) -> Option<&'static str> {
    Some(match name {
        "alnum" => "0-9A-Za-z",
        "alpha" => "A-Za-z",
        "blank" => " \\t",
        "cntrl" => "\\x00-\\x1f\\x7f",
        "digit" => "0-9",
        "graph" => "!-.0-~",
        "lower" => "a-z",
        "print" => " -.0-~",
        "punct" => "!-.:-@\\[-`{-~",
        "space" => " \\t\\n\\r",
        "upper" => "A-Z",
        "xdigit" => "0-9A-Fa-f",
        _ => return None,
    })
}

fn escape_member(c: char) -> String {
    if CLASS_MEMBERS_TO_ESCAPE.contains(c) { format!("\\{c}") } else { c.to_string() }
}

fn class_source(negated: bool, body: &str) -> String {
    if negated {
        return format!("[^\\/{body}]");
    }
    let source = format!("[{body}]");
    let matches_slash = compile_js(&source, false).map(|r| r.is_match("/").unwrap_or(false)).unwrap_or(false);
    if matches_slash { format!("{NON_SLASH}{source}") } else { source }
}

/// `scanBracket`: the bracket expression starting at `p[start] == '['`, or
/// `None` when it never closes.
fn scan_bracket(p: &[char], start: usize) -> Option<(usize, String)> {
    let length = p.len();
    let mut index = start + 1;
    let mut negated = false;
    if matches!(p.get(index), Some('!') | Some('^')) {
        negated = true;
        index += 1;
    }
    let mut body = String::new();
    let mut prev: Option<char> = None;
    loop {
        let c = *p.get(index)?;
        if c == '\\' {
            index += 1;
            let escaped = *p.get(index)?;
            body += &escape_member(escaped);
            prev = Some(escaped);
        } else if c == '-' && prev.is_some() && index + 1 < length && p[index + 1] != ']' {
            index += 1;
            let mut to = p[index];
            if to == '\\' {
                index += 1;
                to = *p.get(index)?;
            }
            if prev.unwrap() <= to {
                body += &format!("-{}", escape_member(to));
            }
            prev = None;
        } else if c == '[' && p.get(index + 1) == Some(&':') {
            let name_start = index + 2;
            let mut end = name_start;
            while end < length && p[end] != ']' {
                end += 1;
            }
            if end == length {
                return None;
            }
            if end > name_start && p[end - 1] == ':' {
                let name: String = p[name_start..end - 1].iter().collect();
                body += posix_class(&name)?;
                prev = None;
                index = end;
            } else {
                body += &escape_member('[');
                prev = Some('[');
                index = name_start - 2;
            }
        } else {
            body += &escape_member(c);
            prev = Some(c);
        }
        index += 1;
        if p.get(index) == Some(&']') {
            return Some((index, class_source(negated, &body)));
        }
    }
}

fn is_reserved(c: char) -> bool {
    c == PLACEHOLDER || c == TRAILING_WILDCARD || c == TRAILING_DOUBLESTAR
}

/// `extractBrackets`: hold every bracket expression and quoted character
/// aside behind a placeholder.
fn extract_brackets(pattern: &str) -> (String, Vec<String>) {
    let p: Vec<char> = pattern.chars().collect();
    let length = p.len();
    let mut sources: Vec<String> = Vec::new();
    let mut out = String::new();
    let mut hold = |s: String, out: &mut String| {
        sources.push(s);
        out.push(PLACEHOLDER);
        out.push_str(&(sources.len() - 1).to_string());
        out.push(PLACEHOLDER);
    };
    let mut index = 0;
    while index < length {
        let c = p[index];
        if c == '\\' {
            let escaped = p.get(index + 1).copied();
            if escaped == Some('/') && index + 2 == length {
                hold(NEVER_MATCH.to_string(), &mut out);
            } else if matches!(escaped, Some('*') | Some('[') | Some(' ')) {
                out.push(c);
                out.push(escaped.unwrap());
            } else {
                // createRule refuses a trailing lone backslash, so `escaped`
                // is always present on the `regex` path.
                let e = escaped.unwrap_or_default();
                let s = e.to_string();
                hold(
                    if REGEX_LITERAL_SPECIAL.is_match(&s).unwrap_or(false) {
                        format!("\\{e}")
                    } else if is_reserved(e) {
                        format!("[{e}]")
                    } else {
                        s
                    },
                    &mut out,
                );
            }
            index += 2;
        } else if is_reserved(c) {
            hold(format!("[{c}]"), &mut out);
            index += 1;
        } else if c == '[' {
            match scan_bracket(&p, index) {
                None => {
                    hold(NEVER_MATCH.to_string(), &mut out);
                    index = length;
                }
                Some((end, source)) => {
                    hold(source, &mut out);
                    index = end + 1;
                }
            }
        } else {
            out.push(c);
            index += 1;
        }
    }
    (out, sources)
}

type ReplaceFn = fn(&Captures, &str) -> String;

enum Step {
    Replace { re: Regex, global: bool, required: Option<&'static str>, f: ReplaceFn },
    Starting,
    Ending,
}

fn step(src: &str, global: bool, required: Option<&'static str>, f: ReplaceFn) -> Step {
    Step::Replace { re: re(src), global, required, f }
}

static REPLACERS: LazyLock<Vec<Step>> = LazyLock::new(|| {
    vec![
        step(r"(\\+)( ?)", true, Some("\\ "), |c, _| {
            let run = &c[1];
            if c[2].is_empty() {
                run.to_string()
            } else {
                let n = run.chars().count();
                format!("{} ", &run[..n - n % 2])
            }
        }),
        step(r"(^|/)\*{3,}(?=/|$)", true, Some("*"), |c, _| format!("{}**", &c[1])),
        step(r"[\\$.|*+(){^]", true, None, |c, _| format!("\\{}", &c[0])),
        step(r"(?!\\)\?", true, Some("?"), |_, _| "[^/]".to_string()),
        step(r"^/", false, Some("/"), |_, _| "^".to_string()),
        step(r"/", true, Some("/"), |_, _| "\\/".to_string()),
        step(r"^\^*(?:\\\*\\\*\\/)+", false, Some("*"), |_, _| "(?:^|\\/)".to_string()),
        Step::Starting,
        step(r"\\/\\\*\\\*(?=\\/|$)", true, Some("*"), |c, s| {
            let index = c.get(0).unwrap().start();
            if index + 6 < s.len() {
                if &s[index + 6..] == "\\/" {
                    "(?:\\/[^\\/]+)+".to_string()
                } else {
                    "(?:\\/[^\\/]+)*".to_string()
                }
            } else {
                format!("\\/{TRAILING_DOUBLESTAR}")
            }
        }),
        step(r"(^|[^\\])(?:\\\*)+(?!$)", true, Some("*"), |c, _| format!("{}{WILDCARD}", &c[1])),
        step(r"(^|[^\\])((?:\\\\)*)\\\*$", false, Some("*"), |c, _| {
            if c[2].is_empty() { format!("{}{TRAILING_WILDCARD}", &c[1]) } else { c[0].to_string() }
        }),
        step(r"\\\\\\(?=[$.|*+(){^])", true, Some("\\\\"), |_, _| "\\".to_string()),
        step(r"\\\\", true, Some("\\\\"), |_, _| "\\".to_string()),
        step(r"\\\[([^\]/]*?)($|\])", true, Some("["), |c, _| format!("\\[{}{}", &c[1], &c[2])),
        Step::Ending,
    ]
});

fn apply(re: &Regex, global: bool, s: &str, f: ReplaceFn) -> String {
    let mut out = String::new();
    let mut last = 0;
    let mut pos = 0;
    while pos <= s.len() {
        let Ok(Some(c)) = re.captures_from_pos(s, pos) else { break };
        let m = c.get(0).unwrap();
        out.push_str(&s[last..m.start()]);
        out.push_str(&f(&c, s));
        last = m.end();
        if !global {
            break;
        }
        pos = if m.end() == m.start() {
            m.end() + s[m.end()..].chars().next().map_or(1, char::len_utf8)
        } else {
            m.end()
        };
    }
    out.push_str(&s[last..]);
    out
}

/// `makeRegexPrefix`.
pub fn make_regex_prefix(pattern: &str) -> String {
    let pattern = if REGEX_ANCHORED_GLOBSTAR.is_match(pattern).unwrap_or(false) { "**" } else { pattern };
    let (source, sources) = extract_brackets(pattern);
    let mut prev = source;
    for st in REPLACERS.iter() {
        match st {
            Step::Starting => {
                if prev.is_empty() || prev.starts_with('^') || prev.starts_with('(') {
                    continue;
                }
                let anchor =
                    if !REGEX_INNER_SLASH.is_match(pattern).unwrap_or(false) { "(?:^|\\/)" } else { "^" };
                prev = format!("{anchor}{prev}");
            }
            Step::Ending => {
                let Some(last) = prev.chars().last() else { continue };
                if last == TRAILING_WILDCARD || last == TRAILING_DOUBLESTAR {
                    continue;
                }
                prev = if last == '/' { format!("{prev}$") } else { format!("{prev}(?=$|\\/$)") };
            }
            Step::Replace { re, global, required, f } => {
                if let Some(r) = required
                    && !prev.contains(r)
                {
                    continue;
                }
                if re.is_match(&prev).unwrap_or(false) {
                    prev = apply(re, *global, &prev, *f);
                }
            }
        }
    }
    if sources.is_empty() {
        prev
    } else {
        restore(&prev, &sources)
    }
}

/// Put the held sources back; a missing index reads `undefined`, as
/// JavaScript's string conversion would.
fn restore(original: &str, sources: &[String]) -> String {
    let mut out = String::new();
    let mut last = 0;
    let mut pos = 0;
    while let Ok(Some(c)) = REGEX_RESTORE_PLACEHOLDER.captures_from_pos(original, pos) {
        let m = c.get(0).unwrap();
        out.push_str(&original[last..m.start()]);
        let i: usize = c[1].parse().unwrap_or(usize::MAX);
        match sources.get(i) {
            Some(s) => out.push_str(s),
            None => out.push_str("undefined"),
        }
        last = m.end();
        pos = m.end();
    }
    out.push_str(&original[last..]);
    out
}

/// `pinWildcards`.
fn pin_wildcards(source: &str) -> String {
    if !source.contains(WILDCARD) {
        return source.to_string();
    }
    enum Tok {
        Wildcard,
        Single(String),
        Boundary(String),
    }
    let s: Vec<char> = source.chars().collect();
    let wc: Vec<char> = WILDCARD.chars().collect();
    let length = s.len();
    let mut tokens = Vec::new();
    let mut index = 0;
    let slice = |a: usize, b: usize| -> String { s[a..b.min(length)].iter().collect() };
    while index < length {
        let c = s[index];
        if s[index..].starts_with(&wc) {
            tokens.push(Tok::Wildcard);
            index += wc.len();
        } else if c == '[' {
            let mut end = index + 1;
            if s.get(end) == Some(&'^') {
                end += 1;
            }
            if s.get(end) == Some(&']') {
                end += 1;
            }
            while end < length && s[end] != ']' {
                end += if s[end] == '\\' { 2 } else { 1 };
            }
            end += 1;
            tokens.push(Tok::Single(slice(index, end)));
            index = end;
        } else if c == '\\' {
            tokens.push(Tok::Single(slice(index, index + 2)));
            index += 2;
        } else if c == '(' {
            let mut depth: i32 = 0;
            let mut end = index;
            loop {
                match s.get(end) {
                    Some('\\') => end += 1,
                    Some('(') => depth += 1,
                    Some(')') => depth -= 1,
                    _ => {}
                }
                end += 1;
                if !(end < length && depth > 0) {
                    break;
                }
            }
            if matches!(s.get(end), Some('*') | Some('+') | Some('?')) {
                end += 1;
            }
            tokens.push(Tok::Boundary(slice(index, end)));
            index = end;
        } else if c == '^' || c == '$' {
            tokens.push(Tok::Boundary(c.to_string()));
            index += 1;
        } else {
            tokens.push(Tok::Single(c.to_string()));
            index += 1;
        }
    }
    let mut out = String::new();
    let mut run: Vec<Tok> = Vec::new();
    let flush = |run: &mut Vec<Tok>, out: &mut String| {
        let last_wildcard = run.iter().rposition(|t| matches!(t, Tok::Wildcard));
        for (at, token) in run.iter().enumerate() {
            match token {
                Tok::Single(s) => out.push_str(s),
                Tok::Wildcard => {
                    if Some(at) == last_wildcard {
                        out.push_str(WILDCARD);
                    } else {
                        let mut sep = String::new();
                        for t in &run[at + 1..] {
                            match t {
                                Tok::Single(s) => sep.push_str(s),
                                _ => break,
                            }
                        }
                        out.push_str(&format!("(?:(?!{sep})[^\\/])*"));
                    }
                }
                Tok::Boundary(_) => {}
            }
        }
        run.clear();
    };
    for token in tokens {
        match token {
            Tok::Boundary(b) => {
                flush(&mut run, &mut out);
                out.push_str(&b);
            }
            t => run.push(t),
        }
    }
    flush(&mut run, &mut out);
    out
}

/// A JavaScript regular expression source, as the rules build it, rewritten
/// for `fancy_regex`: inside a class `[`, `&` and `~` are literal in
/// JavaScript but set operators in Rust, and the empty class `[]` (match
/// nothing) is a syntax error in Rust.
pub fn js_source_to_rust(src: &str) -> String {
    let s: Vec<char> = src.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut in_class = false;
    while i < s.len() {
        let c = s[i];
        if c == '\\' {
            out.push(c);
            if let Some(&n) = s.get(i + 1) {
                out.push(n);
            }
            i += 2;
            continue;
        }
        if !in_class {
            if c == '[' {
                if s.get(i + 1) == Some(&']') {
                    out.push_str("(?!)");
                    i += 2;
                    continue;
                }
                in_class = true;
                out.push('[');
                if s.get(i + 1) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                i += 1;
                continue;
            }
            out.push(c);
        } else if c == ']' {
            in_class = false;
            out.push(c);
        } else if c == '[' || c == '&' || c == '~' {
            out.push('\\');
            out.push(c);
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

fn compile_js(src: &str, ignore_case: bool) -> Option<Regex> {
    let body = js_source_to_rust(src);
    let full = if ignore_case { format!("(?i){body}") } else { body };
    Regex::new(&full).ok()
}

/// `IgnoreRule` in `regex` mode.
pub struct Rule {
    pub negative: bool,
    pub body: String,
    pub source: String,
    regex: Option<Regex>,
    basename_only: bool,
}

/// The regex source `_make` builds for `.ignores()`.
fn make_ignore_source(prefix: &str) -> String {
    let replaced = apply(&REGEX_REPLACE_TRAILING_WILDCARD, false, prefix, |c, _| {
        let prefix = match c.get(1) {
            Some(p) => format!("{}[^/]+", p.as_str()),
            None => "[^/]*".to_string(),
        };
        format!("{prefix}(?=$|\\/$)")
    });
    let replaced = apply(&REGEX_REPLACE_TRAILING_DOUBLESTAR, false, &replaced, |_, _| "[\\s\\S]".to_string());
    pin_wildcards(&replaced)
}

fn matches_basename(body: &str) -> bool {
    match body.find('/') {
        None => true,
        Some(i) => i == body.len() - 1,
    }
}

fn has_trailing_backslash(s: &str) -> bool {
    s.chars().rev().take_while(|&c| c == '\\').count() % 2 == 1
}

fn trim_end(body: &str, strip_line_end: bool) -> String {
    let b: Vec<char> = body.chars().collect();
    let mut line_end = b.len();
    let mut end;
    loop {
        if strip_line_end && line_end > 0 && b[line_end - 1] == '\r' {
            line_end -= 1;
        }
        end = line_end;
        while end > 0 && b[end - 1] == ' ' {
            end -= 1;
        }
        if !strip_line_end || end == 0 || b[end - 1] != '\n' {
            break;
        }
        line_end = end - 1;
    }
    if end == line_end {
        return b[..line_end].iter().collect();
    }
    let mut backslashes = 0;
    while end > backslashes && b[end - backslashes - 1] == '\\' {
        backslashes += 1;
    }
    if backslashes % 2 == 1 {
        let mut s: String = b[..end - 1].iter().collect();
        s.push(' ');
        s
    } else {
        b[..end].iter().collect()
    }
}

fn create_rule(pattern: &str, ignore_case: bool, strip_line_end: bool, strip_bom: bool) -> Option<Rule> {
    let mut body: &str = pattern;
    if strip_bom && body.starts_with(BOM) {
        body = &body[BOM.len_utf8()..];
    }
    if body.starts_with('#') {
        return None;
    }
    let mut negative = false;
    if let Some(rest) = body.strip_prefix('!') {
        negative = true;
        body = rest;
    }
    let mut body = body.to_string();
    let last = body.chars().last();
    if last == Some(' ') || (strip_line_end && matches!(last, Some('\r') | Some('\n'))) {
        body = trim_end(&body, strip_line_end);
    }
    if body.is_empty() || has_trailing_backslash(&body) {
        return None;
    }
    if let Some(rest) = body.strip_prefix("\\!") {
        body = format!("!{rest}");
    } else if let Some(rest) = body.strip_prefix("\\#") {
        body = format!("#{rest}");
    }
    let prefix = make_regex_prefix(&body);
    let source = make_ignore_source(&prefix);
    let regex = compile_js(&source, ignore_case);
    let basename_only = matches_basename(&body);
    Some(Rule { negative, body, source, regex, basename_only })
}

fn basename_of(path: &str) -> &str {
    let bytes = path.as_bytes();
    let search_end = if bytes.last() == Some(&b'/') { path.len() - 1 } else { path.len() };
    match path[..search_end].rfind('/') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

fn parent_of(path: &str) -> String {
    if path.starts_with('/') || path.contains("//") {
        let mut slices: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        slices.pop();
        return if slices.is_empty() { String::new() } else { format!("{}/", slices.join("/")) };
    }
    let search_end = if path.ends_with('/') { path.len() - 1 } else { path.len() };
    match path[..search_end].rfind('/') {
        Some(cut) => path[..=cut].to_string(),
        None => String::new(),
    }
}

/// `isNotRelative`: the library throws a RangeError for these.
fn is_not_relative(path: &str) -> bool {
    path.starts_with('/')
        || path == "."
        || path.starts_with("./")
        || path == ".."
        || path.starts_with("../")
}

#[derive(Default)]
pub struct Ignore {
    rules: Vec<Rule>,
    basename_count: usize,
    ignore_case: bool,
    cache: std::cell::RefCell<HashMap<String, bool>>,
}

impl Ignore {
    pub fn new() -> Self {
        Ignore { ignore_case: true, ..Default::default() }
    }

    /// `add(string)`: split into lines, one CR before each LF dropped.
    pub fn add(&mut self, content: &str) -> &mut Self {
        let strip_bom = content.starts_with(BOM);
        let trimmed = content.strip_suffix('\r').unwrap_or(content);
        let lines: Vec<&str> = split_crlf(trimmed).into_iter().filter(|l| !l.is_empty()).collect();
        let mut added = false;
        for (index, line) in lines.iter().enumerate() {
            if let Some(rule) = create_rule(line, self.ignore_case, false, strip_bom && index == 0) {
                if matches_basename(&rule.body) {
                    self.basename_count += 1;
                }
                self.rules.push(rule);
                added = true;
            }
        }
        if added {
            self.cache.borrow_mut().clear();
        }
        self
    }

    /// `add(array)`: each element is one pattern; line ends are stripped.
    pub fn add_list<S: AsRef<str>>(&mut self, patterns: &[S]) -> &mut Self {
        let mut added = false;
        for (index, p) in patterns.iter().enumerate() {
            let p = p.as_ref();
            if p.is_empty() {
                continue;
            }
            // `_stripBOM` is true for an array, applied to the first element.
            if let Some(rule) = create_rule(p, self.ignore_case, true, index == 0) {
                if matches_basename(&rule.body) {
                    self.basename_count += 1;
                }
                self.rules.push(rule);
                added = true;
            }
        }
        if added {
            self.cache.borrow_mut().clear();
        }
        self
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    fn test_one(&self, path: &str) -> bool {
        let shortcut = self.basename_count * 2 >= self.rules.len();
        let basename = if shortcut { basename_of(path) } else { path };
        for rule in self.rules.iter().rev() {
            let subject = if shortcut && rule.basename_only { basename } else { path };
            let hit = rule.regex.as_ref().is_some_and(|r| r.is_match(subject).unwrap_or(false));
            if hit {
                return !rule.negative;
            }
        }
        false
    }

    fn t(&self, path: &str) -> bool {
        if let Some(&hit) = self.cache.borrow().get(path) {
            return hit;
        }
        let parent = parent_of(path);
        let result = if !parent.is_empty() && self.t(&parent) { true } else { self.test_one(path) };
        self.cache.borrow_mut().insert(path.to_string(), result);
        result
    }

    /// Whether the last rule matching `path` itself is a `!` rule: the path
    /// is re-included by this file. Parent directories are not considered.
    pub fn reincludes(&self, path: &str) -> bool {
        if path.is_empty() || is_not_relative(path) {
            return false;
        }
        let base = basename_of(path);
        for rule in self.rules.iter().rev() {
            let subject = if rule.basename_only { base } else { path };
            if rule.regex.as_ref().is_some_and(|r| r.is_match(subject).unwrap_or(false)) {
                return rule.negative;
            }
        }
        false
    }

    /// `ignores(path)` as if the `!` rules whose pattern is in `skip` were
    /// absent, parent directories included. An opt-in line (`!*.csv`) lifts
    /// gmax's default for its type and nothing else: with it skipped, any
    /// other rule of the project that matches the file still ignores it.
    pub fn ignores_without(&self, path: &str, skip: &[&str]) -> bool {
        if path.is_empty() || is_not_relative(path) {
            return false;
        }
        let parent = parent_of(path);
        if !parent.is_empty() && self.ignores_without(&parent, skip) {
            return true;
        }
        let shortcut = self.basename_count * 2 >= self.rules.len();
        let basename = if shortcut { basename_of(path) } else { path };
        for rule in self.rules.iter().rev() {
            if rule.negative && skip.contains(&rule.body.as_str()) {
                continue;
            }
            let subject = if shortcut && rule.basename_only { basename } else { path };
            if rule.regex.as_ref().is_some_and(|r| r.is_match(subject).unwrap_or(false)) {
                return !rule.negative;
            }
        }
        false
    }

    /// `ignores(path)`. Node throws for an empty or non-relative path; every
    /// gmax caller guards against both, and here they answer false.
    pub fn ignores(&self, path: &str) -> bool {
        if path.is_empty() || is_not_relative(path) {
            return false;
        }
        self.t(path)
    }
}

fn split_crlf(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let end = if i > start && bytes[i - 1] == b'\r' { i - 1 } else { i };
            out.push(&s[start..end]);
            start = i + 1;
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_match_node_examples() {
        // Sources printed by node_modules/ignore 7.0.17 for these patterns.
        let cases = [
            ("node_modules", "(?:^|\\/)node_modules(?=$|\\/$)"),
            ("*.lock", "(?:^|\\/)[^\\/]*\\.lock(?=$|\\/$)"),
            ("**/fixtures/**", "(?:^|\\/)fixtures\\/[\\s\\S]"),
            ("/dist/", "^dist\\/$"),
        ];
        for (p, want) in cases {
            let rule = create_rule(p, true, false, false).unwrap();
            assert_eq!(rule.source, want, "{p}");
        }
    }

    #[test]
    fn parent_directories_and_negation() {
        let mut ig = Ignore::new();
        ig.add("build/\n!build/keep.ts\n*.log\n!important.log\n");
        assert!(ig.ignores("build/"));
        assert!(ig.ignores("build/keep.ts"), "a file under an ignored folder cannot be re-included");
        assert!(ig.ignores("a.log"));
        assert!(!ig.ignores("important.log"));
        assert!(!ig.ignores("src/a.ts"));
        assert!(ig.ignores("A.LOG"), "ignoreCase is the default");
    }

    #[test]
    fn empty_class_never_matches() {
        let mut ig = Ignore::new();
        ig.add("[abc");
        assert!(!ig.ignores("[abc"));
        assert!(!ig.ignores("a"));
    }

    /// The differential run against Node's `ignore` (see the R6-2a evidence):
    /// `GMAXD_IGNORE_CASES` names a JSON list of {mode, patterns, paths},
    /// and the sources and answers go to `GMAXD_IGNORE_OUT`.
    #[test]
    #[ignore]
    fn differential_cases() {
        use serde_json::{Value, json};
        let cases: Vec<Value> =
            serde_json::from_str(&std::fs::read_to_string(std::env::var("GMAXD_IGNORE_CASES").unwrap()).unwrap()).unwrap();
        let mut out = Vec::new();
        for c in cases {
            let pats: Vec<String> =
                c["patterns"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
            let mut ig = Ignore::new();
            match c["mode"].as_str().unwrap() {
                "list" => {
                    ig.add_list(&pats);
                }
                _ => {
                    ig.add(&pats.join("\n"));
                }
            }
            let sources: Vec<&str> = ig.rules().iter().map(|r| r.source.as_str()).collect();
            let results: Vec<Value> = c["paths"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| {
                    let p = p.as_str().unwrap();
                    if p.is_empty() || is_not_relative(p) { json!("throw") } else { json!(ig.ignores(p)) }
                })
                .collect();
            out.push(json!({"sources": sources, "results": results}));
        }
        std::fs::write(std::env::var("GMAXD_IGNORE_OUT").unwrap(), serde_json::to_string(&out).unwrap()).unwrap();
    }
}
