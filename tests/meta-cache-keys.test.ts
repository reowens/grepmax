import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { open } from "lmdb";
import { expect, it } from "vitest";
import { cachedEntry } from "../src/eval-relevance";
import { MetaCache, type MetaEntry } from "../src/lib/store/meta-cache";

it("reads all metadata keys and stops at the project directory boundary", async () => {
  const root = mkdtempSync(join(tmpdir(), "gmax-cache-keys-"));
  const keys = ["/app", "/app-old/x", "/app/a", "/app/nested/b", "/apple/c"];
  try {
    const writer = open<MetaEntry>({ path: root, compression: true });
    try {
      for (const key of keys) {
        await writer.put(key, { hash: key, mtimeMs: 1, size: 1 });
      }
    } finally {
      await writer.close();
    }
    const cache = new MetaCache(root, { readOnly: true });
    try {
      expect(await cache.getAllKeys()).toEqual(new Set(keys));
      expect(await cache.getKeysWithPrefix("/app/")).toEqual(
        new Set(["/app/a", "/app/nested/b"]),
      );
      expect(await cache.getKeysWithPrefix("/absent/")).toEqual(new Set());
    } finally {
      await cache.close();
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

const long = `/c/${"a".repeat(70)}`;
const entry = (hash: string): MetaEntry => ({ hash, mtimeMs: 1, size: 1 });

it("round-trips long paths with characters 0 to 4 through gets, scans and prefix deletes", async () => {
  const root = mkdtempSync(join(tmpdir(), "gmax-cache-control-"));
  const paths = [
    `${long}\x00b.ts`,
    `${long}\x01b.ts`,
    `${long}\x04b.ts`,
    `\x01${"c".repeat(70)}`,
    `${long}/z.ts`,
  ];
  try {
    const cache = new MetaCache(root);
    try {
      for (const p of paths) cache.put(p, entry(p));
      await cache.flushed();
      for (const p of paths) expect(cache.get(p)?.hash).toBe(p);
      expect(await cache.getAllKeys()).toEqual(new Set(paths));
      const under = await cache.getKeysWithPrefix("/c/");
      expect(under).toEqual(new Set(paths.filter((p) => p.startsWith("/c/"))));
      expect((await cache.countGeneration("/c/", "g")).left).toBe(4);
      for (const key of under) cache.delete(key);
      await cache.flushed();
      expect(await cache.getAllKeys()).toEqual(new Set([paths[3]]));
      const marker = `/m/${"a".repeat(70)}\x01`;
      await cache.commitDocStatusRefresh(marker, new Map());
      expect(cache.hasDocStatusRefresh(marker)).toBe(true);
    } finally {
      await cache.close();
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

it("treats a long key written unescaped by an older gmax as a miss and drops it on put or delete", async () => {
  const root = mkdtempSync(join(tmpdir(), "gmax-cache-legacy-"));
  const one = `${long}\x01b.ts`;
  const four = `${long}\x04b.ts`;
  const after = `${long}/z.ts`;
  try {
    // lmdb-js as gmax opened it before: the long path is written as is.
    const writer = open<MetaEntry>({ path: root, compression: true });
    try {
      for (const p of [one, four, after]) await writer.put(p, entry("old"));
    } finally {
      await writer.close();
    }
    const cache = new MetaCache(root);
    try {
      // The byte 1 key reads as an array and no longer stops the scan.
      expect(await cache.getKeysWithPrefix("/c/")).toEqual(
        new Set([`${long}b.ts`, after]),
      );
      expect(cache.get(one)).toBeUndefined();
      expect(cache.get(four)).toBeUndefined();
      expect(cache.get(after)?.hash).toBe("old");
      cache.put(one, entry("new"));
      cache.delete(four);
      await cache.flushed();
      expect(await cache.getAllKeys()).toEqual(new Set([one, after]));
      expect(cache.get(one)?.hash).toBe("new");
      // A byte 4 before a byte 0 to 4 could be another path's new key, so
      // that path's unescaped form is left alone.
      const other = `${long}\x01c.ts`;
      cache.put(other, entry("other"));
      cache.delete(`${long}\x04\x01c.ts`);
      await cache.flushed();
      expect(cache.get(other)?.hash).toBe("other");
    } finally {
      await cache.close();
    }
    const raw = open({ path: root, keyEncoding: "binary", readOnly: true });
    try {
      expect([...raw.getKeys()].length).toBe(3);
    } finally {
      await raw.close();
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

it("the relevance baseline reads a long path with a character 0 to 4 from the cache", async () => {
  const home = mkdtempSync(join(tmpdir(), "gmax-cache-eval-"));
  const file = `${long}\x01b.ts`;
  try {
    const writer = new MetaCache(join(home, "cache/meta.lmdb"));
    try {
      writer.put(file, entry("escaped"));
      await writer.flushed();
    } finally {
      await writer.close();
    }
    const cache = open<MetaEntry>({
      path: join(home, "cache/meta.lmdb"),
      compression: true,
      readOnly: true,
    });
    try {
      expect(cache.get(file)).toBeUndefined();
      expect(cachedEntry(cache, file)?.hash).toBe("escaped");
    } finally {
      await cache.close();
    }
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
});
