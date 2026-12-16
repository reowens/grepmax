#!/usr/bin/env node
// Assemble a native payload tree for each GitHub download. Only the
// aggregate manifest and checksums go in the single grepmax npm package.
// Takes binaries already built: <binaries>/<platform>/gmaxd[.exe]. It never
// builds and never publishes. A release packs through assemble-gmaxd.mjs,
// which checks each platform's proof first and adds the source digest and
// each binary's THIRD-PARTY-NOTICES.txt.
//
//   node scripts/pack-platforms.mjs --binaries <dir> [--out npm] [--require-all]
import os from "node:os";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

const require = createRequire(import.meta.url);
export const { PLATFORMS } = require("./gmaxd-acceptance.cjs");
const { targetKind } = require("./gmaxd-acceptance.cjs");
const { gmaxdSourceDigest } = require("./bounded-source-digest.cjs");
const { MANIFEST, EXECUTABLE, hashFile, regularFile, comparePaths } = require("./gmax-assets.cjs");


// The executable format each target must be: ELF machine 0x3e (x86-64) or
// 0xb7 (AArch64), Mach-O 64-bit arm64, or a PE file.
function formatError(key, head) {
  const { os, cpu } = PLATFORMS[key];
  if (os === "linux") {
    if (head.readUInt32BE(0) !== 0x7f454c46) return "is not an ELF file";
    const machine = head.readUInt16LE(18);
    if (machine !== (cpu === "x64" ? 0x3e : 0xb7)) return `is an ELF file for machine 0x${machine.toString(16)}, not ${cpu}`;
  } else if (os === "darwin") {
    if (head.readUInt32LE(0) !== 0xfeedfacf || head.readUInt32LE(4) !== 0x0100000c) return "is not a 64-bit arm64 Mach-O file";
  } else if (head.toString("latin1", 0, 2) !== "MZ") {
    return "is not a PE file";
  }
  return null;
}

function readHead(file) {
  const fd = fs.openSync(file, "r");
  try {
    const head = Buffer.alloc(64);
    fs.readSync(fd, head, 0, 64, 0);
    return head;
  } finally {
    fs.closeSync(fd);
  }
}

// Only immutable distribution inputs. Never walk a working MLX environment,
// models directory or a developer's plugin installation.
const sharedFiles = [
  "grammars/tree-sitter-swift.wasm", "grammars/LICENSE-tree-sitter-swift",
  ".claude-plugin/marketplace.json", "plugins/grepmax/.claude-plugin/plugin.json",
  "plugins/grepmax/hooks.json", "plugins/grepmax/agents/semantic-explore.md",
  "plugins/grepmax/skills/grepmax/SKILL.md",
  ...["add", "doctor", "reindex", "status"].map(name => `plugins/grepmax/commands/gmax-${name}.md`),
];
const mlxFiles = ["gemma-contract.json", "gemma/pyproject.toml", "gemma/uv.lock",
  "gemma_backend.py", "prepare_gemma.py", "pyproject.toml", "server.py", "uv.lock"];

function payload({ root, dir, key, source, sourceSha256, target, main, notice, helpers }) {
  const spec = PLATFORMS[key];
  const files = [];
  function copy(base, relative, name = relative, executable = false) {
    const from = regularFile(base, relative);
    const to = path.join(dir, name);
    fs.mkdirSync(path.dirname(to), { recursive: true });
    fs.copyFileSync(from, to, fs.constants.COPYFILE_EXCL);
    fs.chmodSync(to, executable ? 0o755 : 0o644);
    const record = { path: name, size: fs.statSync(to).size, sha256: hashFile(to), executable };
    files.push(record);
    return record;
  }
  const binary = copy(path.dirname(source), spec.file, EXECUTABLE, true);
  copy(root, "LICENSE");
  copy(root, "NOTICE", "notices/NOTICE");
  if (notice) copy(path.dirname(notice), path.basename(notice), "THIRD-PARTY-NOTICES.txt");
  for (const file of sharedFiles) copy(root, file);
  const assets = { grammars: "grammars", plugins: "plugins", marketplace: ".claude-plugin", notices: "notices" };
  if (spec.os === "darwin") {
    assets.mlx = "mlx-embed-server";
    for (const file of mlxFiles) copy(root, assets.mlx + "/" + file);
  }

  let onnx;
  if (spec.libc === "musl") {
    onnx = { kind: "system", soname: "libonnxruntime.so.1", minimumVersion: "1.30" };
  } else {
    const pins = JSON.parse(fs.readFileSync(regularFile(root, "licenses/onnxruntime/pins.json"), "utf8"));
    const ort = fs.realpathSync(path.join(root, "node_modules/onnxruntime-node"));
    const pkg = JSON.parse(fs.readFileSync(regularFile(ort, "package.json"), "utf8"));
    if (pkg.name !== "onnxruntime-node" || pkg.version !== pins.version || main.devDependencies?.[pkg.name] !== pins.version)
      throw new Error("ONNX Runtime version differs from the native library pins");
    const library = spec.os === "darwin" ? "libonnxruntime.1.dylib" : "libonnxruntime.so.1";
    const record = copy(ort, `bin/napi-v6/${spec.os}/${spec.cpu}/${library}`, "lib/" + library);
    if (record.sha256 !== pins.sha256[key]) throw new Error(`ONNX Runtime checksum mismatch for ${key}`);
    for (const file of ["LICENSE", "ThirdPartyNotices.txt", "pins.json"])
      copy(root, "licenses/onnxruntime/" + file, "notices/onnxruntime/" + file);
    onnx = { kind: "bundled", path: record.path, version: pins.version };
  }

  const helper = { "darwin-arm64": "darwin-arm64", "linux-x64-gnu": "linux-x64" }[key];
  let maintenance = { kind: "unavailable", reason: helper ? "no-qualified-artifacts" : "unsupported-target" };
  if (helpers && helper) {
    const directory = "dist/vendor/maintenance";
    for (const name of ["manifest.json", "acceptance.json", "THIRD-PARTY-NOTICES.txt", "gmax-bounded-maintenance-" + helper])
      copy(helpers, name, directory + "/" + name, name.startsWith("gmax-bounded-"));
    maintenance = { kind: "qualified", directory };
  }
  const data = { schemaVersion: 1, version: main.version, platform: key, target, sourceSha256,
    executable: EXECUTABLE, files: files.sort(comparePaths), onnx, maintenance, assets };
  const file = path.join(dir, MANIFEST);
  fs.writeFileSync(file, JSON.stringify(data, null, 2) + "\n");
  return { binary, assetsSha256: hashFile(file) };
}

export function pack(options) {
  const { root = ROOT, maintenanceDir = path.join(root, "lance-maintenance/artifacts") } = options;
  const needsHelper = ["linux-x64-gnu", "darwin-arm64"].some(key =>
    fs.existsSync(path.join(options.binaries, key, PLATFORMS[key].file)));
  if (!needsHelper) return packVerified(options);
  // Reuse the existing source, capability, fault-recovery and binary checks.
  if (!fs.existsSync(path.join(maintenanceDir, "manifest.json"))) {
    if (options.maintenanceDir) throw new Error(`Missing maintenance manifest in ${maintenanceDir}`);
    return packVerified(options);
  }
  const helpers = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-assets-"));
  try {
    execFileSync(process.execPath, [path.join(root, "scripts/prepare-bounded-runtime.cjs"), maintenanceDir, helpers, "--required"]);
    return packVerified(options, helpers);
  } finally {
    fs.rmSync(helpers, { recursive: true, force: true });
  }
}

function packVerified({ root = ROOT, binaries, out, requireAll = false, sourceSha256 = gmaxdSourceDigest(root), notices = {}, proofs = {} }, helpers) {
  const main = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8"));
  const found = Object.keys(PLATFORMS).filter((key) => fs.existsSync(path.join(binaries, key, PLATFORMS[key].file)));
  if (!found.length) throw new Error(`no binaries under ${binaries}: expected <platform>/gmaxd for one of ${Object.keys(PLATFORMS).join(", ")}`);
  const missing = Object.keys(PLATFORMS).filter((key) => !found.includes(key));
  if (requireAll && missing.length) throw new Error(`a release needs every platform; missing ${missing.join(", ")}`);
  const unknown = fs.readdirSync(binaries).filter((name) => !PLATFORMS[name]);
  if (unknown.length) throw new Error(`unknown platform folders under ${binaries}: ${unknown.join(", ")}`);
  const manifest = { schemaVersion: 1, version: main.version, sourceSha256, binaries: {} };
  for (const key of found) {
    const spec = PLATFORMS[key];
    const source = regularFile(binaries, key + "/" + spec.file);
    const bad = formatError(key, readHead(source));
    if (bad) throw new Error(`${source} ${bad}`);
    const dir = path.join(out, key);
    fs.rmSync(dir, { recursive: true, force: true });
    fs.mkdirSync(dir, { recursive: true });
    const target = proofs[key]?.target ?? spec.target;
    if (!targetKind(key, target)) throw new Error(`Wrong target for ${key}: ${target}`);
    const { binary, assetsSha256 } = payload({ root, dir, key, source, sourceSha256, target, main, notice: notices[key], helpers });
    if (proofs[key] && binary.sha256 !== proofs[key].binarySha256) throw new Error(`Binary changed while packing ${key}`);
    manifest.binaries[key] = { file: EXECUTABLE, target, size: binary.size, sha256: binary.sha256, assetsSha256 };
  }
  fs.mkdirSync(out, { recursive: true });
  fs.writeFileSync(path.join(out, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`);
  return { manifest, missing };
}

function parseArgs(argv) {
  const opts = { out: path.join(ROOT, "npm"), requireAll: false };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--binaries") opts.binaries = path.resolve(argv[++i] ?? "");
    else if (arg === "--out") opts.out = path.resolve(argv[++i] ?? "");
    else if (arg === "--require-all") opts.requireAll = true;
    else throw new Error(`unknown argument ${arg}`);
  }
  if (!opts.binaries) throw new Error("usage: pack-platforms.mjs --binaries <dir> [--out <dir>] [--require-all]");
  return opts;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const opts = parseArgs(process.argv.slice(2));
    const { manifest, missing } = pack(opts);
    for (const [key, entry] of Object.entries(manifest.binaries)) {
      console.log(`${key}@${manifest.version}  ${entry.size} bytes  sha256 ${entry.sha256}  ${path.join(opts.out, key)}`);
    }
    console.log(`manifest: ${path.join(opts.out, "manifest.json")}`);
    if (missing.length) console.log(`not packed (no binary): ${missing.join(", ")}`);
  } catch (err) {
    console.error(`pack-platforms: ${err.message}`);
    process.exit(1);
  }
}
