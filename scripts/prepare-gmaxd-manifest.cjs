#!/usr/bin/env node
// postbuild: copies the native binary manifest that assemble-gmaxd.mjs wrote
// (npm/manifest.json) to dist/vendor/gmaxd/. The installer checks each
// downloaded inventory against this copy. --required (the release route)
// refuses a missing or incomplete manifest, or one for another version.
//
//   node scripts/prepare-gmaxd-manifest.cjs [<manifest>] [--required]
const fs = require("node:fs");
const path = require("node:path");
const { PLATFORMS, targetKind } = require("./gmaxd-acceptance.cjs");

const root = path.resolve(__dirname, "..");
const args = process.argv.slice(2);
const required = args.includes("--required");
const source = path.resolve(args.find((a) => !a.startsWith("--")) ?? path.join(root, "npm", "manifest.json"));
const targetDir = path.join(root, "dist", "vendor", "gmaxd");

function refuse(message) {
  console.error(`prepare-gmaxd-manifest: ${message}`);
  process.exit(1);
}

fs.rmSync(path.join(targetDir, "manifest.json"), { force: true });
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
fs.mkdirSync(targetDir, { recursive: true });
fs.copyFileSync(source, path.join(targetDir, "manifest.json"));
