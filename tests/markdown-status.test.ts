import * as fs from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { CONFIG } from "../src/config";
import { ProjectBatchProcessor } from "../src/lib/index/batch-processor";
import {
  CURRENT_META_HASH_VERSION,
  reconcileMetaEntry,
} from "../src/lib/index/cache-coherence";
import { TreeSitterChunker } from "../src/lib/index/chunker";
import { embeddingReuseKey } from "../src/lib/index/embedding-reuse";
import { ProjectFilePolicy } from "../src/lib/index/file-policy";
import {
  markdownDocStatus,
  readMarkdownDocStatus,
} from "../src/lib/index/markdown-status";
import { refreshMarkdownDocStatus } from "../src/lib/index/markdown-status-refresh";
import { chunkSource, prepareChunks } from "../src/lib/index/prepared-chunks";
import { createWalkState } from "../src/lib/index/walker";
import { docStatusTag } from "../src/lib/output/doc-status";
import { Searcher } from "../src/lib/search/searcher";
import { MetaCache } from "../src/lib/store/meta-cache";
import type { VectorRecord } from "../src/lib/store/types";
import { VectorDB } from "../src/lib/store/vector-db";
import {
  computeContentHash,
  readFileSnapshot,
} from "../src/lib/utils/file-utils";
import { getWorkerPool, type WorkerPool } from "../src/lib/workers/pool";

const DIM = 384;
const VECTOR = Array(DIM).fill(0.5);

let directory: string;
let root: string;
let storePath: string;
let cachePath: string;
let db: VectorDB;
let cache: MetaCache;
let processor: ProjectBatchProcessor | undefined;

beforeEach(async () => {
  directory = await fs.mkdtemp(join(tmpdir(), "gmax-doc-status-"));
  root = join(directory, "repo");
  await fs.mkdir(root);
  storePath = join(directory, "store");
  cachePath = join(directory, "meta.lmdb");
  db = new VectorDB(storePath, DIM);
  cache = new MetaCache(cachePath);
});

afterEach(async () => {
  await processor?.close();
  processor = undefined;
  await cache.close();
  await db.close();
  await fs.rm(directory, { recursive: true, force: true });
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
});

it.each([
  ["---\nstatus: archived\n---\n# Title\n", "archived"],
  ['---\nstatus: "deprecated" # Retired\n---', "deprecated"],
  ["\uFEFF---\r\n'status': 'outdated'\r\n---\r\n", "outdated"],
  ["# Title\nstatus: outdated\n", null],
  ["---\nstatus: archived\n", null],
  ["---\ntitle: Doc\n---\nstatus: archived\n", null],
  ["---\nother:\n  status: deprecated\n---\n", null],
  ["---\nstatus: active\n---\n", null],
  ["---\nstatus: deprecated\nstatus: active\n---\n", null],
] as const)(
  "reads only a supported status in leading frontmatter %j",
  (source, expected) => {
    expect(markdownDocStatus(source)).toBe(expected);
  },
);

it("checks the full header when it crosses the initial read boundary", async () => {
  const file = join(root, "large.mdx");
  await fs.writeFile(
    file,
    `---\ntitle: ${"x".repeat(4500)}\nstatus: deprecated\n---\n`,
  );
  await expect(readMarkdownDocStatus(file, root)).resolves.toBe("deprecated");

  // The apparent closing delimiter at the buffer boundary is a partial line.
  const opening = "---\nstatus: archived\n#";
  await fs.writeFile(
    file,
    `${opening}${"x".repeat(4092 - opening.length)}\n---x\n`,
  );
  await expect(readMarkdownDocStatus(file, root)).resolves.toBeNull();
});

async function writeCached(file: string, source: string) {
  await fs.writeFile(file, source);
  const { buffer, mtimeMs, size } = await readFileSnapshot(file);
  const hash = computeContentHash(buffer, file);
  const entry = {
    hash,
    mtimeMs,
    size,
    hashVersion: CURRENT_META_HASH_VERSION,
    hasVectors: true,
  };
  cache.put(file, entry);
  return entry;
}

function record(
  file: string,
  hash: string,
  status?: VectorRecord["doc_status"],
): VectorRecord {
  return {
    id: file,
    path: file,
    hash,
    doc_status: status,
    content:
      "This guide explains how to inspect stored results and compare active reference documents.",
    start_line: 0,
    end_line: 8,
    role: "DOCS",
    chunk_type: "other",
    vector: VECTOR,
    colbert: Buffer.from([1, 2, 3]),
    colbert_scale: 1,
  };
}

function searcher(database: VectorDB) {
  return new Searcher(database, {
    encodeQuery: async () => ({
      dense: VECTOR,
      colbert: [],
      colbertDim: CONFIG.COLBERT_DIM,
    }),
    rerank: async () => [],
  });
}

it("evolves a legacy table in place and ranks the stored status outside archive folders", async () => {
  vi.stubEnv("GMAX_ARCHIVE_PENALTY", "0.5");
  const retired = join(root, "deprecated.md");
  const current = join(root, "current.md");
  await db.insertBatch([
    record(retired, "retired"),
    record(current, "current"),
  ]);
  const seeded = await db.ensureTable();
  await seeded.dropColumns(["doc_status"]);
  const legacyVersion = await seeded.version();
  seeded.close();
  await db.close();

  const readonlyDb = new VectorDB(storePath, DIM, undefined, {
    readOnly: true,
  });
  try {
    expect(await readonlyDb.hasDocStatusColumn()).toBe(false);
    const result = await searcher(readonlyDb).search(
      "compare stored results",
      10,
    );
    expect(result.data.map((hit) => hit.docStatus)).toEqual([null, null]);
    expect(await readonlyDb.hasDocStatusColumn()).toBe(false);
  } finally {
    await readonlyDb.close();
  }

  db = new VectorDB(storePath, DIM);
  const evolved = await db.ensureTable();
  const field = (await evolved.schema()).fields.find(
    (f) => f.name === "doc_status",
  );
  expect(field?.nullable).toBe(true);
  expect(field?.type.toString()).toBe("Utf8");
  const rows = await evolved.query().select(["id", "doc_status"]).toArray();
  expect(rows.map((row) => row.doc_status)).toEqual([null, null]);
  expect(await evolved.version()).toBe(legacyVersion + 1);
  evolved.close();
  const reopened = await db.ensureTable();
  expect(await reopened.version()).toBe(legacyVersion + 1);
  await reopened.update({
    where: "hash = 'retired'",
    values: { doc_status: "deprecated" },
  });
  reopened.close();

  const instance = searcher(db);
  const { data } = await instance.search("compare stored results", 10, {
    explain: true,
  });
  expect(data[0].metadata?.path).toBe(current);
  expect(data[1].metadata?.path).toBe(retired);
  expect(data[1].docStatus).toBe("deprecated");
  expect(data[1].scoreBreakdown?.archive).toBe(0.5);
  expect(docStatusTag(data[1].docStatus)).toContain("[DEPRECATED]");

  const history = await instance.search("compare stored results", 10, {
    explain: true,
    history: true,
  });
  const historicalHit = history.data.find(
    (hit) => hit.metadata?.path === retired,
  );
  expect(historicalHit?.docStatus).toBe("deprecated");
  expect(historicalHit?.scoreBreakdown?.archive).toBe(1);
});

it("commits targeted refresh work atomically and recovers it after reopening", async () => {
  const retired = join(root, "retired.md");
  const current = join(root, "current.mdx");
  const code = join(root, "sample.txt");
  const retiredMeta = await writeCached(
    retired,
    "---\nstatus: outdated\n---\n# Retired",
  );
  const currentMeta = await writeCached(
    current,
    "# Current\nstatus: deprecated",
  );
  const codeMeta = await writeCached(code, "---\nstatus: archived\n---\n");
  await cache.flushed();
  await db.insertBatch([
    record(retired, retiredMeta.hash),
    record(current, currentMeta.hash),
    record(code, codeMeta.hash),
  ]);
  const paths = new Set([retired, current, code]);
  const policy = new ProjectFilePolicy(root);
  const refresh = (aborted = () => false) =>
    refreshMarkdownDocStatus(
      policy,
      cache,
      db,
      paths,
      paths,
      createWalkState(),
      aborted,
    );
  vi.spyOn(db, "hasDocStatusColumn").mockResolvedValueOnce(false);
  await expect(refresh()).rejects.toThrow("requires the doc_status column");
  expect(cache.hasDocStatusRefresh(root)).toBe(false);

  const classify = policy.classifyFile.bind(policy);
  let interrupted = false;
  vi.spyOn(policy, "classifyFile").mockImplementationOnce(async (file) => {
    const result = await classify(file);
    interrupted = true;
    return result;
  });
  await refresh(() => interrupted);
  await cache.close();
  cache = new MetaCache(cachePath);
  expect(cache.hasDocStatusRefresh(root)).toBe(false);
  expect(cache.get(retired)).toEqual(retiredMeta);

  await refresh();
  // A watcher cache stamp prepared before the scan must not erase the mark.
  cache.put(retired, retiredMeta);
  await cache.flushed();
  await cache.close();
  cache = new MetaCache(cachePath);
  expect(cache.hasDocStatusRefresh(root)).toBe(true);
  expect(await cache.getAllKeys()).toEqual(paths);
  expect(await cache.getKeysWithPrefix(`${root}/`)).toEqual(paths);
  expect(cache.get(current)).toEqual(currentMeta);
  expect(cache.get(code)).toEqual(codeMeta);
  expect(reconcileMetaEntry(retired, cache.get(retired), true, null)).toEqual({
    action: "reprocess",
    mustRewriteVectors: true,
  });

  const fixtureRecord = record(retired, retiredMeta.hash, "outdated");
  const workerPool = {
    ...getWorkerPool(),
    processFile: vi.fn(async () => ({
      vectors: [{ ...fixtureRecord, id: "refreshed" }],
      hash: retiredMeta.hash,
      mtimeMs: retiredMeta.mtimeMs,
      size: retiredMeta.size,
    })),
    isHealthy: () => true,
  } as unknown as WorkerPool;
  processor = new ProjectBatchProcessor({
    projectRoot: root,
    vectorDb: db,
    metaCache: cache,
    workerPool,
  });
  processor.handleFileEvent("change", retired, {
    forceReprocess: true,
    workKind: "catchup",
  });
  await (processor as any).processBatch(new AbortController().signal);
  await cache.flushed();
  expect(cache.get(retired)).toEqual({
    ...retiredMeta,
    docStatusRefresh: "indexed",
    generation: expect.any(String),
  });
  const table = await db.ensureTable();
  const refreshed = await table
    .query()
    .where("id = 'refreshed'")
    .select(["doc_status"])
    .toArray();
  expect(refreshed.map((row) => row.doc_status)).toEqual(["outdated"]);
  table.close();

  const calls = vi.mocked(policy.classifyFile).mock.calls.length;
  await refresh();
  expect(vi.mocked(policy.classifyFile)).toHaveBeenCalledTimes(calls);
  expect(cache.get(retired)).toEqual({
    ...retiredMeta,
    docStatusRefresh: "indexed",
    generation: expect.any(String),
  });
});

it("sets and clears status on all rows, including chunks with reused embeddings", async () => {
  const file = join(root, "guide.MDX");
  const chunker = new TreeSitterChunker();
  await chunker.init();
  const title = "# Reference";
  const body = Array.from(
    { length: 200 },
    (_, index) =>
      `Row ${index} documents how to check a record, interpret the status, and compare the result.`,
  ).join("\n");
  const worker = vi.fn(
    async (input: { path: string; reusableKeys?: string[] }) => {
      const { buffer, mtimeMs, size } = await readFileSnapshot(input.path);
      const hash = computeContentHash(buffer, input.path);
      const source = buffer.toString("utf8");
      const chunks = await chunkSource(chunker, input.path, source);
      const prepared = prepareChunks(input.path, hash, chunks);
      const reusable = new Set(input.reusableKeys);
      const reused: { index: number; key: string }[] = [];
      const vectors = prepared.map((chunk, index) => {
        const key = embeddingReuseKey(chunk.content);
        if (reusable.has(key)) reused.push({ index, key });
        return {
          ...chunk,
          vector: VECTOR,
          colbert: Buffer.from([1, 2, 3]),
          colbert_scale: 1,
        };
      });
      return { vectors, hash, mtimeMs, size, reused };
    },
  );
  const workerPool = {
    ...getWorkerPool(),
    processFile: worker,
    isHealthy: () => true,
  } as unknown as WorkerPool;
  processor = new ProjectBatchProcessor({
    projectRoot: root,
    vectorDb: db,
    metaCache: cache,
    workerPool,
  });

  async function index(value: string) {
    await fs.writeFile(file, `---\nstatus: ${value}\n---\n${title}\n${body}`);
    const batch = processor as any;
    processor!.handleFileEvent("change", file);
    for (const work of batch.pendingWork.values()) {
      if (work.save) {
        work.save.firstPendingAt -= 10_000;
        work.save.lastEventAt -= 10_000;
      }
    }
    await batch.processBatch(new AbortController().signal);
    await cache.flushed();
    const table = await db.ensureTable();
    try {
      const rows = await table
        .query()
        .select(["doc_status", "id", "is_anchor"])
        .toArray();
      return rows.map((row) => ({
        status: row.doc_status,
        id: row.id,
        anchor: row.is_anchor,
      }));
    } finally {
      table.close();
    }
  }

  const active = await index("current   ");
  expect(active.length).toBeGreaterThan(2);
  expect(active.some((row) => row.anchor)).toBe(true);
  expect(new Set(active.map((row) => row.status))).toEqual(new Set([null]));
  const retired = await index("deprecated");
  expect(new Set(retired.map((row) => row.status))).toEqual(
    new Set(["deprecated"]),
  );
  expect((await worker.mock.results[1].value).reused.length).toBeGreaterThan(0);
  expect(retired.some((row) => active.some((old) => old.id === row.id))).toBe(
    false,
  );
  const cleared = await index("current   ");
  expect(new Set(cleared.map((row) => row.status))).toEqual(new Set([null]));
  expect((await worker.mock.results[2].value).reused.length).toBeGreaterThan(0);
  expect(cleared.some((row) => retired.some((old) => old.id === row.id))).toBe(
    false,
  );
});
