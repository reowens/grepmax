import * as fs from "node:fs";
import * as path from "node:path";
import { McpServer } from "@modelcontextprotocol/server";
import {
  type StdioServerHandle,
  serveStdio,
} from "@modelcontextprotocol/server/stdio";
import { Command } from "commander";
import { z } from "zod";
import { PATHS } from "../config";
import {
  DEFAULT_SURPRISE_OPTIONS,
  type FilePairFinding,
  findingBucketLabel,
  formatPenaltySummary,
  lineLabel,
  MAX_SURPRISE_ROWS,
  type SurpriseAnalysisSummary,
  skeletonHint,
} from "../lib/analysis/surprising-connections";
import type {
  AuditResult,
  GraphDeadFacts,
  GraphNeighborHit,
  GraphPeekResult,
  GraphResolveResult,
  GraphRiskFact,
  GraphTraceResult,
} from "../lib/daemon/graph-handler";
import {
  callGraphVerb,
  decodeSymbolFamilies,
  runGraphAudit,
  runGraphDead,
  runGraphDependents,
  runGraphNeighbors,
  runGraphPaths,
  runGraphPeek,
  runGraphResolve,
  runGraphRisk,
  runGraphSubgraph,
  runGraphTests,
  runGraphTrace,
} from "../lib/daemon/graph-handler";
import type {
  ProjectOverview,
  SkeletonLookup,
  StoreReadDeps,
  SymbolEntry,
} from "../lib/daemon/rows-handler";
import {
  readRows,
  runProject,
  runSkeleton,
  runSymbols,
  scopeToWire,
  withLocalStore,
} from "../lib/daemon/rows-handler";
import type {
  SimilarResult,
  SurprisesResult,
} from "../lib/daemon/vector-handler";
import { runSimilar, runSurprises } from "../lib/daemon/vector-handler";
import type { CallerTree } from "../lib/graph/graph-builder";
import type { FileSubgraph } from "../lib/graph/graph-traversal";
import type {
  DependentHit,
  DetailedDependentHit,
  TestHit,
} from "../lib/graph/impact";
import { hopLabelAgent } from "../lib/graph/test-hits";
import { traceEvidenceNote } from "../lib/graph/trace-evidence";
import {
  GraphWorkBudget,
  type GraphWorkSummary,
  graphWorkNote,
} from "../lib/graph/work-budget";
import { resolveEmbeddingGeneration } from "../lib/index/embedding-generation";
import {
  assertEmbeddingSearchCompatible,
  embeddingFingerprintLabel,
  projectEmbeddingStatus,
} from "../lib/index/embedding-status";
import { readGlobalConfig } from "../lib/index/index-config";
import { boundedAgentList, boundedAgentText } from "../lib/output/agent-budget";
import { formatAgentSearchResults } from "../lib/output/agent-search-formatter";
import { docStatusTag } from "../lib/output/doc-status";
import {
  formatIndexStateFooter,
  formatWatchQueue,
  type IndexState,
} from "../lib/output/index-state-footer";
import {
  compactionSchema,
  deadResult,
  MCP_READ_OUTPUT_SCHEMAS,
  traceResult,
} from "../lib/output/mcp-results";
import {
  projectCounts,
  projectCoverageNotice,
} from "../lib/output/project-coverage";
import { annotateSkeletonLines } from "../lib/skeleton/annotator";
import type { Skeletonizer } from "../lib/skeleton/skeletonizer";
import { extractSymbolsFromSkeleton } from "../lib/skeleton/symbol-extractor";
import { formatCompactionStatus } from "../lib/store/compaction-result";
import type {
  ChunkType,
  FileMetadata,
  SearchFilter,
  SearchResponse,
} from "../lib/store/types";
import { packByBudget } from "../lib/utils/budget-pack";
import { resolveCrossProjectScope } from "../lib/utils/cross-project";
import type { DaemonResponse } from "../lib/utils/daemon-client";
import { sendDaemonCommand } from "../lib/utils/daemon-client";
import { isIndexableFile } from "../lib/utils/file-utils";
import { formatTimeAgo } from "../lib/utils/format-helpers";
import { extractImports } from "../lib/utils/import-extractor";
import {
  checkMcpCancellation,
  mcpOperation,
  mcpSignal,
  withMcpExecution,
  withoutMcpExecution,
} from "../lib/utils/mcp-execution";
import {
  isPathWithin,
  resolveContainedFile,
  resolveContainedPath,
} from "../lib/utils/path-containment";
import { listProjects, type ProjectEntry } from "../lib/utils/project-registry";
import { ensureProjectPaths, findProjectRoot } from "../lib/utils/project-root";
import {
  formatRepoContext,
  getRepoStatus,
  readRepoStatus,
} from "../lib/utils/repo-status";
import { resourceBudget } from "../lib/utils/resource-budget";
import type { ResolvedScope } from "../lib/utils/scope-filter";
import { resolveScope } from "../lib/utils/scope-filter";
import {
  classifyDaemonError,
  isOversizeError,
  isStoreAccessRefused,
  withStoreRead,
} from "../lib/utils/store-access";
import {
  currentStoreContext,
  storeInventory,
  withStoreContext,
} from "../lib/utils/store-context";
import { matchStore } from "../lib/utils/stores";
import { launchWatcher } from "../lib/utils/watcher-launcher";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

export function toStringArray(val: unknown): string[] {
  if (Array.isArray(val)) return val.filter((v) => typeof v === "string");
  if (val && typeof (val as any).toArray === "function") {
    try {
      const arr = (val as any).toArray();
      return Array.isArray(arr) ? arr.filter((v) => typeof v === "string") : [];
    } catch {
      return [];
    }
  }
  return [];
}

export type ToolResult = {
  content: Array<{ type: "text"; text: string }>;
  isError?: boolean;
  structuredContent?: Record<string, unknown>;
};

export function ok(
  text: string,
  structuredContent?: Record<string, unknown>,
): ToolResult {
  return {
    content: [{ type: "text", text }],
    ...(structuredContent ? { structuredContent } : {}),
  };
}

export function err(text: string): ToolResult {
  return { content: [{ type: "text", text }], isError: true };
}

/**
 * The two daemon answers that mean "not usable *yet*", as opposed to "your
 * request was wrong".
 *
 * `project not watched` is the daemon still picking a project up; `daemon not
 * ready` is its store still opening. A CLI command reports both — there is a
 * user at a prompt who can wait or re-run — but an MCP tool call gets no second
 * attempt, so it degrades to its own store read for the life of that one call.
 * That is why these live here and not in `withStoreRead`'s built-in set.
 */
export function isMcpSessionFallback(error: unknown): boolean {
  const message = String(error ?? "").toLowerCase();
  return (
    message.includes("project not watched") ||
    message.includes("daemon not ready")
  );
}

/**
 * MCP's read-tool fallback policy, in one object so every tool shares it.
 *
 * - `fallbackOnOversize` — the daemon's 2 MB response cap. See
 *   `isOversizeError` for why MCP opts in and the CLI does not.
 * - `extraFallback` — the two session-readiness answers above.
 *
 * Everything else (`DAEMON_BUSY`, timeouts, scope rejections, store failures) is
 * a live daemon saying no, and is reported. Falling back there would put a
 * second opener on the store while the daemon is working.
 */
/**
 * Watch-lease cadence. Renewal is cheap (one IPC line), and the TTL is three
 * renewals long so a slow tick or a daemon restart does not drop the project.
 */
const MCP_WATCH_LEASE_RENEW_MS = 5 * 60 * 1000;
const MCP_WATCH_LEASE_TTL_MS = 3 * MCP_WATCH_LEASE_RENEW_MS;

const MCP_STORE_FALLBACK = {
  fallbackOnOversize: true,
  extraFallback: isMcpSessionFallback,
} as const;

/**
 * Kept as a named predicate because `daemonSearch`'s callers and its tests read
 * as one rule; the rule itself is now assembled from `withStoreRead`'s
 * classification rather than restated as a second string table.
 */
export function shouldFallbackMcpDaemonSearch(error: unknown): boolean {
  return (
    classifyDaemonError(error) === "no-daemon" ||
    isOversizeError(error) ||
    isMcpSessionFallback(error)
  );
}

export function isExplicitCrossProjectSearch(
  args: Record<string, unknown>,
  isSearchAll = false,
): boolean {
  return (
    isSearchAll ||
    args.scope === "all" ||
    (typeof args.projects === "string" && args.projects.trim() !== "") ||
    (typeof args.exclude_projects === "string" &&
      args.exclude_projects.trim() !== "")
  );
}

export function resolveMcpProject(
  requested: unknown,
  currentRoot: string,
  projects: ProjectEntry[] = listProjects(),
): ProjectEntry | undefined {
  if (typeof requested === "string" && requested.trim()) {
    const value = requested.trim();
    const byName = projects.filter((project) => project.name === value);
    if (byName.length === 1) return byName[0];
    if (byName.length > 1) return undefined;
    const resolved = path.resolve(value);
    const physical = (value: string): string => {
      try {
        return fs.realpathSync(value);
      } catch {
        return path.resolve(value);
      }
    };
    return projects.find(
      (project) => physical(project.root) === physical(resolved),
    );
  }

  const resolvedCurrent = path.resolve(currentRoot);
  const physical = (value: string): string => {
    try {
      return fs.realpathSync(value);
    } catch {
      return path.resolve(value);
    }
  };
  const exact = projects.find(
    (project) => physical(project.root) === physical(resolvedCurrent),
  );
  if (exact) return exact;
  return projects
    .filter((project) =>
      isPathWithin(physical(project.root), physical(resolvedCurrent)),
    )
    .sort((a, b) => b.root.length - a.root.length)[0];
}

export function containMcpTarget(root: string, target: string): string {
  return path.isAbsolute(target) ||
    target.includes("/") ||
    target.includes("\\")
    ? resolveContainedPath(root, target)
    : target;
}

export function mcpRootPrefix(root: string): string {
  return root.endsWith(path.sep) ? root : `${root}${path.sep}`;
}

export function resolveMcpSourceFile(
  roots: string[],
  candidate: string,
): string | undefined {
  for (const root of roots) {
    try {
      return resolveContainedFile(root, candidate);
    } catch {}
  }
  return undefined;
}

type McpSearchFilterOptions = {
  minScore?: number;
  maxPerFile?: number;
  namePattern?: string;
};

type McpPointerFormatOptions = McpSearchFilterOptions & {
  includeImports?: boolean;
  getImportsForFile?: (absPath: string) => string;
  query?: string;
};

function chunkAbsPath(chunk: ChunkType): string {
  const metadata = chunk.metadata as FileMetadata | undefined;
  return String((chunk as any).path || metadata?.path || "");
}

function chunkSymbols(chunk: ChunkType): string[] {
  return toStringArray((chunk as any).definedSymbols ?? chunk.defined_symbols);
}

// searcher.search() returns mapped ChunkType objects: the absolute path lives in
// metadata.path and line numbers in generated_metadata, never at the top level.
// Handlers that consume search results must read through these — reading r.path /
// r.start_line directly yields undefined (and crashed build_context's rel()).
// Use nullish (not ||) so a legitimate line 0 isn't skipped.
export function searchResultPath(r: any): string {
  return String(r?.path ?? r?.metadata?.path ?? "");
}

export function searchResultStartLine(r: any): number {
  return Number(
    r?.startLine ?? r?.start_line ?? r?.generated_metadata?.start_line ?? 0,
  );
}

export function searchResultEndLine(r: any, fallbackStart = 0): number {
  return Number(
    r?.endLine ??
      r?.end_line ??
      r?.generated_metadata?.end_line ??
      fallbackStart,
  );
}

export function filterMcpSearchResults(
  data: ChunkType[],
  options: McpSearchFilterOptions = {},
): ChunkType[] {
  let results = data;
  const minScore = options.minScore ?? 0;
  if (minScore > 0) {
    results = results.filter(
      (r) => typeof r.score !== "number" || r.score >= minScore,
    );
  }

  const maxPerFile = options.maxPerFile ?? 0;
  if (maxPerFile > 0) {
    const counts = new Map<string, number>();
    results = results.filter((r) => {
      const absPath = chunkAbsPath(r);
      const count = counts.get(absPath) || 0;
      if (count >= maxPerFile) return false;
      counts.set(absPath, count + 1);
      return true;
    });
  }

  if (options.namePattern) {
    try {
      const regex = new RegExp(options.namePattern, "i");
      results = results.filter((r) =>
        chunkSymbols(r).some((symbol) => regex.test(symbol)),
      );
    } catch {
      // Preserve existing MCP behavior: invalid regex means no name filter.
    }
  }

  return results;
}

export function formatMcpPointerSearchResults(
  data: ChunkType[],
  displayRoot: string,
  options: McpPointerFormatOptions = {},
): string {
  return formatAgentSearchResults(
    filterMcpSearchResults(data, options),
    displayRoot,
    {
      includeImports: options.includeImports,
      getImportsForFile: options.getImportsForFile,
      query: options.query,
    },
  );
}

/**
 * Takes summary + findings rather than a whole `SurpriseAnalysisResult`: the
 * `vector.surprises` verb drops the raw `pairs` array (the bulk of the object,
 * and nothing renders it), so this is the shape both paths can supply.
 */
export function formatMcpSurprisingConnections(
  result: {
    summary: SurpriseAnalysisSummary;
    findings: FilePairFinding[];
  },
  top = 10,
): string {
  const { summary, findings } = result;
  const lines = [
    [
      "summary",
      `sampled=${summary.sampledAnchors}`,
      `code=${summary.codeRows}`,
      `pairs=${summary.acceptedPairs}`,
      `file_pairs=${summary.acceptedFilePairs}`,
      `score_p90=${summary.actionabilityScore.p90}`,
    ].join("\t"),
  ];

  for (const finding of findings.slice(0, top)) {
    const pair = finding.representative;
    lines.push(
      [
        "surprise",
        finding.score.toFixed(3),
        finding.maxSimilarity.toFixed(3),
        String(finding.pairCount),
        finding.fileA,
        finding.fileB,
        lineLabel(pair.source),
        lineLabel(pair.target),
        finding.reasons.join(","),
        `buckets=${findingBucketLabel(finding, summary.options.dirDepth)}`,
        `top_sims=${finding.topSimilarities.join(",")}`,
        `penalties=${formatPenaltySummary(pair.scoreParts)}`,
        `next=${skeletonHint(finding)}`,
      ].join("\t"),
    );
  }

  if (findings.length === 0) lines.push("none");
  return lines.join("\n");
}

export function mcpLogQuery(
  name: string,
  args: Record<string, unknown>,
): string {
  const direct = args.query ?? args.symbol ?? args.target;
  if (direct !== undefined && direct !== null && String(direct) !== "") {
    return String(direct);
  }
  if (name === "surprising_connections") {
    const parts = [
      "surprising_connections",
      typeof args.root === "string" && args.root ? `root=${args.root}` : "",
      typeof args.in === "string" && args.in ? `in=${args.in}` : "",
      typeof args.exclude === "string" && args.exclude
        ? `exclude=${args.exclude}`
        : "",
    ].filter(Boolean);
    return parts.join(" ");
  }
  return "";
}

// ---------------------------------------------------------------------------
// Command
// ---------------------------------------------------------------------------

export const MCP_CORE_TOOLS = [
  "semantic_search",
  "repo_status",
  "list_projects",
  "list_symbols",
  "extract_symbol",
  "code_skeleton",
  "trace_calls",
  "impact_analysis",
] as const;

const MCP_WATCH_TOOLS = new Set([
  "semantic_search",
  "code_skeleton",
  "trace_calls",
  "extract_symbol",
  "peek_symbol",
  "dead",
  "audit",
  "surprising_connections",
  "get_neighbors",
  "find_paths",
  "subgraph_for_files",
  "list_symbols",
  "related_files",
  "recent_changes",
  "diff_changes",
  "find_tests",
  "impact_analysis",
  "find_similar",
  "build_context",
  "review_risk",
]);

export function mcpToolAnnotations(name: string) {
  return {
    readOnlyHint: name === "repo_status",
    destructiveHint: MCP_WATCH_TOOLS.has(name),
    idempotentHint: name === "repo_status",
    openWorldHint: false,
  };
}

export function parseMcpToolProfile(
  value: string | undefined,
): "core" | "full" {
  if (value === undefined) return "full";
  if (value === "core" || value === "full") return value;
  throw new Error(
    "GMAX_MCP_TOOL_PROFILE must be exactly core or full (or unset)",
  );
}

export const mcp = new Command("mcp")
  .description("Start MCP server (stdio, auto-started by plugins)")
  .action(async (_optsArg, _cmd) => {
    // Capture once, before any client registration or transport/background work.
    let profile: "core" | "full";
    try {
      profile = parseMcpToolProfile(process.env.GMAX_MCP_TOOL_PROFILE);
    } catch (error) {
      process.stderr.write(
        `gmax: ${error instanceof Error ? error.message : String(error)}\n`,
      );
      process.exitCode = 2;
      return;
    }
    process.title = "gmax-mcp";
    try {
      const client = resourceBudget.registerClient();
      process.once("exit", () => {
        try {
          client.release();
        } catch {}
      });
    } catch (error) {
      console.error(
        `gmax: resource coordination unavailable; heavy work paused (${error instanceof Error ? error.message : "unknown"})`,
      );
    }

    // --- Lifecycle ---

    // No per-session VectorDB. Every read tool goes through the daemon's read
    // verbs, and the only store this process may open is the short-lived one
    // `withLocalStore` opens and closes inside a `withStoreRead` fallback — so
    // an MCP session holds no reader marker under ~/.gmax/lancedb.lease/readers/
    // while a daemon serving the verbs is up.
    let _skeletonizer: Promise<Skeletonizer> | undefined;
    let stdio: StdioServerHandle | undefined;
    let watchTimer: ReturnType<typeof setInterval> | undefined;
    const watchedRoots = new Set<string>();
    let closing = false;

    // Close the SDK connection before exit so pending requests are aborted.
    const exit = () => {
      if (closing) return;
      closing = true;
      clearInterval(watchTimer);
      setTimeout(() => process.exit(0), 1000).unref();
      void Promise.resolve(stdio?.close()).finally(() => process.exit(0));
    };

    process.on("SIGINT", exit);
    process.on("SIGTERM", exit);

    // Exit promptly on disconnect, including sessions with a lease timer.
    process.stdin.on("end", exit);
    process.stdin.on("close", exit);

    process.on("unhandledRejection", (reason, promise) => {
      console.error(
        "[ERROR] Unhandled Rejection at:",
        promise,
        "reason:",
        reason,
      );
    });

    // MCP uses stdout — redirect all logs to stderr
    console.log = (...args: unknown[]) => {
      process.stderr.write(`[LOG] ${args.join(" ")}\n`);
    };
    console.error = (...args: unknown[]) => {
      process.stderr.write(`[ERROR] ${args.join(" ")}\n`);
    };
    console.debug = (..._args: unknown[]) => {};

    // --- Project context ---

    const projectRoot = findProjectRoot(process.cwd());
    const paths = ensureProjectPaths(projectRoot, { dryRun: true });
    const currentRoot = () => currentStoreContext()?.root ?? projectRoot;
    const storeProjects = () =>
      currentStoreContext()?.projects ?? listProjects();
    const storeConfig = () =>
      currentStoreContext()?.config ?? readGlobalConfig();
    const secondary = () => currentStoreContext()?.secondary ?? false;
    const storeDir = () =>
      currentStoreContext()?.lancedbDir ?? paths.lancedbDir;

    // Propagate project root to worker processes
    process.env.GMAX_PROJECT_ROOT = paths.root;

    // --- Store access ---

    function sendMcpCommand(
      cmd: Record<string, unknown>,
      opts?: { timeoutMs?: number },
    ): Promise<DaemonResponse> {
      return mcpOperation(`Daemon: ${cmd.cmd}`, () =>
        sendDaemonCommand(cmd, { ...opts, signal: mcpSignal() }),
      );
    }

    /**
     * One read through the access policy, with MCP's fallback allowances. The
     * `inProcess` branch is entered only when no daemon serves the verb.
     */
    function readStore<T>(
      name: string,
      opts: {
        daemon: () => Promise<DaemonResponse>;
        render: (resp: DaemonResponse) => T;
        inProcess: () => Promise<T>;
        daemonErrorMessage?: (resp: DaemonResponse) => string;
      },
    ): Promise<T> {
      return withStoreRead<T>(name, {
        signal: mcpSignal(),
        ...opts,
        ...MCP_STORE_FALLBACK,
        skipDaemon: secondary(),
      });
    }

    /** Open the shared store for the duration of one fallback, then close it. */
    function localStore<T>(
      fn: (deps: StoreReadDeps) => Promise<T>,
    ): Promise<T> {
      return mcpOperation("Reading selected local store", () =>
        withLocalStore(
          storeDir(),
          async (deps) => {
            checkMcpCancellation();
            return fn(deps);
          },
          storeConfig().vectorDim,
        ),
      );
    }

    /** A graph verb with MCP's fallback allowances. */
    function graphVerb<T>(
      verb: string,
      call: {
        projectRoot: string;
        scope: ResolvedScope;
        payload?: Record<string, unknown>;
        render: (resp: DaemonResponse) => T;
        inProcess: () => Promise<T>;
      },
    ): Promise<T> {
      return mcpOperation(`Reading ${verb}`, () =>
        callGraphVerb<T>(verb, {
          ...call,
          signal: mcpSignal(),
          fallback: {
            ...MCP_STORE_FALLBACK,
            ...(secondary() ? { skipDaemon: true } : {}),
          },
        }),
      );
    }

    /**
     * MCP tools take no `--in`/`--exclude`, so a tool's scope is always the
     * whole project. Building it through `resolveScope` anyway keeps the wire
     * shape identical to the CLI's.
     */
    function projectScope(root: string): ResolvedScope {
      return resolveScope({ projectRoot: root });
    }

    /**
     * Turn a thrown error into a tool result. A store-access refusal is already
     * one actionable line, so it is passed through verbatim rather than buried
     * under a `<Tool> failed:` prefix. It should never fire here — an MCP server
     * is spawned by the editor, not from inside a sandboxed Bash tool — but the
     * path exists so the message is right if it ever does.
     */
    function toolError(prefix: string, e: unknown): ToolResult {
      if (isStoreAccessRefused(e)) return err(e.message);
      return err(`${prefix}: ${e instanceof Error ? e.message : String(e)}`);
    }

    /**
     * Search through the daemon, falling back to a Searcher over a store this
     * process opens only for the duration of the call. Replaces the old
     * `daemonSearch(...) ?? getSearcher().search(...)` pair, whose null return
     * encoded the same fallback rule `withStoreRead` now owns.
     */
    function searchStore(args: {
      projectRoot: string;
      query: string;
      limit: number;
      filters?: SearchFilter;
      pathPrefix?: string;
      rerank?: boolean;
      seeds?: { files?: string[]; symbols?: string[] };
      history?: boolean;
    }): Promise<SearchResponse> {
      return readStore<SearchResponse>("search", {
        daemon: () =>
          sendMcpCommand(
            {
              cmd: args.filters?.projectRoots ? "search-v2" : "search",
              ...args,
            },
            { timeoutMs: 60_000 },
          ),
        render: (resp) => {
          const warnings = Array.isArray(resp.warnings)
            ? resp.warnings.filter((w): w is string => typeof w === "string")
            : [];
          const health = formatIndexStateFooter(
            resp.indexState as IndexState | undefined,
            { agent: true },
          );
          if (health) warnings.push(health);
          return {
            data: Array.isArray(resp.data) ? (resp.data as ChunkType[]) : [],
            warnings,
          };
        },
        inProcess: () =>
          localStore(async (deps) => {
            const { Searcher } = await import("../lib/search/searcher");
            const { WorkerPool } = await import("../lib/workers/pool");
            const pool = secondary()
              ? new WorkerPool(
                  resolveEmbeddingGeneration(storeConfig()),
                  storeConfig().embedMode,
                )
              : undefined;
            try {
              const searcher = new Searcher(deps.vectorDb!, pool);
              return await searcher.search(
                args.query,
                args.limit,
                {
                  rerank: args.rerank,
                  seeds: args.seeds,
                  history: args.history,
                  projectRoot: args.projectRoot,
                },
                args.filters,
                args.pathPrefix,
                undefined,
                mcpSignal(),
              );
            } finally {
              await pool?.destroy();
            }
          }),
        daemonErrorMessage: (resp) =>
          [resp.error, resp.hint]
            .filter((value) => typeof value === "string" && value)
            .join(": ") || "daemon search failed",
      });
    }

    /**
     * `graph.peek`: the symbol's single-hop graph plus its defining chunk's
     * metadata, and the multi-hop caller tree when `depth > 1`. Shared by
     * `peek_symbol` and `semantic_search`'s symbol mode, which used to issue the
     * same `buildGraph` call through their own GraphBuilder.
     */
    function peekSymbolGraph(
      root: string,
      symbol: string,
      depth: number,
    ): Promise<GraphPeekResult> {
      const scope = projectScope(root);
      return graphVerb<GraphPeekResult>("graph.peek", {
        projectRoot: root,
        scope,
        payload: { target: symbol, depth, includeTests: false },
        render: (resp) => resp.peek as GraphPeekResult,
        inProcess: () =>
          localStore((deps) =>
            runGraphPeek(deps.vectorDb!, {
              symbol,
              depth,
              scope,
              includeTests: false,
            }),
          ),
      });
    }

    /**
     * `graph.resolve`: a target (symbol name or file path) to the symbols it
     * names. Shared by `find_tests` and `impact_analysis`.
     */
    function resolveTarget(
      root: string,
      target: string,
    ): Promise<GraphResolveResult> {
      const scope = projectScope(root);
      return graphVerb<GraphResolveResult>("graph.resolve", {
        projectRoot: root,
        scope,
        payload: { target },
        render: (resp) => ({
          symbols: (resp.symbols as string[]) ?? [],
          resolvedAsFile: resp.resolvedAsFile === true,
          symbolFamilies:
            (resp.symbolFamilies as GraphResolveResult["symbolFamilies"]) ??
            null,
        }),
        inProcess: () =>
          localStore((deps) =>
            runGraphResolve(deps.vectorDb!, { target, projectRoot: root }),
          ),
      });
    }

    /** `graph.tests`: the reverse call graph's test hits for a symbol set. */
    function findTestsForSymbols(
      root: string,
      symbols: string[],
      depth: number,
      families: GraphResolveResult["symbolFamilies"],
    ): Promise<TestHit[]> {
      const scope = projectScope(root);
      return graphVerb<TestHit[]>("graph.tests", {
        projectRoot: root,
        scope,
        payload: { symbols, depth, families },
        render: (resp) => (resp.hits as TestHit[]) ?? [],
        inProcess: () =>
          localStore((deps) =>
            runGraphTests(deps.vectorDb!, {
              symbols,
              queryRoot: root,
              depth,
              excludePrefixes: scope.excludePrefixes,
              families: decodeSymbolFamilies(families),
            }),
          ),
      });
    }

    /**
     * `rows.locate`: a batch of row selects, one result array per matcher in
     * order. Batched so a per-symbol loop costs one round trip, not hundreds.
     */
    function locateRows(
      root: string,
      req: {
        select: string[];
        matches: Parameters<typeof readRows>[0]["matches"];
        limit?: number;
        scoped?: boolean;
      },
    ): Promise<Array<Record<string, unknown>>[]> {
      return mcpOperation("Locating indexed rows", () =>
        readRows({
          signal: mcpSignal(),
          name: "locate",
          projectRoot: root,
          lancedbDir: storeDir(),
          vectorDim: storeConfig().vectorDim,
          scope: projectScope(root),
          fallback: { ...MCP_STORE_FALLBACK, skipDaemon: secondary() },
          ...req,
        }),
      );
    }

    /**
     * Chunk and file totals for `index_status`, summed per registered project.
     *
     * The old code asked the store for `countRows()` and a distinct-path scan
     * over the whole table. There is no whole-table read verb — deliberately:
     * the daemon's `project-stats` is per project, and summing it keeps the
     * daemon and in-process paths on the *same* per-prefix counts instead of
     * one counting orphaned rows the other cannot see. A failed per-project
     * call contributes nothing rather than failing the tool, exactly as
     * `gmax status` degrades to its cached counts.
     */
    async function indexTotals(
      projects: ProjectEntry[],
    ): Promise<{ chunks: number; files: number }> {
      let chunks = 0;
      let files = 0;
      for (const project of projects) {
        checkMcpCancellation();
        const totals = await readStore<{ chunks: number; files: number }>(
          "project-stats",
          {
            daemon: () =>
              sendMcpCommand(
                { cmd: "project-stats", root: project.root },
                { timeoutMs: 30_000 },
              ),
            render: (resp) => ({
              chunks: typeof resp.chunks === "number" ? resp.chunks : 0,
              files: typeof resp.files === "number" ? resp.files : 0,
            }),
            inProcess: () =>
              localStore(async (deps) => {
                const prefix = project.root.endsWith("/")
                  ? project.root
                  : `${project.root}/`;
                return {
                  chunks: await deps.vectorDb!.countRowsForPath(prefix),
                  files: await deps.vectorDb!.countDistinctFilesForPath(prefix),
                };
              }),
          },
        ).catch(() => ({ chunks: 0, files: 0 }));
        chunks += totals.chunks;
        files += totals.files;
      }
      return { chunks, files };
    }

    /** `rows.skeleton`: the stored per-file skeleton (and the symbol lookup). */
    function lookupSkeleton(
      root: string,
      req: { path?: string; symbol?: string },
    ): Promise<SkeletonLookup> {
      return readStore<SkeletonLookup>("skeleton", {
        daemon: () =>
          sendMcpCommand(
            { cmd: "rows.skeleton", projectRoot: root, ...req },
            { timeoutMs: 30_000 },
          ),
        render: (resp) => ({
          path: (resp.path ?? null) as string | null,
          skeleton: (resp.skeleton ?? null) as string | null,
        }),
        inProcess: () =>
          localStore((deps) =>
            runSkeleton(deps, { projectRoot: root, ...req }),
          ),
      });
    }

    function getSkeletonizer(): Promise<Skeletonizer> {
      // Share the import and initialization across concurrent tool calls.
      _skeletonizer ??= import("../lib/skeleton/skeletonizer")
        .then(async ({ Skeletonizer }) => {
          const skeletonizer = new Skeletonizer();
          await skeletonizer.init();
          return skeletonizer;
        })
        .catch((error) => {
          _skeletonizer = undefined;
          throw error;
        });
      return _skeletonizer;
    }

    // --- Background watcher ---

    // This server's watch lease. It names our PID, so the daemon drops it the
    // minute this session exits; the TTL only covers a wedged server.
    const WATCH_LEASE = {
      holder: `mcp:${process.pid}`,
      pid: process.pid,
      ttlMs: MCP_WATCH_LEASE_TTL_MS,
    };

    async function ensureWatcher(root?: string): Promise<void> {
      return withoutMcpExecution(async () => {
        try {
          const watchRoot =
            root ??
            resolveMcpProject(undefined, currentRoot(), storeProjects())?.root;
          if (
            !watchRoot ||
            secondary() ||
            matchStore(watchRoot).kind !== "primary"
          )
            return;
          const result = await launchWatcher(watchRoot, WATCH_LEASE);
          if (closing) return;
          if (result.ok) {
            watchedRoots.add(watchRoot);
            // Discovery/catalog requests never reach this path. Renew only roots
            // actually read by this session, with one timer for the whole process.
            watchTimer ??= setInterval(() => {
              for (const root of watchedRoots) void ensureWatcher(root);
            }, MCP_WATCH_LEASE_RENEW_MS).unref();
          }
          if (result.ok && !result.reused) {
            console.log(
              `[MCP] Started background watcher for ${watchRoot} (PID: ${result.pid})`,
            );
          }
        } catch (err) {
          console.error("[MCP] Watcher startup failed:", err);
        }
      });
    }

    // Resolve the registered project this server scopes to. The server pins to
    // its launch cwd (findProjectRoot, .git-only), but a registered project may
    // be an umbrella with no .git of its own — so a session launched in a
    // subdirectory resolves to a path that isn't the registered root. Prefer an
    // exact registry match; otherwise walk the registry for an ancestor that
    // covers the cwd, and scope to it instead of silently widening to the whole
    // index. `root` is the registered project root to scope to.
    function resolveRegisteredProject(requested?: unknown): {
      proj: ProjectEntry | undefined;
      root: string;
    } {
      const project = resolveMcpProject(
        requested,
        currentRoot(),
        storeProjects(),
      );
      if (project) return { proj: project, root: project.root };
      return { proj: undefined, root: currentRoot() };
    }

    // --- Tool handlers ---

    async function handleSemanticSearch(
      args: Record<string, unknown>,
      isSearchAll = false,
    ): Promise<ToolResult> {
      const query = String(args.query || "");
      if (!query) return err("Missing required parameter: query");
      const searchAll = isExplicitCrossProjectSearch(args, isSearchAll);

      const limit = Math.min(Math.max(Number(args.limit) || 3, 1), 50);

      // Project resolution. The server is pinned to whatever cwd it launched in
      // (resolved once at startup). Resolve that cwd to its registered project —
      // exact match, or a registered ancestor when the cwd is a subdirectory of
      // an umbrella project. Searches scope to `resolvedRoot`.
      const { proj, root: resolvedRoot } = resolveRegisteredProject(args.root);

      if (
        searchAll &&
        (args.root !== undefined ||
          args.path !== undefined ||
          args.exclude !== undefined)
      ) {
        return err(
          "root, path, and exclude are single-project filters; omit them for cross-project search.",
        );
      }

      // Cross-project search (the whole index) is opt-in: it happens only when
      // the caller passes scope:"all" or projects:"…". Otherwise we require a
      // resolved project and error loudly when there isn't one — never silently
      // widen a scoped query to every indexed project.
      if (!searchAll) {
        if (!proj) {
          if (typeof args.root === "string") {
            return err(
              "Project not added to gmax yet. Ask the person before indexing it with `gmax add`.",
            );
          }
          const indexed = storeProjects().filter(
            (p) => p.status !== "pending" && (p.chunkCount ?? 0) > 0,
          );
          if (indexed.length === 0) {
            return err(
              "No indexed projects yet. Ask the person before indexing a repo with `gmax add`.",
            );
          }
          return err(
            `${path.basename(projectRoot)}/ isn't an indexed gmax project. ` +
              `Pass scope:"all" to search all ${indexed.length} indexed project(s), ` +
              `projects:"name" to target specific ones, or cd into an indexed project.`,
          );
        }
        if (proj.status === "pending" || proj.chunkCount === 0) {
          return err(
            "Project not indexed yet. It is registered; search works once indexing finishes (see `gmax status`).",
          );
        }
        void ensureWatcher(resolvedRoot);
      }

      try {
        // Determine path prefix and display root for relative paths
        let pathPrefix: string | undefined;
        const displayRoot = resolvedRoot;
        let projectScope: ReturnType<typeof resolveScope> | undefined;

        if (!searchAll) {
          projectScope = resolveScope({
            projectRoot: resolvedRoot,
            in: typeof args.path === "string" ? args.path : undefined,
            exclude:
              typeof args.exclude === "string" ? args.exclude : undefined,
          });
          pathPrefix = projectScope.pathPrefix;
        }

        const filters: SearchFilter = {};
        if (typeof args.file === "string" && args.file) {
          filters.file = args.file;
        }
        if (typeof args.language === "string" && args.language) {
          filters.language = args.language;
        }
        if (typeof args.role === "string" && args.role) {
          filters.role = args.role;
        }
        if (searchAll) {
          const crossScope = resolveCrossProjectScope(
            {
              allProjects:
                searchAll &&
                !(typeof args.projects === "string" && args.projects.trim()),
              projects:
                typeof args.projects === "string" ? args.projects : undefined,
              excludeProjects:
                typeof args.exclude_projects === "string"
                  ? args.exclude_projects
                  : undefined,
            },
            storeProjects(),
          );
          if (crossScope.projectRoots.length === 0) {
            return err("No matching indexed projects.");
          }
          filters.projectRoots = crossScope.projectRoots;
        } else if (projectScope) {
          if (projectScope.inPrefixes.length > 0) {
            filters.inPrefixes = projectScope.inPrefixes;
          }
          if (projectScope.excludePrefixes.length > 0) {
            filters.excludePrefixes = projectScope.excludePrefixes;
          }
        }

        const selectedRoots = searchAll
          ? new Set(filters.projectRoots ?? [])
          : new Set([resolvedRoot]);
        assertEmbeddingSearchCompatible(
          storeProjects().filter((project) => selectedRoots.has(project.root)),
          storeConfig(),
        );
        // Aider-style seeding: the agent passes its open files / discussed
        // symbols; the searcher biases candidate generation toward them.
        const parseSeedList = (v: unknown): string[] | undefined => {
          const items = (
            Array.isArray(v)
              ? v.map((x) => String(x))
              : typeof v === "string"
                ? v.split(",")
                : []
          )
            .map((s) => s.trim())
            .filter((s) => s.length > 0);
          return items.length > 0 ? items : undefined;
        };
        const seedFiles = parseSeedList(args.seed_files);
        const seedSymbols = parseSeedList(args.seed_symbols);
        const seeds =
          seedFiles || seedSymbols
            ? { files: seedFiles, symbols: seedSymbols }
            : undefined;

        const effectiveFilters =
          Object.keys(filters).length > 0 ? filters : undefined;
        const searchOptions = {
          rerank: process.env.GMAX_RERANK === "1",
          seeds,
          history: args.history === true,
        };
        const result = await searchStore({
          projectRoot: resolvedRoot,
          query,
          limit,
          filters: effectiveFilters,
          pathPrefix,
          ...searchOptions,
        });

        const allowedRoots = searchAll
          ? (filters.projectRoots ?? [])
          : [resolvedRoot];
        result.data = result.data.filter((chunk) => {
          const candidate = chunkAbsPath(chunk);
          return (
            candidate.length > 0 &&
            allowedRoots.some((root) => isPathWithin(root, candidate))
          );
        });

        const structuredSearch = (matches: ChunkType[]) => ({
          schemaVersion: 1,
          query,
          roots: allowedRoots,
          warnings: (result.warnings ?? []).filter(Boolean),
          matches: matches.map((r: any) => {
            const startLine = searchResultStartLine(r);
            return {
              path: chunkAbsPath(r),
              startLine: startLine + 1,
              endLine: searchResultEndLine(r, startLine) + 1,
              symbols: chunkSymbols(r),
              role: String(r.role ?? "IMPLEMENTATION"),
              // An older daemon sends no docStatus at all.
              docStatus: r.docStatus ?? null,
              score:
                typeof r.score === "number" && Number.isFinite(r.score)
                  ? r.score
                  : null,
            };
          }),
        });

        // Prepend any searcher warnings to whatever body we return.
        const prefixNotes = (body: string): string => {
          const notes = (result.warnings ?? []).filter(Boolean);
          return notes.length ? `${notes.join("\n")}\n\n${body}` : body;
        };

        if (!result.data || result.data.length === 0) {
          return ok(
            prefixNotes(
              "No matches found. Try broadening your query, using fewer keywords, or check `gmax status` to verify the project is indexed.",
            ),
            structuredSearch([]),
          );
        }

        const minScore =
          typeof args.min_score === "number" ? args.min_score : 0;
        const maxPerFile =
          typeof args.max_per_file === "number" ? args.max_per_file : 0;
        const detail =
          typeof args.detail === "string" ? args.detail : "pointer";
        const includeImports = Boolean(args.include_imports);
        const importCache = new Map<string, string>();
        const namePattern =
          typeof args.name_pattern === "string" ? args.name_pattern : "";
        const mode = typeof args.mode === "string" ? args.mode : "default";
        const getImportsForFile = (absPath: string): string => {
          if (!includeImports || !absPath) return "";
          const sourcePath = resolveMcpSourceFile(allowedRoots, absPath);
          if (!sourcePath) return "";
          if (!importCache.has(absPath)) {
            importCache.set(absPath, extractImports(sourcePath));
          }
          return importCache.get(absPath) ?? "";
        };

        if (detail === "pointer" && mode !== "symbol") {
          const output = formatMcpPointerSearchResults(
            result.data,
            displayRoot,
            {
              minScore,
              maxPerFile,
              namePattern,
              includeImports,
              getImportsForFile,
              query,
            },
          );
          return ok(
            prefixNotes(output),
            structuredSearch(
              filterMcpSearchResults(result.data, {
                minScore,
                maxPerFile,
                namePattern,
              }),
            ),
          );
        }

        let results = result.data.map((r: any) => {
          const absPath = r.path ?? r.metadata?.path ?? "";
          const relPath = absPath.startsWith(displayRoot)
            ? absPath.slice(displayRoot.length + 1)
            : absPath;
          const startLine = searchResultStartLine(r);
          const endLine = searchResultEndLine(r, startLine);
          const defs = toStringArray(r.definedSymbols ?? r.defined_symbols);
          const refs = toStringArray(
            r.referenced_symbols ?? r.referencedSymbols,
          );
          const symbol = defs[0] || "(anonymous)";
          const role = (r.role ?? "IMPL").slice(0, 4).toUpperCase();
          const exported = r.is_exported ? "exported " : "";
          const complexity =
            typeof r.complexity === "number" && r.complexity > 0
              ? ` C:${Math.round(r.complexity)}`
              : "";
          const parentStr = r.parent_symbol ? `parent:${r.parent_symbol} ` : "";
          const callsStr =
            refs.length > 0 ? `calls:${refs.slice(0, 8).join(",")}` : "";

          const line1 = `${symbol} [${exported}${role}${complexity}]${docStatusTag(r.docStatus)} ${relPath}:${startLine + 1}-${endLine + 1}`;
          const summaryStr = r.summary ? `  ${r.summary}` : "";
          const line2 =
            parentStr || callsStr ? `  ${parentStr}${callsStr}` : "";

          let snippet = "";
          const contextN =
            typeof args.context_lines === "number"
              ? Math.min(Math.max(args.context_lines, 0), 20)
              : 0;
          if (detail === "code" || detail === "full") {
            if (contextN > 0 && absPath) {
              // Read surrounding context from file
              try {
                const sourcePath = resolveMcpSourceFile(allowedRoots, absPath);
                if (!sourcePath)
                  throw new Error("indexed path is outside scope");
                const fileContent = fs.readFileSync(sourcePath, "utf-8");
                const fileLines = fileContent.split("\n");
                const ctxStart = Math.max(0, startLine - contextN);
                const ctxEnd = Math.min(
                  fileLines.length,
                  endLine + 1 + contextN,
                );
                snippet =
                  "\n" +
                  fileLines
                    .slice(ctxStart, ctxEnd)
                    .map((l: string, i: number) => `${ctxStart + i + 1}│${l}`)
                    .join("\n");
              } catch {
                // Fall through to chunk content
              }
            }
            if (!snippet) {
              const raw =
                typeof r.content === "string"
                  ? r.content
                  : typeof r.text === "string"
                    ? r.text
                    : "";
              const allLines = raw.split("\n");
              const linesToShow =
                detail === "full" ? allLines : allLines.slice(0, 4);
              snippet =
                "\n" +
                linesToShow
                  .map((l: string, i: number) => `${startLine + i + 1}│${l}`)
                  .join("\n");
            }
          }

          let text =
            line1 +
            (summaryStr ? `\n${summaryStr}` : "") +
            (line2 ? `\n${line2}` : "") +
            snippet;

          if (includeImports && absPath) {
            const imports = getImportsForFile(absPath);
            if (imports) {
              text = `imports:\n${imports}\n\n${text}`;
            }
          }

          return {
            row: r as ChunkType,
            absPath,
            text,
            score: typeof r.score === "number" ? r.score : 0,
            symbols: defs,
          };
        });

        if (minScore > 0) {
          results = results.filter((r) => r.score >= minScore);
        }

        if (maxPerFile > 0) {
          const counts = new Map<string, number>();
          results = results.filter((r) => {
            const count = counts.get(r.absPath) || 0;
            if (count >= maxPerFile) return false;
            counts.set(r.absPath, count + 1);
            return true;
          });
        }

        if (namePattern) {
          try {
            const regex = new RegExp(namePattern, "i");
            results = results.filter((r) =>
              r.symbols.some((s: string) => regex.test(s)),
            );
          } catch {
            // Invalid regex — skip filter
          }
        }

        let output = results.map((r) => r.text).join("\n\n");

        // Symbol mode: append call graph
        if (mode === "symbol" && !searchAll) {
          try {
            // `graph.peek` is the single-hop `buildGraph` this used to call,
            // plus metadata this branch ignores — one verb rather than a second
            // shape for the same query.
            const { graph } = await peekSymbolGraph(resolvedRoot, query, 1);

            if (graph.center) {
              const traceLines: string[] = ["", "--- Call graph ---"];
              const centerRel = graph.center.file.startsWith(resolvedRoot)
                ? graph.center.file.slice(resolvedRoot.length + 1)
                : graph.center.file;
              traceLines.push(
                `${graph.center.symbol} [${graph.center.role}] ${centerRel}:${graph.center.line + 1}`,
              );

              if (graph.callers.length > 0) {
                traceLines.push("Callers:");
                for (const caller of graph.callers) {
                  const rel = caller.file.startsWith(resolvedRoot)
                    ? caller.file.slice(resolvedRoot.length + 1)
                    : caller.file;
                  traceLines.push(
                    `  <- ${caller.symbol} ${rel}:${caller.line + 1}`,
                  );
                }
              }

              if (graph.callees.length > 0) {
                traceLines.push("Calls:");
                for (const callee of graph.callees.slice(0, 15)) {
                  if (callee.file) {
                    const rel = callee.file.startsWith(resolvedRoot)
                      ? callee.file.slice(resolvedRoot.length + 1)
                      : callee.file;
                    traceLines.push(
                      `  -> ${callee.symbol} ${rel}:${callee.line + 1}`,
                    );
                  } else {
                    traceLines.push(
                      `  -> ${callee.symbol} (${callee.resolution === "ambiguous-member" ? "receiver unresolved" : "not indexed"})`,
                    );
                  }
                }
              }

              output += `\n${traceLines.join("\n")}`;
            }
          } catch {
            // Trace failed — return search results without trace
          }
        }

        return ok(
          prefixNotes(output),
          structuredSearch(results.map((r) => r.row)),
        );
      } catch (e) {
        return toolError("Search failed", e);
      }
    }

    async function handleCodeSkeleton(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      const target = String(args.target || "");
      if (!target) return err("Missing required parameter: target");
      const { proj, root } = resolveRegisteredProject();
      if (!proj) {
        return err(
          "Project not added to gmax yet. Ask the person before indexing it with `gmax add`.",
        );
      }
      void ensureWatcher(root);

      const fileLimit = Math.min(Math.max(Number(args.limit) || 10, 1), 20);

      // Determine targets: comma-separated, directory, or single file
      let targets: string[];

      if (target.includes(",")) {
        targets = target
          .split(",")
          .map((t) => t.trim())
          .filter(Boolean);
      } else {
        const absPath = resolveContainedPath(root, target, {
          verifyExistingTarget: true,
        });
        if (fs.existsSync(absPath) && fs.statSync(absPath).isDirectory()) {
          const entries = fs.readdirSync(absPath, { withFileTypes: true });
          targets = entries
            .filter(
              (e) => e.isFile() && isIndexableFile(path.join(absPath, e.name)),
            )
            .map((e) => path.relative(root, path.join(absPath, e.name)))
            .slice(0, fileLimit);
          if (targets.length === 0) {
            return err(`No indexable files found in ${target}`);
          }
        } else {
          targets = [target];
        }
      }

      const fmt = typeof args.format === "string" ? args.format : "text";

      // Generate skeletons for all targets
      const parts: string[] = [];
      const jsonFiles: Array<{
        file: string;
        language: string;
        tokenEstimate: number;
        symbols: Array<{
          name: string;
          line: number;
          signature: string;
          type: string;
          exported: boolean;
        }>;
      }> = [];
      const skel = await getSkeletonizer();

      for (const t of targets) {
        let absPath: string;
        try {
          absPath = resolveContainedFile(root, t);
        } catch {
          if (fmt !== "json") parts.push(`// ${t} — file not found`);
          continue;
        }

        // Read source for line annotations
        let sourceContent = "";
        try {
          sourceContent = fs.readFileSync(absPath, "utf-8");
        } catch {}

        let skeleton = "";
        let language = "";
        let tokenEstimate = 0;

        // Try the stored skeleton first, via the daemon's warm store.
        try {
          const cached = (await lookupSkeleton(root, { path: absPath }))
            .skeleton;
          if (cached) {
            skeleton = cached;
            tokenEstimate = Math.ceil(cached.length / 4);
          }
        } catch {}

        // Generate live if no cache
        if (!skeleton) {
          try {
            const content = sourceContent || fs.readFileSync(absPath, "utf-8");
            const result = await skel.skeletonizeFile(absPath, content);
            if (result.success) {
              skeleton = result.skeleton;
              tokenEstimate = result.tokenEstimate;
              language = result.language;
            } else {
              if (fmt !== "json")
                parts.push(`// ${t} — skeleton failed: ${result.error}`);
              continue;
            }
          } catch (e) {
            const msg = e instanceof Error ? e.message : String(e);
            if (fmt !== "json") parts.push(`// ${t} — error: ${msg}`);
            continue;
          }
        }

        if (fmt === "json") {
          // Extract structured symbols from annotated skeleton
          const annotated = sourceContent
            ? annotateSkeletonLines(skeleton, sourceContent)
            : skeleton;
          const symbols = extractSymbolsFromSkeleton(annotated);

          jsonFiles.push({
            file: t,
            language: language || path.extname(t).slice(1),
            tokenEstimate,
            symbols,
          });
        } else {
          const annotated = sourceContent
            ? annotateSkeletonLines(skeleton, sourceContent)
            : skeleton;
          parts.push(
            `// ${t} (~${tokenEstimate} tokens)\n\n${boundedAgentText(annotated)}`,
          );
        }
      }

      if (fmt === "json") {
        const output =
          jsonFiles.length === 1 ? jsonFiles[0] : { files: jsonFiles };
        return ok(JSON.stringify(output, null, 2));
      }
      return ok(parts.join("\n\n---\n\n"));
    }

    async function handleTraceCalls(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      const symbol = String(args.symbol || "");
      if (!symbol) return err("Missing required parameter: symbol");

      const { proj, root } = resolveRegisteredProject();
      if (!proj) {
        return err(
          "Project not added to gmax yet. Ask the person before indexing it with `gmax add`.",
        );
      }
      void ensureWatcher(root);

      try {
        const rawDepth = Number(args.depth);
        const requestedDepth =
          Number.isFinite(rawDepth) && rawDepth > 0
            ? rawDepth
            : args.depth === undefined
              ? 1
              : null;
        const depth = Math.min(Math.max(Number(args.depth) || 1, 1), 3);
        const scope = projectScope(root);
        const graph = await graphVerb<GraphTraceResult>("graph.trace", {
          projectRoot: root,
          scope,
          payload: { target: symbol, hops: depth, requestedDepth },
          render: (resp) => resp.graph as GraphTraceResult,
          inProcess: () =>
            localStore((deps) =>
              runGraphTrace(deps.vectorDb!, {
                symbol,
                hops: depth,
                scope,
                requestedDepth,
              }),
            ),
        });

        const structured = traceResult(symbol, root, graph, Math.trunc(depth));
        const note = traceEvidenceNote(structured.coverage);
        if (!graph.center) {
          return ok(
            `Symbol '${symbol}' not found in the index. Check \`gmax status\` to see which projects are indexed, or try \`gmax search ${symbol}\` to find similar symbols.\n${note}`,
            structured,
          );
        }

        const lines: string[] = [];

        // Center
        lines.push(
          `${graph.center.symbol} [${graph.center.role}] ${graph.center.file}:${graph.center.line + 1}`,
        );

        // Importers
        if (graph.importers.length > 0) {
          // Filter out the file where the symbol is defined
          const centerFile = graph.center.file;
          const filteredImporters = graph.importers.filter(
            (p) => p !== centerFile,
          );
          if (filteredImporters.length > 0) {
            lines.push("Imported by:");
            for (const imp of filteredImporters.slice(0, 10)) {
              const rel = imp.startsWith(root)
                ? imp.slice(root.length + 1)
                : imp;
              lines.push(`  ${rel}`);
            }
          }
        }

        // Callers (recursive tree)
        function formatCallerTree(trees: CallerTree[], indent: number): void {
          for (const t of trees) {
            const rel = t.node.file.startsWith(root)
              ? t.node.file.slice(root.length + 1)
              : t.node.file;
            const pad = "  ".repeat(indent);
            lines.push(`${pad}<- ${t.node.symbol} ${rel}:${t.node.line + 1}`);
            formatCallerTree(t.callers, indent + 1);
          }
        }

        if (graph.callerTree.length > 0) {
          lines.push("Callers:");
          formatCallerTree(graph.callerTree, 1);
        } else {
          lines.push("Callers: none");
        }

        // Callees with file paths
        if (graph.callees.length > 0) {
          lines.push("Calls:");
          for (const callee of graph.callees.slice(0, 15)) {
            if (callee.file) {
              const rel = callee.file.startsWith(root)
                ? callee.file.slice(root.length + 1)
                : callee.file;
              lines.push(`  -> ${callee.symbol} ${rel}:${callee.line + 1}`);
            } else {
              lines.push(
                `  -> ${callee.symbol} (${callee.resolution === "ambiguous-member" ? "receiver unresolved" : "not indexed"})`,
              );
            }
          }
          if (graph.callees.length > 15) {
            lines.push(`  (+${graph.callees.length - 15} more)`);
          }
        } else {
          lines.push("Calls: none");
        }

        lines.push(note);
        return ok(lines.join("\n"), structured);
      } catch (e) {
        return toolError("Trace failed", e);
      }
    }

    async function handleExtractSymbol(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const symbol = String(args.symbol || "");
      if (!symbol) return err("Missing required parameter: symbol");

      try {
        const { proj, root } = resolveRegisteredProject(args.root);
        if (!proj) return err("Project not added to gmax yet.");

        // Locations come from the daemon; the body is read below, from this
        // process's own filesystem view — same split the `extract` CLI makes.
        const [rows] = await locateRows(root, {
          select: [
            "path",
            "start_line",
            "end_line",
            "role",
            "is_exported",
            "defined_symbols",
          ],
          matches: [{ kind: "definedSymbol", symbol }],
          limit: 10,
        });

        if (!rows || rows.length === 0) {
          return ok(
            `Symbol '${symbol}' not found in the index. Check \`gmax status\` to see which projects are indexed, or try \`gmax search ${symbol}\` to find similar symbols.`,
          );
        }

        // Pick best match: prefer exact first-defined, then highest role
        const ROLE_PRI: Record<string, number> = {
          ORCHESTRATION: 3,
          DEFINITION: 2,
          IMPLEMENTATION: 1,
        };
        const sorted = [...rows].sort((a: any, b: any) => {
          const aDefs = Array.isArray(a.defined_symbols)
            ? a.defined_symbols
            : [];
          const bDefs = Array.isArray(b.defined_symbols)
            ? b.defined_symbols
            : [];
          const aFirst = aDefs[0] === symbol ? 1 : 0;
          const bFirst = bDefs[0] === symbol ? 1 : 0;
          if (bFirst !== aFirst) return bFirst - aFirst;
          return (
            (ROLE_PRI[String(b.role)] || 0) - (ROLE_PRI[String(a.role)] || 0)
          );
        });

        const best = sorted[0] as any;
        const filePath = resolveContainedFile(root, String(best.path));
        const startLine = Number(best.start_line || 0);
        const endLine = Number(best.end_line || 0);
        const role = String(best.role || "IMPLEMENTATION");
        const exported = Boolean(best.is_exported);

        const fs = await import("node:fs");
        const content = fs.readFileSync(filePath, "utf-8");
        const allLines = content.split("\n");
        const body = allLines
          .slice(startLine, Math.min(endLine + 1, allLines.length))
          .join("\n");

        const relPath = filePath.startsWith(root)
          ? filePath.slice(root.length + 1)
          : filePath;
        const exportedStr = exported ? ", exported" : "";

        const parts: string[] = [];
        if (args.include_imports) {
          const { extractImportsFromContent } = await import(
            "../lib/utils/import-extractor"
          );
          const imports = extractImportsFromContent(content);
          if (imports) parts.push(imports, "");
        }
        parts.push(
          `// ${relPath}:${startLine + 1}-${endLine + 1} [${role}${exportedStr}]`,
        );
        parts.push(body);

        // Note other definitions
        const others = sorted.slice(1, 4);
        if (others.length > 0) {
          const otherLocs = others
            .map((r: any) => {
              const p = String(r.path);
              const rel = p.startsWith(root) ? p.slice(root.length + 1) : p;
              return `${rel}:${Number(r.start_line || 0) + 1}`;
            })
            .join(", ");
          parts.push("", `Also defined in: ${otherLocs}`);
        }

        return ok(parts.join("\n"));
      } catch (e) {
        return toolError("Extract failed", e);
      }
    }

    async function handlePeekSymbol(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const symbol = String(args.symbol || "");
      if (!symbol) return err("Missing required parameter: symbol");

      try {
        const { proj, root } = resolveRegisteredProject(args.root);
        if (!proj) return err("Project not added to gmax yet.");
        const depth = Math.min(Math.max(Number(args.depth || 1), 1), 3);

        // One verb for the whole tool: the graph, the defining chunk's
        // is_exported/start_line/end_line, and (when depth > 1) the multi-hop
        // caller tree. Four queries became one round trip.
        const peek = await peekSymbolGraph(root, symbol, depth);
        const graph = peek.graph;

        if (!graph.center) {
          return ok(
            `Symbol '${symbol}' not found in the index. Check \`gmax status\` to see which projects are indexed, or try \`gmax search ${symbol}\` to find similar symbols.`,
          );
        }

        const center = graph.center;
        const rel = (p: string) =>
          p.startsWith(root) ? p.slice(root.length + 1) : p;

        // Chunk metadata for is_exported and end_line; null when the symbol has
        // no defining chunk, in which case the center's own line stands in.
        const exported = peek.meta?.isExported ?? false;
        const startLine = peek.meta?.startLine ?? center.line;
        const endLine = peek.meta?.endLine ?? center.line;

        // Get signature from source
        const fs = await import("node:fs");
        let sigText = "(source not available)";
        let bodyLines = 0;
        try {
          const centerPath = resolveContainedFile(root, center.file);
          const content = fs.readFileSync(centerPath, "utf-8");
          const lines = content.split("\n");
          const chunk = lines.slice(startLine, endLine + 1);
          bodyLines = chunk.length;
          const sigLines: string[] = [];
          for (const line of chunk) {
            sigLines.push(line);
            if (line.includes("{") || line.includes("=>")) break;
          }
          sigText = sigLines.join("\n").trim();
        } catch {}

        // Get callers
        let callerList: Array<{
          symbol: string;
          file: string;
          line: number;
          edgeKind?: "free" | "member" | "type";
        }>;
        if (depth > 1) {
          const flat: Array<{
            symbol: string;
            file: string;
            line: number;
            edgeKind?: "free" | "member" | "type";
          }> = [];
          function walkCallers(tree: any[]) {
            for (const t of tree) {
              flat.push({
                symbol: t.node.symbol,
                file: t.node.file,
                line: t.node.line,
                edgeKind: t.node.edgeKind,
              });
              walkCallers(t.callers);
            }
          }
          walkCallers(peek.callerTree ?? []);
          callerList = flat;
        } else {
          callerList = graph.callers;
        }

        const exportedStr = exported ? ", exported" : "";
        const parts: string[] = [];
        parts.push(
          `${center.symbol}  ${rel(center.file)}:${center.line + 1}  [${center.role}${exportedStr}]`,
        );
        parts.push("");
        parts.push(`  ${sigText}`);
        if (bodyLines > 3) {
          parts.push(`    // ... (${bodyLines} lines total)`);
        }
        parts.push("");

        // Callers
        const maxCallers = 5;
        if (callerList.length > 0) {
          parts.push(`callers (${callerList.length}):`);
          for (const c of callerList.slice(0, maxCallers)) {
            const loc = c.file
              ? `${rel(c.file)}:${c.line + 1}`
              : "(not indexed)";
            // `(member)`/`(type)` flag inferred edges (receiver-unverified call
            // or a type-position ref) so they don't read as confirmed callers.
            const tag =
              c.edgeKind === "member" || c.edgeKind === "type"
                ? ` (${c.edgeKind})`
                : "";
            parts.push(`  <- ${c.symbol}  ${loc}${tag}`);
          }
          if (callerList.length > maxCallers) {
            parts.push(`  ... and ${callerList.length - maxCallers} more`);
          }
        } else {
          parts.push("No known callers.");
        }
        parts.push("");

        // Callees
        const maxCallees = 8;
        if (graph.callees.length > 0) {
          parts.push(`callees (${graph.callees.length}):`);
          for (const c of graph.callees.slice(0, maxCallees)) {
            const loc = c.file
              ? `${rel(c.file)}:${c.line + 1}`
              : c.resolution === "ambiguous-member"
                ? "(receiver unresolved)"
                : "(not indexed)";
            parts.push(`  -> ${c.symbol}  ${loc}`);
          }
          if (graph.callees.length > maxCallees) {
            parts.push(`  ... and ${graph.callees.length - maxCallees} more`);
          }
        } else {
          parts.push("No known callees.");
        }

        if (depth > 1) parts.push(`Caller ${graphWorkNote(peek.callerWork)}`);
        return ok(parts.join("\n"));
      } catch (e) {
        return toolError("Peek failed", e);
      }
    }

    async function handleDead(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const symbol = String(args.symbol || "");
      if (!symbol) return err("Missing required parameter: symbol");

      try {
        const { proj, root } = resolveRegisteredProject(args.root);
        if (!proj) return err("Project not added to gmax yet.");
        const scope = projectScope(root);
        const facts = await graphVerb<GraphDeadFacts>("graph.dead", {
          projectRoot: root,
          scope,
          payload: { target: symbol },
          render: (resp) => resp.dead as GraphDeadFacts,
          inProcess: () =>
            localStore((deps) =>
              runGraphDead(deps.vectorDb!, { symbol, scope }),
            ),
        });

        const structured = deadResult(symbol, root, facts);
        if (!facts.found) {
          return ok(
            `Symbol '${symbol}' not found in the index. Check \`gmax status\` to see which projects are indexed, or try \`gmax search ${symbol}\` to find similar symbols.`,
            structured,
          );
        }

        const rel = (p: string) =>
          p.startsWith(root) ? p.slice(root.length + 1) : p;
        const defLoc = `${rel(facts.defPath)}:${facts.defLine + 1}`;

        if (facts.callerCount === 0) {
          if (facts.isExported) {
            return ok(
              `PUBLIC EXPORT  ${defLoc} defines ${symbol} — no internal callers found; check external usage`,
              structured,
            );
          }
          return ok(`DEAD  ${defLoc} defines ${symbol}`, structured);
        }

        const top = facts.topCallers;
        const lines = [
          `LIVE  ${defLoc} defines ${symbol} — ${facts.callerCount} inbound caller${facts.callerCount === 1 ? "" : "s"} (top ${top.length}):`,
        ];
        for (const c of top) {
          lines.push(`  ${rel(c.file)}:${c.line + 1}`);
        }
        return ok(lines.join("\n"), structured);
      } catch (e) {
        return toolError("Dead check failed", e);
      }
    }

    async function handleAudit(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const { proj, root } = resolveRegisteredProject(args.root);
      if (!proj) return err("Project not added to gmax yet.");
      const top = Math.min(Math.max(Number(args.top) || 10, 1), 50);

      try {
        // The 500k-row read and its aggregation stay wherever the store is
        // open; what crosses the socket is the finished report.
        const scope = projectScope(root);
        const audit = await graphVerb<AuditResult | null>("graph.audit", {
          projectRoot: root,
          scope,
          payload: { top },
          render: (resp) => (resp.audit as AuditResult | null) ?? null,
          inProcess: () =>
            localStore((deps) =>
              runGraphAudit(deps.vectorDb!, {
                projectRoot: root,
                scope,
                top,
              }),
            ),
        });

        if (!audit) {
          return ok(
            `No indexed data found for ${root}. Run: gmax index --path ${root}`,
          );
        }

        const lines: string[] = [];
        lines.push(
          `Audit — ${audit.scannedChunks} chunks across ${audit.scannedFiles} files`,
        );
        if (audit.ambiguousSymbols)
          lines.push(
            `Unresolved symbol names omitted: ${audit.ambiguousSymbols}`,
          );
        lines.push("");
        lines.push("God nodes (most depended-upon symbols):");
        for (const g of audit.godNodes) {
          lines.push(
            `  ${g.symbol} — ${g.inboundFiles} files, ${g.totalRefs} refs (${g.file}:${g.line + 1})`,
          );
        }
        if (audit.godNodes.length === 0) lines.push("  none");
        lines.push("");
        lines.push("Hub files (most depended-upon files):");
        for (const h of audit.hubFiles) {
          lines.push(
            `  ${h.file} — ${h.dependents} dependents, ${h.defines} defs, fan-out ${h.fanOut}`,
          );
        }
        if (audit.hubFiles.length === 0) lines.push("  none");
        lines.push("");
        lines.push("File dependency cycles (symbol-derived):");
        for (const c of audit.fileCycles) {
          const shown = boundedAgentList(c.files);
          lines.push(
            `  ${shown.text} - ${c.files.length} files, ${c.edgeCount} internal edges; omitted_files=${shown.omitted}`,
          );
        }
        if (audit.fileCycles.length === 0) lines.push("  none");
        lines.push("");
        lines.push(
          `Dead-code candidates (${audit.deadTotal} non-exported symbols with zero inbound refs):`,
        );
        for (const d of audit.deadCandidates) {
          lines.push(`  ${d.symbol} (${d.file}:${d.line + 1})`);
        }
        if (audit.deadCandidates.length === 0) lines.push("  none");
        if (audit.deadTotal > audit.deadCandidates.length) {
          lines.push(
            `  … and ${audit.deadTotal - audit.deadCandidates.length} more`,
          );
        }
        lines.push("");
        lines.push(
          "Static call graph: dynamic dispatch, reflection, eval, and type-position-only references are invisible. Dead candidates are hypotheses — verify with the `dead` tool before removing.",
        );
        return ok(lines.join("\n"));
      } catch (e) {
        return toolError("Audit failed", e);
      }
    }

    async function handleSurprisingConnections(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      if (args.experimental !== true) {
        return err(
          "surprising_connections is experimental; pass experimental:true.",
        );
      }

      const { proj, root } = resolveRegisteredProject(args.root);
      if (!proj) return err("Project not added to gmax yet.");
      const top = Math.min(Math.max(Number(args.top) || 10, 1), 100);
      const sample = Math.min(
        Math.max(Number(args.sample) || DEFAULT_SURPRISE_OPTIONS.sample, 1),
        10_000,
      );
      const neighbors = Math.min(
        Math.max(
          Number(args.neighbors) || DEFAULT_SURPRISE_OPTIONS.neighbors,
          1,
        ),
        200,
      );
      const dirDepth = Math.min(
        Math.max(
          Number(args.dir_depth) || DEFAULT_SURPRISE_OPTIONS.dirDepth,
          1,
        ),
        20,
      );
      const minSimilarity = Math.max(
        Number(args.min_similarity) || DEFAULT_SURPRISE_OPTIONS.minSimilarity,
        0,
      );
      const maxRows = Math.min(
        Math.max(Number(args.max_rows) || DEFAULT_SURPRISE_OPTIONS.maxRows, 1),
        MAX_SURPRISE_ROWS,
      );

      const options = {
        sample,
        neighbors,
        dirDepth,
        minSimilarity,
        maxRows,
        includeTests: Boolean(args.include_tests),
        includeEval: Boolean(args.include_eval),
        includeGenerated: Boolean(args.include_generated),
        in: typeof args.in === "string" ? [args.in] : undefined,
        exclude: typeof args.exclude === "string" ? [args.exclude] : undefined,
      };

      try {
        // The scan can touch 50k rows and every one of their vectors; the verb
        // returns the summary plus the findings this will print, and drops the
        // raw `pairs` array entirely.
        const result = await readStore<SurprisesResult>("surprises", {
          daemon: () =>
            sendMcpCommand(
              {
                cmd: "vector.surprises",
                projectRoot: root,
                options,
                top,
              },
              { timeoutMs: 120_000 },
            ),
          render: (resp) => resp as unknown as SurprisesResult,
          inProcess: () =>
            localStore((deps) =>
              runSurprises(deps, { projectRoot: root, options, top }),
            ),
        });
        return ok(formatMcpSurprisingConnections(result, top));
      } catch (e) {
        return toolError("Surprising connections failed", e);
      }
    }

    async function handleGetNeighbors(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const symbol = String(args.symbol || "");
      if (!symbol) return err("Missing required parameter: symbol");
      const direction = args.direction === "callers" ? "callers" : "callees";
      const maxHops = Math.min(Math.max(Number(args.max_hops) || 2, 1), 5);
      try {
        const { proj, root } = resolveRegisteredProject(args.root);
        if (!proj) return err("Project not added to gmax yet.");
        const scope = projectScope(root);
        const { hits, work } = await graphVerb<{
          hits: GraphNeighborHit[];
          work?: GraphWorkSummary;
        }>("graph.neighbors", {
          projectRoot: root,
          scope,
          payload: { symbol, direction, maxHops },
          render: (resp) => ({
            hits: (resp.hits as GraphNeighborHit[]) ?? [],
            work: resp.work as GraphWorkSummary | undefined,
          }),
          inProcess: () =>
            localStore(async (deps) => {
              const work = new GraphWorkBudget();
              const hits = await runGraphNeighbors(deps.vectorDb!, {
                symbol,
                direction,
                maxHops,
                scope,
                work,
              });
              return { hits, work: work.snapshot() };
            }),
        });
        if (hits.length === 0) {
          return ok(
            `No ${direction} returned for '${symbol}' within ${maxHops} hop(s). ${graphWorkNote(work)}`,
          );
        }
        const rel = (p: string) =>
          p.startsWith(root) ? p.slice(root.length + 1) : p;
        const lines = [
          `${direction} of ${symbol} (≤${maxHops} hops, ${hits.length} found):`,
        ];
        for (const h of hits.slice(0, 100)) {
          const loc = h.file
            ? ` ${rel(h.file)}:${h.line + 1}`
            : " (location unavailable)";
          lines.push(`  [${h.hops}h] ${h.symbol}${loc}`);
        }
        if (hits.length > 100) lines.push(`  … and ${hits.length - 100} more`);
        lines.push(graphWorkNote(work));
        return ok(lines.join("\n"));
      } catch (e) {
        return toolError("get_neighbors failed", e);
      }
    }

    async function handleFindPaths(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const from = String(args.from || "");
      const to = String(args.to || "");
      if (!from || !to) {
        return err("Missing required parameters: from and to");
      }
      const direction = args.direction === "callers" ? "callers" : "callees";
      const maxHops = Math.min(Math.max(Number(args.max_hops) || 6, 1), 10);
      try {
        const { proj, root } = resolveRegisteredProject(args.root);
        if (!proj) return err("Project not added to gmax yet.");
        const scope = projectScope(root);
        const { path: pathSyms, work } = await graphVerb<{
          path: string[] | null;
          work?: GraphWorkSummary;
        }>("graph.paths", {
          projectRoot: root,
          scope,
          payload: { from, to, direction, maxHops },
          render: (resp) => ({
            path: (resp.path as string[] | null) ?? null,
            work: resp.work as GraphWorkSummary | undefined,
          }),
          inProcess: () =>
            localStore(async (deps) => {
              const work = GraphWorkBudget.path();
              const path = await runGraphPaths(deps.vectorDb!, {
                from,
                to,
                direction,
                maxHops,
                scope,
                work,
              });
              return { path, work: work.snapshot() };
            }),
        });
        if (!pathSyms) {
          return ok(
            `No ${direction} path from '${from}' to '${to}' was returned within ${maxHops} hops. ${graphWorkNote(work)}`,
          );
        }
        const arrow = direction === "callees" ? " → " : " ← ";
        const hops = pathSyms.length - 1;
        return ok(
          `Path (${hops} hop${hops === 1 ? "" : "s"}): ${pathSyms.join(arrow)}\n${graphWorkNote(work)}`,
        );
      } catch (e) {
        return toolError("find_paths failed", e);
      }
    }

    async function handleSubgraphForFiles(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const filesIn = Array.isArray(args.files)
        ? (args.files as unknown[]).map((f) => String(f)).filter(Boolean)
        : [];
      if (filesIn.length === 0) {
        return err("Missing required parameter: files (non-empty array)");
      }
      try {
        const { proj, root } = resolveRegisteredProject(args.root);
        if (!proj) return err("Project not added to gmax yet.");
        // Resolved here, not daemon-side: verifyExistingTarget looks at this
        // process's filesystem view, and a path outside the project must fail
        // with the containment error before anything reaches the store.
        const abs = filesIn.map((f) =>
          resolveContainedPath(root, f, { verifyExistingTarget: true }),
        );
        const scope = projectScope(root);
        const sg = await graphVerb<FileSubgraph>("graph.subgraph", {
          projectRoot: root,
          scope,
          payload: { files: abs },
          render: (resp) => resp.subgraph as FileSubgraph,
          inProcess: () =>
            localStore((deps) =>
              runGraphSubgraph(deps.vectorDb!, { files: abs, scope }),
            ),
        });
        if (sg.symbols.length === 0) {
          return ok(
            `No indexed symbols found in: ${filesIn.join(", ")}. Check the paths and \`gmax status\`.`,
          );
        }
        const rel = (p: string) =>
          p.startsWith(root) ? p.slice(root.length + 1) : p;
        const cap = (arr: string[], n: number) =>
          arr.length > n
            ? `${arr.slice(0, n).join(", ")} … (+${arr.length - n})`
            : arr.join(", ");
        const lines: string[] = [];
        lines.push(
          `Subgraph for ${sg.files.length} file(s): ${sg.symbols.length} symbols, ${sg.internalEdges.length} internal edges, ${sg.externalDeps.length} external deps`,
        );
        lines.push(`Files: ${sg.files.map(rel).join(", ")}`);
        lines.push("");
        lines.push(`Symbols: ${cap(sg.symbols, 50)}`);
        lines.push("");
        lines.push("Internal edges:");
        for (const e of sg.internalEdges.slice(0, 80)) {
          lines.push(`  ${e.from} → ${e.to}`);
        }
        if (sg.internalEdges.length === 0) lines.push("  none");
        if (sg.internalEdges.length > 80) {
          lines.push(`  … and ${sg.internalEdges.length - 80} more`);
        }
        lines.push("");
        lines.push(`External deps: ${cap(sg.externalDeps, 50) || "none"}`);
        return ok(lines.join("\n"));
      } catch (e) {
        return toolError("subgraph_for_files failed", e);
      }
    }

    async function handleListSymbols(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const pattern =
        typeof args.pattern === "string" ? args.pattern : undefined;
      const limit = Math.min(Math.max(Number(args.limit) || 20, 1), 100);
      const pathPrefix = typeof args.path === "string" ? args.path : undefined;

      const { proj, root } = resolveRegisteredProject();
      if (!proj) {
        return err(
          "Project not added to gmax yet. Ask the person before indexing it with `gmax add`.",
        );
      }

      try {
        // A single absolute prefix carries both scopes: the sub-path when one
        // was asked for (it is already inside the root), the root otherwise.
        const absPrefix = pathPrefix
          ? resolveContainedPath(root, pathPrefix)
          : root.endsWith("/")
            ? root
            : `${root}/`;

        const entries = await readStore<SymbolEntry[]>("symbols", {
          daemon: () =>
            sendMcpCommand(
              {
                cmd: "rows.symbols",
                projectRoot: root,
                pathPrefix: absPrefix,
                pattern,
                limit,
              },
              { timeoutMs: 60_000 },
            ),
          render: (resp) => (resp.entries ?? []) as SymbolEntry[],
          inProcess: () =>
            localStore((deps) =>
              runSymbols(deps, {
                projectRoot: root,
                pathPrefix: absPrefix,
                pattern,
                limit,
              }),
            ),
        });

        if (entries.length === 0) {
          return ok(
            "No symbols found. Run `gmax status` to verify the project is indexed, or `gmax index` to rebuild.",
          );
        }

        const lines = entries.map((e) => {
          const rel = e.path.startsWith(root)
            ? e.path.slice(root.length + 1)
            : e.path;
          const roleTag = e.role ? ` [${e.role.slice(0, 4)}]` : "";
          const expTag = e.exported ? " exported" : "";
          // SymbolEntry.line is the 0-based start_line the store holds; this
          // tool has always printed a 1-based line, floored at 1.
          return `${e.symbol}${roleTag}${expTag}\t${rel}:${Math.max(1, e.line + 1)}`;
        });
        return ok(lines.join("\n"));
      } catch (e) {
        return toolError("Symbol listing failed", e);
      }
    }

    async function handleListProjects(
      args: Record<string, unknown> = {},
    ): Promise<ToolResult> {
      try {
        const inventory = args.root === undefined ? storeInventory() : [];
        const projects = [
          ...storeProjects(),
          ...inventory
            .filter(
              (store) =>
                store.home !==
                (currentStoreContext()?.home ?? PATHS.globalRoot),
            )
            .flatMap((store) => store.projects),
        ];
        if (projects.length === 0 && inventory.length === 0) {
          return ok(
            "No projects indexed yet. Ask the person before indexing a repo with `gmax add`.",
          );
        }
        const currentName = resolveMcpProject(
          undefined,
          currentRoot(),
          storeProjects(),
        )?.name;
        const globalConfig = storeConfig();
        const lines = projects.map((p) => {
          const here = p.name === currentName ? " (current)" : "";
          const chunks =
            typeof p.chunkCount === "number"
              ? `\t(${p.chunkCount} chunks)`
              : "";
          const matching = inventory.find((store) =>
            store.projects.some((project) => project.root === p.root),
          );
          const identity = projectEmbeddingStatus(
            p,
            matching ? readGlobalConfig(matching.home) : globalConfig,
          );
          return `${p.name}${here}\t${p.root}\t${p.status}\tembedding=${identity.state}${chunks}`;
        });
        return ok(
          `${projects.length} indexed project(s). ` +
            `Pass a name to semantic_search via projects:"name", or use scope:"all".\n\n` +
            lines.join("\n") +
            inventory
              .filter((store) => store.state !== "mounted")
              .map(
                (store) =>
                  `\nStore ${store.home}: ${store.state}${store.error ? ` — ${store.error}` : ""}`,
              )
              .join(""),
        );
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        return err(`Listing projects failed: ${msg}`);
      }
    }

    async function handleIndexStatus(): Promise<ToolResult> {
      try {
        const globalConfig = storeConfig();
        const projects = storeProjects();
        const currentProject = resolveMcpProject(
          undefined,
          currentRoot(),
          storeProjects(),
        );
        const identity = projectEmbeddingStatus(currentProject, globalConfig);

        const { chunks, files } = await indexTotals(projects);

        const daemonStatus: DaemonResponse = secondary()
          ? { ok: true, projects: [] }
          : await sendMcpCommand({ cmd: "status" });
        const watched = (
          Array.isArray(daemonStatus.projects) ? daemonStatus.projects : []
        ) as Array<{ root: string; status?: string; indexState?: IndexState }>;
        const daemonProject = watched.find(
          (p) => p.root === currentProject?.root,
        );
        // Only use the registry when no daemon answered; sandboxed reads stay IPC-only.
        const watcher = daemonStatus.ok
          ? undefined
          : (await import("../lib/utils/watcher-store")).getWatcherCoveringPath(
              currentRoot(),
            );
        let watcherLine = "Watcher: not running";
        if (watcher) {
          const status = watcher.status ?? "unknown";
          const root = path.basename(watcher.projectRoot);
          const reindex = watcher.lastReindex
            ? `last reindex: ${Math.round((Date.now() - watcher.lastReindex) / 60000)}m ago`
            : "";
          watcherLine = `Watcher: ${status} (${root}/)${reindex ? ` ${reindex}` : ""}`;
          if (status === "syncing") {
            watcherLine += " — search results may be incomplete";
          }
        }

        if (daemonProject) {
          watcherLine = `Watcher: ${daemonProject.status ?? "unknown"} (${path.basename(daemonProject.root)}/)`;
          const health = formatIndexStateFooter(daemonProject.indexState, {
            agent: true,
          });
          if (health) watcherLine += `\n${health}`;
          if (daemonProject.indexState?.queue)
            watcherLine += `\nQueue: ${formatWatchQueue(daemonProject.indexState.queue)}`;
        }

        // Health overview only. The per-project listing (names, roots,
        // per-project chunk counts) lives in `list_projects` — keep this tool
        // focused on index health and avoid the N-project LanceDB scans.
        const lines = [
          formatRepoContext(readRepoStatus(currentRoot())),
          `Index: ${storeDir()} (${chunks} chunks, ${files} files)`,
          `Configured embedding: ${identity.configured.tier} ${identity.configured.vectorDim}d [${embeddingFingerprintLabel(identity.configured.fingerprint)}] (${globalConfig.embedMode})`,
          identity.built
            ? `Built embedding: ${identity.built.tier} ${identity.built.vectorDim}d [${embeddingFingerprintLabel(identity.built.fingerprint)}] (${identity.state})`
            : "Built embedding: unbuilt",
          currentProject?.lastIndexed
            ? `Last indexed: ${currentProject.lastIndexed}`
            : "",
          watcherLine,
          formatCompactionStatus(daemonStatus.compaction),
          `Projects: ${projects.length} indexed (call list_projects for names + per-project chunk counts)`,
        ].filter(Boolean);
        const compaction = compactionSchema.safeParse(daemonStatus.compaction);
        return ok(lines.join("\n"), {
          schemaVersion: 1,
          root: currentRoot(),
          store: storeDir(),
          secondary: secondary(),
          chunks,
          files,
          projects: projects.length,
          embedding: {
            state: identity.state,
            migration: daemonProject?.indexState?.migration ?? null,
            configured: {
              tier: identity.configured.tier,
              vectorDim: identity.configured.vectorDim,
              fingerprint: identity.configured.fingerprint,
            },
            built: identity.built
              ? {
                  tier: identity.built.tier,
                  vectorDim: identity.built.vectorDim,
                  fingerprint: identity.built.fingerprint,
                }
              : null,
          },
          watcher: {
            status:
              daemonProject?.status ??
              watcher?.status ??
              (secondary() || !daemonStatus.ok ? "unobserved" : "not_running"),
            indexState: daemonProject?.indexState ?? null,
          },
          compaction: compaction.success ? compaction.data : null,
        });
      } catch (e) {
        return toolError("Status check failed", e);
      }
    }

    async function handleSummarizeDirectory(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      const { proj, root } = resolveRegisteredProject();
      if (!proj) return err("Project not added to gmax yet.");
      const dir =
        typeof args.path === "string"
          ? resolveContainedPath(root, args.path)
          : root;
      const prefix = dir.endsWith("/") ? dir : `${dir}/`;
      const limit = Math.min(Math.max(Number(args.limit) || 200, 1), 5000);

      try {
        // `generateSummaries` is a deliberate no-op stub — the summarizer is
        // decommissioned (see the HARD STOP at the top of CLAUDE.md) — and it
        // touches neither the VectorDB it is handed nor any other store.
        // Opening one here would take a reader lease under ~/.gmax purely to
        // reach a function that returns {0, 0}, which is precisely the
        // per-session reader this tool set no longer holds. It is still called
        // rather than inlined so the stub stays the single source of truth.
        const { generateSummaries } = await import("../lib/index/summaries");
        const noStoreNeeded = null as unknown as Parameters<
          typeof generateSummaries
        >[0];
        const { summarized, remaining } = await generateSummaries(
          noStoreNeeded,
          prefix,
          (done, total) => {
            console.log(`[summarize] ${done}/${total} chunks`);
          },
          limit,
        );

        if (summarized === 0) {
          return ok(
            "Summarization unavailable: the LLM summarizer is deliberately disabled; no summaries were generated.",
          );
        }
        const remainMsg =
          remaining > 0
            ? ` (${remaining}+ remaining — run again to continue)`
            : "";
        return ok(
          `Summarized ${summarized} chunks in ${path.basename(dir)}/${remainMsg}`,
        );
      } catch (e) {
        return toolError("Summarization failed", e);
      }
    }

    async function handleSummarizeProject(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      const { proj, root } = resolveRegisteredProject(args.root);
      if (!proj) return err("Project not added to gmax yet.");
      const projectName = path.basename(root);

      try {
        // `rows.project` returns the finished overview, not the up-to-200 000
        // rows it was computed from — the same aggregation `gmax project` runs,
        // in whichever process holds the store.
        const overview = await readStore<ProjectOverview>("project", {
          daemon: () =>
            sendMcpCommand(
              { cmd: "rows.project", projectRoot: root },
              { timeoutMs: 120_000 },
            ),
          render: (resp) => resp.overview as ProjectOverview,
          inProcess: () => localStore((deps) => runProject(deps, root)),
        });

        if (overview.chunks === 0) {
          return ok(
            `No indexed data found for ${root}. Run: gmax index --path ${root}`,
          );
        }

        const pct = (count: number) =>
          Math.round((count / overview.chunks) * 100);

        const lines: string[] = [];
        lines.push(`Project: ${projectName} (${root})`);
        lines.push(
          `Last indexed: ${proj.lastIndexed ?? "unknown"} • ${projectCounts(overview)}`,
        );
        const coverage = projectCoverageNotice(overview);
        if (coverage) lines.push(`Coverage: ${coverage}`);
        lines.push("");

        lines.push(
          `Languages: ${overview.extEntries
            .map(([ext, count]) => `${ext} (${pct(count)}%)`)
            .join(", ")}`,
        );
        lines.push("");

        lines.push("Directory structure:");
        for (const [dir, data] of overview.dirEntries) {
          lines.push(
            `  ${dir.padEnd(25)} (${data.files} files, ${data.chunks} chunks)`,
          );
        }
        lines.push("");

        lines.push(
          `Roles: ${overview.roleEntries
            .map(([role, count]) => `${pct(count)}% ${role}`)
            .join(", ")}`,
        );
        lines.push("");

        if (overview.topSymbols.length > 0) {
          lines.push("Key symbols (by reference count):");
          for (const [sym, count] of overview.topSymbols) {
            lines.push(`  ${sym.padEnd(25)} (referenced ${count}x)`);
          }
          lines.push("");
        }

        if (overview.entryPoints.length > 0) {
          lines.push("Entry points (exported orchestration):");
          for (const ep of overview.entryPoints) {
            lines.push(`  ${ep.symbol.padEnd(25)} ${ep.path}`);
          }
        }

        return ok(lines.join("\n"));
      } catch (e) {
        return toolError("Project summary failed", e);
      }
    }

    async function handleRelatedFiles(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const file = String(args.file || "");
      if (!file) return err("Missing required parameter: file");

      const limit = Math.min(Math.max(Number(args.limit) || 10, 1), 25);
      const { proj, root } = resolveRegisteredProject();
      if (!proj) return err("Project not added to gmax yet.");
      const absPath = resolveContainedPath(root, file, {
        verifyExistingTarget: true,
      });
      const rootPrefix = root.endsWith("/") ? root : `${root}/`;

      try {
        // The file's own chunks, unscoped: the file was named explicitly.
        const [fileChunks] = await locateRows(root, {
          select: ["defined_symbols", "referenced_symbols"],
          matches: [{ kind: "path", path: absPath }],
          scoped: false,
        });

        if (!fileChunks || fileChunks.length === 0) {
          return ok(
            `File not found in index: ${file}. Check that the path is relative to the project root. Run \`gmax status\` to see indexed projects.`,
          );
        }

        const definedHere = new Set<string>();
        const referencedHere = new Set<string>();
        for (const chunk of fileChunks) {
          for (const s of toStringArray(chunk.defined_symbols))
            definedHere.add(s);
          for (const s of toStringArray(chunk.referenced_symbols))
            referencedHere.add(s);
        }

        // Dependencies: files that DEFINE symbols this file REFERENCES. One
        // batched round trip instead of one per symbol — the daemon runs the
        // same N selects, the socket carries one request.
        const depSymbols = [...referencedHere].filter(
          (s) => !definedHere.has(s),
        );
        const depCounts = new Map<string, number>();
        for (const rows of await locateRows(root, {
          select: ["path"],
          matches: depSymbols.map((symbol) => ({
            kind: "definedSymbol" as const,
            symbol,
          })),
          limit: 3,
        })) {
          for (const row of rows) {
            const p = String(row.path || "");
            if (p === absPath) continue;
            depCounts.set(p, (depCounts.get(p) || 0) + 1);
          }
        }

        // Dependents: files that REFERENCE symbols this file DEFINES.
        const revCounts = new Map<string, number>();
        for (const rows of await locateRows(root, {
          select: ["path"],
          matches: [...definedHere].map((symbol) => ({
            kind: "referencedSymbol" as const,
            symbol,
          })),
          limit: 20,
        })) {
          for (const row of rows) {
            const p = String(row.path || "");
            if (p === absPath) continue;
            revCounts.set(p, (revCounts.get(p) || 0) + 1);
          }
        }

        const lines: string[] = [];
        lines.push(`Related files for ${file}:\n`);

        const topDeps = Array.from(depCounts.entries())
          .sort((a, b) => b[1] - a[1])
          .slice(0, limit);
        if (topDeps.length > 0) {
          lines.push("Dependencies (files this imports/calls):");
          for (const [p, count] of topDeps) {
            const rel = p.startsWith(rootPrefix)
              ? p.slice(rootPrefix.length)
              : p;
            lines.push(
              `  ${rel.padEnd(40)} (${count} shared symbol${count > 1 ? "s" : ""})`,
            );
          }
        } else {
          lines.push("Dependencies: none found");
        }

        lines.push("");

        const topRevs = Array.from(revCounts.entries())
          .sort((a, b) => b[1] - a[1])
          .slice(0, limit);
        if (topRevs.length > 0) {
          lines.push("Dependents (files that call this):");
          for (const [p, count] of topRevs) {
            const rel = p.startsWith(rootPrefix)
              ? p.slice(rootPrefix.length)
              : p;
            lines.push(
              `  ${rel.padEnd(40)} (${count} shared symbol${count > 1 ? "s" : ""})`,
            );
          }
        } else {
          lines.push("Dependents: none found");
        }

        return ok(lines.join("\n"));
      } catch (e) {
        return toolError("Related files failed", e);
      }
    }

    async function handleRecentChanges(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const limit = Math.min(Math.max(Number(args.limit) || 20, 1), 50);
      const { proj, root } = resolveRegisteredProject(args.root);
      if (!proj) return err("Project not added to gmax yet.");
      const prefix = root.endsWith("/") ? root : `${root}/`;

      try {
        const { MetaCache } = await import("../lib/store/meta-cache");
        const metaCache = new MetaCache(
          currentStoreContext()?.lmdbPath ?? PATHS.lmdbPath,
        );
        try {
          const files: Array<{ path: string; mtimeMs: number }> = [];
          for await (const { path: p, entry } of metaCache.entries()) {
            if (p.startsWith(prefix)) {
              files.push({ path: p, mtimeMs: entry.mtimeMs });
            }
          }
          files.sort((a, b) => b.mtimeMs - a.mtimeMs);
          const top = files.slice(0, limit);

          if (top.length === 0) {
            return ok(
              `No indexed files found for ${root}. Ask the person before indexing it with \`gmax add\`.`,
            );
          }

          const now = Date.now();
          const lines = [
            `Recent changes in ${path.basename(root)} (${top.length} most recent):\n`,
          ];
          for (const f of top) {
            const rel = f.path.startsWith(prefix)
              ? f.path.slice(prefix.length)
              : f.path;
            const ago = formatTimeAgo(now - f.mtimeMs);
            lines.push(`  ${ago.padEnd(10)} ${rel}`);
          }
          return ok(lines.join("\n"));
        } finally {
          await metaCache.close();
        }
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        return err(`Recent changes failed: ${msg}`);
      }
    }

    // --- New command handlers (Phase 4) ---

    async function handleDiffChanges(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const { getChangedFiles } = await import("../lib/utils/git");
      const ref = typeof args.ref === "string" ? args.ref : undefined;
      const query = typeof args.query === "string" ? args.query : undefined;
      const limit = Math.min(Math.max(Number(args.limit) || 10, 1), 50);
      const role =
        typeof args.role === "string" ? args.role.toUpperCase() : undefined;

      try {
        const { proj, root } = resolveRegisteredProject();
        if (!proj) return err("Project not added to gmax yet.");
        assertEmbeddingSearchCompatible([proj], storeConfig());
        const changedFiles = getChangedFiles(ref, root);
        if (changedFiles.length === 0) {
          return ok(
            ref
              ? `No changes found relative to ${ref}.`
              : "No uncommitted changes found.",
          );
        }

        const rel = (p: string) =>
          p.startsWith(`${root}/`) ? p.slice(root.length + 1) : p;

        if (query) {
          const searchOptions = {
            rerank: process.env.GMAX_RERANK === "1",
          };
          const response = await searchStore({
            projectRoot: root,
            query,
            limit,
            filters: {},
            pathPrefix: root,
            ...searchOptions,
          });
          const changedSet = new Set(changedFiles);
          // searcher.search() returns mapped chunks (path under metadata.path);
          // changedFiles are absolute, so match on the resolved absolute path.
          let filtered = response.data.filter((r: any) =>
            changedSet.has(searchResultPath(r)),
          );
          if (role)
            filtered = filtered.filter((r: any) =>
              String(r.role || "")
                .toUpperCase()
                .startsWith(role),
            );
          if (filtered.length === 0)
            return ok(
              "No indexed results found in changed files for that query.",
            );
          const lines = filtered.slice(0, limit).map((r: any) => {
            const sym = toStringArray(r.defined_symbols)?.[0] ?? "";
            return `${rel(searchResultPath(r))}:${searchResultStartLine(r) + 1} ${sym} [${r.role || "IMPL"}]`;
          });
          return ok(lines.join("\n"));
        }

        // One matcher per changed file, batched. `rows.locate` accepts up to
        // 2000 matchers per request, so a very large diff is sent in chunks
        // rather than one oversized line.
        const MATCH_BATCH = 500;
        const perFile: Array<Array<Record<string, unknown>>> = [];
        for (let i = 0; i < changedFiles.length; i += MATCH_BATCH) {
          perFile.push(
            ...(await locateRows(root, {
              select: ["defined_symbols", "role"],
              matches: changedFiles
                .slice(i, i + MATCH_BATCH)
                .map((file) => ({ kind: "path" as const, path: file })),
              limit: 50,
              scoped: false,
            })),
          );
        }
        const lines: string[] = changedFiles.map((file, i) => {
          const symbols = (perFile[i] ?? []).flatMap((c) =>
            toStringArray(c.defined_symbols),
          );
          return symbols.length > 0
            ? `${rel(file)} (${symbols.slice(0, 5).join(", ")}${symbols.length > 5 ? "..." : ""})`
            : rel(file);
        });
        return ok(
          `${changedFiles.length} changed file${changedFiles.length === 1 ? "" : "s"}${ref ? ` (vs ${ref})` : ""}:\n${lines.join("\n")}`,
        );
      } catch (e) {
        return toolError("Diff failed", e);
      }
    }

    async function handleFindTests(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const target = String(args.target || "");
      if (!target) return err("Missing required parameter: target");
      const depth = Math.min(Math.max(Number(args.depth) || 1, 1), 3);

      try {
        const { proj, root } = resolveRegisteredProject();
        if (!proj) return err("Project not added to gmax yet.");
        const scopedTarget = containMcpTarget(root, target);
        const { symbols, symbolFamilies } = await resolveTarget(
          root,
          scopedTarget,
        );
        if (symbols.length === 0) return ok(`No symbols found for: ${target}`);

        const tests = await findTestsForSymbols(
          root,
          symbols,
          depth,
          symbolFamilies,
        );
        if (tests.length === 0) return ok(`No tests found for ${target}.`);

        const rel = (p: string) =>
          p.startsWith(`${root}/`) ? p.slice(root.length + 1) : p;
        const lines = tests.map((t) => {
          const hop = hopLabelAgent(t.hops, t.evidence);
          return `${rel(t.file)}:${t.line + 1} ${t.symbol} (${hop})`;
        });
        return ok(`Tests for ${target}:\n${lines.join("\n")}`);
      } catch (e) {
        return toolError("Find tests failed", e);
      }
    }

    async function handleImpactAnalysis(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const target = String(args.target || "");
      if (!target) return err("Missing required parameter: target");
      const depth = Math.min(Math.max(Number(args.depth) || 1, 1), 3);
      const rollup = args.rollup === true;
      const top = Math.min(Math.max(Number(args.top) || 10, 1), 100);

      try {
        const { proj, root } = resolveRegisteredProject();
        if (!proj) return err("Project not added to gmax yet.");
        const scopedTarget = containMcpTarget(root, target);
        const { isTestPath } = await import("../lib/graph/impact");
        const { buildImpactRollup, formatImpactRollupAgent } = await import(
          "../lib/graph/impact-rollup"
        );
        const { symbols, resolvedAsFile, symbolFamilies } = await resolveTarget(
          root,
          scopedTarget,
        );
        if (symbols.length === 0) return ok(`No symbols found for: ${target}`);

        const targetPath = resolvedAsFile
          ? resolveContainedPath(root, scopedTarget)
          : undefined;
        const excludePaths = targetPath ? [targetPath] : undefined;
        // The flat (non-rollup) call keeps findDependents' own default of 10;
        // `undefined` on the wire is what preserves it.
        const limit = rollup
          ? Math.min(Math.max(top * 10, 100), 500)
          : undefined;
        const scope = projectScope(root);

        const [dependents, tests] = await Promise.all([
          graphVerb<DependentHit[] | DetailedDependentHit[]>(
            "graph.dependents",
            {
              projectRoot: root,
              scope,
              payload: {
                symbols,
                detailed: rollup,
                excludePaths,
                limit,
                families: symbolFamilies,
              },
              render: (resp) =>
                (resp.dependents as DependentHit[] | DetailedDependentHit[]) ??
                [],
              inProcess: () =>
                localStore((deps) =>
                  runGraphDependents(deps.vectorDb!, {
                    symbols,
                    queryRoot: root,
                    detailed: rollup,
                    excludePaths,
                    limit,
                    excludePrefixes: scope.excludePrefixes,
                    families: decodeSymbolFamilies(symbolFamilies),
                  }),
                ),
            },
          ),
          findTestsForSymbols(root, symbols, depth, symbolFamilies),
        ]);

        if (rollup) {
          const detailedDependents = dependents as DetailedDependentHit[];
          const impactRollup = buildImpactRollup({
            targetSymbols: symbols,
            dependents: detailedDependents,
            tests,
            projectRoot: root,
            top,
          });
          return ok(
            formatImpactRollupAgent(impactRollup, {
              target,
              projectRoot: root,
              includeTests: true,
            }),
          );
        }

        const nonTestDeps = dependents.filter((d) => !isTestPath(d.file));
        const rel = (p: string) =>
          p.startsWith(`${root}/`) ? p.slice(root.length + 1) : p;

        const sections: string[] = [`Impact analysis for ${target}:\n`];
        if (nonTestDeps.length > 0) {
          sections.push(`Dependents (${nonTestDeps.length}):`);
          for (const d of nonTestDeps)
            sections.push(`  ${rel(d.file)} (${d.sharedSymbols} shared)`);
        } else {
          sections.push("Dependents: none found");
        }
        sections.push("");
        if (tests.length > 0) {
          sections.push(`Affected tests (${tests.length}):`);
          for (const t of tests) {
            const hop = hopLabelAgent(t.hops, t.evidence);
            sections.push(
              `  ${rel(t.file)}:${t.line + 1} ${t.symbol} (${hop})`,
            );
          }
        } else {
          sections.push("Affected tests: none found");
        }
        return ok(sections.join("\n"));
      } catch (e) {
        return toolError("Impact analysis failed", e);
      }
    }

    async function handleFindSimilar(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const target = String(args.target || "");
      if (!target) return err("Missing required parameter: target");
      const limit = Math.min(Math.max(Number(args.limit) || 5, 1), 25);
      const threshold = Number(args.threshold) || 0;

      try {
        const { proj, root } = resolveRegisteredProject();
        if (!proj) return err("Project not added to gmax yet.");
        assertEmbeddingSearchCompatible([proj], storeConfig());
        const isFile =
          target.includes("/") ||
          (target.includes(".") && !target.includes(" "));
        // Resolved here: containment is this process's filesystem question.
        const absPath = isFile ? resolveContainedPath(root, target) : undefined;
        const scope = projectScope(root);

        // The source chunk's vector never leaves the store: the daemon looks it
        // up, runs the vector search, and returns the ranked chunks.
        const result = await readStore<SimilarResult>("similar", {
          daemon: () =>
            sendMcpCommand(
              {
                cmd: "vector.similar",
                projectRoot: root,
                absPath,
                symbol: isFile ? undefined : target,
                scope: scopeToWire(scope),
                limit,
                threshold,
              },
              { timeoutMs: 60_000 },
            ),
          render: (resp) => resp as unknown as SimilarResult,
          inProcess: () =>
            localStore((deps) =>
              runSimilar(deps, {
                projectRoot: root,
                absPath,
                symbol: isFile ? undefined : target,
                scope,
                limit,
                threshold,
              }),
            ),
        });

        if (result.status === "not-found") {
          return ok(
            isFile
              ? `File not found: ${target}`
              : `Symbol not found: ${target}`,
          );
        }
        if (result.status === "no-vector") {
          return ok("Source chunk has no embedding.");
        }
        if (result.results.length === 0) {
          return ok(`No similar code found for ${target}.`);
        }

        const rel = (p: string) =>
          p.startsWith(`${root}/`) ? p.slice(root.length + 1) : p;
        const lines = result.results.slice(0, limit).map((r) => {
          const sym = r.defined_symbols[0] ?? "";
          return `${rel(r.path)}:${r.start_line + 1} ${sym} [${r.role || "IMPL"}] d=${r._distance.toFixed(3)}`;
        });
        return ok(`Similar to ${target}:\n${lines.join("\n")}`);
      } catch (e) {
        return toolError("Similar search failed", e);
      }
    }

    async function handleBuildContext(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const topic = String(args.topic || "");
      if (!topic) return err("Missing required parameter: topic");
      const budget = Math.max(Number(args.budget) || 4000, 500);
      const limit = Math.min(Math.max(Number(args.limit) || 10, 1), 25);

      try {
        const { proj, root } = resolveRegisteredProject();
        if (!proj) return err("Project not added to gmax yet.");
        assertEmbeddingSearchCompatible([proj], storeConfig());
        const searchOptions = { rerank: process.env.GMAX_RERANK === "1" };
        const response = await searchStore({
          projectRoot: root,
          query: topic,
          limit,
          filters: {},
          pathPrefix: root,
          ...searchOptions,
        });
        if (response.data.length === 0)
          return ok(`No results found for "${topic}".`);

        const rel = (p: string) =>
          p.startsWith(`${root}/`) ? p.slice(root.length + 1) : p;
        const estTokens = (s: string) => Math.ceil(s.length / 4);
        let tokensUsed = 0;
        const sections: string[] = [];

        // Entry points. searcher.search() returns mapped chunks, so the path and
        // line live under metadata/generated_metadata — read via the helpers.
        const epLines = response.data.slice(0, 5).map((r: any) => {
          const sym = toStringArray(r.defined_symbols)?.[0] ?? "";
          return `${rel(searchResultPath(r))}:${searchResultStartLine(r) + 1} ${sym} [${r.role || "IMPL"}]`;
        });
        // Reserve the footer and its separator before packing any content.
        const contentBudget =
          budget - estTokens(`\n\n(~${budget}/${budget} tokens)`);
        let epSection = "## Entry Points";
        for (const line of epLines) {
          const candidate = `${epSection}\n${line}`;
          if (estTokens(candidate) <= contentBudget) epSection = candidate;
        }
        sections.push(epSection);
        tokensUsed += estTokens(epSection);

        // Use the CLI's packing rule: skip oversized bodies, then keep trying
        // later results. Include each section separator in its estimated cost.
        const bodyBlobs = response.data.slice(0, 3).map((r) => {
          const absP = searchResultPath(r);
          const startLine = searchResultStartLine(r);
          const endLine = searchResultEndLine(r, startLine);
          const sym = toStringArray((r as any).defined_symbols)?.[0] ?? "";
          try {
            const sourcePath = resolveContainedFile(root, absP);
            const content = fs.readFileSync(sourcePath, "utf-8");
            const body = content
              .split("\n")
              .slice(startLine, endLine + 1)
              .join("\n");
            return `\n--- ${rel(absP)}:${startLine + 1} ${sym} ---\n${body}`;
          } catch {
            return null;
          }
        });
        const packed = packByBudget(
          bodyBlobs.map((blob, index) => ({
            tokens: blob ? estTokens(`\n${blob}`) : Number.POSITIVE_INFINITY,
            score: bodyBlobs.length - index,
          })),
          contentBudget - tokensUsed,
          { atLeastOne: false },
        );
        for (const index of packed.selected) sections.push(bodyBlobs[index]!);
        tokensUsed += packed.tokensUsed;

        sections.push(`\n(~${tokensUsed}/${budget} tokens)`);
        return ok(sections.join("\n"));
      } catch (e) {
        return toolError("Context generation failed", e);
      }
    }

    // --- Review/LLM tool handlers (extracted from the old dispatch switch) ---

    async function handleInvestigate(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      const question = String(args.question || "");
      if (!question) return err("Missing required parameter: question");
      const maxRounds = Math.min(
        Math.max(Number(args.max_rounds) || 10, 1),
        15,
      );
      try {
        checkMcpCancellation();
        if ((await sendMcpCommand({ cmd: "ping" }, { timeoutMs: 2_000 })).ok) {
          const llmResp = await sendMcpCommand(
            { cmd: "llm-start" },
            { timeoutMs: 90_000 },
          );
          if (!llmResp.ok) {
            return err(
              `LLM server not available: ${llmResp.error}. Run \`gmax llm on && gmax llm start\`.`,
            );
          }
        } else {
          return err(
            "LLM server not available. Run `gmax llm on && gmax llm start`.",
          );
        }
        const { investigate } = await import("../lib/llm/investigate");
        const inv = await investigate({
          question,
          projectRoot: currentRoot(),
          maxRounds,
          signal: mcpSignal(),
        });
        return ok(inv.answer);
      } catch (e) {
        return err(
          `Investigate failed: ${e instanceof Error ? e.message : String(e)}`,
        );
      }
    }

    async function handleReviewCommit(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      const commitRef = String(args.commit || "HEAD");
      try {
        checkMcpCancellation();
        if ((await sendMcpCommand({ cmd: "ping" }, { timeoutMs: 2_000 })).ok) {
          const llmResp = await sendMcpCommand(
            { cmd: "llm-start" },
            { timeoutMs: 90_000 },
          );
          if (!llmResp.ok) {
            return err(
              `LLM server not available: ${llmResp.error}. Run \`gmax llm on && gmax llm start\`.`,
            );
          }
        } else {
          return err(
            "LLM server not available. Run `gmax llm on && gmax llm start`.",
          );
        }
        const { reviewCommit } = await import("../lib/llm/review");
        const rev = await reviewCommit({
          commitRef,
          projectRoot: currentRoot(),
          signal: mcpSignal(),
        });
        if (rev.clean) {
          return ok(
            `Clean commit (${rev.commit}) — no issues found in ${rev.duration}s.`,
          );
        }
        const { readReport } = await import("../lib/llm/report");
        const report = readReport(currentRoot());
        const entry = report?.reviews.find((r) => r.commit === rev.commit);
        return ok(
          JSON.stringify(
            {
              commit: rev.commit,
              findings: entry?.findings ?? [],
              duration: rev.duration,
            },
            null,
            2,
          ),
        );
      } catch (e) {
        return err(
          `Review failed: ${e instanceof Error ? e.message : String(e)}`,
        );
      }
    }

    async function handleReviewRisk(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      ensureWatcher();
      const commitRef = String(args.commit || "HEAD");
      try {
        // `gatherRiskInputs` mixes git and the graph. The git half stays here —
        // the diff and the churn count both need a working tree — and only the
        // graph half (callers, definition, tests) goes to the daemon, the same
        // split `extract` makes when it reads a body locally after the daemon
        // returns the location.
        const { extractDiff, extractSymbols, fileChurn } = await import(
          "../lib/llm/diff"
        );
        const { computeRiskTable, formatRiskTable } = await import(
          "../lib/review/risk"
        );

        const diff = extractDiff(commitRef, currentRoot());
        const symbols = diff ? extractSymbols(diff) : [];
        if (symbols.length === 0) {
          return ok("(no changed symbols in this diff)");
        }

        const scope = projectScope(currentRoot());
        const facts = await graphVerb<GraphRiskFact[]>("graph.risk", {
          projectRoot: currentRoot(),
          scope,
          payload: { symbols },
          render: (resp) => (resp.facts as GraphRiskFact[]) ?? [],
          inProcess: () =>
            localStore((deps) =>
              runGraphRisk(deps.vectorDb!, {
                symbols,
                queryRoot: currentRoot(),
                scope,
              }),
            ),
        });

        const prefix = currentRoot().endsWith("/")
          ? currentRoot()
          : `${currentRoot()}/`;
        const rows = computeRiskTable(
          facts.map((fact) => ({
            symbol: fact.symbol,
            file: fact.file
              ? fact.file.startsWith(prefix)
                ? fact.file.slice(prefix.length)
                : fact.file
              : "(unindexed)",
            line: fact.line,
            callerCount: fact.callerCount,
            hasTests: fact.hasTests,
            churn: fileChurn(fact.file, currentRoot()),
          })),
        );
        return rows.length === 0
          ? ok("(no changed symbols in this diff)")
          : ok(formatRiskTable(rows, { agent: true }));
      } catch (e) {
        return toolError("Risk ranking failed", e);
      }
    }

    async function handleReviewReport(
      args: Record<string, unknown>,
    ): Promise<ToolResult> {
      try {
        const { readReport, formatReportText } = await import(
          "../lib/llm/report"
        );
        const report = readReport(currentRoot());
        if (!report || report.reviews.length === 0) {
          return ok("No review findings yet.");
        }
        if (args.json) {
          return ok(JSON.stringify(report, null, 2));
        }
        return ok(formatReportText(report));
      } catch (e) {
        return err(
          `Report failed: ${e instanceof Error ? e.message : String(e)}`,
        );
      }
    }

    // --- MCP server setup ---

    // One fresh catalog per pinned connection or disposable discovery probe.
    // Building it performs no daemon, model, store or watcher startup.
    function createServer(): McpServer {
      const server = new McpServer(
        {
          name: "gmax",
          version: JSON.parse(
            fs.readFileSync(path.join(__dirname, "../../package.json"), {
              encoding: "utf-8",
            }),
          ).version,
        },
        {
          capabilities: {
            tools: {},
          },
          instructions:
            formatRepoContext(readRepoStatus(process.cwd())) +
            "\n" +
            "Use repo_status for bounded current-repo setup/status, including unregistered roots; " +
            "it does not open the index or start services. " +
            "gmax is a local semantic code-search index over one or more projects. " +
            "By default tools operate on the project at the server's working directory. " +
            "If you are NOT inside a specific repo, or want a different one: call " +
            '`list_projects` to see what\'s indexed, then pass `projects:"name"` (or ' +
            '`scope:"all"`) to `semantic_search`. When the working directory isn\'t an ' +
            "indexed project, `semantic_search` errors instead of searching everything " +
            "implicitly. Prefer `semantic_search` (detail:'pointer') for discovery, then " +
            "`extract_symbol`/`code_skeleton` to read, and " +
            "`trace_calls`/`impact_analysis` for call-graph questions. " +
            (profile === "full"
              ? "Use `peek_symbol` for compact reads, `find_tests` for test discovery, `audit` and experimental `surprising_connections` for orientation. "
              : "Core profile: use list_symbols for symbol discovery. ") +
            "Index reads may acquire leases/start watching and write query logs. " +
            "Tool profiles are fixed at startup; selecting another requires a client-owned reconnect.",
        },
      );

      const registrations = new Map<string, () => void>();

      // Best-effort query logging, applied uniformly to every tool exactly as the
      // old single CallToolRequestSchema dispatch did before each return.
      const logToolCall = async (
        name: string,
        toolArgs: Record<string, unknown>,
        startMs: number,
        result: ToolResult,
        root = currentRoot(),
      ): Promise<void> => {
        try {
          const { logQuery } = await import("../lib/utils/query-log");
          const text = result.content?.[0]?.text ?? "";
          const resultLines = text.split("\n").filter((l) => l.trim()).length;
          logQuery({
            ts: new Date().toISOString(),
            source: "mcp",
            tool: name,
            query: mcpLogQuery(name, toolArgs),
            project: root,
            results: resultLines,
            ms: Date.now() - startMs,
            error: result.isError ? text.slice(0, 200) : undefined,
          });
        } catch {}
      };

      // Register a tool, wrapping its handler with timing + query logging. Zod raw
      // shapes give us free input validation (the SDK rejects calls that violate
      // the schema before the handler runs); handlers stay defensively coded.
      function tool(
        name: string,
        config: {
          description: string;
          inputSchema: z.ZodRawShape;
          _meta?: Record<string, unknown>;
        },
        handler: (args: Record<string, unknown>) => Promise<ToolResult>,
      ): void {
        registrations.set(name, () =>
          server.registerTool(
            name,
            {
              ...config,
              description:
                config.description +
                (MCP_WATCH_TOOLS.has(name)
                  ? " Primary index reads may acquire leases/start background watching."
                  : "") +
                " Calls may write local query logs.",
              annotations: mcpToolAnnotations(name),
              ...(MCP_READ_OUTPUT_SCHEMAS[name]
                ? {
                    outputSchema: z.object(MCP_READ_OUTPUT_SCHEMAS[name]),
                  }
                : {}),
              inputSchema: z.object({
                root: z.string().optional(),
                ...config.inputSchema,
              }),
            },
            async (rawArgs, context) =>
              withMcpExecution(context?.mcpReq, async () => {
                let args = (rawArgs ?? {}) as Record<string, unknown>;
                const startMs = Date.now();
                let target = projectRoot;
                try {
                  checkMcpCancellation();
                  if (typeof args.root === "string" && args.root.trim()) {
                    const raw = args.root.trim();
                    if (path.isAbsolute(raw) || raw.includes(path.sep))
                      target = path.resolve(raw);
                    else {
                      const projects = [
                        ...listProjects(),
                        ...storeInventory().flatMap((store) => store.projects),
                      ].filter(
                        (project, i, all) =>
                          all.findIndex((p) => p.root === project.root) === i,
                      );
                      const selected = resolveMcpProject(
                        raw,
                        projectRoot,
                        projects,
                      );
                      if (!selected)
                        return err(
                          `Unknown or ambiguous registered project: ${raw}. Use list_projects or an exact root.`,
                        );
                      target = selected.root;
                    }
                  }
                  return await withStoreContext(target, async () => {
                    if (args.root !== undefined) {
                      const selected = resolveMcpProject(
                        args.root,
                        currentRoot(),
                        storeProjects(),
                      );
                      if (!selected)
                        return err(
                          `Unknown registered project: ${args.root}. Use list_projects to select a project name or exact root.`,
                        );
                      args = { ...args, root: selected.root };
                      currentStoreContext()!.root = selected.root;
                    }
                    const result = await mcpOperation(`Starting ${name}`, () =>
                      handler(args),
                    );
                    await logToolCall(name, args, startMs, result);
                    return result;
                  });
                } catch (error) {
                  const result = toolError("Tool failed", error);
                  await logToolCall(name, args, startMs, result, target);
                  return result;
                }
              }),
          ),
        );
      }

      // Unlike index-reading tools, setup discovery must also accept a repo
      // with no registration, and must bypass withStoreContext/read fallbacks.
      registrations.set("repo_status", () =>
        server.registerTool(
          "repo_status",
          {
            description:
              "Current-repo Gmax setup: registered root, cached index state and bounded daemon ping. No search, store/model access, leases or startup. Accepts unregistered repos. " +
              `Launch repo index state: ${readRepoStatus(process.cwd()).indexState}.`,
            inputSchema: z.object({
              cwd: z
                .string()
                .describe("Repo directory; defaults to server launch cwd")
                .optional(),
            }),
            annotations: mcpToolAnnotations("repo_status"),
            _meta: { "anthropic/alwaysLoad": true },
          },
          async (args) => {
            const status = await getRepoStatus(args.cwd ?? process.cwd());
            return ok(formatRepoContext(status), { ...status });
          },
        ),
      );

      tool(
        "semantic_search",
        {
          description:
            "Search code by meaning in the current registered repo. Use first for where/how questions (where is X, how does Y happen, what handles Z) when you do not know the exact name; keep literal text/file lookup with rg. Cross-project search requires explicit scope:'all'. Archived docs rank lower and are labelled [ARCHIVED]; pass history:true when looking for old plans or decisions.",
          inputSchema: {
            query: z
              .string()
              .describe("Natural language query (5+ words recommended)"),
            limit: z
              .number()
              .describe("Max results (default 3, max 50)")
              .optional(),
            root: z
              .string()
              .describe("Registered project name or exact root")
              .optional(),
            path: z
              .string()
              .describe("Path prefix filter (e.g. 'src/auth/')")
              .optional(),
            detail: z
              .string()
              .describe("'pointer' (default), 'code', or 'full'")
              .optional(),
            min_score: z
              .number()
              .describe("Min score 0-1 (default 0)")
              .optional(),
            max_per_file: z
              .number()
              .describe("Max results per file")
              .optional(),
            file: z
              .string()
              .describe("Filename filter (e.g. 'syncer.ts')")
              .optional(),
            exclude: z
              .string()
              .describe("Exclude path prefix (e.g. 'tests/')")
              .optional(),
            language: z
              .string()
              .describe("Extension filter (e.g. 'ts', 'py')")
              .optional(),
            role: z
              .string()
              .describe("'ORCHESTRATION', 'DEFINITION', or 'IMPLEMENTATION'")
              .optional(),
            context_lines: z
              .number()
              .describe("Lines before/after chunk (max 20)")
              .optional(),
            mode: z
              .string()
              .describe("'default' or 'symbol' (appends call graph)")
              .optional(),
            include_imports: z
              .boolean()
              .describe("Prepend file imports to results")
              .optional(),
            name_pattern: z
              .string()
              .describe("Regex filter on symbol name")
              .optional(),
            scope: z
              .string()
              .describe("'project' (default) or 'all' (search everything)")
              .optional(),
            projects: z
              .string()
              .describe("Project names to include (comma-separated)")
              .optional(),
            exclude_projects: z
              .string()
              .describe("Project names to exclude (comma-separated)")
              .optional(),
            seed_files: z
              .string()
              .describe(
                "Bias results toward your working context: comma-separated paths you have open (e.g. 'src/lib/llm/server.ts'). On-topic chunks in these files get lifted; off-topic ones are not.",
              )
              .optional(),
            seed_symbols: z
              .string()
              .describe(
                "Bias results toward identifiers you're working with: comma-separated symbol names. Chunks defining a seeded symbol are preferred over mere callers.",
              )
              .optional(),
            history: z
              .boolean()
              .describe(
                "Rank archived docs as current docs (they stay labelled)",
              )
              .optional(),
          },
          _meta: { "anthropic/alwaysLoad": true },
        },
        handleSemanticSearch,
      );

      tool(
        "code_skeleton",
        {
          description:
            "File structure with bodies collapsed (~4x fewer tokens). Accepts file, directory, or comma-separated paths.",
          inputSchema: {
            target: z
              .string()
              .describe("File, directory, or comma-separated paths"),
            limit: z
              .number()
              .describe("Max files for directory mode (default 10)")
              .optional(),
            format: z
              .string()
              .describe("'text' (default) or 'json'")
              .optional(),
          },
        },
        handleCodeSkeleton,
      );

      tool(
        "trace_calls",
        {
          description:
            "Call graph: importers, callers (multi-hop), callees with file:line.",
          inputSchema: {
            symbol: z.string().describe("Function/class name to trace"),
            depth: z
              .number()
              .describe("Caller depth (default 1, max 3)")
              .optional(),
          },
        },
        handleTraceCalls,
      );

      tool(
        "extract_symbol",
        {
          description: "Extract complete function/class body by symbol name.",
          inputSchema: {
            symbol: z.string().describe("Symbol name to extract"),
            root: z
              .string()
              .describe("Project root (absolute path)")
              .optional(),
            include_imports: z
              .boolean()
              .describe("Prepend file imports")
              .optional(),
          },
        },
        handleExtractSymbol,
      );

      tool(
        "peek_symbol",
        {
          description:
            "Compact symbol overview: signature + callers + callees.",
          inputSchema: {
            symbol: z.string().describe("Symbol name"),
            root: z
              .string()
              .describe("Project root (absolute path)")
              .optional(),
            depth: z
              .number()
              .describe("Caller depth (default 1, max 3)")
              .optional(),
          },
        },
        handlePeekSymbol,
      );

      tool(
        "dead",
        {
          description:
            "Report whether a symbol has zero inbound callers in the indexed call graph. Returns DEAD, PUBLIC EXPORT (exported with no internal callers), or LIVE with caller count. Hypothesis, not proof: dynamic dispatch, reflection, and string-built call sites won't show up.",
          inputSchema: {
            symbol: z.string().describe("Symbol name to check"),
            root: z
              .string()
              .describe("Project root (absolute path)")
              .optional(),
          },
        },
        handleDead,
      );

      tool(
        "audit",
        {
          description:
            "Graph-summary of the indexed project in one call: god nodes (most depended-upon symbols), hub files (most depended-upon files), symbol-derived file dependency cycles, and dead-code candidates (non-exported symbols with zero inbound references). Built from the static reference graph; dynamic dispatch, reflection, and eval are invisible, so dead candidates are hypotheses; verify with the `dead` tool before acting.",
          inputSchema: {
            root: z
              .string()
              .describe("Project root (default: current)")
              .optional(),
            top: z
              .number()
              .describe("How many of each category to return (default 10)")
              .optional(),
          },
        },
        handleAudit,
      );

      tool(
        "surprising_connections",
        {
          description:
            "Experimental orientation signal: embedding-similar cross-directory file pairs that are not directly connected by the static symbol graph. Useful for spotting duplicate or parallel logic. Requires experimental:true.",
          inputSchema: {
            experimental: z
              .boolean()
              .describe(
                "Must be true to acknowledge experimental signal quality",
              ),
            root: z
              .string()
              .describe("Project root (default: current)")
              .optional(),
            sample: z
              .number()
              .describe(
                "Indexed code chunks to sample (default 160, max 10000)",
              )
              .optional(),
            neighbors: z
              .number()
              .describe(
                "Nearest neighbors per sampled chunk (default 20, max 200)",
              )
              .optional(),
            top: z
              .number()
              .describe("Grouped findings to return (default 10, max 100)")
              .optional(),
            dir_depth: z
              .number()
              .describe("Directory bucket depth considered unsurprising")
              .optional(),
            min_similarity: z
              .number()
              .describe("Minimum similarity 0-1 (default 0)")
              .optional(),
            max_rows: z
              .number()
              .describe(
                `Maximum indexed rows to scan (default 50000, max ${MAX_SURPRISE_ROWS})`,
              )
              .optional(),
            in: z
              .string()
              .describe("Restrict to a sub-path of the project")
              .optional(),
            exclude: z
              .string()
              .describe("Exclude a sub-path of the project")
              .optional(),
            include_tests: z
              .boolean()
              .describe("Include test files")
              .optional(),
            include_eval: z
              .boolean()
              .describe("Include eval/experiment/script files")
              .optional(),
            include_generated: z
              .boolean()
              .describe("Include generated code, bindings and fixtures")
              .optional(),
          },
        },
        handleSurprisingConnections,
      );

      tool(
        "get_neighbors",
        {
          description:
            "Graph primitive: symbols reachable from a node along call edges within N hops. direction 'callees' = what it calls (outbound), 'callers' = what calls it (inbound). Each result carries its hop distance and definition location. Static call graph — same caveats as `dead`/`audit`.",
          inputSchema: {
            symbol: z.string().describe("Starting symbol"),
            direction: z
              .enum(["callers", "callees"])
              .describe("Edge direction (default callees)")
              .optional(),
            max_hops: z
              .number()
              .describe("Max hops (default 2, max 5)")
              .optional(),
            root: z
              .string()
              .describe("Project root (absolute path)")
              .optional(),
          },
        },
        handleGetNeighbors,
      );

      tool(
        "find_paths",
        {
          description:
            "Graph primitive: shortest call-graph path between two symbols, as a symbol sequence. direction 'callees' searches outward from `from` (does `from` transitively call `to`?), 'callers' searches inward. Reports traversal coverage and partial stop reasons; a limited search does not prove no path exists.",
          inputSchema: {
            from: z.string().describe("Start symbol"),
            to: z.string().describe("Target symbol"),
            direction: z
              .enum(["callers", "callees"])
              .describe("Search direction (default callees)")
              .optional(),
            max_hops: z
              .number()
              .describe("Max hops (default 6, max 10)")
              .optional(),
            root: z
              .string()
              .describe("Project root (absolute path)")
              .optional(),
          },
        },
        handleFindPaths,
      );

      tool(
        "subgraph_for_files",
        {
          description:
            "Graph primitive: the local dependency subgraph for a set of files — symbols they define, the call edges among those symbols, and their outbound external dependencies. Paths may be absolute or project-root-relative.",
          inputSchema: {
            files: z
              .array(z.string())
              .describe("File paths (absolute or root-relative)"),
            root: z
              .string()
              .describe("Project root (absolute path)")
              .optional(),
          },
        },
        handleSubgraphForFiles,
      );

      tool(
        "list_symbols",
        {
          description: "List indexed symbols with role and export status.",
          inputSchema: {
            pattern: z
              .string()
              .describe("Name filter (case-insensitive)")
              .optional(),
            limit: z.number().describe("Max results (default 20)").optional(),
            path: z.string().describe("Path prefix filter").optional(),
          },
        },
        handleListSymbols,
      );

      tool(
        "index_status",
        {
          description:
            "All-project index health: chunks, files, projects, watcher status. For lightweight current-repo setup use repo_status.",
          inputSchema: {},
          _meta: { "anthropic/alwaysLoad": true },
        },
        handleIndexStatus,
      );

      tool(
        "list_projects",
        {
          description:
            "List every gmax-indexed project (name, root, status, chunk count). Use this to pick a search scope when you're not inside a specific repo: feed a name into semantic_search's projects: param, or use scope:'all'. The working-directory project is marked (current).",
          inputSchema: {},
          _meta: { "anthropic/alwaysLoad": true },
        },
        handleListProjects,
      );

      tool(
        "summarize_directory",
        {
          description:
            "Unavailable: the LLM summarizer is deliberately disabled. Retained for compatibility; does not generate summaries.",
          inputSchema: {
            path: z
              .string()
              .describe("Directory to summarize (default: project root)")
              .optional(),
            limit: z
              .number()
              .describe("Max chunks (default 200, max 5000)")
              .optional(),
          },
        },
        handleSummarizeDirectory,
      );

      tool(
        "summarize_project",
        {
          description:
            "Project overview: languages, structure, roles, key symbols, entry points.",
          inputSchema: {
            root: z
              .string()
              .describe("Project root (default: current)")
              .optional(),
          },
        },
        handleSummarizeProject,
      );

      tool(
        "related_files",
        {
          description:
            "Find dependencies and dependents of a file by shared symbols.",
          inputSchema: {
            file: z.string().describe("File path relative to project root"),
            limit: z
              .number()
              .describe("Max results per direction (default 10)")
              .optional(),
          },
        },
        handleRelatedFiles,
      );

      tool(
        "recent_changes",
        {
          description: "Recently modified indexed files with timestamps.",
          inputSchema: {
            limit: z
              .number()
              .describe("Max files to return (default 20)")
              .optional(),
            root: z
              .string()
              .describe("Project root (defaults to current project)")
              .optional(),
          },
        },
        handleRecentChanges,
      );

      tool(
        "diff_changes",
        {
          description:
            "Search code scoped to git changes. Omit ref for uncommitted changes.",
          inputSchema: {
            ref: z
              .string()
              .describe("Git ref to diff against (e.g. main, HEAD~5)")
              .optional(),
            query: z
              .string()
              .describe("Semantic search within changed files")
              .optional(),
            limit: z.number().describe("Max results (default 10)").optional(),
            role: z
              .string()
              .describe(
                "Filter by role: ORCHESTRATION, DEFINITION, IMPLEMENTATION",
              )
              .optional(),
          },
        },
        handleDiffChanges,
      );

      tool(
        "find_tests",
        {
          description:
            "Find tests that exercise a symbol or file via reverse call graph.",
          inputSchema: {
            target: z.string().describe("Symbol name or file path"),
            depth: z
              .number()
              .describe("Caller traversal depth 1-3 (default 1)")
              .optional(),
          },
        },
        handleFindTests,
      );

      tool(
        "impact_analysis",
        {
          description:
            "Change impact: dependents and affected tests for a symbol or file.",
          inputSchema: {
            target: z.string().describe("Symbol name or file path"),
            depth: z
              .number()
              .describe("Caller traversal depth 1-3 (default 1)")
              .optional(),
            rollup: z
              .boolean()
              .describe("Return export/package rollup TSV rows")
              .optional(),
            top: z
              .number()
              .describe("Max rows per rollup section (default 10)")
              .optional(),
          },
        },
        handleImpactAnalysis,
      );

      tool(
        "find_similar",
        {
          description:
            "Find semantically similar code using vector similarity.",
          inputSchema: {
            target: z.string().describe("Symbol name or file path"),
            limit: z.number().describe("Max results (default 5)").optional(),
            threshold: z
              .number()
              .describe("Min similarity 0-1 (default 0)")
              .optional(),
          },
        },
        handleFindSimilar,
      );

      tool(
        "build_context",
        {
          description:
            "Token-budgeted topic summary (search + skeleton + extract).",
          inputSchema: {
            topic: z
              .string()
              .describe("Natural language topic or directory path"),
            budget: z.number().describe("Max tokens (default 4000)").optional(),
            limit: z
              .number()
              .describe("Search result limit (default 10)")
              .optional(),
          },
        },
        handleBuildContext,
      );

      tool(
        "investigate",
        {
          description:
            "Agentic codebase Q&A using a local LLM. May start the enabled local model and open local index resources. Requires LLM to be enabled (gmax llm on).",
          inputSchema: {
            question: z
              .string()
              .describe("Natural language question about the codebase"),
            max_rounds: z
              .number()
              .describe("Max tool-call rounds (default 10)")
              .optional(),
          },
        },
        handleInvestigate,
      );

      tool(
        "review_commit",
        {
          description:
            "Review a git commit using local LLM + codebase context. May start the enabled local model and append a local review report. Requires LLM to be enabled (gmax llm on).",
          inputSchema: {
            commit: z
              .string()
              .describe("Git ref to review (default: HEAD)")
              .optional(),
          },
        },
        handleReviewCommit,
      );

      tool(
        "review_report",
        {
          description:
            "Get the accumulated code review report for the current project. Returns findings from all reviewed commits.",
          inputSchema: {
            json: z
              .boolean()
              .describe("Return raw JSON instead of text (default: false)")
              .optional(),
          },
        },
        handleReviewReport,
      );

      tool(
        "review_risk",
        {
          description:
            "Deterministic risk ranking of the symbols a commit's diff touches, ordered by blast radius (inbound callers) × test presence × file churn. No LLM required — fast, graph + git only. Use to triage what a change endangers before a deep review.",
          inputSchema: {
            commit: z
              .string()
              .describe("Git ref to analyze (default: HEAD)")
              .optional(),
          },
        },
        handleReviewRisk,
      );

      for (const name of profile === "core"
        ? MCP_CORE_TOOLS
        : registrations.keys()) {
        registrations.get(name)!();
      }
      return server;
    }

    // Local-only, dual-era MCP: client-owned stdin/stdout pipes only.
    stdio = serveStdio(createServer, {
      legacy: "serve",
      onerror: (error) => console.error("[MCP] Transport error:", error),
    });
  });
