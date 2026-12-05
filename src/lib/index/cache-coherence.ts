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

export function isMetaEntryCacheCurrent(
  entry: MetaEntry | null | undefined,
  _filePath: string,
): entry is MetaEntry & { hashVersion: number; hasVectors: boolean } {
  return (
    entry?.hashVersion === CURRENT_META_HASH_VERSION &&
    typeof entry.hasVectors === "boolean" &&
    entry.docStatusRefresh !== "pending"
  );
}

export function reconcileMetaEntry(
  filePath: string,
  entry: MetaEntry | undefined,
  vectorPresent: boolean,
): Reconciliation {
  if (!entry) {
    return { action: "reprocess", mustRewriteVectors: vectorPresent };
  }

  if (entry.docStatusRefresh === "pending") {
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
