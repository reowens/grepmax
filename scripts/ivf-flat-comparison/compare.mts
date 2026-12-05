import { createHash, randomUUID } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import type { Connection, QueryExecutionOptions, Table } from "@lancedb/lancedb";
import type { SearchIntent } from "../../src/lib/search/intent";
import type { SearchFilter } from "../../src/lib/store/types";
import type { WorkerPool } from "../../src/lib/workers/pool";
import {
  admitPaths,
  allocatedTree,
  emit,
  GIB,
  installedRuntime,
  need,
  type Question,
  readEncodings,
  readInputs,
  requireGuard,
  type Snapshot,
  TABLE,
  validateSourceManifest,
  verifySkiplist,
} from "./admission.mts";

const CANDIDATES = 500;
const FINAL_LIMIT = 10;
const PROBES = { minimum: 20, maximum: 200 };
const ANN_INDEX = "vector_idx";
const MAX_DISK_DELTA = 4 * GIB;
const MIN_FREE_BYTES = 10 * GIB;

type Arm = "exact" | "ivf";
type Scope = {
  group: string;
  prefix: string;
  filters?: SearchFilter;
  where: string;
};
type SearchCase = {
  question: Question;
  expectedPath: string;
  projectRoot: string;
  intent: SearchIntent;
  scope: Scope;
};
type Candidate = { id: string; path: string; _score?: number };
type SearchTiming = NonNullable<InstanceType<
  typeof import("../../src/lib/search/searcher").Searcher
>["lastTimings"]>;
type Measurement = {
  timing: SearchTiming;
  candidateIds: string[];
  ftsDigest: string;
  topPaths: string[];
  rank: number;
};
type Pair = {
  group: string;
  exact: Measurement;
  ivf: Measurement;
  overlap: number;
};

function writeBytes(): number {
  const text = fs.readFileSync("/proc/self/io", "utf8");
  const match = /^write_bytes:\s+(\d+)$/m.exec(text);
  need(match && Number.isSafeInteger(Number(match[1])), "Unavailable workload write bytes");
  return Number(match[1]);
}

function freeBytes(store: string): number {
  const { bsize, bavail } = fs.statfsSync(store);
  const value = bsize * bavail;
  need(bsize > 0 && Number.isSafeInteger(value) && value >= 0, "Unavailable filesystem free bytes");
  return value;
}

function ownedRssBytes(): number {
  const supervisor = fs.readFileSync(`/proc/${process.ppid}/status`, "utf8");
  const rss = /^VmRSS:\s+(\d+) kB$/m.exec(supervisor);
  need(rss && Number.isSafeInteger(Number(rss[1]) * 1024), "Unavailable guard RSS");
  return Number(rss[1]) * 1024 + process.memoryUsage.rss();
}

function diskWatch(store: string, checkIdentity: () => void) {
  const startingFreeBytes = freeBytes(store);
  const startingWriteBytes = writeBytes();
  let maximumRssBytes = 0;
  let minimumFreeBytes = startingFreeBytes;
  let writtenBytes = 0;
  const sample = () => {
    checkIdentity();
    const free = freeBytes(store);
    minimumFreeBytes = Math.min(minimumFreeBytes, free);
    writtenBytes = writeBytes() - startingWriteBytes;
    maximumRssBytes = Math.max(maximumRssBytes, ownedRssBytes());
    need(writtenBytes >= 0 && free >= MIN_FREE_BYTES && writtenBytes < MAX_DISK_DELTA &&
      startingFreeBytes - free < MAX_DISK_DELTA,
      `Disk limit reached: free=${free}, start=${startingFreeBytes}, written=${writtenBytes}`);
    return { startingFreeBytes, minimumFreeBytes, writtenBytes, maximumRssBytes };
  };
  sample();
  const timer = setInterval(() => {
    try {
      sample();
    } catch (error) {
      fs.writeSync(2, JSON.stringify({ event: "inconclusive", reason: String(error) }) + "\n");
      // A native index build could still be writing. The operation guard owns cleanup.
      process.exit(1);
    }
  }, 100);
  return {
    sample,
    resetRssPeak: () => { maximumRssBytes = ownedRssBytes(); },
    close: () => clearInterval(timer),
  };
}

function inScope(scope: Scope, file: string): boolean {
  const language = scope.filters?.language;
  return file.startsWith(scope.prefix) && path.posix.normalize(file) === file &&
    (!language || file.endsWith(`.${language}`));
}

function compareIndexStats(actual: Awaited<ReturnType<Table["indexStats"]>>,
  expected: Snapshot["indexes"]["path"]): void {
  need(actual?.numIndexedRows === expected.indexedRows &&
    actual.numUnindexedRows === expected.unindexedRows,
    `Snapshot index coverage changed: ${expected.name}`);
}

async function validateTable(table: Table, snapshot: Snapshot, cases: SearchCase[],
  escapeSql: (value: string) => string, timeout: Partial<QueryExecutionOptions>): Promise<void> {
  need(await table.version() === snapshot.sourceVersion &&
    await table.countRows() === snapshot.rowCount, "Snapshot table version or row count changed");
  const schema = await table.schema();
  const columns = new Set(schema.fields.map(({ name }) => name));
  const searchColumns = [
    "id", "path", "hash", "chunk_index", "start_line", "end_line", "is_anchor",
    "chunk_type", "role", "complexity", "is_exported", "content", "parent_symbol",
    "referenced_symbols", "defined_symbols", "pooled_colbert_48d", "colbert",
    "colbert_scale", "doc_token_ids", "imports", "exports", "summary", "file_skeleton",
  ];
  need(searchColumns.every((name) => columns.has(name)),
    "Snapshot schema omits a production search column");
  const vector = schema.fields.find(({ name }) => name === "vector");
  const fieldType = vector?.type as { listSize?: number } | undefined;
  need(fieldType?.listSize === snapshot.generation.vectorDim,
    "Snapshot vector column contradicts the embedding generation");
  const indexes = await table.listIndices();
  need(indexes.every((index) => !index.columns.includes("vector") && index.name !== ANN_INDEX),
    "The source copy already contains a vector index");
  for (const [column, kinds, expected] of [
    ["path", ["BTREE"], snapshot.indexes.path],
    ["content", ["FTS", "INVERTED"], snapshot.indexes.content],
  ] as const) {
    need(indexes.some((index) => index.name === expected.name && index.columns.join() === column &&
      kinds.some((kind) => kind === index.indexType.toUpperCase())),
      `Missing recorded ${column} index`);
    compareIndexStats(await table.indexStats(expected.name), expected);
  }
  for (const { question, expectedPath, scope } of cases) {
    const rows = await table.query()
      .where(`(${scope.where}) AND path = '${escapeSql(expectedPath)}' AND strpos(content, '${escapeSql(question.support.excerpt)}') > 0`)
      .select(["id", "path"]).limit(1).toArray(timeout);
    need(rows.length === 1 && rows[0].path === expectedPath,
      `Snapshot has no same-scope supporting chunk for ${question.id} in ${scope.group}`);
  }
}

function verifyPlan(plan: string, arm: Arm, group: string): void {
  const usesIvf = /\b(?:ANNIvf|ANNSubIndex)\w*/i.test(plan);
  const hasFlat = /\b(?:KNNVectorDistance|KNNFlat|FlatKnn)\w*/i.test(plan);
  emit("plan", { arm, group, usesIvf, hasFlat, plan });
  need(arm === "ivf" ? usesIvf : hasFlat && !usesIvf,
    `Unexpected vector plan or planner fallback for ${group} / ${arm}`);
}

function setArm(arm: Arm): void {
  process.env.GMAX_ANN = arm === "ivf" ? "1" : "0";
}

async function appendSentinel(table: Table, sourceRowCount: number, dim: number, platformRoot: string) {
  const id = `gmax-ivf-sentinel-${randomUUID()}`;
  const file = `${platformRoot}docs/plans/${id}.md`;
  const dense = Array.from({ length: dim }, (_, index) => index % 2 ? -32.125 : 32.125);
  const schema = await table.schema();
  const content = `Fresh IVF comparison control ${id}`;
  const row = Object.fromEntries(schema.fields.map(({ name }) => [name, null]));
  Object.assign(row, {
    id, path: file, hash: createHash("sha256").update(content).digest("hex"),
    content, display_text: content, start_line: 0, end_line: 0, vector: dense,
    pooled_colbert_48d: new Array(48).fill(0), role: "DOCS", chunk_type: "chunk",
  });
  const added = await table.add([row], { mode: "append" });
  const version = await table.version();
  const stats = await table.indexStats(ANN_INDEX);
  need(added.version === version && await table.countRows() === sourceRowCount + 1 &&
    stats?.numIndexedRows === sourceRowCount && stats.numUnindexedRows === 1,
    "Could not prove exactly one fresh row outside the IVF index");
  return { id, dense, version, stats };
}

async function verifySentinel(db: Connection, control: Awaited<ReturnType<typeof appendSentinel>>,
  positive: Scope, negative: Scope, timeout: Partial<QueryExecutionOptions>): Promise<void> {
  const table = await db.openTable(TABLE, { version: control.version });
  try {
    for (const scope of [positive, negative]) {
      for (const arm of ["exact", "ivf"] as const) {
        let query = table.vectorSearch(control.dense).column("vector")
          .distanceType("l2").where(scope.where).select(["id", "path"]).limit(CANDIDATES);
        query = arm === "exact" ? query.bypassVectorIndex()
          : query.minimumNprobes(PROBES.minimum).maximumNprobes(PROBES.maximum);
        verifyPlan(await query.explainPlan(), arm, scope.group);
        const rows = await query.toArray(timeout);
        need(rows.every((row) => typeof row.path === "string" && inScope(scope, row.path)),
          `Filter leak in the ${scope.group} sentinel probe`);
        const rank = rows.findIndex((row) => row.id === control.id) + 1;
        emit("sentinel", { arm, group: scope.group, version: control.version, rank });
        need(rank === (scope === positive ? 1 : 0),
          `Fresh-row control failed for ${scope.group} / ${arm}`);
      }
    }
  } finally {
    table.close();
  }
}

const PLANNED = Symbol("captured diagnostic plan");

function instrumentQuery<T extends Pick<ReturnType<Table["vectorSearch"]>,
  "where" | "limit" | "fastSearch" | "toArray" | "explainPlan">>(
  query: T, onFilter: (where: string) => void,
  run: (native: T, options: Partial<QueryExecutionOptions> | undefined,
    fetch: () => ReturnType<T["toArray"]>) => ReturnType<T["toArray"]>,
): T {
  // These pinned SDK builders mutate and return the same instance.
  const where = query.where.bind(query);
  query.where = ((predicate: string) => {
    onFilter(predicate);
    return where(predicate);
  }) as T["where"];
  const limit = query.limit.bind(query);
  let requestedLimit: number | undefined;
  query.limit = ((count: number) => {
    requestedLimit = count;
    return limit(count);
  }) as T["limit"];
  query.fastSearch = (() => {
    throw new Error("Production search requested indexed-only retrieval");
  }) as T["fastSearch"];
  const toArray = query.toArray.bind(query);
  query.toArray = ((options?: Partial<QueryExecutionOptions>) => {
    need(requestedLimit === CANDIDATES, "Production candidate limit differs from the experiment");
    return run(query, options, () => toArray(options) as ReturnType<T["toArray"]>);
  }) as T["toArray"];
  return query;
}

function assertCandidates(rows: Candidate[], scope: Scope): void {
  need(rows.length <= CANDIDATES && rows.every((row) =>
    typeof row.id === "string" && row.id.length > 0 &&
    typeof row.path === "string" && inScope(scope, row.path)),
    `Unexpected candidate or filter leak for ${scope.group}`);
}

function orderedPairs(cases: SearchCase[], seed: number): SearchCase[] {
  const shuffled = cases.slice();
  for (let i = shuffled.length - 1; i > 0; i--) {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    const j = (seed >>> 0) % (i + 1);
    [shuffled[i], shuffled[j]] = [shuffled[j], shuffled[i]];
  }
  return shuffled;
}

function summarize(pairs: Pair[]) {
  const latency = (values: number[]) => {
    const sorted = values.sort((a, b) => a - b);
    return {
      medianMs: (sorted[Math.floor((sorted.length - 1) / 2)] +
        sorted[Math.floor(sorted.length / 2)]) / 2,
      p95Ms: sorted[Math.ceil(sorted.length * 0.95) - 1],
    };
  };
  const mean = (values: number[]) => values.reduce((sum, value) => sum + value, 0) / values.length;
  const armStats = (arm: Arm) => ({
    vector: latency(pairs.map((pair) => pair[arm].timing.vectorMs)),
    fullSearch: latency(pairs.map((pair) => pair[arm].timing.totalMs)),
    mrr10: mean(pairs.map((pair) => pair[arm].rank === 0 ? 0 : 1 / pair[arm].rank)),
  });
  return {
    pairs: pairs.length,
    exact: armStats("exact"),
    ivf: armStats("ivf"),
    exactHits: pairs.filter((pair) => pair.exact.rank > 0).length,
    lostHits: pairs.filter((pair) => pair.exact.rank > 0 && pair.ivf.rank === 0).length,
    meanOverlap: mean(pairs.map(({ overlap }) => overlap)),
    minOverlap: Math.min(...pairs.map(({ overlap }) => overlap)),
  };
}

function budgets() {
  // Use the default production settings for both arms, including automatic rerank.
  const defaults = [
    "GMAX_PRE_K", "GMAX_STAGE1_K", "GMAX_STAGE2_K", "GMAX_RERANK_TOP", "GMAX_RERANK_BLEND",
    "GMAX_MAX_PER_FILE", "GMAX_DEF_BOOST", "GMAX_CONCENTRATION_THRESHOLD",
    "GMAX_ANCHOR_PENALTY", "GMAX_TEST_PENALTY", "GMAX_DOC_PENALTY", "GMAX_ARCHIVE_PENALTY",
    "GMAX_PAGERANK", "GMAX_PR_WEIGHT", "GMAX_QUERY_TIMEOUT_MS",
    "GMAX_LANCE_INDEX_CACHE_MB", "GMAX_LANCE_METADATA_CACHE_MB",
  ];
  need(defaults.every((key) => process.env[key] === undefined),
    "Unset ranking, timeout and cache overrides to use fixed production defaults");
  process.env.GMAX_ANN_NPROBES = String(PROBES.minimum);
  process.env.GMAX_ANN_MAX_NPROBES = String(PROBES.maximum);
  process.env.GMAX_NO_DAEMON = "1";
}

async function compare(db: Connection, runtime: ReturnType<typeof installedRuntime>,
  cases: SearchCase[], seed: number, version: number, generation: Snapshot["generation"],
  encodings: ReturnType<typeof readEncodings>, timeout: Partial<QueryExecutionOptions>) {
  const { Searcher } = runtime.load<typeof import("../../src/lib/search/searcher")>("lib/search/searcher.js");
  const { rerankColbert } = runtime.load<typeof import("../../src/lib/workers/orchestrator")>("lib/workers/orchestrator.js");
  let current: SearchCase | undefined;
  let explainOnly = false;
  let activeArm: Arm;
  let vectorRows: Candidate[] | undefined;
  let ftsRows: Candidate[] | undefined;
  let vectorFilter: string | undefined;
  let ftsFilter: string | undefined;
  const dbFacade = {
    ensureTable: async () => {
      const entry = current;
      need(entry, "Search opened a table without an active question");
      const table = await db.openTable(TABLE, { version });
      const vectorSearch = table.vectorSearch.bind(table);
      const search = table.search.bind(table);
      table.vectorSearch = (vector) => instrumentQuery(vectorSearch(vector),
        (where) => { vectorFilter = where; }, async (query, options, fetch) => {
          need(vectorFilter === entry.scope.where && options?.timeoutMs === timeout.timeoutMs,
            "Production vector predicate or timeout disagrees with the experiment");
          if (explainOnly) {
            verifyPlan(await query.explainPlan(), activeArm, entry.scope.group);
            throw PLANNED;
          }
          const rows = await fetch();
          vectorRows = rows;
          return rows;
        });
      table.search = (...args) => instrumentQuery(search(...args),
        (where) => { ftsFilter = where; }, async (_query, options, fetch) => {
          need(ftsFilter === entry.scope.where && options?.timeoutMs === timeout.timeoutMs,
            "Production FTS predicate or timeout disagrees with the experiment");
          const rows = await fetch();
          ftsRows = rows;
          return rows;
        });
      return table;
    },
    adoptFTSIndex: async () => {}, // Presence and coverage were verified before the comparison.
    canBuildIndexes: () => false,
  };
  const frozenWorkers: Pick<WorkerPool, "encodeQuery" | "rerank"> = {
    encodeQuery: async (text) => {
      need(current?.question.text === text, "Searcher requested an unfrozen query");
      return encodings.get(current.question.id)!;
    },
    rerank: async (input) => rerankColbert(input, generation.colbertModel),
  };
  const searcher = new Searcher(dbFacade as unknown as ConstructorParameters<typeof Searcher>[0],
    frozenWorkers);
  const runSearch = async (entry: SearchCase, arm: Arm, plan = false) => {
    current = entry;
    activeArm = arm;
    explainOnly = plan;
    vectorRows = ftsRows = undefined;
    vectorFilter = ftsFilter = undefined;
    setArm(arm);
    try {
      const response = await searcher.search(entry.question.text, FINAL_LIMIT,
        { rerank: false, projectRoot: entry.projectRoot },
        entry.scope.filters, entry.scope.prefix, entry.intent);
      const timing = searcher.lastTimings;
      need(!plan && timing && vectorRows && ftsRows && !response.warnings?.length,
        `Incomplete search for ${entry.question.id} / ${arm}`);
      const dense: Candidate[] = vectorRows;
      const lexical: Candidate[] = ftsRows;
      assertCandidates(dense, entry.scope);
      assertCandidates(lexical, entry.scope);
      const topPaths = response.data.map((result) => result.path);
      need(topPaths.length <= FINAL_LIMIT && topPaths.every((file) => inScope(entry.scope, file)),
        `Final result filter leak for ${entry.question.id} / ${arm}`);
      const measure: Measurement = {
        timing,
        candidateIds: dense.map((row) => row.id),
        ftsDigest: createHash("sha256").update(JSON.stringify(
          lexical.map((row) => [row.id, row.path, row._score]))).digest("hex"),
        topPaths,
        rank: topPaths.indexOf(entry.expectedPath) + 1,
      };
      return measure;
    } catch (error) {
      if (plan && error === PLANNED) return undefined;
      throw error;
    } finally {
      current = undefined;
    }
  };

  const diagnostics = new Map<string, SearchCase>();
  for (const entry of cases) diagnostics.set(entry.scope.where, entry);
  for (const entry of diagnostics.values()) {
    await runSearch(entry, "exact", true);
    await runSearch(entry, "ivf", true);
  }
  const order = orderedPairs(cases, seed);
  await runSearch(order[0], "exact");
  await runSearch(order[0], "ivf");
  const pairs: Pair[] = [];
  for (const [index, entry] of order.entries()) {
    const first = index % 2 === 0 ? "exact" : "ivf";
    const second = first === "exact" ? "ivf" : "exact";
    const firstResult = (await runSearch(entry, first))!;
    const secondResult = (await runSearch(entry, second))!;
    const [exact, ivf] = first === "exact" ? [firstResult, secondResult] : [secondResult, firstResult];
    need(exact.ftsDigest === ivf.ftsDigest,
      `FTS changed between arms for ${entry.question.id} / ${entry.scope.group}`);
    const exactIds = new Set(exact.candidateIds);
    const ivfIds = new Set(ivf.candidateIds);
    need(exactIds.size > 0, `Empty exact candidate set for ${entry.question.id} / ${entry.scope.group}`);
    const overlap = [...exactIds].filter((id) => ivfIds.has(id)).length / exactIds.size;
    const pair = { group: entry.scope.group, exact, ivf, overlap };
    pairs.push(pair);
    emit("pair", {
      sequence: index + 1, questionId: entry.question.id, expectedPath: entry.expectedPath,
      where: entry.scope.where, first, version, ...pair,
    });
  }
  return pairs;
}

async function main(): Promise<void> {
  const [store, receiptFile, manifestFile, vectorsFile, packageRoot] = process.argv.slice(2);
  need(process.argv.length === 7,
    "Usage: compare.mts <copy/lancedb> <snapshot.json> <questions.json> <vectors.json> <installed-gmax-root>");
  requireGuard();
  budgets();
  const inputs = readInputs(receiptFile, manifestFile, vectorsFile);
  const { snapshot, manifest, bundle } = inputs;
  const { roots } = manifest;
  const copy = admitPaths(store, snapshot.sourceStore, roots);
  validateSourceManifest(copy.tableDirectory, snapshot);
  process.env.TMPDIR = copy.runDirectory;
  const runtime = installedRuntime(packageRoot, snapshot);
  const { parseEmbeddingGeneration } = runtime.load<typeof import("../../src/lib/index/embedding-generation")>("lib/index/embedding-generation.js");
  const { CONFIG } = runtime.load<typeof import("../../src/config")>("config.js");
  const { buildWhereClause } = runtime.load<typeof import("../../src/lib/search/searcher")>("lib/search/searcher.js");
  const { detectIntent } = runtime.load<typeof import("../../src/lib/search/intent")>("lib/search/intent.js");
  const { escapeSqlString } = runtime.load<typeof import("../../src/lib/utils/filter-builder")>("lib/utils/filter-builder.js");
  const { QUERY_EXECUTION_OPTIONS } = runtime.load<typeof import("../../src/lib/utils/query-timeout")>("lib/utils/query-timeout.js");
  const generation = parseEmbeddingGeneration(snapshot.generation);
  verifySkiplist(generation.colbertModel, snapshot.skiplistSha256);
  const encodings = readEncodings(bundle, manifest, generation.vectorDim, CONFIG.COLBERT_DIM);
  const scope = (group: string, prefix: string, intent: SearchIntent, language?: string): Scope => {
    const filters = language ? { language } : undefined;
    const where = buildWhereClause(prefix, filters, intent);
    need(prefix.endsWith("/") && where, `No directory predicate for ${group}`);
    return { group, prefix, filters, where };
  };
  const cases: SearchCase[] = [];
  for (const question of manifest.questions) {
    const root = roots[question.project];
    const expectedPath = root + question.expectedPath;
    const intent = detectIntent(question.text);
    const scopes = [scope(`${question.project}-root`, root, intent)];
    if (question.project === "gmax") {
      scopes.push(scope("gmax-lib", root + "src/lib/", intent, "ts"));
    } else if (question.expectedPath.startsWith("docs/plans/") && question.expectedPath.endsWith(".md")) {
      scopes.push(scope("platform-plans", root + "docs/plans/", intent, "md"));
    }
    for (const selected of scopes) {
      need(inScope(selected, expectedPath), `Expected path is outside ${selected.group}`);
      cases.push({ question, expectedPath, projectRoot: root, intent, scope: selected });
    }
  }
  need(cases.length === 35 && QUERY_EXECUTION_OPTIONS.timeoutMs > 0, "Unexpected cases or timeout");
  const controls = detectIntent("Fresh row visibility control");
  const positive = scope("sentinel-positive", roots.platform + "docs/plans/", controls, "md");
  const negative = scope("sentinel-wrong-extension", positive.prefix, controls, "ts");
  const disk = diskWatch(store, copy.assertIdentity);
  let connection: Connection | undefined;
  let pairs: Pair[];
  try {
    fs.writeFileSync(path.join(copy.runDirectory, ".ivf-comparison-used"),
      inputs.receiptSha256 + "\n", { flag: "wx", mode: 0o600 });
    copy.assertIdentity();
    const { connect, Index, Session } = runtime.lance;
    connection = await connect(store, { session: new Session(BigInt(GIB), BigInt(GIB / 4)) });
    const table = await connection.openTable(TABLE);
    let control: Awaited<ReturnType<typeof appendSentinel>>;
    try {
      await validateTable(table, snapshot, cases, escapeSqlString, QUERY_EXECUTION_OPTIONS);
      emit("admitted", {
        sourceVersion: snapshot.sourceVersion, sourceManifestSha256: snapshot.sourceManifestSha256,
        receiptSha256: inputs.receiptSha256, questionManifestSha256: inputs.questionManifestSha256,
        vectorsSha256: snapshot.vectorsSha256, embeddingFingerprint: generation.fingerprint,
        gmaxVersion: snapshot.gmaxVersion, sdkVersion: snapshot.sdkVersion,
        nativePackage: snapshot.nativePackage, nativeVersion: snapshot.nativeVersion,
        roots, sourceCoverage: snapshot.indexes, sourceRows: snapshot.rowCount,
        copyMethod: snapshot.copyMethod, timeoutMs: QUERY_EXECUTION_OPTIONS.timeoutMs,
        seed: manifest.seed, candidateLimit: CANDIDATES, finalLimit: FINAL_LIMIT, probes: PROBES,
        copyAllocatedBytes: copy.allocatedBytes, ...disk.sample(),
      });
      const partitions = Math.max(64, Math.min(2048, Math.round(Math.sqrt(snapshot.rowCount))));
      disk.resetRssPeak();
      const before = disk.sample();
      const cpuStart = process.cpuUsage();
      const started = performance.now();
      await table.createIndex("vector", {
        config: Index.ivfFlat({ distanceType: "l2", numPartitions: partitions }),
        name: ANN_INDEX, replace: false,
      });
      const elapsedMs = performance.now() - started;
      const cpu = process.cpuUsage(cpuStart);
      const pressure = disk.sample();
      const builtVersion = await table.version();
      const index = (await table.listIndices()).find(({ name }) => name === ANN_INDEX);
      const stats = await table.indexStats(ANN_INDEX);
      need(builtVersion > snapshot.sourceVersion && index?.indexType.toUpperCase() === "IVF_FLAT" &&
        index.columns.join() === "vector" && index.indexUuid && /^[0-9a-f-]{36}$/i.test(index.indexUuid) &&
        stats?.distanceType?.toLowerCase() === "l2" && stats.numIndexedRows === snapshot.rowCount &&
        stats.numUnindexedRows === 0, "Could not verify the new IVF-flat index and full coverage");
      const indexDirectory = path.join(copy.tableDirectory, "_indices", index.indexUuid);
      const indexAllocatedBytes = allocatedTree(indexDirectory, copy.device);
      need(indexAllocatedBytes > 0 && indexAllocatedBytes < MAX_DISK_DELTA,
        "Index allocated bytes unavailable or exceed the disk budget");
      emit("build", {
        builtVersion, partitions, elapsedMs, cpuMicros: cpu, peakAggregateRssBytes: pressure.maximumRssBytes,
        writtenBytes: pressure.writtenBytes - before.writtenBytes, indexAllocatedBytes, stats,
      });
      disk.sample();
      control = await appendSentinel(table, snapshot.rowCount, generation.vectorDim, roots.platform);
      need(control.version > builtVersion, "Sentinel did not commit a new table version");
      emit("post-append", { version: control.version, stats: control.stats });
    } finally {
      table.close();
    }
    await verifySentinel(connection, control, positive, negative, QUERY_EXECUTION_OPTIONS);
    pairs = await compare(connection, runtime, cases, manifest.seed, control.version, generation,
      encodings, QUERY_EXECUTION_OPTIONS);
    const latest = await connection.openTable(TABLE);
    try {
      await latest.checkoutLatest();
      need(await latest.version() === control.version, "Disposable index changed during the paired comparison");
    } finally {
      latest.close();
    }
    verifySkiplist(generation.colbertModel, snapshot.skiplistSha256);
  } finally {
    try {
      connection?.close();
    } finally {
      disk.close();
    }
  }
  const usage = disk.sample();
  const copyDeltaBytes = allocatedTree(store, copy.device) - copy.allocatedBytes;
  need(copyDeltaBytes >= 0 && copyDeltaBytes < MAX_DISK_DELTA, "Copy exceeded the disk increment budget");
  const pooled = summarize(pairs);
  const byScope = Object.fromEntries([...new Set(pairs.map((p) => p.group))].map((group) =>
    [group, summarize(pairs.filter((pair) => pair.group === group))]));
  const target = byScope["platform-root"];
  const decision = {
    candidateOverlap: Object.values(byScope).every((s) => s.meanOverlap >= 0.95 && s.minOverlap >= 0.90),
    topTenQuality: pooled.exactHits > 0 && pooled.lostHits === 0 &&
      pooled.exact.mrr10 - pooled.ivf.mrr10 <= 0.01,
    vectorLatency: target.exact.vector.medianMs > 0 && target.exact.vector.p95Ms > 0 &&
      target.ivf.vector.medianMs <= 0.75 * target.exact.vector.medianMs &&
      target.ivf.vector.p95Ms <= 0.80 * target.exact.vector.p95Ms &&
      pooled.ivf.vector.medianMs < pooled.exact.vector.medianMs &&
      pooled.ivf.vector.p95Ms < pooled.exact.vector.p95Ms,
  };
  emit("complete", {
    pooled, byScope, decision, ...usage, copyDeltaBytes,
    passed: Object.values(decision).every(Boolean),
  });
}

void main().catch((error: unknown) => {
  emit("inconclusive", { reason: error instanceof Error ? error.message : String(error) });
  process.exitCode = 1;
});
