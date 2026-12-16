//! Document embedding (R6-2b): the embedding columns of a row, as gmax's
//! worker fills them on the ONNX CPU path (`WorkerOrchestrator.computeHybrid`,
//! `GraniteModel` in `embeddings/granite.ts`, `ColbertModel` in
//! `embeddings/colbert.ts`, `ColBERTTokenizer.encodeDoc`). Both models run 1
//! chunk per call, as Node's do. The Hugging Face `tokenizers` crate already
//! splits whitespace the way `hf-whitespace.ts` makes transformers.js split it.
//! Ported from `prototypes/rust-identity` (`tokens.rs`, `vectors.rs`), whose
//! bytes equal Node's (P4-2), with R6-0c's `[SEP]` on full dense rows.
//!
//! The MLX dense path (`computeHybrid`'s `mlxEmbed`) is [`embed_rows_mlx`]
//! on the sidecar client in [`mlx`]; the gemma2 tier's (its title prefix,
//! and no reuse) is `index::worker::embed_rows_gemma2`. Not ported:
//! `remoteEmbedding` (chunk without embedding).

pub mod mlx;

use anyhow::{Context, Result, anyhow};
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use tokenizers::Tokenizer;

pub const COLBERT_MODEL: &str = "ryandono/mxbai-edge-colbert-v0-17m-onnx-int8";
pub const DENSE_MODEL: &str = "onnx-community/granite-embedding-small-english-r2-ONNX";
pub const DENSE_FILE: &str = "onnx/model_quantized.onnx";
const COLBERT_FILE: &str = "onnx/model_int8.onnx";
pub const VECTOR_DIM: usize = 384;
/// `DENSE_MAX_TOKENS` in `granite.ts`.
const DENSE_MAX_TOKENS: usize = 256;
/// `DOC_MAXLEN` in `colbert-tokenizer.ts`.
const DOC_MAXLEN: usize = 512;

/// The embedding columns `processFile` puts on a row.
#[derive(Debug, Clone)]
pub struct DocEmbedding {
    /// `vector`: mean-pooled, L2-normalized, 384 dimensions.
    pub vector: Vec<f32>,
    /// `colbert`: every token row L2-normalized, scaled by 127 / max and
    /// rounded to int8 (the packed bytes).
    pub colbert: Vec<i8>,
    /// `colbert_scale`: the max absolute normalized value.
    pub colbert_scale: f64,
    /// `pooled_colbert_48d`: the mean of the normalized token rows, normalized.
    pub pooled_colbert_48d: Vec<f32>,
    /// `doc_token_ids`: `[CLS] [D] ... [SEP]`.
    pub doc_token_ids: Vec<i64>,
}

pub struct Embedder {
    /// ONNX Runtime and the tokenizers, loaded at construction or, for a
    /// [`Embedder::deferred`] one, on first use: a paused daemon, like
    /// Node's, needs neither the library nor the models folder.
    loaded: OnceLock<Loaded>,
    loading: Mutex<()>,
    ort_lib: PathBuf,
    models: PathBuf,
    threads: usize,
    /// The model tier's dense ONNX model and vector width (`GraniteModel`'s
    /// `modelId` and `vectorDim`): the small tier's unless [`Embedder::for_tier`].
    dense_model: String,
    vector_dim: usize,
    /// Each model's session, opened at construction or, for a
    /// [`Embedder::deferred`] one, on its first use.
    dense: Mutex<Option<Session>>,
    colbert: Mutex<Option<Session>>,
}

struct Loaded {
    env: ort::environment::Environment,
    dense_tok: Tokenizer,
    colbert_tok: Tokenizer,
    dense_sep: i64,
    cls: i64,
    sep: i64,
    doc_marker: i64,
}

impl Loaded {
    fn new(env: ort::environment::Environment, models: &Path, dense_model: &str) -> Result<Self> {
        let colbert_tok = load_tokenizer(models, COLBERT_MODEL)?;
        let dense_tok = load_tokenizer(models, dense_model)?;
        // ColBERTTokenizer.init: the same names, the same fallbacks.
        let get = |t: &str, fallback: i64| colbert_tok.token_to_id(t).map(i64::from).unwrap_or(fallback);
        let (cls, sep, doc_marker) = (get("[CLS]", 50281), get("[SEP]", 50282), get("[D] ", 50369));
        let dense_sep = dense_tok.token_to_id("[SEP]").map(i64::from).context("dense tokenizer has no [SEP]")?;
        Ok(Self { env, dense_tok, colbert_tok, dense_sep, cls, sep, doc_marker })
    }
}

fn load_tokenizer(models: &Path, id: &str) -> Result<Tokenizer> {
    Tokenizer::from_file(models.join(id).join("tokenizer.json")).map_err(|e| anyhow!("{e}"))
}

/// `MAX_ONNX_THREADS` in `onnx-options.ts`.
const MAX_ONNX_THREADS: usize = 4;

/// `onnxThreadsFor(effectiveCpus, backgroundFiles)`: threads per session so
/// that every background file admitted at once asks for at most 1.5x the
/// effective CPUs, from 1 to 4. The worker pool puts it in each worker's
/// `GMAX_ONNX_THREADS`.
pub fn onnx_threads_for(effective_cpus: f64, background_files: f64) -> usize {
    let cpus = effective_cpus.floor().max(1.0);
    let files = background_files.floor().max(1.0);
    (MAX_ONNX_THREADS as f64).min(cpus).min((3.0 * cpus / (2.0 * files)).floor()).max(1.0) as usize
}

/// `onnxThreads(env)`: `GMAX_ONNX_THREADS` as `Number.parseInt` reads it, at
/// most 4, and 1 when it is unset or not a positive number.
pub fn onnx_threads(value: Option<&str>) -> usize {
    let Some(t) = value.map(str::trim_start) else { return 1 };
    let (neg, rest) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    match digits.parse::<f64>() {
        Ok(n) if !neg && n > 0.0 => n.min(MAX_ONNX_THREADS as f64) as usize,
        _ => 1,
    }
}

/// `cpuSessionOptions()`: CPU provider without its arena, `threads` intra-op
/// threads, 1 inter-op thread, every graph optimization, no memory pattern,
/// no intra-op spinning.
fn session(env: &ort::environment::Environment, model: &Path, threads: usize) -> Result<Session> {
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

/// A session's lock. A panic while it was held (in this crate's code around
/// the run; ONNX Runtime's state is not left half-written by a Rust panic)
/// poisons it; the poison is cleared so the next file or query can use it.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| {
        m.clear_poison();
        poisoned.into_inner()
    })
}

fn i64_tensor(v: &[i64]) -> Result<Tensor<i64>> {
    Tensor::from_array(([1usize, v.len()], v.to_vec().into_boxed_slice())).map_err(|e| anyhow!("{e}"))
}

/// `Math.round`: halves round up.
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

impl Embedder {
    /// The sessions with `GMAX_ONNX_THREADS` intra-op threads, as a worker
    /// started outside the pool reads it (`onnxThreads`).
    pub fn new(models: &Path, ort_lib: &Path) -> Result<Self> {
        Self::with_threads(models, ort_lib, onnx_threads(std::env::var("GMAX_ONNX_THREADS").ok().as_deref()))
    }

    /// The sessions with `threads` intra-op threads (1 to 4).
    pub fn with_threads(models: &Path, ort_lib: &Path, threads: usize) -> Result<Self> {
        let embedder = Self::unloaded(models, ort_lib, threads);
        embedder.loaded()?;
        embedder.open_both()?;
        Ok(embedder)
    }

    /// [`Self::with_threads`] on a model tier's dense model, whose rows are
    /// `vector_dim` wide (`new GraniteModel(vectorDim, onnxModel)`).
    pub fn for_tier(models: &Path, ort_lib: &Path, threads: usize, dense_model: &str, vector_dim: usize) -> Result<Self> {
        let mut embedder = Self::unloaded(models, ort_lib, threads);
        embedder.dense_model = dense_model.to_string();
        embedder.vector_dim = vector_dim;
        embedder.loaded()?;
        embedder.open_both()?;
        Ok(embedder)
    }

    /// As [`Self::with_threads`], but ONNX Runtime, the tokenizers and each
    /// session load on the first text it embeds: a paused daemon, like
    /// Node's, opens no model and needs neither.
    pub fn deferred(models: &Path, ort_lib: &Path, threads: usize) -> Self {
        Self::unloaded(models, ort_lib, threads)
    }

    fn unloaded(models: &Path, ort_lib: &Path, threads: usize) -> Self {
        Self {
            loaded: OnceLock::new(),
            loading: Mutex::new(()),
            ort_lib: ort_lib.to_path_buf(),
            models: models.to_path_buf(),
            threads: threads.clamp(1, MAX_ONNX_THREADS),
            dense_model: DENSE_MODEL.to_string(),
            vector_dim: VECTOR_DIM,
            dense: Mutex::new(None),
            colbert: Mutex::new(None),
        }
    }

    /// ONNX Runtime's environment and the tokenizers, loaded once.
    fn loaded(&self) -> Result<&Loaded> {
        if let Some(l) = self.loaded.get() {
            return Ok(l);
        }
        let _one = lock(&self.loading);
        if let Some(l) = self.loaded.get() {
            return Ok(l);
        }
        let l = Loaded::new(Self::environment(&self.ort_lib)?, &self.models, &self.dense_model)?;
        Ok(self.loaded.get_or_init(|| l))
    }

    fn environment(ort_lib: &Path) -> Result<ort::environment::Environment> {
        crate::assets::check_ort(ort_lib)?;
        ort::init_from(ort_lib).map_err(|e| anyhow!("{e}"))?.build().map_err(|e| anyhow!("{e}"))
    }

    /// Another set of sessions, as each pool worker loads its own models, in
    /// this process's environment: ONNX Runtime allows 1 per process.
    pub fn sibling(&self, models: &Path, threads: usize) -> Result<Self> {
        self.sibling_for(models, threads, &self.dense_model, self.vector_dim)
    }

    /// [`Self::sibling`] on another model tier's dense model, as a pool
    /// built for another store's generation loads it.
    pub fn sibling_for(&self, models: &Path, threads: usize, dense_model: &str, vector_dim: usize) -> Result<Self> {
        let mut embedder = Self::unloaded(models, &self.ort_lib, threads);
        embedder.dense_model = dense_model.to_string();
        embedder.vector_dim = vector_dim;
        let _ = embedder.loaded.set(Loaded::new(self.loaded()?.env.clone(), models, dense_model)?);
        embedder.open_both()?;
        Ok(embedder)
    }

    fn open_both(&self) -> Result<()> {
        self.open(&mut lock(&self.dense), &self.dense_model, DENSE_FILE)?;
        self.open(&mut lock(&self.colbert), COLBERT_MODEL, COLBERT_FILE)?;
        Ok(())
    }


    /// The session in `slot`, opened from `<models>/<model>/<file>` if it is
    /// not yet.
    fn open<'a>(&self, slot: &'a mut Option<Session>, model: &str, file: &str) -> Result<&'a mut Session> {
        if slot.is_none() {
            *slot = Some(session(&self.loaded()?.env, &self.models.join(model).join(file), self.threads)?);
        }
        slot.as_mut().context("no ONNX session")
    }

    /// `encodeDense` for 1 text: `[CLS] ... [SEP]` cut to 256 ids, and a row
    /// that fills the limit ends in `[SEP]`.
    pub fn dense_ids(&self, text: &str) -> Result<(Vec<i64>, Vec<i64>)> {
        let l = self.loaded()?;
        let enc = l.dense_tok.encode(text, true).map_err(|e| anyhow!("{e}"))?;
        let mut ids: Vec<i64> = enc.get_ids().iter().take(DENSE_MAX_TOKENS).map(|&i| i as i64).collect();
        let mask: Vec<i64> = enc.get_attention_mask().iter().take(DENSE_MAX_TOKENS).map(|&i| i as i64).collect();
        if ids.len() == DENSE_MAX_TOKENS && mask[DENSE_MAX_TOKENS - 1] > 0 {
            ids[DENSE_MAX_TOKENS - 1] = l.dense_sep;
        }
        Ok((ids, mask))
    }

    /// `ColBERTTokenizer.encodeDoc`: the text's ids without special tokens cut
    /// to 509, wrapped as `[CLS] [D] ... [SEP]`, every position attended.
    pub fn colbert_doc_ids(&self, text: &str) -> Result<Vec<i64>> {
        let l = self.loaded()?;
        let enc = l.colbert_tok.encode(text, false).map_err(|e| anyhow!("{e}"))?;
        let mut ids = vec![l.cls, l.doc_marker];
        ids.extend(enc.get_ids().iter().take(DOC_MAXLEN - 3).map(|&i| i as i64));
        ids.push(l.sep);
        Ok(ids)
    }

    /// `GraniteModel.inferBatch` for 1 text, then `meanPool` at 384 dimensions.
    pub fn dense(&self, text: &str) -> Result<Vec<f32>> {
        let (ids, mask) = self.dense_ids(text)?;
        let mut slot = lock(&self.dense);
        let session = self.open(&mut slot, &self.dense_model, DENSE_FILE)?;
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
        let dim = hidden_dim.min(self.vector_dim);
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
        sum.resize(self.vector_dim, 0.0);
        Ok(sum)
    }

    /// The ColBERT tokenizer and its `[CLS]` and `[SEP]` ids, for the query
    /// encoder built on this embedder.
    pub(crate) fn colbert_tokenizer(&self) -> Result<&Tokenizer> {
        Ok(&self.loaded()?.colbert_tok)
    }

    pub(crate) fn colbert_cls_sep(&self) -> Result<(i64, i64)> {
        let l = self.loaded()?;
        Ok((l.cls, l.sep))
    }

    /// The ColBERT model on 1 row of ids, every position attended: the
    /// output's sequence length, width and values.
    pub(crate) fn run_colbert(&self, ids: &[i64]) -> Result<(usize, usize, Vec<f32>)> {
        let mask = vec![1i64; ids.len()];
        let mut slot = lock(&self.colbert);
        let session = self.open(&mut slot, COLBERT_MODEL, COLBERT_FILE)?;
        let first_output = session.outputs()[0].name().to_string();
        let out = session.run(vec![
            ("input_ids".to_string(), i64_tensor(ids)?),
            ("attention_mask".to_string(), i64_tensor(&mask)?),
        ])?;
        let (shape, data) = out.get(&first_output).context("no ColBERT output")?.try_extract_tensor::<f32>()?;
        Ok((shape[1] as usize, shape[2] as usize, data.to_vec()))
    }

    /// `ColbertModel.inferBatch` for 1 text: each token row divided by its L2
    /// norm (f64, stored as f32), int8 at 127 / max, the max as scale, and the
    /// mean of the normalized rows (an f32 sum), L2 normalized.
    pub fn colbert(&self, text: &str) -> Result<(Vec<i8>, f64, Vec<f32>, Vec<i64>)> {
        let ids = self.colbert_doc_ids(text)?;
        let (_, dim, data) = self.run_colbert(&ids)?;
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
        let int8 = normalized.iter().map(|&v| js_round((v as f64 / max_val) * 127.0).clamp(-127.0, 127.0) as i8).collect();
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
        Ok((int8, max_val, pooled, ids))
    }

    /// Both models for 1 chunk's text (the row's `content`).
    pub fn embed(&self, text: &str) -> Result<DocEmbedding> {
        let vector = self.dense(text)?;
        self.embed_with(text, vector)
    }

    /// The ColBERT half for `text`, beside a dense `vector` made elsewhere
    /// (`colbert.runBatch(texts, denseVectors)`).
    pub fn embed_with(&self, text: &str, vector: Vec<f32>) -> Result<DocEmbedding> {
        let (colbert, colbert_scale, pooled_colbert_48d, doc_token_ids) = self.colbert(text)?;
        Ok(DocEmbedding { vector, colbert, colbert_scale, pooled_colbert_48d, doc_token_ids })
    }
}

/// `embeddingReuseKey`: SHA-256 of the exact text passed to the embedder.
pub fn reuse_key(content: &str) -> String {
    crate::chunk::sha256_hex(content.as_bytes())
}

/// The embedding half of `processFile` for a file's prepared rows.
pub struct EmbeddedRows {
    /// Per row; `None` for a reused row, whose record Node leaves with an
    /// empty vector, empty ColBERT bytes and scale 1 for the caller to fill
    /// from the stored row before insert.
    pub embeddings: Vec<Option<DocEmbedding>>,
    /// `reused`: each reused row's index and key.
    pub reused: Vec<(usize, String)>,
}

/// `processFile` from the prepared rows on: a row whose `embeddingReuseKey`
/// the caller already holds is not embedded; every other row is, in order.
pub fn embed_rows(
    embedder: &Embedder,
    rows: &[crate::chunk::chunker::PreparedRow],
    reusable_keys: Option<&std::collections::HashSet<String>>,
) -> Result<EmbeddedRows> {
    embed_rows_until(embedder, rows, reusable_keys, &|| false)
}

/// [`embed_rows`] that asks `stop` before each row it embeds, as the worker's
/// abort signal is checked between chunks; a stop is an error, Node's
/// `AbortError` (the queue passes `|| control.aborted().is_some()`).
pub fn embed_rows_until(
    embedder: &Embedder,
    rows: &[crate::chunk::chunker::PreparedRow],
    reusable_keys: Option<&std::collections::HashSet<String>>,
    stop: &dyn Fn() -> bool,
) -> Result<EmbeddedRows> {
    let mut embeddings = Vec::with_capacity(rows.len());
    let mut reused = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        if let Some(keys) = reusable_keys.filter(|k| !k.is_empty()) {
            let key = reuse_key(&row.content);
            if keys.contains(&key) {
                reused.push((idx, key));
                embeddings.push(None);
                continue;
            }
        }
        if stop() {
            anyhow::bail!("The operation was aborted");
        }
        embeddings.push(Some(embedder.embed(&row.content)?));
    }
    Ok(EmbeddedRows { embeddings, reused })
}

/// `computeHybrid`'s request size for MLX: `GMAX_WORKER_BATCH_SIZE` held to
/// 4..16, else 16.
pub fn mlx_batch_size() -> usize {
    let n = crate::cli::read::common::parse_int(&std::env::var("GMAX_WORKER_BATCH_SIZE").unwrap_or_default());
    if n.is_finite() && n > 0.0 { n.clamp(4.0, 16.0) as usize } else { 16 }
}

/// [`embed_rows_until`] as the worker runs it with an embed mode other than
/// `cpu` (`computeHybrid`): the rows to embed go to the sidecar in batches;
/// a batch it does not answer falls back to the ONNX dense model, logged
/// once per worker through `warned`, and the rest of the file stays there.
/// MLX failing after it answered earlier in the file fails the file, and
/// so does any batch it does not answer for a backend with no ONNX
/// fallback (gemma2 or a custom MLX model, [`mlx::Backend::onnx_fallback`]).
pub fn embed_rows_mlx(
    embedder: &Embedder,
    rows: &[crate::chunk::chunker::PreparedRow],
    reusable_keys: Option<&std::collections::HashSet<String>>,
    stop: &dyn Fn() -> bool,
    client: &mlx::Client,
    backend: &mlx::Backend,
    warned: &std::sync::atomic::AtomicBool,
) -> Result<EmbeddedRows> {
    use std::sync::atomic::Ordering;
    let mut embeddings: Vec<Option<DocEmbedding>> = rows.iter().map(|_| None).collect();
    let mut reused = Vec::new();
    let mut to_embed = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        if let Some(keys) = reusable_keys.filter(|k| !k.is_empty()) {
            let key = reuse_key(&row.content);
            if keys.contains(&key) {
                reused.push((idx, key));
                continue;
            }
        }
        to_embed.push(idx);
    }
    let mut onnx = None;
    for batch in to_embed.chunks(mlx_batch_size()) {
        if stop() {
            anyhow::bail!("The operation was aborted");
        }
        let texts: Vec<&str> = batch.iter().map(|&i| rows[i].content.as_str()).collect();
        let dense = if onnx == Some(true) { None } else { client.embed(&texts, backend)? };
        if dense.is_none() && !backend.onnx_fallback() {
            anyhow::bail!("MLX embedding model {} is unavailable; ONNX fallback is disabled for this custom embedding generation", backend.model);
        }
        if dense.is_none() && onnx == Some(false) {
            anyhow::bail!("MLX embedding model {} became unavailable during this embedding operation", backend.model);
        }
        if dense.is_none() && !warned.swap(true, Ordering::SeqCst) {
            crate::cli::out::stderr("[embed] MLX unavailable, falling back to CPU (ONNX)\n");
        }
        onnx = Some(dense.is_none());
        let mut dense = dense.map(Vec::into_iter);
        for &i in batch {
            if stop() {
                anyhow::bail!("The operation was aborted");
            }
            let text = &rows[i].content;
            let vector = match dense.as_mut().and_then(Iterator::next) {
                Some(v) => v,
                None => embedder.dense(text)?,
            };
            embeddings[i] = Some(embedder.embed_with(text, vector)?);
        }
    }
    Ok(EmbeddedRows { embeddings, reused })
}

/// The embedding columns as JSON; `colbert` as the signed byte values.
pub fn embedding_json(e: &DocEmbedding) -> Value {
    json!({
        "vector": e.vector,
        "colbert": e.colbert,
        "colbert_scale": e.colbert_scale,
        "pooled_colbert_48d": e.pooled_colbert_48d,
        "doc_token_ids": e.doc_token_ids,
    })
}

/// `gmaxd embed --models <dir> --ort-lib <lib> (--texts <json array> | --file <path>...) [--queries <json array>]`:
/// with `--texts`, 1 JSON line of embedding columns per text; with `--file`,
/// `processFile` whole: 1 JSON line per file with every row and its columns;
/// then with `--queries`, 1 line per query from the query encoder built on
/// the same models.
pub fn run(args: &[(String, String)]) -> Result<()> {
    use std::io::Write;
    const USAGE: &str = "usage: gmaxd embed --models <dir> --ort-lib <lib> (--texts <json array of strings> | --file <path>...) [--queries <json array of strings>]";
    let get = |k: &str| {
        args.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()).ok_or_else(|| anyhow!("--{k} is required\n{USAGE}"))
    };
    let files: Vec<&String> = args.iter().filter(|(k, _)| k == "file").map(|(_, v)| v).collect();
    let texts = args.iter().find(|(k, _)| k == "texts").map(|(_, v)| v.clone());
    if texts.is_none() == files.is_empty() {
        anyhow::bail!("{USAGE}");
    }
    let embedder = std::sync::Arc::new(Embedder::new(Path::new(&get("models")?), Path::new(&get("ort-lib")?))?);
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    if let Some(texts) = texts {
        let texts: Vec<String> = serde_json::from_str(&std::fs::read_to_string(texts)?)?;
        for text in &texts {
            writeln!(out, "{}", embedding_json(&embedder.embed(text)?))?;
        }
    }
    for path in files {
        let bytes = std::fs::read(path).map_err(|e| anyhow!("read {path}: {e}"))?;
        let f = crate::chunk::prepare_file(path, &bytes);
        if let Some(why) = f.skipped {
            writeln!(out, "{}", json!({"path": path, "hash": f.hash, "skipped": why}))?;
            continue;
        }
        let embedded = embed_rows(&embedder, &f.rows, None)?;
        let rows: Vec<Value> = f
            .rows
            .iter()
            .zip(&embedded.embeddings)
            .map(|(r, e)| {
                let mut row = crate::chunk::row_json(path, &f.hash, r);
                if let (Some(obj), Some(Value::Object(cols))) = (row.as_object_mut(), e.as_ref().map(embedding_json)) {
                    obj.extend(cols);
                }
                row
            })
            .collect();
        writeln!(out, "{}", json!({"path": path, "hash": f.hash, "rows": rows}))?;
    }
    if let Some(queries) = args.iter().find(|(k, _)| k == "queries").map(|(_, v)| v) {
        let encoder = crate::encode::Encoder::on(embedder.clone());
        let queries: Vec<String> = serde_json::from_str(&std::fs::read_to_string(queries)?)?;
        for query in &queries {
            let q = encoder.encode_query(query)?;
            writeln!(out, "{}", json!({"query": query, "dense": q.dense, "colbert": q.colbert}))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{js_round, lock, onnx_threads, onnx_threads_for};
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_poisoned_session_lock_is_usable_again() {
        let m = Arc::new(Mutex::new(1));
        let held = m.clone();
        let _ = std::thread::spawn(move || {
            let _guard = held.lock().unwrap();
            panic!("injected panic while the lock is held");
        })
        .join();
        assert!(m.is_poisoned());
        *lock(&m) += 1;
        assert!(!m.is_poisoned());
        assert_eq!(*m.lock().unwrap(), 2);
    }

    #[test]
    fn js_round_halves_up() {
        assert_eq!(js_round(-0.5), 0.0);
        assert_eq!(js_round(0.5), 1.0);
        assert_eq!(js_round(-1.5), -1.0);
        assert_eq!(js_round(126.5), 127.0);
    }

    /// `tests/onnx-options.test.ts`'s `onnxThreadsFor` cases.
    #[test]
    fn onnx_threads_for_keeps_files_times_threads_within_one_and_a_half_cpus() {
        assert_eq!(onnx_threads_for(4.0, 3.0), 2);
        assert_eq!(onnx_threads_for(2.0, 1.0), 2);
        assert_eq!(onnx_threads_for(3.0, 2.0), 2);
        assert_eq!(onnx_threads_for(8.0, 7.0), 1);
        assert_eq!(onnx_threads_for(1.0, 1.0), 1);
        assert_eq!(onnx_threads_for(1.0, 4.0), 1);
        assert_eq!(onnx_threads_for(24.0, 3.0), 4);
        assert_eq!(onnx_threads_for(0.5, 0.0), 1);
        assert_eq!(onnx_threads_for(4.0, 1.0), 4);
    }

    /// `onnxThreads`: 1 when unset or not positive, `parseInt`'s reading, at most 4.
    #[test]
    fn onnx_threads_reads_the_env_as_parse_int() {
        assert_eq!(onnx_threads(None), 1);
        assert_eq!(onnx_threads(Some("junk")), 1);
        assert_eq!(onnx_threads(Some("")), 1);
        assert_eq!(onnx_threads(Some("0")), 1);
        assert_eq!(onnx_threads(Some("-3")), 1);
        assert_eq!(onnx_threads(Some("2")), 2);
        assert_eq!(onnx_threads(Some(" 3x")), 3);
        assert_eq!(onnx_threads(Some("2.5")), 2);
        assert_eq!(onnx_threads(Some("16")), 4);
    }
}
