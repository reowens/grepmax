#!/bin/sh
# Development uses an explicit CLI or Cargo's unpackaged daemon entry.
set -eu
if [ -n "${GMAX_BIN:-}" ]; then exec "$GMAX_BIN" "$@"; fi
exec "${GMAXD_BIN:-./crates/gmaxd/target/debug/gmaxd}" gmax "$@"
