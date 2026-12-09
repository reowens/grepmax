#!/bin/bash
# The R6-2d3 index check: Node's initialSync and gmaxd index each index the
# same root, at the same absolute path, into an empty store; then every row
# (every column but the id), the schema, the indexes, the table version and
# the MetaCache entries are compared.
# usage: SCRATCH=<dir> BIN=<gmaxd> run.sh <label> <source dir> <evidence dir>
# Not GMAX_NO_AUTOSTART=1: it quarantines Node's store writes (storeMutationDeniedReason).
# GMAX_SECONDARY_STORE=1 keeps installedUserDaemonService from naming gmax.service.
# tsx's IPC socket does not fit a long TMPDIR, so only gmaxd gets $SCRATCH/tmp.
# SCRATCH holds home/ (models and grammars under home/.gmax) and gmax-home/;
# the source is copied to $SCRATCH/index/<label>/root, which must have no .git
# above it (initialSync walks from the nearest .git).
set -u
L=$1; SRC=$2; E=$3
G=$(cd "$(dirname "$0")/../../../.." && pwd)
CAP="systemd-run --user --scope --quiet -p CPUQuota=400% -p MemoryMax=8G nice -n 10"
ENVS="HOME=$SCRATCH/home GMAX_HOME=$SCRATCH/gmax-home GMAX_NO_DAEMON=1 GMAX_SECONDARY_STORE=1 GMAX_WORKER_THREADS=1"
D=$SCRATCH/index/$L; rm -rf "$D" "$E"; mkdir -p "$D" "$E" "$SCRATCH/tmp"
cp -a "$SRC" "$D/root"
rm -rf "$D/root/.git"
ORT=$G/node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1
cd "$G"
env $ENVS $CAP /usr/bin/time -v node_modules/.bin/tsx crates/gmaxd/check/index/node-index.ts "$D/root" "$D/node-store" "$D/node-meta/meta.lmdb" "$E/node-result.json" "$E/node-meta.jsonl" > "$E/node.log" 2>&1
echo "node exit=$?"
MARK=$(node -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")).mark)' "$E/node-result.json")
env $ENVS TMPDIR=$SCRATCH/tmp $CAP /usr/bin/time -v "$BIN" index --root "$D/root" --store "$D/rust-store" --models "$SCRATCH/home/.gmax/models" --ort-lib "$ORT" --generation-mark "$MARK" --meta "$D/rust-meta/meta.lmdb" --meta-out "$E/rust-meta.jsonl" > "$E/rust-result.json" 2> "$E/rust.log"
echo "rust exit=$?"
for side in node rust; do
  env $ENVS node_modules/.bin/tsx crates/gmaxd/check/index/steps.ts "$D/$side-store" "$E/$side-steps.jsonl" > "$E/$side-steps.log" 2>&1
  env $ENVS node_modules/.bin/tsx crates/gmaxd/check/write/dump.ts "$D/$side-store" "$E/$side-steps.jsonl" "$E/$side-dump.jsonl" --all > "$E/$side-dump.log" 2>&1
  echo "$side: $(cat "$E/$side-steps.log") dump exit=$?"
done
node crates/gmaxd/check/write/compare.mjs "$E/node-steps.jsonl" "$E/rust-steps.jsonl" "$E/node-dump.jsonl" "$E/rust-dump.jsonl" > "$E/compare.txt" 2>&1
echo "rows compare exit=$?"; head -5 "$E/compare.txt"
node crates/gmaxd/check/index/compare-meta.mjs "$E/node-meta.jsonl" "$E/rust-meta.jsonl" > "$E/compare-meta.txt" 2>&1
echo "meta compare exit=$?"; head -5 "$E/compare-meta.txt"
# Both LMDB files, every stored key and value byte, read back by Node's lmdb.
for side in node rust; do
  env $ENVS node_modules/.bin/tsx crates/gmaxd/check/meta/node-meta.ts dump "$D/$side-meta/meta.lmdb" "$E/$side-lmdb.jsonl" > "$E/$side-lmdb.log" 2>&1
done
cmp -s "$E/node-lmdb.jsonl" "$E/rust-lmdb.jsonl" && echo "lmdb bytes equal ($(wc -l < "$E/node-lmdb.jsonl") entries)" || echo "LMDB BYTES DIFFER"
echo "node: $(cat "$E/node-result.json")"
echo "rust: $(cat "$E/rust-result.json")"
grep -h "Maximum resident\|Elapsed (wall" "$E/node.log" "$E/rust.log"
