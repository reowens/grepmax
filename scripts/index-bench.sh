#!/usr/bin/env bash
set -euo pipefail

# Simple indexing benchmark harness for macOS.
# - Runs gmax indexing against a target directory with multiple env configs.
# - Uses a new scratch store for each configuration.

TARGET_DIR="${TARGET_DIR:-./src}"
REPO_ROOT="$(CDPATH= cd "$(dirname "$0")/.." && pwd -P)"
GMAX_BIN="${GMAX_BIN:-$REPO_ROOT/dist/gmax}"
LOG_DIR="${LOG_DIR:-./benchmarks}"
LOG_FILE="${LOG_FILE:-${LOG_DIR}/index-bench-$(date +%Y%m%d-%H%M%S).log}"
TIMEOUT_SEC="${TIMEOUT_SEC:-600}"

mkdir -p "${LOG_DIR}"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
unset GMAX_STORE
# add writes a project marker. Keep that change in the benchmark copy.
project="$scratch/project"
mkdir "$project"
cp -R "$TARGET_DIR/." "$project/"
rm -f "$project/.gmax.json"
# Bound project discovery even when TMPDIR is inside another checkout.
mkdir -p "$project/.git"

CONFIGS=(
  "GMAX_THREADS=1 GMAX_WORKER_BATCH_SIZE=8"
  "GMAX_THREADS=1 GMAX_WORKER_BATCH_SIZE=12"
  "GMAX_THREADS=2 GMAX_WORKER_BATCH_SIZE=12"
  "GMAX_THREADS=2 GMAX_WORKER_BATCH_SIZE=16"
)

run_one() {
  local env_line="$1"
  echo "==== ${env_line} ====" | tee -a "${LOG_FILE}"
  local store
  store="$(mktemp -d "$scratch/store.XXXXXX")"
  GMAX_HOME="$store" GMAX_NO_DAEMON=1 "$GMAX_BIN" add "$project" --no-index
  local -a cfg timer
  read -r -a cfg <<< "$env_line"
  timer=()
  if [ -x /usr/bin/time ]; then timer=(/usr/bin/time -l); fi
  SECONDS=0
  perl -e 'alarm shift; exec @ARGV' "$TIMEOUT_SEC" "${timer[@]}" env "${cfg[@]}" \
    GMAX_HOME="$store" GMAX_NO_DAEMON=1 GMAX_DEBUG_INDEX=1 GMAX_PROFILE=1 GMAX_SKIP_META_SAVE=1 \
    "$GMAX_BIN" index --path "$project" --reset 2>&1 | tee -a "$LOG_FILE"
  echo "Elapsed: ${SECONDS}s" | tee -a "${LOG_FILE}"
  echo | tee -a "${LOG_FILE}"
}

echo "Benchmarking ${TARGET_DIR}" | tee "${LOG_FILE}"
echo "Log: ${LOG_FILE}"
echo

for cfg in "${CONFIGS[@]}"; do
  run_one "${cfg}"
done

echo "Done. Results recorded in ${LOG_FILE}"
