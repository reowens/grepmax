/**
 * Search ranking baseline: runs the daemon's search path (Searcher.search,
 * the call handleDaemonSearch makes) in process against a store opened
 * read-only, and records each query's top results with every stage's score.
 * A second implementation of the read path can replay the same queries and
 * compare against this output.
 *
 * Usage:
 *   npx tsx src/eval-search-baseline.ts --store <lancedb dir> \
 *     --project-root <indexed root> --queries <queries.json> \
 *     --output <new.json> [--rerank off|on] [--limit 20]
 *   npx tsx src/eval-search-baseline.ts --compare <a.json> <b.json>
 *
 * queries.json: [{ "id": "q1", "query": "...", "kind": "code",
 *                  "expected": ["relative/path.ts"] }]
 * Set GMAX_HOME to a temporary directory so no live home is touched.
 */
process.env.GMAX_WORKER_COUNT ??= "1";

import * as fs from "node:fs";
import * as path from "node:path";
import { parseArgs } from "node:util";
import type { Table } from "@lancedb/lancedb";
import { Searcher } from "./lib/search/searcher";
import type { SearchDiagnostics } from "./lib/store/types";
import { VectorDB } from "./lib/store/vector-db";
import { gracefulExit } from "./lib/utils/exit";
import { escapeSqlString } from "./lib/utils/filter-builder";
import { getWorkerPool } from "./lib/workers/pool";

type QueryCase = {
  id: string;
  query: string;
  kind?: string;
  expected?: string[];
};

type StageHit = { rank: number; score: number };

type Capture = {
  vector: Map<string, StageHit>;
  fts: Map<string, StageHit>;
  pooled: Map<string, ArrayLike<number>>;
  queryPooled: number[] | null;
};

function newCapture(): Capture {
  return {
    vector: new Map(),
    fts: new Map(),
    pooled: new Map(),
    queryPooled: null,
  };
}

function toNumbers(value: unknown): number[] | null {
  if (!value) return null;
  if (Array.isArray(value)) return value as number[];
  const v = value as { toArray?: () => ArrayLike<number> };
  if (typeof v.toArray === "function") return Array.from(v.toArray());
  if (ArrayBuffer.isView(value))
    return Array.from(value as unknown as ArrayLike<number>);
  return null;
}

// Wraps a Lance query builder so the rows handed to the searcher are also
// recorded. Builder methods that return a builder are re-wrapped; the rows
// themselves are passed through untouched.
function wrapQuery<T extends object>(
  query: T,
  stage: "vector" | "fts",
  capture: Capture,
): T {
  return new Proxy(query, {
    get(target, prop) {
      const value = Reflect.get(target, prop, target);
      if (typeof value !== "function") return value;
      if (prop === "toArray") {
        return async (...args: unknown[]) => {
          const rows = (await value.apply(target, args)) as Record<
            string,
            unknown
          >[];
          const sink = capture[stage];
          // Rank full-text hits the way the searcher orders them: score, then id.
          const ranked =
            stage === "fts"
              ? [...rows].sort(
                  (a, b) =>
                    Number(b._score ?? 0) - Number(a._score ?? 0) ||
                    (String(a.id ?? "") < String(b.id ?? "") ? -1 : String(a.id ?? "") > String(b.id ?? "") ? 1 : 0),
                )
              : rows;
          ranked.forEach((row, i) => {
            const id = String(row.id ?? `${row.path}:${row.chunk_index}`);
            const score = Number(
              stage === "vector" ? row._distance : row._score,
            );
            if (!sink.has(id)) sink.set(id, { rank: i + 1, score });
            // Keep the value the searcher sees after materializing the row.
            const materialized =
              typeof row.toJSON === "function"
                ? (row.toJSON as () => Record<string, unknown>)()
                : row;
            const pooled = materialized.pooled_colbert_48d as
              | ArrayLike<number>
              | undefined;
            if (pooled && !capture.pooled.has(id))
              capture.pooled.set(id, pooled);
          });
          return rows;
        };
      }
      return (...args: unknown[]) => {
        const result = value.apply(target, args);
        if (
          result &&
          typeof result === "object" &&
          typeof (result as { toArray?: unknown }).toArray === "function"
        )
          return wrapQuery(result as object, stage, capture);
        return result;
      };
    },
  });
}

function wrapTable(table: Table, capture: () => Capture): Table {
  return new Proxy(table, {
    get(target, prop) {
      const value = Reflect.get(target, prop, target);
      if (typeof value !== "function") return value;
      if (prop === "vectorSearch")
        return (...args: unknown[]) =>
          wrapQuery(value.apply(target, args), "vector", capture());
      if (prop === "search")
        return (...args: unknown[]) =>
          wrapQuery(value.apply(target, args), "fts", capture());
      return value.bind(target);
    },
  });
}

// Same rule as the searcher's stage-1 filter, applied to whatever value it is
// given. Indexing an Arrow Vector by [i] yields undefined, so the value the
// searcher reads scores -1; the copied array gives the intended cosine.
function pooledCosine(
  query: number[] | null,
  doc: ArrayLike<number> | undefined,
) {
  if (!query || !doc || doc.length < query.length) return -1;
  let dot = 0;
  let nonZero = false;
  for (let i = 0; i < query.length; i++) {
    const c = doc[i] || 0;
    if (c !== 0) nonZero = true;
    dot += query[i] * c;
  }
  return nonZero ? dot : -1;
}

function readJson<T>(file: string): T {
  return JSON.parse(fs.readFileSync(file, "utf8")) as T;
}

async function runBaseline(values: {
  store: string;
  projectRoot: string;
  queries: string;
  output: string;
  rerank: string;
  limit: string;
}) {
  if (fs.existsSync(values.output))
    throw new Error("Output exists; use a new path");
  const rerank = values.rerank === "on";
  if (!rerank && values.rerank !== "off")
    throw new Error("--rerank must be off or on");
  const limit = Number(values.limit);
  if (!Number.isInteger(limit) || limit < 1 || limit > 1000)
    throw new Error("--limit must be 1-1000");
  const root = path.resolve(values.projectRoot).replace(/\/+$/, "");
  const pathPrefix = `${root}/`;
  const cases = readJson<QueryCase[]>(values.queries);

  const db = new VectorDB(path.resolve(values.store), undefined, undefined, {
    readOnly: true,
  });
  let current = newCapture();
  const ensureTable = db.ensureTable.bind(db);
  db.ensureTable = async () => wrapTable(await ensureTable(), () => current);

  const pool = getWorkerPool();
  const searcher = new Searcher(db, {
    encodeQuery: async (query, signal) => {
      const encoded = await pool.encodeQuery(query, signal);
      current.queryPooled = toNumbers(encoded.pooled_colbert_48d);
      return encoded;
    },
    rerank: (input, signal) => pool.rerank(input, signal),
  });

  const table = await ensureTable();
  let version: number;
  let rowCount: number;
  const targets: Record<string, boolean> = {};
  try {
    version = await table.version();
    rowCount = await table.countRows();
    const files = [...new Set(cases.flatMap((c) => c.expected ?? []))];
    for (const file of files) {
      const rows = await table
        .query()
        .where(`path = '${escapeSqlString(path.join(root, file))}'`)
        .select(["id"])
        .limit(1)
        .toArray();
      targets[file] = rows.length > 0;
    }
  } finally {
    table.close();
  }

  const results = [];
  let rankingEnvironment: Record<string, string | null> | null = null;
  for (const c of cases) {
    current = newCapture();
    const started = performance.now();
    const response = await searcher.search(
      c.query,
      limit,
      { rerank, explain: true, diagnostics: true, projectRoot: root },
      undefined,
      pathPrefix,
    );
    const elapsedMs = Math.round(performance.now() - started);
    const diagnostics = response.diagnostics as SearchDiagnostics;
    rankingEnvironment ??= diagnostics.rankingEnvironment;
    const idByFinalRank = new Map<number, string>();
    for (const candidate of diagnostics.trace.candidates)
      if (candidate.ranks.final > 0)
        idByFinalRank.set(candidate.ranks.final, candidate.id);
    const rankById = new Map(
      diagnostics.trace.candidates.map((cand) => [cand.id, cand.ranks]),
    );
    const fusedWeight = Number(diagnostics.settings.fusedWeight);
    const top = response.data.map((chunk, i) => {
      const id = idByFinalRank.get(i + 1) ?? null;
      const ranks = id ? rankById.get(id) : undefined;
      const b = chunk.scoreBreakdown;
      const reranked =
        diagnostics.gate.rerankInvoked && (ranks?.rerank ?? 0) > 0;
      const abs = chunk.metadata?.path ?? "";
      return {
        rank: i + 1,
        path: abs.startsWith(pathPrefix) ? abs.slice(pathPrefix.length) : abs,
        startLine: chunk.generated_metadata?.start_line ?? null,
        endLine: chunk.generated_metadata?.end_line ?? null,
        chunkId: id,
        scores: {
          vectorDistance: id ? (current.vector.get(id)?.score ?? null) : null,
          vectorRank: id ? (current.vector.get(id)?.rank ?? null) : null,
          ftsScore: id ? (current.fts.get(id)?.score ?? null) : null,
          ftsRank: id ? (current.fts.get(id)?.rank ?? null) : null,
          rrf: b?.fused ?? null,
          fusionRank: ranks?.fusion ?? null,
          pooledCosineAsRead: id
            ? pooledCosine(current.queryPooled, current.pooled.get(id))
            : null,
          pooledCosine: id
            ? pooledCosine(
                current.queryPooled,
                toNumbers(current.pooled.get(id)) ?? undefined,
              )
            : null,
          pooledRank: ranks?.pooled ?? null,
          colbert: reranked ? (b?.rerank ?? null) : null,
          base: b?.rerank ?? null,
          boost: b?.boost ?? null,
          archive: b?.archive ?? null,
          final: b ? b.boost * (b.rerank + fusedWeight * b.fused) : null,
          normalized: chunk.score,
        },
      };
    });
    const expected = c.expected ?? [];
    const expectedRank =
      top.findIndex((r) => expected.some((file) => r.path === file)) + 1;
    results.push({
      id: c.id,
      query: c.query,
      kind: c.kind ?? null,
      expected,
      expectedRank,
      elapsedMs,
      warnings: response.warnings ?? [],
      settings: diagnostics.settings,
      gate: diagnostics.gate,
      fts: diagnostics.fts,
      stages: diagnostics.stages,
      top,
    });
    process.stderr.write(
      `${c.id} ${elapsedMs}ms expected@${expectedRank || "-"} ${top[0]?.path ?? "(none)"}\n`,
    );
  }

  const out = {
    schemaVersion: 1,
    createdAt: new Date().toISOString(),
    store: path.resolve(values.store),
    tableVersion: version,
    rowCount,
    projectRoot: root,
    queries: path.resolve(values.queries),
    rerankRequested: rerank,
    limit,
    rankingEnvironment,
    targetsInStore: targets,
    results,
  };
  fs.writeFileSync(values.output, `${JSON.stringify(out, null, 2)}\n`, {
    flag: "wx",
  });
  await db.close();
}

type BaselineFile = {
  results: {
    id: string;
    top: {
      path: string;
      startLine: number;
      endLine: number;
      chunkId: string | null;
      scores: Record<string, number | null>;
    }[];
  }[];
};

function compare(a: string, b: string) {
  const left = readJson<BaselineFile>(a);
  const right = readJson<BaselineFile>(b);
  const byId = new Map(right.results.map((r) => [r.id, r]));
  let orderDiffs = 0;
  let scoreDiffs = 0;
  let maxScoreDelta = 0;
  for (const l of left.results) {
    const r = byId.get(l.id);
    const key = (t: BaselineFile["results"][number]["top"][number]) =>
      `${t.chunkId}|${t.path}|${t.startLine}|${t.endLine}`;
    const lk = l.top.map(key);
    const rk = r?.top.map(key) ?? [];
    if (lk.join("\n") !== rk.join("\n")) {
      orderDiffs++;
      console.log(`order differs: ${l.id}`);
      continue;
    }
    l.top.forEach((t, i) => {
      const other = r!.top[i].scores;
      for (const [name, value] of Object.entries(t.scores)) {
        const o = other[name];
        if (value === o) continue;
        const delta =
          typeof value === "number" && typeof o === "number"
            ? Math.abs(value - o)
            : Number.POSITIVE_INFINITY;
        maxScoreDelta = Math.max(maxScoreDelta, delta);
        scoreDiffs++;
        console.log(
          `score differs: ${l.id} rank ${i + 1} ${name} ${value} ${o}`,
        );
      }
    });
  }
  console.log(
    JSON.stringify({
      queries: left.results.length,
      missingInSecond: left.results.filter((l) => !byId.has(l.id)).length,
      orderDiffs,
      scoreDiffs,
      maxScoreDelta,
    }),
  );
  return orderDiffs === 0 && left.results.length === right.results.length;
}

async function main() {
  const { values, positionals } = parseArgs({
    allowPositionals: true,
    options: {
      store: { type: "string" },
      "project-root": { type: "string" },
      queries: { type: "string" },
      output: { type: "string" },
      rerank: { type: "string", default: "off" },
      limit: { type: "string", default: "20" },
      compare: { type: "boolean", default: false },
    },
  });
  if (values.compare) {
    if (positionals.length !== 2)
      throw new Error("--compare takes two baseline files");
    const same = compare(positionals[0], positionals[1]);
    process.exitCode = same ? 0 : 1;
    return;
  }
  if (
    !values.store ||
    !values["project-root"] ||
    !values.queries ||
    !values.output
  )
    throw new Error("Required: --store, --project-root, --queries, --output");
  await runBaseline({
    store: values.store,
    projectRoot: values["project-root"],
    queries: values.queries,
    output: values.output,
    rerank: values.rerank ?? "off",
    limit: values.limit ?? "20",
  });
  await gracefulExit(0);
}

main().catch((err) => {
  console.error(err);
  gracefulExit(1);
});
