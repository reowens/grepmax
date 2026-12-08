# rust-metacache

Reads a copy of gmax's MetaCache (`~/.gmax/cache/meta.lmdb`, written by
`src/lib/store/meta-cache.ts` through the `lmdb` npm package) from Rust, and
checks every decoded entry field by field against what the npm package reads
from the same file.

```sh
cargo build --release
./target/release/gmax-rust-metacache <copy of meta.lmdb> <out.jsonl> [--lock]
node node/compare.mjs <copy of meta.lmdb> <out.jsonl> [mismatches.jsonl]
```

Work on a copy. `--lock` takes a reader slot in `<file>-lock` as a reader beside
a live writer must; without it the environment opens with `MDB_NOLOCK`.

## What is in the file

- One LMDB environment in no-subdir mode (`meta.lmdb` plus `meta.lmdb-lock`),
  main database only. `meta-cache.ts` opens it with `compression: true`,
  `cache: true` and no `sharedStructuresKey`.
- Keys use ordered-binary: a file path is its UTF-8 bytes. The per-root
  Markdown refresh marker is the array key `["markdown-status-refresh-v1", root]`,
  stored as the two strings joined by a 0 byte, with the value `true` (`c3`).
- Values are msgpackr with its record extension on (the default for `Packr`).
  With no shared structures each value carries its own definition:
  `d4 72 40`, an array of field names, then the values in that order. This is
  not plain MessagePack; a stock decoder sees an unknown ext type 0x72.
- Fields: `hash` (str), `mtimeMs` (float64 on the wire, also for integral
  values), `size` (fixint below 64, otherwise uint8/16/32), `hashVersion`
  (fixint), `hasVectors` (bool), and on Markdown files `docStatusRefresh`
  (str).
- Compression: lmdb-js LZ4-compresses a value of 1000 bytes or more (or one
  starting with a byte of 250 or above) against `dict/dict.txt`, behind a
  254 or 255 header. MetaCache values are far below that; the reader still
  inflates such values and was checked on a synthetic one.

## The LMDB format

lmdb-js 3.x writes LMDB data format version 2. heed (lmdb-master-sys, format
1) reports `MDB_INVALID` on it and heed3 (lmdb-master3-sys, format 3) reports
`MDB_VERSION_MISMATCH`. `build.rs` therefore compiles lmdb-js's own vendored
liblmdb (`mdb.c`, `midl.c`, `chacha8.c` with `MDB_MAXKEYSIZE=0` and
`MDB_USE_ROBUST`, as in its `binding.gyp`) from `../../node_modules/lmdb`, or
from `GMAX_LMDB_JS_DIR`. The lock file format matches too: a Rust reader and a
Node reader share one `-lock` file.
