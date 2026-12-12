#!/bin/bash
# The R6-2g catch-up check, after run.sh has left $SCRATCH/md/base: Node's
# daemon watcher indexing (check/index/node-watch-index.ts, the daemon's
# WatcherManager and its catchupScan) and `gmaxd serve --watch` each start on
# a copy of the base at the same absolute paths, run their catch-up (the
# refresh, then the walk) until it has ended and its batches are done, and
# stop on SIGTERM. Then the batches, every row (every column but the id),
# schema, indexes, table version and every MetaCache byte are compared. Each
# side then starts again on what it left, a start with nothing changed: no
# batch on either side, the MetaCache unchanged, the rows equal again.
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

# Waits until the log $2 shows a catch-up's end ("catch-up <outcome>", which
# both sides print), every batch it shows begun ("Processing N changed files")
# has its "Batch complete" line, and the batch lines $1 have not grown for 8 s
# (the processor's 2 s batch floor, plus margin), at most 300 s; then stops
# process $3. A catch-up that queues nothing stops 8 s after it ends.
settle() {
  local out=$1 err=$2 pid=$3 last=-1 still=0 i n begun done
  for i in $(seq 1 300); do
    sleep 1
    kill -0 "$pid" 2>/dev/null || break
    n=$(wc -l < "$out")
    begun=$(grep -c '] Processing [0-9]* changed files' "$err")
    done=$(grep -c '] Batch complete: ' "$err")
    if grep -qE 'catch-up (Complete|Incomplete|Aborted|Failed)' "$err" && [ "$begun" = "$done" ] && [ "$n" = "$last" ]; then
      still=$((still + 1))
    else
      still=0
    fi
    last=$n
    [ $still -ge 8 ] && break
  done
  kill -TERM "$pid" 2>/dev/null
  wait "$pid"
  local code=$?
  # gmaxd serve ends by the SIGTERM it stopped cleanly on (128 + 15).
  [ $code = 143 ] && code=0
  [ "$i" = 300 ] && return 124
  return $code
}

# Starts side $1 on $R with batch lines to $E/$2-batches.jsonl and its log to
# $E/$2.err, settles it, and dumps its MetaCache to $E/$2-lmdb.jsonl.
start() {
  local side=$1 out=$2 t0=$SECONDS code
  rm -f "$SOCK"
  if [ "$side" = node ]; then
    env $ENVS GMAX_DEBUG=1 $CAP $TSX "$C/index/node-watch-index.ts" --store "$R/store" --meta "$R/meta/meta.lmdb" --root "$R/root" > "$E/$out-batches.jsonl" 2> "$E/$out.err" &
  else
    env $ENVS GMAX_DEBUG=1 TMPDIR=$SCRATCH/tmp $CAP "$BIN" serve --store "$R/store" --socket "$SOCK" --models "$SCRATCH/home/.gmax/models" --ort-lib "$ORT" \
      --watch 1 --root "$R/root" --meta "$R/meta/meta.lmdb" --generation-mark "$MARK" > "$E/$out-batches.jsonl" 2> "$E/$out.err" &
  fi
  settle "$E/$out-batches.jsonl" "$E/$out.err" $!
  code=$?
  echo "$out exit=$code batches=$(wc -l < "$E/$out-batches.jsonl") $((SECONDS - t0)) s"
  [ $code = 0 ] || echo "$out: FAILED (exit $code; 124 is settle's 300 s limit)"
  grep -q 'catch-up Complete' "$E/$out.err" || echo "$out: NO COMPLETE CATCH-UP"
  # The catch-up's debug count, "<n> queued, <m> skipped (cached ok), <t> total".
  grep -o '[0-9]* queued, [0-9]* skipped (cached ok), [0-9]* total' "$E/$out.err" > "$E/$out-scan.txt"
  env $ENVS $TSX "$C/meta/node-meta.ts" dump "$R/meta/meta.lmdb" "$E/$out-lmdb.jsonl" > "$E/$out-lmdb.log" 2>&1
}

for side in node rust; do
  rm -rf "$R"; cp -a "$D/base" "$R"
  start $side $side
  env $ENVS $TSX "$C/index/steps.ts" "$R/store" "$E/$side-steps.jsonl" > "$E/$side-steps.log" 2>&1
  env $ENVS $TSX "$C/write/dump.ts" "$R/store" "$E/$side-steps.jsonl" "$E/$side-dump.jsonl" --all > "$E/$side-dump.log" 2>&1
  start $side $side-restart
  env $ENVS $TSX "$C/index/steps.ts" "$R/store" "$E/$side-restart-steps.jsonl" > "$E/$side-restart-steps.log" 2>&1
  env $ENVS $TSX "$C/write/dump.ts" "$R/store" "$E/$side-restart-steps.jsonl" "$E/$side-restart-dump.jsonl" --all > "$E/$side-restart-dump.log" 2>&1
done
rm -f "$SOCK"
# Each file's actions over all batches, in order (batch splits may differ).
actions() { node -e 'const a={};for(const l of require("fs").readFileSync(process.argv[1],"utf8").split("\n").filter(Boolean))for(const f of JSON.parse(l).files)(a[f.path]??=[]).push(f.action+(f.reason?":"+f.reason:""));for(const k of Object.keys(a).sort())console.log(k,a[k].join(","))' "$1"; }
actions "$E/node-batches.jsonl" > "$E/node-actions.txt"; actions "$E/rust-batches.jsonl" > "$E/rust-actions.txt"
cmp -s "$E/node-actions.txt" "$E/rust-actions.txt" && echo "file actions equal ($(wc -l < "$E/node-actions.txt") files)" || echo "FILE ACTIONS DIFFER"
node "$C/write/compare.mjs" "$E/node-steps.jsonl" "$E/rust-steps.jsonl" "$E/node-dump.jsonl" "$E/rust-dump.jsonl" > "$E/compare.txt" 2>&1
echo "rows compare exit=$?"; head -5 "$E/compare.txt"
cmp -s "$E/node-lmdb.jsonl" "$E/rust-lmdb.jsonl" && echo "lmdb bytes equal ($(wc -l < "$E/node-lmdb.jsonl") keys)" || echo "LMDB BYTES DIFFER"
for out in "" -restart; do
  cmp -s "$E/node$out-scan.txt" "$E/rust$out-scan.txt" && echo "scan${out} counts equal: $(paste -sd';' "$E/node$out-scan.txt")" \
    || echo "SCAN${out} COUNTS DIFFER: node $(paste -sd';' "$E/node$out-scan.txt") | rust $(paste -sd';' "$E/rust$out-scan.txt")"
done
# The restart: no batch and no MetaCache change on either side.
for side in node rust; do
  [ -s "$E/$side-restart-batches.jsonl" ] && echo "$side restart: BATCHES ($(wc -l < "$E/$side-restart-batches.jsonl"))"
  cmp -s "$E/$side-lmdb.jsonl" "$E/$side-restart-lmdb.jsonl" || echo "$side restart: LMDB CHANGED"
done
node "$C/write/compare.mjs" "$E/node-restart-steps.jsonl" "$E/rust-restart-steps.jsonl" "$E/node-restart-dump.jsonl" "$E/rust-restart-dump.jsonl" > "$E/restart-compare.txt" 2>&1
echo "restart rows compare exit=$? (node $(cat "$E/node-restart-steps.log"), rust $(cat "$E/rust-restart-steps.log"))"; head -3 "$E/restart-compare.txt"
cmp -s "$E/node-restart-lmdb.jsonl" "$E/rust-restart-lmdb.jsonl" && echo "restart lmdb bytes equal ($(wc -l < "$E/node-restart-lmdb.jsonl") keys)" || echo "RESTART LMDB BYTES DIFFER"
grep -H "catch-up \|catchup\]\|Catchup\|Reconcil" "$E"/node*.err "$E"/rust*.err | sed "s|$E/||"
