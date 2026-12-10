#!/bin/bash
# The R6-3d review check, with no model: a small git repo indexed by gmaxd
# into a scratch store, then Node's reviewCommit (node-review.ts, what
# daemon.ts runs) and gmaxd serve's `review` each review HEAD against the stub
# server (stub-server.mjs); compare.mjs compares the requests and reports.
# usage: BIN=<gmaxd> run.sh <work dir> <evidence dir>
# The work dir must have no .git above it. GMAX_LLM_BINARY names no file, so
# nothing can start a real llama-server; the stub answers the health check,
# so neither side tries.
set -u
W=$1; E=$2
G=$(cd "$(dirname "$0")/../../../.." && pwd)
C=$G/crates/gmaxd/check/llm
CAP="systemd-run --user --scope --quiet -p CPUQuota=400% -p MemoryMax=8G nice -n 10"
ORT=$G/node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1
PORT=$((20000 + RANDOM % 20000))
rm -rf "$W" "$E"; mkdir -p "$W/home" "$W/gmax-home" "$W/tmp" "$E"
for v in $(compgen -e | grep -E '^(GMAX_|VITEST)'); do unset "$v"; done
export HOME=$W/home GMAX_HOME=$W/gmax-home GMAX_NO_DAEMON=1 GMAX_SECONDARY_STORE=1 GMAX_WORKER_THREADS=1 \
  GMAX_LLM_PORT=$PORT GMAX_LLM_MODEL=$W/stub-model.gguf GMAX_LLM_BINARY=$W/no-llama-server
echo '{"modelTier": "small", "vectorDim": 384, "llmEnabled": true}' > "$GMAX_HOME/config.json"

R=$W/repo; mkdir -p "$R/src" "$R/test"
git -C "$R" init -q
git -C "$R" config user.email check@example.invalid; git -C "$R" config user.name check
cat > "$R/src/math.ts" <<'TS'
export function add(a: number, b: number): number {
  return a + b;
}

export function scale(values: number[], k: number): number[] {
  return values.map((v) => v * k);
}
TS
cat > "$R/src/use.ts" <<'TS'
import { add, scale } from "./math";

export function total(items: number[]): number {
  let sum = 0;
  for (const item of items) sum = add(sum, item);
  return sum;
}

export function doubled(items: number[]): number[] {
  return scale(items, 2);
}
TS
cat > "$R/test/math.test.ts" <<'TS'
import { add } from "../src/math";

if (add(1, 2) !== 3) throw new Error("add");
TS
git -C "$R" add -A; git -C "$R" commit -qm "math helpers"
cat > "$R/src/math.ts" <<'TS'
export function add(a: number, b: number, c: number): number {
  return a + b + c;
}

export function scale(values: number[], k: number): number[] {
  if (k === 0) return [];
  return values.map((v) => v * k);
}
TS
git -C "$R" commit -qam "add takes a third term; scale by 0 is empty"

env TMPDIR=$W/tmp $CAP "$BIN" index --root "$R" --store "$GMAX_HOME/lancedb" --meta "$GMAX_HOME/cache/meta.lmdb" \
  --models /home/reoiv/.gmax/models --ort-lib "$ORT" > "$E/index.json" 2> "$E/index.log"
echo "index exit=$? $(cat "$E/index.json")"
REPORT=$GMAX_HOME/cache/review-$(printf %s "$R" | sha256sum | cut -c1-16).json

node "$C/stub-server.mjs" $PORT stub-model "$E/node-requests.jsonl" > "$E/node-stub.log" 2>&1 &
STUB=$!; sleep 1
(cd "$G" && $CAP node_modules/.bin/tsx "$C/node-review.ts" "$R" HEAD > "$E/node-result.json" 2> "$E/node.log")
echo "node exit=$? $(cat "$E/node-result.json")"
kill $STUB; wait $STUB 2>/dev/null
mv "$REPORT" "$E/node-report.json"

node "$C/stub-server.mjs" $PORT stub-model "$E/rust-requests.jsonl" > "$E/rust-stub.log" 2>&1 &
STUB=$!; sleep 1
SOCK=/run/user/$(id -u)/gmaxd-r63d-$$.sock
env TMPDIR=$W/tmp $CAP "$BIN" serve --store "$GMAX_HOME/lancedb" --socket "$SOCK" \
  --models /home/reoiv/.gmax/models --ort-lib "$ORT" > "$E/serve.log" 2>&1 &
SERVE=$!
for i in $(seq 1 60); do [ -S "$SOCK" ] && break; sleep 0.5; done
ask() { python3 -c "
import socket,sys;s=socket.socket(socket.AF_UNIX);s.connect(sys.argv[1]);s.sendall((sys.argv[2]+'\n').encode())
b=b''
while (c:=s.recv(65536)): b+=c
print(b.decode().strip())" "$SOCK" "$1"; }
echo "review answer: $(ask "{\"cmd\":\"review\",\"root\":\"$R\",\"commitRef\":\"HEAD\"}")"
for i in $(seq 1 120); do grep -q '^\[review\]' "$E/serve.log" && break; sleep 0.5; done
grep '^\[review\]' "$E/serve.log"
ask '{"cmd":"shutdown"}' > /dev/null
wait $SERVE; kill $STUB; wait $STUB 2>/dev/null
cp "$REPORT" "$E/rust-report.json"
node "$C/compare.mjs" "$E/node-requests.jsonl" "$E/rust-requests.jsonl" "$E/node-report.json" "$E/rust-report.json" | tee "$E/compare.txt"
