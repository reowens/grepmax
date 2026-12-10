//! The parser cases of `tests/markdown-status.test.ts`, the head boundary,
//! and (ignored unless `GMAXD_DOC_STATUS_CASES` names a file) Node's answers
//! for a list of files from `check/markdown/node-status.ts`.

use super::*;
use std::path::PathBuf;

fn scratch(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("gmaxd-md-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn reads_only_a_supported_status_in_leading_frontmatter() {
    let cases: &[(&str, Option<&str>)] = &[
        ("---\nstatus: archived\n---\n# Title\n", Some("archived")),
        ("---\nstatus: \"deprecated\" # Retired\n---", Some("deprecated")),
        ("\u{FEFF}---\r\n'status': 'outdated'\r\n---\r\n", Some("outdated")),
        ("# Title\nstatus: outdated\n", None),
        ("---\nstatus: archived\n", None),
        ("---\ntitle: Doc\n---\nstatus: archived\n", None),
        ("---\nother:\n  status: deprecated\n---\n", None),
        ("---\nstatus: active\n---\n", None),
        ("---\nstatus: deprecated\nstatus: active\n---\n", None),
        // JavaScript's `m` flag: a lone \r or U+2028 ends a line.
        ("---\rstatus: archived\n---\n", None),
        ("---\ntitle: a\u{2028}status: archived\n---\n", Some("archived")),
        ("---\nstatus: archived\n---", Some("archived")),
        ("---\nstatus: archived   \n---  \t\n", Some("archived")),
        ("---\nstatus:archived\n---\n", None),
        ("---\n- [x] status: archived\n---\n", None),
    ];
    for (source, expected) in cases {
        assert_eq!(doc_status(source).as_deref(), *expected, "{source:?}");
    }
}

#[test]
fn an_open_block_is_unknown_only_in_a_partial_read() {
    assert_eq!(markdown_doc_status("---\nstatus: archived\n", false), None);
    assert_eq!(markdown_doc_status("---\nstatus: archived\n", true), Some(None));
    assert_eq!(markdown_doc_status("# no frontmatter\n", false), Some(None));
}

#[test]
fn checks_the_full_header_when_it_crosses_the_initial_read_boundary() {
    let root = scratch("boundary");
    let root = root.to_str().unwrap();
    let file = format!("{root}/large.mdx");
    std::fs::write(&file, format!("---\ntitle: {}\nstatus: deprecated\n---\n", "x".repeat(4500))).unwrap();
    assert_eq!(read_markdown_doc_status(&file, root).unwrap().as_deref(), Some("deprecated"));
    // The apparent closing delimiter at the buffer boundary is a partial line.
    let opening = "---\nstatus: archived\n#";
    std::fs::write(&file, format!("{opening}{}\n---x\n", "x".repeat(4092 - opening.len()))).unwrap();
    assert_eq!(read_markdown_doc_status(&file, root).unwrap(), None);
    // A head with no newline at all is read whole.
    std::fs::write(&file, format!("{}", "y".repeat(5000))).unwrap();
    assert_eq!(read_markdown_doc_status(&file, root).unwrap(), None);
}

/// Each line of the cases file is Node's answer for 1 file:
/// `{"path","root","full","head","read"}`, `head` being `"undefined"` for
/// Node's `undefined`.
#[test]
#[ignore = "needs GMAXD_DOC_STATUS_CASES from check/markdown/node-status.ts"]
fn matches_node_on_every_listed_file() {
    let cases = std::env::var("GMAXD_DOC_STATUS_CASES").expect("GMAXD_DOC_STATUS_CASES");
    let text = std::fs::read_to_string(&cases).unwrap();
    let mut checked = 0;
    let mut differ = Vec::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let case: serde_json::Value = serde_json::from_str(line).unwrap();
        let path = case["path"].as_str().unwrap();
        let root = case["root"].as_str().unwrap();
        let bytes = std::fs::read(path).unwrap();
        let full = doc_status(&String::from_utf8_lossy(&bytes));
        let complete = bytes.len() <= HEAD_BYTES;
        let head_bytes = if complete {
            &bytes[..]
        } else {
            let h = &bytes[..HEAD_BYTES];
            &h[..h.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1)]
        };
        let head = match markdown_doc_status(&String::from_utf8_lossy(head_bytes), complete) {
            None => serde_json::json!("undefined"),
            Some(s) => serde_json::json!(s),
        };
        let read = match read_markdown_doc_status(path, root) {
            Ok(s) => serde_json::json!(s),
            Err(e) => serde_json::json!({"error": e.to_string()}),
        };
        let got = serde_json::json!({"full": full, "head": head, "read": read});
        let want = serde_json::json!({"full": case["full"], "head": case["head"], "read": case["read"]});
        if got != want {
            differ.push(format!("{path}: node {want}, rust {got}"));
        }
        checked += 1;
    }
    eprintln!("doc status cases: {checked} files, {} differ", differ.len());
    assert!(checked > 0);
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}
