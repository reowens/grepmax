//! A port of gmax's `src/lib/skeleton/` (skeletonizer.ts, body-fields.ts,
//! summary-formatter.ts) as far as the stored `file_skeleton` column needs it:
//! `skeletonizeFile(path, content, { includeSummary: true })` on the chunker's
//! tree. Only a successful skeleton is stored; a fallback result stores "".

use super::chunker;
use super::js::{self, U16};
use fancy_regex::Regex;
use std::sync::LazyLock;
use tree_sitter::{Node, Parser};

const MAX_CALLS: usize = 4;

/// `getLanguageByExtension(ext).id` for the languages with a grammar.
fn language_id(ext: &str) -> Option<&'static str> {
    Some(match ext.to_lowercase().as_str() {
        ".ts" => "typescript",
        ".tsx" => "tsx",
        ".js" | ".jsx" | ".mjs" | ".cjs" => "javascript",
        ".py" => "python",
        ".go" => "go",
        ".rs" => "rust",
        ".cpp" | ".hpp" | ".cc" | ".cxx" => "cpp",
        ".c" | ".h" => "c",
        ".java" => "java",
        ".cs" => "c_sharp",
        ".rb" => "ruby",
        ".php" => "php",
        ".swift" => "swift",
        ".kt" | ".kts" => "kotlin",
        ".scala" | ".sc" => "scala",
        ".lua" => "lua",
        ".json" => "json",
        ".sh" => "bash",
        _ => return None,
    })
}

/// `getBodyField`: `Some(Some(field))` elides, `Some(None)` keeps the node
/// whole (and recurses), `None` is an unlisted node type.
fn body_field(lang: &str, t: &str) -> Option<Option<&'static str>> {
    let body = Some(Some("body"));
    let keep = Some(None);
    match lang {
        "typescript" | "tsx" => match t {
            "function_declaration" | "method_definition" | "arrow_function" | "generator_function_declaration" => body,
            "class_declaration" | "interface_declaration" | "type_alias_declaration" | "enum_declaration" => keep,
            _ => None,
        },
        "javascript" => match t {
            "function_declaration" | "method_definition" | "arrow_function" | "generator_function_declaration" => body,
            "class_declaration" => keep,
            _ => None,
        },
        "python" => match t {
            "function_definition" => body,
            "class_definition" => keep,
            _ => None,
        },
        "go" => match t {
            "function_declaration" | "method_declaration" => body,
            "type_declaration" => keep,
            _ => None,
        },
        "rust" => match t {
            "function_item" | "mod_item" => body,
            "impl_item" | "trait_item" | "struct_item" | "enum_item" => keep,
            _ => None,
        },
        "java" => match t {
            "method_declaration" | "constructor_declaration" => body,
            "class_declaration" | "interface_declaration" | "enum_declaration" => keep,
            _ => None,
        },
        "c_sharp" => match t {
            "method_declaration" | "constructor_declaration" => body,
            "class_declaration" | "interface_declaration" | "struct_declaration" | "namespace_declaration" => keep,
            _ => None,
        },
        "cpp" => match t {
            "function_definition" => body,
            "class_specifier" | "struct_specifier" | "namespace_definition" | "enum_specifier" => keep,
            _ => None,
        },
        "c" => match t {
            "function_definition" => body,
            "struct_specifier" | "enum_specifier" => keep,
            _ => None,
        },
        "ruby" => match t {
            "method" | "singleton_method" => body,
            "class" | "module" => keep,
            _ => None,
        },
        "php" => match t {
            "function_definition" | "method_declaration" => body,
            "class_declaration" | "interface_declaration" | "trait_declaration" => keep,
            _ => None,
        },
        "swift" => match t {
            "function_declaration" => body,
            "class_declaration" | "protocol_declaration" => keep,
            _ => None,
        },
        "kotlin" => match t {
            "function_declaration" => body,
            "class_declaration" | "object_declaration" => keep,
            _ => None,
        },
        "bash" => match t {
            "function_definition" => body,
            _ => None,
        },
        "scala" => match t {
            "function_definition" => body,
            "class_definition" | "object_definition" | "trait_definition" => keep,
            _ => None,
        },
        "lua" => match t {
            "function_declaration" => body,
            _ => None,
        },
        _ => None,
    }
}

fn comment_prefix(lang: &str) -> &'static str {
    match lang {
        "python" | "ruby" | "bash" => "#",
        "sql" | "lua" => "--",
        _ => "//",
    }
}

fn named(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}

static SQL_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?:^|[.{}])sql(?:$|[.<(])", &js::S[1..js::S.len() - 1])).unwrap());
static SQL_LINE_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"--[^\n]*").unwrap());
static SQL_BLOCK_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/").unwrap());
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("{}+", js::S)).unwrap());
static TEMPLATE_SUB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\{[^}]*\}").unwrap());
/// JS `\b` (ASCII word characters) around a group.
fn wb_before() -> String {
    format!("(?<!{w})(?={w})", w = js::W)
}
fn wb_after() -> String {
    format!("(?<={w})(?!{w})", w = js::W)
}
static SQL_OP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        "(?i){}(select|insert|update|delete|merge|create|alter|drop|truncate){}",
        wb_before(),
        wb_after()
    ))
    .unwrap()
});

fn sql_identifier() -> String {
    let (s, w) = (js::S, js::W);
    let part = format!(r#"(?:"[^"]+"|\[[^\]]+\]|`[^`]+`|[A-Za-z_](?:{w}|\$)*)"#);
    format!(r"{part}(?:{s}*\.{s}*{part}){{0,2}}")
}

fn table_regex(operation: &str) -> Option<Regex> {
    let s = js::S;
    let b = wb_before();
    let id = sql_identifier();
    let body = match operation {
        "SELECT" => format!(r"{b}(?:from|join){s}+({id})"),
        "INSERT" => format!(r"{b}insert{s}+into{s}+({id})"),
        "UPDATE" => format!(r"{b}update{s}+({id})"),
        "DELETE" => format!(r"{b}delete{s}+from{s}+({id})"),
        "MERGE" => format!(r"{b}merge{s}+into{s}+({id})"),
        "CREATE" => format!(
            r"{b}create{s}+(?:or{s}+replace{s}+)?(?:table|view|materialized{s}+view|index){s}+(?:if{s}+not{s}+exists{s}+)?({id})"
        ),
        "ALTER" | "DROP" => format!(
            r"{b}{}{s}+(?:table|view|materialized{s}+view|index){s}+(?:if{s}+(?:exists|not{s}+exists){s}+)?({id})",
            operation.to_lowercase()
        ),
        "TRUNCATE" => format!(r"{b}truncate{s}+(?:table{s}+)?({id})"),
        _ => return None,
    };
    Some(Regex::new(&format!("(?i){body}")).unwrap())
}

struct Skel<'a> {
    src: &'a [u16],
    lang: &'static str,
}

impl<'a> Skel<'a> {
    fn text(&self, n: Node) -> String {
        js::string(&self.src[n.start_byte() / 2..n.end_byte() / 2])
    }

    fn find_elisions(&self, n: Node, out: &mut Vec<(usize, usize, String)>) {
        if let Some(Some(field)) = body_field(self.lang, n.kind()) {
            let body = n.child_by_field_name(field).or_else(|| {
                named(n).into_iter().find(|c| {
                    matches!(c.kind(), "function_body" | "compound_statement" | "block" | "template_body")
                        || c.kind() == field
                })
            });
            if let Some(b) = body {
                let summary = self.summary(b);
                out.push((b.start_byte() / 2, b.end_byte() / 2, summary));
                return;
            }
        }
        for c in named(n) {
            self.find_elisions(c, out);
        }
    }

    fn summary(&self, body: Node) -> String {
        let refs = self.referenced(body);
        let sql = self.sql_templates(body);
        let mut complexity = 1;
        self.complexity(body, &mut complexity);
        let orchestration = complexity > 5 && refs.len() > 5;
        let mut parts: Vec<String> = Vec::new();
        if !refs.is_empty() {
            let mut calls: Vec<&str> = refs.iter().take(MAX_CALLS).map(String::as_str).collect();
            if refs.len() > MAX_CALLS {
                calls.push("...");
            }
            parts.push(format!("→ {}", calls.join(", ")));
        }
        if !sql.is_empty() {
            let mut t: Vec<&str> = sql.iter().take(3).map(String::as_str).collect();
            if sql.len() > t.len() {
                t.push("...");
            }
            parts.push(format!("SQL: {}", t.join("; ")));
        }
        if complexity > 1 {
            parts.push(format!("C:{complexity}"));
        }
        if orchestration {
            parts.push("ORCH".into());
        }
        let prefix = comment_prefix(self.lang);
        let line = if parts.is_empty() { format!("{prefix} ...") } else { format!("{prefix} {}", parts.join(" | ")) };
        match self.lang {
            "python" => format!("\n    {line}\n    ..."),
            "ruby" => format!("\n    {line}"),
            _ => format!("{{\n    {line}\n  }}"),
        }
    }

    fn referenced(&self, n: Node) -> Vec<String> {
        let mut refs = Vec::new();
        let mut seen = std::collections::HashSet::new();
        self.extract_refs(n, &mut refs, &mut seen);
        refs
    }

    fn extract_refs(&self, n: Node, refs: &mut Vec<String>, seen: &mut std::collections::HashSet<String>) {
        let kind = n.kind();
        let push_short = |name: String, refs: &mut Vec<String>, seen: &mut std::collections::HashSet<String>| {
            if !name.is_empty() && !seen.contains(&name) && name.encode_utf16().count() < 30 {
                seen.insert(name.clone());
                refs.push(name);
            }
        };
        if matches!(kind, "call_expression" | "call" | "function_call") {
            if let Some(func) = n.child_by_field_name("function") {
                let mut name = self.text(func);
                if func.kind() == "member_expression" {
                    if let Some(p) = func.child_by_field_name("property") {
                        name = self.text(p);
                    }
                } else if func.kind() == "attribute" {
                    if let Some(a) = func.child_by_field_name("attribute") {
                        name = self.text(a);
                    }
                }
                push_short(name, refs, seen);
            } else if let Some(first) = named(n).into_iter().next() {
                let mut name = self.text(first);
                if first.kind() == "navigation_expression" {
                    let suffix = named(first).into_iter().find(|c| c.kind() == "navigation_suffix");
                    if let Some(m) =
                        suffix.and_then(|s| named(s).into_iter().find(|c| c.kind() == "simple_identifier"))
                    {
                        name = self.text(m);
                    }
                }
                push_short(name, refs, seen);
            }
        } else if matches!(kind, "method_invocation" | "invocation_expression") {
            if let Some(nm) = n.child_by_field_name("name").or_else(|| n.child_by_field_name("function")) {
                let t = self.text(nm);
                refs.push(t.clone());
                seen.insert(t);
            }
        } else if matches!(kind, "method_call" | "command" | "command_call") {
            if let Some(nm) = n.child_by_field_name("method").or_else(|| n.child_by_field_name("name")) {
                let t = self.text(nm);
                refs.push(t.clone());
                seen.insert(t);
            }
        }
        if matches!(kind, "jsx_self_closing_element" | "jsx_opening_element") {
            let nc = named(n)
                .into_iter()
                .find(|c| matches!(c.kind(), "identifier" | "member_expression" | "nested_identifier"));
            if let Some(nc) = nc {
                let name = if nc.kind() == "member_expression" {
                    nc.child_by_field_name("property").map(|p| self.text(p)).unwrap_or_else(|| self.text(nc))
                } else {
                    self.text(nc)
                };
                if js::starts_upper(&name) && !seen.contains(&name) {
                    seen.insert(name.clone());
                    refs.push(name);
                }
            }
        }
        for c in named(n) {
            self.extract_refs(c, refs, seen);
        }
    }

    fn sql_templates(&self, n: Node) -> Vec<String> {
        if !matches!(self.lang, "typescript" | "tsx" | "javascript") {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.extract_sql(n, &mut out);
        out
    }

    fn extract_sql(&self, n: Node, out: &mut Vec<String>) {
        let template = named(n).into_iter().find(|c| c.kind() == "template_string");
        if let Some(t) = template {
            let tag = js::string(js::trim(&self.src[n.start_byte() / 2..t.start_byte() / 2]));
            if SQL_TAG.is_match(&tag).unwrap() {
                if let Some(s) = self.summarize_sql(t) {
                    if !out.contains(&s) {
                        out.push(s);
                    }
                }
                return;
            }
        }
        for c in named(n) {
            self.extract_sql(c, out);
        }
    }

    fn template_text(&self, t: Node) -> String {
        let mut parts = Vec::new();
        for c in named(t) {
            if c.kind() == "string_fragment" {
                parts.push(self.text(c));
            } else if c.kind() == "template_substitution" {
                parts.push(" ? ".to_string());
            }
        }
        if !parts.is_empty() {
            return parts.join("");
        }
        let raw = &self.src[t.start_byte() / 2..t.end_byte() / 2];
        let inner = if raw.len() >= 2 { &raw[1..raw.len() - 1] } else { &raw[0..0] };
        TEMPLATE_SUB.replace_all(&js::string(inner), " ? ").into_owned()
    }

    fn summarize_sql(&self, t: Node) -> Option<String> {
        let text = self.template_text(t);
        let text = SQL_LINE_COMMENT.replace_all(&text, " ");
        let text = SQL_BLOCK_COMMENT.replace_all(&text, " ");
        let text = SPACES.replace_all(&text, " ");
        let sql = js::string(js::trim(&js::u16s(&text)));
        if sql.is_empty() {
            return None;
        }
        let Some(op) = SQL_OP.captures(&sql).unwrap() else { return Some("SQL".into()) };
        let operation = op[1].to_uppercase();
        let mut tables: Vec<String> = Vec::new();
        if let Some(re) = table_regex(&operation) {
            for m in re.captures_iter(&sql) {
                let m = m.unwrap();
                if let Some(t) = normalize_identifier(&m[1]) {
                    if !tables.contains(&t) {
                        tables.push(t);
                    }
                }
            }
        }
        if tables.is_empty() {
            return Some(operation);
        }
        let mut list: Vec<String> = tables.iter().take(2).cloned().collect();
        if tables.len() > list.len() {
            list.push("...".into());
        }
        Some(format!("{operation} {}", list.join(", ")))
    }

    fn complexity(&self, n: Node, c: &mut i64) {
        let t = n.kind();
        if matches!(
            t,
            "if_statement"
                | "for_statement"
                | "while_statement"
                | "switch_statement"
                | "catch_clause"
                | "conditional_expression"
        ) {
            *c += 1;
        }
        if t == "binary_expression" {
            let op = n.child_by_field_name("operator").map(|o| self.text(o));
            if matches!(op.as_deref(), Some("&&") | Some("||") | Some("??")) {
                *c += 1;
            }
        }
        for k in named(n) {
            self.complexity(k, c);
        }
    }
}

static DOTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"{s}*\.{s}*", s = js::S)).unwrap());
static QUOTES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"["`\[\]]"#).unwrap());

fn normalize_identifier(id: &str) -> Option<String> {
    let s = DOTS.replace_all(id, ".");
    let s = QUOTES.replace_all(&s, "");
    let s = js::string(js::trim(&js::u16s(&s)));
    if s.is_empty() || s == "?" { None } else { Some(s) }
}

/// `cleanupSkeleton`, on UTF-16 text.
fn cleanup(s: &[u16]) -> U16 {
    let mut collapsed: U16 = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == 0x0A {
            let mut j = i;
            while j < s.len() && s[j] == 0x0A {
                j += 1;
            }
            let n = if j - i >= 3 { 2 } else { j - i };
            collapsed.extend(std::iter::repeat_n(0x0A, n));
            i = j;
        } else {
            collapsed.push(s[i]);
            i += 1;
        }
    }
    let lines: Vec<&[u16]> = js::split_newlines(&collapsed)
        .into_iter()
        .map(|l| {
            let mut b = l.len();
            while b > 0 && js::is_js_space(l[b - 1]) {
                b -= 1;
            }
            &l[..b]
        })
        .collect();
    js::trim(&js::join(&lines, &[0x0A])).to_vec()
}

/// The stored `file_skeleton` of a file's anchor row: the skeleton when
/// gmax's skeletonizer succeeds, else "" (`insertBatch` default).
pub fn file_skeleton(path: &str, src: &[u16], borrowed: Option<&tree_sitter::Tree>) -> String {
    let ext = js::extname(path);
    let Some(lang) = language_id(ext) else { return String::new() };
    let own;
    let tree = match borrowed {
        Some(t) => t,
        None => {
            let Some(grammar) = chunker::grammar_for(ext) else { return String::new() };
            let mut parser = Parser::new();
            if parser.set_language(&grammar.language).is_err() {
                return String::new();
            }
            let Some(t) = parser.parse_utf16_le(src, None) else { return String::new() };
            own = t;
            &own
        }
    };
    let sk = Skel { src, lang };
    let mut elisions = Vec::new();
    sk.find_elisions(tree.root_node(), &mut elisions);
    if elisions.is_empty() {
        return String::new();
    }
    elisions.sort_by_key(|e| e.0);
    let mut out: U16 = Vec::new();
    let mut cursor = 0usize;
    for (start, end, summary) in &elisions {
        if *start > cursor {
            out.extend_from_slice(&src[cursor..*start]);
        }
        out.extend(js::u16s(summary));
        cursor = *end;
    }
    if cursor < src.len() {
        out.extend_from_slice(&src[cursor..]);
    }
    let skeleton = cleanup(&out);
    let tokens = skeleton.len().div_ceil(4);
    format!("{} {path} (skeleton, ~{tokens} tokens)\n{}", comment_prefix(lang), js::string(&skeleton))
}
