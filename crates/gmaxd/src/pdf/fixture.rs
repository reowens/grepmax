//! Generate deterministic PDFs with a real cross-reference table. Nothing
//! here reads a user file: every page is built from the arguments. The
//! builder serves the tests; the demo uses `report`.
#![cfg_attr(not(test), allow(dead_code))]

/// One page: its media box, content stream and an optional 8-bit grayscale
/// image drawn as `/Im1` (a "scan": pixels, no text).
pub(super) struct Page<'a> {
    pub width: u32,
    pub height: u32,
    pub content: String,
    pub image: Option<(u32, u32, &'a [u8])>,
}

/// The pages as one PDF, Courier as `/F1` on every page.
pub(super) fn build(pages: &[Page]) -> Vec<u8> {
    let mut pdf: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let mut object = |pdf: &mut Vec<u8>, body: &[u8]| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };
    // 1 catalog, 2 pages, 3 font, then 3 objects per page: page, contents, image.
    let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", 4 + 3 * i)).collect();
    object(&mut pdf, b"<< /Type /Catalog /Pages 2 0 R >>");
    object(&mut pdf, format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()).as_bytes());
    object(&mut pdf, b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>");
    for (i, page) in pages.iter().enumerate() {
        let image = 6 + 3 * i;
        object(&mut pdf, format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 {image} 0 R >> >> /Contents {} 0 R >>",
            page.width, page.height, 5 + 3 * i
        ).as_bytes());
        object(&mut pdf, format!("<< /Length {} >>\nstream\n{}\nendstream", page.content.len(), page.content).as_bytes());
        let (w, h, pixels) = page.image.unwrap_or((1, 1, &[255]));
        let mut body = format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {} >>\nstream\n",
            pixels.len()
        ).into_bytes();
        body.extend_from_slice(pixels);
        body.extend_from_slice(b"\nendstream");
        object(&mut pdf, &body);
    }
    let xref = pdf.len();
    let size = offsets.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets { pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes()); }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

/// A text page: each line in Courier at `size` points, from the top left.
pub(super) fn text_page(width: u32, height: u32, size: u32, lines: &[&str]) -> Page<'static> {
    let mut content = format!("BT /F1 {size} Tf 20 {} Td", height.saturating_sub(size + 20));
    for (i, line) in lines.iter().enumerate() {
        if i > 0 { content.push_str(&format!(" 0 -{} Td", size + size / 2)); }
        content.push_str(&format!(" ({line}) Tj"));
    }
    content.push_str(" ET");
    Page { width, height, content, image: None }
}

/// A scanned page: `pixels` (`w` by `h`, 8-bit gray) over the whole page.
pub(super) fn scan_page(width: u32, height: u32, w: u32, h: u32, pixels: &[u8]) -> Page<'_> {
    Page { width, height, content: format!("q {width} 0 0 {height} 0 0 cm /Im1 Do Q"), image: Some((w, h, pixels)) }
}

/// The report the demo extracts. Pages have different dates and values.
/// The last has graphics but no text.
pub(super) fn report() -> Vec<u8> {
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    let mut object = |body: &str| {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{body}\nendobj\n", offsets.len()));
    };
    object("<< /Type /Catalog /Pages 2 0 R >>");
    object("<< /Type /Pages /Kids [4 0 R 6 0 R 8 0 R] /Count 3 >>");
    object("<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>");
    let streams = [
        "BT /F1 12 Tf 54 725 Td (Synthetic report 2025-03-10) Tj 0 -24 Td (Test     Result   Units   Reference) Tj 0 -16 Td (HbA1c    5.6      %       4.0-5.6) Tj ET",
        "BT /F1 12 Tf 54 725 Td (Synthetic report 2024-08-15) Tj 0 -24 Td (HbA1c    5.4      %       4.0-5.6) Tj 0 -16 Td (Marker B <0.01 mg/L) Tj ET",
        "0.5 g 54 690 220 35 re f",
    ];
    for (i, stream) in streams.iter().enumerate() {
        object(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>", 5 + 2 * i));
        object(&format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()));
    }
    let xref = pdf.len();
    let size = offsets.len() + 1;
    pdf.push_str(&format!("xref\n0 {size}\n0000000000 65535 f \n"));
    for offset in offsets { pdf.push_str(&format!("{offset:010} 00000 n \n")); }
    pdf.push_str(&format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"));
    pdf.into_bytes()
}
