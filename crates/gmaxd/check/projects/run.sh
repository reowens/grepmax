#!/bin/bash
# The R6-3a2 registry check: the same registry operations through gmax's
# project-registry.ts (node-registry.ts) and `gmaxd registry`, in 3 homes:
# all Node, all Rust, and alternating (Rust on odd steps, Node on even), so
# each side reads and rewrites what the other wrote. Every answer and the
# final projects.json and declined.json bytes must be equal in all 3.
# usage: BIN=<gmaxd> run.sh <evidence dir>   (run under the 4-core, 8 GB cap)
set -u
E=$1
G=$(cd "$(dirname "$0")/../../../.." && pwd)
C=$G/crates/gmaxd/check/projects
TSX=$G/node_modules/.bin/tsx
rm -rf "$E"; mkdir -p "$E/roots/alpha" "$E/roots/wt"
R=$E/roots
ln -s "$R/alpha" "$R/link"
printf 'gitdir: /repo/.git/worktrees/wt\n' > "$R/wt/.git"
FP=3d8b95d90d95246f40018889cc2978a72a355633b333b09fcb812a5121810e17
BASE='"vectorDim":384,"modelTier":"small","embedMode":"cpu","lastIndexed":"2026-12-01T00:00:00.000Z"'
cat > "$E/ops.jsonl" <<EOF
{"op":"list"}
{"op":"register","entry":{"root":"$R/alpha","name":"alpha",$BASE,"chunkCount":5,"futureField":{"x":[1,2.5]}}}
{"op":"register","entry":{"root":"/nowhere/beta","name":"beta",$BASE,"status":"pending","rebuildId":"rb1"}}
{"op":"register","entry":{"root":"$R/link","name":"link",$BASE}}
{"op":"register","entry":{"root":"$R/wt","name":"wt",$BASE}}
{"op":"stamp","root":"$R/alpha","indexedAt":"2026-12-09T01:02:03.004Z","chunkCount":32,"chunkerVersion":7}
{"op":"stamp","root":"/nowhere/beta","indexedAt":"2026-12-09T01:02:03.004Z","chunkCount":1,"chunkerVersion":7}
{"op":"stamp","root":"/nowhere/beta","indexedAt":"2026-12-09T01:02:03.004Z","chunkCount":1,"chunkerVersion":7,"expectedRebuildId":"rb2"}
{"op":"stamp","root":"/nowhere/beta","indexedAt":"2026-12-09T01:02:03.004Z","chunkCount":4,"chunkerVersion":7,"expectedRebuildId":"rb1","name":"beta2","embedMode":"gpu"}
{"op":"register","entry":{"root":"$R/alpha","name":"alpha-renamed",$BASE,"status":"indexed","embeddingFingerprint":"$FP","embedModel":"onnx-community/granite-embedding-small-english-r2-ONNX","mlxModel":"ibm-granite/granite-embedding-small-english-r2","colbertModel":"ryandono/mxbai-edge-colbert-v0-17m-onnx-int8","onnxProfile":"dense=model_quantized.onnx;sep256;colbert=1-per-call"}}
{"op":"stamp","root":"/nowhere/gamma","indexedAt":"2026-12-09T01:02:03.004Z","chunkCount":0,"chunkerVersion":7}
{"op":"remove","root":"/nowhere/beta"}
{"op":"register","entry":{"root":"","name":"bad",$BASE}}
{"op":"stamp","root":"$R/alpha","indexedAt":"2026-12-09T01:02:03.004Z","chunkCount":1,"chunkerVersion":7,"expectedFingerprint":null}
{"op":"stamp","root":"$R/alpha","indexedAt":"2026-12-09T05:06:07.008Z","chunkCount":9,"chunkerVersion":7,"expectedFingerprint":"$FP"}
{"op":"list"}
EOF
node_op() { env GMAX_HOME="$1" "$TSX" "$C/node-registry.ts" "$2"; }
rust_op() { "$BIN" registry --home "$1" --op "$2"; }
cd "$G"
for MODE in node rust mixed; do
  H=$E/home-$MODE; mkdir -p "$H"
  printf '{"roots":["%s/alpha/sub","/elsewhere"]}\n' "$R" > "$H/declined.json"
  : > "$E/answers-$MODE.jsonl"
  i=0
  while IFS= read -r OP; do
    i=$((i + 1))
    SIDE=$MODE
    [ "$MODE" = mixed ] && { [ $((i % 2)) = 1 ] && SIDE=rust || SIDE=node; }
    if [ "$SIDE" = node ]; then node_op "$H" "$OP"; else rust_op "$H" "$OP"; fi >> "$E/answers-$MODE.jsonl" 2>> "$E/stderr-$MODE.txt"
  done < "$E/ops.jsonl"
done
python3 - "$E" <<'PY'
import json, sys, pathlib
e = pathlib.Path(sys.argv[1])
modes = ["node", "rust", "mixed"]
ans = {m: [json.loads(l) for l in (e / f"answers-{m}.jsonl").read_text().splitlines()] for m in modes}
ops = (e / "ops.jsonl").read_text().splitlines()
bad = 0
for i in range(len(ops)):
    a = [ans[m][i] if i < len(ans[m]) else None for m in modes]
    same = a[0] == a[1] == a[2]
    bad += not same
    print(f"step {i + 1}: {'equal' if same else 'DIFFERENT'} {json.dumps(a[0])[:160]}")
    if not same:
        for m, v in zip(modes, a):
            print(f"  {m}: {json.dumps(v)}")
for f in ["projects.json", "declined.json"]:
    b = [(e / f"home-{m}" / f).read_bytes() for m in modes]
    same = b[0] == b[1] == b[2]
    bad += not same
    print(f"{f}: {'bytes equal' if same else 'BYTES DIFFER'} ({len(b[0])} bytes)")
leftover = [str(p) for m in modes for p in (e / f"home-{m}").iterdir() if p.name.endswith((".lock", ".tmp"))]
bad += len(leftover)
print("leftover locks or temp files:", leftover or "none")
print("RESULT", "pass" if bad == 0 else f"fail ({bad})")
sys.exit(1 if bad else 0)
PY
