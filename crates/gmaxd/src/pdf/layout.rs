//! Parse Poppler's metadata and layout separately. A missing page is a
//! coverage failure. A present page without words is a review candidate.
use anyhow::{Result, bail, ensure};
use serde::Serialize;

pub(super) const MAX_PAGES: usize = 128;
const MAX_WORDS: usize = 100_000;
const HEADER: &str = "level\tpage_num\tpar_num\tblock_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Document {
    pub schema_version: u8,
    pub sha256: String,
    pub page_count: usize,
    pub coordinates: &'static str,
    pub pages: Vec<Page>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Page {
    pub page: usize,
    pub width: f64,
    pub height: f64,
    rotation: u16,
    pub method: &'static str,
    pub text: String,
    words: Vec<Word>,
}

#[derive(Serialize)]
struct Word {
    flow: u32,
    block: u32,
    line: u32,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    text: String,
}

fn field<'a>(info: &'a str, label: &str) -> Result<&'a str> {
    let mut values = info.lines().filter_map(|line| line.strip_prefix(label));
    let Some(value) = values.next() else { bail!("Incomplete PDF metadata.") };
    ensure!(values.next().is_none(), "Ambiguous PDF metadata.");
    Ok(value.trim())
}

pub(super) fn rotations(info: &str) -> Result<Vec<u16>> {
    ensure!(field(info, "Encrypted:")? == "no", "Encrypted PDFs are unsupported.");
    let count: usize = field(info, "Pages:")?.parse()?;
    ensure!((1..=MAX_PAGES).contains(&count), "PDF page count outside limits.");
    let mut angles = Vec::with_capacity(count);
    for line in info.lines() {
        let mut fields = line.split_ascii_whitespace();
        if fields.next() != Some("Page") { continue }
        let number = fields.next();
        if number == Some("rot:") {
            ensure!(count == 1);
        } else if fields.next() == Some("rot:") {
            ensure!(number.and_then(|s| s.parse::<usize>().ok()) == Some(angles.len() + 1));
        } else {
            continue;
        }
        let angle: u16 = fields.next().unwrap_or("").parse()?;
        ensure!(matches!(angle, 0 | 90 | 180 | 270) && angles.len() < count);
        angles.push(angle);
    }
    ensure!(angles.len() == count, "Incomplete PDF page metadata.");
    Ok(angles)
}

fn coord(s: &str) -> Result<f64> {
    let n: f64 = s.parse()?;
    ensure!(n.is_finite() && n.abs() <= 100_000.0);
    Ok(n)
}

pub(super) fn parse(tsv: &str, angles: &[u16], sha256: String) -> Result<Document> {
    let mut lines = tsv.lines();
    ensure!(lines.next() == Some(HEADER), "Unsupported pdftotext TSV format.");
    let mut pages = Vec::with_capacity(angles.len());
    let mut words = 0usize;
    for row in lines {
        ensure!(row.len() <= 16_384);
        let cols: Vec<_> = row.splitn(12, '\t').collect();
        ensure!(cols.len() == 12);
        let number: usize = cols[1].parse()?;
        if cols[0] == "1" {
            ensure!(number == pages.len() + 1 && number <= angles.len() && cols[11] == "###PAGE###");
            let width = coord(cols[8])?;
            let height = coord(cols[9])?;
            ensure!(width > 0.0 && height > 0.0);
            pages.push(Page {
                page: number, width, height, rotation: angles[number - 1],
                method: "no_native_text", text: String::new(), words: Vec::new(),
            });
            continue;
        }
        let Some(page) = pages.last_mut() else { bail!("Missing PDF page.") };
        ensure!(number == page.page);
        match cols[0] {
            "3" if cols[11] == "###FLOW###" => continue,
            "4" if cols[11] == "###LINE###" => continue,
            "5" => {}
            _ => bail!("Unexpected layout row."),
        }
        words += 1;
        ensure!(words <= MAX_WORDS, "PDF word limit exceeded.");
        let raw = cols[11];
        // A font can map glyphs to control characters (a tab or CR among
        // them; the last column keeps any tab); they are not text. A word of
        // nothing else (empty once a trailing CR ends the row) is dropped.
        let text: String = raw.chars().filter(|c| !c.is_control()).collect();
        let word = Word {
            flow: cols[2].parse()?, block: cols[3].parse()?, line: cols[4].parse()?,
            left: coord(cols[6])?, top: coord(cols[7])?, width: coord(cols[8])?,
            height: coord(cols[9])?, text,
        };
        ensure!(word.width >= 0.0 && word.height >= 0.0);
        if word.text.trim().is_empty() {
            continue;
        }
        // Reading order is for display only. Retain word positions for
        // tables instead of inferring column membership from spaces.
        if let Some(prev) = page.words.last() {
            let same_line = (prev.flow, prev.block, prev.line) == (word.flow, word.block, word.line);
            page.text.push(if same_line { ' ' } else { '\n' });
        }
        page.text.push_str(&word.text);
        page.words.push(word);
        page.method = "native_text";
    }
    ensure!(!pages.is_empty() && pages.len() == angles.len(), "Incomplete PDF page coverage.");
    Ok(Document {
        schema_version: 1, sha256, page_count: pages.len(),
        coordinates: "Poppler media box, 72 dpi, top-left", pages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "1\t1\t0\t0\t0\t0\t0\t0\t612\t792\t-1\t###PAGE###";
    const WORD: &str = "5\t1\t0\t0\t0\t0\t3.2\t7\t9\t8\t100\t<0.01";

    #[test]
    fn preserve_numbers_and_distinguish_graphics_from_omitted_pages() {
        let angles = rotations("Encrypted: no\nPages: 2\nPage    1 rot: 0\nPage    2 rot: 90").unwrap();
        let first = format!("{HEADER}\n{PAGE}\n{WORD}");
        assert!(parse(&first, &angles, String::new()).is_err());
        let second = PAGE.replacen("1\t1", "1\t2", 1);
        let d = parse(&format!("{first}\n{second}"), &angles, String::new()).unwrap();
        assert_eq!(d.pages[0].text, "<0.01");
        assert_eq!(d.pages[0].words[0].left, 3.2);
        assert_eq!(d.pages[1].rotation, 90);
        assert_eq!(d.pages[1].method, "no_native_text");
        // Control characters a font maps glyphs to are dropped, not fatal.
        let controls = format!("{HEADER}\n{PAGE}\n{}\n{}", WORD.replace("<0.01", "\u{2}mg\u{c}"), WORD.replace("<0.01", "\u{3}") + "\r\n" + &WORD.replace("<0.01", "\r") + "\n" + &WORD.replace("<0.01", "\rkg") + "\n" + &WORD.replace("<0.01", "5\t6"));
        let d = parse(&controls, &[0], String::new()).unwrap();
        assert_eq!((d.pages[0].text.as_str(), d.pages[0].words.len()), ("mg kg 56", 3));
    }

    #[test]
    fn reject_encryption_invalid_geometry_and_ambiguous_page_counts() {
        for meta in ["Encrypted: yes\nPages: 1", "Encrypted: no\nPages: 2\nPages: 1\nPage rot: 0",
                     "Encrypted: no\nPages: 129", "Encrypted: no\nPages: 1\nPage rot: 13"] {
            assert!(rotations(meta).is_err());
        }
        for row in [
            WORD.replace("3.2", "NaN"), WORD.replace("3.2", "inf"), PAGE.to_string(),
            WORD.replace("5\t1", "5\t2"),
        ] {
            assert!(parse(&format!("{HEADER}\n{PAGE}\n{row}"), &[0], String::new()).is_err());
        }
    }
}
