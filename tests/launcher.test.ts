import * as crypto from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  isMusl,
  launchEnv,
  MANIFEST_PATH,
  nativeCommand,
  platformKey,
  resolveNative,
  STAMP_PATH,
  type Stamp,
} from "../src/launcher";

const KEY = "linux-x64-gnu";
const PKG = `grepmax-${KEY}`;
const VERSION = "1.2.3";

let root: string;

function writeJson(file: string, value: unknown): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(value));
}

function binaryPath(): string {
  return path.join(root, "node_modules", PKG, "gmaxd");
}

/** A main package with a manifest for 1 platform package holding `body` as its binary. */
function install(
  body: string,
  opts: {
    pkgVersion?: string;
    manifestVersion?: string;
    manifestSize?: number;
  } = {},
): void {
  writeJson(path.join(root, "package.json"), {
    name: "grepmax",
    version: VERSION,
  });
  const bin = binaryPath();
  writeJson(path.join(root, "node_modules", PKG, "package.json"), {
    name: PKG,
    version: opts.pkgVersion ?? VERSION,
  });
  fs.writeFileSync(bin, body, { mode: 0o755 });
  writeJson(path.join(root, MANIFEST_PATH), {
    schemaVersion: 1,
    version: opts.manifestVersion ?? VERSION,
    binaries: {
      [KEY]: {
        package: PKG,
        file: "gmaxd",
        target: "x86_64-unknown-linux-gnu",
        size: opts.manifestSize ?? Buffer.byteLength(body),
        sha256: crypto.createHash("sha256").update(body).digest("hex"),
      },
    },
  });
}

function readStamp(): Stamp {
  return JSON.parse(fs.readFileSync(path.join(root, STAMP_PATH), "utf8"));
}

/** Replaces the binary's bytes with others of the same length, as a new file. */
function corrupt(): void {
  const bin = binaryPath();
  const bytes = fs.readFileSync(bin);
  bytes[bytes.length - 2] ^= 0xff;
  fs.writeFileSync(`${bin}.new`, bytes, { mode: 0o755 });
  fs.renameSync(`${bin}.new`, bin);
}

const VERSION_SCRIPT = `#!/bin/sh\necho ${VERSION}\n`;

beforeEach(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-launcher-"));
});

afterEach(() => {
  fs.rmSync(root, { recursive: true, force: true });
});

describe("platformKey", () => {
  it("names each supported target", () => {
    expect(platformKey("darwin", "arm64", () => false)).toBe("darwin-arm64");
    expect(platformKey("linux", "x64", () => false)).toBe("linux-x64-gnu");
    expect(platformKey("linux", "arm64", () => true)).toBe("linux-arm64-musl");
    expect(platformKey("win32", "x64", () => false)).toBe("win32-x64-msvc");
    expect(platformKey("win32", "arm64", () => false)).toBe("win32-arm64-msvc");
  });

  it("has no key for an unbuilt target", () => {
    expect(platformKey("darwin", "x64", () => false)).toBeNull();
    expect(platformKey("linux", "ia32", () => false)).toBeNull();
    expect(platformKey("freebsd", "x64", () => false)).toBeNull();
  });
});

describe("isMusl", () => {
  const fail = () => {
    throw new Error("ENOENT");
  };

  it("reads /usr/bin/ldd first", () => {
    expect(isMusl(() => "musl libc (x86_64)", fail)).toBe(true);
    expect(isMusl(() => "#! /bin/bash\n# GNU C Library", fail)).toBe(false);
  });

  it("falls back to the process report", () => {
    expect(
      isMusl(fail, () => ({ header: { glibcVersionRuntime: "2.39" } })),
    ).toBe(false);
    expect(
      isMusl(fail, () => ({
        header: {},
        sharedObjects: ["/lib/ld-musl-x86_64.so.1"],
      })),
    ).toBe(true);
    expect(isMusl(fail, () => undefined)).toBe(false);
  });
});

describe("nativeCommand", () => {
  it("sets argv0 on Unix and the gmax subcommand on Windows", () => {
    expect(nativeCommand(["search", "x"], "linux")).toEqual({
      args: ["search", "x"],
      argv0: "gmax",
    });
    expect(nativeCommand(["search", "x"], "win32")).toEqual({
      args: ["gmax", "search", "x"],
    });
  });
});

describe("launchEnv", () => {
  it("names this package's folder unless one is set", () => {
    expect(launchEnv(root, {}).GMAX_PACKAGE_ROOT).toBe(root);
    expect(launchEnv(root, { GMAX_PACKAGE_ROOT: "/x" }).GMAX_PACKAGE_ROOT).toBe(
      "/x",
    );
  });
});

describe("resolveNative", () => {
  it("verifies preflight without a version subprocess or cache write", () => {
    install("#!/bin/sh\nexit 1\n");
    const options = { root, key: KEY, readOnly: true };
    expect(resolveNative(options).kind).toBe("native");
    corrupt();
    expect(resolveNative(options).kind).toBe("unavailable");
    expect(fs.existsSync(path.join(root, STAMP_PATH))).toBe(false);
  });

  it("runs the verified binary and stamps it", () => {
    install(VERSION_SCRIPT);
    expect(resolveNative({ root, key: KEY })).toEqual({
      kind: "native",
      key: KEY,
      binary: binaryPath(),
    });
    const stamp = readStamp();
    expect(stamp).toMatchObject({
      file: binaryPath(),
      ok: true,
      size: Buffer.byteLength(VERSION_SCRIPT),
    });
  });

  it("refuses when the host has no build", () => {
    install(VERSION_SCRIPT);
    expect(resolveNative({ root, key: null })).toMatchObject({
      kind: "unavailable",
      reason: expect.stringMatching(/^no native gmax is built for /),
    });
  });

  it("refuses when the package carries no manifest", () => {
    install(VERSION_SCRIPT);
    fs.rmSync(path.join(root, MANIFEST_PATH));
    expect(resolveNative({ root, key: KEY })).toEqual({
      kind: "unavailable",
      reason: "this package carries no native binary manifest",
    });
  });

  it("refuses when the manifest has no entry for the host", () => {
    install(VERSION_SCRIPT);
    expect(resolveNative({ root, key: "linux-arm64-musl" })).toEqual({
      kind: "unavailable",
      reason: "the native manifest has no binary for linux-arm64-musl",
    });
  });

  it("refuses when the platform package is not installed", () => {
    install(VERSION_SCRIPT);
    fs.rmSync(path.join(root, "node_modules"), { recursive: true });
    expect(resolveNative({ root, key: KEY })).toEqual({
      kind: "unavailable",
      reason: `${PKG} is not installed; install it with: npm install -g ${PKG}@1.2.3`,
    });
  });

  it("refuses a manifest or platform package of another version", () => {
    install(VERSION_SCRIPT, { manifestVersion: "1.2.2" });
    expect(resolveNative({ root, key: KEY })).toEqual({
      kind: "unavailable",
      reason: `the native manifest is for 1.2.2, not ${VERSION}`,
    });
    install(VERSION_SCRIPT, { pkgVersion: "1.2.2" });
    expect(resolveNative({ root, key: KEY })).toEqual({
      kind: "unavailable",
      reason: `${PKG} is 1.2.2, not ${VERSION}`,
    });
  });

  it("refuses a binary of the wrong size", () => {
    install(VERSION_SCRIPT, { manifestSize: 5 });
    expect(resolveNative({ root, key: KEY })).toMatchObject({
      kind: "unavailable",
      reason: expect.stringContaining("the manifest says 5"),
    });
  });

  it("refuses a binary whose bytes changed after it was stamped", () => {
    install(VERSION_SCRIPT);
    expect(resolveNative({ root, key: KEY }).kind).toBe("native");
    corrupt();
    expect(resolveNative({ root, key: KEY })).toEqual({
      kind: "unavailable",
      reason: `${binaryPath()} does not match its checksum`,
    });
  });

  it("trusts a stamp that still matches the file and hashes again when it does not", () => {
    install(VERSION_SCRIPT);
    expect(resolveNative({ root, key: KEY }).kind).toBe("native");
    const stamp = readStamp();
    fs.writeFileSync(
      path.join(root, STAMP_PATH),
      JSON.stringify({ ...stamp, ok: false, reason: "stamped bad" }),
    );
    expect(resolveNative({ root, key: KEY })).toEqual({
      kind: "unavailable",
      reason: "stamped bad",
    });
    fs.writeFileSync(
      path.join(root, STAMP_PATH),
      JSON.stringify({
        ...stamp,
        ok: false,
        reason: "stamped bad",
        ino: stamp.ino + 1,
      }),
    );
    expect(resolveNative({ root, key: KEY }).kind).toBe("native");
    expect(readStamp().ok).toBe(true);
  });
});

describe.skipIf(process.platform === "win32")("the --version check", () => {
  it("accepts a binary that prints this version", () => {
    install(VERSION_SCRIPT);
    expect(resolveNative({ root, key: KEY })).toEqual({
      kind: "native",
      key: KEY,
      binary: binaryPath(),
    });
    expect(readStamp().ok).toBe(true);
  });

  it("refuses launches when --version disagrees", () => {
    install("#!/bin/sh\necho 9.9.9\n");
    const result = resolveNative({ root, key: KEY });
    expect(result).toMatchObject({
      kind: "unavailable",
      reason: expect.stringContaining(
        "--version printed '9.9.9' (exit 0), not 1.2.3",
      ),
    });
    expect(readStamp().ok).toBe(false);
    expect(resolveNative({ root, key: KEY })).toEqual(result);
  });

  it("refuses launches when the binary exits non-zero", () => {
    install("#!/bin/sh\nexit 1\n");
    expect(resolveNative({ root, key: KEY })).toMatchObject({
      kind: "unavailable",
      reason: expect.stringContaining("(exit 1)"),
    });
    expect(readStamp()).toMatchObject({ ok: false });
  });
});
