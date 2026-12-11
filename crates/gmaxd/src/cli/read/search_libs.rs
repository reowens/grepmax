//! The small libraries `search` uses: `per-file.ts`, `degradation.ts`,
//! `budget-pack.ts` and `import-extractor.ts`.

use super::common::{read_utf8, trim};
use crate::cli::out::js_round;
use indexmap::IndexSet;
use serde_json::Value;

const PER_FILE_ERROR: &str = "--per-file must be a positive safe integer";
const MAX_SAFE_INTEGER: f64 = 9007199254740991.0;

/// `parseCliPerFile`: `None` when absent, else a positive safe integer.
pub fn parse_cli_per_file(value: Option<&str>) -> Result<Option<i64>, &'static str> {
    let Some(v) = value else { return Ok(None) };
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PER_FILE_ERROR);
    }
    let n: f64 = v.parse().map_err(|_| PER_FILE_ERROR)?;
    if n < 1.0 || n > MAX_SAFE_INTEGER {
        return Err(PER_FILE_ERROR);
    }
    Ok(Some(n as i64))
}

const LEGACY_LEXICAL_WARNING: &str = "Full-text search unavailable — results may be less precise";

/// `lexicalSearchWarning({available: false, searchFailed: false})`.
fn lexical_unavailable_warning() -> String {
    "Full-text search unavailable — the full-text index could not be used; results use vector retrieval only. Check `gmax status --json`; have the store owner inspect the full-text failure before any repair. `gmax repair --fts` only builds a missing index; it does not replace an existing one.".to_string()
}

/// `formatSearchWarnings`: string warnings, the legacy lexical one expanded,
/// whitespace control characters flattened, trimmed, empty and repeated
/// ones dropped.
pub fn format_search_warnings(warnings: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = warnings else { return vec![] };
    let mut seen: IndexSet<String> = IndexSet::new();
    for w in items.iter().filter_map(Value::as_str) {
        let w = if w == LEGACY_LEXICAL_WARNING { lexical_unavailable_warning() } else { w.to_string() };
        let flat: String = w.chars().map(|c| if matches!(c, '\r' | '\n' | '\t') { ' ' } else { c }).collect();
        let t = trim(&flat);
        if !t.is_empty() {
            seen.insert(t.to_string());
        }
    }
    seen.into_iter().collect()
}

pub struct BudgetPack {
    pub selected: Vec<usize>,
    pub tokens_used: f64,
    pub dropped: usize,
}

/// `packByBudget(candidates, budget)` with the default tie epsilon (0.02) and
/// at least 1 result. Candidates are `(tokens, score)`.
pub fn pack_by_budget(candidates: &[(f64, f64)], budget: f64) -> BudgetPack {
    let eps = 0.02;
    if candidates.is_empty() {
        return BudgetPack { selected: vec![], tokens_used: 0.0, dropped: 0 };
    }
    let mut order: Vec<(usize, f64, f64)> = candidates.iter().enumerate().map(|(i, &(t, s))| (i, t.max(0.0), s)).collect();
    order.sort_by(|a, b| {
        let ba = js_round(a.2 / eps);
        let bb = js_round(b.2 / eps);
        if ba != bb {
            return bb.partial_cmp(&ba).unwrap_or(std::cmp::Ordering::Equal);
        }
        if a.1 != b.1 {
            return a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal);
        }
        a.0.cmp(&b.0)
    });
    let mut selected = vec![];
    let mut used = 0.0;
    for (i, tokens, _) in order {
        if used + tokens > budget {
            continue;
        }
        selected.push(i);
        used += tokens;
    }
    if selected.is_empty() {
        let mut best = 0;
        for i in 1..candidates.len() {
            if candidates[i].1 > candidates[best].1 {
                best = i;
            }
        }
        selected.push(best);
        used = candidates[best].0.max(0.0);
    }
    selected.sort();
    let dropped = candidates.len() - selected.len();
    BudgetPack { selected, tokens_used: used, dropped }
}

/// `extractImports(filePath)`: "" when the file cannot be read.
pub fn extract_imports(file: &str) -> String {
    read_utf8(file).map(|c| extract_imports_from_content(&c)).unwrap_or_default()
}

/// `extractImportsFromContent`: the leading import block, comments skipped,
/// stopping at the first other line.
pub fn extract_imports_from_content(content: &str) -> String {
    let mut lines: Vec<&str> = vec![];
    let mut multi = false;
    for line in content.split('\n') {
        let t = trim(line);
        if multi {
            lines.push(line);
            if t == ")" || t == ");" {
                multi = false;
            }
            continue;
        }
        if t.is_empty() || t.starts_with("//") || t.starts_with('#') || t.starts_with('*') || t.starts_with("/*") {
            continue;
        }
        if t.starts_with("import ")
            || t.starts_with("from ")
            || (t.starts_with("const ") && t.contains("require("))
            || t.starts_with("require(")
            || t.starts_with("use ")
            || t.starts_with("using ")
            || t.starts_with("package ")
        {
            lines.push(line);
            if t.contains('(') && !t.contains(')') {
                multi = true;
            }
            continue;
        }
        break;
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn per_file_follows_node() {
        assert_eq!(parse_cli_per_file(None), Ok(None));
        assert_eq!(parse_cli_per_file(Some("3")), Ok(Some(3)));
        assert_eq!(parse_cli_per_file(Some("007")), Ok(Some(7)));
        for bad in ["0", "x", "", "-1", "1.5", "9007199254740992", " 1"] {
            assert_eq!(parse_cli_per_file(Some(bad)), Err(PER_FILE_ERROR), "{bad}");
        }
    }

    #[test]
    fn warnings_flatten_and_dedupe() {
        let w = json!(["a\tb ", "a b", 3, "  ", LEGACY_LEXICAL_WARNING]);
        let out = format_search_warnings(Some(&w));
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], "a b");
        assert!(out[1].starts_with("Full-text search unavailable — the full-text index could not be used"));
    }

    #[test]
    fn budget_prefers_score_buckets_then_density() {
        let p = pack_by_budget(&[(30.0, 1.0), (10.0, 0.995), (50.0, 0.5)], 45.0);
        assert_eq!(p.selected, vec![0, 1]);
        assert_eq!(p.tokens_used, 40.0);
        assert_eq!(p.dropped, 1);
        let p = pack_by_budget(&[(100.0, 0.4), (200.0, 0.9)], 10.0);
        assert_eq!(p.selected, vec![1]);
        assert_eq!(p.tokens_used, 200.0);
    }

    #[test]
    fn imports_stop_at_code() {
        let src = "// hi\nimport a from \"a\";\nimport {\n  b,\n} from \"b\";\nconst x = require(\"x\");\nexport const y = 1;\nimport late from \"late\";";
        assert_eq!(extract_imports_from_content(src), "import a from \"a\";\nimport {");
        let go = "package main\nimport (\n  \"fmt\"\n)\nfunc main() {}";
        assert_eq!(extract_imports_from_content(go), "package main\nimport (\n  \"fmt\"\n)");
    }
}
