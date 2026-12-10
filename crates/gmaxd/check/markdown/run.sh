#!/bin/bash
# The R6-2g refresh check. Node indexes the scratch repo (repo.mjs) into an
# empty store and LMDB MetaCache; node-refresh.ts legacy turns that into an
# index written before the doc_status column; repo.mjs change edits the repo.
# That state is the base. From the base, at the same absolute paths:
#   1. the refresh alone, Node (node-refresh.ts refresh) and Rust
#      (gmaxd doc-status-refresh): the 2 MetaCaches, every key and value byte;
#   2. the full sync, Node (initialSync, node-index.ts) and Rust (gmaxd index):
#      every row (every column but the id), schema, indexes, table version,
#      the MetaCache entries and every LMDB byte.
# usage: SCRATCH=<dir> BIN=<gmaxd> run.sh <evidence dir>
# SCRATCH holds home/ (models and grammars under home/.gmax); the run goes to
# $SCRATCH/md/, which must have no .git above it.
set -u
E=$1
G=$(cd "$(dirname "$0")/../../../.." && pwd)
C=$G/crates/gmaxd/check
CAP="systemd-run --user --scope --quiet -p CPUQuota=400% -p MemoryMax=8G nice -n 10"
ENVS="HOME=$SCRATCH/home GMAX_HOME=$SCRATCH/gmax-home GMAX_NO_DAEMON=1 GMAX_SECONDARY_STORE=1 GMAX_WORKER_THREADS=1"
TSX=$G/node_modules/.bin/tsx
ORT=$G/node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1
D=$SCRATCH/md; rm -rf "$D" "$E"; mkdir -p "$D/run" "$E" "$SCRATCH/tmp" "$SCRATCH/gmax-home"
R=$D/run
cd "$G"
restore() { rm -rf "$R"; cp -a "$D/base" "$R"; }
lmdb_dump() { env $ENVS $TSX "$C/meta/node-meta.ts" dump "$R/meta/meta.lmdb" "$1" > "$1.log" 2>&1; }

node "$C/markdown/repo.mjs" create "$R/root" > "$E/repo.log"
env $ENVS $CAP $TSX "$C/index/node-index.ts" "$R/root" "$R/store" "$R/meta/meta.lmdb" "$E/build-result.json" "$E/build-meta.jsonl" > "$E/build.log" 2>&1
echo "node build exit=$? $(cat "$E/build-result.json")"
MARK=$(node -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")).mark)' "$E/build-result.json")
env $ENVS $TSX "$C/markdown/node-refresh.ts" legacy "$R/store" "$R/meta/meta.lmdb" "$R/root/docs/plans/p-kept-indexed.md" > "$E/legacy.json" 2> "$E/legacy.log"
echo "legacy exit=$? $(cat "$E/legacy.json")"
node "$C/markdown/repo.mjs" change "$R/root" >> "$E/repo.log"
lmdb_dump "$E/base-lmdb.jsonl"
rm -rf "$D/base"; cp -a "$R" "$D/base"

# 1. The refresh alone.
restore
env $ENVS $TSX "$C/markdown/node-refresh.ts" refresh "$R/root" "$R/store" "$R/meta/meta.lmdb" > "$E/node-refresh.json" 2> "$E/node-refresh.log"
echo "node refresh exit=$? $(cat "$E/node-refresh.json")"
lmdb_dump "$E/node-refresh-lmdb.jsonl"
restore
env $ENVS TMPDIR=$SCRATCH/tmp $CAP "$BIN" doc-status-refresh --root "$R/root" --store "$R/store" --meta "$R/meta/meta.lmdb" > "$E/rust-refresh.json" 2> "$E/rust-refresh.log"
echo "rust refresh exit=$? $(cat "$E/rust-refresh.json")"
lmdb_dump "$E/rust-refresh-lmdb.jsonl"
cmp -s "$E/node-refresh.json" "$E/rust-refresh.json" && echo "refresh answers equal" || echo "REFRESH ANSWERS DIFFER"
cmp -s "$E/node-refresh-lmdb.jsonl" "$E/rust-refresh-lmdb.jsonl" && echo "refresh lmdb bytes equal ($(wc -l < "$E/node-refresh-lmdb.jsonl") keys)" || echo "REFRESH LMDB BYTES DIFFER"
cmp -s "$E/base-lmdb.jsonl" "$E/node-refresh-lmdb.jsonl" && echo "WARNING: the refresh changed nothing"

# 2. The full sync.
for side in node rust; do
  restore
  if [ $side = node ]; then
    env $ENVS $CAP /usr/bin/time -v $TSX "$C/index/node-index.ts" "$R/root" "$R/store" "$R/meta/meta.lmdb" "$E/node-result.json" "$E/node-meta.jsonl" > "$E/node.log" 2>&1
  else
    env $ENVS TMPDIR=$SCRATCH/tmp $CAP /usr/bin/time -v "$BIN" index --root "$R/root" --store "$R/store" --models "$SCRATCH/home/.gmax/models" --ort-lib "$ORT" --generation-mark "$MARK" --meta "$R/meta/meta.lmdb" --meta-out "$E/rust-meta.jsonl" > "$E/rust-result.json" 2> "$E/rust.log"
  fi
  echo "$side index exit=$? $(cat "$E/$side-result.json")"
  env $ENVS $TSX "$C/index/steps.ts" "$R/store" "$E/$side-steps.jsonl" > "$E/$side-steps.log" 2>&1
  env $ENVS $TSX "$C/write/dump.ts" "$R/store" "$E/$side-steps.jsonl" "$E/$side-dump.jsonl" --all > "$E/$side-dump.log" 2>&1
  lmdb_dump "$E/$side-lmdb.jsonl"
  rm -rf "$D/$side-after"; cp -a "$R" "$D/$side-after"
done
node "$C/write/compare.mjs" "$E/node-steps.jsonl" "$E/rust-steps.jsonl" "$E/node-dump.jsonl" "$E/rust-dump.jsonl" > "$E/compare.txt" 2>&1
echo "rows compare exit=$?"; head -5 "$E/compare.txt"
node "$C/index/compare-meta.mjs" "$E/node-meta.jsonl" "$E/rust-meta.jsonl" > "$E/compare-meta.txt" 2>&1
echo "meta compare exit=$?"; head -5 "$E/compare-meta.txt"
cmp -s "$E/node-lmdb.jsonl" "$E/rust-lmdb.jsonl" && echo "lmdb bytes equal ($(wc -l < "$E/node-lmdb.jsonl") keys)" || echo "LMDB BYTES DIFFER"
grep -h "Markdown\|refresh\|Coherence" "$E/node.log" "$E/rust.log" | head
