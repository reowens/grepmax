#!/bin/sh
# Runs a native gmax binary on the platform it was built for: `--version`,
# then `add`, `index` and `search --agent` on a 3-file project in a scratch
# HOME, then stops the daemon it started. Writes the checks JSON that
# scripts/stage-gmaxd.cjs records in that platform's acceptance.json.
#
#   scripts/smoke-gmaxd.sh <gmaxd> <models dir> <work dir> <checks.json> [host label]
#
# The binary finds ONNX Runtime as it does in an install: GMAX_PACKAGE_ROOT
# naming a grepmax package with onnxruntime-node beside it, or on musl the
# system library (`apk add onnxruntime`). Nothing outside <work dir> is
# written; <work dir> is removed first.
set -u
[ $# -ge 4 ] || { echo "usage: $0 <gmaxd> <models dir> <work dir> <checks.json> [host label]" >&2; exit 2; }
binary=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
models=$2 work=$3 checks=$4 label=${5:-$(uname -sm)}

rm -rf "$work"
mkdir -p "$work/bin" "$work/home/.gmax" "$work/proj/src"
ln -s "$binary" "$work/bin/gmax"
cp -R "$models" "$work/home/.gmax/models"
cat >"$work/proj/src/tax.py" <<'EOF'
def compute_sales_tax(amount, rate):
    return amount * rate
EOF
cat >"$work/proj/src/greet.ts" <<'EOF'
export function greetUser(name: string): string {
  return `Hello, ${name}`;
}
EOF
cat >"$work/proj/src/Cart.swift" <<'EOF'
struct Cart {
  var items: [Double]
  func totalPrice() -> Double { items.reduce(0, +) }
}
EOF

export HOME="$work/home" GMAX_HOME="$work/home/.gmax" GMAX_EMBED_MODE=cpu GMAX_WORKER_THREADS=1
gmax="$work/bin/gmax"
cd "$work/proj" || exit 1
step() { name=$1; shift; "$@" >"$work/$name.out" 2>&1; echo $? >"$work/$name.exit"; }
step version "$gmax" --version
step add "$gmax" add
step index "$gmax" index
step search "$gmax" search "sales tax on an amount" --agent
step stop "$gmax" watch stop

version=$(head -n 1 "$work/version.out")
pass=true
steps=""
for name in add index search; do
  code=$(cat "$work/$name.exit")
  [ "$code" = 0 ] || pass=false
  steps="$steps${steps:+, }{\"step\": \"$name\", \"exit\": $code}"
done
grep -q 'src/tax.py:1.*compute_sales_tax' "$work/search.out" || pass=false
hits=$(grep -c '^src/' "$work/search.out")
printf '{"version": {"printed": "%s"}, "smoke": {"pass": %s, "host": "%s", "steps": [%s], "searchHits": %s}, "harnesses": {}}\n' \
  "$version" "$pass" "$label" "$steps" "$hits" >"$checks"
cat "$checks"
for name in version add index search stop; do echo "== $name (exit $(cat "$work/$name.exit"))"; cat "$work/$name.out"; done
[ "$pass" = true ]
