import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { VectorRecord } from "../src/lib/store/types";
import { VectorDB } from "../src/lib/store/vector-db";

const DIM = 8;

function record(file: string, i: number): VectorRecord {
  return {
    id: `${path.basename(file)}-${i}`,
    path: file,
    hash: "h",
    content: `chunk ${i} of ${file}`,
    start_line: i * 10,
    end_line: i * 10 + 5,
    chunk_index: i,
    vector: Array.from({ length: DIM }, (_, d) => i + d / 10),
    colbert: Buffer.from([i, i + 1, 7]),
    colbert_scale: 1,
    defined_symbols: [`f${i}`],
  };
}

const digest = (value: unknown) =>
  createHash("sha256")
    .update(
      Buffer.isBuffer(value) || ArrayBuffer.isView(value)
        ? Buffer.from(
            (value as ArrayBufferView).buffer,
            (value as ArrayBufferView).byteOffset,
            (value as ArrayBufferView).byteLength,
          )
        : JSON.stringify(
            value && typeof value === "object" && "toArray" in value
              ? Array.from((value as any).toArray())
              : value,
          ),
    )
    .digest("hex");

describe("VectorDB.patchRowPositions", () => {
  let dir: string;
  let db: VectorDB;
  const file = "/repo/src/a.ts";

  beforeEach(async () => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-patch-"));
    db = new VectorDB(dir, DIM);
    db.markIndexOwner();
    await db.insertBatch(Array.from({ length: 6 }, (_, i) => record(file, i)));
    await db.insertBatch(
      Array.from({ length: 4 }, (_, i) => record("/repo/src/b.ts", i)),
    );
    await (db as any).maintenancePromise;
  });

  afterEach(async () => {
    await db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  async function state() {
    const table = await db.ensureTable();
    const schema = await table.schema();
    const rows = await table
      .query()
      .select(schema.fields.map((f) => f.name))
      .toArray();
    const stats = await table.stats();
    const pathIndex = await table.indexStats("path_idx");
    const out = {
      version: await table.version(),
      fragments: stats.fragmentStats.numFragments,
      rows: stats.numRows,
      deleted: stats.numDeletedRows,
      pathUnindexed: pathIndex?.numUnindexedRows,
      byId: new Map(
        rows.map((r: any) => [
          String(r.id),
          Object.fromEntries(
            schema.fields.map((f) => [f.name, digest(r[f.name])]),
          ),
        ]),
      ),
      positions: new Map(
        rows.map((r: any) => [
          String(r.id),
          [r.start_line, r.end_line, r.chunk_index],
        ]),
      ),
    };
    table.close();
    return out;
  }

  const moves = [
    { id: "a.ts-1", start_line: 12, end_line: 17, chunk_index: 2 },
    { id: "a.ts-4", start_line: 42, end_line: 47, chunk_index: 5 },
  ];

  it("refuses newly private sources at the LanceDB insert and patch gates", async () => {
    const source = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-source-"));
    try {
      await db.ensurePathIndex();
      await db.ensureIdIndex();
      const before = await state();
      const held = path.join(source, "a.ts");
      fs.writeFileSync(path.join(source, ".gmax-private"), "");
      await expect(db.insertBatch([record(held, 10)])).rejects.toThrow(/private root policy/);
      await expect(db.patchRowPositions(moves, moves.map(() => held)))
        .rejects.toThrow(/private root policy/);
      const after = await state();
      expect(after.version).toBe(before.version);
      expect(after.byId).toEqual(before.byId);
    } finally {
      fs.rmSync(source, { recursive: true, force: true });
    }
  });

  it("with id_idx, changes only the 3 position columns in place", async () => {
    await db.ensurePathIndex();
    await db.ensureIdIndex();
    const before = await state();
    expect(before.rows).toBe(10);

    expect(await db.patchRowPositions(moves, moves.map(() => file))).toBe(true);

    const after = await state();
    expect(after.version).toBeGreaterThan(before.version);
    expect(after.fragments).toBe(before.fragments);
    expect(after.rows).toBe(before.rows);
    expect(after.deleted).toBe(before.deleted);
    expect(after.deleted).toBe(0);
    expect(after.pathUnindexed).toBe(before.pathUnindexed);
    for (const [id, columns] of before.byId) {
      const now = after.byId.get(id)!;
      const move = moves.find((m) => m.id === id);
      for (const [name, value] of Object.entries(columns)) {
        if (move && ["start_line", "end_line", "chunk_index"].includes(name))
          continue;
        expect([id, name, now[name]]).toEqual([id, name, value]);
      }
      expect(after.positions.get(id)).toEqual(
        move
          ? [move.start_line, move.end_line, move.chunk_index]
          : before.positions.get(id),
      );
    }
  });

  it("without id_idx, writes nothing and reports it could not patch", async () => {
    const table = await db.ensureTable();
    const indexes = (await table.listIndices()).map((i) => i.name);
    table.close();
    if (indexes.includes("id_idx")) {
      const handle = await db.ensureTable();
      await handle.dropIndex("id_idx");
      handle.close();
    }
    const before = await state();

    expect(await db.patchRowPositions(moves, moves.map(() => file))).toBe(false);

    const after = await state();
    expect(after.version).toBe(before.version);
    expect(after.positions).toEqual(before.positions);
  });
});
