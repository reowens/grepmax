import type { Table } from "@lancedb/lancedb";
import { CONFIG } from "../../config";
import { configureAnnVectorQuery } from "../store/ann-config";
import {
  type ChunkType,
  type DocStatus,
  isDocStatus,
  type SearchFilter,
  type SearchResponse,
  type VectorRecord,
} from "../store/types";
import type { VectorDB } from "../store/vector-db";
import { isMarkdownFile } from "../utils/file-utils";
import {
  escapeSqlString,
  normalizePath,
  pathNotStartsWith,
  pathStartsWith,
} from "../utils/filter-builder";
import { debug } from "../utils/logger";
import { QUERY_EXECUTION_OPTIONS } from "../utils/query-timeout";
import { getWorkerPool, type WorkerPool } from "../workers/pool";
import {
  type ArtifactPreference,
  artifactPreference,
} from "./artifact-preference";
import {
  archivePenalty,
  containingRoot,
  hasArchiveSegment,
  isArchiveScope,
} from "./archive";
import { lexicalSearchWarning, runSearchStage } from "./degradation";
import { SearchDiagnosticCollector } from "./diagnostics";
import { detectIntent, type SearchIntent } from "./intent";
import { loadOrComputePageRank, pageRankBoostForSymbols } from "./pagerank";
import { validateMaxPerFile } from "./per-file";
import {
  buildSeedContext,
  matchesSeedFile,
  matchesSeedSymbol,
  seedBoost,
  seedParamsFromEnv,
} from "./seed-weight";

// Reads a defined_symbols / referenced_symbols column that may arrive as a plain
// array or a LanceDB Arrow proxy (.toArray()).
function readSymbolArray(val: unknown): string[] {
  if (!val) return [];
  if (Array.isArray(val))
    return val.filter((v): v is string => typeof v === "string");
  const maybe = val as { toArray?: () => unknown };
  if (typeof maybe.toArray === "function") {
    try {
      const a = maybe.toArray();
      return Array.isArray(a)
        ? a.filter((v): v is string => typeof v === "string")
        : [];
    } catch {
      return [];
    }
  }
  return [];
}

function materializeSearchRow<T extends Record<string, unknown>>(row: T): T {
  // Arrow StructRow.toJSON copies schema fields directly, preserving nested
  // vectors and bigint row IDs. Spreading the proxy repeats schema lookups and
  // property-descriptor checks for every field of every retrieved candidate.
  const arrowRow = row as T & { toJSON?: () => T };
  return typeof arrowRow.toJSON === "function" ? arrowRow.toJSON() : { ...row };
}

const SHORT_CONTENT_LENGTH = 50;

function isTestPath(path: string): boolean {
  return (
    /(^|\/)(__tests__|tests?|specs?|benchmark)(\/|$)/i.test(path) ||
    /\.(test|spec)\.[cm]?[jt]sx?$/i.test(path)
  );
}

function isDocOrData(record: Partial<VectorRecord>): boolean {
  const pathStr = (record.path || "").toLowerCase();
  return (
    record.role === "DOCS" ||
    pathStr.endsWith(".md") ||
    pathStr.endsWith(".mdx") ||
    pathStr.endsWith(".txt") ||
    pathStr.endsWith(".json") ||
    pathStr.endsWith(".lock") ||
    pathStr.includes("/docs/")
  );
}

function lightweightProjection(columns: string[]): Record<string, string> {
  // LEFT produces a native string-view type the JS Arrow reader cannot decode;
  // the explicit STRING cast keeps the existing UTF-8 wire type.
  return Object.fromEntries(
    columns.map((column) => [
      column,
      column === "content"
        ? `CAST(left(content, ${SHORT_CONTENT_LENGTH}) AS STRING)`
        : column,
    ]),
  );
}

// A query that is a single bare identifier ("BeyondError", "requireAuth", "map")
// is almost always a symbol lookup — the user wants the chunk that *defines*
// that symbol. Returns the trimmed identifier, or null for natural-language
// queries. Drives the symbol-definition promotion in search().
export function asSymbolQuery(query: string): string | null {
  const q = query.trim();
  return /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(q) ? q : null;
}

export function buildWhereClause(
  pathPrefix: string | undefined,
  filters: SearchFilter | undefined,
  searchIntent: SearchIntent,
): string | undefined {
  const parts: string[] = [];

  if (pathPrefix) {
    parts.push(pathStartsWith(normalizePath(pathPrefix)));
  }

  const fileFilter = filters?.file;
  if (typeof fileFilter === "string" && fileFilter) {
    parts.push(`path LIKE '%/${escapeSqlString(fileFilter)}'`);
  }

  const excludeFilter = filters?.exclude;
  if (typeof excludeFilter === "string" && excludeFilter) {
    const absExclude = pathPrefix
      ? normalizePath(pathPrefix + excludeFilter)
      : excludeFilter;
    parts.push(pathNotStartsWith(absExclude));
  }

  // New array-shape: pre-resolved absolute exclude prefixes from
  // resolveScope (or daemon IPC). Each becomes its own NOT LIKE clause.
  const excludePrefixes = filters?.excludePrefixes;
  if (Array.isArray(excludePrefixes)) {
    for (const p of excludePrefixes) {
      if (typeof p === "string" && p) {
        const norm = normalizePath(p);
        parts.push(pathNotStartsWith(norm));
      }
    }
  }

  // Multi-`--in` becomes an OR group of LIKE clauses. Single `--in`
  // collapses into pathPrefix on the resolveScope side, so we don't see
  // it here.
  const inPrefixes = filters?.inPrefixes;
  if (Array.isArray(inPrefixes) && inPrefixes.length > 0) {
    const clauses: string[] = [];
    for (const p of inPrefixes) {
      if (typeof p === "string" && p) {
        const norm = normalizePath(p);
        clauses.push(pathStartsWith(norm));
      }
    }
    if (clauses.length === 1) parts.push(clauses[0]);
    else if (clauses.length > 1) parts.push(`(${clauses.join(" OR ")})`);
  }

  const langFilter = filters?.language;
  if (typeof langFilter === "string" && langFilter) {
    const ext = langFilter.startsWith(".") ? langFilter : `.${langFilter}`;
    parts.push(`path LIKE '%${escapeSqlString(ext)}'`);
  }

  const roleFilter = filters?.role;
  if (typeof roleFilter === "string" && roleFilter) {
    parts.push(`role = '${escapeSqlString(roleFilter)}'`);
  }

  const projectRoots = filters?.projectRoots;
  if (Array.isArray(projectRoots)) {
    const roots = projectRoots.filter(
      (root): root is string => typeof root === "string" && root.length > 0,
    );
    if (roots.length === 0) {
      parts.push("1 = 0");
    } else {
      const clauses = roots.map((root) => {
        const prefix = root.endsWith("/") ? root : `${root}/`;
        return pathStartsWith(prefix);
      });
      parts.push(`(${clauses.join(" OR ")})`);
    }
  } else {
    const legacyProjectRoots = filters?.project_roots;
    if (typeof legacyProjectRoots === "string" && legacyProjectRoots) {
      const roots = legacyProjectRoots.split(",");
      const clauses = roots.map((r) => {
        const prefix = r.endsWith("/") ? r : `${r}/`;
        return pathStartsWith(prefix);
      });
      parts.push(`(${clauses.join(" OR ")})`);
    }
  }

  const excludeRoots = filters?.exclude_project_roots;
  if (typeof excludeRoots === "string" && excludeRoots) {
    for (const r of excludeRoots.split(",")) {
      const prefix = r.endsWith("/") ? r : `${r}/`;
      parts.push(pathNotStartsWith(prefix));
    }
  }

  const defFilter = filters?.def;
  if (typeof defFilter === "string" && defFilter) {
    parts.push(
      `array_contains(defined_symbols, '${escapeSqlString(defFilter)}')`,
    );
  } else if (
    searchIntent.type === "DEFINITION" &&
    searchIntent.filters?.definitionsOnly
  ) {
    parts.push(`(role = 'DEFINITION' OR array_length(defined_symbols) > 0)`);
  }

  const refFilter = filters?.ref;
  if (typeof refFilter === "string" && refFilter) {
    parts.push(
      `array_contains(referenced_symbols, '${escapeSqlString(refFilter)}')`,
    );
  }

  return parts.length > 0 ? parts.join(" AND ") : undefined;
}

export class Searcher {
  /** Stage times of the most recent search, for the daemon's search log line. */
  lastTimings?: {
    encodeMs: number;
    vectorMs: number;
    ftsMs: number;
    rerankMs: number;
    totalMs: number;
  };

  constructor(
    private db: VectorDB,
    private readonly workerPool: Pick<
      WorkerPool,
      "encodeQuery" | "rerank"
    > = getWorkerPool(),
  ) {}

  private mapRecordToChunk(
    record: Partial<VectorRecord>,
    score: number,
    docStatus: DocStatus | null,
  ): ChunkType {
    const toStrArray = (val?: unknown): string[] => {
      if (!val) return [];
      if (Array.isArray(val)) {
        return val.filter((v) => typeof v === "string");
      }
      if (typeof (val as any).toArray === "function") {
        try {
          const arr = (val as any).toArray();
          if (Array.isArray(arr))
            return arr.filter((v) => typeof v === "string");
          return Array.from(arr || []).filter((v) => typeof v === "string");
        } catch {
          return [];
        }
      }
      return [];
    };

    // 1. Aggressive Header Stripping
    const cleanCode = record.content || "";

    // Split by lines
    const lines = cleanCode.split("\n");
    let startIdx = 0;

    // Skip lines that look like headers or imports
    // Heuristic: skip until we hit the first line that looks like code or a symbol breadcrumb
    let inImportBlock = false;
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i].trim();
      if (!line) continue;
      if (line.startsWith("// File:")) continue;
      if (line.startsWith("File:")) continue; // Sometimes "File: ..." without comment
      if (line.startsWith("Imports:") || line.startsWith("Exports:")) continue;
      if (line === "---" || line === "(anchor)") continue;
      if (line.startsWith("//")) continue; // other header comments

      if (inImportBlock) {
        if (line.endsWith(";")) inImportBlock = false;
        continue;
      }
      if (line.startsWith("import ")) {
        inImportBlock = !line.endsWith(";");
        continue;
      }
      if (line.startsWith("from ")) continue; // Python/JS

      // If we hit something else, this is likely the start of code
      startIdx = i;
      break;
    }

    // Reassemble and Truncate
    const bodyLines = lines.slice(startIdx);
    const MAX_LINES = 15;
    let truncatedText = bodyLines.slice(0, MAX_LINES).join("\n");
    if (bodyLines.length > MAX_LINES) {
      truncatedText += `\n... (+${bodyLines.length - MAX_LINES} more lines)`;
    }

    // 2. Cap the Symbol Lists
    const MAX_SYMBOLS = 10;
    const truncate = (arr?: unknown) => {
      const arrVal = toStrArray(arr);
      if (arrVal.length <= MAX_SYMBOLS) return arrVal;
      return [
        ...arrVal.slice(0, MAX_SYMBOLS),
        `... (+${arrVal.length - MAX_SYMBOLS} more)`,
      ];
    };

    const definedSymbols = truncate(record.defined_symbols);
    const referencedSymbols = truncate(record.referenced_symbols);
    const imports = truncate(record.imports);
    const exports = truncate(record.exports);

    const startLine = record.start_line ?? 0;
    const endLine =
      typeof record.end_line === "number" ? record.end_line : startLine;

    const numLines = Math.max(1, endLine - startLine + 1);

    return {
      type: "text",
      text: truncatedText.trim(),
      score,
      metadata: {
        path: record.path || "",
        hash: record.hash || "",
        is_anchor: !!record.is_anchor,
      },
      generated_metadata: {
        start_line: startLine,
        end_line: endLine,
        num_lines: numLines,
        type: record.chunk_type,
      },
      complexity: record.complexity,
      is_exported: record.is_exported,
      role: record.role,
      parent_symbol: record.parent_symbol,

      // Truncate lists to save tokens
      defined_symbols: definedSymbols,
      referenced_symbols: referencedSymbols,
      imports,
      exports,
      summary: record.summary,
      docStatus,
    };
  }

  private applyStructureBoost(
    record: Partial<VectorRecord>,
    score: number,
    intent?: SearchIntent,
    preference?: ArtifactPreference,
    docStatus: DocStatus | null = null,
  ): { score: number; archive: number } {
    let adjusted = score;

    // Item 6: Anchors are recall helpers, not rank contenders
    if (record.is_anchor) {
      // Minimal penalty to break ties
      const anchorPenalty =
        Number.parseFloat(process.env.GMAX_ANCHOR_PENALTY ?? "") || 0.99;
      adjusted *= anchorPenalty;
    } else {
      // Only boost non-anchors
      const chunkType = record.chunk_type || "";
      const boosted = [
        "function",
        "class",
        "method",
        "interface",
        "type_alias",
      ];
      if (boosted.includes(chunkType)) {
        let boostFactor = 1.0;

        // Base boost
        boostFactor *= 1.1;

        // --- Role Boost ---
        if (record.role === "ORCHESTRATION") {
          boostFactor *= 1.5;
        } else if (record.role === "DEFINITION") {
          boostFactor *= 1.2;
        } else if (record.role === "IMPLEMENTATION") {
          boostFactor *= 1.1;
        }

        // --- Complexity/Orchestration Boost (User Requested) ---
        const refs = record.referenced_symbols?.length || 0;

        if (refs > 5) {
          // Small boost for non-trivial functions
          boostFactor *= 1.1;
        }
        if (refs > 15) {
          // Massive boost for Orchestrators
          boostFactor *= 1.25;
        }

        // Intent-based boosts
        if (intent) {
          if (intent.type === "DEFINITION" && record.role === "DEFINITION") {
            boostFactor *= 1.2;
          }
          if (intent.type === "FLOW" && record.role === "ORCHESTRATION") {
            boostFactor *= 1.4;
          }
          if (intent.type === "USAGE" && record.role === "IMPLEMENTATION") {
            boostFactor *= 1.2;
          }
        }

        adjusted *= boostFactor;
      }
    }

    if (isTestPath(record.path ?? "") && !preference?.tests) {
      const testPenalty =
        Number.parseFloat(process.env.GMAX_TEST_PENALTY ?? "") || 0.5;
      adjusted *= testPenalty;
    }

    // Downweight docs/data — applied ONCE whether the chunk is classified DOCS
    // by role OR lives in a doc/data file. GMAX_DOC_PENALTY tunes both. (S2: the
    // role branch was previously a hardcoded 0.6 that stacked with the path
    // branch, double-penalizing a DOCS-role chunk in a .md / /docs/ path to
    // 0.36 — and the role half was not env-tunable.)
    if (isDocOrData(record) && !preference?.documentation) {
      const docPenalty =
        Number.parseFloat(process.env.GMAX_DOC_PENALTY ?? "") || 0.6;
      adjusted *= docPenalty;
    }
    // A retired doc is a separate condition from being a doc, so this stacks
    // with the docs factor rather than repeating it.
    const archive = docStatus && !preference?.history ? archivePenalty() : 1;
    adjusted *= archive;
    // Import-only penalty
    if (
      (record.content || "").length < SHORT_CONTENT_LENGTH &&
      !record.is_exported
    ) {
      adjusted *= 0.9;
    }

    return { score: adjusted, archive };
  }

  private deduplicateResults(
    results: { record: VectorRecord; score: number }[],
  ): { record: VectorRecord; score: number }[] {
    const seenIds = new Set<string>();
    const seenContent = new Map<string, { start: number; end: number }[]>();
    const deduped: { record: VectorRecord; score: number }[] = [];

    for (const item of results) {
      // Hard Dedup: ID
      if (item.record.id && seenIds.has(item.record.id)) continue;
      if (item.record.id) seenIds.add(item.record.id);

      // Overlap Dedup
      const path = item.record.path || "";
      const start = item.record.start_line || 0;
      const end = item.record.end_line || 0;
      const range = end - start;

      const existing = seenContent.get(path) || [];
      let isOverlapping = false;

      for (const other of existing) {
        const otherRange = other.end - other.start;
        const overlapStart = Math.max(start, other.start);
        const overlapEnd = Math.min(end, other.end);
        const overlap = Math.max(0, overlapEnd - overlapStart);

        // If overlap is > 50% of the smaller chunk
        if (overlap > 0.5 * Math.min(range, otherRange)) {
          isOverlapping = true;
          break;
        }
      }

      if (!isOverlapping) {
        deduped.push(item);
        existing.push({ start, end });
        seenContent.set(path, existing);
      }
    }
    return deduped;
  }

  private async readCandidateRows(
    table: Table,
    candidates: VectorRecord[],
    columns: string[],
  ): Promise<Partial<VectorRecord>[]> {
    const selected = candidates.filter((record) => record.id);
    if (selected.length === 0) return [];
    const rowIds = selected.map((record) => {
      const rowId = record._rowid;
      if (
        (typeof rowId === "bigint" && rowId >= BigInt(0)) ||
        (typeof rowId === "number" && Number.isSafeInteger(rowId) && rowId >= 0)
      ) {
        return rowId;
      }
      throw new Error("Search candidate has no valid Lance row ID");
    });
    return table
      .takeRowIds(rowIds)
      .select(columns)
      .toArray(QUERY_EXECUTION_OPTIONS);
  }

  private ftsIndexChecked = false;
  private ftsAvailable = false;
  private ftsIndexMissing = false;
  private ftsLastCheckedAt = 0;
  private static readonly FTS_RETRY_INTERVAL_MS = 5 * 60 * 1000;

  async search(
    query: string,
    top_k?: number,
    _search_options?: {
      rerank?: boolean;
      explain?: boolean;
      diagnostics?: boolean;
      maxPerFile?: number;
      /**
       * Aider-style seeding (Phase 4): bias candidate generation toward the
       * agent's working context. `files` = paths the agent has open (chat
       * files); `symbols` = identifiers the agent is discussing. Applied as a
       * candidate-generation weight, NOT a rerank tiebreaker (Bundle B showed a
       * tiebreaker over a saturated pool is a no-op). Empty/absent → no-op.
       */
      seeds?: { files?: string[]; symbols?: string[] };
      /** Ranks archived docs as plain docs; they keep their label. */
      history?: boolean;
      /**
       * The base for the archive-folder rule. Cross-project search uses the
       * containing `filters.projectRoots` entry instead. With neither, nothing
       * is treated as archived.
       */
      projectRoot?: string;
    },
    _filters?: SearchFilter,
    pathPrefix?: string,
    intent?: SearchIntent,
    signal?: AbortSignal,
  ): Promise<SearchResponse> {
    const requestedMaxPerFile = validateMaxPerFile(_search_options?.maxPerFile);
    const finalLimit = top_k ?? 10;
    // ColBERT rerank is opt-in as of v0.17.1. On the 97-case eval it
    // regresses MRR@10 by ~3% and doubles query latency; sweep across
    // FUSED_WEIGHT ∈ {0,0.1,0.5,1,2} showed rerank scores dominate
    // fused scores ~30:1 so blend tuning can't recover the loss.
    let doRerank = _search_options?.rerank ?? false;
    const explain = _search_options?.explain ?? false;
    const diagnostics = _search_options?.diagnostics
      ? new SearchDiagnosticCollector()
      : undefined;
    const requestedRerank = doRerank;
    let gateEvaluated = false;
    let gateShare: number | null = null;
    let gateActivated = false;
    let rerankInvoked = false;
    // Aider-style seeding (Phase 4): bias candidate generation toward the
    // agent's working context. Inert unless the caller supplied seed files or
    // symbols, so the default search path is unchanged.
    const seedCtx = buildSeedContext(_search_options?.seeds);
    const searchIntent = intent || detectIntent(query);
    const archiveRoots = Array.isArray(_filters?.projectRoots)
      ? _filters.projectRoots
      : _search_options?.projectRoot
        ? [_search_options.projectRoot]
        : [];
    const inArchiveScope = (prefix: string) => {
      const root = containingRoot(prefix, archiveRoots);
      return !!root && isArchiveScope(prefix, root);
    };
    const inPrefixes = _filters?.inPrefixes ?? [];
    const scopedToArchive =
      (!!pathPrefix && inArchiveScope(pathPrefix)) ||
      (inPrefixes.length > 0 && inPrefixes.every(inArchiveScope));
    const queryPreference = artifactPreference(query);
    const preference: ArtifactPreference = {
      ...queryPreference,
      history:
        queryPreference.history ||
        _search_options?.history === true ||
        scopedToArchive,
    };
    const docStatusOf = (record: Partial<VectorRecord>): DocStatus | null => {
      if (isDocStatus(record.doc_status)) return record.doc_status;
      const path = record.path || "";
      const root = containingRoot(path, archiveRoots);
      return root && isDocOrData(record) && hasArchiveSegment(path, root)
        ? "archived"
        : null;
    };
    // Bare-identifier queries get symbol-definition promotion (see below).
    const symbolQuery = asSymbolQuery(query);

    const pool = this.workerPool;

    if (signal?.aborted) {
      const err = new Error("Aborted");
      err.name = "AbortError";
      throw err;
    }

    const stageStart = performance.now();
    const timings = {
      encodeMs: 0,
      vectorMs: 0,
      ftsMs: 0,
      rerankMs: 0,
      totalMs: 0,
    };
    this.lastTimings = timings;
    const {
      dense: queryVector,
      colbert: queryMatrixRaw,
      colbertDim,
      pooled_colbert_48d: queryPooled,
    } = await runSearchStage("query-embedding", () =>
      pool.encodeQuery(query, signal),
    );
    timings.encodeMs = Math.round(performance.now() - stageStart);

    if (signal?.aborted) {
      const err = new Error("Aborted");
      err.name = "AbortError";
      throw err;
    }

    if (colbertDim !== CONFIG.COLBERT_DIM) {
      throw new Error(
        `[Searcher] Query ColBERT dim (${colbertDim}) != Config (${CONFIG.COLBERT_DIM}). Check gmax config and have the operator resolve query embedding model compatibility before retrying.`,
      );
    }

    const whereClause = buildWhereClause(pathPrefix, _filters, searchIntent);

    const envPreK = Number.parseInt(process.env.GMAX_PRE_K ?? "", 10);
    const PRE_RERANK_K =
      Number.isFinite(envPreK) && envPreK > 0
        ? envPreK
        : Math.max(finalLimit * 5, 500);
    const table: Table = await this.db.ensureTable();
    try {
      // Row addresses must remain valid between retrieval and payload reads.
      // ensureTable opens a separate handle for this search; pin and close it
      // without changing the connection's handles used by writers or peers.
      await table.checkout(await table.version());

      // Ensure FTS index exists (lazy init, retry periodically on failure)
      const now = Date.now();
      if (
        !this.ftsIndexChecked ||
        (!this.ftsAvailable &&
          now - this.ftsLastCheckedAt > Searcher.FTS_RETRY_INTERVAL_MS)
      ) {
        this.ftsIndexChecked = true;
        this.ftsLastCheckedAt = now;
        try {
          // Adopt-only: search runs in every process, so building here raced
          // CreateIndex across processes and duplicated a full-size index per
          // winner. Owners build it (daemon pre-warm, `gmax index`, maintenance).
          await this.db.adoptFTSIndex();
          this.ftsAvailable = true;
          this.ftsIndexMissing = false;
        } catch (e) {
          this.ftsAvailable = false;
          this.ftsIndexMissing =
            e instanceof Error &&
            e.message ===
              "[vector-db] FTS index not built yet; this process is not the index owner";
          debug("searcher", "FTS index unavailable, vector-only search");
        }
      }

      // Phase A: Lightweight retrieval — only columns needed for RRF, cosine, boost, dedup
      // PageRank tiebreaker needs defined_symbols for the per-chunk lookup; include
      // it in the lightweight path only when the flag is on so we don't bloat the
      // default query path.
      const pagerankEnabled = process.env.GMAX_PAGERANK === "1" && !!pathPrefix;
      // Symbol-definition promotion needs defined_symbols on every candidate, not
      // just the final display set — load it for bare-symbol queries too.
      // Seed-symbol matching reads defined_symbols (referenced_symbols is always
      // loaded), so pull it into the lightweight path when symbols were seeded.
      const needDefinedSymbols =
        pagerankEnabled || symbolQuery !== null || seedCtx.symbols.size > 0;
      // Read-only stores can still be on the earlier schema.
      const hasDocStatus = (await table.schema()).fields.some(
        (field) => field.name === "doc_status",
      );
      const LIGHTWEIGHT_COLUMNS = [
        "id",
        "_rowid",
        "path",
        "hash",
        "chunk_index",
        "start_line",
        "end_line",
        "is_anchor",
        "chunk_type",
        "role",
        "complexity",
        "is_exported",
        "content",
        "parent_symbol",
        "referenced_symbols",
        "pooled_colbert_48d",
        ...(hasDocStatus ? ["doc_status"] : []),
        ...(needDefinedSymbols ? ["defined_symbols"] : []),
      ];
      // _distance is auto-added by vectorSearch, _score by FTS — include each
      // in the respective query to suppress LanceDB deprecation warnings
      // Before display, content is used only for the short-body boost. Taking
      // 50 Unicode characters preserves the <50 UTF-16-unit decision too, while
      // avoiding full-body string materialization for every retrieved row.
      const VECTOR_COLUMNS = lightweightProjection([
        ...LIGHTWEIGHT_COLUMNS,
        "_distance",
      ]);
      const FTS_COLUMNS = lightweightProjection([
        ...LIGHTWEIGHT_COLUMNS,
        "_score",
      ]);

      let vectorQuery = configureAnnVectorQuery(table.vectorSearch(queryVector))
        .withRowId()
        .select(VECTOR_COLUMNS)
        .limit(PRE_RERANK_K);
      if (whereClause) {
        vectorQuery = vectorQuery.where(whereClause);
      }
      const vectorStart = performance.now();
      const vectorResults = (
        await vectorQuery.toArray(QUERY_EXECUTION_OPTIONS)
      ).map(materializeSearchRow) as VectorRecord[];
      timings.vectorMs = Math.round(performance.now() - vectorStart);

      let ftsResults: VectorRecord[] = [];
      let ftsSearchFailed = false;
      if (this.ftsAvailable) {
        try {
          let ftsQuery = table
            .search(query)
            .withRowId()
            .select(FTS_COLUMNS)
            .limit(PRE_RERANK_K);
          if (whereClause) {
            ftsQuery = ftsQuery.where(whereClause);
          }
          const ftsStart = performance.now();
          ftsResults = (await ftsQuery.toArray(QUERY_EXECUTION_OPTIONS)).map(
            materializeSearchRow,
          ) as VectorRecord[];
          timings.ftsMs = Math.round(performance.now() - ftsStart);
        } catch (e) {
          ftsSearchFailed = true;
          this.ftsAvailable = false;
          this.ftsIndexMissing = false;
          const msg = e instanceof Error ? e.message : String(e);
          if (msg.includes("position")) {
            // FTS index lacks positional data — rebuild it, but only from the
            // index owner. This drops the index before recreating it, so a
            // non-owner (CLI fallback, MCP session) would yank the shared index
            // out from under every other process and, with several running at
            // once, race CreateIndex on the way back up. Non-owners degrade to
            // vector-only and let the daemon repair it.
            if (this.db.canBuildIndexes()) {
              try {
                await this.db.createFTSIndex(true);
                this.ftsAvailable = true;
                debug(
                  "searcher",
                  "[Searcher] Rebuilt FTS index with position support — retry search",
                );
              } catch {}
            } else {
              debug(
                "searcher",
                "FTS index lacks positions; deferring rebuild to the index owner",
              );
            }
          } else {
            debug("searcher", "FTS query failed; using vector-only search");
          }
        }
      }

      if (signal?.aborted) {
        const err = new Error("Aborted");
        err.name = "AbortError";
        throw err;
      }

      // Reciprocal Rank Fusion (vector + FTS)
      const RRF_K = 60;
      const candidateScores = new Map<string, number>();
      const docMap = new Map<string, VectorRecord>();
      // Best (lowest) 1-indexed rank each candidate reached in any retriever —
      // the relevance gate for seeding (see the seed block below). Only tracked
      // when seeding is active; otherwise it stays empty and costs nothing.
      const bestRank = new Map<string, number>();
      const noteRank = seedCtx.active
        ? (key: string, rank: number) => {
            const prev = bestRank.get(key);
            if (prev === undefined || rank + 1 < prev)
              bestRank.set(key, rank + 1);
          }
        : () => {};

      vectorResults.forEach((doc, rank) => {
        const key = doc.id || `${doc.path}:${doc.chunk_index}`;
        docMap.set(key, doc);
        const score = 1.0 / (RRF_K + rank + 1);
        candidateScores.set(key, (candidateScores.get(key) || 0) + score);
        noteRank(key, rank);
      });

      ftsResults.forEach((doc, rank) => {
        const key = doc.id || `${doc.path}:${doc.chunk_index}`;
        if (!docMap.has(key)) docMap.set(key, doc);
        const score = 1.0 / (RRF_K + rank + 1);
        candidateScores.set(key, (candidateScores.get(key) || 0) + score);
        noteRank(key, rank);
      });

      const fused = Array.from(candidateScores.entries())
        .sort((a, b) => b[1] - a[1])
        .map(([key]) => docMap.get(key))
        .filter(Boolean) as VectorRecord[];

      diagnostics?.capture("vector", vectorResults);
      diagnostics?.capture("fts", ftsResults);
      diagnostics?.capture("rrf", fused);

      const denseHead = vectorResults.slice(0, 3);
      // Release the full retrieval lists after keeping the semantic head.
      vectorResults.length = 0;
      ftsResults.length = 0;

      // Aider-style seeding (Phase 4): bump the RRF score of candidates matching
      // the agent's working context, gated by each candidate's own relevance so
      // off-topic seed files are never injected (the safety invariant). Because
      // the final ordering also reads candidateScores, this one bump propagates
      // through the stage-1 cosine cut, the stage-2 window, the rerank set, AND
      // the final score — and can recover a candidate fusion buried below the
      // display cut, which a rerank-only seed could not. See ./seed-weight.ts.
      if (seedCtx.active) {
        // Bound the scan to the relevant head of the pool. The gate is each
        // candidate's best retriever rank (bestRank), so off-topic seed chunks
        // that only appear deep in the pool are never lifted.
        const SEED_WINDOW = 200;
        const seedParams = seedParamsFromEnv();
        let boosted = false;
        for (const doc of fused.slice(0, SEED_WINDOW)) {
          const sym =
            seedCtx.symbols.size > 0
              ? matchesSeedSymbol(
                  seedCtx,
                  readSymbolArray(
                    (doc as { defined_symbols?: unknown }).defined_symbols,
                  ),
                  readSymbolArray(
                    (doc as { referenced_symbols?: unknown })
                      .referenced_symbols,
                  ),
                )
              : { def: false, ref: false };
          const match = {
            file: matchesSeedFile(seedCtx, doc.path),
            symbolDef: sym.def,
            symbolRef: sym.ref && !sym.def,
          };
          const key = doc.id || `${doc.path}:${doc.chunk_index}`;
          const bonus = seedBoost(
            match,
            bestRank.get(key) ?? Infinity,
            seedParams,
          );
          if (bonus > 0) {
            candidateScores.set(key, (candidateScores.get(key) ?? 0) + bonus);
            boosted = true;
          }
        }
        if (boosted) {
          fused.sort((a, b) => {
            const ka = a.id || `${a.path}:${a.chunk_index}`;
            const kb = b.id || `${b.path}:${b.chunk_index}`;
            return (
              (candidateScores.get(kb) ?? 0) - (candidateScores.get(ka) ?? 0)
            );
          });
        }
      }

      // Candidate-concentration gate (Bundle B, v0.17.2 OSS-fixture finding):
      // ColBERT rerank is shape-sensitive. When the post-fusion pool clusters
      // into one file (single-file-repo / concentrated shape, e.g. lodash) rerank
      // lifts recall sharply (+0.283 MRR on the OSS bench); on modular/spread
      // pools (express, platform) it regresses. So detect the concentrated regime
      // here and *add* rerank-on for it. This only ever flips doRerank false→true:
      // an explicit GMAX_RERANK=1 (doRerank already true) is never overridden off.
      const envConcThreshold = Number.parseFloat(
        process.env.GMAX_CONCENTRATION_THRESHOLD ?? "",
      );
      // <= 0 (or NaN with the default) keeps the gate active at 0.7; a value > 1
      // disables it (no possible share reaches it), giving a rerank-fully-off
      // baseline for sweeps without touching the doRerank default. 0.7 is the
      // sweep winner: highest threshold (least spurious firing) that still
      // retains lodash's +0.15 MRR lift while leaving express/platform flat.
      const CONCENTRATION_THRESHOLD =
        Number.isFinite(envConcThreshold) && envConcThreshold > 0
          ? envConcThreshold
          : 0.7;
      if (!doRerank) {
        // Histogram a fixed top-K window (not finalLimit) so the threshold stays
        // calibrated across callers regardless of the result window they request.
        const CONCENTRATION_K = 10;
        const window = fused.slice(0, CONCENTRATION_K);
        if (window.length > 0 && CONCENTRATION_THRESHOLD <= 1) {
          const buckets = new Map<string, number>();
          for (const doc of window) {
            buckets.set(doc.path, (buckets.get(doc.path) ?? 0) + 1);
          }
          let maxBucket = 0;
          for (const count of buckets.values()) {
            if (count > maxBucket) maxBucket = count;
          }
          const share = maxBucket / window.length;
          gateEvaluated = true;
          gateShare = share;
          if (share >= CONCENTRATION_THRESHOLD) {
            doRerank = true;
            gateActivated = true;
          }
        }
      }

      diagnostics?.capture("fusion", fused);

      // Item 8: Widen PRE_RERANK_K
      // Retrieve a wide set for Stage 1 filtering
      const envStage1 = Number.parseInt(process.env.GMAX_STAGE1_K ?? "", 10);
      const STAGE1_K =
        Number.isFinite(envStage1) && envStage1 > 0 ? envStage1 : 200;
      const topCandidates = fused.slice(0, STAGE1_K);

      diagnostics?.capture("stage1", topCandidates);

      // Free docMap — topCandidates already holds record references
      docMap.clear();

      // Item 9: Two-stage rerank
      // Stage 1: Cheap pooled cosine filter
      let stage2Candidates = topCandidates;
      const envStage2K = Number.parseInt(process.env.GMAX_STAGE2_K ?? "", 10);
      const STAGE2_K =
        Number.isFinite(envStage2K) && envStage2K > 0 ? envStage2K : 40;

      const envRerankTop = Number.parseInt(
        process.env.GMAX_RERANK_TOP ?? "",
        10,
      );
      const RERANK_TOP =
        Number.isFinite(envRerankTop) && envRerankTop > 0 ? envRerankTop : 20;
      const envBlend = Number.parseFloat(process.env.GMAX_RERANK_BLEND ?? "");
      const FUSED_WEIGHT =
        Number.isFinite(envBlend) && envBlend >= 0 ? envBlend : 0.5;

      if (queryPooled && topCandidates.length > STAGE2_K) {
        const cosineScores = topCandidates.map((doc) => {
          const docVec = doc.pooled_colbert_48d;
          // Reject missing or short vectors. Also treat an all-zero vector as
          // "no pooled signal" rather than a genuine cosine of 0 — chunks indexed
          // before the pooled-IPC fix (orchestrator.ts) stored all-zero padding,
          // and on a mixed index those must sort below chunks that carry real
          // pooled vectors, not tie with orthogonal ones.
          if (!docVec || docVec.length < queryPooled.length) return -1;
          // Manual cosine sim since we don't have helper here easily
          // Assuming vectors are normalized (which they should be from orchestrator)
          let dot = 0;
          let nonZero = false;
          for (let i = 0; i < queryPooled.length; i++) {
            const c = docVec[i] || 0;
            if (c !== 0) nonZero = true;
            dot += queryPooled[i] * c;
          }
          return nonZero ? dot : -1;
        });

        // Sort by cosine score and keep top N
        const withScore = topCandidates.map((doc, i) => ({
          doc,
          score: cosineScores[i],
        }));
        withScore.sort((a, b) => b.score - a.score);
        stage2Candidates = withScore.slice(0, STAGE2_K).map((x) => x.doc);
      }

      diagnostics?.capture("pooled", stage2Candidates);
      const diagnosticDetails = () => ({
        settings: {
          finalLimit,
          preK: PRE_RERANK_K,
          rrfK: RRF_K,
          stage1K: STAGE1_K,
          stage2K: STAGE2_K,
          rerankTop: RERANK_TOP,
          fusedWeight: FUSED_WEIGHT,
          pagerankEnabled,
          seedsActive: seedCtx.active,
          symbolQuery,
          pooledFilterApplied: !!queryPooled && topCandidates.length > STAGE2_K,
          testArtifactRequested: preference.tests,
          documentationRequested: preference.documentation,
          historyRequested: preference.history,
        },
        gate: {
          requestedRerank,
          threshold: CONCENTRATION_THRESHOLD,
          evaluated: gateEvaluated,
          share: gateShare,
          activated: gateActivated,
          rerankInvoked,
        },
        fts: { available: this.ftsAvailable, searchFailed: ftsSearchFailed },
      });
      const warnings: string[] = [];
      const lexicalWarning = lexicalSearchWarning({
        available: this.ftsAvailable,
        searchFailed: ftsSearchFailed,
        missingIndex: this.ftsIndexMissing,
      });
      if (lexicalWarning) warnings.push(lexicalWarning);
      if (stage2Candidates.length === 0) {
        return {
          data: [],
          ...(warnings.length ? { warnings } : {}),
          ...(diagnostics
            ? { diagnostics: diagnostics.finish(diagnosticDetails()) }
            : {}),
        };
      }

      const envMaxPerFile = Number.parseInt(
        process.env.GMAX_MAX_PER_FILE ?? "",
        10,
      );
      const MAX_PER_FILE =
        requestedMaxPerFile ??
        (Number.isFinite(envMaxPerFile) && envMaxPerFile > 0
          ? envMaxPerFile
          : 3);

      // Rank the entire bounded candidate pool before trimming the result count.
      // A limit-dependent cut here discarded contenders before structure boosts
      // and dedup, so requesting three results could hide the top match returned
      // by a ten-result request. Expensive reranking stays independently bounded;
      // display columns are still fetched only for the final results below.
      const displayCandidates = [...stage2Candidates];
      const rerankCandidates = stage2Candidates.slice(0, RERANK_TOP);

      // Symbol-definition promotion (1/2): membership. For a bare-symbol query,
      // ensure the chunk(s) that actually DEFINE the symbol reach the rerank set
      // even when the cosine / RERANK_TOP cuts would drop them — e.g. ErrorCodes
      // sits at pooled-cosine rank 24 (> RERANK_TOP=20) and resolveActor at fusion
      // rank 91 (> the stage-2 cut). Pulled from the top-200 fusion pool, bounded
      // so the rerank batch stays small. Must run before Phase B so the injected
      // chunks get their colbert data fetched for reranking. The score boost in
      // (2/2) below then lets them win dedup over their own method-child chunks.
      if (symbolQuery && rerankCandidates.length > 0) {
        const present = new Set(
          rerankCandidates.map((d) => d.id).filter(Boolean) as string[],
        );
        const displayPresent = new Set(
          displayCandidates.map((d) => d.id).filter(Boolean) as string[],
        );
        const MAX_INJECT = 5;
        let injected = 0;
        for (const d of topCandidates) {
          if (injected >= MAX_INJECT) break;
          if (!d.id || present.has(d.id)) continue;
          if (
            readSymbolArray(
              (d as { defined_symbols?: unknown }).defined_symbols,
            ).includes(symbolQuery)
          ) {
            rerankCandidates.push(d);
            present.add(d.id);
            if (!displayPresent.has(d.id)) {
              displayCandidates.push(d);
              displayPresent.add(d.id);
            }
            injected++;
          }
        }
      }

      // Selected rerank membership is separate from actual batch execution.
      diagnostics?.capture("rerank", rerankCandidates);

      const rerankStart = performance.now();
      // Phase B: Lazy-load colbert data only for the ~20 rerank candidates
      if (doRerank && rerankCandidates.length > 0) {
        const colbertRows = await runSearchStage(
          requestedRerank ? "requested-rerank" : "automatic-rerank",
          () =>
            this.readCandidateRows(table, rerankCandidates, [
              "id",
              "colbert",
              "colbert_scale",
              "doc_token_ids",
            ]),
        );
        const colbertMap = new Map(colbertRows.map((r: any) => [r.id, r]));
        for (const doc of rerankCandidates) {
          const extra = colbertMap.get(doc.id);
          if (extra) {
            (doc as any).colbert = extra.colbert;
            (doc as any).colbert_scale = extra.colbert_scale;
            (doc as any).doc_token_ids = extra.doc_token_ids;
          }
        }
      }

      const rerankScoreByKey = new Map<string, number>();
      if (doRerank && rerankCandidates.length > 0) {
        const rerankLabel = requestedRerank ? "Requested" : "Automatic";
        if (queryMatrixRaw.length === 0) {
          warnings.push(
            `${rerankLabel} reranking has no query token embeddings — it contributes no token-match scores. Check \`gmax config\` and have the operator restore the configured query embedding backend.`,
          );
        } else if (rerankCandidates.every((doc) => !doc.colbert?.length)) {
          warnings.push(
            `${rerankLabel} reranking has no stored candidate token embeddings — it contributes no token-match scores. Check \`gmax status --json\` and \`gmax config\`; have the store owner resolve index/model compatibility before planning any reindexing.`,
          );
        }
        rerankInvoked = true;
        const scores = await runSearchStage(
          requestedRerank ? "requested-rerank" : "automatic-rerank",
          () =>
            pool.rerank(
              {
                query: queryMatrixRaw,
                docs: rerankCandidates.map((doc) => ({
                  colbert:
                    (doc.colbert as
                      | Buffer
                      | Int8Array
                      | Uint8Array
                      | number[]) ?? [],
                  scale:
                    typeof doc.colbert_scale === "number"
                      ? doc.colbert_scale
                      : 1,
                  token_ids: Array.isArray((doc as any).doc_token_ids)
                    ? ((doc as any).doc_token_ids as number[])
                    : undefined,
                })),
                colbertDim,
              },
              signal,
            ),
        );
        for (const [idx, doc] of rerankCandidates.entries()) {
          const key = doc.id || `${doc.path}:${doc.chunk_index}`;
          rerankScoreByKey.set(key, scores?.[idx] ?? 0);
        }
      }
      timings.rerankMs = Math.round(performance.now() - rerankStart);

      type ScoredItem = {
        record: (typeof displayCandidates)[number];
        score: number;
        breakdown?: {
          rerank: number;
          fused: number;
          boost: number;
          archive: number;
          normalized: number;
        };
      };

      // Symbol-definition promotion (2/2): score. Multiplicatively boost any
      // candidate that defines the queried symbol so the definition chunk outranks
      // its own method-child chunks (e.g. the `BeyondError` class chunk vs its
      // constructor/toJSON, which otherwise score higher on the literal and evict
      // the parent in overlap dedup). Multiplicative keeps it scale-invariant
      // across the rerank-on (ColBERT maxsim) and rerank-off (fusion) score ranges.
      const envDefBoost = Number.parseFloat(process.env.GMAX_DEF_BOOST ?? "");
      const DEF_MATCH_BOOST =
        Number.isFinite(envDefBoost) && envDefBoost >= 1 ? envDefBoost : 5;

      // Favor answer-bearing passages already admitted by retrieval. This keeps
      // large structural chunks and file anchors from using every display slot.
      const passageBoost = new Map<string, number>();
      if (
        !symbolQuery &&
        !requestedRerank &&
        !seedCtx.active &&
        !preference.tests &&
        !preference.history
      ) {
        if (preference.documentation) {
          const admitted = new Set(displayCandidates.map((doc) => doc.id));
          for (const doc of fused.slice(0, 10)) {
            if (
              !doc.id ||
              !admitted.has(doc.id) ||
              doc.is_anchor ||
              !isMarkdownFile(doc.path) ||
              docStatusOf(doc)
            )
              continue;
            passageBoost.set(doc.id, 2);
            if (passageBoost.size === 2) break;
          }
        } else {
          const body = denseHead.find(
            (doc) =>
              !doc.is_anchor &&
              !isDocOrData(doc) &&
              !isTestPath(doc.path) &&
              doc.end_line > doc.start_line &&
              (doc.chunk_type === "function" || doc.chunk_type === "method"),
          );
          if (body?.id) passageBoost.set(body.id, 1.5);
        }
      }

      const scored: ScoredItem[] = displayCandidates.map((doc, idx) => {
        const key = doc.id || `${doc.path}:${doc.chunk_index}`;
        const fusedScore = candidateScores.get(key) ?? 0;
        const base = rerankScoreByKey.get(key) ?? (fusedScore || 1 / (idx + 1));
        const blended = base + FUSED_WEIGHT * fusedScore;
        const structure = this.applyStructureBoost(
          doc,
          blended,
          searchIntent,
          preference,
          docStatusOf(doc),
        );
        let boosted = structure.score * (passageBoost.get(key) ?? 1);
        if (
          symbolQuery &&
          readSymbolArray(
            (doc as { defined_symbols?: unknown }).defined_symbols,
          ).includes(symbolQuery)
        ) {
          boosted *= DEF_MATCH_BOOST;
        }
        return {
          record: doc,
          score: boosted,
          breakdown: explain
            ? {
                rerank: base,
                fused: fusedScore,
                boost: blended > 0 ? boosted / blended : 1,
                archive: structure.archive,
                normalized: 0,
              }
            : undefined,
        };
      });

      // PageRank tiebreaker (opt-in via GMAX_PAGERANK=1). Small additive delta on
      // top of the post-boost score, sourced from the per-project call graph. Read
      // docs/plans/2026-05-25-semantic-search-landscape.md (Bundle B / G1) for the
      // measurement criterion that decides whether this flag becomes default-on.
      if (pagerankEnabled && pathPrefix) {
        try {
          const { scores: prScores, max: prMax } = await loadOrComputePageRank(
            this.db,
            pathPrefix,
          );
          if (prMax > 0) {
            const envWeight = Number.parseFloat(
              process.env.GMAX_PR_WEIGHT ?? "",
            );
            const PR_WEIGHT =
              Number.isFinite(envWeight) && envWeight >= 0 ? envWeight : 0.05;
            for (const item of scored) {
              const raw = (item.record as { defined_symbols?: unknown })
                .defined_symbols;
              let defs: string[] = [];
              if (Array.isArray(raw)) {
                defs = raw.filter((v): v is string => typeof v === "string");
              } else if (
                raw &&
                typeof (raw as { toArray?: () => unknown }).toArray ===
                  "function"
              ) {
                try {
                  const arr = (raw as { toArray: () => unknown }).toArray();
                  if (Array.isArray(arr)) {
                    defs = arr.filter(
                      (v): v is string => typeof v === "string",
                    );
                  }
                } catch {}
              }
              const norm = pageRankBoostForSymbols(defs, prScores, prMax);
              item.score += PR_WEIGHT * norm;
            }
          }
        } catch (e) {
          console.warn(`[Searcher] PageRank tiebreaker failed: ${e}`);
        }
      }

      // Note: "boosted" was not previously declared -- fix to use "scored"
      scored.sort((a: ScoredItem, b: ScoredItem) => b.score - a.score);

      diagnostics?.capture(
        "scored",
        scored.map((item) => item.record),
      );

      // Item 11: Intelligent Deduplication
      const uniqueScored = this.deduplicateResults(scored);

      diagnostics?.capture(
        "dedup",
        uniqueScored.map((item) => item.record),
      );

      // Item 10: Per-file diversification
      const seenFiles = new Map<string, number>();
      const diversified: ScoredItem[] = [];

      for (const item of uniqueScored) {
        const path = item.record.path || "";
        const count = seenFiles.get(path) || 0;
        if (count < MAX_PER_FILE) {
          diversified.push(item);
          seenFiles.set(path, count + 1);
        } else {
          diagnostics?.noteFileLimit(item.record);
        }
        if (diversified.length >= finalLimit) break;
      }

      diagnostics?.capture(
        "final",
        diversified.map((item) => item.record),
      );

      // Phase C: Lazy-load display columns only for the final ~10 results
      const displayRows = await this.readCandidateRows(
        table,
        diversified.map((item) => item.record),
        [
          "id",
          "content",
          "defined_symbols",
          "parent_symbol",
          "imports",
          "exports",
          "summary",
          "file_skeleton",
        ],
      );
      const displayMap = new Map(displayRows.map((r: any) => [r.id, r]));
      for (const item of diversified) {
        const extra = displayMap.get(item.record.id);
        if (extra) {
          (item.record as any).content = extra.content;
          (item.record as any).defined_symbols = extra.defined_symbols;
          (item.record as any).parent_symbol = extra.parent_symbol;
          (item.record as any).imports = extra.imports;
          (item.record as any).exports = extra.exports;
          (item.record as any).summary = extra.summary;
          (item.record as any).file_skeleton = extra.file_skeleton;
        }
      }

      const finalResults = diversified.map((item: ScoredItem) => ({
        ...item.record,
        _score: item.score,
        _breakdown: item.breakdown,
        vector: undefined,
        colbert: undefined,
      }));

      // Item 12: Score Calibration
      const maxScore = finalResults.length > 0 ? finalResults[0]._score : 1.0;

      return {
        data: finalResults.map((r: (typeof finalResults)[number]) => {
          const chunk = this.mapRecordToChunk(r, r._score || 0, docStatusOf(r));

          // Normalize score relative to top result
          const normalized = maxScore > 0 ? r._score / maxScore : 0;

          let confidence: "High" | "Medium" | "Low" = "Low";
          if (normalized > 0.8) confidence = "High";
          else if (normalized > 0.5) confidence = "Medium";

          chunk.score = normalized;
          if ((r as any)._breakdown) {
            chunk.scoreBreakdown = { ...(r as any)._breakdown, normalized };
          }
          chunk.confidence = confidence;
          return chunk;
        }),
        ...(diagnostics
          ? {
              diagnostics: diagnostics.finish({
                ...diagnosticDetails(),
                settings: {
                  ...diagnosticDetails().settings,
                  maxPerFile: MAX_PER_FILE,
                  definitionBoost: DEF_MATCH_BOOST,
                },
              }),
            }
          : {}),
        ...(warnings.length ? { warnings } : {}),
      };
    } finally {
      timings.totalMs = Math.round(performance.now() - stageStart);
      table.close();
    }
  }
}
