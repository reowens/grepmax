# Rust identity prototype (P4-1: chunks and token ids)

Checks whether a Rust rewrite of gmax could take over an existing store
without re-embedding it. That holds only if Rust produces the same chunks,
token ids and vectors as gmax. This crate covers chunks and token ids. It
loads no embedding model, from Rust or Node.

## What it checks

For each listed file:

1. Reads the file's stored rows from a copy of a gmax store (`chunks` table,
   Lance 15 via the `lance` crate `=15.0.0`), read-only.
2. Hashes the file on disk the way gmax does (SHA-256 of the raw bytes,
   `computeContentHash`). A file matches when its hash is on at least one of
   its rows: a row gmax keeps unchanged across an edit keeps the hash of the
   revision that wrote it (`kept-rows.ts`). Other files are reported as
   skipped.
3. Chunks the file in Rust: a port of `src/lib/index/chunker.ts`
   (CHUNKER_VERSION 6), `buildAnchorChunk`, `formatChunkText`, `chunkSource`
   and `prepareChunks`, with the defaults `insertBatch` stores. Text stays in
   UTF-16 code units and trees are parsed from UTF-16, as web-tree-sitter does,
   so lengths, slices and line hashes follow JavaScript. Native grammars are the
   crates published from the same releases as the WASM files gmax downloads
   (`src/lib/core/languages.ts`); `--grammars` prints their fingerprints and a
   normal run compares them with the WASM files through gmax's own
   web-tree-sitter (`node/grammar-info.cjs`).
4. Compares every chunk with its stored row by `chunk_index`: count,
   `start_line`, `end_line`, `chunk_index`, `is_anchor`, `chunk_type`,
   `content`, `complexity`, `is_exported`, the 4 symbol lists, `role` and
   `parent_symbol`.
5. Tokenizes each chunk's embedding input (the stored `content` text) with the
   `tokenizers` crate from the tokenizer files in `~/.gmax/models`, and compares
   with gmax's own tokenization (`node/tokenize.cjs`, which calls the installed
   gmax's `ColBERTTokenizer.encodeDoc` and the same `AutoTokenizer` call the
   dense ONNX path makes, without creating a model session): ColBERT ids and
   mask, dense ids and mask, special-token ids, and the ColBERT ids against the
   stored `doc_token_ids`.

Two transformers.js behaviors the Rust side reproduces on purpose:

- Dense inputs (`max_length` 256, special tokens on) are cut after `[CLS]`
  and `[SEP]` are added, so a long chunk's ids end without `[SEP]`. The
  `tokenizers` crate's own truncation keeps `[SEP]`; the report counts the
  chunks where that would differ.
- ColBERT document ids are the text's ids (no special tokens) cut to 509,
  wrapped as `[CLS] [D] ... [SEP]`.

## Run

```sh
cargo build --release --manifest-path prototypes/rust-identity/Cargo.toml
prototypes/rust-identity/target/release/gmax-rust-identity \
  --store <copy>/chunks.lance \
  --files <list of absolute paths, one per line> \
  --out <report.txt> --work <scratch dir> \
  [--node <node binary>] [--gmax-root <installed gmax>] [--models <dir>]
```

`--gmax-root` defaults to `~/.local/lib/node_modules/grepmax`, `--models` to
`~/.gmax/models`. `--force` compares files whose hash differs (a negative
control). `--find <copy>/chunks.lance '<SQL LIKE>'` lists stored paths as
`single` (every row at the disk hash), `kept` or `differs`. `--chunks <file>...`
prints each file's chunk spans and types (`start-end:type`, anchor left out)
without a store.

## P4-2: vectors (`--vectors`)

`--vectors` loads both embedding models; run it only with the owner's yes. It
embeds every compared chunk with ONNX Runtime the way gmax's worker does
(`granite.ts`, `colbert.ts`) and compares with the stored columns: the dense
`vector` byte for byte, and ColBERT `colbert` (int8), `colbert_scale` and
`pooled_colbert_48d`. A mismatch is reported per chunk with the max absolute
difference and cosine similarity. It then runs 1 flat L2 search with one
chunk's Rust vector and compares the top 10 ids with LanceDB Node's search on
the stored vector (`node/search.cjs`, read-only).

- ONNX Runtime comes from `ort =2.0.0-rc.15` with `load-dynamic` and `api-30`:
  nothing is downloaded or linked at build time. At run time it loads
  `--ort-lib`, by default onnxruntime-node 1.30.0's `libonnxruntime.so.1` under
  `--gmax-root`, the library gmax's worker uses.
- Session options copy `cpuSessionOptions()`: CPU provider without its arena,
  intra-op threads from `GMAX_ONNX_THREADS` (1 to 4, default 1), 1 inter-op
  thread, every graph optimization, memory pattern off, intra-op spinning off.
- `--lancedb-root` is a directory whose `node_modules` has `@lancedb/lancedb`
  (default: this repo).

Never point `--store` at a live store.
