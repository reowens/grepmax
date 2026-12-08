mod chunker;
mod js;
mod skeleton;
mod store;
mod tokens;
mod vectors;

use anyhow::{Context, Result, bail};
use chunker::PreparedRow;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use store::StoredRow;

const USAGE: &str = "usage: gmax-rust-identity --store <dir/chunks.lance> --files <list> --out <report> \
--work <dir> [--node <bin>] [--gmax-root <install>] [--models <dir>] [--force] [--vectors [--ort-lib <libonnxruntime>] [--lancedb-root <dir>]]\n\
       gmax-rust-identity --find <dir/chunks.lance> <SQL LIKE pattern>\n\
       gmax-rust-identity --grammars\n\
       gmax-rust-identity --fresh <list> <report> <work dir> <tsx binary>\n\
       gmax-rust-identity --chunks <file>...";

struct Args {
    store: String,
    files: PathBuf,
    out: PathBuf,
    work: PathBuf,
    node: String,
    gmax_root: PathBuf,
    models: PathBuf,
    vectors: bool,
    force: bool,
    ort_lib: PathBuf,
    lancedb_root: PathBuf,
}

fn args() -> Result<Args> {
    let home = PathBuf::from(std::env::var("HOME").context("HOME")?);
    let mut m: BTreeMap<String, String> = BTreeMap::new();
    let mut vectors = false;
    let mut force = false;
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        if k == "--vectors" {
            vectors = true;
            continue;
        }
        if k == "--force" {
            force = true;
            continue;
        }
        let Some(k) = k.strip_prefix("--") else { bail!("{USAGE}") };
        m.insert(k.to_string(), it.next().context(USAGE)?);
    }
    let req = |k: &str| m.get(k).cloned().context(USAGE);
    let gmax_root =
        m.get("gmax-root").map(PathBuf::from).unwrap_or_else(|| home.join(".local/lib/node_modules/grepmax"));
    Ok(Args {
        store: req("store")?,
        files: req("files")?.into(),
        out: req("out")?.into(),
        work: req("work")?.into(),
        node: m.get("node").cloned().unwrap_or_else(|| "node".into()),
        models: m.get("models").map(PathBuf::from).unwrap_or_else(|| home.join(".gmax/models")),
        ort_lib: m.get("ort-lib").map(PathBuf::from).unwrap_or_else(|| {
            gmax_root.join("node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1")
        }),
        lancedb_root: m
            .get("lancedb-root")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")),
        gmax_root,
        vectors,
        force,
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Where two texts first differ, as line number and both lines.
fn text_diff(ours: &str, theirs: &str) -> String {
    let a: Vec<&str> = ours.split('\n').collect();
    let b: Vec<&str> = theirs.split('\n').collect();
    let n = a.len().max(b.len());
    for i in 0..n {
        let (x, y) = (a.get(i), b.get(i));
        if x != y {
            return format!(
                "first difference at text line {} (rust {} lines, stored {} lines)\n        rust:   {:?}\n        stored: {:?}",
                i + 1,
                a.len(),
                b.len(),
                x.copied().unwrap_or("<none>"),
                y.copied().unwrap_or("<none>")
            );
        }
    }
    "texts equal".into()
}

fn ids_diff(ours: &[i64], theirs: &[i64]) -> Option<String> {
    if ours == theirs {
        return None;
    }
    let first = ours.iter().zip(theirs).position(|(a, b)| a != b).unwrap_or(ours.len().min(theirs.len()));
    let lo = first.saturating_sub(3);
    Some(format!(
        "lengths rust {} vs gmax {}; first difference at position {first}; rust[{lo}..] {:?} gmax[{lo}..] {:?}",
        ours.len(),
        theirs.len(),
        &ours[lo.min(ours.len())..(first + 4).min(ours.len())],
        &theirs[lo.min(theirs.len())..(first + 4).min(theirs.len())]
    ))
}

fn compare_rows(ours: &PreparedRow, theirs: &StoredRow) -> Vec<(String, String, String)> {
    let mut d = Vec::new();
    let mut f = |name: &str, a: String, b: String| {
        if a != b {
            d.push((name.to_string(), a, b));
        }
    };
    f("start_line", ours.start_line.to_string(), theirs.start_line.to_string());
    f("end_line", ours.end_line.to_string(), theirs.end_line.to_string());
    f("chunk_index", ours.chunk_index.to_string(), format!("{:?}", theirs.chunk_index.unwrap_or(i64::MIN)));
    f("is_anchor", ours.is_anchor.to_string(), theirs.is_anchor.to_string());
    f("chunk_type", ours.chunk_type.clone(), theirs.chunk_type.clone());
    f("complexity", format!("{:?}", ours.complexity), format!("{:?}", theirs.complexity));
    f("is_exported", ours.is_exported.to_string(), theirs.is_exported.to_string());
    f("defined_symbols", format!("{:?}", ours.defined_symbols), format!("{:?}", theirs.defined_symbols));
    f(
        "referenced_symbols",
        format!("{:?}", ours.referenced_symbols),
        format!("{:?}", theirs.referenced_symbols),
    );
    f(
        "type_referenced_symbols",
        format!("{:?}", ours.type_referenced_symbols),
        format!("{:?}", theirs.type_referenced_symbols),
    );
    f(
        "member_referenced_symbols",
        format!("{:?}", ours.member_referenced_symbols),
        format!("{:?}", theirs.member_referenced_symbols),
    );
    f("role", ours.role.clone(), theirs.role.clone());
    f("parent_symbol", ours.parent_symbol.clone(), theirs.parent_symbol.clone());
    let list = |v: &Option<Vec<String>>| v.as_ref().map_or("null".to_string(), |v| format!("{v:?}"));
    f("imports", format!("{:?}", ours.imports), list(&theirs.imports));
    f("exports", format!("{:?}", ours.exports), list(&theirs.exports));
    if let Some(stored) = &theirs.doc_status {
        f("doc_status", format!("{:?}", ours.doc_status), format!("{stored:?}"));
    }
    match &theirs.file_skeleton {
        None => d.push(("file_skeleton".into(), format!("{} chars", ours.file_skeleton.len()), "null".into())),
        Some(t) if *t != ours.file_skeleton => {
            d.push(("file_skeleton".into(), text_diff(&ours.file_skeleton, t), String::new()))
        }
        _ => {}
    }
    if ours.content != theirs.content {
        d.push(("content".into(), text_diff(&ours.content, &theirs.content), String::new()));
    }
    d
}

/// The compared columns, in report order ("count" is the number of rows and
/// their chunk_index set; "tokens" is every token check).
const COLUMNS: [&str; 20] = [
    "count",
    "start_line",
    "end_line",
    "chunk_index",
    "is_anchor",
    "chunk_type",
    "content",
    "complexity",
    "is_exported",
    "defined_symbols",
    "referenced_symbols",
    "type_referenced_symbols",
    "member_referenced_symbols",
    "role",
    "parent_symbol",
    "imports",
    "exports",
    "file_skeleton",
    "doc_status",
    "tokens",
];

type ByLang = BTreeMap<String, Vec<(String, std::collections::BTreeSet<String>, Option<String>)>>;

/// Pass counts per file type and per column, and each failing type's first difference.
fn summarize(report: &mut String, by_lang: &ByLang, doc_status_skip: &str, tokens: bool) -> Result<()> {
    writeln!(report, "\nBY FILE TYPE (files passing every column / compared)")?;
    for (lang, files) in by_lang {
        let pass = files.iter().filter(|f| f.1.is_empty()).count();
        writeln!(report, "  {lang}: {pass}/{}", files.len())?;
        if let Some((path, failed, first)) = files.iter().find(|f| !f.1.is_empty()) {
            writeln!(
                report,
                "    first failing file {path}: columns {failed:?}; first difference:\n    {}",
                first.as_deref().unwrap_or("").trim()
            )?;
        }
    }
    writeln!(report, "\nBY COLUMN (compared files with the column equal on every row)")?;
    for col in COLUMNS {
        if col == "doc_status" && !doc_status_skip.is_empty() {
            writeln!(report, "  doc_status: not compared ({doc_status_skip})")?;
            continue;
        }
        if col == "tokens" && !tokens {
            continue;
        }
        let mut line = String::new();
        let mut total = (0, 0);
        for (lang, files) in by_lang {
            let pass = files.iter().filter(|f| !f.1.contains(col)).count();
            total.0 += pass;
            total.1 += files.len();
            if pass < files.len() {
                write!(line, " {lang} {pass}/{}", files.len())?;
            }
        }
        let short = if line.is_empty() { String::new() } else { format!(" (short:{line})") };
        writeln!(report, "  {col}: {}/{}{short}", total.0, total.1)?;
    }
    Ok(())
}

/// Compares Rust's rows for a file with reference rows by chunk_index.
fn compare_file(r: &mut FileResult, ours: Vec<PreparedRow>, rows: &[StoredRow]) {
    let by_index: BTreeMap<i64, &StoredRow> = rows.iter().filter_map(|s| s.chunk_index.map(|i| (i, s))).collect();
    if ours.len() != rows.len() {
        r.chunk_diffs.push(format!("  chunk count: rust {} vs reference {}", ours.len(), rows.len()));
        r.failed_cols.insert("count".into());
    }
    for row in &ours {
        let theirs = by_index.get(&row.chunk_index).copied();
        match theirs {
            None => {
                r.failed_cols.insert("count".into());
                r.chunk_diffs.push(format!(
                    "  chunk {}: no reference row (rust lines {}-{})",
                    row.chunk_index, row.start_line, row.end_line
                ))
            }
            Some(t) => {
                for (col, x, y) in compare_rows(row, t) {
                    r.failed_cols.insert(col.clone());
                    if col == "content" || (col == "file_skeleton" && y.is_empty()) {
                        r.chunk_diffs.push(format!("  chunk {} {col}: {x}", row.chunk_index));
                    } else {
                        r.chunk_diffs.push(format!("  chunk {} {col}: rust {x} | reference {y}", row.chunk_index));
                    }
                }
            }
        }
        r.rows.push((row.clone(), theirs.cloned()));
    }
    for idx in by_index.keys() {
        if !ours.iter().any(|o| o.chunk_index == *idx) {
            r.failed_cols.insert("count".into());
            r.chunk_diffs.push(format!("  chunk {idx}: reference row with no rust chunk"));
        }
    }
}

/// `--fresh`: Rust against gmax's own Node chunking run fresh in one process
/// (`node/prepare.ts` on this repo's source), not against a store.
fn fresh(list: &str, out: &str, work: &str, tsx: &str) -> Result<()> {
    std::fs::create_dir_all(work)?;
    let rows_path = PathBuf::from(work).join("node-rows.jsonl");
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("node/prepare.ts");
    let status = std::process::Command::new(tsx).arg(&script).arg(list).arg(&rows_path).status()?;
    if !status.success() {
        bail!("node prepare failed: {status}");
    }
    let strs = |v: &Value| -> Vec<String> {
        v.as_array().map(|a| a.iter().map(|x| x.as_str().unwrap_or("").to_string()).collect()).unwrap_or_default()
    };
    let mut report = String::new();
    writeln!(report, "gmax Rust identity check against gmax's Node chunking, run fresh in one process (no store)")?;
    let mut by_lang: ByLang = BTreeMap::new();
    let (mut pass, mut compared) = (0, 0);
    for line in std::fs::read_to_string(&rows_path)?.lines() {
        let v: Value = serde_json::from_str(line)?;
        let path = v["path"].as_str().unwrap_or("").to_string();
        let mut r = FileResult { path: path.clone(), status: String::new(), chunk_diffs: vec![], failed_cols: Default::default(), rows: vec![] };
        if let Some(why) = v["skipped"].as_str() {
            writeln!(report, "FILE {path}\n  SKIPPED by gmax: {why}")?;
            continue;
        }
        let theirs: Vec<StoredRow> = v["rows"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|x| StoredRow {
                        hash: String::new(),
                        content: x["content"].as_str().unwrap_or("").to_string(),
                        start_line: x["start_line"].as_i64().unwrap_or(-1),
                        end_line: x["end_line"].as_i64().unwrap_or(-1),
                        chunk_index: x["chunk_index"].as_i64(),
                        is_anchor: x["is_anchor"].as_bool().unwrap_or(false),
                        chunk_type: x["chunk_type"].as_str().unwrap_or("").to_string(),
                        // Stored complexity is float32; round the same way.
                        complexity: x["complexity"].as_f64().map(|c| c as f32 as f64),
                        is_exported: x["is_exported"].as_bool().unwrap_or(false),
                        defined_symbols: strs(&x["defined_symbols"]),
                        referenced_symbols: strs(&x["referenced_symbols"]),
                        type_referenced_symbols: strs(&x["type_referenced_symbols"]),
                        member_referenced_symbols: strs(&x["member_referenced_symbols"]),
                        role: x["role"].as_str().unwrap_or("").to_string(),
                        parent_symbol: x["parent_symbol"].as_str().unwrap_or("").to_string(),
                        doc_token_ids: None,
                        imports: Some(strs(&x["imports"])),
                        exports: Some(strs(&x["exports"])),
                        file_skeleton: Some(x["file_skeleton"].as_str().unwrap_or("").to_string()),
                        doc_status: Some(x["doc_status"].as_str().map(String::from)),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let bytes = std::fs::read(&path).with_context(|| format!("read {path}"))?;
        let src = js::u16s(&String::from_utf8_lossy(&bytes));
        let ours = chunker::prepare(&path, &src).map_err(anyhow::Error::msg)?;
        compare_file(&mut r, ours, &theirs);
        compared += 1;
        let ok = r.chunk_diffs.is_empty();
        if ok {
            pass += 1;
        }
        let skeleton = r.rows.first().map_or(0, |(o, _)| o.file_skeleton.len());
        writeln!(
            report,
            "FILE {path}\n  {} rust rows / {} gmax rows; skeleton {} chars\n  rows: {}",
            r.rows.len(),
            theirs.len(),
            skeleton,
            if ok { "PASS (every compared column equal)".to_string() } else { format!("FAIL ({} differences)", r.chunk_diffs.len()) }
        )?;
        for d in &r.chunk_diffs {
            writeln!(report, "{d}")?;
        }
        let first = r.chunk_diffs.first().cloned();
        by_lang.entry(js::extname(&path).to_lowercase()).or_default().push((path, r.failed_cols, first));
    }
    writeln!(report, "\nSUMMARY: {pass}/{compared} files pass every column (token ids are not checked in this mode)")?;
    summarize(&mut report, &by_lang, "", false)?;
    std::fs::write(out, &report)?;
    print!("{report}");
    Ok(())
}

struct FileResult {
    path: String,
    status: String,
    chunk_diffs: Vec<String>,
    /// Columns with at least 1 difference ("count" when the chunk counts differ).
    failed_cols: std::collections::BTreeSet<String>,
    rows: Vec<(PreparedRow, Option<StoredRow>)>,
}

/// P4-2: embeds every compared chunk (this loads both ONNX models) and compares
/// with the stored embedding columns, then 1 vector search against LanceDB Node.
async fn vectors_report(a: &Args, results: &[FileResult], tk: &tokens::Tokenizers, report: &mut String) -> Result<()> {
    let paths: Vec<String> = results.iter().filter(|r| !r.rows.is_empty()).map(|r| r.path.clone()).collect();
    let stored = store::read_vectors(&a.store, &paths).await?;
    let env = vectors::init(&a.ort_lib)?;
    let mut dense_s = vectors::session(&env, &a.models.join(tokens::DENSE_MODEL).join(vectors::DENSE_FILE))?;
    let mut colbert_s = vectors::session(&env, &a.models.join(tokens::COLBERT_MODEL).join(vectors::COLBERT_FILE))?;
    writeln!(report, "\nP4-2 vectors (ONNX Runtime from {})", a.ort_lib.display())?;
    let (mut n, mut dense_same, mut colbert_same) = (0, 0, 0);
    let mut probe: Option<(String, Vec<f32>)> = None;
    for r in results {
        for (row, _) in &r.rows {
            let Some(sv) = stored.get(&(r.path.clone(), row.chunk_index)) else {
                writeln!(report, "  {}#{}: no stored vectors", r.path, row.chunk_index)?;
                continue;
            };
            n += 1;
            let d = tk.dense(&row.content)?;
            let dense = vectors::dense(&mut dense_s, &d.ids, &d.mask)?;
            let c = tk.colbert_doc(&row.content)?;
            let col = vectors::colbert(&mut colbert_s, &c.ids, &c.mask)?;
            let bytes = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
            if bytes(&dense) == bytes(&sv.vector) {
                dense_same += 1;
            } else {
                writeln!(
                    report,
                    "  {}#{} dense: max abs diff {:.3e}, cosine {:.9}",
                    r.path,
                    row.chunk_index,
                    vectors::max_abs_diff(&dense, &sv.vector),
                    vectors::cosine(&dense, &sv.vector)
                )?;
            }
            let int8_same = col.int8 == sv.colbert;
            let scale_same = col.scale.to_bits() == sv.scale.to_bits();
            let pooled_same = bytes(&col.pooled) == bytes(&sv.pooled);
            if int8_same && scale_same && pooled_same {
                colbert_same += 1;
            } else {
                let differing = col.int8.iter().zip(&sv.colbert).filter(|(x, y)| x != y).count();
                let max_int8 = col.int8.iter().zip(&sv.colbert).map(|(x, y)| (*x as i32 - *y as i32).abs()).max().unwrap_or(0);
                writeln!(
                    report,
                    "  {}#{} colbert: int8 len {} vs {}, {differing} values differ (max {max_int8}); scale {} vs {}; pooled max abs diff {:.3e}, cosine {:.9}",
                    r.path,
                    row.chunk_index,
                    col.int8.len(),
                    sv.colbert.len(),
                    col.scale,
                    sv.scale,
                    vectors::max_abs_diff(&col.pooled, &sv.pooled),
                    vectors::cosine(&col.pooled, &sv.pooled)
                )?;
            }
            if probe.is_none() && !row.is_anchor {
                probe = Some((sv.id.clone(), dense));
            }
        }
    }
    writeln!(report, "P4-2 SUMMARY: dense byte-identical {dense_same}/{n}; colbert (int8, scale, pooled) identical {colbert_same}/{n}")?;
    if let Some((id, v)) = probe {
        let ours = store::nearest_ids(&a.store, &v, 10).await?;
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("node/search.cjs");
        let out = std::process::Command::new(&a.node).arg(&script).arg(&a.lancedb_root).arg(a.store.trim_end_matches('/').trim_end_matches("chunks.lance").trim_end_matches('/')).arg(&id).output()?;
        if !out.status.success() {
            bail!("node search failed: {}", String::from_utf8_lossy(&out.stderr));
        }
        let theirs: Vec<String> = serde_json::from_slice(&out.stdout)?;
        writeln!(
            report,
            "search: top 10 for row {id}: {} (rust lance with the rust vector {ours:?}; LanceDB Node with the stored vector {theirs:?})",
            if ours == theirs { "EQUAL" } else { "DIFFER" }
        )?;
    }
    Ok(())
}

/// `--find <store> <LIKE>`: which stored paths still match the file on disk.
async fn find(store: &str, like: &str) -> Result<()> {
    for (path, hashes) in store::find_paths(store, like).await? {
        let Ok(bytes) = std::fs::read(&path) else {
            println!("missing {path}");
            continue;
        };
        let hash = sha256_hex(&bytes);
        let state = if hashes == [hash.clone()] {
            "single"
        } else if hashes.contains(&hash) {
            "kept"
        } else {
            "differs"
        };
        println!("{state} {} {path}", bytes.iter().filter(|&&b| b == b'\n').count());
    }
    Ok(())
}

/// `--grammars`: the linked grammars' fingerprints, in grammar-info.cjs's format.
fn grammars() -> Vec<String> {
    let mut out = Vec::new();
    for name in chunker::GRAMMAR_NAMES {
        let l = &chunker::language(name);
        let kinds: Vec<String> = (0..l.node_kind_count() as u16)
            .map(|i| format!("{}:{}", l.node_kind_for_id(i).unwrap_or(""), l.node_kind_is_named(i) as u8))
            .collect();
        let fields: Vec<&str> =
            (1..=l.field_count() as u16).map(|i| l.field_name_for_id(i).unwrap_or("")).collect();
        let digest = sha256_hex(format!("{}\n--\n{}", kinds.join("\n"), fields.join("\n")).as_bytes());
        out.push(format!(
            "{} abi={} kinds={} fields={} states={} digest={}",
            name,
            l.abi_version(),
            l.node_kind_count(),
            l.field_count(),
            l.parse_state_count(),
            &digest[..16]
        ));
    }
    out
}

#[tokio::main]
async fn main() -> Result<()> {
    let argv: Vec<String> = std::env::args().collect();
    if argv.len() == 4 && argv[1] == "--find" {
        return find(&argv[2], &argv[3]).await;
    }
    if argv.len() == 2 && argv[1] == "--grammars" {
        grammars().iter().for_each(|l| println!("{l}"));
        return Ok(());
    }
    if argv.len() == 6 && argv[1] == "--fresh" {
        return fresh(&argv[2], &argv[3], &argv[4], &argv[5]);
    }
    if argv.len() > 2 && argv[1] == "--chunks" {
        for path in &argv[2..] {
            let bytes = std::fs::read(path).with_context(|| format!("read {path}"))?;
            let rows = chunker::prepare(path, &js::u16s(&String::from_utf8_lossy(&bytes))).map_err(anyhow::Error::msg)?;
            let spans: Vec<String> = rows
                .iter()
                .filter(|r| !r.is_anchor)
                .map(|r| format!("{}-{}:{}", r.start_line, r.end_line, r.chunk_type))
                .collect();
            println!("FILE {} chunks {} {}", path.rsplit('/').next().unwrap_or(path), spans.len(), spans.join(" "));
        }
        return Ok(());
    }
    let a = args()?;
    std::fs::create_dir_all(&a.work)?;
    let paths: Vec<String> = std::fs::read_to_string(&a.files)?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect();
    let (version, stored) = store::read_rows(&a.store, &paths).await?;

    let mut results: Vec<FileResult> = Vec::new();
    for path in &paths {
        let mut r = FileResult { path: path.clone(), status: String::new(), chunk_diffs: vec![], failed_cols: Default::default(), rows: vec![] };
        let Some(rows) = stored.get(path) else {
            r.status = "SKIPPED: no rows on the store copy".into();
            results.push(r);
            continue;
        };
        let bytes = std::fs::read(path).with_context(|| format!("read {path}"))?;
        let hash = sha256_hex(&bytes);
        // A row gmax kept unchanged across an edit keeps the hash of the
        // revision that wrote it (kept-rows.ts), so a file's rows can carry
        // several hashes. The file matches when its disk hash is one of them.
        let at_disk = rows.iter().filter(|r| r.hash == hash).count();
        if at_disk == 0 && !a.force {
            let mut hashes: Vec<&str> = rows.iter().map(|r| r.hash.as_str()).collect();
            hashes.sort();
            hashes.dedup();
            r.status = format!("SKIPPED: hash differs (disk {hash}, stored {hashes:?})");
            results.push(r);
            continue;
        }
        let kept_note = if at_disk == rows.len() {
            "every row at the disk hash".to_string()
        } else {
            format!("{at_disk} rows at the disk hash, {} kept from earlier revisions", rows.len() - at_disk)
        };
        let src = js::u16s(&String::from_utf8_lossy(&bytes));
        let ours = chunker::prepare(path, &src).map_err(anyhow::Error::msg)?;
        let n_ours = ours.len();
        compare_file(&mut r, ours, rows);
        r.status = format!(
            "{} lines; compared {} rust chunks / {} stored rows; {kept_note}",
            bytes.iter().filter(|&&b| b == b'\n').count(),
            n_ours,
            rows.len()
        );
        results.push(r);
    }

    // Token ids: gmax's own tokenizer path in Node, on the Rust embedding inputs.
    let tok_in = a.work.join("tokens-in.jsonl");
    let tok_out = a.work.join("tokens-out.jsonl");
    let mut input = String::new();
    for r in &results {
        for (row, _) in &r.rows {
            let key = format!("{}#{}", r.path, row.chunk_index);
            input.push_str(&json!({"key": key, "text": row.content}).to_string());
            input.push('\n');
        }
    }
    std::fs::write(&tok_in, input)?;
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("node/tokenize.cjs");
    let status = std::process::Command::new(&a.node)
        .arg(&script)
        .arg(&a.gmax_root)
        .arg(&tok_in)
        .arg(&tok_out)
        .status()?;
    if !status.success() {
        bail!("node tokenizer failed: {status}");
    }
    let mut gmax: BTreeMap<String, Value> = BTreeMap::new();
    for line in std::fs::read_to_string(&tok_out)?.lines() {
        let v: Value = serde_json::from_str(line)?;
        gmax.insert(v["key"].as_str().unwrap().to_string(), v);
    }
    let ids = |v: &Value| -> Vec<i64> {
        v.as_array().map(|a| a.iter().map(|x| x.as_i64().unwrap()).collect()).unwrap_or_default()
    };
    let tk = tokens::Tokenizers::new(&a.models)?;

    let mut report = String::new();
    writeln!(report, "gmax Rust identity check, P4-1 (chunks and token ids; no embedding model loaded)")?;
    writeln!(report, "store: {} (Lance version {version}, opened read-only)", a.store)?;
    writeln!(report, "gmax side of tokens: {} (transformers {})", a.gmax_root.display(), gmax["__special__"]["transformers"])?;
    let node_special = &gmax["__special__"]["colbert"];
    let mut special_diffs = Vec::new();
    for (name, id) in tk.special {
        if node_special[name].as_i64() != Some(id) {
            special_diffs.push(format!("{name}: rust {id} vs gmax {}", node_special[name]));
        }
    }
    writeln!(
        report,
        "ColBERT special ids: rust {:?}; {}",
        tk.special,
        if special_diffs.is_empty() { "equal to gmax".to_string() } else { special_diffs.join(", ") }
    )?;
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("node/grammar-info.cjs");
    let wasm = std::process::Command::new(&a.node)
        .arg(&script)
        .arg(&a.gmax_root)
        .args(chunker::GRAMMAR_NAMES)
        .output()?;
    let wasm = String::from_utf8_lossy(&wasm.stdout);
    let wasm: Vec<&str> = wasm.lines().collect();
    for (native, w) in grammars().iter().zip(wasm.iter().map(Some).chain(std::iter::repeat(None))) {
        let same = w.is_some_and(|w| *w == native);
        writeln!(
            report,
            "grammar {}: native {native} | wasm {}",
            if same { "EQUAL" } else { "DIFFERS" },
            w.copied().unwrap_or("<missing>")
        )?;
    }
    writeln!(report)?;

    let (mut pass_files, mut compared_files) = (0, 0);
    let mut hf_truncation_diffs = 0;
    let mut by_lang: BTreeMap<String, Vec<(String, std::collections::BTreeSet<String>, Option<String>)>> =
        BTreeMap::new();
    for r in &results {
        if r.rows.is_empty() {
            writeln!(report, "FILE {}\n  {}", r.path, r.status)?;
            continue;
        }
        compared_files += 1;
        let mut tok_diffs = Vec::new();
        let (mut tok_checked, mut stored_checked) = (0, 0);
        for (row, stored_row) in &r.rows {
            let key = format!("{}#{}", r.path, row.chunk_index);
            let g = gmax.get(&key).context("missing gmax tokens")?;
            let c = tk.colbert_doc(&row.content)?;
            let d = tk.dense(&row.content)?;
            let h = tk.dense_hf(&row.content)?;
            tok_checked += 1;
            let checks = [
                ("colbert ids", &c.ids, ids(&g["colbert"]["ids"])),
                ("colbert attention_mask", &c.mask, ids(&g["colbert"]["mask"])),
                ("dense ids", &d.ids, ids(&g["dense"]["ids"])),
                ("dense attention_mask", &d.mask, ids(&g["dense"]["mask"])),
            ];
            for (name, ours, theirs) in checks {
                if let Some(msg) = ids_diff(ours, &theirs) {
                    tok_diffs.push(format!("  chunk {} {name}: {msg}", row.chunk_index));
                }
            }
            if !g["dense"]["type_ids"].is_null() {
                tok_diffs.push(format!("  chunk {} dense token_type_ids: gmax returned some, rust expects none", row.chunk_index));
            }
            if ids_diff(&h.ids, &ids(&g["dense"]["ids"])).is_some() {
                hf_truncation_diffs += 1;
            }
            if let Some(stored_ids) = stored_row.as_ref().and_then(|s| s.doc_token_ids.as_ref()) {
                stored_checked += 1;
                if let Some(msg) = ids_diff(&c.ids, stored_ids) {
                    tok_diffs.push(format!("  chunk {} stored doc_token_ids: {msg}", row.chunk_index));
                }
            }
        }
        let chunks_ok = r.chunk_diffs.is_empty();
        let tokens_ok = tok_diffs.is_empty();
        if chunks_ok && tokens_ok {
            pass_files += 1;
        }
        let lang = js::extname(&r.path).to_lowercase();
        let mut failed = r.failed_cols.clone();
        if !tokens_ok {
            failed.insert("tokens".into());
        }
        let first = r.chunk_diffs.iter().chain(&tok_diffs).next().cloned();
        by_lang.entry(lang).or_default().push((r.path.clone(), failed, first));
        writeln!(
            report,
            "FILE {}\n  {}\n  chunks: {}\n  tokens: {} ({tok_checked} chunks vs gmax tokenizer; colbert ids vs stored doc_token_ids on {stored_checked})",
            r.path,
            r.status,
            if chunks_ok { "PASS (every compared column equal)".to_string() } else { format!("FAIL ({} differences)", r.chunk_diffs.len()) },
            if tokens_ok { "PASS".to_string() } else { format!("FAIL ({} differences)", tok_diffs.len()) },
        )?;
        for d in r.chunk_diffs.iter().chain(&tok_diffs) {
            writeln!(report, "{d}")?;
        }
    }
    writeln!(report)?;
    writeln!(
        report,
        "SUMMARY: {pass_files}/{compared_files} compared files pass chunks and tokens; {} skipped",
        results.len() - compared_files
    )?;
    let no_doc_status = stored.values().flatten().all(|r| r.doc_status.is_none());
    summarize(&mut report, &by_lang, if no_doc_status { "the store copy has no doc_status column" } else { "" }, true)?;
    writeln!(
        report,
        "contrast: the tokenizers crate's own truncation (max_length 256, keeps [SEP]) differs from gmax's dense ids on {hf_truncation_diffs} chunks"
    )?;
    if a.vectors {
        vectors_report(&a, &results, &tk, &mut report).await?;
    }
    std::fs::write(&a.out, &report)?;
    print!("{report}");
    Ok(())
}
