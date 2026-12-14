#!/usr/bin/env node
// postbuild: copies the native binary manifest that pack-platforms.mjs wrote
// (npm/manifest.json) to dist/vendor/gmaxd/, where the launcher reads it.
// With no manifest the build carries none and `gmax` runs Node's CLI.
// --required refuses a build whose manifest is missing, is for another
// version or lacks a platform (a release ships all of them together).
//
//   node scripts/prepare-gmaxd-manifest.cjs [<manifest>] [--required]
const fs = require("node:fs");
const path = require("node:path");

const PLATFORMS = ["darwin-arm64", "linux-x64-gnu", "linux-arm64-gnu", "linux-x64-musl", "linux-arm64-musl", "win32-x64-msvc", "win32-arm64-msvc"];
const root = path.resolve(__dirname, "..");
const args = process.argv.slice(2);
const required = args.includes("--required");
const source = path.resolve(args.find((a) => !a.startsWith("--")) ?? path.join(root, "npm", "manifest.json"));
const target = path.join(root, "dist", "vendor", "gmaxd", "manifest.json");

function refuse(message) {
  console.error(`prepare-gmaxd-manifest: ${message}`);
  process.exit(1);
}

fs.rmSync(target, { force: true });
if (!fs.existsSync(source)) {
  if (required) refuse(`${source} is missing; run scripts/pack-platforms.mjs first`);
  process.exit(0);
}
const { name, version } = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8"));
const manifest = JSON.parse(fs.readFileSync(source, "utf8"));
if (manifest.schemaVersion !== 1) refuse(`${source} has schemaVersion ${manifest.schemaVersion}, not 1`);
if (manifest.version !== version) refuse(`${source} is for ${manifest.version}, not ${version}`);
for (const [key, entry] of Object.entries(manifest.binaries ?? {})) {
  if (!PLATFORMS.includes(key)) refuse(`${source} names an unknown platform ${key}`);
  if (entry.package !== `${name}-${key}` || !/^[0-9a-f]{64}$/.test(entry.sha256) || !(entry.size > 0) || !entry.file) {
    refuse(`${source} has an incomplete entry for ${key}`);
  }
}
const missing = PLATFORMS.filter((key) => !manifest.binaries?.[key]);
if (required && missing.length) refuse(`${source} lacks ${missing.join(", ")}`);
fs.mkdirSync(path.dirname(target), { recursive: true });
fs.copyFileSync(source, target);
