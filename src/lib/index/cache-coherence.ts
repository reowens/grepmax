import type { MetaEntry } from "../store/meta-cache";
import { isMarkdownFile } from "../utils/file-utils";

export const CURRENT_META_HASH_VERSION = 1;

type Reconciliation =
  | { action: "current" }
  | { action: "stamp"; entry: MetaEntry }
  | { action: "reprocess"; mustRewriteVectors: boolean };

function usesLegacyMarkdownHash(filePath: string, entry: MetaEntry): boolean {
  return (
    entry.hashVersion !== CURRENT_META_HASH_VERSION && isMarkdownFile(filePath)
  );
}

/**
 * Whether a file still holds rows from another embedding generation. `target`
 * is the mark a migrating project's files must carry (`migrationTarget`), or
 * null when the project is not migrating. An entry with no mark was written
 * before marks existed and reads as the old generation.
 */
export function isOffGeneration(
  entry: MetaEntry | null | undefined,
  target: string | null,
): boolean {
  return target !== null && !!entry && entry.generation !== target;
}

export function isMetaEntryCacheCurrent(
  entry: MetaEntry | null | undefined,
  _filePath: string,
  target: string | null,
): entry is MetaEntry & { hashVersion: number; hasVectors: boolean } {
  return (
    !isOffGeneration(entry, target) &&
    entry?.hashVersion === CURRENT_META_HASH_VERSION &&
    typeof entry.hasVectors === "boolean" &&
    entry.docStatusRefresh !== "pending"
  );
}

export function reconcileMetaEntry(
  filePath: string,
  entry: MetaEntry | undefined,
  vectorPresent: boolean,
  target: string | null,
): Reconciliation {
  if (!entry) {
    return { action: "reprocess", mustRewriteVectors: vectorPresent };
  }

  // Rows from another generation are re-embedded whole; none are reused.
  if (entry.docStatusRefresh === "pending" || isOffGeneration(entry, target)) {
    return { action: "reprocess", mustRewriteVectors: true };
  }

  const explicitVectorState = typeof entry.hasVectors === "boolean";
  if (
    (entry.hasVectors === true && !vectorPresent) ||
    (entry.hasVectors === false && vectorPresent) ||
    (!explicitVectorState && !vectorPresent)
  ) {
    return { action: "reprocess", mustRewriteVectors: true };
  }

  if (
    entry.hashVersion !== undefined &&
    entry.hashVersion !== CURRENT_META_HASH_VERSION
  ) {
    return { action: "reprocess", mustRewriteVectors: false };
  }

  if (usesLegacyMarkdownHash(filePath, entry)) {
    return { action: "reprocess", mustRewriteVectors: false };
  }

  if (entry.hashVersion !== CURRENT_META_HASH_VERSION || !explicitVectorState) {
    return {
      action: "stamp",
      entry: {
        ...entry,
        hashVersion: CURRENT_META_HASH_VERSION,
        hasVectors: vectorPresent,
      },
    };
  }

  return { action: "current" };
}
