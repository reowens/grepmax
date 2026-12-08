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
   so lengths, slices and line hashes follow JavaScript. All 17 grammars gmax
   downloads are linked, each from the crate published from the same release
   as its WASM file (`src/lib/core/languages.ts` names the release in each
   URL). `--grammars` prints their fingerprints (ABI, node kind and field
   counts, parse state count, a digest of every kind and field name) and a
   normal run compares them with the WASM files through gmax's own
   web-tree-sitter (`node/grammar-info.cjs`). tree-sitter-kotlin 0.3.8 needs
   tree-sitter below 0.23, so `grammars/kotlin` compiles that published crate's
   own C sources (checked against its crates.io checksum) instead.
   It also ports the skeletonizer (`src/lib/skeleton/`) for `file_skeleton`
   and `markdownDocStatus` for `doc_status`.
4. Compares every chunk with its stored row by `chunk_index`: count,
   `start_line`, `end_line`, `chunk_index`, `is_anchor`, `chunk_type`,
   `content`, `complexity`, `is_exported`, the 4 symbol lists, `role`,
   `parent_symbol`, `imports` and `exports` (gmax always stores `[]`),
   `file_skeleton` (on the anchor row when the skeletonizer succeeds, else
   `""`) and `doc_status` (when the store has the column). The report ends with
   pass counts per file type and per column, and the first difference for each
   failing file type.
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

`--fresh <list> <report> <work dir> <tsx binary>` compares Rust with gmax's
own chunking run fresh in one Node process from this repo's source
(`node/prepare.ts`: `chunkSourceWithSkeleton`, `prepareChunks` and the
`insertBatch` defaults), every column but token ids, with no store. Use it for
grammars the store has no files for, and for columns a store copy lacks.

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
