#!/bin/sh
# Builds gmaxd for x86_64-unknown-linux-musl and aarch64-unknown-linux-musl
# inside an Alpine edge container, linked dynamically against musl so it can
# load the system's ONNX Runtime (`apk add onnxruntime`, 1.30 on edge, the
# api-30 minimum `ort` asks for). libgcc is linked statically, so the binary
# starts on a system with no libgcc_s.so.1 and can say what to install.
#
# Both targets build in an x86_64 container: aarch64 links with clang and lld
# against an aarch64 Alpine sysroot that apk installs in the container.
#
#   scripts/build-musl.sh [x86_64|aarch64|all]
#
# GMAX_MUSL_TARGET_DIR  cargo target folder (default crates/gmaxd/target);
#                       binaries land in <dir>/<target>/release/gmaxd
# GMAX_MUSL_CACHE       rustup and cargo caches kept between runs
#                       (default <target dir>/musl-cache)
# GMAX_MUSL_RUST        Rust toolchain (default 1.98.0)
# GMAX_MUSL_JOBS        cargo jobs (default 4)
# GMAX_MUSL_IMAGE       container image (default alpine:edge)
# DOCKER                container command (default docker)
# GMAX_LMDB_JS_DIR      lmdb-js 3.5.12, mounted read-only for lmdb-js/build.rs
#                       (default the repo's node_modules/lmdb), so a `git archive`
#                       export with no node_modules builds
#
# Needs `pnpm install` in the repo first, or GMAX_LMDB_JS_DIR,
# and network access in the container (apk, rustup, crates.io, the Kotlin crate).
set -eu

if [ "${1:-}" = "--inside" ]; then
  arch=$2
  # curl: the Kotlin grammar's build script downloads its crate.
  apk add --no-cache build-base clang lld llvm rustup alpine-keys curl >/dev/null
  export RUSTUP_HOME=/cache/rustup CARGO_HOME=/cache/cargo PATH=/cache/cargo/bin:$PATH
  [ -x /cache/cargo/bin/cargo ] || rustup-init -y --no-modify-path --profile minimal --default-toolchain "$GMAX_MUSL_RUST" >/dev/null
  rustup toolchain install "$GMAX_MUSL_RUST" --profile minimal >/dev/null
  export RUSTUP_TOOLCHAIN=$GMAX_MUSL_RUST

  # Rust links a dynamic musl binary with -lgcc_s. This folder answers that
  # name with a linker script that pulls the static libgcc_eh.a instead; the
  # linker wrappers put it first on the search path.
  mkdir -p /gcc_s
  echo 'INPUT(-lgcc_eh)' >/gcc_s/libgcc_s.so

  if [ "$arch" = x86_64 ]; then
    printf '#!/bin/sh\nexec cc -L/gcc_s "$@"\n' >/usr/local/bin/musl-link
  else
    rustup target add --toolchain "$GMAX_MUSL_RUST" aarch64-unknown-linux-musl >/dev/null
    if [ ! -e /sysroot/usr/lib/libc.so ]; then
      apk add --no-cache --root /sysroot --arch aarch64 --initdb --no-scripts \
        --keys-dir /usr/share/apk/keys/aarch64 --repositories-file /etc/apk/repositories \
        musl-dev gcc libgcc >/dev/null
    fi
    printf '#!/bin/sh\nexec clang --target=aarch64-alpine-linux-musl --sysroot=/sysroot "$@"\n' >/usr/local/bin/musl-cc
    printf '#!/bin/sh\nexec musl-cc -fuse-ld=lld -L/gcc_s "$@"\n' >/usr/local/bin/musl-link
    chmod +x /usr/local/bin/musl-cc
    export CC_aarch64_unknown_linux_musl=musl-cc AR_aarch64_unknown_linux_musl=llvm-ar
  fi
  chmod +x /usr/local/bin/musl-link
  export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-link CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=musl-link
  cd /src/crates/gmaxd
  # -crt-static for both targets comes from crates/gmaxd/.cargo/config.toml.
  exec nice -n 19 cargo build --release --locked -j "$GMAX_MUSL_JOBS" --target "$arch-unknown-linux-musl" --target-dir /out
fi

repo=$(cd "$(dirname "$0")/.." && pwd)
which=${1:-all}
case $which in
  x86_64) arches=x86_64 ;;
  aarch64) arches=aarch64 ;;
  all) arches="x86_64 aarch64" ;;
  *) echo "usage: $0 [x86_64|aarch64|all]" >&2; exit 2 ;;
esac
out=${GMAX_MUSL_TARGET_DIR:-$repo/crates/gmaxd/target}
cache=${GMAX_MUSL_CACHE:-$out/musl-cache}
mkdir -p "$out" "$cache"
lmdb=$(cd "${GMAX_LMDB_JS_DIR:-$repo/node_modules/lmdb}" && pwd -P)
for arch in $arches; do
  # --init: cargo is not PID 1, so a stopped run (timeout, Ctrl-C) stops the
  # build; the target folder keeps what finished and the next run resumes.
  ${DOCKER:-docker} run --rm --init --platform linux/amd64 \
    -e GMAX_MUSL_RUST="${GMAX_MUSL_RUST:-1.98.0}" -e GMAX_MUSL_JOBS="${GMAX_MUSL_JOBS:-4}" \
    -v "$repo:/src:ro" -v "$out:/out" -v "$cache:/cache" -v "$lmdb:/lmdb-js:ro" -e GMAX_LMDB_JS_DIR=/lmdb-js \
    "${GMAX_MUSL_IMAGE:-alpine:edge}" sh /src/scripts/build-musl.sh --inside "$arch"
  echo "$out/$arch-unknown-linux-musl/release/gmaxd"
done
