//! PDFs in the ordinary index, for a project that opts in with `!*.pdf`:
//! native text page by page (Poppler), OCR (Tesseract) for a page without
//! it, then one row per page, or several for a long page. Every row of a
//! page has that page as its line (`start_line = end_line = page - 1`), so a
//! hit prints as `path.pdf:<page>`.
use crate::chunk::chunker::PreparedRow;
use std::collections::HashSet;
use std::sync::Mutex;

/// The longest page piece a row holds, as the source chunker's limit.
const MAX_PIECE_CHARS: usize = 2000;
/// How much of the first page the anchor row carries.
const ANCHOR_CHARS: usize = 1200;

/// One page's text for the index.
pub struct PageText {
    /// Physical page number, from 1.
    pub page: usize,
    pub text: String,
    pub ocr: bool,
}

/// Lines already printed: a missing tool is named once per process, not
/// once per file.
static REPORTED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Print `line` on stderr (the daemon's log, the index command's output)
/// the first time it comes up.
pub fn report_once(line: &str) {
    let mut seen = REPORTED.lock().unwrap_or_else(|p| p.into_inner());
    if seen.get_or_insert_with(HashSet::new).insert(line.to_string()) {
        eprintln!("[pdf] {line}");
    }
}

fn row(content: String, page: usize, last: usize, chunk_index: i64, is_anchor: bool) -> PreparedRow {
    PreparedRow {
        content,
        start_line: page as i64 - 1,
        end_line: last as i64 - 1,
        chunk_index,
        is_anchor,
        chunk_type: "block".into(),
        complexity: None,
        is_exported: false,
        defined_symbols: Vec::new(),
        referenced_symbols: Vec::new(),
        type_referenced_symbols: Vec::new(),
        member_referenced_symbols: Vec::new(),
        role: "DOCS".into(),
        parent_symbol: String::new(),
        imports: Vec::new(),
        exports: Vec::new(),
        file_skeleton: String::new(),
        doc_status: None,
    }
}

/// `text` in pieces of at most `MAX_PIECE_CHARS` characters, cut at line
/// ends where a line allows it.
fn pieces(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut count = 0usize;
    for line in text.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()) {
        let mut rest: Vec<char> = line.chars().collect();
        while !rest.is_empty() {
            let room = MAX_PIECE_CHARS.saturating_sub(count + usize::from(count > 0));
            if rest.len() <= room {
                if count > 0 { current.push('\n'); count += 1; }
                count += rest.len();
                current.extend(rest.drain(..));
            } else if count > 0 {
                out.push(std::mem::take(&mut current));
                count = 0;
            } else {
                current.extend(rest.drain(..MAX_PIECE_CHARS));
                out.push(std::mem::take(&mut current));
            }
        }
    }
    if count > 0 {
        out.push(current);
    }
    out
}

/// The rows of a PDF of `page_count` pages: an anchor, then every page with
/// text in pieces. A page without text has no row.
pub fn rows(path: &str, page_count: usize, pages: &[PageText]) -> Vec<PreparedRow> {
    let with_text: Vec<&PageText> = pages.iter().filter(|p| !p.text.trim().is_empty()).collect();
    let ocr = with_text.iter().filter(|p| p.ocr).count();
    let mut preamble: String = with_text.first().map(|p| p.text.as_str()).unwrap_or("")
        .lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n");
    if let Some((cut, _)) = preamble.char_indices().nth(ANCHOR_CHARS) {
        preamble.truncate(cut);
    }
    let mut anchor = format!(
        "// {path}\nFile: {path}\nPDF: {page_count} page{}, {} with text ({ocr} by OCR)",
        if page_count == 1 { "" } else { "s" },
        with_text.len()
    );
    if !preamble.is_empty() {
        anchor.push_str(&format!("\n\nPreamble:\n{preamble}"));
    }
    anchor.push_str("\n\n---\n\n(anchor)");
    let mut out = vec![row(anchor, 1, page_count.max(1), -1, true)];
    for page in with_text {
        let label = if page.ocr { " (OCR)" } else { "" };
        for piece in pieces(&page.text) {
            let content = format!("// {path}\nFile: {path} > Page {}\nPage {} of {page_count}{label}\n{piece}", page.page, page.page);
            let index = out.len() as i64 - 1;
            out.push(row(content, page.page, page.page, index, false));
        }
    }
    out
}

/// Page text as it may be stored: no control characters but line breaks
/// and tabs, no U+FFFD. Rows hold extracted text only, never PDF bytes.
fn clean(text: &str) -> String {
    text.chars().filter(|&c| (c == '\n' || c == '\t' || !c.is_control()) && c != '\u{fffd}').collect()
}

/// The visible characters of `text`.
fn visible(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

/// A PDF's rows from its bytes: `Ok(None)` when it has no text or cannot be
/// indexed as it is (skipped until it changes), `Err` with one line when the
/// file should be tried again (a missing tool, a cancel, a helper failure).
#[cfg(target_os = "linux")]
pub fn prepare(path: &str, bytes: &[u8], stop: &dyn Fn() -> bool) -> Result<Option<Vec<PreparedRow>>, String> {
    prepare_with(path, bytes, stop, &super::poppler::OCR_TOOLS)
}

#[cfg(not(target_os = "linux"))]
pub fn prepare(_path: &str, _bytes: &[u8], _stop: &dyn Fn() -> bool) -> Result<Option<Vec<PreparedRow>>, String> {
    let line = super::UNSUPPORTED_PLATFORM;
    report_once(line);
    Err(line.into())
}

#[cfg(target_os = "linux")]
pub(super) fn prepare_with(
    path: &str,
    bytes: &[u8],
    stop: &dyn Fn() -> bool,
    ocr_tools: &[super::poppler::Tool],
) -> Result<Option<Vec<PreparedRow>>, String> {
    use super::poppler::{MissingTool, OCR_BELOW_CHARS, Unsupported, extract_sealed, ocr_page};
    let started = std::time::Instant::now();
    let name = crate::walk::node_path::basename(path);
    let cancelled = || stop();
    let (doc, mut sealed) = match extract_sealed(bytes, cancelled) {
        Ok(v) => v,
        Err(e) => {
            if let Some(skip) = e.downcast_ref::<Unsupported>() {
                eprintln!("[pdf] Skipped {name}: {skip}");
                return Ok(None);
            }
            if let Some(missing) = e.downcast_ref::<MissingTool>() {
                report_once(&missing.0);
                return Err(missing.0.clone());
            }
            return Err(format!("{e:#}"));
        }
    };
    let mut pages = Vec::with_capacity(doc.pages.len());
    let (mut ocr, mut empty, mut failed) = (0usize, 0usize, 0usize);
    for page in &doc.pages {
        let native = clean(&page.text);
        let mut text = native.clone();
        let mut by_ocr = false;
        if visible(&native) < OCR_BELOW_CHARS {
            match ocr_page(&mut sealed, page, ocr_tools, &cancelled).map(|read| clean(&read)) {
                Ok(read) if visible(&read) > visible(&native) => {
                    text = if native.trim().is_empty() { read } else { format!("{native}\n{read}") };
                    by_ocr = true;
                    ocr += 1;
                }
                Ok(_) => {}
                Err(e) => {
                    if let Some(missing) = e.downcast_ref::<MissingTool>() {
                        // Fail the file, so it is read again once the tool is installed.
                        report_once(&missing.0);
                        return Err(missing.0.clone());
                    }
                    if stop() {
                        return Err("The operation was aborted".into());
                    }
                    failed += 1;
                    eprintln!("[pdf] OCR failed on page {} of {name}: {e:#}", page.page);
                }
            }
        }
        if text.trim().is_empty() {
            empty += 1;
        }
        pages.push(PageText { page: page.page, text, ocr: by_ocr });
    }
    eprintln!(
        "[pdf] Extracted {name}: {} pages, {} native, {ocr} OCR, {empty} empty, {failed} OCR failed ({:.1}s)",
        doc.page_count,
        doc.page_count - ocr - empty,
        started.elapsed().as_secs_f64()
    );
    if empty == doc.page_count {
        return Ok(None);
    }
    Ok(Some(rows(path, doc.page_count, &pages)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(page: usize, text: &str, ocr: bool) -> PageText {
        PageText { page, text: text.into(), ocr }
    }

    #[test]
    fn every_row_names_its_page_and_long_pages_split_on_the_same_page() {
        let long: String = (0..120).map(|i| format!("line {i} of a long synthetic page with values {i}.5 mg\n")).collect();
        let pages = [page(1, "Synthetic cover 2031\nSummary", false), page(2, "  \n", false), page(3, &long, true)];
        let rows = rows("/p/doc.pdf", 3, &pages);
        assert!(rows[0].is_anchor && rows[0].chunk_index == -1);
        assert_eq!((rows[0].start_line, rows[0].end_line), (0, 2));
        assert!(rows[0].content.contains("PDF: 3 pages, 2 with text (1 by OCR)"));
        assert!(rows[0].content.contains("Synthetic cover 2031"));
        assert_eq!((rows[1].start_line, rows[1].end_line, rows[1].chunk_index), (0, 0, 0));
        assert!(rows[1].content.starts_with("// /p/doc.pdf\nFile: /p/doc.pdf > Page 1\nPage 1 of 3\nSynthetic cover 2031"));
        // Page 2 has no text and no row; page 3 is split, every piece on page 3.
        let third: Vec<_> = rows[2..].iter().collect();
        assert!(third.len() > 1);
        for (i, r) in third.iter().enumerate() {
            assert_eq!((r.start_line, r.end_line, r.chunk_index), (2, 2, 1 + i as i64));
            assert!(r.content.contains("Page 3 of 3 (OCR)"));
            assert!(r.content.lines().skip(3).map(|l| l.chars().count() + 1).sum::<usize>() <= MAX_PIECE_CHARS + 1);
            assert_eq!((r.role.as_str(), r.chunk_type.as_str(), r.is_anchor), ("DOCS", "block", false));
        }
        let joined: String = third.iter().map(|r| r.content.lines().skip(3).collect::<Vec<_>>().join("\n")).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("line 0 of") && joined.contains("line 119 of"));
    }

    #[test]
    fn a_line_longer_than_a_piece_is_cut() {
        let line = "x".repeat(MAX_PIECE_CHARS * 2 + 5);
        let cut = pieces(&format!("head\n{line}\ntail"));
        assert_eq!(cut.iter().map(|p| p.chars().filter(|c| *c == 'x').count()).sum::<usize>(), line.len());
        assert!(cut.iter().all(|p| p.chars().count() <= MAX_PIECE_CHARS));
        assert_eq!(cut.first().unwrap(), "head");
        assert!(cut.last().unwrap().ends_with("tail"));
    }

    #[cfg(target_os = "linux")]
    mod extraction {
        use super::super::super::fixture::{build, scan_page, text_page};
        use super::super::super::poppler::{OCR_TOOLS, RASTER, TEXT_TOOLS, Tool, tests::host_has};
        use super::*;

        /// A page of text rendered by Poppler, then wrapped as an image: a
        /// synthetic scan with no text layer.
        fn scan(lines: &[&str]) -> Vec<u8> {
            let source = build(&[text_page(400, 150, 26, lines)]);
            let out = std::process::Command::new("/usr/bin/pdftoppm")
                .args(["-r", "200", "-gray", "-singlefile", "-"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .and_then(|mut child| {
                    use std::io::Write;
                    child.stdin.take().unwrap().write_all(&source)?;
                    child.wait_with_output()
                })
                .unwrap();
            // P5 <w> <h> 255, then the pixels.
            let mut fields = Vec::new();
            let mut at = 0;
            while fields.len() < 4 {
                while out.stdout[at].is_ascii_whitespace() { at += 1 }
                let start = at;
                while !out.stdout[at].is_ascii_whitespace() { at += 1 }
                fields.push(String::from_utf8_lossy(&out.stdout[start..at]).into_owned());
            }
            assert_eq!((fields[0].as_str(), fields[3].as_str()), ("P5", "255"));
            let (w, h): (u32, u32) = (fields[1].parse().unwrap(), fields[2].parse().unwrap());
            let pixels = &out.stdout[at + 1..];
            assert_eq!(pixels.len(), (w * h) as usize);
            build(&[
                text_page(400, 150, 14, &["Synthetic native page 2030", "Glucose 91 mg/dL"]),
                scan_page(400, 150, w, h, pixels),
            ])
        }

        #[test]
        fn a_page_without_text_is_read_by_ocr_and_keeps_its_page_number() {
            if !host_has(&TEXT_TOOLS, false) || !host_has(&OCR_TOOLS, true) {
                return;
            }
            let pdf = scan(&["Synthetic scan 2031", "Ferritin 42 ng/mL"]);
            let rows = prepare("/p/scan.pdf", &pdf, &|| false).unwrap().expect("rows");
            assert!(rows[0].content.contains("PDF: 2 pages, 2 with text (1 by OCR)"), "{}", rows[0].content);
            let native: Vec<_> = rows.iter().filter(|r| !r.is_anchor && r.start_line == 0).collect();
            assert_eq!(native.len(), 1);
            assert!(native[0].content.contains("Page 1 of 2\nSynthetic native page 2030"));
            let scanned: Vec<_> = rows.iter().filter(|r| !r.is_anchor && r.start_line == 1).collect();
            assert_eq!(scanned.len(), 1);
            assert!(scanned[0].content.contains("Page 2 of 2 (OCR)"));
            for word in ["Synthetic", "scan", "2031", "Ferritin", "42"] {
                assert!(scanned[0].content.split_whitespace().any(|w| w == word), "OCR missed {word}");
            }
        }

        #[test]
        fn a_missing_ocr_tool_fails_a_scan_with_one_line_but_not_a_text_pdf() {
            if !host_has(&TEXT_TOOLS, false) || !host_has(&[RASTER], false) {
                return;
            }
            let gone = [RASTER, Tool { name: "tesseract", path: "/nonexistent/gmax-test/tesseract", package: "tesseract-ocr" }];
            let pdf = scan(&["Synthetic scan 2031"]);
            let error = prepare_with("/p/scan.pdf", &pdf, &|| false, &gone).unwrap_err();
            assert_eq!(
                error,
                "PDF indexing needs tesseract, which is missing (/nonexistent/gmax-test/tesseract): install the tesseract-ocr package."
            );
            let text = build(&[text_page(400, 150, 14, &["Synthetic native page 2030", "Glucose 91 mg/dL"])]);
            let rows = prepare_with("/p/text.pdf", &text, &|| false, &gone).unwrap().expect("rows");
            assert_eq!(rows.len(), 2);
            assert!(rows[1].content.contains("Glucose 91 mg/dL"));
        }

        #[test]
        fn a_malformed_pdf_is_skipped_not_retried_and_a_cancel_fails() {
            assert!(prepare("/p/bad.pdf", b"%PDF-1.4\nno trailer", &|| false).unwrap().is_none());
            let text = build(&[text_page(400, 150, 14, &["Synthetic"])]);
            assert!(prepare("/p/text.pdf", &text, &|| true).unwrap_err().contains("cancelled"));
        }
    }
}
