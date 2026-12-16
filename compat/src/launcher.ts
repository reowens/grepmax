#!/usr/bin/env node
// `gmax` on PATH. Runs the native binary from this platform's package
// (`grepmax-<platform>`, an optional dependency) when it is installed and
// matches the manifest written at pack time; otherwise prints 1 line on
// stderr naming what is missing and how to install it, and exits 1. On Linux
// and macOS `scripts/postinstall.js` replaces this file with a link to the
// binary, so most calls never start Node.
import { type ChildProcess, spawn, spawnSync } from "node:child_process";
import * as crypto from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import { nativeCli } from "./lib/utils/native-cli";

export interface ManifestEntry {
  package: string;
  file: string;
  target: string;
  assetsSha256?: string;
  size: number;
  sha256: string;
}

export interface Manifest {
  schemaVersion: 1;
  sourceSha256?: string;
  version: string;
  binaries: Record<string, ManifestEntry>;
}

/** What the install check or an earlier launch found for 1 binary file. */
export interface Stamp {
  assetsSha256?: string;
  file: string;
  dev: number;
  ino: number;
  size: number;
  mtimeMs: number;
  ctimeMs: number;
  sha256: string;
  ok: boolean;
  reason?: string;
}

export type Resolution =
  | { kind: "native"; key: string; binary: string }
  | { kind: "unavailable"; reason: string };

export const MANIFEST_PATH = path.join(
  "dist",
  "vendor",
  "gmaxd",
  "manifest.json",
);
export const STAMP_PATH = path.join("dist", "vendor", "gmaxd", "verified.json");

/** The C library on Linux, read as LanceDB's loader reads it. */
export function isMusl(
  readLdd: () => string = () => fs.readFileSync("/usr/bin/ldd", "utf8"),
  report: () =>
    | { header?: { glibcVersionRuntime?: string }; sharedObjects?: string[] }
    | undefined = () => process.report?.getReport() as never,
): boolean {
  try {
    return readLdd().includes("musl");
  } catch {}
  const r = report();
  if (r?.header?.glibcVersionRuntime) return false;
  return (r?.sharedObjects ?? []).some(
    (f) => f.includes("libc.musl-") || f.includes("ld-musl-"),
  );
}

/** The manifest key for a host, or null when no native build exists for it. */
export function platformKey(
  platform: string = process.platform,
  arch: string = process.arch,
  musl: () => boolean = isMusl,
): string | null {
  if (arch !== "x64" && arch !== "arm64") return null;
  if (platform === "darwin") return arch === "arm64" ? "darwin-arm64" : null;
  if (platform === "linux") return `linux-${arch}-${musl() ? "musl" : "gnu"}`;
  if (platform === "win32") return `win32-${arch}-msvc`;
  return null;
}

export function sha256File(file: string): string {
  const hash = crypto.createHash("sha256");
  const fd = fs.openSync(file, "r");
  try {
    const buf = Buffer.allocUnsafe(1 << 22);
    for (
      let n = fs.readSync(fd, buf, 0, buf.length, null);
      n > 0;
      n = fs.readSync(fd, buf, 0, buf.length, null)
    ) {
      hash.update(buf.subarray(0, n));
    }
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest("hex");
}

function readJson<T>(file: string): T | null {
  try {
    return JSON.parse(fs.readFileSync(file, "utf8")) as T;
  } catch {
    return null;
  }
}

function stampFor(
  file: string,
  st: fs.Stats,
  sha256: string,
  ok: boolean,
  reason?: string,
): Stamp {
  const stamp: Stamp = {
    file,
    dev: st.dev,
    ino: st.ino,
    size: st.size,
    mtimeMs: st.mtimeMs,
    ctimeMs: st.ctimeMs,
    sha256,
    ok,
  };
  if (reason) stamp.reason = reason;
  return stamp;
}

/** Whether a stamp still describes this file as it is now. */
function stampMatches(
  stamp: Stamp | null,
  file: string,
  st: fs.Stats,
  sha256: string,
): stamp is Stamp {
  return (
    !!stamp &&
    stamp.file === file &&
    stamp.dev === st.dev &&
    stamp.ino === st.ino &&
    stamp.size === st.size &&
    stamp.mtimeMs === st.mtimeMs &&
    stamp.ctimeMs === st.ctimeMs &&
    stamp.sha256 === sha256
  );
}

export function writeStamp(stampFile: string, stamp: Stamp): void {
  try {
    fs.mkdirSync(path.dirname(stampFile), { recursive: true });
    const tmp = `${stampFile}.${process.pid}`;
    fs.writeFileSync(tmp, `${JSON.stringify(stamp)}\n`);
    fs.renameSync(tmp, stampFile);
  } catch {}
}

/**
 * Checks the binary against its manifest entry (size, then SHA-256) and
 * runs `check` (its `--version`), then stamps the result. A stamp that still
 * matches the file's identity and times answers without either (the hash
 * takes about 1 s for 300 MB); any write to the file changes its ctime.
 * Returns null when the binary may run, else the reason it may not.
 */
export function verifyBinary(
  file: string,
  entry: ManifestEntry,
  stampFile: string,
  check: () => string | null = () => null,
  readOnly = false,
): string | null {
  let st: fs.Stats;
  try {
    st = fs.statSync(file);
  } catch {
    return `${file} is missing`;
  }
  if (st.size !== entry.size)
    return `${file} is ${st.size} bytes, the manifest says ${entry.size}`;
  const stamp = readJson<Stamp>(stampFile);
  if (stampMatches(stamp, file, st, entry.sha256) && stamp.assetsSha256 === entry.assetsSha256)
    return stamp.ok ? null : (stamp.reason ?? `${file} failed its check`);
  if (sha256File(file) !== entry.sha256)
    return `${file} does not match its checksum`;
  const failed = check();
  if (!readOnly) {
    const verified = stampFor(file, st, entry.sha256, !failed, failed ?? undefined);
    if (entry.assetsSha256) verified.assetsSha256 = entry.assetsSha256;
    writeStamp(stampFile, verified);
  }
  return failed;
}

/** Null when the binary prints `version` for `--version`, else what it did instead. */
export function versionError(
  binary: string,
  version: string | undefined,
  root: string,
): string | null {
  const { args, argv0 } = nativeCommand(["--version"]);
  const run = spawnSync(binary, args, {
    argv0,
    encoding: "utf8",
    timeout: 60_000,
    env: launchEnv(payloadRoot(binary, root)),
  });
  if (run.error) return `${binary} could not run: ${run.error.message}`;
  const printed = (run.stdout ?? "").trim();
  if (run.status === 0 && printed === version) return null;
  return `${binary} --version printed '${printed}' (exit ${run.status}), not ${version}`;
}

export interface ResolveOptions {
  /** The main package's folder: the one holding `package.json` and `dist`. */
  root: string;
  key?: string | null;
  /** Verify the manifest hash without writing a stamp or launching a version probe. */
  readOnly?: boolean;
  /** Rust verifies assets when used. Installation checks the entire inventory. */
  runtime?: boolean;
  resolvePackage?: (name: string, root: string) => string;
}

function resolvePackageJson(name: string, root: string): string {
  return require.resolve(`${name}/package.json`, { paths: [root] });
}

// The platform manifest is authenticated by the wrapper. Keep asset stamps
// outside the immutable payload and leave read-only invocations write-free.
function verifyPlatformAssets(
  root: string,
  dir: string,
  manifest: Manifest,
  key: string,
  readOnly: boolean,
): void {
  const entry = manifest.binaries[key];
  const { verifyAssets } = require("../scripts/gmax-assets.cjs");
  const cache = path.join(root, "dist/vendor/gmaxd/verified-assets.json");
  const saved = readJson<{ manifest: string; files: Record<string, Stamp> }>(cache);
  const previous = saved?.manifest === entry.assetsSha256 ? saved?.files : undefined;
  const stamps: Record<string, Stamp> = Object.create(null);
  let changed = false;
  verifyAssets(
    dir,
    manifest,
    key,
    (file: string, record: { path: string; sha256: string }, st: fs.Stats) => {
      // verifyBinary also checks the version and caches the executable.
      if (record.path === entry.file) return entry.sha256;
      const old = previous?.[record.path] ?? null;
      if (stampMatches(old, file, st, record.sha256)) {
        stamps[record.path] = old;
        return old.sha256;
      }
      const digest = sha256File(file);
      stamps[record.path] = stampFor(file, st, digest, true);
      changed = true;
      return digest;
    },
  );
  if (changed && !readOnly) {
    const tmp = `${cache}.${process.pid}`;
    try {
      fs.writeFileSync(tmp, JSON.stringify({ manifest: entry.assetsSha256, files: stamps }), { flag: "wx" });
      fs.renameSync(tmp, cache);
    } catch {
      // Read-only installations can always verify again.
    }
  }
}

/** Where `gmax` should run: the verified native binary, or why it cannot. */
export function resolveNative(opts: ResolveOptions): Resolution {
  const { root } = opts;
  const key = opts.key === undefined ? platformKey() : opts.key;
  if (!key)
    return {
      kind: "unavailable",
      reason: `no native gmax is built for ${process.platform}-${process.arch}`,
    };
  const manifest = readJson<Manifest>(path.join(root, MANIFEST_PATH));
  if (!manifest)
    return {
      kind: "unavailable",
      reason: "this package carries no native binary manifest",
    };
  const version = readJson<{ version?: string }>(
    path.join(root, "package.json"),
  )?.version;
  if (manifest.version !== version)
    return {
      kind: "unavailable",
      reason: `the native manifest is for ${manifest.version}, not ${version}`,
    };
  const entry = manifest.binaries?.[key];
  if (!entry)
    return {
      kind: "unavailable",
      reason: `the native manifest has no binary for ${key}`,
    };
  let pkgJson: string;
  try {
    pkgJson = (opts.resolvePackage ?? resolvePackageJson)(entry.package, root);
  } catch {
    return {
      kind: "unavailable",
      reason: `${entry.package} is not installed; install it with: npm install -g ${entry.package}@${version}`,
    };
  }
  const pkgVersion = readJson<{ version?: string }>(pkgJson)?.version;
  if (pkgVersion !== version)
    return {
      kind: "unavailable",
      reason: `${entry.package} is ${pkgVersion}, not ${version}`,
    };
  if (entry.assetsSha256 !== undefined || entry.file !== "gmaxd") {
    try {
      const dir = path.dirname(pkgJson);
      if (opts.runtime) {
        const { readAssets, regularFile } = require("../scripts/gmax-assets.cjs");
        readAssets(dir, manifest, key);
        regularFile(dir, entry.file);
      } else {
        verifyPlatformAssets(root, dir, manifest, key, !!opts.readOnly);
      }
    } catch (error) {
      return { kind: "unavailable", reason: String(error) };
    }
  }
  const binary = path.join(path.dirname(pkgJson), entry.file);
  const failed = opts.readOnly
    ? verifyBinary(binary, entry, path.join(root, STAMP_PATH), undefined, true)
    : verifyBinary(binary, entry, path.join(root, STAMP_PATH), () =>
        versionError(binary, version, root),
      );
  return failed
    ? { kind: "unavailable", reason: failed }
    : { kind: "native", key, binary };
}

/** Arguments for the native binary: argv0 names the CLI on Unix; Windows has none, so the `gmax` subcommand does. */
export function nativeCommand(
  argv: string[],
  platform: string = process.platform,
): { args: string[]; argv0?: string } {
  return platform === "win32"
    ? { args: ["gmax", ...argv] }
    : { args: argv, argv0: "gmax" };
}

// Older packages kept the binary at top level and assets in the wrapper.
function payloadRoot(binary: string, wrapper: string): string {
  const dir = path.dirname(binary);
  return path.basename(dir) === "bin" ? path.dirname(dir) : wrapper;
}

export function launchEnv(
  root: string,
  env: NodeJS.ProcessEnv = process.env,
): NodeJS.ProcessEnv {
  return env.GMAX_PACKAGE_ROOT !== undefined ? env : { ...env, GMAX_PACKAGE_ROOT: root };
}

function passThrough(
  child: ChildProcess,
  onSpawnError: (err: Error) => void,
): void {
  let spawnFailed = false;
  child.on("error", (err) => {
    spawnFailed = true;
    onSpawnError(err);
  });
  // A terminal's Ctrl-C reaches the whole process group, the child included;
  // the launcher only waits for it. Signals sent to the launcher alone go on.
  const forward = (signal: NodeJS.Signals) => () => {
    child.kill(signal);
  };
  const handlers: [NodeJS.Signals, () => void][] = [
    ["SIGINT", () => {}],
    ["SIGTERM", forward("SIGTERM")],
    ["SIGHUP", forward("SIGHUP")],
  ];
  for (const [signal, handler] of handlers) process.on(signal, handler);
  child.on("exit", (code, signal) => {
    for (const [s, handler] of handlers) process.off(s, handler);
    if (spawnFailed) return;
    if (signal) process.kill(process.pid, signal);
    else process.exit(code ?? 1);
  });
}

function unavailable(reason: string): never {
  process.stderr.write(`gmax: ${reason}\n`);
  process.exit(1);
}

export function launchNativeEntry(argv: string[]): void {
  const entry = nativeCli();
  const child = spawn(entry, argv, { stdio: "inherit" });
  passThrough(child, (err) => unavailable(`${entry} could not run: ${err.message}`));
}

export function main(
  argv: string[] = process.argv.slice(2),
  root: string = path.resolve(__dirname, ".."),
): void {
  const readOnly = ["storage", "pdf", "status", "--version", "-V", "version"].includes(argv[0] ?? "");
  const resolved = resolveNative({ root, readOnly, runtime: true });
  if (resolved.kind === "unavailable") unavailable(resolved.reason);
  const { args, argv0 } = nativeCommand(argv);
  const child = spawn(resolved.binary, args, {
    argv0,
    stdio: "inherit",
    env: launchEnv(payloadRoot(resolved.binary, root)),
  });
  passThrough(child, (err) =>
    unavailable(`${resolved.binary} could not run: ${err.message}`),
  );
}

if (require.main === module) main();
