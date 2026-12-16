import { createHash } from "node:crypto";
import { assertOrdinarySources } from "./private-root";
import type { VectorRecord } from "../store/types";
import type { ReusableEmbedding } from "./embedding-reuse";

/**
 * The columns a new row must equal for the stored row to stay in place. That is
 * every stored column except `id`, `hash` (the file revision the row was
 * written at), `display_text`, `context_prev` and `context_next` (always
 * stored empty), `summary` (attached later by id, so a kept row keeps its
 * own), the embedding columns, which are a function of `content` on the active
 * generation, and the position columns, which a kept row has patched in place.
 */
export const KEPT_ROW_COLUMNS = [
  "path",
  "content",
  "is_anchor",
  "chunk_type",
  "complexity",
  "is_exported",
  "defined_symbols",
  "referenced_symbols",
  "type_referenced_symbols",
  "member_referenced_symbols",
  "imports",
  "exports",
  "role",
  "parent_symbol",
  "file_skeleton",
  "doc_status",
] as const;

/** The columns a kept row has rewritten when its chunk moved in the file. */
export const ROW_POSITION_COLUMNS = [
  "start_line",
  "end_line",
  "chunk_index",
] as const;

export type RowPosition = {
  start_line: number;
  end_line: number;
  chunk_index: number | null;
};

export type StoredRow = { id: string; key: string; position: RowPosition };

/** One file's stored rows as read before it is rewritten. */
export type StoredFileRows = {
  /** Keyed by `embeddingReuseKey(content)`; identical texts share an entry. */
  embeddings: Map<string, ReusableEmbedding>;
  rows: StoredRow[];
};

/** A kept row whose chunk moved: the stored row's id and the new record. */
export type RowPatch = { id: string; record: VectorRecord };

/**
 * `records` are inserted. `keptIds` stay as stored. `patches` stay with new
 * positions, or are written as new rows when the store cannot patch.
 */
export type RowWrite = {
  records: VectorRecord[];
  keptIds: string[];
  patches: RowPatch[];
};

export interface RowWriter {
  insertBatch(records: VectorRecord[]): Promise<void>;
  deletePaths(paths: string[]): Promise<void>;
  deletePathsExcludingIds(paths: string[], excludeIds: string[]): Promise<void>;
  /** Resolves false, having written nothing, when the store cannot patch. */
  patchRowPositions?(
    patches: Array<{ id: string } & RowPosition>,
    sourcePaths: string[],
  ): Promise<boolean>;
}

const text = (value: unknown) => (value == null ? "" : String(value));
const list = (value: unknown) =>
  value == null ? [] : Array.from(value as Iterable<unknown>, String);

/**
 * `KEPT_ROW_COLUMNS` as `insertBatch` stores them, so a prepared record and a
 * row read back from Lance compare equal. `complexity` is a Float32 column.
 */
export function keptRowFields(row: Record<string, unknown>) {
  return {
    path: text(row.path),
    content: text(row.content),
    is_anchor: row.is_anchor === true,
    chunk_type: text(row.chunk_type),
    complexity:
      typeof row.complexity === "number" ? Math.fround(row.complexity) : null,
    is_exported: row.is_exported === true,
    defined_symbols: list(row.defined_symbols),
    referenced_symbols: list(row.referenced_symbols),
    type_referenced_symbols: list(row.type_referenced_symbols),
    member_referenced_symbols: list(row.member_referenced_symbols),
    imports: list(row.imports),
    exports: list(row.exports),
    role: text(row.role),
    parent_symbol: text(row.parent_symbol),
    file_skeleton: text(row.file_skeleton),
    doc_status: row.doc_status ?? null,
  };
}

export function keptRowKey(row: Record<string, unknown>): string {
  return createHash("sha256")
    .update(JSON.stringify(keptRowFields(row)))
    .digest("hex");
}

export function rowPosition(row: Record<string, unknown>): RowPosition {
  return {
    start_line: Number(row.start_line),
    end_line: Number(row.end_line),
    chunk_index: row.chunk_index == null ? null : Number(row.chunk_index),
  };
}

const samePosition = (a: RowPosition, b: RowPosition) =>
  a.start_line === b.start_line &&
  a.end_line === b.end_line &&
  a.chunk_index === b.chunk_index;

const order = (p: RowPosition) => p.chunk_index ?? -1;

/**
 * Split a file's new records into those to insert, the stored rows they equal
 * and the stored rows they equal at another position. Only records whose
 * embedding was reused can be kept, so a kept row is on the generation that
 * reuse already requires. Stored rows that share a key pair with records in
 * order (ascending `chunk_index` against file order), so each keeps the
 * nearest copy. Each stored row matches at most one record: 2 identical chunks
 * keep 2 rows, and any further copy (left by an insert whose delete never ran)
 * is deleted with the file's other rows.
 */
export function keepStoredRows(
  records: VectorRecord[],
  reusedIndexes: number[],
  stored: StoredRow[] | undefined,
): RowWrite {
  if (!stored?.length || !reusedIndexes.length)
    return { records, keptIds: [], patches: [] };
  const rowsByKey = new Map<string, StoredRow[]>();
  for (const row of stored) {
    const rows = rowsByKey.get(row.key);
    if (rows) rows.push(row);
    else rowsByKey.set(row.key, [row]);
  }
  for (const rows of rowsByKey.values())
    rows.sort(
      (a, b) =>
        order(a.position) - order(b.position) ||
        a.position.start_line - b.position.start_line,
    );
  const reused = new Set(reusedIndexes);
  const write: RowWrite = { records: [], keptIds: [], patches: [] };
  records.forEach((record, index) => {
    const row = reused.has(index)
      ? rowsByKey.get(keptRowKey(record))?.shift()
      : undefined;
    if (!row) write.records.push(record);
    else if (samePosition(row.position, rowPosition(record)))
      write.keptIds.push(row.id);
    else write.patches.push({ id: row.id, record });
  });
  return write;
}

/**
 * Patch, then insert, then delete every other row of `deletes`. The patch is
 * its own commit because an insert in the same merge makes Lance rewrite whole
 * rows. In this order a reader sees every row of a file at each step, never a
 * file with rows missing: kept rows move first, new rows arrive, and only then
 * do the replaced rows go. When the store cannot patch, the moved records are
 * inserted as new rows and their stored rows deleted with the rest.
 * Kept and inserted ids are excluded from the delete, so a path with only kept
 * rows keeps them. `deletes` may be resolved after the insert, for callers
 * that recheck paths.
 */
export async function writeRows(
  db: RowWriter,
  rows: RowWrite,
  deletes: string[] | (() => Promise<string[]>),
): Promise<void> {
  // Queued records may predate a marker or an ancestor rename.
  const patchPaths = rows.patches.map(({ record }) => record.path);
  assertOrdinarySources([...rows.records.map((r) => r.path), ...patchPaths]);
  const patched =
    rows.patches.length > 0 && db.patchRowPositions
      ? await db.patchRowPositions(
          rows.patches.map(({ id, record }) => ({
            id,
            ...rowPosition(record),
          })),
          patchPaths,
        )
      : false;
  const records = patched
    ? rows.records
    : [...rows.records, ...rows.patches.map((patch) => patch.record)];
  const keepIds = [
    ...records.map((r) => r.id),
    ...rows.keptIds,
    ...(patched ? rows.patches.map((patch) => patch.id) : []),
  ];
  if (records.length > 0) {
    if (patchPaths.length) assertOrdinarySources(records.map((r) => r.path));
    await db.insertBatch(records);
  }
  const paths = typeof deletes === "function" ? await deletes() : deletes;
  if (paths.length === 0) return;
  if (keepIds.length > 0) await db.deletePathsExcludingIds(paths, keepIds);
  else await db.deletePaths(paths);
}
