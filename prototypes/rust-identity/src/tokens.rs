//! Rust tokenization of embedding inputs from the tokenizer files gmax's worker
//! loads, reproducing what the worker's transformers.js calls produce.

use anyhow::{Result, anyhow};
use std::path::Path;
use tokenizers::{Tokenizer, TruncationParams};

pub const COLBERT_MODEL: &str = "ryandono/mxbai-edge-colbert-v0-17m-onnx-int8";
pub const DENSE_MODEL: &str = "onnx-community/granite-embedding-small-english-r2-ONNX";
const DOC_MAXLEN: usize = 512;
const DENSE_MAXLEN: usize = 256;

pub struct Encoded {
    pub ids: Vec<i64>,
    pub mask: Vec<i64>,
}

pub struct Tokenizers {
    colbert: Tokenizer,
    dense: Tokenizer,
    dense_hf_truncating: Tokenizer,
    pub special: [(&'static str, i64); 6],
}

fn load(models: &Path, id: &str) -> Result<Tokenizer> {
    Tokenizer::from_file(models.join(id).join("tokenizer.json")).map_err(|e| anyhow!("{e}"))
}

impl Tokenizers {
    pub fn new(models: &Path) -> Result<Self> {
        let colbert = load(models, COLBERT_MODEL)?;
        let get = |t: &str, fallback: i64| colbert.token_to_id(t).map(i64::from).unwrap_or(fallback);
        // ColBERTTokenizer.init: the same names, the same fallbacks.
        let special = [
            ("cls", get("[CLS]", 50281)),
            ("sep", get("[SEP]", 50282)),
            ("pad", get("[PAD]", 50283)),
            ("mask", get("[MASK]", 50284)),
            ("queryMarker", get("[Q] ", 50368)),
            ("docMarker", get("[D] ", 50369)),
        ];
        let dense = load(models, DENSE_MODEL)?;
        let mut dense_hf_truncating = load(models, DENSE_MODEL)?;
        dense_hf_truncating
            .with_truncation(Some(TruncationParams { max_length: DENSE_MAXLEN, ..Default::default() }))
            .map_err(|e| anyhow!("{e}"))?;
        Ok(Self { colbert, dense, dense_hf_truncating, special })
    }

    fn sp(&self, name: &str) -> i64 {
        self.special.iter().find(|(n, _)| *n == name).unwrap().1
    }

    /// `ColBERTTokenizer.encodeDoc`: no special tokens, truncation to 509 ids,
    /// then `[CLS] [D] ... [SEP]`, every position attended.
    pub fn colbert_doc(&self, text: &str) -> Result<Encoded> {
        let enc = self.colbert.encode(text, false).map_err(|e| anyhow!("{e}"))?;
        let mut ids = vec![self.sp("cls"), self.sp("docMarker")];
        ids.extend(enc.get_ids().iter().take(DOC_MAXLEN - 3).map(|&i| i as i64));
        ids.push(self.sp("sep"));
        let mask = vec![1; ids.len()];
        Ok(Encoded { ids, mask })
    }

    /// GraniteModel's call, `tokenizer([text], {padding, truncation, max_length: 256})`.
    /// transformers.js adds `[CLS] ... [SEP]` and then keeps the first 256 ids,
    /// so a truncated input ends without `[SEP]`.
    pub fn dense(&self, text: &str) -> Result<Encoded> {
        let enc = self.dense.encode(text, true).map_err(|e| anyhow!("{e}"))?;
        let ids: Vec<i64> = enc.get_ids().iter().take(DENSE_MAXLEN).map(|&i| i as i64).collect();
        let mask: Vec<i64> =
            enc.get_attention_mask().iter().take(DENSE_MAXLEN).map(|&i| i as i64).collect();
        Ok(Encoded { ids, mask })
    }

    /// The `tokenizers` crate's own truncation (it keeps `[SEP]`), for contrast.
    pub fn dense_hf(&self, text: &str) -> Result<Encoded> {
        let enc = self.dense_hf_truncating.encode(text, true).map_err(|e| anyhow!("{e}"))?;
        Ok(Encoded {
            ids: enc.get_ids().iter().map(|&i| i as i64).collect(),
            mask: enc.get_attention_mask().iter().map(|&i| i as i64).collect(),
        })
    }
}
