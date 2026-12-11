import * as fs from "node:fs";
import * as path from "node:path";
import { open, type RootDatabase } from "lmdb";
import { registerCleanup } from "../utils/cleanup";
import { isMarkdownFile } from "../utils/file-utils";
import {
  assertFreshDiskMutationAllowed,
  assertStoreMutationAllowed,
  storeMutationDeniedReason,
} from "./maintenance-policy";

export type MetaEntry = {
  hash: string;
  mtimeMs: number;
  size: number;
  hashVersion?: number;
  hasVectors?: boolean;
  docStatusRefresh?: "pending" | "indexed";
  /** `embeddingGenerationMark` of the rows written for this file. */
  generation?: string;
};

const docStatusRefreshKey = (root: string) => [
  "markdown-status-refresh-v1",
  metaKey(root),
];

const isKeyControl = (unit: number) => unit <= 4;

/**
 * The lmdb key for a path. ordered-binary writes a string of 64 or more
 * UTF-16 units as plain UTF-8, so a character 0 to 4 in it does not read
 * back (1 to 3 read as an array, 4 is dropped). Each such character gets
 * the 4 escape shorter keys get, so the stored bytes are the escaped form
 * and `readKey` returns the path itself.
 */
export function metaKey(filePath: string): string {
  if (filePath.length < 64) return filePath;
  let out = "";
  for (let i = 0; i < filePath.length; i++) {
    const unit = filePath.charCodeAt(i);
    out += isKeyControl(unit) ? `\x04${filePath[i]}` : filePath[i];
  }
  return out;
}

/**
 * The key an older gmax wrote for a long path holding a character 0 to 4,
 * which reads back as another key and is a miss now. Not returned when the
 * path holds a 4 before a 0 to 4, since those bytes can be another path's
 * escaped key.
 */
function legacyKey(filePath: string): string | undefined {
  if (filePath.length < 64) return undefined;
  let control = false;
  for (let i = 0; i < filePath.length; i++) {
    const unit = filePath.charCodeAt(i);
    if (!isKeyControl(unit)) continue;
    control = true;
    if (unit === 4 && isKeyControl(filePath.charCodeAt(i + 1)))
      return undefined;
  }
  return control ? filePath : undefined;
}

export class MetaCache {
  private db: RootDatabase<MetaEntry | true>;
  private unregisterCleanup?: () => void;
  private closed = false;
  private readonly readOnly: boolean;

  constructor(
    private readonly lmdbPath: string,
    options: { readOnly?: boolean } = {},
  ) {
    let diskAllowsWrites = false;
    try {
      assertFreshDiskMutationAllowed(lmdbPath);
      diskAllowsWrites = true;
    } catch {
      /* Unknown/critical disk allows existing-cache reads only. */
    }
    this.readOnly =
      options.readOnly === true ||
      storeMutationDeniedReason() !== null ||
      !diskAllowsWrites;
    if (this.readOnly) {
      // Quarantine permits reads of an existing cache, never creating one.
      try {
        fs.lstatSync(lmdbPath);
      } catch {
        throw new Error(
          "gmax metadata cache is quarantined or disk-constrained and unavailable",
        );
      }
    } else {
      assertStoreMutationAllowed();
      assertFreshDiskMutationAllowed(lmdbPath);
      fs.mkdirSync(path.dirname(lmdbPath), { recursive: true });
    }
    this.db = open<MetaEntry | true>({
      path: lmdbPath,
      compression: true,
      cache: true,
      readOnly: this.readOnly,
    });
    this.unregisterCleanup = registerCleanup(() => this.close());
  }

  get(filePath: string): MetaEntry | undefined {
    const value = this.db.get(metaKey(filePath));
    return value === true ? undefined : value;
  }

  async getAllKeys(): Promise<Set<string>> {
    const keys = new Set<string>();
    for await (const key of this.db.getKeys()) {
      if (typeof key === "string") keys.add(key);
    }
    return keys;
  }

  async getKeysWithPrefix(prefix: string): Promise<Set<string>> {
    const keys = new Set<string>();
    for await (const key of this.db.getKeys({ start: metaKey(prefix) })) {
      // An older gmax's long key with a byte 1 to 3 reads as an array.
      if (typeof key !== "string") continue;
      if (!key.startsWith(prefix)) break;
      keys.add(key);
    }
    return keys;
  }

  /**
   * Counts a project's entries by embedding generation mark: `done` carry
   * `mark`, `left` carry another mark or none. One ordered range read.
   */
  /** Files under `prefix` on generation `mark`, and those not yet on it;
   * old-generation files in `failed` are counted apart from `left`. */
  async countGeneration(
    prefix: string,
    mark: string,
    failed: ReadonlySet<string> = new Set(),
  ): Promise<{ done: number; left: number; failed: number }> {
    let done = 0;
    let left = 0;
    let failedOld = 0;
    for await (const { key, value } of this.db.getRange({
      start: metaKey(prefix),
    })) {
      if (typeof key !== "string") continue;
      if (!key.startsWith(prefix)) break;
      if (!value || value === true) continue;
      if (value.generation === mark) done++;
      else if (failed.has(key)) failedOld++;
      else left++;
    }
    return { done, left, failed: failedOld };
  }

  put(filePath: string, entry: MetaEntry, rowsUpdated = false): void {
    this.assertWritable();
    // A concurrent mtime/hash stamp must not clear durable refresh work.
    const docStatusRefresh = isMarkdownFile(filePath)
      ? rowsUpdated
        ? "indexed"
        : this.get(filePath)?.docStatusRefresh
      : undefined;
    this.db.put(
      metaKey(filePath),
      docStatusRefresh ? { ...entry, docStatusRefresh } : entry,
    );
    this.removeLegacy(filePath);
  }

  hasDocStatusRefresh(root: string): boolean {
    return this.db.get(docStatusRefreshKey(root)) === true;
  }

  async commitDocStatusRefresh(
    root: string,
    files: ReadonlyMap<string, string>,
  ): Promise<void> {
    this.assertWritable();
    await this.db.transaction(() => {
      if (this.hasDocStatusRefresh(root)) return;
      for (const [file, observedHash] of files) {
        const current = this.get(file);
        if (
          current?.hash === observedHash &&
          current.docStatusRefresh !== "indexed"
        ) {
          this.db.putSync(metaKey(file), {
            ...current,
            docStatusRefresh: "pending",
          });
        }
      }
      this.db.putSync(docStatusRefreshKey(root), true);
    });
    await this.flushed();
  }

  delete(filePath: string): void {
    this.assertWritable();
    this.db.remove(metaKey(filePath));
    this.removeLegacy(filePath);
  }

  private removeLegacy(filePath: string): void {
    const legacy = legacyKey(filePath);
    if (legacy !== undefined) this.db.remove(legacy);
  }

  /** Resolves once queued puts and deletes are committed. */
  async flushed(): Promise<void> {
    await this.db.flushed;
  }

  private assertWritable(): void {
    assertStoreMutationAllowed();
    assertFreshDiskMutationAllowed(this.lmdbPath);
    if (this.readOnly)
      throw new Error(
        "gmax metadata cache was opened read-only; reopen after reviewing containment",
      );
  }

  async *entries(): AsyncGenerator<{ path: string; entry: MetaEntry }> {
    for await (const { key, value } of this.db.getRange()) {
      if (typeof key !== "string" || !value || value === true) continue;
      yield { path: key, entry: value };
    }
  }

  async close(): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    this.unregisterCleanup?.();
    this.unregisterCleanup = undefined;
    await this.db.flushed;
    this.db.close();
  }
}
