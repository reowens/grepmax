// The native platforms a release ships, shared by the build, packing and
// install scripts.

const PLATFORMS = {
  "darwin-arm64": { os: "darwin", cpu: "arm64", target: "aarch64-apple-darwin", file: "gmaxd" },
  "linux-x64-gnu": { os: "linux", cpu: "x64", libc: "glibc", target: "x86_64-unknown-linux-gnu", file: "gmaxd" },
  "linux-arm64-gnu": { os: "linux", cpu: "arm64", libc: "glibc", target: "aarch64-unknown-linux-gnu", file: "gmaxd" },
  "linux-x64-musl": { os: "linux", cpu: "x64", libc: "musl", target: "x86_64-unknown-linux-musl", file: "gmaxd" },
};

/** Whether the built triple is the platform's target. */
function targetKind(key, built) {
  const want = PLATFORMS[key].target;
  // zigbuild's glibc floor suffix (`x86_64-unknown-linux-gnu.2.28`) is the same target.
  return built === want || (PLATFORMS[key].libc === "glibc" && built === `${want}.2.28`) ? "exact" : null;
}

module.exports = { PLATFORMS, targetKind };
