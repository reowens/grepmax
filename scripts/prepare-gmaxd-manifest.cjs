#!/usr/bin/env node
// postbuild: copies the native binary manifest that pack-platforms.mjs or
// assemble-gmaxd.mjs wrote (npm/manifest.json), and the acceptance.json
// beside it when there is one, to dist/vendor/gmaxd/ for release
// reconciliation. The installer checks each downloaded inventory against this copy.
// --required (the release route) refuses a build whose manifest is missing,
// is for another version or other source, lacks a platform, or whose
// acceptance does not meet the release rules (gmaxd-acceptance.cjs) for the
// binary each entry names.
//
//   node scripts/prepare-gmaxd-manifest.cjs [<manifest>] [--required]
const fs = require("node:fs");
const path = require("node:path");
const { gmaxdSourceDigest } = require("./bounded-source-digest.cjs");
const { PLATFORMS, proofProblems, targetKind } = require("./gmaxd-acceptance.cjs");

const root = path.resolve(__dirname, "..");
const args = process.argv.slice(2);
const required = args.includes("--required");
const source = path.resolve(args.find((a) => !a.startsWith("--")) ?? path.join(root, "npm", "manifest.json"));
const proofSource = path.join(path.dirname(source), "acceptance.json");
const targetDir = path.join(root, "dist", "vendor", "gmaxd");

function refuse(message) {
  console.error(`prepare-gmaxd-manifest: ${message}`);
  process.exit(1);
}

for (const name of ["manifest.json", "acceptance.json"]) fs.rmSync(path.join(targetDir, name), { force: true });
if (!fs.existsSync(source)) {
  if (required) refuse(`${source} is missing; run scripts/assemble-gmaxd.mjs first`);
  process.exit(0);
}
const { version } = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8"));
const manifest = JSON.parse(fs.readFileSync(source, "utf8"));
if (manifest.schemaVersion !== 1) refuse(`${source} has schemaVersion ${manifest.schemaVersion}, not 1`);
if (manifest.version !== version) refuse(`${source} is for ${manifest.version}, not ${version}`);
for (const [key, entry] of Object.entries(manifest.binaries ?? {})) {
  if (!PLATFORMS[key]) refuse(`${source} names an unknown platform ${key}`);
  if (!/^[0-9a-f]{64}$/.test(entry.sha256) || !(entry.size > 0) || entry.file !== "bin/gmaxd" ||
      !/^[0-9a-f]{64}$/.test(entry.assetsSha256) || !targetKind(key, entry.target)) {
    refuse(`${source} has an incomplete entry for ${key}`);
  }
}
const missing = Object.keys(PLATFORMS).filter((key) => !manifest.binaries?.[key]);
if (required && missing.length) refuse(`${source} lacks ${missing.join(", ")}`);
const hasCrate = fs.existsSync(path.join(root, "crates", "gmaxd", "Cargo.toml"));
if (required || (manifest.sourceSha256 && hasCrate)) {
  if (!hasCrate) refuse("crates/gmaxd is missing, so the source digest cannot be checked");
  const digest = gmaxdSourceDigest(root);
  if (manifest.sourceSha256 !== digest) {
    const line = `${source} was built from source ${manifest.sourceSha256 ?? "(none named)"}, not this tree's ${digest}`;
    if (required) refuse(line);
    // A development build after a crate edit: omit the stale manifest.
    console.error(`prepare-gmaxd-manifest: ${line}; the build carries no manifest`);
    process.exit(0);
  }
}
const hasProof = fs.existsSync(proofSource);
if (required) {
  if (!hasProof) refuse(`${proofSource} is missing`);
  const proof = JSON.parse(fs.readFileSync(proofSource, "utf8"));
  if (proof.schemaVersion !== 1 || proof.version !== version || proof.sourceSha256 !== manifest.sourceSha256) {
    refuse(`${proofSource} is not the acceptance for this manifest`);
  }
  for (const [key, entry] of Object.entries(manifest.binaries)) {
    if (proof.platforms?.[key]?.target !== entry.target) refuse(`${key} target differs from its proof`);
  }
  const problems = Object.entries(manifest.binaries).flatMap(([key, entry]) =>
    proofProblems(key, proof.platforms?.[key], { version, sourceSha256: manifest.sourceSha256, binarySha256: entry.sha256, release: true })
      .map((problem) => `${key}: ${problem}`));
  if (problems.length) refuse(`the release rules refuse ${proofSource}:\n  ${problems.join("\n  ")}`);
  if (proof.release !== true) refuse(`${proofSource} was not assembled with --release`);
}
fs.mkdirSync(targetDir, { recursive: true });
fs.copyFileSync(source, path.join(targetDir, "manifest.json"));
if (hasProof) fs.copyFileSync(proofSource, path.join(targetDir, "acceptance.json"));
