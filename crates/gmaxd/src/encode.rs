//! Query encoding: the dense vector and the ColBERT query matrix, as gmax's
//! worker builds them (`WorkerOrchestrator.encodeQuery`, `encodeDense` in
//! `granite.ts`, `ColBERTTokenizer.encodeQuery`). The tokenizer and ONNX
//! session code comes from `prototypes/rust-identity` (`tokens.rs`,
//! `vectors.rs`), whose dense and ColBERT document bytes equal Node's (P4-2).

use anyhow::{Context, Result, anyhow};
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use std::path::Path;
use std::sync::Mutex;
use tokenizers::Tokenizer;

pub const COLBERT_MODEL: &str = "ryandono/mxbai-edge-colbert-v0-17m-onnx-int8";
pub const DENSE_MODEL: &str = "onnx-community/granite-embedding-small-english-r2-ONNX";
const DENSE_FILE: &str = "onnx/model_quantized.onnx";
const COLBERT_FILE: &str = "onnx/model_int8.onnx";
pub const VECTOR_DIM: usize = 384;
pub const COLBERT_DIM: usize = 48;
const DENSE_MAX_TOKENS: usize = 256;
const QUERY_MAXLEN: usize = 32;

pub struct QueryEncoding {
    pub dense: Vec<f32>,
    /// Rows normalized in f64 and stored as f32, the values the rerank worker
    /// reads after `new Float32Array(row)`.
    pub colbert: Vec<Vec<f32>>,
    pub colbert_dim: usize,
}

pub struct Encoder {
    _env: ort::environment::Environment,
    dense_tok: Tokenizer,
    colbert_tok: Tokenizer,
    dense_sep: i64,
    cls: i64,
    sep: i64,
    mask: i64,
    query_marker: i64,
    dense: Mutex<Session>,
    colbert: Mutex<Session>,
}

fn load_tokenizer(models: &Path, id: &str) -> Result<Tokenizer> {
    Tokenizer::from_file(models.join(id).join("tokenizer.json")).map_err(|e| anyhow!("{e}"))
}

/// `cpuSessionOptions()`: CPU provider without its arena, intra-op threads
/// from GMAX_ONNX_THREADS (1 to 4, default 1), 1 inter-op thread, every graph
/// optimization, no memory pattern, no intra-op spinning.
fn session(env: &ort::environment::Environment, model: &Path) -> Result<Session> {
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

impl Encoder {
    pub fn new(models: &Path, ort_lib: &Path) -> Result<Self> {
        let env = ort::init_from(ort_lib).map_err(|e| anyhow!("{e}"))?.build().map_err(|e| anyhow!("{e}"))?;
        let colbert_tok = load_tokenizer(models, COLBERT_MODEL)?;
        let dense_tok = load_tokenizer(models, DENSE_MODEL)?;
        // ColBERTTokenizer.init: the same names, the same fallbacks.
        let get = |t: &str, fallback: i64| colbert_tok.token_to_id(t).map(i64::from).unwrap_or(fallback);
        let (cls, sep, mask, query_marker) =
            (get("[CLS]", 50281), get("[SEP]", 50282), get("[MASK]", 50284), get("[Q] ", 50368));
        let dense_sep = dense_tok.token_to_id("[SEP]").map(i64::from).context("dense tokenizer has no [SEP]")?;
        let dense = session(&env, &models.join(DENSE_MODEL).join(DENSE_FILE))?;
        let colbert = session(&env, &models.join(COLBERT_MODEL).join(COLBERT_FILE))?;
        Ok(Self {
            _env: env,
            dense_tok,
            colbert_tok,
            dense_sep,
            cls,
            sep,
            mask,
            query_marker,
            dense: Mutex::new(dense),
            colbert: Mutex::new(colbert),
        })
    }

    /// `encodeDense` for 1 text: `[CLS] ... [SEP]` cut to 256 ids, and a row
    /// that fills the limit ends in `[SEP]`.
    fn dense_ids(&self, text: &str) -> Result<(Vec<i64>, Vec<i64>)> {
        let enc = self.dense_tok.encode(text, true).map_err(|e| anyhow!("{e}"))?;
        let mut ids: Vec<i64> = enc.get_ids().iter().take(DENSE_MAX_TOKENS).map(|&i| i as i64).collect();
        let mask: Vec<i64> = enc.get_attention_mask().iter().take(DENSE_MAX_TOKENS).map(|&i| i as i64).collect();
        if ids.len() == DENSE_MAX_TOKENS && mask[DENSE_MAX_TOKENS - 1] > 0 {
            ids[DENSE_MAX_TOKENS - 1] = self.dense_sep;
        }
        Ok((ids, mask))
    }

    /// `GraniteModel.inferBatch` for 1 text, then `meanPool` at 384 dimensions.
    fn dense(&self, text: &str) -> Result<Vec<f32>> {
        let (ids, mask) = self.dense_ids(text)?;
        let mut session = self.dense.lock().map_err(|_| anyhow!("dense session poisoned"))?;
        let names: Vec<String> = session.inputs().iter().map(|i| i.name().to_string()).collect();
        let mut inputs: Vec<(String, Tensor<i64>)> = Vec::new();
        for name in &names {
            let t = match name.as_str() {
                "input_ids" => i64_tensor(&ids)?,
                "attention_mask" => i64_tensor(&mask)?,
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
        // A Float32Array sum: every step rounds to f32.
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

    /// `ColBERTTokenizer.encodeQuery`: at most 29 text ids, `[CLS] [Q] ... [SEP]`,
    /// padded with `[MASK]` to 32, every position attended.
    pub fn colbert_query_ids(&self, text: &str) -> Result<Vec<i64>> {
        let enc = self.colbert_tok.encode(text, false).map_err(|e| anyhow!("{e}"))?;
        let mut ids = vec![self.cls, self.query_marker];
        ids.extend(enc.get_ids().iter().take(QUERY_MAXLEN - 3).map(|&i| i as i64));
        ids.push(self.sep);
        while ids.len() < QUERY_MAXLEN {
            ids.push(self.mask);
        }
        ids.truncate(QUERY_MAXLEN);
        Ok(ids)
    }

    /// The ColBERT half of `encodeQuery`: each token row divided by its L2
    /// norm (f64) when the norm is above 1e-9.
    fn colbert(&self, text: &str) -> Result<(Vec<Vec<f32>>, usize)> {
        let ids = self.colbert_query_ids(text)?;
        let mask = vec![1i64; ids.len()];
        let mut session = self.colbert.lock().map_err(|_| anyhow!("colbert session poisoned"))?;
        let first_output = session.outputs()[0].name().to_string();
        let out = session.run(vec![
            ("input_ids".to_string(), i64_tensor(&ids)?),
            ("attention_mask".to_string(), i64_tensor(&mask)?),
        ])?;
        let (shape, data) = out.get(&first_output).context("no ColBERT output")?.try_extract_tensor::<f32>()?;
        let (seq, dim) = (shape[1] as usize, shape[2] as usize);
        let mut matrix = Vec::with_capacity(seq);
        for s in 0..seq {
            let row = &data[s * dim..(s + 1) * dim];
            let sum_sq: f64 = row.iter().map(|&v| (v as f64) * (v as f64)).sum();
            let norm = sum_sq.sqrt();
            let out: Vec<f32> = if norm > 1e-9 {
                row.iter().map(|&v| (v as f64 / norm) as f32).collect()
            } else {
                row.to_vec()
            };
            matrix.push(out);
        }
        Ok((matrix, dim))
    }

    pub fn encode_query(&self, text: &str) -> Result<QueryEncoding> {
        let dense = self.dense(text)?;
        let (colbert, colbert_dim) = self.colbert(text)?;
        Ok(QueryEncoding { dense, colbert, colbert_dim })
    }
}
