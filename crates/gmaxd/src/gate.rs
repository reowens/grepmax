//! The search gate: replays a query set through a running `gmaxd serve` over
//! its socket, rerank off and on, and compares the top results' ids and order
//! with a baseline written by `src/eval-search-baseline.ts`. For each query
//! whose order differs it names the first differing rank and the first stage
//! where the baseline's chunk at that rank scores differently.

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use crate::sys::ipc::AsyncStream;

fn read_json(path: &str) -> Result<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).with_context(|| format!("read {path}"))?)
        .with_context(|| format!("parse {path}"))
}

pub async fn request(socket: &str, req: &Value) -> Result<Value> {
    let mut conn = AsyncStream::connect(socket).await.with_context(|| format!("connect {socket}"))?;
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    conn.write_all(line.as_bytes()).await?;
    let mut buf = String::new();
    conn.read_to_string(&mut buf).await?;
    serde_json::from_str(buf.trim_end()).context("parse response")
}

/// Stage numbers for one chunk id in one run.
#[derive(Default, Clone, Debug)]
struct Stages {
    vector_rank: Option<u64>,
    vector_distance: Option<f64>,
    fts_rank: Option<u64>,
    fts_score: Option<f64>,
    rrf: Option<f64>,
    fusion_rank: Option<u64>,
    base: Option<f64>,
    boost: Option<f64>,
}

fn f(v: &Value) -> Option<f64> {
    v.as_f64()
}

fn rust_top(resp: &Value, prefix: &str) -> Result<(Vec<Value>, HashMap<String, Stages>)> {
    if resp.get("ok") != Some(&Value::Bool(true)) {
        return Err(anyhow!("search failed: {resp}"));
    }
    let diag = &resp["diagnostics"];
    let mut by_final: HashMap<u64, String> = HashMap::new();
    let mut fusion: HashMap<String, u64> = HashMap::new();
    for c in diag["trace"]["candidates"].as_array().into_iter().flatten() {
        let id = c["id"].as_str().unwrap_or("").to_string();
        if let Some(r) = c["ranks"]["final"].as_u64().filter(|r| *r > 0) {
            by_final.insert(r, id.clone());
        }
        if let Some(r) = c["ranks"]["fusion"].as_u64() {
            fusion.insert(id, r);
        }
    }
    let mut stages: HashMap<String, Stages> = HashMap::new();
    for (stage, list) in [("vector", &resp["debugStages"]["vector"]), ("fts", &resp["debugStages"]["fts"])] {
        for (i, pair) in list.as_array().into_iter().flatten().enumerate() {
            let id = pair[0].as_str().unwrap_or("").to_string();
            let s = stages.entry(id).or_default();
            if stage == "vector" && s.vector_rank.is_none() {
                s.vector_rank = Some(i as u64 + 1);
                s.vector_distance = f(&pair[1]);
            } else if stage == "fts" && s.fts_rank.is_none() {
                s.fts_rank = Some(i as u64 + 1);
                s.fts_score = f(&pair[1]);
            }
        }
    }
    for (id, r) in &fusion {
        stages.entry(id.clone()).or_default().fusion_rank = Some(*r);
    }
    let mut top = Vec::new();
    for (i, chunk) in resp["data"].as_array().into_iter().flatten().enumerate() {
        let id = by_final.get(&(i as u64 + 1)).cloned();
        let b = &chunk["scoreBreakdown"];
        if let Some(id) = &id {
            let s = stages.entry(id.clone()).or_default();
            s.rrf = f(&b["fused"]);
            s.base = f(&b["rerank"]);
            s.boost = f(&b["boost"]);
        }
        let abs = chunk["metadata"]["path"].as_str().unwrap_or("");
        top.push(json!({
            "rank": i + 1,
            "path": abs.strip_prefix(prefix).unwrap_or(abs),
            "startLine": chunk["generated_metadata"]["start_line"],
            "endLine": chunk["generated_metadata"]["end_line"],
            "chunkId": id,
            "scores": {
                "rrf": b["fused"], "base": b["rerank"], "boost": b["boost"], "archive": b["archive"],
                "normalized": chunk["score"],
            },
        }));
    }
    Ok((top, stages))
}

fn baseline_stages(top: &[Value]) -> HashMap<String, Stages> {
    top.iter()
        .filter_map(|t| {
            let id = t["chunkId"].as_str()?.to_string();
            let s = &t["scores"];
            Some((
                id,
                Stages {
                    vector_rank: s["vectorRank"].as_u64(),
                    vector_distance: f(&s["vectorDistance"]),
                    fts_rank: s["ftsRank"].as_u64(),
                    fts_score: f(&s["ftsScore"]),
                    rrf: f(&s["rrf"]),
                    fusion_rank: s["fusionRank"].as_u64(),
                    base: f(&s["base"]),
                    boost: f(&s["boost"]),
                },
            ))
        })
        .collect()
}

/// The first stage where a chunk's numbers differ between the two runs.
fn first_stage_diff(b: &Stages, r: &Stages) -> String {
    let close = |x: Option<f64>, y: Option<f64>| match (x, y) {
        (Some(x), Some(y)) => (x - y).abs() <= 1e-9 * x.abs().max(1.0),
        (None, None) => true,
        _ => false,
    };
    if b.vector_rank != r.vector_rank || !close(b.vector_distance, r.vector_distance) {
        return format!(
            "vector (rank {:?} vs {:?}, distance {:?} vs {:?})",
            b.vector_rank, r.vector_rank, b.vector_distance, r.vector_distance
        );
    }
    if b.fts_rank != r.fts_rank || !close(b.fts_score, r.fts_score) {
        return format!("fts (rank {:?} vs {:?}, score {:?} vs {:?})", b.fts_rank, r.fts_rank, b.fts_score, r.fts_score);
    }
    if !close(b.rrf, r.rrf) || b.fusion_rank != r.fusion_rank {
        return format!("fusion (rrf {:?} vs {:?}, rank {:?} vs {:?})", b.rrf, r.rrf, b.fusion_rank, r.fusion_rank);
    }
    if !close(b.base, r.base) {
        return format!("rerank base ({:?} vs {:?})", b.base, r.base);
    }
    if !close(b.boost, r.boost) {
        return format!("boost ({:?} vs {:?})", b.boost, r.boost);
    }
    "no stage difference in the recorded numbers (dedup, per-file cap or tie order)".into()
}

pub async fn run(args: &[(String, String)]) -> Result<()> {
    let get = |k: &str| super::one(args, k);
    let socket = get("socket")?;
    let root = get("project-root")?.trim_end_matches('/').to_string();
    let prefix = format!("{root}/");
    let queries = read_json(&get("queries")?)?;
    let out = PathBuf::from(get("out")?);
    std::fs::create_dir_all(&out)?;
    let mut report = String::new();
    let mut summary = json!({});
    for (mode, base_path) in [("off", get("baseline-off")?), ("on", get("baseline-on")?)] {
        let baseline = read_json(&base_path)?;
        let base_by_id: HashMap<String, &Value> = baseline["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| Some((r["id"].as_str()?.to_string(), r)))
            .collect();
        let mut results = Vec::new();
        let (mut exact, mut total) = (0, 0);
        let mut mismatches = Vec::new();
        let mut equal = HashMap::<&str, (u32, u32)>::new();
        let _ = writeln!(report, "== rerank {mode}");
        for q in queries.as_array().into_iter().flatten() {
            let id = q["id"].as_str().unwrap_or("").to_string();
            let req = json!({
                "cmd": "search", "projectRoot": root, "query": q["query"], "limit": 20, "pathPrefix": ".",
                "rerank": mode == "on", "explain": true, "diagnostics": true, "debugStages": true,
            });
            let started = Instant::now();
            let resp = request(&socket, &req).await?;
            let elapsed = started.elapsed().as_millis();
            let (top, rust) = rust_top(&resp, &prefix)?;
            total += 1;
            let b = base_by_id.get(&id).ok_or_else(|| anyhow!("baseline has no {id}"))?;
            let btop: Vec<Value> = b["top"].as_array().cloned().unwrap_or_default();
            let bstages = baseline_stages(&btop);
            for (bid, bs) in &bstages {
                let rs = rust.get(bid).cloned().unwrap_or_default();
                let mut tally = |name: &'static str, same: bool| {
                    let e = equal.entry(name).or_default();
                    e.1 += 1;
                    if same {
                        e.0 += 1;
                    }
                };
                tally("vectorDistance", bs.vector_distance == rs.vector_distance);
                tally("vectorRank", bs.vector_rank == rs.vector_rank);
                tally("ftsScore", bs.fts_score == rs.fts_score);
                tally("ftsRank", bs.fts_rank == rs.fts_rank);
                tally("fusionRank", bs.fusion_rank == rs.fusion_rank);
                if rs.rrf.is_some() {
                    tally("rrf", bs.rrf == rs.rrf);
                    tally("base", bs.base == rs.base);
                    tally("boost", bs.boost == rs.boost);
                }
            }
            let bids: Vec<Option<&str>> = btop.iter().map(|t| t["chunkId"].as_str()).collect();
            let rids: Vec<Option<&str>> = top.iter().map(|t| t["chunkId"].as_str()).collect();
            let gate = &resp["diagnostics"]["gate"];
            if bids == rids {
                exact += 1;
                let _ = writeln!(report, "{id} match ({} results, {elapsed} ms)", rids.len());
            } else {
                let first = (0..bids.len().max(rids.len()))
                    .find(|&i| bids.get(i) != rids.get(i))
                    .unwrap_or(0);
                let bid = bids.get(first).copied().flatten();
                let rid = rids.get(first).copied().flatten();
                let why_b = bid
                    .map(|x| first_stage_diff(&bstages[x], &rust.get(x).cloned().unwrap_or_default()))
                    .unwrap_or_else(|| "baseline has no row here".into());
                let in_rust_top = bid.is_some_and(|x| rids.contains(&Some(x)));
                let in_base_top = rid.is_some_and(|x| bids.contains(&Some(x)));
                let line = format!(
                    "{id} differs at rank {} (baseline {} results, rust {}): baseline {:?} {}, rust {:?} {}; baseline chunk: {why_b}; gate b={} r={}",
                    first + 1,
                    bids.len(),
                    rids.len(),
                    bid,
                    if in_rust_top { "is lower in rust" } else { "not in rust top" },
                    rid,
                    if in_base_top { "is lower in baseline" } else { "not in baseline top" },
                    b["gate"],
                    gate
                );
                let _ = writeln!(report, "{line}");
                mismatches.push(json!({"id": id, "firstRank": first + 1, "detail": line}));
            }
            results.push(json!({"id": id, "query": q["query"], "elapsedMs": elapsed as u64, "gate": gate,
                "stages": resp["diagnostics"]["stages"], "warnings": resp.get("warnings"), "top": top}));
        }
        let eq: serde_json::Map<String, Value> =
            equal.iter().map(|(k, (s, t))| (k.to_string(), json!(format!("{s}/{t}")))).collect();
        let _ = writeln!(report, "rerank {mode}: {exact} of {total} exact; baseline top-row numbers equal: {}", Value::Object(eq.clone()));
        summary[mode] = json!({"exact": exact, "total": total, "mismatches": mismatches, "equalScores": eq});
        std::fs::write(
            out.join(format!("rust-rerank-{mode}.json")),
            serde_json::to_string_pretty(&json!({"rerankRequested": mode == "on", "limit": 20, "results": results}))?,
        )?;
    }
    std::fs::write(out.join("gate-report.txt"), &report)?;
    std::fs::write(out.join("gate-summary.json"), serde_json::to_string_pretty(&summary)?)?;
    print!("{report}");
    Ok(())
}
