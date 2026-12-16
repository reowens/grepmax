#!/usr/bin/env bash
set -euo pipefail

# Standalone sync reads Cargo. During `npm version`, npm has already written
# the requested version to package.json. Apply that request to Cargo first.
node <<'NODE'
const fs = require("node:fs");
const manifest = "crates/gmaxd/Cargo.toml";
const lock = "crates/gmaxd/Cargo.lock";
const plugin = "plugins/grepmax/.claude-plugin/plugin.json";
const marketplace = ".claude-plugin/marketplace.json";
const read = file => fs.readFileSync(file, "utf8");
const pkg = JSON.parse(read("package.json"));
const metadata = JSON.parse(read(plugin));
const catalog = JSON.parse(read(marketplace));

// Match only the gmaxd package header in each file. Preserve dependency
// versions, comments and the locked resolution without invoking Cargo.
function packageVersion(file, header) {
  const text = read(file);
  const matches = [...text.matchAll(header)];
  if (matches.length !== 1) throw new Error(`Expected one gmaxd package in ${file}`);
  const [entry, version] = matches[0];
  return {
    version,
    update(next) {
      if (version !== next) fs.writeFileSync(file, text.replace(entry, entry.replace(version, next)));
    },
  };
}
const cargo = packageVersion(manifest, /^\[package\]\r?\nname = "gmaxd"\r?\nversion = "([^"]+)"/gm);
const locked = packageVersion(lock, /^\[\[package\]\]\r?\nname = "gmaxd"\r?\nversion = "([^"]+)"/gm);
const bump = process.env.npm_lifecycle_event === "version";
const version = bump ? pkg.version : cargo.version;
if (bump && process.env.npm_old_version && process.env.npm_old_version !== cargo.version) {
  throw new Error("Cargo and npm versions differ. Sync from Cargo before requesting a version bump.");
}
if (!/^\d+\.\d+\.\d+([-+][0-9A-Za-z.+-]+)?$/.test(version)) throw new Error(`Invalid gmaxd version: ${version}`);
const entry = catalog.plugins.find(p => p.name === "grepmax");
if (!entry) throw new Error("Missing grepmax marketplace entry");
pkg.version = version;
metadata.version = version;
entry.version = version;
cargo.update(version);
locked.update(version);
for (const [file, value] of [["package.json", pkg], [plugin, metadata], [marketplace, catalog]]) {
  fs.writeFileSync(file, JSON.stringify(value, null, 2) + "\n");
}
console.log(`Synced gmaxd, npm package and plugins to v${version}`);
NODE

npx biome format --write \
  package.json \
  plugins/grepmax/.claude-plugin/plugin.json \
  .claude-plugin/marketplace.json
