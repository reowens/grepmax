import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ProjectBatchProcessor } from "../src/lib/index/batch-processor";
import { embeddingReuseKey } from "../src/lib/index/embedding-reuse";
import {
  keepStoredRows,
  keptRowKey,
  type RowWriter,
  rowPosition,
  writeRows,
} from "../src/lib/index/kept-rows";
import { prepareChunks } from "../src/lib/index/prepared-chunks";
import type { VectorRecord } from "../src/lib/store/types";
import { VectorDB } from "../src/lib/store/vector-db";
import { computeContentHash } from "../src/lib/utils/file-utils";
import { getWorkerPool } from "../src/lib/workers/pool";

const DIM = 384;

// A worker stand-in: one chunk per blank-line-separated block, with the
// neighbour context and symbol columns the real row preparation fills.
function fakeWorker(input: { path: string; reusableKeys?: string[] }) {
  const buffer = fs.readFileSync(input.path);
  const stat = fs.statSync(input.path);
  const lines = buffer.toString("utf8").split("\n");
  const blocks: { text: string; start: number; end: number }[] = [];
  let start = -1;
  lines.forEach((line, i) => {
    if (line.trim() && start < 0) start = i;
    if ((!line.trim() || i === lines.length - 1) && start >= 0) {
      const end = line.trim() ? i : i - 1;
      blocks.push({
        text: lines.slice(start, end + 1).join("\n"),
        start,
        end,
      });
      start = -1;
    }
  });
  const reusable = new Set(input.reusableKeys ?? []);
  const reused: { index: number; key: string }[] = [];
  const contents = blocks.map((b) => `// ${input.path}\n${b.text}`);
  const vectors = blocks.map((block, i): VectorRecord => {
    const key = embeddingReuseKey(contents[i]);
    const isReused = reusable.has(key);
    if (isReused) reused.push({ index: i, key });
    return {
      id: `${Math.random()}`,
      path: input.path,
      hash: computeContentHash(buffer, input.path),
      content: contents[i],
      display_text: contents[i],
      context_prev: contents[i - 1],
      context_next: contents[i + 1],
      start_line: block.start,
      end_line: block.end,
      chunk_index: i,
      is_anchor: false,
      chunk_type: "function",
      complexity: 0.3,
      is_exported: true,
      defined_symbols: [block.text.split(/\s/)[0]],
      referenced_symbols: ["shared"],
      role: "DEFINITION",
      vector: isReused ? new Float32Array() : new Float32Array(DIM).fill(0.5),
      colbert: isReused ? Buffer.alloc(0) : Buffer.from([1, 2, 3]),
      colbert_scale: 1,
    };
  });
  return {
    vectors,
    hash: computeContentHash(buffer, input.path),
    mtimeMs: stat.mtimeMs,
    size: stat.size,
    ...(reused.length ? { reused } : {}),
  };
}

describe("keepStoredRows", () => {
  const record = (
    id: string,
    content = "same",
    start_line = 1,
    chunk_index = 0,
  ): VectorRecord => ({
    id,
    path: "/repo/a.ts",
    hash: "new",
    content,
    start_line,
    end_line: start_line + 1,
    chunk_index,
    vector: [],
    colbert: [],
    colbert_scale: 1,
  });
  const storedRow = (id: string, row: VectorRecord) => ({
    id,
    key: keptRowKey(row),
    position: rowPosition(row),
  });

  it("matches one stored row per record, so extra copies are left to delete", () => {
    const stored = ["s1", "s2", "s3"].map((id) => storedRow(id, record("x")));

    const write = keepStoredRows(
      [record("n1"), record("n2", "same", 1, 1)],
      [0, 1],
      stored,
    );

    expect(write.records).toEqual([]);
    expect(write.keptIds).toHaveLength(1);
    expect(write.patches).toHaveLength(1);
    expect(new Set([...write.keptIds, write.patches[0].id]).size).toBe(2);
  });

  it("keeps nothing for a record whose embedding was not reused", () => {
    const stored = [storedRow("s1", record("x"))];

    const write = keepStoredRows([record("n1")], [], stored);

    expect(write).toEqual({
      records: [record("n1")],
      keptIds: [],
      patches: [],
    });
  });

  it("keeps a row whose lines moved and patches its position", () => {
    const stored = [storedRow("s1", record("x", "body", 4, 1))];
    const moved = record("n1", "body", 9, 3);

    const write = keepStoredRows([moved], [0], stored);

    expect(write.records).toEqual([]);
    expect(write.keptIds).toEqual([]);
    expect(write.patches).toEqual([{ id: "s1", record: moved }]);
  });

  it("keeps a row at the same position with no patch", () => {
    const stored = [storedRow("s1", record("x", "body", 4, 1))];

    const write = keepStoredRows([record("n1", "body", 4, 1)], [0], stored);

    expect(write).toEqual({ records: [], keptIds: ["s1"], patches: [] });
  });

  it("rewrites a row whose content changed", () => {
    const stored = [storedRow("s1", record("x", "body", 4, 1))];
    const changed = { ...record("n1", "body", 4, 1), defined_symbols: ["f"] };

    const write = keepStoredRows([changed], [0], stored);

    expect(write).toEqual({ records: [changed], keptIds: [], patches: [] });
  });

  it("pairs identical chunks in order, so each stored row keeps the nearest copy", () => {
    // Stored copies at chunks 1 and 3, read back in any order; a chunk is
    // added at the top, so both move down by one.
    const stored = [
      storedRow("second", record("x", "dup", 30, 3)),
      storedRow("first", record("x", "dup", 10, 1)),
    ];
    const records = [
      record("top", "new", 1, 0),
      record("n1", "dup", 12, 2),
      record("n2", "dup", 32, 4),
    ];

    const write = keepStoredRows(records, [1, 2], stored);

    expect(write.records).toEqual([records[0]]);
    expect(write.patches.map((p) => [p.id, p.record.id])).toEqual([
      ["first", "n1"],
      ["second", "n2"],
    ]);
  });
});

describe("writeRows", () => {
  const moved: VectorRecord = {
    id: "new-id",
    path: "/repo/a.ts",
    hash: "h",
    content: "body",
    start_line: 9,
    end_line: 10,
    chunk_index: 3,
    vector: [],
    colbert: [],
    colbert_scale: 1,
  };
  const writer = (patch?: boolean) => {
    const calls: string[] = [];
    const db: RowWriter = {
      insertBatch: vi.fn(async () => {
        calls.push("insert");
      }),
      deletePaths: vi.fn(async () => {
        calls.push("delete");
      }),
      deletePathsExcludingIds: vi.fn(async () => {
        calls.push("delete");
      }),
      ...(patch === undefined
        ? {}
        : {
            patchRowPositions: vi.fn(async () => {
              calls.push("patch");
              return patch;
            }),
          }),
    };
    return { db, calls };
  };

  it.each(["insert", "patch"])("refuses a queued %s if an ancestor was marked", async (action) => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-queued-"));
    try {
      const { db, calls } = writer(true);
      const record = { ...moved, path: path.join(root, "src", "a.ts") };
      fs.writeFileSync(path.join(root, ".gmax-private"), "");
      await expect(writeRows(db, {
        records: action === "insert" ? [record] : [],
        patches: action === "patch" ? [{ id: "stored", record }] : [],
        keptIds: [],
      }, [record.path])).rejects.toThrow(/private root policy/);
      expect(calls).toEqual([]);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it("refuses a queued source replaced with a symlink", async () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-queued-"));
    try {
      const { db, calls } = writer(true);
      const record = { ...moved, path: path.join(root, "file.ts") };
      fs.symlinkSync(path.join(root, "missing.ts"), record.path);
      await expect(writeRows(db, { records: [record], patches: [], keptIds: [] }, []))
        .rejects.toThrow(/private root policy/);
      expect(calls).toEqual([]);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it.each([true, false])("rechecks queued inserts after an awaited patch (patched=%s)", async (patched) => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-queued-"));
    try {
      const { db, calls } = writer(patched);
      const record = { ...moved, path: path.join(root, "a.ts") };
      db.patchRowPositions = async () => {
        fs.writeFileSync(path.join(root, ".gmax-private"), "");
        return patched;
      };
      await expect(writeRows(db, {
        records: patched ? [record] : [],
        patches: [{ id: "stored", record }],
        keptIds: [],
      }, [record.path])).rejects.toThrow(/private root policy/);
      expect(calls).toEqual([]);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it("patches, then inserts, then deletes, keeping the patched row", async () => {
    const { db, calls } = writer(true);
    const fresh = { ...moved, id: "fresh", content: "other" };

    await writeRows(
      db,
      {
        records: [fresh],
        keptIds: ["kept"],
        patches: [{ id: "stored", record: moved }],
      },
      ["/repo/a.ts"],
    );

    expect(calls).toEqual(["patch", "insert", "delete"]);
    expect(db.patchRowPositions).toHaveBeenCalledWith([
      { id: "stored", start_line: 9, end_line: 10, chunk_index: 3 },
    ], [moved.path]);
    expect(db.insertBatch).toHaveBeenCalledWith([fresh]);
    expect(db.deletePathsExcludingIds).toHaveBeenCalledWith(
      ["/repo/a.ts"],
      ["fresh", "kept", "stored"],
    );
  });

  it.each([
    ["the store has no id index", false],
    ["the writer cannot patch", undefined],
  ])("writes a moved row anew when %s", async (_label, patch) => {
    const { db } = writer(patch);

    await writeRows(
      db,
      { records: [], keptIds: [], patches: [{ id: "stored", record: moved }] },
      ["/repo/a.ts"],
    );

    expect(db.insertBatch).toHaveBeenCalledWith([moved]);
    expect(db.deletePathsExcludingIds).toHaveBeenCalledWith(
      ["/repo/a.ts"],
      ["new-id"],
    );
  });
});

describe("neighbour text", () => {
  it("is empty on every prepared row", () => {
    const rows = prepareChunks("/repo/a.ts", "h", [
      { content: "one", context: [], startLine: 0, endLine: 0, chunkIndex: 0 },
      { content: "two", context: [], startLine: 2, endLine: 2, chunkIndex: 1 },
      {
        content: "three",
        context: [],
        startLine: 4,
        endLine: 4,
        chunkIndex: 2,
      },
    ] as any);

    expect(rows.map((r) => [r.context_prev, r.context_next])).toEqual([
      ["", ""],
      ["", ""],
      ["", ""],
    ]);
  });
});

describe("kept rows across a file edit", () => {
  let dir: string;
  let file: string;
  let db: VectorDB;
  let meta: Map<string, any>;
  let processor: ProjectBatchProcessor;
  const pool = getWorkerPool() as any;

  beforeEach(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-kept-"));
    file = path.join(dir, "sample.ts");
    db = new VectorDB(path.join(dir, "store"), DIM);
    db.compactIfNeeded = vi.fn(async () => false);
    meta = new Map();
    pool.processFile.mockReset();
    pool.processFile.mockImplementation(async (input: any) =>
      fakeWorker(input),
    );
    pool.isHealthy = vi.fn(() => true);
    processor = new ProjectBatchProcessor({
      projectRoot: dir,
      vectorDb: db,
      metaCache: {
        get: (p: string) => meta.get(p),
        put: (p: string, e: unknown) => meta.set(p, e),
        delete: (p: string) => meta.delete(p),
      } as any,
    });
  });

  afterEach(async () => {
    await processor.close();
    await db.close();
    pool.processFile.mockReset();
    delete pool.isHealthy;
    fs.rmSync(dir, { recursive: true, force: true });
  });

  async function pass(
    content: string | null,
    event: "change" | "unlink" = "change",
  ) {
    if (content !== null) fs.writeFileSync(file, content);
    const p = processor as any;
    p.retryAt.clear();
    processor.handleFileEvent(event, file);
    for (const work of p.pendingWork.values()) {
      if (work.save)
        work.save = {
          firstPendingAt: Date.now() - 10_000,
          lastEventAt: Date.now() - 2_000,
        };
    }
    await p.processBatch(new AbortController().signal);
  }

  async function rows() {
    const table = await db.ensureTable();
    const all = await table
      .query()
      .select(["id", "path", "content", "start_line", "end_line", "hash"])
      .toArray();
    return all
      .map((r: any) => ({
        id: String(r.id),
        text: String(r.content).split("\n").slice(1).join("\n"),
        start: r.start_line,
        end: r.end_line,
        hash: String(r.hash),
      }))
      .sort((a, b) => a.start - b.start);
  }

  it("keeps both rows of 2 identical chunks when the end of the file changes", async () => {
    await pass("alpha\n\nsame\n\nsame\n\nspacer\n\nomega 1\n");
    const before = await rows();
    expect(before.map((r) => r.text)).toEqual([
      "alpha",
      "same",
      "same",
      "spacer",
      "omega 1",
    ]);

    await pass("alpha\n\nsame\n\nsame\n\nspacer\n\nomega 2\n");
    const after = await rows();

    expect(after.map((r) => r.text)).toEqual([
      "alpha",
      "same",
      "same",
      "spacer",
      "omega 2",
    ]);
    expect(after.slice(0, 3).map((r) => r.id)).toEqual(
      before.slice(0, 3).map((r) => r.id),
    );
  });

  it("an edit at the end keeps the rows above it and writes only the rest", async () => {
    await pass("one\n\ntwo\n\nthree\n\nfour\n");
    const before = await rows();
    const insert = vi.spyOn(db, "insertBatch");

    await pass("one\n\ntwo\n\nthree\n\nfour changed\n");
    const after = await rows();

    expect(after.slice(0, 2).map((r) => r.id)).toEqual(
      before.slice(0, 2).map((r) => r.id),
    );
    expect(after[2].id).toBe(before[2].id);
    expect(after[3].id).not.toBe(before[3].id);
    expect(insert.mock.calls.flat(1).flat()).toHaveLength(1);
    expect(after).toHaveLength(4);
  });

  it("a reprocess of unchanged chunks writes no rows", async () => {
    await pass("one\n\ntwo\n");
    const before = await rows();
    const entry = meta.get(file);
    meta.set(file, { ...entry, hash: "stale", size: entry.size + 1 });
    const insert = vi.spyOn(db, "insertBatch");

    await pass(null);

    expect(insert).not.toHaveBeenCalled();
    expect((await rows()).map((r) => r.id)).toEqual(before.map((r) => r.id));
    expect(meta.get(file).hash).toBe(before[0].hash);
  });

  it("without an id index, a line added at the top rewrites the rows below", async () => {
    await pass("one\n\ntwo\n\nthree\n");
    const before = await rows();

    await pass("// header\n\none\n\ntwo\n\nthree\n");
    const after = await rows();

    expect(after.map((r) => [r.text, r.start, r.end])).toEqual([
      ["// header", 0, 0],
      ["one", 2, 2],
      ["two", 4, 4],
      ["three", 6, 6],
    ]);
    const old = new Set(before.map((r) => r.id));
    expect(after.filter((r) => old.has(r.id))).toEqual([]);
  });

  it("with an id index, a line added at the top keeps the rows below and patches their lines", async () => {
    db.markIndexOwner();
    await pass("one\n\ntwo\n\nthree\n");
    // The owner's index check after a write, then one more for a check that
    // ran before the rows landed.
    await (db as any).maintenancePromise;
    await db.ensureIdIndex();
    const table = await db.ensureTable();
    expect((await table.listIndices()).map((i) => i.name)).toContain("id_idx");
    const before = await rows();
    const insert = vi.spyOn(db, "insertBatch");
    const patch = vi.spyOn(db, "patchRowPositions");

    await pass("// header\n\none\n\ntwo\n\nthree\n");
    const after = await rows();

    expect(after.map((r) => [r.text, r.start, r.end])).toEqual([
      ["// header", 0, 0],
      ["one", 2, 2],
      ["two", 4, 4],
      ["three", 6, 6],
    ]);
    expect(after.slice(1).map((r) => r.id)).toEqual(before.map((r) => r.id));
    expect(patch).toHaveBeenCalledOnce();
    expect(patch.mock.calls[0][0]).toHaveLength(3);
    expect(insert.mock.calls.flat(1).flat()).toHaveLength(1);
    const stored = await (await db.ensureTable())
      .query()
      .select(["content", "chunk_index", "context_prev", "context_next"])
      .toArray();
    expect(
      stored
        .map((r: any) => [r.chunk_index, r.context_prev, r.context_next])
        .sort(),
    ).toEqual([
      [0, "", ""],
      [1, "", ""],
      [2, "", ""],
      [3, "", ""],
    ]);
  });

  it("clears the duplicates of an insert whose delete failed on the next pass", async () => {
    await pass("one\n\ntwo\n\nthree\n");
    const failOnce = vi
      .spyOn(db, "deletePathsExcludingIds")
      .mockRejectedValueOnce(new Error("crash between insert and delete"));
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});

    await pass("one\n\ntwo\n\nthree changed\n");
    expect((await rows()).length).toBeGreaterThan(3);
    expect(failOnce).toHaveBeenCalledOnce();

    await pass(null);
    const after = await rows();
    expect(after.map((r) => r.text)).toEqual(["one", "two", "three changed"]);
    expect(new Set(after.map((r) => r.id)).size).toBe(3);
    errors.mockRestore();
  });

  it("deleting the file removes all its rows", async () => {
    await pass("one\n\ntwo\n");
    expect(await rows()).toHaveLength(2);
    fs.rmSync(file);

    await pass(null, "unlink");

    expect(await rows()).toEqual([]);
    expect(meta.has(file)).toBe(false);
  });
});
