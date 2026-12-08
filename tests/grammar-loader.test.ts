import { createHash } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// The mocked download is 8 zero bytes; the pin is their sha256.
const DOWNLOAD = Buffer.alloc(8);
const OLD = Buffer.from("an older release");

const h = vi.hoisted(() => ({
  existsSync: vi.fn(),
  readFileSync: vi.fn(),
  mkdirSync: vi.fn(),
  writeFileSync: vi.fn(),
  renameSync: vi.fn(),
  fetch: vi.fn(),
}));
vi.mock("node:fs", () => ({
  existsSync: h.existsSync,
  readFileSync: h.readFileSync,
  mkdirSync: h.mkdirSync,
  writeFileSync: h.writeFileSync,
  renameSync: h.renameSync,
}));
vi.mock("../src/lib/core/languages", () => ({
  LANGUAGES: [
    {
      grammar: {
        name: "scala",
        url: "https://example.invalid/scala.wasm",
        sha256:
          "af5570f5a1810b7af78caf4bc70a660f0df51e42baf91d4de5b2328de0e83dfc",
      },
    },
  ],
}));

import { ensureGrammars } from "../src/lib/index/grammar-loader";

beforeEach(() => {
  vi.useFakeTimers();
  h.existsSync.mockReset().mockReturnValue(false);
  h.readFileSync.mockReset();
  h.mkdirSync.mockReset();
  h.writeFileSync.mockReset();
  h.renameSync.mockReset();
  h.fetch.mockReset();
  vi.stubGlobal("fetch", h.fetch);
  vi.spyOn(console, "error").mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("grammar downloads", () => {
  it("retries a transient HTTP failure and writes only a complete response", async () => {
    h.fetch
      .mockResolvedValueOnce({ ok: false, status: 503 })
      .mockResolvedValueOnce({
        ok: true,
        arrayBuffer: async () => new ArrayBuffer(8),
      });
    const pending = ensureGrammars(() => {}, { silent: true, strict: true });
    await vi.advanceTimersByTimeAsync(500);
    await pending;
    expect(h.fetch).toHaveBeenCalledTimes(2);
    expect(h.fetch.mock.calls[0][1].signal).toBeInstanceOf(AbortSignal);
    expect(h.writeFileSync).toHaveBeenCalledOnce();
    expect(h.renameSync).toHaveBeenCalledWith(
      h.writeFileSync.mock.calls[0][0],
      expect.stringMatching(/tree-sitter-scala\.wasm$/),
    );
  });
  it("bounds retries and reports required missing grammars directly", async () => {
    h.fetch.mockResolvedValue({ ok: false, status: 404 });
    const pending = expect(
      ensureGrammars(() => {}, { silent: true, strict: true }),
    ).rejects.toThrow("Required grammars could not be installed: scala");
    await vi.advanceTimersByTimeAsync(1500);
    await pending;
    expect(h.fetch).toHaveBeenCalledTimes(3);
    expect(h.writeFileSync).not.toHaveBeenCalled();
    expect(console.error).toHaveBeenCalledWith(
      "  Error installing scala:",
      expect.objectContaining({ message: expect.stringContaining("HTTP 404") }),
    );
  });
  it("keeps runtime fallback available after transport failures", async () => {
    h.fetch.mockRejectedValue(new Error("ECONNRESET"));
    const pending = ensureGrammars(() => {}, { silent: true });
    await vi.advanceTimersByTimeAsync(1500);
    await expect(pending).resolves.toBeUndefined();
    expect(h.fetch).toHaveBeenCalledTimes(3);
    expect(h.writeFileSync).not.toHaveBeenCalled();
  });
  it("does not redownload a cached grammar that matches its pin", async () => {
    h.existsSync.mockReturnValue(true);
    h.readFileSync.mockReturnValue(DOWNLOAD);
    await ensureGrammars(() => {}, { silent: true, strict: true });
    expect(h.fetch).not.toHaveBeenCalled();
  });
  it("downloads the pinned release over a cached older one", async () => {
    h.existsSync.mockReturnValue(true);
    h.readFileSync.mockReturnValue(OLD);
    h.fetch.mockResolvedValue({
      ok: true,
      arrayBuffer: async () => new ArrayBuffer(8),
    });
    await ensureGrammars(() => {}, { silent: true, strict: true });
    expect(h.fetch).toHaveBeenCalledOnce();
    expect(h.fetch.mock.calls[0][0]).toBe("https://example.invalid/scala.wasm");
    const [tmp, bytes] = h.writeFileSync.mock.calls[0];
    expect(Buffer.from(bytes).equals(DOWNLOAD)).toBe(true);
    expect(h.renameSync).toHaveBeenCalledWith(
      tmp,
      expect.stringMatching(/tree-sitter-scala\.wasm$/),
    );
  });
  it("keeps the cached file when the download does not match the pin", async () => {
    h.existsSync.mockReturnValue(true);
    h.readFileSync.mockReturnValue(OLD);
    h.fetch.mockResolvedValue({
      ok: true,
      arrayBuffer: async () => new Uint8Array(OLD).buffer,
    });
    await expect(
      ensureGrammars(() => {}, { silent: true, strict: true }),
    ).rejects.toThrow("Required grammars could not be installed: scala");
    expect(h.writeFileSync).not.toHaveBeenCalled();
    expect(h.renameSync).not.toHaveBeenCalled();
  });
  it("leaves a cached older grammar alone when upgrade is off", async () => {
    h.existsSync.mockReturnValue(true);
    h.readFileSync.mockReturnValue(OLD);
    await ensureGrammars(() => {}, {
      silent: true,
      strict: true,
      upgrade: false,
    });
    expect(h.fetch).not.toHaveBeenCalled();
  });
});

it("the mocked pin is the sha256 of the mocked download", () => {
  expect(createHash("sha256").update(DOWNLOAD).digest("hex")).toBe(
    "af5570f5a1810b7af78caf4bc70a660f0df51e42baf91d4de5b2328de0e83dfc",
  );
});
