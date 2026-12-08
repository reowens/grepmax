import { describe, expect, it } from "vitest";
import {
  CURRENT_META_HASH_VERSION,
  isMetaEntryCacheCurrent,
  isOffGeneration,
  reconcileMetaEntry,
} from "../src/lib/index/cache-coherence";
import type { MetaEntry } from "../src/lib/store/meta-cache";

function entry(overrides: Partial<MetaEntry> = {}): MetaEntry {
  return {
    hash: "hash",
    mtimeMs: 1,
    size: 10,
    ...overrides,
  };
}

describe("reconcileMetaEntry", () => {
  it("stamps legacy non-Markdown metadata when vectors exist", () => {
    const result = reconcileMetaEntry("/repo/source.ts", entry(), true, null);
    expect(result).toEqual({
      action: "stamp",
      entry: entry({
        hashVersion: CURRENT_META_HASH_VERSION,
        hasVectors: true,
      }),
    });
  });

  it("reprocesses legacy Markdown because its old hash omitted frontmatter", () => {
    expect(reconcileMetaEntry("/repo/readme.md", entry(), true, null)).toEqual({
      action: "reprocess",
      mustRewriteVectors: false,
    });
  });

  it("reprocesses an explicit unknown hash version instead of relabeling it", () => {
    expect(
      reconcileMetaEntry(
        "/repo/source.ts",
        entry({ hashVersion: CURRENT_META_HASH_VERSION + 1, hasVectors: true }),
        true,
        null,
      ),
    ).toEqual({ action: "reprocess", mustRewriteVectors: false });
  });

  it("reprocesses a legacy vectorless entry to classify its intent", () => {
    expect(reconcileMetaEntry("/repo/source.ts", entry(), false, null)).toEqual(
      {
        action: "reprocess",
        mustRewriteVectors: true,
      },
    );
  });

  it("accepts explicit vector and tombstone states when physical rows agree", () => {
    expect(
      reconcileMetaEntry(
        "/repo/source.ts",
        entry({ hashVersion: CURRENT_META_HASH_VERSION, hasVectors: true }),
        true,
        null,
      ),
    ).toEqual({ action: "current" });
    expect(
      reconcileMetaEntry(
        "/repo/empty.ts",
        entry({ hashVersion: CURRENT_META_HASH_VERSION, hasVectors: false }),
        false,
        null,
      ),
    ).toEqual({ action: "current" });
  });

  it("reprocesses both missing expected vectors and unexpected vectors", () => {
    expect(
      reconcileMetaEntry(
        "/repo/missing.ts",
        entry({ hashVersion: CURRENT_META_HASH_VERSION, hasVectors: true }),
        false,
        null,
      ),
    ).toEqual({ action: "reprocess", mustRewriteVectors: true });
    expect(
      reconcileMetaEntry(
        "/repo/tombstone.ts",
        entry({ hashVersion: CURRENT_META_HASH_VERSION, hasVectors: false }),
        true,
        null,
      ),
    ).toEqual({ action: "reprocess", mustRewriteVectors: true });
  });

  it("treats vector-only paths as requiring authoritative replacement", () => {
    expect(
      reconcileMetaEntry("/repo/orphan.ts", undefined, true, null),
    ).toEqual({
      action: "reprocess",
      mustRewriteVectors: true,
    });
  });
});

describe("isMetaEntryCacheCurrent", () => {
  it("requires the current hash version and explicit vector state", () => {
    expect(isMetaEntryCacheCurrent(entry(), "/repo/source.ts", null)).toBe(
      false,
    );
    expect(
      isMetaEntryCacheCurrent(
        entry({ hashVersion: CURRENT_META_HASH_VERSION, hasVectors: true }),
        "/repo/source.ts",
        null,
      ),
    ).toBe(true);
  });
});

describe("embedding generation marks", () => {
  const target = "fp-new/chunker-7";
  const current = entry({
    hashVersion: CURRENT_META_HASH_VERSION,
    hasVectors: true,
  });

  it("reads an entry with no mark as the old generation while migrating", () => {
    expect(isOffGeneration(current, target)).toBe(true);
    expect(isOffGeneration({ ...current, generation: target }, target)).toBe(
      false,
    );
    expect(
      isOffGeneration({ ...current, generation: "fp-old/chunker-6" }, target),
    ).toBe(true);
  });

  it("ignores marks when the project is not migrating", () => {
    expect(isOffGeneration(current, null)).toBe(false);
    expect(reconcileMetaEntry("/repo/a.ts", current, true, null)).toEqual({
      action: "current",
    });
    expect(isMetaEntryCacheCurrent(current, "/repo/a.ts", null)).toBe(true);
  });

  it("sends an old-generation file to a full re-embed with vector rewrite", () => {
    expect(reconcileMetaEntry("/repo/a.ts", current, true, target)).toEqual({
      action: "reprocess",
      mustRewriteVectors: true,
    });
    // Never stamped forward: a legacy entry from another generation reprocesses.
    expect(reconcileMetaEntry("/repo/a.ts", entry(), true, target)).toEqual({
      action: "reprocess",
      mustRewriteVectors: true,
    });
    expect(isMetaEntryCacheCurrent(current, "/repo/a.ts", target)).toBe(false);
  });

  it("keeps a file already on the target generation", () => {
    const done = { ...current, generation: target };
    expect(reconcileMetaEntry("/repo/a.ts", done, true, target)).toEqual({
      action: "current",
    });
    expect(isMetaEntryCacheCurrent(done, "/repo/a.ts", target)).toBe(true);
  });
});
