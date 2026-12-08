//! P4-2: dense and ColBERT vectors with ONNX Runtime, as gmax's worker makes
//! them (`granite.ts`, `colbert.ts`, `onnx-options.ts`). Nothing here runs
//! unless `--vectors` is passed: it loads both embedding models.

use anyhow::{Context, Result, anyhow};
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use std::path::Path;

pub const DENSE_FILE: &str = "onnx/model_quantized.onnx";
pub const COLBERT_FILE: &str = "onnx/model_int8.onnx";
pub const VECTOR_DIM: usize = 384;

/// The ColBERT representation gmax stores for a chunk.
pub struct Colbert {
    pub int8: Vec<i8>,
    pub scale: f64,
    pub pooled: Vec<f32>,
}

/// Loads the ONNX Runtime library (`load-dynamic`), e.g. onnxruntime-node's
/// `libonnxruntime.so.1` (1.30.0).
pub fn init(lib: &Path) -> Result<ort::environment::Environment> {
    ort::init_from(lib).map_err(|e| anyhow!("{e}"))?.build().map_err(|e| anyhow!("{e}"))
}

/// `cpuSessionOptions()`: CPU provider without its arena, intra-op threads from
/// GMAX_ONNX_THREADS (1 to 4, default 1), 1 inter-op thread, every graph
/// optimization, no memory pattern, no intra-op spinning.
pub fn session(env: &ort::environment::Environment, model: &Path) -> Result<Session> {
    let threads = std::env::var("GMAX_ONNX_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .map(|n| n.min(4))
        .unwrap_or(1);
    let e = |e: ort::Error<_>| anyhow!("{e}");
    Session::builder(env)
        .map_err(|e| anyhow!("{e}"))?
        .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
        .map_err(e)?
        .with_intra_threads(threads)
        .map_err(e)?
        .with_inter_threads(1)
        .map_err(e)?
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(e)?
        .with_memory_pattern(false)
        .map_err(e)?
        .with_intra_op_spinning(false)
        .map_err(e)?
        .commit_from_file(model)
        .map_err(|e| anyhow!("{e}"))
}

fn i64_tensor(v: &[i64]) -> Result<Tensor<i64>> {
    Tensor::from_array(([1usize, v.len()], v.to_vec().into_boxed_slice())).map_err(|e| anyhow!("{e}"))
}

/// `GraniteModel.inferBatch` for 1 text, then `meanPool` at 384 dimensions.
pub fn dense(session: &mut Session, ids: &[i64], mask: &[i64]) -> Result<Vec<f32>> {
    let names: Vec<String> = session.inputs().iter().map(|i| i.name().to_string()).collect();
    let mut inputs: Vec<(String, Tensor<i64>)> = Vec::new();
    for name in &names {
        let t = match name.as_str() {
            "input_ids" => i64_tensor(ids)?,
            "attention_mask" => i64_tensor(mask)?,
            "token_type_ids" => i64_tensor(&vec![0; ids.len()])?,
            other => return Err(anyhow!("unexpected dense input {other}")),
        };
        inputs.push((name.clone(), t));
    }
    let first_output = session.outputs()[0].name().to_string();
    let out = session.run(inputs)?;
    let hidden = out.get("last_hidden_state").or_else(|| out.get(&first_output)).context("no hidden state")?;
    let (shape, data) = hidden.try_extract_tensor::<f32>()?;
    let (seq, hidden_dim) = (shape[1] as usize, shape[2] as usize);
    let usable = seq.min(mask.len());
    let dim = hidden_dim.min(VECTOR_DIM);
    let mut sum = vec![0f32; dim];
    let mut count = 0u32;
    for s in 0..usable {
        if mask[s] > 0 {
            count += 1;
            for d in 0..dim {
                sum[d] += data[s * hidden_dim + d];
            }
        }
    }
    let count = count.max(1) as f32;
    let mut norm = 0f64;
    for v in sum.iter_mut() {
        *v /= count;
        norm += (*v as f64) * (*v as f64);
    }
    let norm = if norm.sqrt() == 0.0 { 1.0 } else { norm.sqrt() };
    for v in sum.iter_mut() {
        *v = (*v as f64 / norm) as f32;
    }
    sum.resize(VECTOR_DIM, 0.0);
    Ok(sum)
}

/// `ColbertModel.inferBatch` for 1 text: per-token L2 normalization, int8 at
/// 127/max, the max as scale, and the mean of normalized tokens, L2 normalized.
pub fn colbert(session: &mut Session, ids: &[i64], mask: &[i64]) -> Result<Colbert> {
    let first_output = session.outputs()[0].name().to_string();
    let out = session.run(vec![
        ("input_ids".to_string(), i64_tensor(ids)?),
        ("attention_mask".to_string(), i64_tensor(mask)?),
    ])?;
    let (shape, data) = out.get(&first_output).context("no ColBERT output")?.try_extract_tensor::<f32>()?;
    let dim = shape[2] as usize;
    let len = ids.len();
    let mut normalized = vec![0f32; len * dim];
    let mut max_val = 0f64;
    for s in 0..len {
        let row = &data[s * dim..(s + 1) * dim];
        let sum_sq: f64 = row.iter().map(|&v| (v as f64) * (v as f64)).sum();
        let norm = if sum_sq.sqrt() == 0.0 { 1.0 } else { sum_sq.sqrt() };
        for d in 0..dim {
            let val = row[d] as f64 / norm;
            normalized[s * dim + d] = val as f32;
            if val.abs() > max_val {
                max_val = val.abs();
            }
        }
    }
    if max_val == 0.0 {
        max_val = 1.0;
    }
    // Math.round rounds halves up.
    let int8 = normalized
        .iter()
        .map(|&v| ((v as f64 / max_val) * 127.0 + 0.5).floor().clamp(-127.0, 127.0) as i8)
        .collect();
    let mut pooled = vec![0f32; dim];
    for s in 0..len {
        for d in 0..dim {
            pooled[d] += normalized[s * dim + d];
        }
    }
    let tokens = len.max(1) as f32;
    let mut pn = 0f64;
    for v in pooled.iter_mut() {
        *v /= tokens;
        pn += (*v as f64) * (*v as f64);
    }
    let pn = if pn.sqrt() == 0.0 { 1.0 } else { pn.sqrt() };
    for v in pooled.iter_mut() {
        *v = (*v as f64 / pn) as f32;
    }
    Ok(Colbert { int8, scale: max_val, pooled })
}

pub fn max_abs_diff(a: &[f32], b: &[f32]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (*x as f64 - *y as f64).abs()).fold(0.0, f64::max)
}

pub fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let dot: f64 = a.iter().zip(b).map(|(x, y)| *x as f64 * *y as f64).sum();
    let na: f64 = a.iter().map(|x| (*x as f64).powi(2)).sum::<f64>().sqrt();
    let nb: f64 = b.iter().map(|x| (*x as f64).powi(2)).sum::<f64>().sqrt();
    dot / (na * nb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_round_halves_up() {
        let r = |x: f64| (x + 0.5).floor();
        assert_eq!(r(-0.5), 0.0);
        assert_eq!(r(0.5), 1.0);
        assert_eq!(r(-1.5), -1.0);
    }

    #[test]
    fn cosine_and_diff() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-12);
        assert_eq!(max_abs_diff(&[1.0, 2.0], &[1.0, 2.5]), 0.5);
    }
}
