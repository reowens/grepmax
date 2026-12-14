#!/usr/bin/env node
// Writes the per-platform npm packages for the native gmax binary, the way
// LanceDB ships its native module: 1 package per target, each declaring
// `os`, `cpu` and on Linux `libc`, holding only `gmaxd` (`gmaxd.exe` on
// Windows). The main package lists them in `optionalDependencies` at its own
// exact version. Also writes `manifest.json` (size and SHA-256 per target),
// which `postbuild` copies to `dist/vendor/gmaxd/` for the launcher.
//
// Takes binaries already built: <binaries>/<platform>/gmaxd[.exe]. It never
// builds and never publishes.
//
//   node scripts/pack-platforms.mjs --binaries <dir> [--out npm] [--require-all]
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

export const PLATFORMS = {
  "darwin-arm64": { os: "darwin", cpu: "arm64", target: "aarch64-apple-darwin", file: "gmaxd" },
  "linux-x64-gnu": { os: "linux", cpu: "x64", libc: "glibc", target: "x86_64-unknown-linux-gnu", file: "gmaxd" },
  "linux-arm64-gnu": { os: "linux", cpu: "arm64", libc: "glibc", target: "aarch64-unknown-linux-gnu", file: "gmaxd" },
  "linux-x64-musl": { os: "linux", cpu: "x64", libc: "musl", target: "x86_64-unknown-linux-musl", file: "gmaxd" },
  "linux-arm64-musl": { os: "linux", cpu: "arm64", libc: "musl", target: "aarch64-unknown-linux-musl", file: "gmaxd" },
  "win32-x64-msvc": { os: "win32", cpu: "x64", target: "x86_64-pc-windows-msvc", file: "gmaxd.exe" },
  "win32-arm64-msvc": { os: "win32", cpu: "arm64", target: "aarch64-pc-windows-msvc", file: "gmaxd.exe" },
};

export const packageName = (main, key) => `${main}-${key}`;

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

function sha256(file) {
  const hash = crypto.createHash("sha256");
  const fd = fs.openSync(file, "r");
  try {
    const buf = Buffer.allocUnsafe(1 << 22);
    for (let n = fs.readSync(fd, buf, 0, buf.length, null); n > 0; n = fs.readSync(fd, buf, 0, buf.length, null)) hash.update(buf.subarray(0, n));
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest("hex");
}

/** Writes the platform packages and the manifest; returns the manifest. Throws on any refusal. */
export function pack({ root = ROOT, binaries, out, requireAll = false }) {
  const main = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8"));
  const found = Object.keys(PLATFORMS).filter((key) => fs.existsSync(path.join(binaries, key, PLATFORMS[key].file)));
  if (!found.length) throw new Error(`no binaries under ${binaries}: expected <platform>/gmaxd for one of ${Object.keys(PLATFORMS).join(", ")}`);
  const missing = Object.keys(PLATFORMS).filter((key) => !found.includes(key));
  if (requireAll && missing.length) throw new Error(`a release needs every platform; missing ${missing.join(", ")}`);
  const unknown = fs.readdirSync(binaries).filter((name) => !PLATFORMS[name]);
  if (unknown.length) throw new Error(`unknown platform folders under ${binaries}: ${unknown.join(", ")}`);
  for (const key of Object.keys(PLATFORMS)) {
    const name = packageName(main.name, key);
    if (main.optionalDependencies?.[name] !== main.version) {
      throw new Error(`package.json optionalDependencies must pin ${name} to ${main.version}`);
    }
  }
  const manifest = { schemaVersion: 1, version: main.version, binaries: {} };
  for (const key of found) {
    const spec = PLATFORMS[key];
    const source = path.join(binaries, key, spec.file);
    const bad = formatError(key, readHead(source));
    if (bad) throw new Error(`${source} ${bad}`);
    const name = packageName(main.name, key);
    const dir = path.join(out, key);
    fs.rmSync(dir, { recursive: true, force: true });
    fs.mkdirSync(dir, { recursive: true });
    const binary = path.join(dir, spec.file);
    fs.copyFileSync(source, binary);
    fs.chmodSync(binary, 0o755);
    fs.copyFileSync(path.join(root, "LICENSE"), path.join(dir, "LICENSE"));
    const pkg = {
      name,
      version: main.version,
      description: `The native gmax binary for ${key}. Installed by ${main.name}; not used on its own.`,
      os: [spec.os],
      cpu: [spec.cpu],
      ...(spec.libc ? { libc: [spec.libc] } : {}),
      files: [spec.file, "LICENSE"],
      license: main.license,
      repository: main.repository,
    };
    fs.writeFileSync(path.join(dir, "package.json"), `${JSON.stringify(pkg, null, 2)}\n`);
    manifest.binaries[key] = { package: name, file: spec.file, target: spec.target, size: fs.statSync(binary).size, sha256: sha256(binary) };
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
      console.log(`${entry.package}@${manifest.version}  ${entry.size} bytes  sha256 ${entry.sha256}  ${path.join(opts.out, key)}`);
    }
    console.log(`manifest: ${path.join(opts.out, "manifest.json")}`);
    if (missing.length) console.log(`not packed (no binary): ${missing.join(", ")}`);
  } catch (err) {
    console.error(`pack-platforms: ${err.message}`);
    process.exit(1);
  }
}
