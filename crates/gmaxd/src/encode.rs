//! Query encoding: the dense vector and the ColBERT query matrix, as gmax's
//! worker builds them (`WorkerOrchestrator.encodeQuery`, `encodeDense` in
//! `granite.ts`, `ColBERTTokenizer.encodeQuery`). The tokenizer and ONNX
//! session code comes from `prototypes/rust-identity` (`tokens.rs`,
//! `vectors.rs`), whose dense and ColBERT document bytes equal Node's (P4-2).
//! The models are the document embedder's (`crate::embed`), shared.

use crate::embed::Embedder;
use anyhow::{Result, anyhow};
use std::path::Path;
use std::sync::Arc;

pub const COLBERT_DIM: usize = 48;
const QUERY_MAXLEN: usize = 32;

pub struct QueryEncoding {
    pub dense: Vec<f32>,
    /// Rows normalized in f64 and stored as f32, the values the rerank worker
    /// reads after `new Float32Array(row)`.
    pub colbert: Vec<Vec<f32>>,
    pub colbert_dim: usize,
}

/// The query encoder on an [`Embedder`]'s tokenizers and model sessions, so a
/// process that both searches and indexes holds each model once.
pub struct Encoder {
    embedder: Arc<Embedder>,
}

impl Encoder {
    pub fn new(models: &Path, ort_lib: &Path) -> Result<Self> {
        Ok(Self::on(Arc::new(Embedder::new(models, ort_lib)?)))
    }

    pub fn on(embedder: Arc<Embedder>) -> Self {
        Self { embedder }
    }

    pub fn embedder(&self) -> &Arc<Embedder> {
        &self.embedder
    }

    /// `encodeDense` and `meanPool` for 1 text: the same step as a document's.
    fn dense(&self, text: &str) -> Result<Vec<f32>> {
        self.embedder.dense(text)
    }

    /// `ColBERTTokenizer.encodeQuery`: at most 29 text ids, `[CLS] [Q] ... [SEP]`,
    /// padded with `[MASK]` to 32, every position attended.
    pub fn colbert_query_ids(&self, text: &str) -> Result<Vec<i64>> {
        let tok = self.embedder.colbert_tokenizer()?;
        // ColBERTTokenizer.init: the same names, the same fallbacks.
        let get = |t: &str, fallback: i64| tok.token_to_id(t).map(i64::from).unwrap_or(fallback);
        let (mask, query_marker) = (get("[MASK]", 50284), get("[Q] ", 50368));
        let enc = tok.encode(text, false).map_err(|e| anyhow!("{e}"))?;
        let (cls, sep) = self.embedder.colbert_cls_sep()?;
        let mut ids = vec![cls, query_marker];
        ids.extend(enc.get_ids().iter().take(QUERY_MAXLEN - 3).map(|&i| i as i64));
        ids.push(sep);
        while ids.len() < QUERY_MAXLEN {
            ids.push(mask);
        }
        ids.truncate(QUERY_MAXLEN);
        Ok(ids)
    }

    /// The ColBERT half of `encodeQuery`: each token row divided by its L2
    /// norm (f64) when the norm is above 1e-9.
    fn colbert(&self, text: &str) -> Result<(Vec<Vec<f32>>, usize)> {
        let ids = self.colbert_query_ids(text)?;
        let (seq, dim, data) = self.embedder.run_colbert(&ids)?;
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
        self.encode_query_with(text, dense)
    }

    /// `encodeQuery` around a dense vector made elsewhere (MLX).
    pub fn encode_query_with(&self, text: &str, dense: Vec<f32>) -> Result<QueryEncoding> {
        let (colbert, colbert_dim) = self.colbert(text)?;
        Ok(QueryEncoding { dense, colbert, colbert_dim })
    }

    /// `encodeQuery` with the worker's dense backend: the sidecar's vector
    /// when it answers, else the ONNX model's.
    /// The gemma2 tier and a custom MLX model never fall back
    /// (`isOnnxFallbackCompatible`), and the gemma2 tier's
    /// sidecar gets the query with `gemma2Query`'s prefix while ColBERT
    /// reads the text as typed.
    pub fn encode_query_mlx(&self, text: &str, client: &crate::embed::mlx::Client, backend: &crate::embed::mlx::Backend) -> Result<QueryEncoding> {
        let dense_text = if backend.contract.is_some() { crate::generation::gemma2_query(text) } else { text.to_string() };
        let dense = match client.embed(&[dense_text.as_str()], backend)?.and_then(|v| v.into_iter().next()) {
            Some(v) => v,
            None if !backend.onnx_fallback() => {
                return Err(anyhow!("MLX embedding model {} is unavailable; ONNX fallback is disabled for this custom embedding generation", backend.model));
            }
            None => self.dense(text)?,
        };
        self.encode_query_with(text, dense)
    }
}
