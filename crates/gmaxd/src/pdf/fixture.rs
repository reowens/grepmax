//! Generate a deterministic PDF with a real cross-reference table. Pages
//! have different dates and values. The last has graphics but no text.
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
