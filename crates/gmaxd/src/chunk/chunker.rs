//! A port of gmax's `src/lib/index/chunker.ts` (CHUNKER_VERSION 7) and the
//! chunk preparation in `prepared-chunks.ts`. Text stays in UTF-16 code units
//! and the tree is parsed from UTF-16, as web-tree-sitter does, so every
//! length, slice and index matches the JS original.

use super::js::{self, U16};
use fancy_regex::Regex;
use std::sync::LazyLock;
use tree_sitter::{Language, Node, Parser};

const MAX_CHUNK_LINES: usize = 75;
const MAX_CHUNK_CHARS: usize = 2000;
const OVERLAP_CHARS: usize = 200;
const CUT_WINDOW: f64 = 0.45;

#[derive(Clone, Debug, Default)]
pub struct Chunk {
    pub content: U16,
    pub start_line: i64,
    pub end_line: i64,
    pub ctype: String,
    pub context: Vec<String>,
    pub docstring: Option<String>,
    pub complexity: Option<f64>,
    pub is_exported: Option<bool>,
    pub defined: Option<Vec<String>>,
    pub referenced: Option<Vec<String>>,
    pub type_referenced: Option<Vec<String>>,
    pub member_referenced: Option<Vec<String>>,
    pub role: Option<String>,
    pub parent_symbol: Option<String>,
    pub chunk_index: Option<i64>,
    pub is_anchor: bool,
}

#[derive(Default, Debug)]
pub struct Metadata {
    pub imports: Vec<String>,
    pub exports: Vec<String>,
    pub comments: Vec<String>,
}

/// One stored row as gmax writes it (`prepareChunks` + `insertBatch` defaults).
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedRow {
    pub content: String,
    pub start_line: i64,
    pub end_line: i64,
    pub chunk_index: i64,
    pub is_anchor: bool,
    pub chunk_type: String,
    pub complexity: Option<f64>,
    pub is_exported: bool,
    pub defined_symbols: Vec<String>,
    pub referenced_symbols: Vec<String>,
    pub type_referenced_symbols: Vec<String>,
    pub member_referenced_symbols: Vec<String>,
    pub role: String,
    pub parent_symbol: String,
    /// `prepareChunks` never sets these; `insertBatch` stores [].
    pub imports: Vec<String>,
    pub exports: Vec<String>,
    /// The skeleton on the anchor row, "" elsewhere.
    pub file_skeleton: String,
    pub doc_status: Option<String>,
}

pub struct Grammar {
    pub name: &'static str,
    pub language: Language,
    pub definition_types: &'static [&'static str],
}

const TS_DEFS: &[&str] = &[
    "function_declaration",
    "method_definition",
    "class_declaration",
    "interface_declaration",
    "enum_declaration",
    "type_alias_declaration",
];

/// `LANGUAGES` in `src/lib/core/languages.ts`: extensions, grammar name and
/// definition types, for every language with a grammar.
const LANGUAGES: &[(&[&str], &str, &[&str])] = &[
    (&[".ts"], "typescript", TS_DEFS),
    (&[".tsx"], "tsx", TS_DEFS),
    (&[".js", ".jsx", ".mjs", ".cjs"], "tsx", TS_DEFS),
    (&[".py"], "python", &["function_definition", "class_definition"]),
    (&[".go"], "go", &["function_declaration", "method_declaration", "type_declaration"]),
    (&[".rs"], "rust", &["function_item", "impl_item", "trait_item", "struct_item", "enum_item"]),
    (
        &[".cpp", ".hpp", ".cc", ".cxx"],
        "cpp",
        &["function_definition", "class_specifier", "struct_specifier", "enum_specifier", "namespace_definition"],
    ),
    (&[".c", ".h"], "c", &["function_definition", "struct_specifier", "enum_specifier"]),
    (
        &[".java"],
        "java",
        &["method_declaration", "class_declaration", "interface_declaration", "enum_declaration"],
    ),
    (
        &[".cs"],
        "c_sharp",
        &[
            "method_declaration",
            "class_declaration",
            "interface_declaration",
            "enum_declaration",
            "struct_declaration",
            "namespace_declaration",
        ],
    ),
    (&[".rb"], "ruby", &["method", "class", "module"]),
    (
        &[".php"],
        "php",
        &["function_definition", "method_declaration", "class_declaration", "interface_declaration"],
    ),
    (&[".swift"], "swift", &["function_declaration", "class_declaration", "protocol_declaration"]),
    (&[".kt", ".kts"], "kotlin", &["function_declaration", "class_declaration", "object_declaration"]),
    (
        &[".scala", ".sc"],
        "scala",
        &["function_definition", "class_definition", "object_definition", "trait_definition"],
    ),
    (&[".lua"], "lua", &["function_declaration"]),
    (&[".json"], "json", &["pair"]),
    (&[".sh"], "bash", &["function_definition"]),
];

/// The native grammar built from the same release as gmax's WASM file.
pub fn language(name: &str) -> Language {
    match name {
        "bash" => tree_sitter_bash::LANGUAGE.into(),
        "c" => tree_sitter_c::LANGUAGE.into(),
        "c_sharp" => tree_sitter_c_sharp::LANGUAGE.into(),
        "cpp" => tree_sitter_cpp::LANGUAGE.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        "java" => tree_sitter_java::LANGUAGE.into(),
        "json" => tree_sitter_json::LANGUAGE.into(),
        "kotlin" => tree_sitter_kotlin::LANGUAGE.into(),
        "lua" => tree_sitter_lua::LANGUAGE.into(),
        // tree-sitter-php.wasm is the `php` grammar (PHP inside HTML), not php_only.
        "php" => tree_sitter_php::LANGUAGE_PHP.into(),
        "python" => tree_sitter_python::LANGUAGE.into(),
        "ruby" => tree_sitter_ruby::LANGUAGE.into(),
        "rust" => tree_sitter_rust::LANGUAGE.into(),
        "scala" => tree_sitter_scala::LANGUAGE.into(),
        "swift" => tree_sitter_swift::LANGUAGE.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        other => panic!("no grammar {other}"),
    }
}

/// `getLanguageByExtension` (which lowercases) for the languages with a
/// grammar. `None` means fallback chunking.
pub fn grammar_for(ext: &str) -> Option<Grammar> {
    let ext = ext.to_lowercase();
    let (_, name, defs) = LANGUAGES.iter().find(|(exts, _, _)| exts.contains(&ext.as_str()))?;
    Some(Grammar { name, language: language(name), definition_types: defs })
}

fn is_doc_like(path: &str) -> bool {
    matches!(
        js::extname(path).to_lowercase().as_str(),
        ".md" | ".mdx" | ".txt" | ".rst" | ".adoc"
    )
}

static TOP_CONST: LazyLock<Regex> = LazyLock::new(|| {
    let s = js::S;
    Regex::new(&format!(r"(?:^|\n){s}*(?:export{s}+)?const{s}+[A-Z0-9_]+{s}*=")).unwrap()
});
static CLASS_FN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?:class|function){}+([A-Za-z0-9_$]+)", js::S)).unwrap()
});
static VAR_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?:const|let|var){}+([A-Za-z0-9_$]+)", js::S)).unwrap()
});
// /^\s*(\w+)\s*:\s*(?:async\s+)?(?:function\b|\(|[A-Za-z_]\w*\()/gm
static PROP_FN: LazyLock<Regex> = LazyLock::new(|| {
    let (s, w) = (js::S, js::W);
    Regex::new(&format!(
        r"(?:^|(?<=[\n\r\x{{2028}}\x{{2029}}])){s}*({w}+){s}*:{s}*(?:async{s}+)?(?:function(?!{w})|\(|[A-Za-z_]{w}*\()"
    ))
    .unwrap()
});
static JSX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([A-Z][A-Za-z0-9_.]*)").unwrap());
static HEADING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^(#{{1,6}}){}", js::S)).unwrap());
static LEADING_NONSPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^{}", js::NS)).unwrap());

fn push_unique(v: &mut Vec<String>, s: &str) {
    if !s.is_empty() && !v.iter().any(|x| x == s) {
        v.push(s.to_string());
    }
}

struct Tree<'a> {
    src: &'a [u16],
    lang: &'static str,
    defs: &'static [&'static str],
    file_context: String,
    metadata: Metadata,
    chunks: Vec<Chunk>,
    saw_definition: bool,
}

fn named(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}

impl<'a> Tree<'a> {
    fn text(&self, n: Node) -> String {
        js::string(&self.src[n.start_byte() / 2..n.end_byte() / 2])
    }

    fn is_def_type(&self, t: &str) -> bool {
        self.defs.contains(&t)
    }

    fn unwrap_export<'t>(&self, n: Node<'t>) -> Node<'t> {
        if n.kind() == "export_statement" && n.named_child_count() > 0 {
            return n
                .child_by_field_name("declaration")
                .or_else(|| n.child_by_field_name("value"))
                .or_else(|| named(n).into_iter().find(|c| c.kind() != "decorator"))
                .unwrap_or(n);
        }
        n
    }

    fn is_top_level_value_def(&self, n: Node) -> bool {
        let t = n.kind();
        if t != "lexical_declaration" && t != "variable_declaration" {
            return false;
        }
        let parent_type = n.parent().map(|p| p.kind()).unwrap_or("");
        let allowed = ["program", "module", "source_file", "class_body", "export_statement"];
        if !parent_type.is_empty() && !allowed.contains(&parent_type) {
            return false;
        }
        if parent_type == "export_statement" || parent_type == "export_declaration" {
            return true;
        }
        let text = self.text(n);
        if text.contains("=>") || text.contains("function ") || text.contains("class ") {
            return true;
        }
        TOP_CONST.is_match(&text).unwrap()
    }

    fn get_node_name(&self, n: Node) -> Option<String> {
        for field in ["name", "property", "identifier"] {
            if let Some(c) = n.child_by_field_name(field) {
                let t = self.text(c);
                if !t.is_empty() {
                    return Some(t);
                }
            }
        }
        let kids = named(n);
        let id_types = [
            "identifier",
            "property_identifier",
            "type_identifier",
            "field_identifier",
            "simple_identifier",
            "word",
        ];
        if let Some(c) = kids.iter().find(|c| id_types.contains(&c.kind())) {
            let t = self.text(*c);
            if !t.is_empty() {
                return Some(t);
            }
        }
        for c in &kids {
            if c.kind() == "variable_declarator" {
                let id = named(*c).into_iter().find(|x| {
                    ["identifier", "property_identifier", "type_identifier"].contains(&x.kind())
                });
                if let Some(id) = id {
                    let t = self.text(id);
                    if !t.is_empty() {
                        return Some(t);
                    }
                }
            }
        }
        let text = self.text(n);
        if let Some(m) = CLASS_FN.captures(&text).unwrap() {
            return Some(m[1].to_string());
        }
        if let Some(m) = VAR_NAME.captures(&text).unwrap() {
            return Some(m[1].to_string());
        }
        None
    }

    fn label_for_node(&self, n: Node) -> Option<String> {
        let name = self.get_node_name(n);
        let t = n.kind();
        let or = |d: &str| name.clone().unwrap_or_else(|| d.to_string());
        if t.contains("class") {
            return Some(format!("Class: {}", or("<anonymous class>")));
        }
        if t.contains("method") {
            return Some(format!("Method: {}", or("<anonymous method>")));
        }
        if t.contains("interface") {
            return Some(format!("Interface: {}", or("<anonymous interface>")));
        }
        if t.contains("type_alias") {
            return Some(format!("Type: {}", or("<anonymous type>")));
        }
        if t.contains("function") || self.is_top_level_value_def(n) {
            return Some(format!("Function: {}", or("<anonymous function>")));
        }
        name.map(|n| format!("Symbol: {n}"))
    }

    fn classify(&self, n: Node) -> &'static str {
        let t = n.kind();
        if t.contains("method") {
            "method"
        } else if t.contains("class") {
            "class"
        } else if t.contains("interface") {
            "interface"
        } else if t.contains("type_alias") {
            "type_alias"
        } else if self.is_def_type(t) || self.is_top_level_value_def(n) {
            "function"
        } else {
            "block"
        }
    }

    fn get_docstring(&self, n: Node) -> Option<String> {
        let mut comments: Vec<String> = Vec::new();
        let mut cur = n.prev_sibling();
        while let Some(c) = cur {
            if c.kind().contains("comment") {
                comments.insert(0, self.text(c));
                cur = c.prev_sibling();
            } else if js::is_blank(&self.src[c.start_byte() / 2..c.end_byte() / 2]) {
                cur = c.prev_sibling();
            } else {
                break;
            }
        }
        if comments.is_empty() { None } else { Some(comments.join("\n")) }
    }

    fn complexity(&self, n: Node) -> f64 {
        let mut c = 1.0;
        self.count_complexity(n, &mut c);
        c
    }

    fn count_complexity(&self, n: Node, c: &mut f64) {
        let t = n.kind();
        let types = [
            "if_statement",
            "for_statement",
            "while_statement",
            "switch_statement",
            "catch_clause",
            "conditional_expression",
            "binary_expression",
        ];
        if types.contains(&t) {
            if t == "binary_expression" {
                let op = n.child_by_field_name("operator").map(|o| self.text(o));
                if matches!(op.as_deref(), Some("&&") | Some("||") | Some("??")) {
                    *c += 1.0;
                }
            } else {
                *c += 1.0;
            }
        }
        for k in named(n) {
            self.count_complexity(k, c);
        }
    }

    fn visit(&mut self, node: Node, stack: &[String]) {
        let kind = node.kind();
        if kind == "import_statement" || kind == "import_declaration" || kind == "import_header" {
            let t = js::string(js::trim(&self.src[node.start_byte() / 2..node.end_byte() / 2]));
            self.metadata.imports.push(t);
        } else if kind == "export_statement" || kind == "export_declaration" {
            let eff = self.unwrap_export(node);
            if let Some(name) = self.get_node_name(eff) {
                self.metadata.exports.push(name);
            }
        } else if kind.contains("comment") && node.start_position().row < 10 {
            let t = js::string(js::trim(&self.src[node.start_byte() / 2..node.end_byte() / 2]));
            self.metadata.comments.push(t);
        }

        let effective = self.unwrap_export(node);
        let is_definition =
            self.is_def_type(effective.kind()) || self.is_top_level_value_def(effective);
        let mut next_stack: Vec<String> = stack.to_vec();

        if is_definition {
            self.saw_definition = true;
            let label = self.label_for_node(effective);
            let mut context = stack.to_vec();
            if let Some(l) = label {
                context.push(l);
            }
            let docstring = self.get_docstring(node);
            let complexity = self.complexity(effective);
            let name = self.get_node_name(effective);
            let is_exported = name.as_ref().is_some_and(|n| self.metadata.exports.contains(n));
            let mut refs = Refs {
                name: name.clone(),
                declared_type_params: Vec::new(),
                referenced: Vec::new(),
                type_referenced: Vec::new(),
                member_referenced: Vec::new(),
            };
            self.collect_type_params(effective, &mut refs.declared_type_params);
            self.extract_refs(effective, &mut refs);

            let mut role = "DEFINITION".to_string();
            if complexity > 5.0 && refs.referenced.len() > 5 {
                role = "ORCHESTRATION".to_string();
            }
            if effective.kind().contains("import") {
                role = "IMPORT".to_string();
            }

            let mut start_node = node;
            if (self.lang == "typescript" || self.lang == "tsx")
                && effective.kind() == "method_definition"
            {
                let mut prev = node.prev_sibling();
                while let Some(p) = prev {
                    if p.kind() == "decorator" {
                        start_node = p;
                    } else if !p.kind().contains("comment") {
                        break;
                    }
                    prev = p.prev_sibling();
                }
            }

            let content = self.src[start_node.start_byte() / 2..node.end_byte() / 2].to_vec();
            let parent_symbol = if stack.len() > 1 {
                let last = &stack[stack.len() - 1];
                let mut s = last.clone();
                for p in ["Class: ", "Method: ", "Function: ", "Interface: ", "Type: "] {
                    if let Some(rest) = last.strip_prefix(p) {
                        s = rest.to_string();
                        break;
                    }
                }
                Some(s)
            } else {
                None
            };
            let mut defined = Vec::new();
            if let Some(n) = &name {
                defined.push(n.clone());
            }
            self.chunks.push(Chunk {
                content,
                start_line: start_node.start_position().row as i64,
                end_line: node.end_position().row as i64,
                ctype: self.classify(effective).to_string(),
                context: context.clone(),
                docstring,
                complexity: Some(complexity),
                is_exported: Some(is_exported),
                defined: Some(defined),
                referenced: Some(refs.referenced),
                type_referenced: Some(refs.type_referenced),
                member_referenced: Some(refs.member_referenced),
                role: Some(role),
                parent_symbol,
                ..Default::default()
            });
            next_stack = context;
        }

        for child in named(effective) {
            self.visit(child, &next_stack);
        }
    }

    fn collect_type_params(&self, n: Node, out: &mut Vec<String>) {
        if n.kind() == "type_parameter" {
            if let Some(nm) = named(n).into_iter().next() {
                if nm.kind() == "type_identifier" {
                    push_unique(out, &self.text(nm));
                }
            }
        }
        for c in named(n) {
            self.collect_type_params(c, out);
        }
    }

    fn simple_ref_name(&self, n: Option<Node>) -> Option<String> {
        let n = n?;
        if n.kind() == "member_expression" {
            return n.child_by_field_name("property").map(|p| self.text(p));
        }
        Some(self.text(n))
    }

    fn is_leaf_id(n: Option<Node>) -> bool {
        const LEAF: [&str; 7] = [
            "identifier",
            "type_identifier",
            "constant",
            "name",
            "simple_identifier",
            "property_identifier",
            "field_identifier",
        ];
        n.is_some_and(|n| LEAF.contains(&n.kind()) && n.named_child_count() == 0)
    }

    fn first_named(n: Node) -> Option<Node> {
        named(n).into_iter().next()
    }

    fn first_type_ident(&self, n: Node) -> Option<String> {
        for c in named(n) {
            if c.kind() == "type_identifier" {
                return Some(self.text(c));
            }
            if c.kind() == "user_type" {
                if let Some(t) = named(c).into_iter().find(|x| x.kind() == "type_identifier") {
                    let s = self.text(t);
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
        }
        None
    }

    fn instantiated_type_name(&self, n: Node) -> Option<String> {
        let typed = n.child_by_field_name("type").or_else(|| Self::first_named(n))?;
        if Self::is_leaf_id(Some(typed)) {
            return Some(self.text(typed));
        }
        self.simple_ref_name(Some(typed))
    }

    fn harvest_type_leaves(&self, n: Option<Node>, refs: &mut Refs) {
        let Some(n) = n else { return };
        if n.named_child_count() == 0 {
            let t = self.text(n);
            if (n.kind() == "identifier" || n.kind() == "name")
                && js::starts_upper(&t)
                && Some(&t) != refs.name.as_ref()
            {
                push_unique(&mut refs.type_referenced, &t);
            }
            return;
        }
        for c in named(n) {
            self.harvest_type_leaves(Some(c), refs);
        }
    }

    fn extract_refs(&self, n: Node, refs: &mut Refs) {
        let kind = n.kind();
        if kind == "call_expression" || kind == "call" || kind == "function_call" {
            if let Some(func) = n.child_by_field_name("function") {
                let mut func_name = self.text(func);
                let mut member = false;
                if func.kind() == "member_expression" {
                    if let Some(p) = func.child_by_field_name("property") {
                        func_name = self.text(p);
                        member = true;
                    }
                } else if func.kind() == "attribute" {
                    if let Some(a) = func.child_by_field_name("attribute") {
                        func_name = self.text(a);
                        member = true;
                    }
                }
                refs.referenced.push(func_name.clone());
                if member {
                    push_unique(&mut refs.member_referenced, &func_name);
                }
            } else if let Some(first) = Self::first_named(n) {
                let mut func_name = self.text(first);
                let mut member = false;
                if first.kind() == "navigation_expression" {
                    let suffix = named(first).into_iter().find(|c| c.kind() == "navigation_suffix");
                    let method = suffix.and_then(|s| {
                        named(s).into_iter().find(|c| c.kind() == "simple_identifier")
                    });
                    if let Some(m) = method {
                        func_name = self.text(m);
                        member = true;
                    }
                }
                refs.referenced.push(func_name.clone());
                if member {
                    push_unique(&mut refs.member_referenced, &func_name);
                }
            }
        }
        if kind == "jsx_self_closing_element" || kind == "jsx_opening_element" {
            let name_child = named(n).into_iter().find(|c| {
                matches!(c.kind(), "identifier" | "member_expression" | "nested_identifier")
            });
            if let Some(nc) = name_child {
                let name = if nc.kind() == "member_expression" {
                    nc.child_by_field_name("property")
                        .map(|p| self.text(p))
                        .unwrap_or_else(|| self.text(nc))
                } else {
                    self.text(nc)
                };
                if js::starts_upper(&name) {
                    refs.referenced.push(name);
                }
            }
        }

        const INSTANTIATION: [&str; 4] = [
            "object_creation_expression",
            "composite_literal",
            "struct_expression",
            "instance_expression",
        ];
        if kind == "new_expression" {
            if let Some(r) = self.simple_ref_name(n.child_by_field_name("constructor")) {
                push_unique(&mut refs.referenced, &r);
            }
        } else if INSTANTIATION.contains(&kind) {
            if let Some(r) = self.instantiated_type_name(n) {
                push_unique(&mut refs.referenced, &r);
            }
        }

        if kind == "binary_expression" {
            let op = n.child_by_field_name("operator").map(|o| self.text(o));
            if op.as_deref() == Some("instanceof") {
                if let Some(r) = self.simple_ref_name(n.child_by_field_name("right")) {
                    push_unique(&mut refs.referenced, &r);
                }
            }
        } else if kind == "instanceof_expression" || kind == "check_expression" {
            if let Some(r) = self.first_type_ident(n) {
                push_unique(&mut refs.referenced, &r);
            }
        } else if kind == "is_pattern_expression" {
            let cp = named(n).into_iter().find(|c| c.kind() == "constant_pattern");
            let id = cp.and_then(Self::first_named);
            if Self::is_leaf_id(id) {
                let t = self.text(id.unwrap());
                if js::starts_upper(&t) {
                    push_unique(&mut refs.referenced, &t);
                }
            }
        }

        const MEMBER_ACCESS: [&str; 10] = [
            "member_expression",
            "attribute",
            "selector_expression",
            "field_access",
            "member_access_expression",
            "scoped_identifier",
            "scope_resolution",
            "navigation_expression",
            "field_expression",
            "class_constant_access_expression",
        ];
        if MEMBER_ACCESS.contains(&kind) {
            let head = Self::first_named(n);
            if Self::is_leaf_id(head) {
                let t = self.text(head.unwrap());
                if js::starts_upper(&t) {
                    push_unique(&mut refs.referenced, &t);
                }
            }
        }

        if kind == "type_identifier" {
            let t = self.text(n);
            if js::starts_upper(&t)
                && Some(&t) != refs.name.as_ref()
                && !refs.declared_type_params.contains(&t)
            {
                push_unique(&mut refs.type_referenced, &t);
            }
        }

        if kind == "extends_clause" {
            for c in named(n) {
                if c.kind() == "type_arguments" {
                    continue;
                }
                if let Some(sup) = self.simple_ref_name(Some(c)) {
                    if js::starts_upper(&sup) && Some(&sup) != refs.name.as_ref() {
                        push_unique(&mut refs.type_referenced, &sup);
                    }
                }
            }
        }

        match self.lang {
            "python" => match kind {
                "typed_parameter" | "typed_default_parameter" | "assignment" => {
                    self.harvest_type_leaves(n.child_by_field_name("type"), refs)
                }
                "function_definition" => {
                    self.harvest_type_leaves(n.child_by_field_name("return_type"), refs)
                }
                "class_definition" => {
                    self.harvest_type_leaves(n.child_by_field_name("superclasses"), refs)
                }
                _ => {}
            },
            "c_sharp" => match kind {
                "parameter" | "property_declaration" | "variable_declaration" => {
                    self.harvest_type_leaves(n.child_by_field_name("type"), refs)
                }
                "method_declaration" => self.harvest_type_leaves(n.child_by_field_name("returns"), refs),
                "base_list" => self.harvest_type_leaves(Some(n), refs),
                _ => {}
            },
            "php" => match kind {
                "simple_parameter" | "property_declaration" => {
                    self.harvest_type_leaves(n.child_by_field_name("type"), refs)
                }
                "function_definition" | "method_declaration" => {
                    self.harvest_type_leaves(n.child_by_field_name("return_type"), refs)
                }
                "base_clause" | "class_interface_clause" => self.harvest_type_leaves(Some(n), refs),
                _ => {}
            },
            _ => {}
        }

        for c in named(n) {
            self.extract_refs(c, refs);
        }
    }
}

struct Refs {
    name: Option<String>,
    declared_type_params: Vec<String>,
    referenced: Vec<String>,
    type_referenced: Vec<String>,
    member_referenced: Vec<String>,
}

fn build_chunks_from_tree(
    path: &str,
    src: &[u16],
    grammar: &Grammar,
    root: Node,
) -> (Vec<Chunk>, Metadata) {
    let file_context = format!("File: {path}");
    let mut t = Tree {
        src,
        lang: grammar.name,
        defs: grammar.definition_types,
        file_context: file_context.clone(),
        metadata: Metadata::default(),
        chunks: Vec::new(),
        saw_definition: false,
    };
    let mut blocks: Vec<Chunk> = Vec::new();
    let mut cursor_index = 0usize;
    let mut cursor_row = 0i64;
    let block = |content: &[u16], start: i64, end: i64| Chunk {
        content: content.to_vec(),
        start_line: start,
        end_line: end,
        ctype: "block".into(),
        context: vec![file_context.clone()],
        ..Default::default()
    };
    for child in named(root) {
        let ctx = vec![t.file_context.clone()];
        t.visit(child, &ctx);
        let eff = t.unwrap_export(child);
        if !(t.is_def_type(eff.kind()) || t.is_top_level_value_def(eff)) {
            continue;
        }
        let start = child.start_byte() / 2;
        if start > cursor_index {
            let gap = &src[cursor_index..start];
            if !js::is_blank(gap) {
                blocks.push(block(gap, cursor_row, child.start_position().row as i64));
            }
        }
        cursor_index = child.end_byte() / 2;
        cursor_row = child.end_position().row as i64;
    }
    if cursor_index < src.len() {
        let tail = &src[cursor_index..];
        if !js::is_blank(tail) {
            blocks.push(block(tail, cursor_row, root.end_position().row as i64));
        }
    }
    if !t.saw_definition {
        return (Vec::new(), t.metadata);
    }
    let mut combined = blocks;
    combined.extend(t.chunks);
    combined.sort_by(|a, b| a.start_line.cmp(&b.start_line).then(a.end_line.cmp(&b.end_line)));
    (combined, t.metadata)
}

fn chunk_fits(chars: usize, lines: usize) -> bool {
    lines <= MAX_CHUNK_LINES && chars <= MAX_CHUNK_CHARS
}

fn scope_symbols_to_content(mut sub: Chunk) -> Chunk {
    let text = js::string(&sub.content);
    let occurs = |s: &String| -> bool {
        if s.is_empty() {
            return false;
        }
        if js::is_all_word(s) {
            return js::has_word(&text, s);
        }
        text.contains(s.as_str())
    };
    if let Some(original) = sub.defined.take() {
        let kept: Vec<String> = original.iter().filter(|s| occurs(s)).cloned().collect();
        if kept.is_empty()
            && sub.parent_symbol.is_none()
            && original.first().is_some_and(|s| !s.is_empty())
        {
            sub.parent_symbol = Some(original[0].clone());
        }
        sub.defined = Some(kept);
    }
    for list in [&mut sub.referenced, &mut sub.type_referenced, &mut sub.member_referenced] {
        if let Some(v) = list.take() {
            *list = Some(v.into_iter().filter(|s| occurs(s)).collect());
        }
    }
    sub
}

fn split_if_too_big(chunk: Chunk) -> Vec<Chunk> {
    let lines = js::split_newlines(&chunk.content);
    if chunk_fits(chunk.content.len(), lines.len()) {
        return vec![chunk];
    }
    if lines.len() == 1 {
        return split_by_chars(&chunk);
    }
    let owned: Vec<U16> = lines.iter().map(|l| l.to_vec()).collect();
    let mut out = Vec::new();
    for (from, to) in split_lines(&owned) {
        let parts: Vec<&[u16]> = owned[from..to].iter().map(|l| l.as_slice()).collect();
        let sub = scope_symbols_to_content(Chunk {
            content: js::join(&parts, &[0x0A]),
            start_line: chunk.start_line + from as i64,
            end_line: chunk.start_line + to as i64 - 1,
            ..chunk.clone()
        });
        if sub.content.len() > MAX_CHUNK_CHARS {
            out.extend(split_by_chars(&sub));
        } else {
            out.push(sub);
        }
    }
    out
}

fn split_by_chars(chunk: &Chunk) -> Vec<Chunk> {
    let mut res = Vec::new();
    let stride = (MAX_CHUNK_CHARS - OVERLAP_CHARS).max(1);
    let n = chunk.content.len();
    let mut i = 0;
    while i < n {
        let end = (i + MAX_CHUNK_CHARS).min(n);
        let sub = &chunk.content[i..end];
        if !js::is_blank(sub) {
            let prefix_lines = js::count_newlines(&chunk.content[..i]) as i64;
            let sub_line_count = js::count_newlines(sub) as i64 + 1;
            res.push(scope_symbols_to_content(Chunk {
                content: sub.to_vec(),
                start_line: chunk.start_line + prefix_lines,
                end_line: chunk.start_line + prefix_lines + sub_line_count - 1,
                ..chunk.clone()
            }));
        }
        i += stride;
    }
    res
}

fn line_hash(text: &[u16]) -> u32 {
    let mut h: u32 = 0x811c9dc5;
    for &c in text {
        h ^= c as u32;
        h = h.wrapping_mul(0x01000193);
    }
    h
}

fn cut_score(lines: &[U16], i: usize) -> f64 {
    let line = &lines[i];
    let text = js::trim(line);
    if text.is_empty() {
        return -1.0;
    }
    let line_s = js::string(line);
    let mut rank = 0.0;
    if let Some(m) = HEADING.captures(&line_s).unwrap() {
        rank = 10.0 - m[1].len() as f64;
    } else if i > 0 && js::is_blank(&lines[i - 1]) {
        rank = if LEADING_NONSPACE.is_match(&line_s).unwrap() { 3.0 } else { 2.0 };
    }
    rank * 4294967296.0 + line_hash(text) as f64
}

/// `splitLines`: content-defined cut points over a run of lines.
fn split_lines(lines: &[U16]) -> Vec<(usize, usize)> {
    let n = lines.len();
    let mut offset = vec![0f64; n + 1];
    for i in 0..n {
        offset[i + 1] = offset[i]
            + ((lines[i].len() as f64 + 1.0) / MAX_CHUNK_CHARS as f64)
                .max(1.0 / MAX_CHUNK_LINES as f64);
    }
    let score: Vec<f64> = (0..n).map(|i| cut_score(lines, i)).collect();
    let mut segments = Vec::new();

    struct Ctx<'a> {
        lines: &'a [U16],
        offset: &'a [f64],
        score: &'a [f64],
    }
    impl Ctx<'_> {
        fn fits(&self, from: usize, to: usize) -> bool {
            let mut chars = (to - from) as i64 - 1;
            for i in from..to {
                chars += self.lines[i].len() as i64;
            }
            let lines = to - from;
            lines <= MAX_CHUNK_LINES && chars <= MAX_CHUNK_CHARS as i64
        }
        fn emit(&self, from: usize, to: usize, seg: &mut Vec<(usize, usize)>) {
            if to - from > 1 && !self.fits(from, to) {
                self.split(from, to, seg);
                return;
            }
            for i in from..to {
                if !js::is_blank(&self.lines[i]) {
                    seg.push((from, to));
                    return;
                }
            }
        }
        fn split(&self, from: usize, to: usize, seg: &mut Vec<(usize, usize)>) {
            let margin = 0.25;
            let mut best: i64 = -1;
            let mut best_inside: i64 = -1;
            for k in from + 1..to {
                if self.score[k] < 0.0 {
                    continue;
                }
                if best < 0 || self.score[k] > self.score[best as usize] {
                    best = k as i64;
                }
                let balanced = self.offset[k] - self.offset[from] >= margin
                    && self.offset[to] - self.offset[k] >= margin;
                if balanced && (best_inside < 0 || self.score[k] > self.score[best_inside as usize])
                {
                    best_inside = k as i64;
                }
            }
            let at = if best_inside >= 0 {
                best_inside as usize
            } else if best >= 0 {
                best as usize
            } else {
                (from + to) >> 1
            };
            self.emit(from, at, seg);
            self.emit(at, to, seg);
        }
    }
    let ctx = Ctx { lines, offset: &offset, score: &score };

    if ctx.fits(0, n) {
        ctx.emit(0, n, &mut segments);
        return segments;
    }
    let window = CUT_WINDOW;
    let mut start = 0;
    for j in 1..n {
        if score[j] < 0.0 {
            continue;
        }
        if offset[j] < window || offset[n] - offset[j] < window {
            continue;
        }
        let mut is_cut = true;
        let mut k = j as i64 - 1;
        while k >= 0 && offset[j] - offset[k as usize] < window {
            if score[k as usize] >= score[j] {
                is_cut = false;
                break;
            }
            k -= 1;
        }
        let mut k = j + 1;
        while is_cut && k < n && offset[k] - offset[j] < window {
            if score[k] > score[j] {
                is_cut = false;
            }
            k += 1;
        }
        if !is_cut {
            continue;
        }
        ctx.emit(start, j, &mut segments);
        start = j;
    }
    ctx.emit(start, n, &mut segments);
    segments
}

fn fallback_chunk(src: &[u16], path: &str) -> Vec<Chunk> {
    let lines: Vec<U16> = js::split_newlines(src).into_iter().map(|l| l.to_vec()).collect();
    let context = vec![format!("File: {path}")];
    split_lines(&lines)
        .into_iter()
        .map(|(from, to)| {
            let parts: Vec<&[u16]> = lines[from..to].iter().map(|l| l.as_slice()).collect();
            Chunk {
                content: js::join(&parts, &[0x0A]),
                start_line: from as i64,
                end_line: to as i64 - 1,
                ctype: "block".into(),
                context: context.clone(),
                ..Default::default()
            }
        })
        .collect()
}

/// A file's tree and the grammar it was parsed with (`ChunkParse`).
pub struct Parsed {
    pub tree: tree_sitter::Tree,
    pub grammar: Grammar,
}

/// `parseForChunking`: refuses exactly ".json" before the (lowercasing)
/// lookup; `None` for a file with no grammar.
pub fn parse_for_chunking(path: &str, src: &[u16]) -> Option<Parsed> {
    let ext = js::extname(path);
    if ext == ".json" {
        return None;
    }
    let grammar = grammar_for(ext)?;
    let mut parser = Parser::new();
    parser.set_language(&grammar.language).ok()?;
    let tree = parser.parse_utf16_le(src, None)?;
    Some(Parsed { tree, grammar })
}

/// `TreeSitterChunker.chunk` with a borrowed parse.
pub fn chunk(path: &str, src: &[u16], parsed: Option<&Parsed>) -> (Vec<Chunk>, Metadata) {
    let ext = js::extname(path);
    let mut chunks = Vec::new();
    let mut metadata = Metadata::default();
    if let Some(p) = parsed {
        // A throw inside buildChunksFromTree leaves no chunks, so the file is
        // line-chunked below; a panic here (a regex over its backtrack limit)
        // takes the same path.
        let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            build_chunks_from_tree(path, src, &p.grammar, p.tree.root_node())
        }));
        if let Ok((c, m)) = built {
            chunks = c;
            metadata = m;
        }
    }
    if chunks.is_empty() {
        let data = matches!(
            ext.to_lowercase().as_str(),
            ".json" | ".yaml" | ".yml" | ".xml" | ".csv" | ".map"
        );
        if !(data && src.len() > 100 * 1024) {
            chunks = fallback_chunk(src, path);
        }
    }
    if is_doc_like(path) {
        for c in &mut chunks {
            c.role = Some("DOCS".into());
        }
    }
    let mut chunks: Vec<Chunk> = chunks.into_iter().flat_map(split_if_too_big).collect();
    for c in &mut chunks {
        js::repair_lone_surrogates(&mut c.content);
    }
    for c in &mut chunks {
        if let Some(defined) = &c.defined {
            if c.content.len() > 100 {
                let text = js::string(&c.content);
                let mut extra: Vec<String> = Vec::new();
                for m in PROP_FN.captures_iter(&text) {
                    let m = m.unwrap();
                    let name = &m[1];
                    if name.len() > 1 && !defined.iter().any(|d| d == name) {
                        extra.push(name.to_string());
                    }
                }
                if !extra.is_empty() {
                    let mut d = defined.clone();
                    d.extend(extra);
                    c.defined = Some(d);
                }
            }
        }
    }
    for c in &mut chunks {
        let refs = c.referenced.get_or_insert_with(Vec::new);
        let mut existing: std::collections::HashSet<String> = refs.iter().cloned().collect();
        let text = js::string(&c.content);
        let mut jsx = Vec::new();
        for m in JSX.captures_iter(&text) {
            let m = m.unwrap();
            let base = m[1].split('.').next().unwrap_or("").to_string();
            if existing.insert(base.clone()) {
                jsx.push(base);
            }
        }
        refs.extend(jsx);
    }
    (chunks, metadata)
}

fn build_anchor_chunk(path: &str, src: &[u16], metadata: &Metadata) -> Chunk {
    let lines = js::split_newlines(src);
    let mut preamble: Vec<&[u16]> = Vec::new();
    let mut non_blank = 0;
    let mut total_chars = 0;
    let mut last_included = 0usize;
    for (i, line) in lines.iter().enumerate() {
        if js::is_blank(line) {
            continue;
        }
        preamble.push(line);
        last_included = i;
        non_blank += 1;
        total_chars += line.len();
        if non_blank >= 30 || total_chars >= 1200 {
            break;
        }
    }
    let mut sections: Vec<U16> = vec![js::u16s(&format!("File: {path}"))];
    if !metadata.imports.is_empty() {
        sections.push(js::u16s(&format!("Imports: {}", metadata.imports.join(", "))));
    }
    if !metadata.exports.is_empty() {
        sections.push(js::u16s(&format!("Exports: {}", metadata.exports.join(", "))));
    }
    if !metadata.comments.is_empty() {
        sections.push(js::u16s(&format!("Top comments:\n{}", metadata.comments.join("\n"))));
    }
    if !preamble.is_empty() {
        let mut s = js::u16s("Preamble:\n");
        s.extend(js::join(&preamble, &[0x0A]));
        sections.push(s);
    }
    sections.push(js::u16s("---"));
    sections.push(js::u16s("(anchor)"));
    let parts: Vec<&[u16]> = sections.iter().map(|s| s.as_slice()).collect();
    let end = (lines.len() as i64 - 1).min(last_included as i64);
    Chunk {
        content: js::join(&parts, &[0x0A, 0x0A]),
        start_line: 0,
        end_line: end,
        ctype: "block".into(),
        context: vec![format!("File: {path}"), "Anchor".into()],
        chunk_index: Some(-1),
        is_anchor: true,
        ..Default::default()
    }
}

/// `formatChunkText(...).content`.
fn format_chunk_text(c: &Chunk, imports: &[String], path: &str) -> String {
    let mut breadcrumb = c.context.clone();
    let file_label = format!("File: {}", if path.is_empty() { "unknown" } else { path });
    if !breadcrumb.iter().any(|e| e.starts_with("File: ")) {
        breadcrumb.insert(0, file_label.clone());
    }
    let mut sections: Vec<String> = vec![format!("// {path}")];
    if !imports.is_empty() {
        sections.push(
            imports
                .iter()
                .map(|i| if i.starts_with("import") { i.clone() } else { format!("import {i}") })
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    sections.push(if breadcrumb.is_empty() { file_label } else { breadcrumb.join(" > ") });
    sections.push(js::string(&c.content));
    if let Some(d) = &c.docstring {
        if !d.is_empty() {
            sections.push(d.clone());
        }
    }
    sections.join("\n")
}

/// `chunkSourceWithSkeleton` + `prepareChunks` + the defaults `insertBatch`
/// fills: 1 parse shared by the chunker and the skeletonizer.
pub fn prepare(path: &str, src: &[u16]) -> Vec<PreparedRow> {
    let tree = parse_for_chunking(path, src);
    let (parsed, metadata) = chunk(path, src, tree.as_ref());
    let is_markdown = matches!(js::extname(path).to_lowercase().as_str(), ".md" | ".mdx");
    let doc_status = if is_markdown { markdown_doc_status(&js::string(src)) } else { None };
    let skeleton = super::skeleton::file_skeleton(path, src, tree.as_ref().map(|p| &p.tree));
    let anchor = build_anchor_chunk(path, src, &metadata);
    let mut all = vec![anchor];
    all.extend(parsed);
    all.into_iter()
        .enumerate()
        .map(|(idx, c)| PreparedRow {
            content: format_chunk_text(&c, &metadata.imports, path),
            start_line: c.start_line,
            end_line: c.end_line,
            chunk_index: c.chunk_index.unwrap_or(idx as i64 - 1),
            is_anchor: c.is_anchor || idx == 0,
            chunk_type: c.ctype.clone(),
            complexity: c.complexity,
            is_exported: c.is_exported.unwrap_or(false),
            defined_symbols: c.defined.clone().unwrap_or_default(),
            referenced_symbols: c.referenced.clone().unwrap_or_default(),
            type_referenced_symbols: c.type_referenced.clone().unwrap_or_default(),
            member_referenced_symbols: c.member_referenced.clone().unwrap_or_default(),
            role: c.role.clone().unwrap_or_default(),
            parent_symbol: c.parent_symbol.clone().unwrap_or_default(),
            imports: Vec::new(),
            exports: Vec::new(),
            file_skeleton: if c.is_anchor || idx == 0 { skeleton.clone() } else { String::new() },
            doc_status: doc_status.clone(),
        })
        .collect()
}

const LT: &str = r"\n\r\x{2028}\x{2029}";
static MD_OPENING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\x{FEFF}?---[ \t]*\r?\n").unwrap());
// /^---[ \t]*(?:\r?\n|$)/m
static MD_CLOSING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?:^|(?<=[{LT}]))---[ \t]*(?:\r?\n|(?=[{LT}])|$)")).unwrap()
});
// /^(?:status|"status"|'status')[ \t]*:.*$/gm
static MD_STATUS_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r#"(?:^|(?<=[{LT}]))(?:status|"status"|'status')[ \t]*:[^{LT}]*"#)).unwrap()
});
static MD_STATUS_SCALAR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#":[ \t]+(?:"([a-z]+)"|'([a-z]+)'|([a-z]+))(?:[ \t]+#.*)?[ \t]*$"#).unwrap()
});

/// `markdownDocStatus(content)` with a complete file.
fn markdown_doc_status(content: &str) -> Option<String> {
    let opening = MD_OPENING.find(content).unwrap()?;
    let after = &content[opening.end()..];
    let closing = MD_CLOSING.find(after).unwrap()?;
    let header = &after[..closing.start()];
    let keys: Vec<&str> = MD_STATUS_KEY.find_iter(header).map(|m| m.unwrap().as_str()).collect();
    if keys.len() != 1 {
        return None;
    }
    let caps = MD_STATUS_SCALAR.captures(keys[0]).unwrap()?;
    let status = caps.get(1).or(caps.get(2)).or(caps.get(3))?.as_str();
    matches!(status, "archived" | "deprecated" | "outdated").then(|| status.to_string())
}
