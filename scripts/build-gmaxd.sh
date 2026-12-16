#!/bin/sh
# Builds gmaxd for 1 of the 7 npm platforms from the tree this script is in.
# For a release, run it from a `git archive` export of the release commit, so
# every platform carries the same source digest (scripts/stage-gmaxd.cjs).
# Prints the built binary's path on its last line.
#
#   scripts/build-gmaxd.sh <platform>
#
#   linux-x64-gnu, linux-arm64-gnu   cargo zigbuild for the glibc 2.28 floor
#                                    (zig 0.14 and cargo-zigbuild on PATH;
#                                    a Linux or macOS host)
#   linux-x64-musl, linux-arm64-musl scripts/build-musl.sh (an Alpine container)
#   darwin-arm64                     cargo build on macOS arm64, signed ad hoc
#                                    (`codesign -s -`) as the maintenance helper
#                                    ships; elsewhere GMAX_MAC_HOST=<ssh host>
#                                    builds there from a copy of this tree
#                                    (GMAX_MAC_ENV: settings for the Mac's build)
#   win32-x64-msvc, win32-arm64-msvc the msvc targets need Microsoft's CRT and
#                                    SDK (a Windows host, or cargo-xwin with
#                                    Microsoft's license accepted); this script
#                                    refuses them. GMAX_WINDOWS_STAND_IN=1 builds
#                                    the zig gnu targets instead, which
#                                    assemble-gmaxd.mjs packs for a dry run
#                                    and --release refuses.
#
# CARGO_TARGET_DIR   cargo target folder (default crates/gmaxd/target)
# GMAX_LMDB_JS_DIR   optional verified override for vendored lmdb-js 3.5.12
# GMAX_BUILD_JOBS    cargo jobs (default 4)
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
platform=${1:-}
target_dir=${CARGO_TARGET_DIR:-$repo/crates/gmaxd/target}
jobs=${GMAX_BUILD_JOBS:-4}

zigbuild() {
  cd "$repo/crates/gmaxd"
  CARGO_TARGET_DIR=$target_dir nice -n 19 cargo zigbuild --release --locked -p gmaxd -j "$jobs" --target "$1" >&2
  echo "$target_dir/${1%.2.28}/release/$2"
}

case $platform in
  linux-x64-gnu) zigbuild x86_64-unknown-linux-gnu.2.28 gmaxd ;;
  linux-arm64-gnu) zigbuild aarch64-unknown-linux-gnu.2.28 gmaxd ;;
  linux-x64-musl | linux-arm64-musl)
    arch=x86_64; [ "$platform" = linux-arm64-musl ] && arch=aarch64
    # Propagate a failed build (including a rejected LMDB override) before
    # selecting the binary path from the container's output.
    result=$(GMAX_MUSL_TARGET_DIR=$target_dir GMAX_MUSL_JOBS=$jobs sh "$repo/scripts/build-musl.sh" "$arch")
    printf '%s\n' "$result" | tail -n 1 ;;
  darwin-arm64)
    if [ "$(uname -sm)" = "Darwin arm64" ]; then
      cd "$repo/crates/gmaxd"
      CARGO_TARGET_DIR=$target_dir nice -n 10 cargo build --release --locked -p gmaxd -j "$jobs" >&2
      codesign -s - -f "$target_dir/release/gmaxd" >&2
      echo "$target_dir/release/gmaxd"
    else
      host=${GMAX_MAC_HOST:?set GMAX_MAC_HOST to an Apple silicon Mac reachable over ssh}
      remote=/tmp/gmax-build-$$
      mkdir -p "$target_dir/darwin-arm64"
      ssh "$host" "mkdir -p $remote/src"
      tar -C "$repo" --exclude=./node_modules --exclude=./crates/gmaxd/target --exclude=./dist -cf - . | ssh "$host" "tar -xf - -C $remote/src"
      # GMAX_MAC_ENV: the Mac's own settings, for example its GMAX_LMDB_JS_DIR and PROTOC.
      ssh "$host" "${GMAX_MAC_ENV:-} PATH=\$HOME/.cargo/bin:\$PATH CARGO_TARGET_DIR=$remote/target GMAX_BUILD_JOBS=$jobs sh $remote/src/scripts/build-gmaxd.sh darwin-arm64" >&2
      scp -q "$host:$remote/target/release/gmaxd" "$target_dir/darwin-arm64/gmaxd"
      ssh "$host" "rm -rf $remote"
      echo "$target_dir/darwin-arm64/gmaxd"
    fi ;;
  win32-x64-msvc | win32-arm64-msvc)
    if [ "${GMAX_WINDOWS_STAND_IN:-}" != 1 ]; then
      echo "$platform needs the msvc target: build on Windows, or with cargo-xwin once Microsoft's license is accepted" >&2
      exit 1
    fi
    if [ "$platform" = win32-x64-msvc ]; then zigbuild x86_64-pc-windows-gnu gmaxd.exe; else zigbuild aarch64-pc-windows-gnullvm gmaxd.exe; fi ;;
  *) echo "usage: $0 <darwin-arm64|linux-x64-gnu|linux-arm64-gnu|linux-x64-musl|linux-arm64-musl|win32-x64-msvc|win32-arm64-msvc>" >&2; exit 2 ;;
esac
