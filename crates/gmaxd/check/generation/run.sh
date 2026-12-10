#!/bin/bash
# The R6-2f check: gmax's embedding-generation.ts and embedding-status.ts in
# Node against `gmaxd generation`, on the same function cases and the same
# gmax homes (cases.mjs), then the default home with no --home (GMAX_HOME, and
# HOME/.gmax with GMAX_HOME unset and 1 model file replaced), and the default
# mark against the mark the R6-2d3 fixture run wrote.
# usage: SCRATCH=<dir> BIN=<gmaxd> run.sh <evidence dir> [<fixture node-meta.jsonl>]
# SCRATCH holds home/ (models under home/.gmax/models) and gmax-home/; run the
# whole script under the 4-core, 8 GB cap.
set -u
E=$1; FIXTURE=${2:-}
G=$(cd "$(dirname "$0")/../../../.." && pwd)
C=$G/crates/gmaxd/check/generation
TSX=$G/node_modules/.bin/tsx
rm -rf "$E"; mkdir -p "$E"
cd "$G"
node "$C/cases.mjs" "$E/work"
node -e 'for (const l of require("fs").readFileSync(process.argv[1],"utf8").split("\n")) if (l.trim()) console.log(JSON.parse(l).name)' "$E/work/cases.jsonl" > "$E/case-names.txt"

ENVS="HOME=$SCRATCH/home GMAX_HOME=$SCRATCH/gmax-home"
env $ENVS "$TSX" "$C/node-generation.ts" cases "$E/work/cases.jsonl" > "$E/node-cases.jsonl" 2> "$E/node-cases.err"
echo "node cases exit=$?"
env $ENVS "$BIN" generation --cases "$E/work/cases.jsonl" > "$E/rust-cases.jsonl" 2> "$E/rust-cases.err"
echo "rust cases exit=$?"
node "$C/compare.mjs" "$E/case-names.txt" "$E/node-cases.jsonl" "$E/rust-cases.jsonl" > "$E/compare-cases.txt"
echo "cases compare exit=$?: $(head -1 "$E/compare-cases.txt")"

: > "$E/home-names.txt"; : > "$E/node-homes.jsonl"; : > "$E/rust-homes.jsonl"
for H in "$E"/work/homes/*/; do
  H=${H%/}
  basename "$H" >> "$E/home-names.txt"
  env $ENVS "$TSX" "$C/node-generation.ts" home "$H" >> "$E/node-homes.jsonl" 2>> "$E/node-homes.err"
  env $ENVS "$BIN" generation --home "$H" >> "$E/rust-homes.jsonl" 2>> "$E/rust-homes.err"
done
# No --home: GMAX_HOME, then HOME/.gmax with GMAX_HOME unset, where HOME has
# the same models but model_quantized.onnx replaced by other bytes.
SW=$SCRATCH/home-swapped
rm -rf "$SW"; mkdir -p "$SW/.gmax"
cp -aL "$SCRATCH/home/.gmax/models" "$SW/.gmax/models"
F=$(find "$SW/.gmax/models" -type f -name model_quantized.onnx | head -1)
[ -n "$F" ] || { echo "no model_quantized.onnx under $SCRATCH/home/.gmax/models"; exit 1; }
rm "$F"; head -c 4096 /dev/urandom > "$F"
echo "default GMAX_HOME" >> "$E/home-names.txt"
env $ENVS "$TSX" "$C/node-generation.ts" home "$SCRATCH/gmax-home" >> "$E/node-homes.jsonl" 2>> "$E/node-homes.err"
env $ENVS "$BIN" generation >> "$E/rust-homes.jsonl" 2>> "$E/rust-homes.err"
echo "default HOME/.gmax, model file replaced" >> "$E/home-names.txt"
# Node's globalRoot with GMAX_HOME unset is HOME/.gmax; the script names it.
env GMAX_HOME="$SW/.gmax" HOME="$SW" "$TSX" "$C/node-generation.ts" home "$SW/.gmax" >> "$E/node-homes.jsonl" 2>> "$E/node-homes.err"
env -u GMAX_HOME HOME="$SW" "$BIN" generation >> "$E/rust-homes.jsonl" 2>> "$E/rust-homes.err"
node "$C/compare.mjs" "$E/home-names.txt" "$E/node-homes.jsonl" "$E/rust-homes.jsonl" > "$E/compare-homes.txt"
echo "homes compare exit=$?: $(head -1 "$E/compare-homes.txt")"
echo "model file replaced: $F ($(stat -c %s "$F") bytes)" > "$E/model-swap.txt"

# With no --generation-mark, gmaxd index refuses a configured generation its
# embedder does not run (the standard tier), before it takes the lease.
ORT=$G/node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1
env HOME="$SCRATCH/home" GMAX_HOME="$E/work/homes/standard" "$BIN" index --root "$E/work/homes/standard" --store "$SCRATCH/refuse-store" \
  --models "$SCRATCH/home/.gmax/models" --ort-lib "$ORT" --meta "$SCRATCH/refuse-meta/meta.lmdb" > "$E/refuse.out" 2> "$E/refuse.err"
echo "index on a standard config: exit=$? $(tail -1 "$E/refuse.err"); store made: $([ -e "$SCRATCH/refuse-store" ] && echo yes || echo no)" | tee "$E/refuse.txt"

if [ -n "$FIXTURE" ]; then
  RUST_MARK=$(env $ENVS "$BIN" generation | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>console.log(JSON.parse(s).mark))')
  node -e '
    const [file, mark] = process.argv.slice(1);
    const marks = new Set(require("fs").readFileSync(file, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l).generation));
    console.log(`fixture marks ${[...marks].join(",")}; gmaxd default ${mark}; ${marks.size === 1 && marks.has(mark) ? "equal" : "DIFFERENT"}`);
  ' "$FIXTURE" "$RUST_MARK" | tee "$E/fixture-mark.txt"
fi
