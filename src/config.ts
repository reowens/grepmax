import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { effectiveCpuCount } from "./lib/utils/cpu-capacity";

export const MODEL_TIERS: Record<
  string,
  {
    id: string;
    label: string;
    onnxModel: string;
    mlxModel: string;
    vectorDim: number;
    params: string;
  }
> = {
  small: {
    id: "small",
    label: "granite-small (384d, 47M params, fast)",
    onnxModel: "onnx-community/granite-embedding-small-english-r2-ONNX",
    mlxModel: "ibm-granite/granite-embedding-small-english-r2",
    vectorDim: 384,
    params: "47M",
  },
  gemma2: {
    id: "gemma2",
    label: "embeddinggemma-2 (768d, text-only BF16, isolated Mac GPU profile)",
    onnxModel: "disabled:embeddinggemma-2-mlx-only",
    mlxModel: "mlx-community/embeddinggemma-2-bf16",
    vectorDim: 768,
    params: "271M text",
  },
  standard: {
    id: "standard",
    label: "granite-r2 (768d, 149M params, better quality)",
    onnxModel: "onnx-community/granite-embedding-english-r2-ONNX",
    mlxModel: "ibm-granite/granite-embedding-english-r2",
    vectorDim: 768,
    params: "149M",
  },
};

export const DEFAULT_MODEL_TIER = "small";

export const MODEL_IDS = {
  embed: MODEL_TIERS[DEFAULT_MODEL_TIER].onnxModel,
  colbert: "ryandono/mxbai-edge-colbert-v0-17m-onnx-int8",
};

const HOME = os.homedir();
// Models, grammars and the pinned HF cache are shared by every store and always
// live on the internal disk. GMAX_HOME moves only the data root: a secondary
// store on an external drive (see src/lib/utils/stores.ts) sets it before this
// module loads, so a project's index can live on the drive with its files.
const SHARED_ROOT = path.join(HOME, ".gmax");
const GLOBAL_ROOT = process.env.GMAX_HOME
  ? path.resolve(process.env.GMAX_HOME)
  : SHARED_ROOT;

export type WorkerThreadsSource = "env" | "config" | "default";

export interface WorkerThreadsSetting {
  value: number;
  source: WorkerThreadsSource;
}

function coreCount(): number {
  return os.cpus().length || 1;
}

/**
 * Each worker is a separate process that loads the ONNX models, peaking at
 * ~800 MB-1 GB. The old max(4, cores/2) let a 14-core host run 7 of them;
 * together with the daemon that froze a 48 GB machine. Four is the ceiling;
 * two is the floor where affinity and inherited CPU quotas allow it, so one
 * worker can stay free for search. Explicit settings keep their existing limits.
 */
export function defaultWorkerThreads(cores = effectiveCpuCount()): number {
  const target = Math.min(4, Math.max(2, Math.floor(cores * 0.5)));
  return Math.max(1, Math.min(target, cores));
}

/** A stored or typed worker count is a whole number from 1 to the core count. */
export function parseWorkerThreads(
  value: unknown,
  cores = coreCount(),
): number | null {
  const n =
    typeof value === "number"
      ? value
      : typeof value === "string" && /^\d+$/.test(value.trim())
        ? Number(value.trim())
        : Number.NaN;
  if (!Number.isInteger(n) || n < 1 || n > cores) return null;
  return n;
}

/**
 * GMAX_WORKER_THREADS wins, then `workerThreads` in ~/.gmax/config.json
 * (`gmax config --worker-threads`), then the computed default. The env var
 * keeps its old meaning (any positive whole number); a stored value outside
 * 1..cores is ignored. Only the default is constrained by the effective CPU
 * budget (or an injected budget); explicit settings do not bypass file admission.
 */
export function resolveWorkerThreads(opts: {
  env?: string;
  configValue?: unknown;
  cores?: number;
  cpuBudget?: number;
}): WorkerThreadsSetting {
  const cores = opts.cores ?? coreCount();
  const fromEnv = Number.parseInt(opts.env ?? "", 10);
  if (Number.isFinite(fromEnv) && fromEnv > 0) {
    return { value: fromEnv, source: "env" };
  }
  const fromConfig = parseWorkerThreads(opts.configValue, cores);
  if (fromConfig !== null) return { value: fromConfig, source: "config" };
  const budget = opts.cpuBudget ?? effectiveCpuCount();
  const available = Number.isFinite(budget)
    ? Math.min(cores, Math.max(1, Math.floor(budget)))
    : cores;
  return { value: defaultWorkerThreads(available), source: "default" };
}

function storedWorkerThreads(): unknown {
  try {
    const raw = fs.readFileSync(path.join(GLOBAL_ROOT, "config.json"), "utf-8");
    return (JSON.parse(raw) as { workerThreads?: unknown }).workerThreads;
  } catch {
    return undefined;
  }
}

/** Read once at load: a running daemon keeps the value it started with. */
export const WORKER_THREADS_SETTING: WorkerThreadsSetting =
  resolveWorkerThreads({
    env: process.env.GMAX_WORKER_THREADS,
    configValue: storedWorkerThreads(),
  });

export const CONFIG = {
  VECTOR_DIM: 384,
  COLBERT_DIM: 48,
  MAX_CHUNK_CHARS: 2000,
  MAX_CHUNK_LINES: 75,
  EMBED_BATCH_SIZE: 24,
  WORKER_THREADS: WORKER_THREADS_SETTING.value,
  QUERY_PREFIX: "",
  // Bump when the chunks a file produces change. A store stamped with an
  // older version migrates in place: the daemon re-embeds each file whose
  // MetaCache generation mark is older while search stays up. Must equal the
  // latest entry's `v` in CHUNKER_VERSION_HISTORY below.
  CHUNKER_VERSION: 7,
};

/**
 * Per-version record of what changed in the chunker and how much it matters to
 * an already-built index. `severity` drives tone: an "additive" change only
 * adds new metadata (older indexes under-cover but aren't wrong), while a
 * "breaking" change means older indexes carry incorrect metadata until a
 * reindex. The `note` is shown verbatim to the user for the versions their
 * index is missing. CONFIG.CHUNKER_VERSION must equal the highest `v` here.
 */
export const CHUNKER_VERSION_HISTORY: ReadonlyArray<{
  v: number;
  severity: "additive" | "breaking";
  note: string;
}> = [
  {
    v: 2,
    severity: "breaking",
    note: "sub-chunk symbol scoping; graph overcounted callers before this.",
  },
  {
    v: 3,
    severity: "additive",
    note: "type-position edges; dead/trace miss type-only callers until reindex.",
  },
  {
    v: 4,
    severity: "additive",
    note: "member-call edges recorded separately (obj.method()); substrate for receiver-aware call resolution, no query effect until reindex.",
  },
  {
    v: 5,
    severity: "additive",
    note: "decorated TS/TSX classes expose method chunks and symbols, including method decorators; reindex to recover missing methods.",
  },
  {
    v: 6,
    severity: "additive",
    note: "chunk boundaries follow headings, blank lines and line content, so an edit re-embeds only nearby chunks; until a reindex, the first edit to each file re-embeds all of it.",
  },
  {
    v: 7,
    severity: "breaking",
    note: "Swift parses with tree-sitter-swift 0.7.4 and every parse in a long-lived process matches a first parse; U+FEFF and U+0085 split as the model's tokenizer splits them; Rust type references omit a chunk's own generic parameters and Scala files with XML literals parse. Every file re-embeds once during the in-place migration.",
  },
];

export interface ChunkerGap {
  /** The version the index was last built with (1 if never stamped). */
  fromVersion: number;
  /** The current chunker version it should be at. */
  toVersion: number;
  /** "breaking" if any missed version was breaking, else "additive". */
  severity: "additive" | "breaking";
  /** User-facing notes for every version the index is missing. */
  notes: string[];
}

/**
 * Describe the gap between an index's stamped chunker version and the current
 * one, or null when the index is already current. Shared by `gmax doctor` and
 * the query-time staleness hint so both render the same severity + notes.
 */
export function describeChunkerGap(
  indexedVersion: number | undefined,
): ChunkerGap | null {
  const fromVersion = indexedVersion ?? 1;
  if (fromVersion >= CONFIG.CHUNKER_VERSION) return null;
  const missed = CHUNKER_VERSION_HISTORY.filter(
    (h) => h.v > fromVersion && h.v <= CONFIG.CHUNKER_VERSION,
  );
  const severity = missed.some((h) => h.severity === "breaking")
    ? "breaking"
    : "additive";
  return {
    fromVersion,
    toVersion: CONFIG.CHUNKER_VERSION,
    severity,
    notes: missed.map((h) => h.note),
  };
}

/** A built index's embedding identity — the model tier and vector width its
 * vectors were produced with. Sourced from `ProjectEntry.{modelTier,vectorDim}`
 * (registry) or `IndexConfig`. Fields are optional so partial/legacy records
 * fall back to the tier's canonical dim (or CONFIG.VECTOR_DIM). */
export interface EmbeddingIdentity {
  modelTier?: string;
  vectorDim?: number;
}

export interface EmbeddingGap {
  /** Model tier the index was built with. */
  fromModel: string;
  /** Model tier the current global config would build with. */
  toModel: string;
  /** Vector width of the stored index. */
  fromDim: number;
  /** Vector width the current config produces. */
  toDim: number;
  /** True when the width differs — stored vectors and a fresh query embedding
   * are structurally incompatible (the shared LanceDB table silently pads or
   * truncates to its fixed width, so scores are garbage). */
  dimChanged: boolean;
  /** "breaking" when the dim changed (search invalid until re-embed); "additive"
   * for a same-width model swap (search still runs, just mixed-model quality). */
  severity: "additive" | "breaking";
}

/**
 * Describe the gap between an index's stored embedding identity (model tier +
 * vector dim) and the current global config, or null when they already agree.
 *
 * A dimension change is `breaking`: vectors of differing widths cannot be
 * compared, and the single fixed-dim `chunks` table silently pads/truncates a
 * mismatched query embedding, yielding meaningless scores. A same-width model
 * swap is `additive`: the stored vectors are a different model's output but the
 * same width, so search keeps working with mixed-model quality until a re-embed.
 *
 * Mirrors describeChunkerGap so `gmax doctor` and the query-time hint render the
 * same severity. Pure over MODEL_TIERS — callers pass the current identity (read
 * from the global config) so this module stays free of config I/O.
 */
export function describeEmbeddingGap(
  stored: EmbeddingIdentity,
  current: EmbeddingIdentity,
): EmbeddingGap | null {
  const fromModel = stored.modelTier ?? DEFAULT_MODEL_TIER;
  const toModel = current.modelTier ?? DEFAULT_MODEL_TIER;
  const fromDim =
    stored.vectorDim ?? MODEL_TIERS[fromModel]?.vectorDim ?? CONFIG.VECTOR_DIM;
  const toDim =
    current.vectorDim ?? MODEL_TIERS[toModel]?.vectorDim ?? CONFIG.VECTOR_DIM;

  const dimChanged = fromDim !== toDim;
  const modelChanged = fromModel !== toModel;
  if (!dimChanged && !modelChanged) return null;

  return {
    fromModel,
    toModel,
    fromDim,
    toDim,
    dimChanged,
    severity: dimChanged ? "breaking" : "additive",
  };
}

/**
 * The single sanctioned recovery for a physical table-width mismatch. The shared
 * `chunks` table is fixed-width at creation, so a tier/dim change strands it at
 * the old width and every write throws. A per-project `gmax index --reset` only
 * deletes rows — it can't change the shared table's width — so the real fix is a
 * global drop-and-rebuild. doctor, the insertBatch failure, and the staleness
 * hint all point here so the guidance never contradicts itself.
 */
export const REBUILD_COMMAND = "gmax repair --rebuild";

export interface SchemaDimGap {
  /** Physical width of the `vector` column in the on-disk `chunks` table. */
  tableDim: number;
  /** Vector width the current global config produces. */
  configDim: number;
}

/**
 * Describe the gap between the LanceDB table's PHYSICAL `vector` width and the
 * width the current global config would produce, or null when they agree (or no
 * table exists yet). This is distinct from {@link describeEmbeddingGap}: that one
 * compares the project REGISTRY's recorded `{modelTier, vectorDim}` to config
 * (logical drift, fixable per project), while this compares the actual on-disk
 * table schema to config (physical drift — every write throws until a global
 * rebuild). A table can match the registry yet still be physically stranded, so
 * doctor reports both independently.
 */
export function describeSchemaDimGap(
  tableDim: number | null | undefined,
  configDim: number,
): SchemaDimGap | null {
  if (tableDim == null) return null; // no table on disk yet — nothing to compare
  if (tableDim === configDim) return null;
  return { tableDim, configDim };
}

/** Stable, tab-delimited doctor `--agent` row for a physical schema-dim
 * mismatch. Kept here (pure) so the wire format is testable without running the
 * full doctor command. */
export function schemaDimAgentRow(gap: SchemaDimGap): string {
  return [
    "schema_dim_mismatch",
    `table_dim=${gap.tableDim}`,
    `current_dim=${gap.configDim}`,
    `fix=${REBUILD_COMMAND}`,
  ].join("\t");
}

export const WORKER_TIMEOUT_MS = Number.parseInt(
  process.env.GMAX_WORKER_TIMEOUT_MS || "60000",
  10,
);

export const WORKER_BOOT_TIMEOUT_MS = Number.parseInt(
  process.env.GMAX_WORKER_BOOT_TIMEOUT_MS || "300000",
  10,
);

export const MAX_WORKER_MEMORY_MB = (() => {
  const fromEnv = Number.parseInt(
    process.env.GMAX_MAX_WORKER_MEMORY_MB ?? "",
    10,
  );
  if (Number.isFinite(fromEnv) && fromEnv > 0) return fromEnv;
  const HARD_CEILING = 4096; // 4GB max per worker regardless of system RAM
  return Math.min(
    HARD_CEILING,
    Math.max(2048, Math.floor((os.totalmem() / 1024 / 1024) * 0.5)),
  );
})();

export const PATHS = {
  globalRoot: GLOBAL_ROOT,
  sharedRoot: SHARED_ROOT,
  storesFile: path.join(SHARED_ROOT, "stores.json"),
  models: path.join(SHARED_ROOT, "models"),
  grammars: path.join(SHARED_ROOT, "grammars"),
  // HF cache for the MLX embed server, pinned to internal disk so the server
  // survives an unmounted external volume behind the user's HF_HOME.
  hfDir: path.join(SHARED_ROOT, "hf"),
  logsDir: path.join(GLOBAL_ROOT, "logs"),
  daemonSocket: path.join(GLOBAL_ROOT, "daemon.sock"),
  daemonPidFile: path.join(GLOBAL_ROOT, "daemon.pid"),
  daemonLockFile: path.join(GLOBAL_ROOT, "daemon.lock"),
  watchLeasesFile: path.join(GLOBAL_ROOT, "watch-leases.json"),
  // Written by a daemon while it is gracefully shutting down (draining workers,
  // closing LanceDB). A successor's killStaleProcesses() respects this so it
  // never SIGKILLs a peer mid-cleanup once the peer has already dropped its
  // socket/PID/lock liveness markers.
  daemonDrainingFile: path.join(GLOBAL_ROOT, "daemon.draining"),
  // Kill switch for implicit daemon auto-start (see lib/utils/autostart.ts).
  // Its presence stops hooks and CLI commands from reviving a quarantined
  // daemon; explicit `gmax watch --daemon` still works.
  autostartDisabledFile: path.join(GLOBAL_ROOT, "autostart-disabled"),
  // Centralized index storage — one database for all indexed directories
  lancedbDir: path.join(GLOBAL_ROOT, "lancedb"),
  cacheDir: path.join(GLOBAL_ROOT, "cache"),
  lmdbPath: path.join(GLOBAL_ROOT, "cache", "meta.lmdb"),
  configPath: path.join(GLOBAL_ROOT, "config.json"),
  lockDir: GLOBAL_ROOT,
  // LLM server (llama-server)
  llmPidFile: path.join(GLOBAL_ROOT, "llm-server.pid"),
  llmLogFile: path.join(GLOBAL_ROOT, "logs", "llm-server.log"),
};

export const MAX_FILE_SIZE_BYTES = 1024 * 1024 * 2; // 2MB limit for indexing

// Disk pressure thresholds — writes are suspended below critical, compaction limited below low
export const DISK_CRITICAL_BYTES = (() => {
  const gb = Number.parseFloat(process.env.GMAX_DISK_CRITICAL_GB ?? "5");
  return (Number.isFinite(gb) && gb > 0 ? gb : 5) * 1024 * 1024 * 1024;
})();

export const DISK_LOW_BYTES = (() => {
  const gb = Number.parseFloat(process.env.GMAX_DISK_LOW_GB ?? "20");
  return (Number.isFinite(gb) && gb > 0 ? gb : 20) * 1024 * 1024 * 1024;
})();

// Trigger compaction when small (uncompacted) fragment count exceeds this.
//
// Deliberately high. Lance's optimize() merges the *whole* table into ~2
// fragments regardless of how many small ones it absorbs, so a compaction costs
// the same full-table rewrite at 51 fragments as at 400 — the threshold only
// decides how far that fixed cost is amortized. At 50 it was amortized as little
// as possible: on a continuously-watched project this fired every ~15-25min and
// rewrote ~10-14GB each time, measured at 40 compactions / 586GB over 26h.
//
// Fragmentation also does not cost what you would expect. With ANN off (the
// default), vector search is a brute-force scan that Lance parallelizes across
// fragments, so compacting to 2 fragments collapses it to 2-way parallelism.
// Interleaved benchmark, 395k rows / 384d, 96 samples per config:
//
//   fragments |   2   |  50  | 200  | 800
//   vector p50| 165.6 | 73.4 | 61.6 | 66.8   (ms)
//
// Flat from 50-800; 2 is 2.5x slower. So raising this wins on writes *and*
// latency. 400 sits inside the measured range with margin at both ends.
// Caveat: measured on the no-ANN path — revisit if GMAX_ANN=1 becomes default,
// since an ANN index partitions independently of fragments.
export const FRAGMENT_COMPACT_THRESHOLD = 400;

// Version count that counts as anomalous rather than normal accumulation.
// Versions pile up with writes and are pruned by compaction, so this has to
// track FRAGMENT_COMPACT_THRESHOLD: historically ~160 versions accumulated per
// 52 fragments (~3 per fragment), so 400 fragments implies ~1200 versions
// between compactions as ordinary steady state. A threshold below that would
// fire on every healthy store — and make `doctor --fix` force the whole-table
// rewrite that the fragment threshold exists to avoid.
export const VERSION_PRUNE_THRESHOLD = 2000;

// Age past which a Lance `.tmp*` scratch file in a `*.lance/data` directory is
// considered abandoned rather than in flight. Lance writes a new fragment to a
// dot-prefixed temp file and renames it on success, so a killed optimize leaves
// the temp behind forever: it is in no manifest, so `optimize({deleteUnverified})`
// never collects it, and the dot prefix hides it from a plain `ls`. Three such
// files (7.3 GB, up to 2.5 months old) were what kept this store pinned at a 2.1x
// disk/logical ratio that repeated optimize passes could not move.
//
// The age gate is the whole safety argument: an in-flight write keeps bumping its
// temp file's mtime, so anything this stale has no writer, and deleting it is safe
// without knowing how many processes are on the store. Observed optimize runs on a
// 325k-row store peak at ~1.4 min, so an hour is ~40x the worst case seen.
export const STALE_TEMP_FILE_AGE_MS = 60 * 60 * 1000;

// Extensions we consider for indexing to avoid binary noise and improve relevance.
export const INDEXABLE_EXTENSIONS: Set<string> = new Set([
  ".ts",
  ".tsx",
  ".js",
  ".jsx",
  ".mjs",
  ".cjs",
  ".py",
  ".go",
  ".rs",
  ".java",
  ".c",
  ".cpp",
  ".cc",
  ".cxx",
  ".h",
  ".hpp",
  ".rb",
  ".php",
  ".cs",
  ".swift",
  ".kt",
  ".kts",
  ".scala",
  ".sc",
  ".lua",
  ".sh",
  ".sql",
  ".html",
  ".css",
  ".dart",
  ".el",
  ".clj",
  ".ex",
  ".exs",
  ".m",
  ".mm",
  ".f90",
  ".f95",
  ".json",
  ".yaml",
  ".yml",
  ".toml",
  ".xml",
  ".md",
  ".mdx",

  ".gitignore",
  ".dockerfile",
  "dockerfile",
  "makefile",
]);
