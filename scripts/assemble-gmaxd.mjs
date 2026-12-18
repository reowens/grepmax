#!/usr/bin/env node
// Assembles the native gmax binaries from 1 folder per platform
// (scripts/stage-gmaxd.cjs writes them). It needs every release platform,
// packs them (pack-platforms.mjs) and writes:
//
//   <out>/<platform>/            one GitHub payload with gmax-assets.json
//                                and its complete target payload
//   <out>/manifest.json          version, size and SHA-256 of each binary
//
//   node scripts/assemble-gmaxd.mjs --results <dir> [--out npm] [--maintenance <dir>]
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { PLATFORMS, pack } from "./pack-platforms.mjs";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

export function assemble({ root = ROOT, results, out, maintenanceDir }) {
  const notices = {};
  const problems = [];
  for (const key of Object.keys(PLATFORMS)) {
    const dir = path.join(results, key);
    notices[key] = path.join(dir, "THIRD-PARTY-NOTICES.txt");
    for (const file of [path.join(dir, PLATFORMS[key].file), notices[key]]) {
      if (!fs.lstatSync(file, { throwIfNoEntry: false })?.isFile()) problems.push(`${key}: no ${path.basename(file)}`);
    }
  }
  if (problems.length) throw new Error(`refused:\n  ${problems.join("\n  ")}`);
  return pack({ root, binaries: results, out, requireAll: true, notices, maintenanceDir });
}

function parseArgs(argv) {
  const opts = { out: path.join(ROOT, "npm") };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--results") opts.results = path.resolve(argv[++i] ?? "");
    else if (arg === "--maintenance") opts.maintenanceDir = path.resolve(argv[++i] ?? "");
    else if (arg === "--out") opts.out = path.resolve(argv[++i] ?? "");
    else throw new Error(`unknown argument ${arg}`);
  }
  if (!opts.results) throw new Error("usage: assemble-gmaxd.mjs --results <dir> [--out <dir>] [--maintenance <dir>]");
  return opts;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const opts = parseArgs(process.argv.slice(2));
    const { manifest } = assemble(opts);
    for (const [key, entry] of Object.entries(manifest.binaries)) {
      console.log(`${key}@${manifest.version}  ${entry.target}  ${entry.size} bytes`);
    }
    console.log(`manifest: ${opts.out}`);
  } catch (err) {
    console.error(`assemble-gmaxd: ${err.message}`);
    process.exit(1);
  }
}
