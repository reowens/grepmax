#!/bin/bash
# The R6-2e check: the watcher edit script (check/watch/edits.mjs) runs once
# under Node's daemon watcher indexing for real (node-watch-index.ts: the
# daemon's WatcherManager, whose startup and policy-change catch-ups are
# catchupScan) and once under `gmaxd serve --watch`, both at the same absolute root (<run dir>/repo), each
# into an empty store and MetaCache. Then the batches, every row (every
# column but the id), the schema, the indexes, the table version and the
# MetaCache entries are compared; the searches gmaxd answered during the
# script (probe-search.mjs) are summarized.
# usage: SCRATCH=<dir> BIN=<gmaxd> watch-run.sh <run dir> <evidence dir>
# SCRATCH holds home/ (models and grammars under home/.gmax) and tmp/; the
# stores and MetaCaches go to $SCRATCH/watch/. The run dir must have no .git
# above it. Not GMAX_NO_AUTOSTART=1: it quarantines Node's store writes.
# GMAX_SECONDARY_STORE=1 keeps installedUserDaemonService from naming gmax.service.
set -u
RUN=$1; E=$2
G=$(cd "$(dirname "$0")/../../../.." && pwd)
C=$G/crates/gmaxd/check
CAP="systemd-run --user --scope --quiet -p CPUQuota=400% -p MemoryMax=8G nice -n 10"
ENVS="GMAX_NO_DAEMON=1 GMAX_SECONDARY_STORE=1 GMAX_WORKER_THREADS=1"
D=$SCRATCH/watch; rm -rf "$D" "$E"; mkdir -p "$D" "$E" "$SCRATCH/tmp"
ORT=$G/node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1
# A socket path must fit in 108 bytes.
SOCK=/run/user/$(id -u)/gmaxd-r62e-$$.sock

env $ENVS $CAP node "$C/watch/compare.mjs" record --out "$E/node.json" --run "$RUN" --home "$SCRATCH/home" -- \
  "$G/node_modules/.bin/tsx" "$C/index/node-watch-index.ts" --store "$D/node-store" --meta "$D/node-meta/meta.lmdb" --mark-out "$D/mark" \
  > "$E/node-record.log" 2>&1
echo "node record exit=$?"
cp "$RUN/watcher.err" "$E/node.err"; cp -a "$RUN/repo" "$D/node-root"
MARK=$(cat "$D/mark")

env $ENVS $CAP node "$C/watch/compare.mjs" record --out "$E/rust.json" --run "$RUN" --home "$SCRATCH/home" --probe "$C/index/probe-search.mjs" -- \
  env TMPDIR="$SCRATCH/tmp" "$BIN" serve --store "$D/rust-store" --socket "$SOCK" --models "$SCRATCH/home/.gmax/models" --ort-lib "$ORT" \
  --watch 1 --meta "$D/rust-meta/meta.lmdb" --generation-mark "$MARK" \
  > "$E/rust-record.log" 2>&1
echo "rust record exit=$?"
cp "$RUN/watcher.err" "$E/rust.err"; cp -a "$RUN/repo" "$D/rust-root"

node "$C/watch/compare.mjs" diff "$E/node.json" "$E/rust.json" > "$E/batches.txt" 2>&1
echo "batches compare exit=$?"; tail -n +2 "$E/batches.txt"
for side in node rust; do
  env $ENVS HOME="$SCRATCH/home" GMAX_HOME="$D/gmax-home" "$G/node_modules/.bin/tsx" "$C/index/steps.ts" "$D/$side-store" "$E/$side-steps.jsonl" > "$E/$side-steps.log" 2>&1
  env $ENVS HOME="$SCRATCH/home" GMAX_HOME="$D/gmax-home" "$G/node_modules/.bin/tsx" "$C/write/dump.ts" "$D/$side-store" "$E/$side-steps.jsonl" "$E/$side-dump.jsonl" --all > "$E/$side-dump.log" 2>&1
  echo "$side: $(cat "$E/$side-steps.log") dump exit=$?"
  env $ENVS HOME="$SCRATCH/home" GMAX_HOME="$D/gmax-home" "$G/node_modules/.bin/tsx" "$C/meta/node-meta.ts" dump "$D/$side-meta/meta.lmdb" "$E/$side-lmdb.jsonl" > "$E/$side-lmdb.log" 2>&1
done
node "$C/write/compare.mjs" "$E/node-steps.jsonl" "$E/rust-steps.jsonl" "$E/node-dump.jsonl" "$E/rust-dump.jsonl" > "$E/rows.txt" 2>&1
echo "rows compare exit=$?"; head -20 "$E/rows.txt"
node "$C/index/compare-watch-meta.mjs" "$E/node-lmdb.jsonl" "$E/rust-lmdb.jsonl" "$RUN/repo" "$D/node-root" "$D/rust-root" > "$E/meta.txt" 2>&1
echo "meta compare exit=$?"; head -20 "$E/meta.txt"
node -e '
const r = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
for (const p of r.probes ?? []) console.log(p.after, p.error ? "ERROR " + p.error.split("\n")[0] : (p.result.pass ? "pass" : "FAIL") + " seen=" + p.result.seen + " returned=" + p.result.rows + " paths=" + p.result.paths.length + " missing=" + p.result.missing + " unexpected=" + p.result.unexpected + " staleText=" + p.result.staleText + " staleHash=" + p.result.staleHash);
// An absent path counts only if an earlier probe saw it present.
const seenBefore = new Set();
const gone = new Set();
for (const p of r.probes ?? []) {
  for (const x of ["src/format.ts", "py/stats.py", "docs/guide.md"])
    if (seenBefore.has(x) && !gone.has(x) && !(p.result?.paths ?? []).includes(x)) {
      gone.add(x);
      console.log(`  ${x}: seen, then gone after ${p.after}`);
    }
  for (const x of p.result?.paths ?? []) seenBefore.add(x);
}
' "$E/rust.json" > "$E/probes.txt"
echo "probes:"; cat "$E/probes.txt"
grep -h "usage peak_rss" "$E/node.err" "$E/rust.err"
