#!/bin/bash
# The R6-2g catch-up check, after run.sh has left $SCRATCH/md/base: Node's
# watcher indexing (check/index/node-watch-index.ts) and `gmaxd serve --watch`
# each start on a copy of the base at the same absolute paths, run their
# catch-up (the refresh, then the walk) until no batch line has come for 10 s,
# and stop on SIGTERM. Then the batches, every row (every column but the id),
# schema, indexes, table version and every MetaCache byte are compared.
# usage: SCRATCH=<dir> BIN=<gmaxd> watch.sh <evidence dir>
set -u
E=$1
G=$(cd "$(dirname "$0")/../../../.." && pwd)
C=$G/crates/gmaxd/check
CAP="systemd-run --user --scope --quiet -p CPUQuota=400% -p MemoryMax=8G nice -n 10"
ENVS="HOME=$SCRATCH/home GMAX_HOME=$SCRATCH/gmax-home GMAX_NO_DAEMON=1 GMAX_SECONDARY_STORE=1 GMAX_WORKER_THREADS=1"
TSX=$G/node_modules/.bin/tsx
ORT=$G/node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1
D=$SCRATCH/md; R=$D/run
SOCK=/run/user/$(id -u)/gmaxd-r62g-$$.sock
MARK=$(node -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")).mark)' "$(dirname "$E")/refresh/build-result.json")
rm -rf "$E"; mkdir -p "$E"
cd "$G"

# Waits until $1 has a line and has not grown for 10 s (at most 300 s), then
# stops process $2.
settle() {
  local out=$1 pid=$2 last=-1 still=0 i
  for i in $(seq 1 300); do
    sleep 1
    local n; n=$(wc -l < "$out")
    if [ "$n" -gt 0 ] && [ "$n" = "$last" ]; then still=$((still + 1)); else still=0; fi
    last=$n
    [ $still -ge 10 ] && break
    kill -0 "$pid" 2>/dev/null || break
  done
  kill -TERM "$pid" 2>/dev/null
  wait "$pid"
}

for side in node rust; do
  rm -rf "$R"; cp -a "$D/base" "$R"
  if [ $side = node ]; then
    env $ENVS $CAP $TSX "$C/index/node-watch-index.ts" --store "$R/store" --meta "$R/meta/meta.lmdb" --root "$R/root" > "$E/node-batches.jsonl" 2> "$E/node.err" &
  else
    env $ENVS TMPDIR=$SCRATCH/tmp $CAP "$BIN" serve --store "$R/store" --socket "$SOCK" --models "$SCRATCH/home/.gmax/models" --ort-lib "$ORT" \
      --watch 1 --root "$R/root" --meta "$R/meta/meta.lmdb" --generation-mark "$MARK" > "$E/rust-batches.jsonl" 2> "$E/rust.err" &
  fi
  settle "$E/$side-batches.jsonl" $!
  echo "$side exit=$? batches=$(wc -l < "$E/$side-batches.jsonl")"
  env $ENVS $TSX "$C/index/steps.ts" "$R/store" "$E/$side-steps.jsonl" > "$E/$side-steps.log" 2>&1
  env $ENVS $TSX "$C/write/dump.ts" "$R/store" "$E/$side-steps.jsonl" "$E/$side-dump.jsonl" --all > "$E/$side-dump.log" 2>&1
  env $ENVS $TSX "$C/meta/node-meta.ts" dump "$R/meta/meta.lmdb" "$E/$side-lmdb.jsonl" > "$E/$side-lmdb.log" 2>&1
done
rm -f "$SOCK"
# Each file's actions over all batches, in order (batch splits may differ).
actions() { node -e 'const a={};for(const l of require("fs").readFileSync(process.argv[1],"utf8").split("\n").filter(Boolean))for(const f of JSON.parse(l).files)(a[f.path]??=[]).push(f.action+(f.reason?":"+f.reason:""));for(const k of Object.keys(a).sort())console.log(k,a[k].join(","))' "$1"; }
actions "$E/node-batches.jsonl" > "$E/node-actions.txt"; actions "$E/rust-batches.jsonl" > "$E/rust-actions.txt"
cmp -s "$E/node-actions.txt" "$E/rust-actions.txt" && echo "file actions equal ($(wc -l < "$E/node-actions.txt") files)" || echo "FILE ACTIONS DIFFER"
node "$C/write/compare.mjs" "$E/node-steps.jsonl" "$E/rust-steps.jsonl" "$E/node-dump.jsonl" "$E/rust-dump.jsonl" > "$E/compare.txt" 2>&1
echo "rows compare exit=$?"; head -5 "$E/compare.txt"
cmp -s "$E/node-lmdb.jsonl" "$E/rust-lmdb.jsonl" && echo "lmdb bytes equal ($(wc -l < "$E/node-lmdb.jsonl") keys)" || echo "LMDB BYTES DIFFER"
grep -h "catch-up\|Reconcil" "$E/node.err" "$E/rust.err" | head
