#!/usr/bin/env node
// The portable entry ships with the wrapper. Only metadata for the GitHub
// downloads belongs in dist. Never copy an installed native tree into npm.
const fs = require("node:fs");
const path = require("node:path");
const { archiveName } = require("./native-download.cjs");
const { PLATFORMS } = require("./gmaxd-acceptance.cjs");
const root = path.resolve(__dirname, "..");

function prepare(dist = path.join(root, "dist"), downloads) {
  fs.mkdirSync(dist, { recursive: true });
  const entry = path.join(dist, "gmax");
  fs.rmSync(entry, { force: true });
  fs.copyFileSync(path.join(__dirname, "gmax"), entry);
  fs.chmodSync(entry, 0o755);
  const dir = path.join(dist, "vendor/gmaxd");
  const output = path.join(dir, "downloads.json");
  fs.rmSync(output, { force: true });
  if (!downloads) return;
  const pkg = JSON.parse(fs.readFileSync(path.join(root, "package.json")));
  const manifest = JSON.parse(fs.readFileSync(path.join(dir, "manifest.json")));
  if (manifest.version !== pkg.version || Object.keys(downloads).length !== Object.keys(PLATFORMS).length)
    throw Error("Expected the complete download table for this release");
  for (const key of Object.keys(PLATFORMS)) {
    const item = downloads[key];
    if (!manifest.binaries[key] || item?.archive !== archiveName(pkg.version, key) ||
        !Number.isSafeInteger(item.size) || item.size <= 0 || !/^[0-9a-f]{64}$/.test(item.sha256))
      throw Error(`Invalid download record for ${key}`);
  }
  fs.writeFileSync(output, JSON.stringify(downloads, null, 2) + "\n");
}

module.exports = { prepare };
if (require.main === module) {
  const file = process.argv[2];
  prepare(undefined, file ? JSON.parse(fs.readFileSync(file)) : undefined);
}
