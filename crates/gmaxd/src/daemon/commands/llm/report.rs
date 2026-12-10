//! `appendReview` and `getReportPath` (`src/lib/llm/report.ts`): each review
//! is added to `<home>/cache/review-<sha256(root)[:16]>.json` and the summary
//! recounted, written through a `.tmp` file and a rename.

use anyhow::{Result, anyhow};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub fn report_path(home: &Path, project_root: &str) -> PathBuf {
    let digest = Sha256::digest(project_root.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    home.join("cache").join(format!("review-{}.json", &hex[..16]))
}

fn empty_report() -> Value {
    json!({
        "session_start": crate::generation::registry::iso_now(),
        "reviews": [],
        "summary": {"commits_reviewed": 0, "total_findings": 0, "errors": 0, "warnings": 0},
    })
}

/// `appendReview`: a failure is logged, as Node's is, and the `.tmp` removed.
pub fn append_review(home: &Path, project_root: &str, entry: Value) {
    let p = report_path(home, project_root);
    let mut tmp = p.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    if let Err(e) = write(&p, &tmp, entry) {
        let _ = std::fs::remove_file(&tmp);
        eprintln!("[review] failed to write report: {e}");
    }
}

fn write(p: &Path, tmp: &Path, entry: Value) -> Result<()> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // readReport: a missing or unparsable file starts a new report.
    let existing = std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let mut report = match existing {
        None | Some(Value::Null) => empty_report(),
        Some(v) => v,
    };
    let obj: &mut Map<String, Value> =
        report.as_object_mut().ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'push')"))?;
    match obj.get_mut("reviews") {
        Some(Value::Array(reviews)) => reviews.push(entry),
        None | Some(Value::Null) => return Err(anyhow!("Cannot read properties of undefined (reading 'push')")),
        Some(_) => return Err(anyhow!("report.reviews.push is not a function")),
    }
    let (mut errors, mut warnings, mut total) = (0u64, 0u64, 0u64);
    let reviews = obj["reviews"].as_array().cloned().unwrap_or_default();
    for r in &reviews {
        let Some(findings) = r.get("findings").and_then(Value::as_array) else {
            return Err(anyhow!("r.findings is not iterable"));
        };
        for f in findings {
            total += 1;
            if f.get("severity").and_then(Value::as_str) == Some("error") {
                errors += 1;
            } else {
                warnings += 1;
            }
        }
    }
    obj.insert(
        "summary".into(),
        json!({"commits_reviewed": reviews.len(), "total_findings": total, "errors": errors, "warnings": warnings}),
    );
    std::fs::write(tmp, serde_json::to_string_pretty(&report)?)?;
    std::fs::rename(tmp, p)?;
    Ok(())
}
