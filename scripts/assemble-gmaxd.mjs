#!/usr/bin/env node
// Assembles the native gmax binaries for npm from 1 result folder per
// platform (scripts/stage-gmaxd.cjs writes them), as
// assemble-bounded-runtime.cjs assembles the maintenance helper. It refuses
// any platform built from other source than this tree's crates/gmaxd, whose
// proof does not name its binary, or whose `--version` did not print this
// package's version, then packs (pack-platforms.mjs) and writes:
//
//   <out>/<platform>/            one GitHub payload with gmax-assets.json
//                                and its complete target payload
//   <out>/manifest.json          version, source digest, size and SHA-256
//   <out>/acceptance.json        each platform's proof
//
// --release applies the release rules (gmaxd-acceptance.cjs: exact targets,
// a run on each platform, the harnesses, license texts) and implies
// --require-all (all 5 platforms). Every refusal is printed before it exits.
//
//   node scripts/assemble-gmaxd.mjs --results <dir> [--out npm] [--maintenance <dir>] [--require-all] [--release]
import crypto from "node:crypto";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { PLATFORMS, pack } from "./pack-platforms.mjs";

const require = createRequire(import.meta.url);
const { gmaxdSourceDigest } = require("./bounded-source-digest.cjs");
const { proofProblems } = require("./gmaxd-acceptance.cjs");
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function sha256(file) {
  const hash = crypto.createHash("sha256");
  const fd = fs.openSync(file, "r");
  try {
    const buf = Buffer.allocUnsafe(1 << 22);
    for (let n; (n = fs.readSync(fd, buf, 0, buf.length, null)) > 0;) hash.update(buf.subarray(0, n));
  } finally { fs.closeSync(fd); }
  return hash.digest("hex");
}

function readJson(file, maximum) {
  const stat = fs.lstatSync(file, { throwIfNoEntry: false });
  if (!stat?.isFile() || stat.size > maximum) return null;
  return JSON.parse(fs.readFileSync(file, "utf8"));
}

export function assemble({ root = ROOT, results, out, requireAll = false, release = false, maintenanceDir }) {
  const { version } = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8"));
  const sourceSha256 = gmaxdSourceDigest(root);
  const problems = [];
  const proofs = {};
  const notices = {};
  const present = Object.keys(PLATFORMS).filter(key => fs.existsSync(path.join(results, key)));
  const missing = Object.keys(PLATFORMS).filter(key => !present.includes(key));
  if ((requireAll || release) && missing.length) problems.push(`a release needs every platform; missing ${missing.join(", ")}`);
  for (const key of present) {
    const dir = path.join(results, key);
    const binary = path.join(dir, PLATFORMS[key].file);
    const proof = readJson(path.join(dir, "acceptance.json"), 1024 ** 2);
    const notice = path.join(dir, "THIRD-PARTY-NOTICES.txt");
    if (!fs.lstatSync(binary, { throwIfNoEntry: false })?.isFile()) { problems.push(`${key}: no ${PLATFORMS[key].file}`); continue; }
    if (!proof) { problems.push(`${key}: no acceptance.json`); continue; }
    if (!fs.lstatSync(notice, { throwIfNoEntry: false })?.isFile()) problems.push(`${key}: no THIRD-PARTY-NOTICES.txt`);
    for (const problem of proofProblems(key, proof, { version, sourceSha256, binarySha256: sha256(binary), release })) {
      problems.push(`${key}: ${problem}`);
    }
    proofs[key] = proof;
    notices[key] = notice;
  }
  if (problems.length) {
    const err = new Error(`refused:\n  ${problems.join("\n  ")}`);
    err.problems = problems;
    throw err;
  }
  const { manifest } = pack({ root, binaries: results, out, requireAll: requireAll || release, sourceSha256, notices, proofs, maintenanceDir });
  const acceptance = { schemaVersion: 1, version, sourceSha256, release, platforms: proofs };
  fs.writeFileSync(path.join(out, "acceptance.json"), `${JSON.stringify(acceptance, null, 2)}\n`);
  return { manifest, acceptance, missing };
}

function parseArgs(argv) {
  const opts = { out: path.join(ROOT, "npm"), requireAll: false, release: false };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--results") opts.results = path.resolve(argv[++i] ?? "");
    else if (arg === "--maintenance") opts.maintenanceDir = path.resolve(argv[++i] ?? "");
    else if (arg === "--out") opts.out = path.resolve(argv[++i] ?? "");
    else if (arg === "--require-all") opts.requireAll = true;
    else if (arg === "--release") opts.release = true;
    else throw new Error(`unknown argument ${arg}`);
  }
  if (!opts.results) throw new Error("usage: assemble-gmaxd.mjs --results <dir> [--out <dir>] [--maintenance <dir>] [--require-all] [--release]");
  return opts;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const opts = parseArgs(process.argv.slice(2));
    const { manifest, acceptance, missing } = assemble(opts);
    console.log(`source ${manifest.sourceSha256}`);
    for (const [key, entry] of Object.entries(manifest.binaries)) {
      console.log(`${key}@${manifest.version}  ${acceptance.platforms[key].target}  ${entry.size} bytes  sha256 ${entry.sha256}`);
    }
    console.log(`manifest and acceptance: ${opts.out}${opts.release ? " (release rules)" : ""}`);
    if (missing.length) console.log(`not packed (no result): ${missing.join(", ")}`);
  } catch (err) {
    console.error(`assemble-gmaxd: ${err.message}`);
    process.exit(1);
  }
}
