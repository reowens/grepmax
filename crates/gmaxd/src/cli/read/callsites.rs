//! `src/lib/graph/callsites.ts`: chunk-level caller rows re-anchored to the
//! line that mentions the target, and deduplicated.

use std::collections::{HashMap, HashSet};

pub type FileCache = HashMap<String, Option<Vec<String>>>;

/// `findCallSiteSnippet(fileCache, callerFile, callerLine, targetSymbol)`:
/// the trimmed line and its 0-based number.
pub fn find_call_site_snippet(cache: &mut FileCache, file: &str, line: f64, target: &str) -> Option<(String, usize)> {
    if file.is_empty() {
        return None;
    }
    let lines = cache
        .entry(file.to_string())
        .or_insert_with(|| super::common::read_utf8(file).map(|c| c.split('\n').map(String::from).collect()))
        .as_ref()?;
    let start = line.max(0.0);
    let end = (lines.len() as f64).min(line + 200.0);
    let re = word_regex(target)?;
    let mut i = start;
    while i < end {
        let idx = i as usize;
        if let Some(l) = lines.get(idx)
            && re.is_match(l)
        {
            return Some((super::common::trim(l).to_string(), idx));
        }
        i += 1.0;
    }
    None
}

/// `new RegExp(\`\\b${escaped}\\b\`)`: JavaScript's `\b` is ASCII.
pub fn word_regex(target: &str) -> Option<regex::Regex> {
    regex::Regex::new(&format!(r"(?-u:\b){}(?-u:\b)", regex::escape(target))).ok()
}

pub struct Resolved {
    pub symbol: String,
    pub file: String,
    pub line: f64,
    pub snippet: Option<String>,
    pub snippet_line: Option<usize>,
}

/// `resolveCallSites(callers, targetSymbol, fileCache)`.
pub fn resolve_call_sites(callers: &[(String, String, f64)], target: &str, cache: &mut FileCache) -> Vec<Resolved> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (symbol, file, line) in callers {
        let snippet = find_call_site_snippet(cache, file, *line, target);
        let key = match &snippet {
            Some((_, l)) => format!("{file}:{l}"),
            None => format!("{file}:{symbol}"),
        };
        if !seen.insert(key) {
            continue;
        }
        out.push(Resolved {
            symbol: symbol.clone(),
            file: file.clone(),
            line: *line,
            snippet_line: snippet.as_ref().map(|s| s.1),
            snippet: snippet.map(|s| s.0),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_boundaries_are_ascii_as_in_javascript() {
        let re = word_regex("add").unwrap();
        assert!(re.is_match("  return add(a, b);"));
        assert!(!re.is_match("  return addAll(a);"));
        assert!(re.is_match("é add"));
        // `é` is not a JavaScript word character, so `éadd` has a boundary.
        assert!(re.is_match("éadd"));
        // No boundary between a space and `$`, as in JavaScript.
        let dollar = word_regex("$x").unwrap();
        assert!(!dollar.is_match("a $x"));
        assert!(dollar.is_match("a$x"));
    }
}
