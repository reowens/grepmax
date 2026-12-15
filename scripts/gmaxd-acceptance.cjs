// The release rules for the native gmax binaries, shared by
// assemble-gmaxd.mjs (before packing) and prepare-gmaxd-manifest.cjs
// (postbuild, and again in the release route).
//
// A platform result is accepted for packing when its build profile is
// release, its source digest is this tree's and its proof names its binary.
// A release (`release: true`) also needs a license text in the notices for
// every linked crate and an add, index and search run on that platform. The
// byte-equal harnesses run on HARNESS_PLATFORM only, and a case that differs only in what a person reads on stderr counts
// as passing: agent output is byte for byte, human views need not match.

const PLATFORMS = {
  "darwin-arm64": { os: "darwin", cpu: "arm64", target: "aarch64-apple-darwin", file: "gmaxd" },
  "linux-x64-gnu": { os: "linux", cpu: "x64", libc: "glibc", target: "x86_64-unknown-linux-gnu", file: "gmaxd" },
  "linux-arm64-gnu": { os: "linux", cpu: "arm64", libc: "glibc", target: "aarch64-unknown-linux-gnu", file: "gmaxd" },
  "linux-x64-musl": { os: "linux", cpu: "x64", libc: "musl", target: "x86_64-unknown-linux-musl", file: "gmaxd" },
  "linux-arm64-musl": { os: "linux", cpu: "arm64", libc: "musl", target: "aarch64-unknown-linux-musl", file: "gmaxd" },
};

// The byte-equal differentials under crates/gmaxd/check/cli: differ.mjs,
// read/read.mjs, admin/differ.mjs (every group), mcp/replay.mjs,
// serve/serve.mjs and hooks/hooks.mjs.
const HARNESSES = ["core", "read", "admin", "replay", "serve", "hooks"];
const HARNESS_PLATFORM = "linux-x64-gnu";

/** Whether the built triple is the platform's target. */
function targetKind(key, built) {
  const want = PLATFORMS[key].target;
  // zigbuild's glibc floor suffix (`x86_64-unknown-linux-gnu.2.28`) is the same target.
  return built === want || (PLATFORMS[key].libc === "glibc" && built.startsWith(`${want}.`)) ? "exact" : null;
}

/** Returns the reasons the proof for 1 platform falls short, or [] when it is accepted. */
function proofProblems(key, proof, { version, sourceSha256, binarySha256, release }) {
  const problems = [];
  if (!PLATFORMS[key]) return [`unknown platform ${key}`];
  if (proof?.schemaVersion !== 1 || proof.platform !== key) return ["the proof is not a schemaVersion 1 proof for this platform"];
  if (proof.binarySha256 !== binarySha256) problems.push("the proof names another binary");
  if (proof.sourceSha256 !== sourceSha256) problems.push("the proof is for other source");
  if (proof.buildProfile !== "release") problems.push("the build profile is not release");
  const kind = targetKind(key, String(proof.target ?? ""));
  if (!kind) problems.push(`built for ${proof.target}, not ${PLATFORMS[key].target}`);
  const ran = proof.checks?.version?.printed;
  if (ran !== version) problems.push(`--version printed ${JSON.stringify(ran ?? null)}, not ${version}`);
  if (release) {
    if (proof.checks?.smoke?.pass !== true) problems.push("no add, index and search run on this platform");
    const unlicensed = proof.notices?.withoutLicenseFile;
    if (!Array.isArray(unlicensed)) problems.push("no third-party notices record");
    else if (unlicensed.length) problems.push(`${unlicensed.length} crates have no license text in the notices (${unlicensed.slice(0, 3).join(", ")}${unlicensed.length > 3 ? ", ..." : ""})`);
    if (key === HARNESS_PLATFORM) {
      const harnesses = proof.checks?.harnesses ?? {};
      const absent = HARNESSES.filter(name => !harnesses[name]);
      if (absent.length) problems.push(`no harness results for ${absent.join(", ")}`);
      for (const name of HARNESSES.filter(name => harnesses[name])) {
        const { cases = 0, equal = 0, stderrOnly = 0 } = harnesses[name];
        if (!(cases > 0) || equal + stderrOnly !== cases) problems.push(`harness ${name}: ${equal} of ${cases} equal, ${stderrOnly} differing on stderr only`);
      }
    }
  }
  return problems;
}

module.exports = { PLATFORMS, HARNESSES, HARNESS_PLATFORM, targetKind, proofProblems };
