import { createHash } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const NEW = Buffer.from("grammar 0.7.4");
const OLD = Buffer.from("grammar 0.7.1");
const sha = (b: Buffer) => createHash("sha256").update(b).digest("hex");

const h = vi.hoisted(() => ({
  existsSync: vi.fn(),
  mkdirSync: vi.fn(),
  readFileSync: vi.fn(),
  writeFileSync: vi.fn(),
  renameSync: vi.fn(),
  fetch: vi.fn(),
  pin: "",
}));
vi.mock("node:fs", () => ({
  existsSync: h.existsSync,
  mkdirSync: h.mkdirSync,
  readFileSync: h.readFileSync,
  writeFileSync: h.writeFileSync,
  renameSync: h.renameSync,
}));
vi.mock("../src/lib/core/languages", () => ({
  LANGUAGES: [
    {
      grammar: {
        name: "swift",
        bundled: "tree-sitter-swift.wasm",
        get sha256() {
          return h.pin;
        },
      },
    },
  ],
}));

import { ensureGrammars } from "../src/lib/index/grammar-loader";

const DEST = /\.gmax\/grammars\/tree-sitter-swift\.wasm$/;
const BUNDLED = /\/grammars\/tree-sitter-swift\.wasm$/;

let cached: Buffer | null;
beforeEach(() => {
  h.pin = sha(NEW);
  cached = null;
  h.existsSync.mockReset().mockImplementation((p: string) =>
    DEST.test(p) ? cached !== null : true,
  );
  h.readFileSync.mockReset().mockImplementation((p: string) => {
    if (DEST.test(p)) return cached;
    if (BUNDLED.test(p)) return NEW;
    throw new Error(`unexpected read ${p}`);
  });
  h.mkdirSync.mockReset();
  h.writeFileSync.mockReset();
  h.renameSync.mockReset();
  h.fetch.mockReset();
  vi.stubGlobal("fetch", h.fetch);
  vi.spyOn(console, "error").mockImplementation(() => {});
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const installed = () => {
  expect(h.writeFileSync).toHaveBeenCalledOnce();
  const [tmp, bytes] = h.writeFileSync.mock.calls[0];
  expect(Buffer.from(bytes).equals(NEW)).toBe(true);
  expect(h.renameSync).toHaveBeenCalledWith(tmp, expect.stringMatching(DEST));
};

describe("bundled grammars", () => {
  it("installs the bundled file without a download", async () => {
    await ensureGrammars(() => {}, { silent: true, strict: true });
    installed();
    expect(h.fetch).not.toHaveBeenCalled();
  });
  it("replaces a cached file whose hash is not the pin", async () => {
    cached = OLD;
    await ensureGrammars(() => {}, { silent: true, strict: true });
    installed();
  });
  it("leaves an old cached file alone when upgrade is off", async () => {
    cached = OLD;
    await ensureGrammars(() => {}, {
      silent: true,
      strict: true,
      upgrade: false,
    });
    expect(h.writeFileSync).not.toHaveBeenCalled();
  });
  it("keeps a cached file that matches the pin", async () => {
    cached = NEW;
    await ensureGrammars(() => {}, { silent: true, strict: true });
    expect(h.writeFileSync).not.toHaveBeenCalled();
  });
  it("refuses a bundled file that does not match the pin and keeps the cache", async () => {
    cached = OLD;
    h.pin = sha(Buffer.from("something else"));
    await expect(
      ensureGrammars(() => {}, { silent: true, strict: true }),
    ).rejects.toThrow("Required grammars could not be installed: swift");
    expect(h.writeFileSync).not.toHaveBeenCalled();
    expect(h.renameSync).not.toHaveBeenCalled();
  });
});
