#!/bin/sh
# Runs a native gmax binary on the platform it was built for: `--version`,
# then `add`, `index` and `search --agent` on a 3-file project in a scratch
# HOME, then stops the daemon it started. Writes the checks JSON that
# scripts/stage-gmaxd.cjs records in that platform's acceptance.json.
#
#   scripts/smoke-gmaxd.sh <gmaxd> <models dir> <work dir> <checks.json> [host label] [--fts]
# --fts builds the missing full-text index only in the disposable smoke store.
#
# Installed binaries use the platform payload. For a raw Cargo binary,
# GMAX_PACKAGE_ROOT can name the source checkout with onnxruntime-node.
# musl uses the system library. Nothing outside <work dir> is
# written; <work dir> is removed first.
set -u
[ $# -ge 4 ] || { echo "usage: $0 <gmaxd> <models dir> <work dir> <checks.json> [host label]" >&2; exit 2; }
binary=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
models=$2 work=$3 checks=$4 label=${5:-$(uname -sm)}
case ${6:-} in ""|--fts) ;; *) echo "unknown smoke option: $6" >&2; exit 2 ;; esac

rm -rf "$work"
mkdir -p "$work/bin" "$work/home/.gmax" "$work/proj/src"
ln -s "$binary" "$work/bin/gmax"
ln -s "$binary" "$work/bin/grepmax"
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
names="add index"
if [ "${6:-}" = --fts ]; then
  names="$names settled fts"
  settled() {
    remaining=60
    while [ "$remaining" -gt 0 ]; do
      status=$("$gmax" watch status) || return 1
      if printf '%s\n' "$status" | grep -Fq "$work/proj [watching]" &&
         printf '%s\n' "$status" | grep -Eq 'lastReconciled=[0-9]{4}-' &&
         ! printf '%s\n' "$status" | grep -Fq '[index:'; then
        printf '%s\n' "$status"
        return 0
      fi
      remaining=$((remaining - 1))
      sleep 1
    done
    printf '%s\n' "$status"
    return 1
  }
  step settled settled
  if [ "$(cat "$work/settled.exit")" = 0 ]; then
    step fts "$gmax" repair --fts
  else
    step fts false
  fi
fi
step search "$work/bin/grepmax" search "sales tax on an amount" --agent
step stop "$gmax" watch stop

version=$(head -n 1 "$work/version.out")
pass=true
steps=""
for name in $names search; do
  code=$(cat "$work/$name.exit")
  [ "$code" = 0 ] || pass=false
  steps="$steps${steps:+, }{\"step\": \"$name\", \"exit\": $code}"
done
for name in version stop; do
  [ "$(cat "$work/$name.exit")" = 0 ] || pass=false
done
if [ "${6:-}" = --fts ]; then
  grep -Eq 'Full-text index (built|already present)' "$work/fts.out" || pass=false
  if grep -Ei 'full-text search unavailable|vector retrieval only|\[index:|^warn[[:space:]]' "$work/search.out"; then pass=false; fi
fi
grep -q 'src/tax.py:1.*compute_sales_tax' "$work/search.out" || pass=false
hits=$(grep -c '^src/' "$work/search.out")
printf '{"version": {"printed": "%s"}, "smoke": {"pass": %s, "host": "%s", "steps": [%s], "searchHits": %s}, "harnesses": {}}\n' \
  "$version" "$pass" "$label" "$steps" "$hits" >"$checks"
cat "$checks"
for name in version $names search stop; do echo "== $name (exit $(cat "$work/$name.exit"))"; cat "$work/$name.out"; done
[ "$pass" = true ]
