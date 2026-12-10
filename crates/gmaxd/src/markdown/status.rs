//! `markdown-status.ts`: a Markdown file's status is the top-level `status`
//! scalar of a closed frontmatter block at the start of the file, kept only
//! when it is a `DocStatus` (`archived`, `deprecated`, `outdated`).

use crate::walk::content::{SnapshotError, read_file_snapshot_head};
use fancy_regex::Regex;
use std::sync::LazyLock;

/// JavaScript's line terminators, for the `m` flag's `^` and `$` and for `.`.
const LT: &str = r"\n\r\x{2028}\x{2029}";
// /^﻿?---[ \t]*\r?\n/
static OPENING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\x{FEFF}?---[ \t]*\r?\n").unwrap());
// /^---[ \t]*(?:\r?\n|$)/m
static CLOSING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?:^|(?<=[{LT}]))---[ \t]*(?:\r?\n|(?=[{LT}])|$)")).unwrap());
// /^(?:status|"status"|'status')[ \t]*:.*$/gm
static STATUS_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r#"(?:^|(?<=[{LT}]))(?:status|"status"|'status')[ \t]*:[^{LT}]*"#)).unwrap()
});
// A key line holds no line terminator, so `.` and `$` need no `m` handling.
static STATUS_SCALAR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#":[ \t]+(?:"([a-z]+)"|'([a-z]+)'|([a-z]+))(?:[ \t]+#.*)?[ \t]*$"#).unwrap()
});

/// `markdownDocStatus(content, complete)`. The outer `None` is Node's
/// `undefined`: the block is still open in a partial read, so the status is
/// not known yet. `Some(None)` is a confirmed absent status.
pub fn markdown_doc_status(content: &str, complete: bool) -> Option<Option<String>> {
    let Some(opening) = OPENING.find(content).unwrap() else { return Some(None) };
    let after = &content[opening.end()..];
    let Some(closing) = CLOSING.find(after).unwrap() else { return if complete { Some(None) } else { None } };
    let header = &after[..closing.start()];
    let keys: Vec<&str> = STATUS_KEY.find_iter(header).map(|m| m.unwrap().as_str()).collect();
    if keys.len() != 1 {
        return Some(None);
    }
    let Some(caps) = STATUS_SCALAR.captures(keys[0]).unwrap() else { return Some(None) };
    let status = caps.get(1).or(caps.get(2)).or(caps.get(3)).map(|m| m.as_str());
    Some(crate::rank::is_doc_status(status).then(|| status.unwrap().to_string()))
}

/// `markdownDocStatus(content)` on a whole file.
pub fn doc_status(content: &str) -> Option<String> {
    markdown_doc_status(content, true).flatten()
}

/// The head `readMarkdownDocStatus` reads before the whole file.
pub const HEAD_BYTES: usize = 4096;

/// `readMarkdownDocStatus(file, projectRoot)`: the status from the first
/// 4,096 bytes when they settle it, cut back to whole lines so a truncated
/// line cannot pass for a delimiter; otherwise from the whole file.
pub fn read_markdown_doc_status(file: &str, project_root: &str) -> Result<Option<String>, SnapshotError> {
    let head = read_file_snapshot_head(file, Some(project_root), Some(HEAD_BYTES))?;
    let complete = head.buffer.len() as u64 == head.size;
    let buffer: &[u8] = if complete {
        &head.buffer
    } else {
        // `lastIndexOf(10) + 1`: nothing when the head holds no newline.
        let end = head.buffer.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        &head.buffer[..end]
    };
    if !buffer.is_empty() || complete {
        if let Some(status) = markdown_doc_status(&String::from_utf8_lossy(buffer), complete) {
            return Ok(status);
        }
    }
    let snapshot = read_file_snapshot_head(file, Some(project_root), None)?;
    Ok(doc_status(&String::from_utf8_lossy(&snapshot.buffer)))
}

#[cfg(test)]
mod tests;
