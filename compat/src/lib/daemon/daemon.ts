import { assertOrdinaryStore } from "../utils/store-policy";
import * as fs from "node:fs";
import * as net from "node:net";
import * as path from "node:path";
import lockfile from "proper-lockfile";
import { CONFIG, PATHS } from "../../config";
import type { ProjectBatchProcessor } from "../index/batch-processor";
import {
  compareEmbeddingGeneration,
  type EmbeddingGenerationConfig,
  resolveEmbeddingGeneration,
} from "../index/embedding-generation";
import {
  migrationTarget,
  type ProjectEmbeddingStatus,
  projectEmbeddingStatus,
} from "../index/embedding-status";
import { privateRootBlocked, PRIVATE_REFUSAL } from "../index/private-root";
import { ensureGrammars } from "../index/grammar-loader";
import { type GlobalConfig, readGlobalConfig } from "../index/index-config";
import type { InitialSyncResult } from "../index/sync-helpers";
import { generateSummaries, initialSync } from "../index/syncer";
import { LlmServer } from "../llm/server";
import type { IndexState } from "../output/index-state-footer";
import type { Searcher } from "../search/searcher";
import {
  BoundedMaintenanceFailure,
  type BoundedOperation,
  boundedMaintenanceReceiptState,
  boundedMaintenanceUnavailable,
} from "../store/bounded-maintenance";
import { prepareBoundedMaintenanceRuntime } from "../store/bounded-runtime";
import {
  type CompactionResult,
  skippedCompaction,
} from "../store/compaction-result";
import {
  assertStoreMutationAllowed,
  FULL_TABLE_MAINTENANCE_DISABLED_REASON,
  fullTableMaintenanceDisabled,
} from "../store/maintenance-policy";
import { MetaCache } from "../store/meta-cache";
import { StoreLease, StoreLeaseTimeoutError } from "../store/store-lease";
import {
  assessTornStore,
  describeRepairFailure,
  reconcileMetaWithTable,
  repairTornStore,
} from "../store/torn-store";
import { VectorDB } from "../store/vector-db";
import {
  prepareVersionCleanup,
  type VersionCleanupResult,
} from "../store/version-cleanup";
import { AsyncSemaphore } from "../utils/async-semaphore";
import { daemonStartDeniedReason } from "../utils/autostart";
import { isGitWorktreeRoot, WORKTREE_REFUSAL } from "../utils/blocked-roots";
import {
  clearDrainingMarker,
  writeDrainingMarker,
} from "../utils/daemon-client";
import { spawnDaemon } from "../utils/daemon-launcher";
import { hostGuardPolicy } from "../utils/host-guard-policy";
import {
  type HostResourceSnapshot,
  sampleHostResources,
} from "../utils/host-resource";
import {
  formatPressureProbe,
  formatZoneUsage,
  probeKernelZoneUsage,
  probeMemoryPressure,
} from "../utils/kernel-zone";
import { KeyedMutex } from "../utils/keyed-mutex";
import { rotateLogFds } from "../utils/log-rotate";
import { debug as dbg, log as dlog } from "../utils/logger";
import {
  OperationBusyError,
  OperationClosedError,
  OperationCoordinator,
} from "../utils/operation-coordinator";
import {
  type PressureProbes,
  probeStopDiagnostics,
  type SafetyStopAction,
  type SafetyStopDiagnostics,
} from "../utils/pressure-diagnostics";
import { readFootprintMb } from "../utils/process-footprint";
import {
  completeProjectRebuild,
  getProject,
  hasUnfinishedProjectRebuild,
  listProjects,
  markProjectRebuildDropping,
  ProjectRegistryConflictError,
  registerProject,
  reserveProjectsForRebuild,
  restoreProjectsAfterRebuild,
  shouldResumeIndexing,
  stampProjectFullSync,
} from "../utils/project-registry";
import { withQueryTimeout } from "../utils/query-timeout";
import {
  ResourceAdmissionError,
  resourceBudget,
} from "../utils/resource-budget";
import {
  buildResourceSnapshot,
  type ResourceSnapshot,
} from "../utils/resource-snapshot";
import { describeRoot } from "../utils/root-availability";
import { latchSafetyStop } from "../utils/safety-latch";
import {
  SERVICE_RECYCLE_EXIT_CODE,
  systemdServiceUnit,
} from "../utils/service-unit";
import {
  heartbeat,
  listWatchers,
  registerDaemon,
  unregisterDaemon,
  unregisterWatcherByRoot,
} from "../utils/watcher-store";
import {
  destroyWorkerPool,
  isWorkerPoolInitialized,
  WorkerPool,
} from "../workers/pool";
import {
  backgroundEmbeddingClient,
  readBackgroundEmbeddingConfig,
} from "../workers/remote-embedding/client";
import { handleDocumentSearch } from "./document-search-handler";
import { EmbeddingMigrations } from "./embedding-migration";
import {
  handleCommand,
  startHeartbeat,
  writeDone,
  writeProgress,
} from "./ipc-handler";
import { MlxServerManager } from "./mlx-server-manager";
import {
  DaemonPausedError,
  isPausedRead,
  PAUSED_CACHE_OPTIONS,
  PAUSED_QUERY_TIMEOUT_MS,
  searchPausedIndex,
} from "./paused-reads";
import { ProcessManager } from "./process-manager";
import { getReadVerb, isHeavyReadVerb, registerGraphVerbs } from "./read-verbs";
import { registerRowsVerbs, type StoreReadDeps } from "./rows-handler";
import {
  type DaemonSearchPayload,
  type DaemonSearchResult,
  handleDaemonSearch,
} from "./search-handler";
import { registerVectorVerbs } from "./vector-handler";
import {
  DEFAULT_LEASE_TTL_MS,
  type LeaseRequest,
  type WatchLease,
  WatchLeases,
} from "./watch-leases";
import { WatcherManager } from "./watcher-manager";

// 30 min was too aggressive — every shutdown is a chance for races, FSEvents
// drops, and orphan MLX cleanup. 4 hours keeps the daemon resident through a
// normal workday while still freeing resources overnight. Override with
// GMAX_DAEMON_IDLE_TIMEOUT_MS=<ms>; set to 0 (or negative) to disable.
// Grace period for admitted operations to settle during shutdown. See
// drainOperationsBounded. Env override exists for tests and for a user who
// would rather wait on a slow-but-progressing operation.
const SHUTDOWN_DRAIN_TIMEOUT_MS = Number(
  process.env.GMAX_SHUTDOWN_DRAIN_TIMEOUT_MS ?? 30_000,
);

/** Waits for `work` up to the shutdown drain limit; false when it did not settle. */
async function settlesWithinDrainLimit(
  work: Promise<unknown>,
): Promise<boolean> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<false>((resolve) => {
    timer = setTimeout(() => resolve(false), SHUTDOWN_DRAIN_TIMEOUT_MS);
    timer.unref();
  });
  try {
    return await Promise.race([
      work.then(
        () => true,
        () => true,
      ),
      timeout,
    ]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

const DEFAULT_IDLE_TIMEOUT_MS = 4 * 60 * 60 * 1000;
const IDLE_TIMEOUT_MS = (() => {
  const raw = process.env.GMAX_DAEMON_IDLE_TIMEOUT_MS;
  if (raw == null) return DEFAULT_IDLE_TIMEOUT_MS;
  const parsed = Number(raw);
  if (!Number.isFinite(parsed)) return DEFAULT_IDLE_TIMEOUT_MS;
  return parsed; // <= 0 disables the idle check below
})();
const HEARTBEAT_INTERVAL_MS = 60 * 1000;

// Escape hatch for the pre-lease behavior: watch every indexed project for the
// daemon's whole life. See WatchLeases for why that is no longer the default.
const WATCH_ALL = process.env.GMAX_WATCH_ALL === "1";

// Self-recycle. Under continuous load (a busy monorepo) the idle timeout never
// fires, so a long-lived daemon never gets a fresh start. The 24h age trigger
// is the primary hygiene mechanism. The RSS trigger is a backstop for a genuine
// runaway only: the daemon's memory is dominated by LanceDB working set, which
// legitimately spikes to ~1.7 GB during compaction (then frees) on a ~250k-chunk
// store, so the ceiling sits well above that to avoid recycling on normal
// spikes. The maintenance-active guard in maybeRecycle() also defers during
// compaction. Either ceiling <= 0 disables that trigger.
const envNum = (name: string, fallback: number): number => {
  const raw = process.env[name];
  if (raw == null) return fallback;
  const parsed = Number(raw);
  return Number.isFinite(parsed) ? parsed : fallback;
};
const MAX_LIFETIME_MS = envNum(
  "GMAX_DAEMON_MAX_LIFETIME_MS",
  24 * 60 * 60 * 1000,
);
// Compared against the physical footprint (compressed + swapped included), not
// RSS — see readFootprintMb. The env name is kept for existing overrides.
const RSS_WATERMARK_MB = envNum("GMAX_DAEMON_RSS_WATERMARK_MB", 2560);
const FOOTPRINT_RECYCLE_MIN_AGE_MS = 30 * 60 * 1000;
const RECYCLE_FORCE_AFTER_MS = envNum(
  "GMAX_DAEMON_RECYCLE_FORCE_AFTER_MS",
  60 * 60 * 1000,
);

interface DaemonResourceGeneration {
  readonly id: number;
  readonly config: GlobalConfig;
  readonly embedding: Readonly<EmbeddingGenerationConfig>;
  readonly vectorDb: VectorDB;
  readonly workerPool: WorkerPool;
  readonly mlx: "owned" | "adopted" | "cpu";
}

const BULK_INDEX_OPERATIONS = [
  "add-project",
  "ensure-project",
  "index-project",
  "index-pending",
];
// Maintenance also waits out a one-time FTS build: it can run for minutes, and
// entering an exclusive window behind it would hold every watcher paused.
const MAINTENANCE_DEFERRING_OPERATIONS = [
  ...BULK_INDEX_OPERATIONS,
  "fts-build",
];
// Leave time for maintenance within its existing admission/operation deadlines.
const WATCHER_MAINTENANCE_GRACE_MS = 30_000;

const BOUNDED_OPERATIONS: readonly BoundedOperation[] = [
  "cleanup",
  "index-refresh",
  "row-relocation",
  "orphan-reclamation",
];

function busyRetryDelay(ms: number, signal?: AbortSignal): Promise<void> {
  signal?.throwIfAborted();
  return new Promise((resolve, reject) => {
    const abort = () => {
      clearTimeout(timer);
      reject(signal?.reason);
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", abort);
      resolve();
    }, ms);
    signal?.addEventListener("abort", abort, { once: true });
  });
}

/** 10 minutes after a first refusal, then 1 h doubling to 24 h. */
function boundedRefusalBackoffMs(count: number): number {
  if (count < 2) return 10 * 60_000;
  return Math.min(24, 2 ** (count - 2)) * 3_600_000;
}

export class Daemon {
  private readonly processors = new Map<string, ProjectBatchProcessor>();
  private lastResourceSnapshot: ResourceSnapshot | null = null;
  private readonly searchers = new Map<string, Searcher>();
  private vectorDb: VectorDB | null = null;
  private activeConfig: GlobalConfig | null = null;
  private activeGeneration: Readonly<EmbeddingGenerationConfig> | null = null;
  private workerPool: WorkerPool | null = null;
  private resources: Readonly<DaemonResourceGeneration> | null = null;
  private nextResourceGenerationId = 1;
  private metaCache: MetaCache | null = null;
  private server: net.Server | null = null;
  private readonly connections = new Set<net.Socket>();
  private releaseLock: (() => Promise<void>) | null = null;
  // Acquiring the home lock grants control-state cleanup ownership. A refused
  // start owns nothing; keep this grant through the resource drain after release.
  private ownsControlState = false;
  private lastActivity = Date.now();
  private readonly startTime = Date.now();
  private heartbeatInterval: ReturnType<typeof setInterval> | null = null;
  private idleInterval: ReturnType<typeof setInterval> | null = null;
  private cleanupInterval: ReturnType<typeof setInterval> | null = null;
  private cleanupPromise: Promise<CompactionResult> | null = null;
  private boundedCleanupPromise: Promise<CompactionResult> | null = null;
  private boundedCleanupInterval: ReturnType<typeof setInterval> | null = null;
  private lastBoundedCleanupAttempt = 0;
  private lastBoundedCleanupOutcome:
    | (CompactionResult & {
        recoveryPending?: boolean;
        operation?: BoundedOperation;
      })
    | null = null;
  /** Refusals in a row per native operation; "attempt" holds refusals that
   * named no operation. */
  private boundedCleanupRefusals = new Map<
    BoundedOperation | "attempt",
    { reason: string; count: number; at: number }
  >();
  private lastCleanupAttempt = 0;
  private cleanupRetrySoon = false;
  private cleanupFailures = 0;
  private heartbeatTick = 0;
  private shuttingDown = false;
  private recycling = false;
  private recycleDueSinceMs: number | null = null;
  private recycleReason = "";
  // A systemd unit holds this host's CPU limits; a successor spawned from here
  // would die with the unit's cgroup, so the unit restarts the daemon instead.
  private readonly serviceUnit = systemdServiceUnit(process.pid);
  private lastRecycleDeferLogMs = 0;
  // False until LanceDB + MetaCache are open. The socket starts listening early
  // (so liveness probes succeed during slow init), so commands that need those
  // resources must be gated on this to avoid hitting null stores mid-startup.
  private ready = false;
  private pausedReason: string | null = null;
  private lastHostResources: HostResourceSnapshot | null = null;
  private pausePromise: Promise<void> | null = null;
  private readonly pausedReadGate = new AsyncSemaphore(1);
  private readonly processManager = new ProcessManager({
    getShuttingDown: () => this.shuttingDown,
    getWorkerPids: () => this.workerPool?.getWorkerPids(),
  });
  private readonly mlxServerManager = new MlxServerManager({
    getShuttingDown: () => this.shuttingDown,
    assertExpansionAdmission: () =>
      this.assertHeavyOperationAdmission("mlx-start"),
  });
  private readonly embeddingMigrations = new EmbeddingMigrations({
    metaCache: () => this.metaCache,
    generation: () => this.activeGeneration,
    chunkerVersion: CONFIG.CHUNKER_VERSION,
    idle: (root) => {
      const progress = this.processors.get(root)?.progress;
      return (
        !progress?.processing &&
        (progress?.pendingFiles ?? 0) === 0 &&
        !this.watcherManager.health(root).catchupRunning
      );
    },
    failed: (root) => this.watcherManager.failedPaths(root),
    log: (message) => console.log(`[daemon] ${message}`),
  });
  private readonly watcherManager = new WatcherManager({
    processors: this.processors,
    getVectorDb: () => this.vectorDb,
    getMetaCache: () => this.metaCache,
    getWorkerPool: () => this.workerPool,
    getShuttingDown: () => this.shuttingDown,
    touchActivity: () => {
      this.lastActivity = Date.now();
    },
    onWorkSettled: (root) => this.embeddingMigrations.schedule(root),
    evictSearcher: (root) => {
      this.searchers.delete(root);
    },
    runProjectOperation: (root, name, signal, fn) => {
      // A filesystem walk can take minutes. Keep it lifecycle-tracked and
      // admitted, but let live batches hold the project's write lock while
      // the scan yields. Project removal/reindex quiesces the watcher first.
      if (name === "watch-catchup")
        return this.runSharedOperation(name, signal, fn);
      if (name === "watch-batch") return this.runWatchBatch(root, signal, fn);
      return this.withProjectLock(root, signal, () =>
        this.runSharedOperation(name, signal, fn),
      );
    },
  });
  private readonly projectMutex = new KeyedMutex();
  // Tests construct daemons against the real HOME; keep their leases in memory.
  private readonly watchLeases = new WatchLeases(
    process.env.VITEST ? null : PATHS.watchLeasesFile,
  );
  private readonly operations = new OperationCoordinator();
  private shutdownPromise: Promise<void> | null = null;
  /** The shutdown step in progress, named by the signal backstop if it fires. */
  shutdownStage: string | null = null;
  // Full-index progress per root while initialSync runs (--reset / initial
  // index). Presence = a full index is in flight; value drives the partial-
  // result pending count (Phase 6). Cleared in the indexProject finally.
  private readonly indexProgress = new Map<
    string,
    { processed: number; total: number }
  >();
  private readonly shutdownAbortControllers = new Set<AbortController>();
  private readonly pendingIndexRetryTimers = new Map<
    string,
    ReturnType<typeof setTimeout>
  >();
  private readonly pendingIndexRetryCounts = new Map<string, number>();
  private llmServer: LlmServer | null = null;
  /** A bad chat setting: chat is off with this error; search and indexing run. */
  private llmConfigError: string | null = null;

  private assertStartupActive(): void {
    if (this.shuttingDown) throw new OperationClosedError();
  }

  private createWorkerPool(
    generation: Readonly<EmbeddingGenerationConfig>,
    embedMode: "cpu" | "gpu",
  ): WorkerPool {
    return new WorkerPool(generation, embedMode);
  }

  private createVectorDb(vectorDim: number, lease?: StoreLease): VectorDB {
    const db = new VectorDB(PATHS.lancedbDir, vectorDim, lease, {
      onStoreDamage: (error) => this.handleStoreDamage(error),
    });
    // The daemon owns the store, so it is the one process allowed to create or
    // rebuild the shared FTS index. Readers adopt it; see VectorDB.adoptFTSIndex.
    db.markIndexOwner();
    return db;
  }

  private mlxMode(config: GlobalConfig): "owned" | "adopted" | "cpu" {
    if (config.embedMode !== "gpu") return "cpu";
    const state = this.mlxServerManager.getStatus().state;
    return state === "owned-ready"
      ? "owned"
      : state === "adopted-ready"
        ? "adopted"
        : "cpu";
  }

  private publishResourceGeneration(
    config: GlobalConfig,
    embedding: Readonly<EmbeddingGenerationConfig>,
    vectorDb: VectorDB,
    workerPool: WorkerPool,
    mlx: "owned" | "adopted" | "cpu",
  ): Readonly<DaemonResourceGeneration> {
    const resources = Object.freeze({
      id: this.nextResourceGenerationId++,
      config: Object.freeze({ ...config }),
      embedding,
      vectorDb,
      workerPool,
      mlx,
    });
    this.activeConfig = resources.config;
    this.activeGeneration = resources.embedding;
    this.vectorDb = resources.vectorDb;
    this.workerPool = resources.workerPool;
    this.resources = resources;
    return resources;
  }

  private assertStandaloneWatchersStopped(): void {
    if (this.pausedReason === null) {
      const existing = listWatchers({ includeStale: true }).filter(
        (watcher) => {
          if (!Number.isSafeInteger(watcher.pid) || watcher.pid <= 0)
            return true;
          try {
            process.kill(watcher.pid, 0);
            return true;
          } catch (error) {
            // A stale heartbeat cannot establish process death. Unknown owners
            // and recycled PIDs block takeover; only ESRCH establishes absence.
            return (error as NodeJS.ErrnoException).code !== "ESRCH";
          }
        },
      );
      if (existing.length > 0) {
        const pids = existing.map((watcher) => watcher.pid).join(", ");
        throw new Error(
          `Standalone watchers are still registered (PIDs: ${pids}); startup refused. Stop the owned watchers explicitly before starting the daemon.`,
        );
      }
    }
  }

  async start(options: { readOnly?: boolean } = {}): Promise<void> {
    assertOrdinaryStore(PATHS.globalRoot);
    assertOrdinaryStore(path.join(PATHS.lancedbDir, "chunks.lance"));
    assertOrdinaryStore(PATHS.cacheDir);
    const denied = daemonStartDeniedReason();
    if (denied !== null && !options.readOnly)
      throw new Error(`gmax: ${denied}; preserving containment`);
    // Explicit read-only startup preserves every marker and opens no models.
    const pressure = this.hostPressureDeniedReason("startup");
    if (pressure?.critical) {
      latchSafetyStop(pressure.reason, undefined, pressure.diagnostics);
      throw new Error(`gmax: ${pressure.reason}; startup safety stop`);
    }
    if (options.readOnly || pressure !== null) {
      this.pausedReason =
        denied ?? pressure?.reason ?? "read-only service requested";
    }
    process.title = "gmax-daemon";
    console.log(`[daemon] Host guard policy: ${hostGuardPolicy()}`);
    if (this.pausedReason === null) {
      try {
        this.lastHostResources = resourceBudget.check();
      } catch (error) {
        if (error instanceof ResourceAdmissionError && error.critical)
          throw error;
        this.pausedReason =
          error instanceof Error
            ? error.message
            : "aggregate resource admission unavailable";
      }
    }

    // Read verbs register here rather than at read-verbs.ts module scope: the
    // registry is asserted on exactly in tests/ipc-read-verbs.test.ts, and a
    // module-scope registration would make it non-empty on import. Register
    // before the socket server starts (step 2) so no client can race in and
    // get "unknown command" for a verb this daemon does support. Idempotent:
    // re-registering replaces by name.
    registerGraphVerbs();
    registerRowsVerbs();
    registerVectorVerbs();

    // Preflight before publishing a socket/PID or opening shared resources.
    // Process names and registry PIDs never authorize automatic termination.
    await this.processManager.assertStartupAvailable();
    this.assertStandaloneWatchersStopped();
    this.assertStartupActive();

    // 1. Acquire exclusive lock — kernel-enforced, atomic, auto-released on death
    const ipcHome = path.dirname(PATHS.daemonLockFile);
    fs.mkdirSync(ipcHome, { recursive: true, mode: 0o700 });
    // IPC is local and private to this account, including an existing home.
    fs.chmodSync(ipcHome, 0o700);
    fs.writeFileSync(PATHS.daemonLockFile, "", { flag: "a" }); // ensure file exists
    dbg("daemon", "acquiring lock...");
    try {
      this.releaseLock = await lockfile.lock(PATHS.daemonLockFile, {
        retries: 0,
        stale: 120_000,
        onCompromised: () => {
          // A replacement may now own the home. Close our own resources without
          // publishing or deleting its control state.
          this.ownsControlState = false;
          console.error(
            "[daemon] Lock compromised — another daemon took over. Shutting down.",
          );
          // Force exit after timeout — shutdown() is async and may not fully
          // clear event loop references, leaving zombie daemon processes.
          setTimeout(() => process.exit(1), 10_000).unref();
          this.shutdown().finally(() => process.exit(0));
        },
      });
      // The previous owner releases its lock before finishing its resource
      // drain. State may have appeared while lock acquisition was pending.
      // Recheck under the lock before granting cleanup or publishing anything.
      await this.processManager.assertStartupAvailable();
      this.assertStandaloneWatchersStopped();
      this.assertStartupActive();
      this.ownsControlState = true;
      dbg("daemon", "lock acquired");
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ELOCKED") {
        console.error("[daemon] Another daemon is already running");
        process.exit(0);
      }
      throw err;
    }

    // 2. Stale socket cleanup + start socket server EARLY.
    // The socket must be listening before the PID file is written so that
    // other daemons checking isDaemonRunning() never see a PID for a process
    // that can't respond to pings. Without this, the slow initialization
    // steps below (LanceDB, MLX, project watchers) create a window where
    // new daemons kill this one as "unresponsive".
    try {
      fs.unlinkSync(PATHS.daemonSocket);
    } catch {}

    this.server = net.createServer((conn) => {
      dbg("daemon", "client connected");
      this.connections.add(conn);
      conn.once("close", () => this.connections.delete(conn));
      let buf = "";
      conn.on("data", (chunk) => {
        buf += chunk.toString();
        if (buf.length > 1_000_000) {
          conn.destroy();
          return;
        }
        const nl = buf.indexOf("\n");
        if (nl === -1) return;
        const line = buf.slice(0, nl);
        buf = buf.slice(nl + 1);
        let cmd: Record<string, unknown>;
        try {
          cmd = JSON.parse(line);
        } catch {
          conn.write(
            `${JSON.stringify({ ok: false, error: "invalid JSON" })}\n`,
          );
          conn.end();
          return;
        }
        handleCommand(this, cmd, conn).then((resp) => {
          // null means the handler is managing the connection (streaming)
          if (resp !== null) {
            conn.write(`${JSON.stringify(resp)}\n`);
            conn.end();
          }
        });
      });
      conn.on("error", () => {});
    });

    await new Promise<void>((resolve, reject) => {
      this.server!.on("error", (err) => {
        const code = (err as NodeJS.ErrnoException).code;
        if (code === "EADDRINUSE") {
          console.error("[daemon] Socket already in use");
          reject(err);
        } else if (code === "EOPNOTSUPP") {
          console.error("[daemon] Filesystem does not support Unix sockets");
          process.exitCode = 2;
          reject(err);
        } else {
          reject(err);
        }
      });
      this.server!.listen(PATHS.daemonSocket, () => {
        try {
          fs.chmodSync(PATHS.daemonSocket, 0o600);
          resolve();
        } catch (error) {
          this.server!.close();
          reject(error);
        }
      });
    });
    this.assertStartupActive();

    // 3. Write PID file AFTER socket is listening — ensures any process that
    // reads the PID can immediately ping this daemon and get a response.
    // Temp file and rename, so an interrupted start never leaves an empty marker.
    const pidTemp = `${PATHS.daemonPidFile}.tmp-${process.pid}`;
    fs.writeFileSync(pidTemp, String(process.pid));
    fs.renameSync(pidTemp, PATHS.daemonPidFile);

    // 5. Open shared resources
    try {
      if (this.pausedReason === null) {
        fs.mkdirSync(PATHS.cacheDir, { recursive: true });
        fs.mkdirSync(PATHS.lancedbDir, { recursive: true });
      }
      console.log(
        this.pausedReason === null
          ? "[daemon] Opening LanceDB:"
          : "[daemon] Preparing bounded retained-index reader:",
        PATHS.lancedbDir,
      );
      this.activeConfig = readGlobalConfig();
      this.activeGeneration = resolveEmbeddingGeneration(this.activeConfig);
      // Socket startup yields too. Registry evidence must be current at the
      // shared-resource admission boundary, not only before lock acquisition.
      this.assertStandaloneWatchersStopped();
      const rolledBack =
        this.pausedReason === null && (await this.repairTornStoreBeforeOpen());
      this.vectorDb = new VectorDB(
        PATHS.lancedbDir,
        this.activeGeneration.vectorDim,
        undefined,
        this.pausedReason === null
          ? { onStoreDamage: (error) => this.handleStoreDamage(error) }
          : PAUSED_CACHE_OPTIONS,
      );
      // A cached grammar older than its pin (an upgraded install) is replaced
      // before any worker loads it.
      if (this.pausedReason === null)
        await ensureGrammars((msg) => console.log(`[daemon] ${msg}`), {
          silent: true,
        });
      await this.recoverBoundedMaintenanceBeforeWriters();
      this.assertStartupActive();
      this.assertStandaloneWatchersStopped();
      if (this.pausedReason === null) {
        this.vectorDb.markIndexOwner();
        try {
          this.workerPool = this.createWorkerPool(
            this.activeGeneration,
            this.activeConfig.embedMode,
          );
        } catch (error) {
          const freshPressure = this.hostPressureDeniedReason();
          if (freshPressure?.critical) throw error;
          if (
            freshPressure === null &&
            !(error instanceof ResourceAdmissionError) &&
            (error as { code?: string })?.code !== "HOST_SAFETY"
          )
            throw error;
          this.pauseWork(freshPressure?.reason ?? (error as Error).message);
          await this.pausePromise;
        }
        if (this.pausedReason === null) {
          this.vectorDb!.startMaintenanceLoop((fn) =>
            this.runSharedOperation("store-maintenance", undefined, () => fn()),
          );
          console.log("[daemon] Opening MetaCache:", PATHS.lmdbPath);
          this.metaCache = new MetaCache(PATHS.lmdbPath);
          if (rolledBack) await this.reconcileMetaAfterRollback();
        }
      }
      this.assertStartupActive();
      // Resources are open — only now may resource-dependent IPC commands run.
      this.ready = true;
      this.startVersionCleanupLoop();
      this.startBoundedCleanupLoop();
    } catch (err) {
      console.error("[daemon] Failed to open shared resources:", err);
      throw err;
    }

    // 6. LLM server manager (constructed, not started — starts on first request)
    try {
      this.llmServer = new LlmServer();
    } catch (err) {
      this.llmConfigError = err instanceof Error ? err.message : String(err);
      console.error(`[llm] chat is off: ${this.llmConfigError}`);
    }

    // 6b. MLX embed server — start if GPU mode is active
    const globalConfig = this.activeConfig ?? readGlobalConfig();
    const isAppleSilicon =
      process.arch === "arm64" && process.platform === "darwin";
    if (
      this.pausedReason === null &&
      isAppleSilicon &&
      globalConfig.embedMode === "gpu"
    ) {
      try {
        await this.ensureAdmittedMlxServer(globalConfig.mlxModel);
      } catch (error) {
        if (this.pausedReason === null || this.shuttingDown || this.recycling)
          throw error;
        await this.pausePromise;
      }
      this.assertStartupActive();
    }
    if (this.pausedReason === null)
      this.publishResourceGeneration(
        globalConfig,
        this.activeGeneration!,
        this.vectorDb!,
        this.workerPool!,
        this.mlxMode(globalConfig),
      );

    // 7. Register daemon (only after resources are open)
    registerDaemon(process.pid);

    // 8. Subscribe to the registered projects some session still holds a lease
    // on (skip missing directories). Everything else waits for a lease.
    const allProjects = listProjects();
    this.watchLeases.load();
    const indexed =
      this.pausedReason !== null
        ? []
        : allProjects.filter(
            (p) => p.status === "indexed" && this.shouldWatch(p.root),
          );
    console.log(
      `[daemon] Watching ${indexed.length} of ${allProjects.length} registered projects` +
        (WATCH_ALL ? " (GMAX_WATCH_ALL=1)" : " (leased by active sessions)"),
    );
    for (const p of indexed) {
      if (!fs.existsSync(p.root)) {
        // Skipping is already the safe behavior — the project keeps its registry
        // entry and its vectors either way. Naming the reason keeps an unplugged
        // drive from reading like data loss in the log.
        console.log(
          `[daemon] Skipping ${path.basename(p.root)} — ${describeRoot(p.root)}`,
        );
        continue;
      }
      try {
        await this.watchProject(p.root);
        this.assertStartupActive();
      } catch (err) {
        console.error(
          `[daemon] Failed to watch ${path.basename(p.root)}:`,
          err,
        );
      }
    }

    // 8b. Index pending/error projects in the background, serialized to avoid
    // racing on shared LanceDB table creation (only one ensureTable() may win the
    // first createTable; the rest crash with "Table 'chunks' already exists").
    // Re-check shuttingDown each iteration: shutdown's pendingLocks drain is a
    // snapshot, so a new project op kicked off after the snapshot would race
    // with vectorDb.close() and fail with "VectorDB connection is closed".
    const pending =
      this.pausedReason !== null
        ? []
        : allProjects.filter(shouldResumeIndexing);
    void (async () => {
      for (const p of pending) {
        if (this.shuttingDown || this.pausedReason !== null) return;
        try {
          await this.indexPendingProject(p.root);
        } catch (err) {
          console.error(
            `[daemon] Failed to index pending ${path.basename(p.root)}:`,
            err,
          );
        }
      }
    })();

    // 9. Heartbeat + refresh lockfile mtime to prevent stale detection
    this.heartbeatInterval = setInterval(() => {
      heartbeat(process.pid);
      try {
        const now = new Date();
        fs.utimesSync(PATHS.daemonLockFile, now, now);
      } catch {}
      rotateLogFds(path.join(PATHS.logsDir, "daemon.log"));
      this.sweepWatchLeases();
      if (!this.checkKernelZonePressure("heartbeat")) {
        this.heartbeatTick++;
        if (this.pausedReason !== null && this.heartbeatTick % 5 === 0)
          this.logResourceSnapshot("paused-heartbeat", null);
        return;
      }
      if (!this.checkAggregateResources()) return;
      // Every 5 ticks (5 min), probe the MLX embed server and respawn if
      // it's gone zombie (port held but /health unresponsive). Closes the
      // 42h-degradation window where workers silently fell back to ONNX CPU
      // after a frozen MLX process kept the port bound (v0.17.0 bug #1).
      this.heartbeatTick++;
      if (this.heartbeatTick % 5 === 0) {
        this.runHeartbeatMaintenance(true);
      } else if (this.recycleDueSinceMs !== null) {
        this.runHeartbeatMaintenance(false);
      }
    }, HEARTBEAT_INTERVAL_MS);

    // 10. Idle timeout (skip when disabled via env)
    if (IDLE_TIMEOUT_MS > 0) {
      this.idleInterval = setInterval(() => {
        if (
          this.pausedReason !== null ||
          Date.now() - this.lastActivity <= IDLE_TIMEOUT_MS
        )
          return;
        // Don't kick off shutdown on top of a live maintenance pass — let it
        // finish and check again next tick. close() awaits this anyway, but
        // postponing keeps shutdown paths clean and timestamps coherent.
        if (this.vectorDb?.isMaintenanceActive()) return;
        const minutes = Math.round(IDLE_TIMEOUT_MS / 60_000);
        console.log(`[daemon] Idle for ${minutes} minutes, shutting down`);
        this.shutdown();
      }, HEARTBEAT_INTERVAL_MS);
    } else {
      console.log(
        "[daemon] Idle shutdown disabled (GMAX_DAEMON_IDLE_TIMEOUT_MS<=0)",
      );
    }

    console.log(
      `[daemon] Started (PID: ${process.pid}, ${this.processors.size} projects)`,
    );

    if (this.pausedReason === null) this.scheduleSearchWarmup();
    else {
      console.log(
        `[daemon] Serving bounded reads; heavy work paused: ${this.pausedReason}`,
      );
      this.logResourceSnapshot("paused-startup", null);
    }
  }

  private scheduleSearchWarmup(): void {
    // Speculative encodes can spawn/load models even though existing FTS
    // adoption is read-only. Containment schedules neither work nor admission.
    if (fullTableMaintenanceDisabled()) return;

    // Pre-warm the search hot path so the first user-facing search doesn't
    // pay daemon-side cold costs:
    //   - LanceDB connection open + first openTable() (~10–15s on a 5GB
    //     index — this is the dominant cost)
    //   - FTS index "already exists" round-trip
    //   - Two parallel encodeQuery calls so the worker pool spawns + warms
    //     workers ahead of the first real search. The reaper floor is
    //     MIN_KEEP_WORKERS = 1 (pool.ts), so only one worker stays resident
    //     long-term — but the prewarm still pays the model-load cost up front.
    // Fire-and-forget; failures are non-fatal — the next real search just
    // pays the cost once. Delay a few seconds so we don't compete with the
    // catchup scans dispatched on startup.
    setTimeout(() => {
      if (this.shuttingDown) return;
      void this.runSharedOperation("search-warmup", undefined, async () => {
        const t0 = Date.now();
        try {
          if (this.vectorDb) {
            await this.vectorDb.ensureTable();
            await this.vectorDb.createFTSIndex();
            await this.vectorDb.createVectorIndex(false, 5, true);
          }
          const pool = this.workerPool;
          if (!pool) throw new Error("worker pool not ready");
          // Two parallel encodes force the pool to spawn two workers and
          // warm both (each worker loads Granite + ColBERT lazily on first
          // encode — once warmed, subsequent encodes are ~13ms).
          await Promise.all([
            pool.encodeQuery("warmup-a"),
            pool.encodeQuery("warmup-b"),
          ]);
          console.log(
            `[daemon] Search hot path pre-warmed (${Date.now() - t0}ms)`,
          );
        } catch (err) {
          console.log(`[daemon] Search warmup failed (non-fatal): ${err}`);
        }
      }).catch((err) => {
        if (err instanceof OperationClosedError) return;
        console.log(`[daemon] Search warmup skipped: ${err}`);
      });
    }, 5000).unref();
  }

  watchProject(root: string, signal?: AbortSignal): Promise<void> {
    return this.withProjectLock(root, signal, () =>
      this.runSharedOperation("watch", signal, () =>
        this.watchProjectWithinOperation(root),
      ),
    );
  }

  private watchProjectWithinOperation(root: string): Promise<void> {
    // Every path that re-watches after an index/rebuild/remove goes through
    // here, so an unleased project stays unwatched after the operation too.
    if (this.pausedReason !== null || !this.shouldWatch(root))
      return Promise.resolve();
    const project = getProject(root);
    if (privateRootBlocked(root) || project?.status === "registered")
      return Promise.resolve();
    if (
      project?.status === "indexed" &&
      this.activeGeneration &&
      compareEmbeddingGeneration(project, this.activeGeneration).state ===
        "stale"
    ) {
      throw new Error(
        "project embedding generation is stale; run gmax repair --rebuild to rebuild the whole corpus",
      );
    }
    return this.watcherManager.watchProject(root);
  }

  private shouldWatch(root: string): boolean {
    return WATCH_ALL || this.watchLeases.isWanted(root);
  }

  /**
   * Take (or renew) a lease on `root` and make sure it is watched. Called for
   * every `watch` IPC — MCP servers renew theirs every few minutes, so the
   * common case is a lease bump on an already-watched project.
   */
  requestWatch(
    root: string,
    lease: Partial<LeaseRequest> = {},
    signal?: AbortSignal,
  ): Promise<void> {
    if (privateRootBlocked(root)) return Promise.reject(new Error(PRIVATE_REFUSAL));
    if (getProject(root)?.status === "registered")
      return Promise.reject(new Error("Registered without indexing. Run gmax index to start indexing."));
    this.watchLeases.acquire(root, {
      holder: lease.holder || "cli",
      pid: lease.pid,
      ttlMs: lease.ttlMs ?? DEFAULT_LEASE_TTL_MS,
      pinned: lease.pinned,
    });
    if (this.pausedReason !== null || this.processors.has(root))
      return Promise.resolve();
    return this.watchProject(root, signal);
  }

  /**
   * Drop a lease — every lease on the root when `holder` is omitted, which is
   * what an explicit `unwatch` means — and unwatch once nothing wants it.
   */
  releaseWatch(
    root: string,
    holder?: string,
    signal?: AbortSignal,
  ): Promise<void> {
    this.watchLeases.release(root, holder);
    if (this.shouldWatch(root) || !this.processors.has(root)) {
      return Promise.resolve();
    }
    return this.unwatchProjectIfUnleased(root, signal);
  }

  /**
   * A short lease for a CLI add/index: the project stays watched after the
   * operation re-watches it, and lapses unless a session picks it up.
   */
  leaseForCli(root: string): void {
    this.watchLeases.acquire(root, {
      holder: "cli",
      ttlMs: DEFAULT_LEASE_TTL_MS,
    });
  }

  listWatchLeases(): WatchLease[] {
    return this.watchLeases.list();
  }

  /** Unwatch projects whose last lease expired or whose holder exited. */
  private sweepWatchLeases(): void {
    if (this.shuttingDown || WATCH_ALL) return;
    for (const root of this.watchLeases.sweep()) {
      if (!this.processors.has(root) || this.shouldWatch(root)) continue;
      console.log(
        `[daemon] No session holds ${path.basename(root)} any more — unwatching`,
      );
      void this.unwatchProjectIfUnleased(root).catch((err) => {
        console.error(
          `[daemon] Failed to unwatch ${path.basename(root)}:`,
          err,
        );
      });
    }
  }

  runSharedOperation<T>(
    name: string,
    signal: AbortSignal | undefined,
    fn: (signal: AbortSignal) => Promise<T>,
  ): Promise<T> {
    const readOnly =
      (getReadVerb(name) !== undefined && !isHeavyReadVerb(name)) ||
      ["project-stats", "unwatch", "llm-stop"].includes(name);
    return this.operations.runShared(name, signal, async (operationSignal) => {
      if (name === "store-maintenance" && fullTableMaintenanceDisabled()) {
        // Retain coordinator close/exclusive checks, but never admit a disabled
        // callback as heavy work or probe the kernel for a known no-op.
        return skippedCompaction(FULL_TABLE_MAINTENANCE_DISABLED_REASON) as T;
      }
      if (this.pausedReason !== null) {
        if (!isPausedRead(name)) throw new DaemonPausedError(this.pausedReason);
        if (this.pausedReadGate.waiting >= 16)
          throw new DaemonPausedError(
            "bounded read queue is full; retry shortly",
          );
        return this.pausedReadGate.run(operationSignal, async () => {
          operationSignal.throwIfAborted();
          if (this.pausePromise)
            await withQueryTimeout(
              this.pausePromise,
              "pause transition",
              PAUSED_QUERY_TIMEOUT_MS,
            );
          if (this.shuttingDown || this.recycling)
            throw new OperationClosedError();
          this.checkKernelZonePressure("operation");
          if (this.shuttingDown || this.recycling)
            throw new OperationClosedError();
          return fn(operationSignal);
        });
      }
      if (!readOnly) this.assertHeavyOperationAdmission(name);
      return fn(operationSignal);
    });
  }

  private async ensureAdmittedMlxServer(model?: string): Promise<void> {
    this.assertHeavyOperationAdmission("mlx-start");
    await this.mlxServerManager.ensureMlxServer(model);
  }

  serviceStatus(): { mode: "active" | "paused"; reason?: string } {
    return this.pausedReason === null
      ? { mode: "active" }
      : { mode: "paused", reason: this.pausedReason };
  }

  pauseWork(reason: string): void {
    if (this.pausedReason !== null || this.shuttingDown) return;
    this.pausedReason = reason;
    console.log(
      `[daemon] Heavy work paused; service stays available: ${reason}`,
    );
    const error = new DaemonPausedError(reason);
    for (const ac of this.shutdownAbortControllers) ac.abort(error);
    for (const timer of this.pendingIndexRetryTimers.values())
      clearTimeout(timer);
    this.pendingIndexRetryTimers.clear();
    this.vectorDb?.pauseMaintenanceLoop();
    this.vectorDb?.abortLeaseWaits();
    const drain = this.operations.abortAndDrain(error);
    const pool = this.workerPool;
    this.workerPool = null;
    this.resources = null;
    this.searchers.clear();
    this.pausePromise = (async () => {
      await Promise.all([
        this.watcherManager.quiesceAll(),
        pool?.destroy(),
        drain,
      ]);
      await this.mlxServerManager.stopMlxServer();
      await this.llmServer?.stop();
      await this.metaCache?.close();
      this.metaCache = null;
      await this.vectorDb?.close();
      this.vectorDb = null;
      if (this.shuttingDown) return;
      this.vectorDb = new VectorDB(
        PATHS.lancedbDir,
        this.activeGeneration?.vectorDim,
        undefined,
        PAUSED_CACHE_OPTIONS,
      );
      this.logResourceSnapshot("paused-transition", null);
    })();
    void this.pausePromise.catch((error) => {
      console.error(
        "[daemon] Paused reader transition failed; status remains available:",
        error,
      );
    });
  }

  private assertHeavyOperationAdmission(name: string): void {
    const denied = daemonStartDeniedReason();
    if (denied !== null) throw new Error(`${name} refused: ${denied}`);
    // Probe at operation admission, before setup/cache/worker/model side effects.
    if (!this.checkKernelZonePressure("operation")) {
      throw new Error(
        `${name} refused: host pressure is unsafe or unknown${this.pausedReason ? `: ${this.pausedReason}` : ""}`,
      );
    }
    if (!this.checkAggregateResources())
      throw new Error(
        `${name} refused: ${this.pausedReason ?? "aggregate resources unavailable"}`,
      );
    // Another process can quarantine the machine while the probes run.
    const finalDenied = daemonStartDeniedReason();
    if (finalDenied !== null)
      throw new Error(`${name} refused: ${finalDenied}`);
  }

  /**
   * Compact + prune on behalf of a CLI caller.
   *
   * Lance's optimize runs with `deleteUnverified: true`, which its own docs say
   * is only safe when no other process is working on the dataset. That held by
   * accident, not by design: the daemon serializes its own maintenance, but
   * `gmax doctor --fix` optimized in-process, so a user running it during a
   * compaction was a second writer on a store that assumes one. Routing the
   * request here makes it structural — with a daemon up, the daemon is the only
   * optimizer, sharing the same serialization as the maintenance loop. Callers
   * fall back to in-process only when no daemon answers, and are then the sole
   * writer themselves.
   */
  compactionStatus(): CompactionResult | null {
    return this.vectorDb?.compactionStatus() ?? null;
  }

  async runOptimize(): Promise<{
    ok: boolean;
    compaction?: CompactionResult;
    error?: string;
  }> {
    const db = this.vectorDb;
    if (!db) throw new Error("daemon resources not ready");
    const compaction = await this.runVersionCleanup();
    if (!compaction)
      return { ok: false, error: "maintenance produced no compaction outcome" };
    return {
      ok: compaction.status === "completed",
      compaction,
      ...(compaction.status === "completed"
        ? {}
        : { error: compaction.reason ?? compaction.status }),
    };
  }

  /**
   * Explicit one-time FTS build for a store that has none (`gmax repair
   * --fts`); see VectorDB.buildMissingFTSIndex. Refused until every project
   * has finished indexing, so the index covers the whole corpus it was asked
   * for and never races a bulk sync.
   */
  async buildMissingFTSIndex(): Promise<{
    ok: boolean;
    status?: "built" | "exists";
    elapsedMs?: number;
    error?: string;
  }> {
    const db = this.vectorDb;
    if (!db || !this.ready || this.pausedReason !== null)
      return { ok: false, error: "daemon resources not ready" };
    const indexing = this.operations
      .activeOperationNames()
      .filter((name) => BULK_INDEX_OPERATIONS.includes(name));
    const pending = listProjects().filter((p) => p.status === "pending");
    if (indexing.length > 0 || pending.length > 0)
      return {
        ok: false,
        error: `projects are still being indexed (${pending.length} pending); retry when they finish`,
      };
    return this.runSharedOperation("fts-build", undefined, async () => {
      const result = await db.buildMissingFTSIndex();
      // A searcher remembers an FTS miss for 5 minutes. Drop them so the next
      // search adopts the index this build just made.
      this.searchers.clear();
      return { ok: true, ...result };
    });
  }

  versionCleanupStatus(): VersionCleanupResult | null {
    return this.vectorDb?.versionCleanupStatus() ?? null;
  }

  boundedMaintenanceStatus(): CompactionResult | null {
    return this.lastBoundedCleanupOutcome
      ? { ...this.lastBoundedCleanupOutcome }
      : (this.vectorDb?.boundedMaintenanceStatus?.() ?? null);
  }

  private versionCleanupIntervalMs(): number {
    // Every attempt pauses watched edits, so a prune that keeps failing must
    // not cancel live batches each minute: 5, 10, 20, 40, then 60 minutes.
    if (this.cleanupFailures > 0)
      return Math.min(
        5 * 60_000 * 2 ** (this.cleanupFailures - 1),
        60 * 60_000,
      );
    return !this.cleanupRetrySoon &&
      this.versionCleanupStatus()?.eligibleVersionsRemaining === 0
      ? 5 * 60_000
      : 60_000;
  }

  /** Startup has no admitted store readers/writers yet. Recover any unfinished
   * native receipt before worker, watcher or ordinary maintenance creation. */
  /**
   * A power loss can leave the newest Lance commits as 0-byte files, and then
   * every read fails. Before any writer opens the store, roll the table back
   * to its newest whole version under the exclusive store lease. Readers that
   * hold the lease past the timeout leave the store as it is for this start.
   */
  private async repairTornStoreBeforeOpen(): Promise<boolean> {
    const found = assessTornStore(path.join(PATHS.lancedbDir, "chunks.lance"));
    if (found.status === "healthy") return false;
    if (found.status === "refused") {
      console.error(
        `[daemon] Store damaged and not repaired: ${found.summary}. See gmax doctor --torn-store`,
      );
      return false;
    }
    let lease: StoreLease | undefined;
    try {
      assertStoreMutationAllowed();
      lease = await StoreLease.acquireExclusive({
        storeDir: PATHS.lancedbDir,
        timeoutMs: 5000,
        role: "gmax-daemon:torn-store-repair",
      });
      const result = repairTornStore(PATHS.lancedbDir);
      console.log(`[daemon] ${result.summary}`);
      return result.moved.length > 0;
    } catch (error) {
      console.error(
        `[daemon] Store damaged and not repaired: ${describeRepairFailure(error)}`,
      );
      return false;
    } finally {
      await lease?.release();
    }
  }

  /** Files whose rows were only in the lost versions are reindexed at catch-up. */
  private async reconcileMetaAfterRollback(): Promise<void> {
    if (!this.vectorDb || !this.metaCache) return;
    try {
      const marked = await reconcileMetaWithTable(
        this.vectorDb,
        this.metaCache,
        { dryRun: false },
      );
      console.log(
        `[daemon] Marked ${marked.length} file(s) for reindex after the store rollback`,
      );
    } catch (error) {
      console.error(
        "[daemon] Metadata reconcile after rollback failed:",
        error,
      );
    }
  }

  private tornStoreRepairStarted = false;

  /** Mid-run damage gets one repair attempt per daemon lifetime. */
  private handleStoreDamage(_error: unknown): void {
    if (
      this.tornStoreRepairStarted ||
      this.shuttingDown ||
      !this.ready ||
      this.pausedReason !== null
    )
      return;
    this.tornStoreRepairStarted = true;
    // The failing operation still holds its write slot; repair after it unwinds.
    setImmediate(() => {
      this.repairTornStoreLive().catch((error) =>
        console.error(
          `[daemon] Store damaged and not repaired: ${describeRepairFailure(error)}`,
        ),
      );
    });
  }

  private async repairTornStoreLive(): Promise<void> {
    const vectorDb = this.vectorDb;
    if (!vectorDb || this.shuttingDown) return;
    const found = assessTornStore(path.join(PATHS.lancedbDir, "chunks.lance"));
    if (found.status === "healthy") return;
    if (found.status === "refused") {
      console.error(
        `[daemon] Store damaged and not repaired: ${found.summary}. See gmax doctor --torn-store`,
      );
      return;
    }
    const result = await vectorDb.withExclusiveTableMutation(async () =>
      repairTornStore(PATHS.lancedbDir),
    );
    console.log(`[daemon] ${result.summary}`);
    if (result.moved.length === 0 || this.shuttingDown) return;
    await this.reconcileMetaAfterRollback();
    await this.watcherManager.catchupAll([...this.processors.keys()]);
  }

  private async recoverBoundedMaintenanceBeforeWriters(
    storeDir = PATHS.lancedbDir,
  ): Promise<void> {
    if (this.pausedReason !== null || !this.vectorDb) return;
    const state = boundedMaintenanceReceiptState(storeDir);
    if (state === "missing" || state === "finalized") return;
    const started = Date.now();
    try {
      resourceBudget.check();
      const signal = AbortSignal.timeout(15_000);
      const runtime = await prepareBoundedMaintenanceRuntime(signal);
      if (!runtime) throw new Error("qualified recovery helper unavailable");
      const result = await this.vectorDb.cleanupDeletedRows(
        runtime,
        { open() {}, async drain() {} },
        signal,
        "recover",
      );
      if (result) this.lastBoundedCleanupOutcome = { ...result };
      if (
        result?.recoveryPending !== false ||
        !["completed", "skipped"].includes(result.status)
      )
        throw new Error("native startup recovery remains pending");
    } catch (error) {
      this.lastBoundedCleanupOutcome = {
        ...this.lastBoundedCleanupOutcome,
        status: "failed",
        at: Date.now(),
        attempts: 1,
        elapsedMs: Date.now() - started,
        recoveryPending: true,
        reason: `startup deleted-row recovery pending: ${error instanceof Error ? error.message.slice(0, 384) : "native proof unavailable"}`,
      };
      // Use the existing bounded read-only startup mode. No global containment
      // marker is changed and an ordinary finalized receipt never enters here.
      this.pausedReason =
        "unfinished deleted-row cleanup requires native recovery";
      await this.vectorDb.close();
      this.vectorDb = new VectorDB(
        storeDir,
        this.activeGeneration?.vectorDim,
        undefined,
        PAUSED_CACHE_OPTIONS,
      );
    }
  }

  /** A separate timer preserves retention priority. Missing/unqualified binary
   * artifacts return quietly before watcher/read gates; packaging enables this
   * only by shipping an independently accepted manifest and matching binary. */
  private startBoundedCleanupLoop(): void {
    if (this.boundedCleanupInterval) return;
    this.lastBoundedCleanupAttempt = Date.now();
    this.boundedCleanupInterval = setInterval(() => {
      if (
        !this.ready ||
        this.shuttingDown ||
        this.recycling ||
        this.pausedReason !== null ||
        this.boundedCleanupPromise ||
        this.cleanupPromise ||
        this.operations.status !== "open" ||
        Date.now() - this.lastBoundedCleanupAttempt <
          this.boundedCleanupDelayMs() ||
        Date.now() - this.lastCleanupAttempt >=
          this.versionCleanupIntervalMs() ||
        (this.versionCleanupStatus()?.eligibleVersionsRemaining ?? 1) > 0 ||
        this.operations
          .activeOperationNames()
          .some((name) => MAINTENANCE_DEFERRING_OPERATIONS.includes(name))
      )
        return;
      // runBoundedMaintenance records outcomes. One invocation per cadence;
      // an uncertain native receipt refuses a fresh copy rather than replaying.
      void this.runBoundedMaintenance("auto").catch(() => {});
    }, 60_000);
    this.boundedCleanupInterval.unref();
  }

  /** Each attempt holds watched edits and starts the native helper, so a
   * refusal that repeats with the same reason backs off from 1 h to 24 h. Refusals count per native
   * operation: a refused operation is deferred while the others keep the
   * 1-minute cadence, and a refusal that names no operation delays the whole
   * attempt. Success or a new reason resets that operation's count. When
   * every operation is backing off, the attempt waits for the first to end. */
  private boundedCleanupDelayMs(): number {
    return Math.max(this.boundedOutcomeDelayMs(), this.allDeferredDelayMs());
  }

  private boundedOutcomeDelayMs(): number {
    const outcome = this.lastBoundedCleanupOutcome;
    if (outcome?.status === "completed") return 60_000;
    if (outcome?.status !== "failed") return 10 * 60_000;
    if (outcome.operation) return 60_000;
    return boundedRefusalBackoffMs(
      this.boundedCleanupRefusals.get("attempt")?.count ?? 1,
    );
  }

  private allDeferredDelayMs(): number {
    let firstEnd = Number.POSITIVE_INFINITY;
    for (const operation of BOUNDED_OPERATIONS) {
      const refusal = this.boundedCleanupRefusals.get(operation);
      if (!refusal) return 0;
      firstEnd = Math.min(
        firstEnd,
        refusal.at + boundedRefusalBackoffMs(refusal.count),
      );
    }
    return firstEnd - this.lastBoundedCleanupAttempt;
  }

  private deferredBoundedOperations(now = Date.now()): BoundedOperation[] {
    return BOUNDED_OPERATIONS.filter((operation) => {
      const refusal = this.boundedCleanupRefusals.get(operation);
      return (
        refusal !== undefined &&
        now - refusal.at < boundedRefusalBackoffMs(refusal.count)
      );
    });
  }

  private recordBoundedCleanupOutcome(
    outcome: CompactionResult & { operation?: BoundedOperation },
  ): void {
    if (outcome.status === "completed") {
      if (outcome.operation)
        this.boundedCleanupRefusals.delete(outcome.operation);
      this.boundedCleanupRefusals.delete("attempt");
      return;
    }
    if (outcome.status !== "failed") return;
    const key = outcome.operation ?? "attempt";
    const reason = outcome.reason ?? "";
    const previous = this.boundedCleanupRefusals.get(key);
    const count = previous?.reason === reason ? previous.count + 1 : 1;
    this.boundedCleanupRefusals.set(key, { reason, count, at: Date.now() });
    if (count >= 2)
      console.log(
        `[daemon] Bounded ${key === "attempt" ? "maintenance" : key} refused ${count} times in a row (${reason}); next attempt in ${boundedRefusalBackoffMs(count) / 3_600_000} h`,
      );
  }

  /** Runtime preparation and bulk-index refusal happen before exclusive reader
   * admission. An accepted bundled manifest is the sole native capability gate. */
  runBoundedMaintenance(
    action: "run" | "recover" | "auto" = "auto",
  ): Promise<CompactionResult> {
    if (this.boundedCleanupPromise) return this.boundedCleanupPromise;
    this.lastBoundedCleanupAttempt = Date.now();
    const started = Date.now();
    const run = this.performBoundedMaintenance(action).then(
      (result) => {
        this.lastBoundedCleanupOutcome = { ...result };
        this.recordBoundedCleanupOutcome(result);
        return result;
      },
      (error: unknown) => {
        this.lastBoundedCleanupOutcome = {
          status: "failed",
          at: Date.now(),
          attempts: 1,
          elapsedMs: Date.now() - started,
          reason:
            error instanceof Error
              ? error.message.slice(0, 512)
              : "deleted-row cleanup failed",
          ...(error instanceof BoundedMaintenanceFailure && error.operation
            ? { operation: error.operation }
            : {}),
        };
        this.recordBoundedCleanupOutcome(this.lastBoundedCleanupOutcome);
        throw error;
      },
    );
    const tracked = run.finally(() => {
      if (this.boundedCleanupPromise === tracked)
        this.boundedCleanupPromise = null;
    });
    this.boundedCleanupPromise = tracked;
    return tracked;
  }

  private async performBoundedMaintenance(
    action: "run" | "recover" | "auto",
  ): Promise<CompactionResult> {
    if (
      !this.vectorDb ||
      !this.ready ||
      this.shuttingDown ||
      this.recycling ||
      this.pausedReason !== null
    )
      throw new Error("daemon resources not ready for deleted-row cleanup");
    const bulkActive = () =>
      this.operations
        .activeOperationNames()
        .some((name) => MAINTENANCE_DEFERRING_OPERATIONS.includes(name));
    const deferred = () =>
      skippedCompaction(
        "project or full-text indexing is active; deleted-row cleanup deferred without closing reads",
      );
    if (bulkActive()) return deferred();
    const deadline = AbortSignal.timeout(90_000);
    const runtime = await prepareBoundedMaintenanceRuntime(deadline);
    if (!runtime) return boundedMaintenanceUnavailable();
    if (bulkActive()) return deferred();
    const backedOff = action === "auto" ? this.deferredBoundedOperations() : [];
    if (backedOff.length && runtime.deferredOperationsProtocol !== 1)
      return skippedCompaction(
        `${backedOff.join(", ")} backing off after refusals; this helper cannot defer single operations`,
      );
    this.assertHeavyOperationAdmission("bounded-maintenance");
    const isRead = (name: string) =>
      getReadVerb(name) !== undefined ||
      ["search", "keyword-search", "documents", "project-stats"].includes(name);
    let pausedWatchers = false;
    try {
      return await this.operations.runExclusive(
        "bounded-maintenance",
        async () => {
          deadline.throwIfAborted();
          this.assertHeavyOperationAdmission("bounded-maintenance");
          // A paused processor is enough to exclude watcher writes. Detaching
          // made every attempt re-subscribe the whole tree and walk it again.
          pausedWatchers = true;
          await this.watcherManager.pauseAll(
            action === "auto" ? WATCHER_MAINTENANCE_GRACE_MS : 0,
          );
        },
        async (signal) => {
          this.assertHeavyOperationAdmission("bounded-maintenance");
          const outcome = await this.vectorDb!.cleanupDeletedRows(
            runtime,
            {
              open: (p) =>
                this.operations.openProtectedMaintenanceReadWindow(p, isRead),
              drain: () =>
                this.operations.closeProtectedMaintenanceReadWindow(5000),
            },
            AbortSignal.any([signal, deadline]),
            action,
            backedOff,
          );
          return outcome ?? skippedCompaction("no indexed table");
        },
        {
          queueShared: true,
          pendingReads: isRead,
          signal: deadline,
          readerDrainTimeoutMs: 5000,
        },
      );
    } finally {
      if (pausedWatchers && this.watcherManager.isPaused) {
        if (!this.shuttingDown && this.ready && this.pausedReason === null)
          this.watcherManager.resumePaused();
        // A service paused meanwhile keeps the detached state it had before.
        else if (!this.shuttingDown) await this.watcherManager.quiesceAll();
      }
    }
  }

  /** Status polling and watched edits cannot starve independent reclamation. */
  private startVersionCleanupLoop(): void {
    if (this.cleanupInterval) return;
    this.cleanupInterval = setInterval(() => {
      const interval = this.versionCleanupIntervalMs();
      if (
        !this.ready ||
        this.shuttingDown ||
        this.recycling ||
        this.pausedReason !== null ||
        this.cleanupPromise ||
        this.operations.status !== "open" ||
        Date.now() - this.lastCleanupAttempt < interval
      )
        return;
      void this.runVersionCleanup(WATCHER_MAINTENANCE_GRACE_MS).catch(
        (error) => {
          dlog(
            "daemon",
            `Version cleanup deferred: ${error instanceof Error ? error.message : String(error)}`,
          );
        },
      );
    }, 60_000);
    this.cleanupInterval.unref();
  }

  runVersionCleanup(watcherGraceMs = 0): Promise<CompactionResult> {
    if (this.cleanupPromise) return this.cleanupPromise;
    this.lastCleanupAttempt = Date.now();
    this.cleanupRetrySoon = false;
    const run = this.performVersionCleanup(watcherGraceMs).then(
      (result) => {
        this.cleanupFailures = 0;
        return result;
      },
      (error) => {
        this.cleanupFailures++;
        throw error;
      },
    );
    const tracked = run.finally(() => {
      if (this.cleanupPromise === tracked) this.cleanupPromise = null;
    });
    this.cleanupPromise = tracked;
    return tracked;
  }

  private async performVersionCleanup(
    watcherGraceMs: number,
  ): Promise<CompactionResult> {
    if (
      !this.vectorDb ||
      !this.ready ||
      this.shuttingDown ||
      this.recycling ||
      this.pausedReason !== null
    )
      throw new Error("daemon resources not ready for version cleanup");
    const bulkIndexingActive = () =>
      this.operations
        .activeOperationNames()
        .some((name) => MAINTENANCE_DEFERRING_OPERATIONS.includes(name));
    const deferForIndexing = () => {
      this.cleanupRetrySoon = true;
      return skippedCompaction(
        "project or full-text indexing is active; version cleanup deferred without closing reads",
      );
    };
    if (bulkIndexingActive()) return deferForIndexing();
    this.assertHeavyOperationAdmission("version-cleanup");
    const deadline = AbortSignal.timeout(60_000);
    const runtime = await prepareVersionCleanup(PATHS.lancedbDir, deadline);
    // Runtime setup yields: a bulk index can start before exclusive intent.
    if (bulkIndexingActive()) return deferForIndexing();
    let pausedWatchers = false;
    try {
      return await this.operations.runExclusive(
        "version-cleanup",
        async () => {
          deadline.throwIfAborted();
          this.assertHeavyOperationAdmission("version-cleanup");
          // Hold watcher writes but keep subscriptions attached: detaching
          // forced a full catchup walk of every watched root on each run.
          pausedWatchers = true;
          await this.watcherManager.pauseAll(watcherGraceMs);
        },
        async (signal) => {
          this.assertHeavyOperationAdmission("version-cleanup");
          // The deadline bounds setup and admission only. A backlog prune
          // deletes files at the helper's rate limit and has its own bound;
          // cutting it at 60 s left every pass after a compaction uncertain.
          deadline.throwIfAborted();
          const result = await this.vectorDb!.cleanupVersions(
            runtime,
            signal,
            () =>
              this.operations.openVersionCleanupReadWindow(
                (name) =>
                  getReadVerb(name) !== undefined ||
                  [
                    "search",
                    "keyword-search",
                    "documents",
                    "project-stats",
                  ].includes(name),
              ),
          );
          if (!result) return skippedCompaction("no indexed table");
          dlog(
            "daemon",
            `Version cleanup completed: ${JSON.stringify(result)}`,
          );
          return result;
        },
        {
          queueShared: true,
          pendingReads: (name) =>
            getReadVerb(name) !== undefined ||
            ["search", "keyword-search", "documents", "project-stats"].includes(
              name,
            ),
        },
      );
    } finally {
      if (pausedWatchers && this.watcherManager.isPaused) {
        if (!this.shuttingDown && this.ready && this.pausedReason === null)
          this.watcherManager.resumePaused();
        // A service paused meanwhile keeps the detached state it had before.
        else if (!this.shuttingDown) await this.watcherManager.quiesceAll();
      }
    }
  }

  operationStatus(): string {
    return this.operations.status;
  }

  resourceGenerationId(): number | null {
    return this.resources?.id ?? null;
  }

  /** Projects moving to a new embedding generation in place, with progress. */
  embeddingMigrationStatus(): Array<{
    root: string;
    filesDone: number | null;
    filesLeft: number | null;
    filesFailed: number | null;
  }> {
    try {
      return listProjects().flatMap((project) => {
        const progress = this.embeddingMigrations.snapshot(project.root);
        if (!migrationTarget(project, this.activeGeneration)) return [];
        return [
          {
            root: project.root,
            filesDone: progress?.filesDone ?? null,
            filesLeft: progress?.filesLeft ?? null,
            filesFailed: progress?.filesFailed ?? null,
          },
        ];
      });
    } catch {
      return [];
    }
  }

  hasUnfinishedRebuild(): boolean {
    try {
      return hasUnfinishedProjectRebuild();
    } catch {
      return true;
    }
  }

  private schedulePendingIndexRetry(root: string): void {
    if (this.shuttingDown || this.pendingIndexRetryTimers.has(root)) return;
    const attempts = this.pendingIndexRetryCounts.get(root) ?? 0;
    if (attempts >= 5) return;
    this.pendingIndexRetryCounts.set(root, attempts + 1);
    const timer = setTimeout(() => {
      this.pendingIndexRetryTimers.delete(root);
      if (!this.shuttingDown) void this.indexPendingProject(root);
    }, 30_000);
    timer.unref();
    this.pendingIndexRetryTimers.set(root, timer);
  }

  private clearPendingIndexRetry(root: string): void {
    const timer = this.pendingIndexRetryTimers.get(root);
    if (timer) clearTimeout(timer);
    this.pendingIndexRetryTimers.delete(root);
    this.pendingIndexRetryCounts.delete(root);
  }

  private async indexPendingProject(root: string): Promise<void> {
    let route: ReturnType<typeof readBackgroundEmbeddingConfig>;
    try {
      route = readBackgroundEmbeddingConfig();
      backgroundEmbeddingClient.requireAvailable(route);
    } catch {
      return;
    }
    const ac = new AbortController();
    this.shutdownAbortControllers.add(ac);
    try {
      await this.withProjectLock(root, ac.signal, async () =>
        this.runSharedOperation(
          "index-pending",
          ac.signal,
          async (operationSignal) => {
            // Bail if shutdown raced ahead of us between iteration and lock
            // acquisition. Starting now would race the store close below.
            if (this.shuttingDown) return;
            if (!this.vectorDb || !this.metaCache) return;
            const current = getProject(root);
            if (!current || !shouldResumeIndexing(current)) return;

            const name = path.basename(root);
            const start = Date.now();
            dlog("daemon", `indexPendingProject start: ${name} (${root})`);
            this.vectorDb.pauseMaintenanceLoop();
            try {
              if (this.processors.has(root))
                await this.unwatchProjectWithinOperation(root);
              const result = await initialSync({
                backgroundEmbedding: route,
                projectRoot: root,
                vectorDb: this.vectorDb,
                metaCache: this.metaCache,
                signal: operationSignal,
                generation: this.activeGeneration ?? undefined,
                embedMode: this.activeConfig?.embedMode,
                workerPool: this.workerPool ?? undefined,
                onProgress: () => {
                  this.resetActivity();
                },
              });

              const prefix = root.endsWith("/") ? root : `${root}/`;
              const chunkCount = await this.vectorDb.countRowsForPath(prefix);
              const proj = getProject(root);
              if (proj) {
                if (result.degraded) {
                  registerProject({ ...proj, status: "pending" });
                  this.schedulePendingIndexRetry(root);
                } else {
                  this.clearPendingIndexRetry(root);
                  stampProjectFullSync({
                    root,
                    name: proj.name,
                    generation: result.generation,
                    embedMode: result.embedMode,
                    chunkCount,
                    chunkerVersion: CONFIG.CHUNKER_VERSION,
                    expectedFingerprint:
                      result.registryExpectation.embeddingFingerprint,
                    expectedRebuildId: result.registryExpectation.rebuildId,
                  });
                }
              }
              dlog(
                "daemon",
                `indexPendingProject done: ${name} — ${result.total} files, ${result.indexed} chunks, ${Date.now() - start}ms`,
              );
            } catch (err) {
              const msg = err instanceof Error ? err.message : String(err);
              // A shutdown or version handover stops the sync on purpose. It is
              // not a failure: leave the status alone so the next daemon resumes
              // it and searches keep including the rows already written.
              if (operationSignal.aborted || this.shuttingDown) {
                console.log(
                  `[daemon] indexPendingProject stopped for ${name} after ${Date.now() - start}ms; status left ${getProject(root)?.status ?? "unregistered"}`,
                );
                return;
              }
              console.error(
                `[daemon] indexPendingProject failed for ${name} after ${Date.now() - start}ms: ${msg}`,
              );
              const proj = getProject(root);
              if (proj && !(err instanceof ProjectRegistryConflictError)) {
                registerProject({ ...proj, status: "error" });
                this.schedulePendingIndexRetry(root);
              }
            } finally {
              this.vectorDb?.resumeMaintenanceLoop();
              if (!this.shuttingDown) {
                try {
                  await this.watchProjectWithinOperation(root);
                } catch (err) {
                  console.error(`[daemon] Failed to re-watch ${name}:`, err);
                }
              }
            }
          },
        ),
      );
    } finally {
      this.shutdownAbortControllers.delete(ac);
    }
  }

  private unwatchProjectIfUnleased(
    root: string,
    signal?: AbortSignal,
  ): Promise<void> {
    return this.withProjectLock(root, signal, () =>
      this.runSharedOperation("unwatch", signal, () => {
        // A lease may have arrived while teardown waited for the lock or
        // admission. Recheck immediately before detaching the watcher.
        if (this.shouldWatch(root)) return Promise.resolve();
        return this.unwatchProjectWithinOperation(root);
      }),
    );
  }

  unwatchProject(root: string, signal?: AbortSignal): Promise<void> {
    return this.withProjectLock(root, signal, () =>
      this.runSharedOperation("unwatch", signal, () =>
        this.unwatchProjectWithinOperation(root),
      ),
    );
  }

  private unwatchProjectWithinOperation(root: string): Promise<void> {
    return this.watcherManager.unwatchProject(root);
  }

  /**
   * Run a search inside the daemon, reusing the warm VectorDB connection,
   * worker pool (with embeddings/ColBERT pre-loaded), and per-project Searcher.
   * The CLI's in-process path costs ~17s wall + 6GB RAM per call; this drops
   * it to <1s by avoiding cold-start.
   *
   * Returns a JSON-serializable response. The IPC handler writes it; the
   * caller is responsible for binding `signal` to socket close so we abort if
   * the client disconnects mid-search.
   */
  /**
   * Live (re)index progress for a project: whether indexing is underway and how
   * many files are still queued. Derived from the batch processor's pending map
   * plus the registry's initial-index status. Cheap (in-memory) — safe to call
   * on every search to annotate partial-result responses (Phase 6).
   */
  indexState(root: string): IndexState {
    const processor = this.processors.get(root);
    const progress = processor?.progress;
    const batchPending = progress?.pendingFiles ?? 0;
    const processing = progress?.processing ?? false;
    // status === "pending" means the initial full index hasn't completed.
    const initialPending = getProject(root)?.status === "pending";
    // A full index (--reset / initial) bypasses the batch processor; its
    // onProgress feeds indexProgress, giving a real remaining count.
    const fullIdx = this.indexProgress.get(root);

    let pendingFiles = batchPending;
    if (fullIdx && fullIdx.total > 0) {
      pendingFiles = Math.max(pendingFiles, fullIdx.total - fullIdx.processed);
    }
    // Distinguish a real backlog from a queue draining as cache hits. A full
    // index genuinely has work outstanding; a post-FSEvents-drop catchup mostly
    // re-verifies unchanged files. Only claim "verifying" with a real sample and
    // no initial-index work pending.
    const { recentFiles, recentReindexed } = progress ?? {
      recentFiles: 0,
      recentReindexed: 0,
    };
    const verifying =
      !fullIdx &&
      !initialPending &&
      recentFiles >= 50 &&
      recentReindexed === 0 &&
      pendingFiles > 0;

    const health = this.watcherManager.health(root);
    // An in-place embedding migration answers searches from a mix of old and
    // new rows, flagged partial like the initial index.
    const migration = this.embeddingMigrations.snapshot(root);
    const migrating = migration !== undefined && migration.filesLeft > 0;
    if (migrating) pendingFiles = Math.max(pendingFiles, migration.filesLeft);
    return {
      indexing:
        this.pausedReason == null &&
        (!!fullIdx ||
          processing ||
          batchPending > 0 ||
          initialPending ||
          migrating),
      pendingFiles: this.pausedReason == null ? pendingFiles : 0,
      ...(migration ? { migration } : {}),
      verifying: this.pausedReason == null && verifying,
      ...health,
      ...(this.pausedReason == null && progress?.queue
        ? { queue: progress.queue }
        : {}),
      failedFiles: Math.max(
        progress?.failedFiles ?? 0,
        health.failedFiles ?? 0,
      ),
    };
  }

  /** Separate shared-operation path: never paused keyword fallback or runtime setup. */
  async documentSearch(
    cmd: Record<string, unknown>,
    signal: AbortSignal,
  ): Promise<{ ok: boolean; [key: string]: unknown }> {
    const state = () =>
      this.pausedReason !== null || daemonStartDeniedReason()
        ? "host_pressure"
        : this.shuttingDown || this.recycling
          ? "busy"
          : !this.vectorDb || !this.metaCache
            ? "store_unavailable"
            : this.activeConfigurationError()
              ? "embedding_mismatch"
              : "ready";
    return this.operations.runShared("documents", signal, (operationSignal) =>
      handleDocumentSearch(
        {
          home: PATHS.globalRoot,
          state,
          generation: () => this.resourceGenerationId(),
          embeddingState: (root) => {
            const project = getProject(root);
            if (project?.status !== "indexed") return "no_index";
            if (!this.activeGeneration) return "embedding_unavailable";
            if (
              this.workerPool &&
              this.workerPool.generation.fingerprint !==
                this.activeGeneration.fingerprint
            )
              return "embedding_mismatch";
            try {
              return compareEmbeddingGeneration(project, this.activeGeneration)
                .state === "stale"
                ? "embedding_mismatch"
                : "ready";
            } catch {
              return "embedding_mismatch";
            }
          },
          meta: (file) => this.metaCache?.get(file),
          queryState: () =>
            this.workerPool?.existingQueryState() ?? "embedding_unavailable",
          encode: (query, requestSignal) =>
            this.workerPool
              ? this.workerPool.encodeQueryExisting(query, requestSignal)
              : Promise.reject(new Error("embedding_unavailable")),
          table: () =>
            this.vectorDb
              ? this.vectorDb.existingTableForRead()
              : Promise.reject(new Error("store_unavailable")),
          indexState: (root) => this.indexState(root),
          lastIndexed: (root) => getProject(root)?.lastIndexed,
        },
        cmd,
        operationSignal,
      ),
    );
  }

  async search(
    payload: DaemonSearchPayload,
    signal: AbortSignal,
  ): Promise<DaemonSearchResult> {
    // Search handling lives in search-handler.ts (Phase 12 split). The daemon
    // supplies its warm VectorDB + watcher/index bookkeeping; the handler runs
    // the query and assembles the response.
    if (this.pausedReason === null) this.checkKernelZonePressure();
    if (this.shuttingDown || this.recycling)
      return { ok: false, error: "daemon stopping for critical pressure" };
    if (this.pausedReason !== null) {
      return this.runSharedOperation(
        "keyword-search",
        signal,
        async (operationSignal) => {
          if (!this.vectorDb)
            return { ok: false, error: "paused reader unavailable" };
          this.resetActivity();
          const result = await searchPausedIndex(
            this.vectorDb,
            payload,
            this.pausedReason!,
            operationSignal,
          );
          return {
            ...result,
            indexState: this.indexState(payload.projectRoot),
          };
        },
      );
    }
    return this.runSharedOperation("search", signal, async (operationSignal) =>
      handleDaemonSearch(
        {
          vectorDb: this.vectorDb,
          processors: this.processors,
          indexProgress: this.indexProgress,
          searchers: this.searchers,
          getIndexState: (root) => this.indexState(root),
          touchActivity: () => {
            this.lastActivity = Date.now();
          },
          generation: this.activeGeneration,
          workerPool: this.workerPool,
        },
        payload,
        operationSignal,
      ),
    );
  }

  /**
   * The slice of the daemon a read verb handler needs: the warm store and the
   * activity touch that keeps the idle timer honest. One accessor for every
   * read verb (graph, rows, vector) — extend this rather than adding a second;
   * handlers get no other access to daemon internals.
   */
  storeReadDeps(): Required<StoreReadDeps> {
    return {
      vectorDb: this.vectorDb,
      touchActivity: () => {
        this.lastActivity = Date.now();
      },
      queryTimeoutMs:
        this.pausedReason === null ? 15_000 : PAUSED_QUERY_TIMEOUT_MS,
    };
  }

  listProjects(): Array<{
    root: string;
    status: string;
    indexState: IndexState;
  }> {
    return [...this.processors.keys()].map((root) => {
      const indexState = this.indexState(root);
      return {
        root,
        status:
          indexState.failedFiles || indexState.degraded
            ? "degraded"
            : indexState.indexing
              ? "syncing"
              : "watching",
        indexState,
      };
    });
  }

  uptime(): number {
    return Math.floor((Date.now() - this.startTime) / 1000);
  }

  /** Worker processes alive in the pool right now (0 before it exists). */
  workerCount(): number {
    return this.workerPool?.getWorkerPids().length ?? 0;
  }

  /** This daemon's initialized pool only; status must not create one. */
  cpuConfiguration() {
    return this.workerPool?.getCpuConfiguration() ?? null;
  }

  /** Initialized configuration only; this does not establish backend readiness. */
  embeddingConfiguration() {
    return this.workerPool
      ? {
          generation: { ...this.workerPool.generation },
          embedMode: this.workerPool.embedMode,
        }
      : null;
  }

  /** True once shared resources (LanceDB + MetaCache) are open. */
  isReady(): boolean {
    return this.ready;
  }

  getDiskPressure(): string {
    return this.vectorDb?.diskPressure ?? "unknown";
  }

  getMlxStatus() {
    return this.mlxServerManager.getStatus();
  }

  /** Reset idle timer — call during long-running operations. */
  resetActivity(): void {
    this.lastActivity = Date.now();
  }

  // --- Per-project operation serialization ---

  /** A watched batch refused because an exclusive operation holds the store
   * waits and tries again, from 250 ms doubling to 5 s. Requeueing at once
   * spun thousands of refusals a minute. Only a refusal before the batch
   * starts is retried, and the wait holds no project lock. */
  private async runWatchBatch<T>(
    root: string,
    signal: AbortSignal | undefined,
    fn: (signal: AbortSignal) => Promise<T>,
  ): Promise<T> {
    for (let delayMs = 250; ; delayMs = Math.min(delayMs * 2, 5000)) {
      let started = false;
      try {
        return await this.withProjectLock(root, signal, () =>
          this.runSharedOperation("watch-batch", signal, (operationSignal) => {
            started = true;
            return fn(operationSignal);
          }),
        );
      } catch (error) {
        if (started || !(error instanceof OperationBusyError)) throw error;
      }
      await busyRetryDelay(delayMs, signal);
    }
  }

  private async withProjectLock<T>(
    root: string,
    signal: AbortSignal | undefined,
    fn: () => Promise<T>,
  ): Promise<T> {
    return this.projectMutex.run(root, signal, fn);
  }

  // --- Streaming write operations (IPC) ---

  private activeConfigurationError(): string | null {
    const activeConfig = this.activeConfig;
    const activeGeneration = this.activeGeneration;
    if (!activeConfig || !activeGeneration) return "daemon resources not ready";
    const currentConfig = readGlobalConfig();
    let currentGeneration: Readonly<EmbeddingGenerationConfig>;
    try {
      currentGeneration = resolveEmbeddingGeneration(currentConfig);
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
    return currentGeneration.fingerprint !== activeGeneration.fingerprint ||
      currentConfig.embedMode !== activeConfig.embedMode ||
      currentConfig.mlxModel !== activeConfig.mlxModel
      ? "daemon configuration is stale; restart the gmax daemon"
      : null;
  }

  async ensureProject(root: string, conn: net.Socket): Promise<void> {
    const ac = new AbortController();
    const onClose = () => ac.abort();
    conn.once("close", onClose);
    this.shutdownAbortControllers.add(ac);
    try {
      await this.withProjectLock(root, ac.signal, () =>
        this.runSharedOperation(
          "ensure-project",
          ac.signal,
          async (operationSignal) => {
            if (operationSignal.aborted || this.shuttingDown) return;
            const activeConfig = this.activeConfig;
            const configurationError = this.activeConfigurationError();
            if (!activeConfig || configurationError) {
              writeDone(conn, {
                ok: false,
                error: configurationError ?? "daemon resources not ready",
              });
              return;
            }

            const project = getProject(root);
            if (!project && isGitWorktreeRoot(root)) {
              writeDone(conn, { ok: false, error: WORKTREE_REFUSAL });
              return;
            }
            if (privateRootBlocked(root)) {
              writeDone(conn, { ok: false, error: PRIVATE_REFUSAL });
              return;
            }
            if (project?.status === "registered") {
              writeDone(conn, { ok: false, error: "Registered without indexing. Run gmax index to start indexing." });
              return;
            }
            if (project?.status === "indexed") {
              if (
                !this.activeGeneration ||
                compareEmbeddingGeneration(project, this.activeGeneration)
                  .state === "stale"
              ) {
                writeDone(conn, {
                  ok: false,
                  error:
                    "project embedding generation is stale; run gmax repair --rebuild to rebuild the whole corpus",
                });
                return;
              }
              await this.watchProjectWithinOperation(root);
              writeDone(conn, { ok: true, status: "indexed", watched: true });
              return;
            }

            registerProject({
              root,
              name: project?.name ?? path.basename(root),
              vectorDim: activeConfig.vectorDim,
              modelTier: activeConfig.modelTier,
              embedMode: activeConfig.embedMode,
              lastIndexed: project?.lastIndexed ?? "",
              chunkCount: project?.chunkCount,
              status: "pending",
              chunkerVersion: project?.chunkerVersion,
            });
            await this.addProjectLocked(root, conn, operationSignal, project);
          },
        ),
      );
    } finally {
      conn.off("close", onClose);
      this.shutdownAbortControllers.delete(ac);
    }
  }

  async addProject(root: string, conn: net.Socket): Promise<void> {
    const ac = new AbortController();
    const onClose = () => ac.abort();
    conn.once("close", onClose);
    this.shutdownAbortControllers.add(ac);
    try {
      await this.withProjectLock(root, ac.signal, () =>
        this.runSharedOperation(
          "add-project",
          ac.signal,
          async (operationSignal) => {
            if (operationSignal.aborted || this.shuttingDown) return;
            const configurationError = this.activeConfigurationError();
            if (configurationError) {
              writeDone(conn, { ok: false, error: configurationError });
              return;
            }
            await this.addProjectLocked(
              root,
              conn,
              operationSignal,
              getProject(root),
            );
          },
        ),
      );
    } finally {
      conn.off("close", onClose);
      this.shutdownAbortControllers.delete(ac);
    }
  }

  private async addProjectLocked(
    root: string,
    conn: net.Socket,
    signal: AbortSignal,
    previousProject: ReturnType<typeof getProject>,
  ): Promise<void> {
    if (!this.vectorDb || !this.metaCache || !this.activeConfig) {
      writeDone(conn, { ok: false, error: "daemon resources not ready" });
      return;
    }

    if (privateRootBlocked(root)) {
      writeDone(conn, { ok: false, error: PRIVATE_REFUSAL });
      return;
    }
    if (getProject(root)?.status === "registered") {
      writeDone(conn, { ok: false, error: "Registered without indexing. Run gmax index to start indexing." });
      return;
    }
    if (!getProject(root) && isGitWorktreeRoot(root)) {
      writeDone(conn, { ok: false, error: WORKTREE_REFUSAL });
      return;
    }

    if (!getProject(root)) {
      registerProject({
        root,
        name: path.basename(root),
        vectorDim: this.activeConfig.vectorDim,
        modelTier: this.activeConfig.modelTier,
        embedMode: this.activeConfig.embedMode,
        lastIndexed: "",
        status: "pending",
      });
    }

    this.vectorDb.pauseMaintenanceLoop();
    const stopHeartbeat = startHeartbeat(conn);
    let lastProgressTime = 0;
    const wasWatching = this.processors.has(root);
    let watcherQuiesced = false;
    try {
      // Re-adding a watched project is also a full sync. A catchup scan no
      // longer holds the write lock, so explicitly drain it before syncing.
      if (wasWatching) {
        await this.unwatchProjectWithinOperation(root);
        watcherQuiesced = true;
      }
      const result = await initialSync({
        projectRoot: root,
        vectorDb: this.vectorDb,
        metaCache: this.metaCache,
        signal,
        generation: this.activeGeneration ?? undefined,
        embedMode: this.activeConfig.embedMode,
        workerPool: this.workerPool ?? undefined,
        onProgress: (info) => {
          this.resetActivity();
          const now = Date.now();
          if (now - lastProgressTime < 100) return;
          lastProgressTime = now;
          writeProgress(conn, {
            processed: info.processed,
            indexed: info.indexed,
            total: info.total,
            filePath: info.filePath,
          });
        },
      });

      if (signal.aborted || this.shuttingDown) {
        const abortError = new Error("Aborted");
        abortError.name = "AbortError";
        throw abortError;
      }

      const prefix = root.endsWith("/") ? root : `${root}/`;
      const chunkCount = await this.vectorDb.countRowsForPath(prefix);
      const project = getProject(root);
      if (result.degraded) {
        if (previousProject) registerProject(previousProject);
        this.schedulePendingIndexRetry(root);
      } else {
        this.clearPendingIndexRetry(root);
        stampProjectFullSync({
          root,
          name: project?.name ?? path.basename(root),
          generation: result.generation,
          embedMode: result.embedMode,
          chunkCount,
          chunkerVersion: CONFIG.CHUNKER_VERSION,
          expectedFingerprint: result.registryExpectation.embeddingFingerprint,
          expectedRebuildId: result.registryExpectation.rebuildId,
        });
      }
      await this.watchProjectWithinOperation(root);
      watcherQuiesced = false;

      writeDone(conn, {
        ok: true,
        processed: result.processed,
        indexed: result.indexed,
        total: result.total,
        failedFiles: result.failedFiles,
        degraded: result.degraded,
        scanErrors: result.scanErrors,
      });
    } catch (err) {
      const aborted = signal.aborted || (err as Error)?.name === "AbortError";
      if (aborted) {
        if (previousProject) registerProject(previousProject);
        writeDone(conn, { ok: false, error: "aborted" });
      } else {
        const msg = err instanceof Error ? err.message : String(err);
        console.error(
          `[daemon] addProject failed for ${path.basename(root)}:`,
          msg,
        );
        const project = getProject(root);
        if (project && !(err instanceof ProjectRegistryConflictError)) {
          registerProject({ ...project, status: "error" });
        }
        writeDone(conn, { ok: false, error: msg });
      }
    } finally {
      stopHeartbeat();
      if (watcherQuiesced && !this.shuttingDown) {
        try {
          this.assertHeavyOperationAdmission("watch");
          await this.watchProjectWithinOperation(root);
        } catch (error) {
          console.error("[daemon] Could not restore watcher after add:", error);
        }
      }
      this.vectorDb?.resumeMaintenanceLoop();
    }
  }

  async projectStats(root: string): Promise<{
    files: number;
    chunks: number;
    vectorDim: number;
    modelTier: string;
    embedMode: string;
    indexedAt: string;
    watching: boolean;
    configuredEmbedding: Readonly<EmbeddingGenerationConfig>;
    builtEmbedding: Readonly<EmbeddingGenerationConfig> | null;
    embeddingState: ProjectEmbeddingStatus["state"];
  }> {
    return this.runSharedOperation("project-stats", undefined, async () => {
      if (!this.vectorDb) throw new Error("daemon resources not ready");
      const project = getProject(root);
      if (!project) throw new Error("project not registered");
      if (!this.activeConfig) throw new Error("daemon resources not ready");
      const identity = projectEmbeddingStatus(project, this.activeConfig);
      const prefix = root.endsWith("/") ? root : `${root}/`;
      const [chunks, files] = await Promise.all([
        this.vectorDb.countRowsForPath(prefix),
        this.vectorDb.countDistinctFilesForPath(prefix),
      ]);
      return {
        files,
        chunks,
        vectorDim: project.vectorDim,
        modelTier: project.modelTier,
        embedMode: project.embedMode,
        indexedAt: project.lastIndexed,
        watching: this.processors.has(root),
        configuredEmbedding: identity.configured,
        builtEmbedding: identity.built,
        embeddingState: identity.state,
      };
    });
  }

  /**
   * Core full-(re)index of one project: quiesce its batch processor + watcher,
   * run initialSync, then re-watch in the finally. Shared by indexProject (one
   * project per IPC connection) and repairRebuild (all projects after a global
   * table drop). The caller owns the project lock, the maintenance pause, the
   * heartbeat, and the AbortController; this method owns the watcher handoff and
   * the indexProgress bookkeeping (so concurrent searches get a partial-result
   * footer while it runs — Phase 6).
   */
  private async reindexOneProject(
    root: string,
    opts: { reset?: boolean; dryRun?: boolean; rewatch?: boolean },
    signal: AbortSignal,
    onProgress: (info: {
      processed: number;
      indexed: number;
      total: number;
      filePath?: string;
    }) => void,
  ): Promise<InitialSyncResult> {
    if (!this.vectorDb || !this.metaCache) {
      throw new Error("daemon resources not ready");
    }

    // Quiesce the subscription, processor, and any catchup generation before
    // full sync takes deletion authority for this project.
    await this.unwatchProjectWithinOperation(root);

    // Mark this root as full-indexing so concurrent searches get a
    // partial-result footer (Phase 6); seeded at 0/0 until the first tick.
    this.indexProgress.set(root, { processed: 0, total: 0 });
    try {
      return await initialSync({
        projectRoot: root,
        reset: opts.reset,
        dryRun: opts.dryRun,
        vectorDb: this.vectorDb,
        metaCache: this.metaCache,
        signal,
        generation: this.activeGeneration ?? undefined,
        embedMode: this.activeConfig?.embedMode,
        workerPool: this.workerPool ?? undefined,
        onProgress: (info) => {
          this.resetActivity();
          this.indexProgress.set(root, {
            processed: info.processed,
            total: info.total,
          });
          onProgress(info);
        },
      });
    } finally {
      this.indexProgress.delete(root);
      // Re-enable watcher (skip if shutting down)
      if (!this.shuttingDown && opts.rewatch !== false) {
        try {
          await this.watchProjectWithinOperation(root);
        } catch (err) {
          console.error(
            `[daemon] Failed to re-watch ${path.basename(root)}:`,
            err,
          );
        }
      }
    }
  }

  async indexProject(
    root: string,
    conn: net.Socket,
    opts: { reset?: boolean; dryRun?: boolean },
  ): Promise<void> {
    const ac = new AbortController();
    const onClose = () => ac.abort();
    conn.once("close", onClose);
    this.shutdownAbortControllers.add(ac);
    try {
      await this.withProjectLock(root, ac.signal, () =>
        this.runSharedOperation(
          "index-project",
          ac.signal,
          async (operationSignal) => {
            if (!this.vectorDb || !this.metaCache) {
              writeDone(conn, {
                ok: false,
                error: "daemon resources not ready",
              });
              return;
            }

            this.vectorDb.pauseMaintenanceLoop();
            const stopHeartbeat = startHeartbeat(conn);
            let lastProgressTime = 0;
            try {
              const result = await this.reindexOneProject(
                root,
                opts,
                operationSignal,
                (info) => {
                  const now = Date.now();
                  if (now - lastProgressTime < 100) return;
                  lastProgressTime = now;
                  writeProgress(conn, {
                    processed: info.processed,
                    indexed: info.indexed,
                    total: info.total,
                    filePath: info.filePath,
                  });
                },
              );

              if (!opts.dryRun && !result.degraded) {
                const prefix = root.endsWith("/") ? root : `${root}/`;
                const chunkCount = await this.vectorDb.countRowsForPath(prefix);
                const project = getProject(root);
                stampProjectFullSync({
                  root,
                  generation: result.generation,
                  embedMode: result.embedMode,
                  chunkCount,
                  chunkerVersion: opts.reset || project?.status === "registered"
                    ? CONFIG.CHUNKER_VERSION
                    : (project?.chunkerVersion ?? 1),
                  expectedFingerprint:
                    result.registryExpectation.embeddingFingerprint,
                  expectedRebuildId: result.registryExpectation.rebuildId,
                });
                // The pre-stamp rewatch skipped this root while it was still registered.
                if (project?.status === "registered") {
                  try {
                    await this.watchProjectWithinOperation(root);
                  } catch (error) {
                    console.error("[daemon] Failed to watch after first index", error);
                  }
                }
              }

              writeDone(conn, {
                ok: true,
                processed: result.processed,
                indexed: result.indexed,
                total: result.total,
                failedFiles: result.failedFiles,
                degraded: result.degraded,
                scanErrors: result.scanErrors,
                embeddingFingerprint: result.generation.fingerprint,
              });
            } catch (err) {
              const msg = err instanceof Error ? err.message : String(err);
              console.error(
                `[daemon] indexProject failed for ${path.basename(root)}:`,
                msg,
              );
              writeDone(conn, { ok: false, error: msg });
            } finally {
              stopHeartbeat();
              this.vectorDb?.resumeMaintenanceLoop();
            }
          },
        ),
      );
    } finally {
      conn.off("close", onClose);
      this.shutdownAbortControllers.delete(ac);
    }
  }

  /**
   * Global recovery for a physical table-width mismatch (the chosen "global
   * rebuild" strategy): drop the shared `chunks` table and re-index every
   * registered project at the configured dim. The table is fixed-width at
   * creation, so this is the only way to move it from e.g. 384d to 768d after a
   * tier change. Streams per-project progress over `conn`. Each project is
   * reindexed under its own lock with `reset: true`, which also clears that
   * project's stale MetaCache entries so everything re-embeds into the freshly
   * recreated (lazily, at config width) table.
   */
  async repairRebuild(conn: net.Socket): Promise<void> {
    const oldResources = this.resources;
    const metaCache = this.metaCache;
    if (!oldResources || !metaCache) {
      writeDone(conn, { ok: false, error: "daemon resources not ready" });
      return;
    }
    try {
      this.assertHeavyOperationAdmission("repair");
    } catch (error) {
      writeDone(conn, {
        ok: false,
        error:
          error instanceof Error
            ? error.message
            : "repair safety admission failed",
      });
      return;
    }

    const targetConfig = readGlobalConfig();
    const targetGeneration = resolveEmbeddingGeneration(targetConfig);
    const clientAbort = new AbortController();
    let dropCommitted = false;
    let desiredWatchRoots: string[] = [];
    let watchersRestored = false;
    let oldPoolDestroyed = false;
    let oldDbClosed = false;
    const failClosedOldResources = async (lease: StoreLease): Promise<void> => {
      this.ready = false;
      this.resources = null;
      this.vectorDb = null;
      this.workerPool = null;
      if (!oldPoolDestroyed) {
        await oldResources.workerPool
          .destroy({ requireExit: true })
          .catch(() => {});
        oldPoolDestroyed = true;
      }
      if (!oldDbClosed) {
        await oldResources.vectorDb.close().catch(() => {});
        oldDbClosed = true;
      }
      await lease.release().catch(() => {});
    };
    const onClose = () => {
      if (!dropCommitted) clientAbort.abort(new Error("client disconnected"));
    };
    conn.once("close", onClose);
    const stopHeartbeat = startHeartbeat(conn);

    const throwIfPreDropCancelled = (operationSignal: AbortSignal) => {
      if (operationSignal.aborted) throw operationSignal.reason;
      if (!dropCommitted && clientAbort.signal.aborted) {
        throw clientAbort.signal.reason;
      }
    };

    try {
      const result = await this.operations.runExclusive(
        "repair",
        async () => {
          this.assertHeavyOperationAdmission("repair");
          desiredWatchRoots = await this.watcherManager.quiesceAll();
        },
        async (operationSignal) => {
          this.assertHeavyOperationAdmission("repair");
          throwIfPreDropCancelled(operationSignal);
          oldResources.vectorDb.pauseMaintenanceLoop();
          this.searchers.clear();

          writeProgress(conn, {
            phase: "lease",
            message: "waiting for exclusive store ownership",
          });
          let exclusiveLease: StoreLease | null = null;
          try {
            exclusiveLease = await oldResources.vectorDb.upgradeStoreLease(
              AbortSignal.any([operationSignal, clientAbort.signal]),
            );
            throwIfPreDropCancelled(operationSignal);
          } catch (error) {
            if (exclusiveLease) {
              try {
                await oldResources.vectorDb.downgradeStoreLease();
              } catch (downgradeError) {
                await failClosedOldResources(exclusiveLease);
                throw new Error(
                  `Failed to restore shared store ownership: ${String(downgradeError)}`,
                );
              }
            }
            oldResources.vectorDb.resumeMaintenanceLoop();
            throw error;
          }
          if (!exclusiveLease) {
            throw new Error(
              "Exclusive store lease acquisition returned no lease",
            );
          }

          let reservation: ReturnType<typeof reserveProjectsForRebuild>;
          try {
            reservation = reserveProjectsForRebuild(targetGeneration);
          } catch (error) {
            try {
              await oldResources.vectorDb.downgradeStoreLease();
            } catch (downgradeError) {
              await failClosedOldResources(exclusiveLease);
              throw new Error(
                `Failed to restore shared store ownership: ${String(downgradeError)}`,
              );
            }
            oldResources.vectorDb.resumeMaintenanceLoop();
            throw error;
          }
          let targetDb: VectorDB | null = null;
          let targetPool: WorkerPool | null = null;
          let published = false;
          try {
            writeProgress(conn, {
              phase: "prepare",
              rebuildId: reservation.rebuildId,
              projects: reservation.reserved.length,
            });
            await oldResources.workerPool.destroy({ requireExit: true });
            oldPoolDestroyed = true;
            if (oldResources.mlx === "owned") {
              await this.mlxServerManager.stopMlxServer();
            }
            throwIfPreDropCancelled(operationSignal);

            await oldResources.vectorDb.close({
              releaseLease: false,
              requireClosed: true,
            });
            oldDbClosed = true;
            throwIfPreDropCancelled(operationSignal);
            targetDb = this.createVectorDb(
              targetGeneration.vectorDim,
              exclusiveLease,
            );
            markProjectRebuildDropping(reservation);

            try {
              await targetDb.drop();
              dropCommitted = true;
              conn.off("close", onClose);
            } catch (error) {
              // LanceDB does not expose a commit token. Inspect physical state:
              // an absent table means the destructive commit happened; an
              // unreadable state is treated as uncertain and therefore post-drop.
              try {
                dropCommitted = (await targetDb.getSchemaVectorDim()) === null;
              } catch {
                dropCommitted = true;
              }
              if (dropCommitted) conn.off("close", onClose);
              throw error;
            }

            writeProgress(conn, {
              phase: "schema",
              message: "creating target table",
            });
            await targetDb.ensureTable();
            const physicalDim = await targetDb.getSchemaVectorDim();
            if (physicalDim !== targetGeneration.vectorDim) {
              throw new Error(
                `rebuilt table dimension ${physicalDim ?? "missing"} does not match target ${targetGeneration.vectorDim}`,
              );
            }

            if (targetConfig.embedMode === "gpu") {
              await this.ensureAdmittedMlxServer(targetGeneration.mlxModel);
            }
            const targetMlx = this.mlxMode(targetConfig);
            targetPool = this.createWorkerPool(
              targetGeneration,
              targetConfig.embedMode,
            );
            this.publishResourceGeneration(
              targetConfig,
              targetGeneration,
              targetDb,
              targetPool,
              targetMlx,
            );
            published = true;

            let completed = 0;
            const failures: Array<{ root: string; error: string }> = [];
            for (const project of reservation.reserved) {
              if (operationSignal.aborted) throw operationSignal.reason;
              writeProgress(conn, {
                phase: "index",
                root: project.root,
                project: project.name,
                completed,
                totalProjects: reservation.reserved.length,
              });
              try {
                const sync = await this.reindexOneProject(
                  project.root,
                  { reset: true, rewatch: false },
                  operationSignal,
                  (info) =>
                    writeProgress(conn, {
                      phase: "index",
                      root: project.root,
                      project: project.name,
                      processed: info.processed,
                      indexed: info.indexed,
                      total: info.total,
                      filePath: info.filePath,
                    }),
                );
                if (sync.degraded) {
                  throw new Error(
                    `degraded scan (${sync.failedFiles} failed files)`,
                  );
                }
                const prefix = project.root.endsWith("/")
                  ? project.root
                  : `${project.root}/`;
                const chunkCount = await targetDb.countRowsForPath(prefix);
                stampProjectFullSync({
                  root: project.root,
                  name: project.name,
                  generation: sync.generation,
                  embedMode: sync.embedMode,
                  chunkCount,
                  chunkerVersion: CONFIG.CHUNKER_VERSION,
                  expectedFingerprint: targetGeneration.fingerprint,
                  expectedRebuildId: reservation.rebuildId,
                });
                completed++;
              } catch (error) {
                failures.push({
                  root: project.root,
                  error: error instanceof Error ? error.message : String(error),
                });
              }
            }

            await targetDb.downgradeStoreLease();
            targetDb.startMaintenanceLoop((fn) =>
              this.runSharedOperation("store-maintenance", undefined, () =>
                fn(),
              ),
            );

            const currentGeneration = resolveEmbeddingGeneration(
              readGlobalConfig(),
            );
            const configChanged =
              currentGeneration.fingerprint !== targetGeneration.fingerprint;
            if (failures.length === 0) {
              completeProjectRebuild(reservation.rebuildId);
            }
            return {
              completed,
              total: reservation.reserved.length,
              failures,
              configChanged,
              generation: targetGeneration.fingerprint,
            };
          } catch (error) {
            if (!dropCommitted) {
              this.ready = false;
              this.resources = null;
              let recoveryError: unknown;
              await targetPool
                ?.destroy({ requireExit: true })
                .catch((cause) => {
                  recoveryError ??= cause;
                });
              if (targetDb) {
                await targetDb
                  .close({ releaseLease: false, requireClosed: true })
                  .catch((cause) => {
                    recoveryError ??= cause;
                  });
              }
              try {
                restoreProjectsAfterRebuild(reservation);
              } catch (cause) {
                recoveryError ??= cause;
              }

              if (!recoveryError && !oldPoolDestroyed) {
                try {
                  await oldResources.vectorDb.downgradeStoreLease();
                  oldResources.vectorDb.resumeMaintenanceLoop();
                  this.resources = oldResources;
                  this.activeConfig = oldResources.config;
                  this.activeGeneration = oldResources.embedding;
                  this.vectorDb = oldResources.vectorDb;
                  this.workerPool = oldResources.workerPool;
                  this.ready = true;
                } catch (cause) {
                  recoveryError = cause;
                }
              } else if (!recoveryError) {
                let restoredDb: VectorDB | null = null;
                let restoredPool: WorkerPool | null = null;
                try {
                  restoredDb = oldDbClosed
                    ? this.createVectorDb(
                        oldResources.embedding.vectorDim,
                        exclusiveLease,
                      )
                    : oldResources.vectorDb;
                  if (
                    oldResources.config.embedMode === "gpu" &&
                    oldResources.mlx === "owned"
                  ) {
                    await this.ensureAdmittedMlxServer(
                      oldResources.embedding.mlxModel,
                    );
                  }
                  restoredPool = this.createWorkerPool(
                    oldResources.embedding,
                    oldResources.config.embedMode,
                  );
                  await restoredDb.downgradeStoreLease();
                  restoredDb.startMaintenanceLoop((fn) =>
                    this.runSharedOperation(
                      "store-maintenance",
                      undefined,
                      () => fn(),
                    ),
                  );
                  this.publishResourceGeneration(
                    oldResources.config,
                    oldResources.embedding,
                    restoredDb,
                    restoredPool,
                    this.mlxMode(oldResources.config),
                  );
                  this.ready = true;
                } catch (cause) {
                  recoveryError = cause;
                  await restoredPool
                    ?.destroy({ requireExit: true })
                    .catch(() => {});
                  if (restoredDb) {
                    await restoredDb.close().catch(() => {});
                  } else {
                    await exclusiveLease.release().catch(() => {});
                  }
                }
              }

              if (recoveryError) {
                if (!oldPoolDestroyed) {
                  await oldResources.workerPool
                    .destroy({ requireExit: true })
                    .catch((cause) => {
                      recoveryError = new Error(
                        `Pre-drop rebuild pool cleanup failed: ${String(recoveryError)}; ${String(cause)}`,
                      );
                    });
                  oldPoolDestroyed = true;
                }
                if (!oldDbClosed) {
                  await oldResources.vectorDb.close().catch((cause) => {
                    recoveryError = new Error(
                      `Pre-drop rebuild DB cleanup failed: ${String(recoveryError)}; ${String(cause)}`,
                    );
                  });
                  oldDbClosed = true;
                }
                await exclusiveLease.release().catch((cause) => {
                  recoveryError = new Error(
                    `Pre-drop rebuild cleanup failed: ${String(recoveryError)}; ${String(cause)}`,
                  );
                });
                this.resources = null;
                this.vectorDb = null;
                this.workerPool = null;
                this.ready = false;
                throw new Error(
                  `Pre-drop rebuild recovery failed: ${String(error)}; ${String(recoveryError)}`,
                );
              }
            } else {
              this.ready = false;
              this.resources = null;
              this.activeConfig = targetConfig;
              this.activeGeneration = targetGeneration;
              this.vectorDb = targetDb;
              this.workerPool = published ? targetPool : null;
              if (targetDb) {
                await targetDb.downgradeStoreLease().catch(() => {});
              } else {
                await exclusiveLease.release().catch(() => {});
              }
            }
            throw error;
          }
        },
      );

      for (const root of desiredWatchRoots) {
        if (getProject(root)?.status !== "indexed") continue;
        try {
          await this.watcherManager.watchProject(root, { catchup: false });
        } catch (error) {
          result.failures.push({
            root,
            error: `watch restore failed: ${error instanceof Error ? error.message : String(error)}`,
          });
        }
      }
      watchersRestored = true;
      try {
        await this.watcherManager.catchupAll(desiredWatchRoots);
      } catch (error) {
        result.failures.push({
          root: "*",
          error: `watch catchup failed: ${error instanceof Error ? error.message : String(error)}`,
        });
      }

      writeDone(conn, {
        ok: result.failures.length === 0,
        ...result,
        ...(result.configChanged
          ? {
              warning:
                "configured embedding changed during rebuild; another rebuild is required",
            }
          : {}),
      });
    } catch (error) {
      let reportedError: unknown = error;
      if (!dropCommitted && !watchersRestored && this.ready && this.resources) {
        try {
          await this.watcherManager.resumeAll(desiredWatchRoots, {
            catchup: false,
          });
          watchersRestored = true;
          await this.watcherManager.catchupAll(desiredWatchRoots);
        } catch (watchError) {
          this.ready = false;
          this.resources = null;
          reportedError = new Error(
            `Pre-drop rebuild watcher restoration failed: ${String(error)}; ${String(watchError)}`,
          );
        }
      }
      const details =
        reportedError instanceof StoreLeaseTimeoutError
          ? { blockers: reportedError.blockers }
          : {};
      writeDone(conn, {
        ok: false,
        error:
          reportedError instanceof Error
            ? reportedError.message
            : String(reportedError),
        degraded: dropCommitted,
        ...details,
      });
    } finally {
      conn.off("close", onClose);
      stopHeartbeat();
      if (!this.ready) {
        setImmediate(() => void this.shutdown());
      }
    }
  }

  async removeProject(root: string, conn: net.Socket): Promise<void> {
    const ac = new AbortController();
    const onClose = () => ac.abort();
    conn.once("close", onClose);
    this.shutdownAbortControllers.add(ac);
    try {
      await this.withProjectLock(root, ac.signal, () =>
        this.runSharedOperation("remove-project", ac.signal, async () => {
          if (!this.vectorDb || !this.metaCache) {
            writeDone(conn, {
              ok: false,
              error: "daemon resources not ready",
            });
            return;
          }

          const stopHeartbeat = startHeartbeat(conn);
          const wasWatching = this.processors.has(root);
          let unwatched = false;
          try {
            await this.unwatchProjectWithinOperation(root);
            unwatched = true;

            const rootPrefix = root.endsWith("/") ? root : `${root}/`;
            await this.vectorDb.deletePathsWithPrefix(rootPrefix);

            const keys = await this.metaCache.getKeysWithPrefix(rootPrefix);
            for (const key of keys) this.metaCache.delete(key);
            this.watchLeases.release(root);

            writeDone(conn, { ok: true });
          } catch (err) {
            let reportedError = err;
            if (unwatched && wasWatching && !this.shuttingDown) {
              try {
                await this.watchProjectWithinOperation(root);
              } catch (watchError) {
                reportedError = new Error(
                  `Project removal failed: ${String(err)}; watcher restoration failed: ${String(watchError)}`,
                );
              }
            }
            const msg =
              reportedError instanceof Error
                ? reportedError.message
                : String(reportedError);
            console.error(
              `[daemon] removeProject failed for ${path.basename(root)}:`,
              msg,
            );
            writeDone(conn, { ok: false, error: msg });
          } finally {
            stopHeartbeat();
          }
        }),
      );
    } finally {
      conn.off("close", onClose);
      this.shutdownAbortControllers.delete(ac);
    }
  }

  async summarizeProject(
    root: string,
    conn: net.Socket,
    opts: { limit?: number; pathPrefix?: string },
  ): Promise<void> {
    const ac = new AbortController();
    const onClose = () => ac.abort();
    conn.once("close", onClose);
    this.shutdownAbortControllers.add(ac);
    try {
      await this.withProjectLock(root, ac.signal, () =>
        this.runSharedOperation("summarize-project", ac.signal, async () => {
          if (!this.vectorDb) {
            writeDone(conn, {
              ok: false,
              error: "daemon resources not ready",
            });
            return;
          }

          const rootPrefix =
            opts.pathPrefix ?? (root.endsWith("/") ? root : `${root}/`);

          const stopHeartbeat = startHeartbeat(conn);
          let lastProgressTime = 0;
          try {
            const result = await generateSummaries(
              this.vectorDb,
              rootPrefix,
              (done, total) => {
                this.resetActivity();
                const now = Date.now();
                if (now - lastProgressTime < 100) return;
                lastProgressTime = now;
                writeProgress(conn, { summarized: done, total });
              },
              opts.limit,
            );

            writeDone(conn, {
              ok: true,
              summarized: result.summarized,
              remaining: result.remaining,
            });
          } catch (err) {
            const msg = err instanceof Error ? err.message : String(err);
            console.error(
              `[daemon] summarizeProject failed for ${path.basename(root)}:`,
              msg,
            );
            writeDone(conn, { ok: false, error: msg });
          } finally {
            stopHeartbeat();
          }
        }),
      );
    } finally {
      conn.off("close", onClose);
      this.shutdownAbortControllers.delete(ac);
    }
  }

  // --- LLM server management ---

  async llmStart(): Promise<{ ok: boolean; [key: string]: unknown }> {
    return this.runSharedOperation("llm-start", undefined, async () => {
      if (!this.llmServer) return this.llmUnavailable();
      try {
        await this.llmServer.start();
        this.resetActivity();
        if (this.llmServer.remoteHost()) {
          return { ok: true, ...(await this.llmServer.remoteStatus()) };
        }
        return { ok: true, ...this.llmServer.getStatus() };
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        return { ok: false, error: msg };
      }
    });
  }

  async llmStop(): Promise<{ ok: boolean; [key: string]: unknown }> {
    return this.runSharedOperation("llm-stop", undefined, async () => {
      if (!this.llmServer) return this.llmUnavailable();
      try {
        await this.llmServer.stop();
        const host = this.llmServer.remoteHost();
        return host ? { ok: true, remote: true, host } : { ok: true };
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        return { ok: false, error: msg };
      }
    });
  }

  async llmStatus(): Promise<{ ok: boolean; [key: string]: unknown }> {
    if (!this.llmServer) return this.llmUnavailable();
    if (this.llmServer.remoteHost()) {
      return { ok: true, ...(await this.llmServer.remoteStatus()) };
    }
    return { ok: true, ...this.llmServer.getStatus() };
  }

  private llmUnavailable(): { ok: false; error: string } {
    return {
      ok: false,
      error: this.llmConfigError ?? "daemon not initialized",
    };
  }

  llmTouch(): void {
    this.llmServer?.touchIdle();
  }

  async reviewCommit(root: string, commitRef: string): Promise<void> {
    return this.runSharedOperation("review", undefined, async () => {
      this.resetActivity();
      try {
        if (!this.llmServer) {
          if (this.llmConfigError) {
            console.error(`[review] failed: ${this.llmConfigError}`);
          } else {
            console.log("[review] daemon not initialized, skipping");
          }
          return;
        }
        await this.llmServer.ensure();
        const { reviewCommit } = await import("../llm/review");
        const result = await reviewCommit({ commitRef, projectRoot: root });
        console.log(
          `[review] ${result.commit} — ${result.findingCount} finding(s) in ${result.duration}s`,
        );
      } catch (err) {
        console.error(
          `[review] failed: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    });
  }

  resourceSnapshot(): ResourceSnapshot | null {
    return this.lastResourceSnapshot;
  }

  private runHeartbeatMaintenance(sampleFootprint: boolean): void {
    // Both ordinary probes and deferred-recycle ticks check safety first.
    if (!this.checkKernelZonePressure("heartbeat")) return;
    if (sampleFootprint && !this.checkAggregateResources()) return;
    this.maybeRecycle(sampleFootprint);
    if (this.shuttingDown || this.recycling || !sampleFootprint) return;
    void this.mlxServerManager.checkMlxHealth().catch((error) => {
      console.error(
        "[daemon] MLX health/restart refused:",
        error instanceof Error ? error.message : "unknown failure",
      );
    });
    this.processManager.sweepOrphanWorkers();
  }

  private logResourceSnapshot(
    reason: string,
    footprintMb: number | null,
  ): void {
    if (reason.startsWith("paused-"))
      this.lastHostResources = sampleHostResources();
    let lanceCacheBytes: number | null = null;
    try {
      lanceCacheBytes = this.vectorDb?.cacheSizeBytes() ?? null;
    } catch {}
    this.lastResourceSnapshot = buildResourceSnapshot({
      reason,
      footprintMb,
      lanceCacheBytes,
      workers: this.workerCount(),
      pendingFiles: [...this.processors.values()].reduce(
        (sum, processor) => sum + processor.progress.pendingFiles,
        0,
      ),
      operations: this.operations.activeCount,
      maintenance: this.vectorDb?.isMaintenanceActive() ?? false,
      host: this.lastHostResources,
    });
    console.log(
      `[daemon] Resource snapshot: ${JSON.stringify(this.lastResourceSnapshot)}`,
    );
  }

  /**
   * Gracefully hand off to a fresh daemon when this one has grown too old or
   * too large. Only fires when quiet — no active compaction and no in-flight
   * project operations — so a recycle never interrupts indexing work. The
   * successor re-runs catchup on startup, so nothing is lost.
   *
   * "Quiet" alone was not enough: with a dozen watched projects some batch or
   * catchup was in flight at nearly every 5-minute probe, and one daemon ran for
   * 8 days past its 24h limit while its footprint sat at 4 GB. So once a recycle
   * is due it is re-checked every heartbeat to catch a quiet minute, and after
   * RECYCLE_FORCE_AFTER_MS of deferral it proceeds over in-flight project work
   * (shutdown aborts it; the successor's catchup redoes it). Compaction is still
   * waited out — killing it strands scratch files and wastes the rewrite.
   *
   * @param sampleFootprint false on the in-between ticks: `footprint` costs ~50 ms,
   *   so it is only sampled on the 5-minute probe.
   */
  private maybeRecycle(sampleFootprint = true): void {
    if (this.shuttingDown || this.recycling) return;
    const ageMs = process.uptime() * 1000;
    const ageExceeded = MAX_LIFETIME_MS > 0 && ageMs > MAX_LIFETIME_MS;
    let footprintMb: number | null = null;
    if (
      this.recycleDueSinceMs === null &&
      !ageExceeded &&
      sampleFootprint &&
      RSS_WATERMARK_MB > 0
    ) {
      footprintMb = readFootprintMb();
    }
    // The existing five-minute probe also records a baseline for memory soaks;
    // the intervening heartbeat ticks add no footprint probe or snapshot.
    if (sampleFootprint) this.logResourceSnapshot("periodic", footprintMb);
    const footprintExceeded =
      footprintMb !== null &&
      footprintMb > RSS_WATERMARK_MB &&
      // Sampling young daemons is useful; recycling them would loop before
      // their caches have had a chance to settle.
      ageMs > FOOTPRINT_RECYCLE_MIN_AGE_MS;
    if (this.recycleDueSinceMs === null) {
      if (!ageExceeded && !footprintExceeded) return;
      this.recycleDueSinceMs = Date.now();
      this.recycleReason = ageExceeded
        ? `age ${(ageMs / 3_600_000).toFixed(1)}h > ${(MAX_LIFETIME_MS / 3_600_000).toFixed(1)}h`
        : `footprint ${Math.round(footprintMb ?? 0)}MB > ${RSS_WATERMARK_MB}MB`;
      this.logResourceSnapshot("recycle-due", footprintMb);
    }

    // Defer while busy; re-checked on every heartbeat until it goes through.
    if (this.vectorDb?.isMaintenanceActive()) return;
    const busy =
      this.projectMutex.pending > 0 || this.operations.activeCount > 0;
    const deferredMs = Date.now() - this.recycleDueSinceMs;
    if (busy && deferredMs < RECYCLE_FORCE_AFTER_MS) {
      if (Date.now() - this.lastRecycleDeferLogMs >= 30 * 60 * 1000) {
        this.lastRecycleDeferLogMs = Date.now();
        console.log(
          `[daemon] Recycle due (${this.recycleReason}) — deferred ${Math.round(deferredMs / 60_000)}min, busy: ` +
            [
              ...this.operations.activeOperationNames(),
              ...this.projectMutex.pendingKeys().map((k) => path.basename(k)),
            ].join(", "),
        );
      }
      return;
    }

    this.logResourceSnapshot("recycling", footprintMb);
    const forced = busy ? " (forced over in-flight work)" : "";
    console.log(
      `[daemon] Recycling (${this.recycleReason})${forced} — handing off to a fresh daemon`,
    );
    this.recycling = true;
    if (this.serviceUnit) {
      console.log(
        `[daemon] ${this.serviceUnit.name} restarts the daemon (exit ${SERVICE_RECYCLE_EXIT_CODE})`,
      );
      void this.shutdown().finally(() =>
        process.exit(SERVICE_RECYCLE_EXIT_CODE),
      );
      return;
    }
    void this.shutdown({ relaunch: true }).finally(() => process.exit(0));
  }

  /**
   * Stand down before our own write volume exhausts a leaking kernel zone.
   *
   * On macOS 26.5.2 sustained filesystem writes leak `data.kalloc.1024`
   * irreversibly, and exhausting it panics the host with no warning of any kind —
   * the daemon does not get to observe the failure, it just dies with the machine.
   * This host lost three sessions that way before the compactor was identified as
   * the largest write source on it.
   *
   * Warning or unknown readings pause heavy work while bounded reads remain
   * available. Critical readings persist a stop before shutting down so hooks
   * cannot revive the writer. Nothing here reclaims kernel memory.
   *
   * Non-macOS hosts have no such probe. On macOS an unavailable sample is
   * explicitly unknown and cannot authorize further mutation.
   */
  private checkKernelZonePressure(
    action: SafetyStopAction = "pressure-check",
  ): boolean {
    if (this.shuttingDown || this.recycling) return false;
    const pressure = this.hostPressureDeniedReason(action);
    if (pressure?.critical) {
      this.stopForSafety(pressure.reason, true, pressure.diagnostics);
      return false;
    }
    const denied = daemonStartDeniedReason();
    if (denied !== null || pressure !== null) {
      this.pauseWork(denied ?? pressure!.reason);
      return false;
    }
    return this.pausedReason === null;
  }

  private checkAggregateResources(): boolean {
    if (this.shuttingDown || this.recycling || this.pausedReason !== null)
      return false;
    try {
      this.lastHostResources = resourceBudget.check();
      return true;
    } catch (error) {
      const reason =
        error instanceof Error
          ? error.message
          : "aggregate resource admission unavailable";
      if (error instanceof ResourceAdmissionError && error.critical)
        this.stopForSafety(reason, true, error.diagnostics);
      else this.pauseWork(reason);
      return false;
    }
  }

  /** Unknown/warning pauses resource expansion; only known critical shuts down. */
  private hostPressureDeniedReason(
    action: SafetyStopAction = "pressure-check",
  ): {
    reason: string;
    measured: boolean;
    critical: boolean;
    diagnostics: SafetyStopDiagnostics;
  } | null {
    if (process.platform !== "darwin") return null;
    const policy = hostGuardPolicy();
    const probes: PressureProbes = {};
    const diagnostics = () =>
      probeStopDiagnostics("daemon-pressure", action, policy, probes);
    const memory = probeMemoryPressure();
    probes.memoryInitial = memory;
    if (memory.status === "known" && memory.pressure === "critical")
      return {
        reason: `critical OS memory pressure (${formatPressureProbe(memory)})`,
        measured: true,
        critical: true,
        diagnostics: diagnostics(),
      };
    // Paused reads still need the kernel-critical guard, even if OS pressure warns.
    const kernel = probeKernelZoneUsage();
    probes.kernel = kernel;
    if (kernel.status === "known" && kernel.usage.pressure === "critical")
      return {
        reason: `critical kernel pressure: ${formatZoneUsage(kernel.usage)} (${formatPressureProbe(kernel)})`,
        measured: true,
        critical: true,
        diagnostics: diagnostics(),
      };
    const freshMemory = probeMemoryPressure();
    probes.memoryFinal = freshMemory;
    if (freshMemory.status === "known" && freshMemory.pressure === "critical")
      return {
        reason: `critical OS memory pressure (${formatPressureProbe(freshMemory)})`,
        measured: true,
        critical: true,
        diagnostics: diagnostics(),
      };
    if (policy === "critical-only") return null;
    for (const sample of [memory, freshMemory]) {
      if (sample.status !== "known")
        return {
          reason: `OS memory pressure unavailable (${formatPressureProbe(sample)})`,
          measured: false,
          critical: false,
          diagnostics: diagnostics(),
        };
      if (sample.pressure !== "normal")
        return {
          reason: `warn OS memory pressure (${formatPressureProbe(sample)})`,
          measured: true,
          critical: false,
          diagnostics: diagnostics(),
        };
    }
    if (kernel.status !== "known")
      return {
        reason: `kernel pressure unavailable (${formatPressureProbe(kernel)}); heavy work paused`,
        measured: false,
        critical: false,
        diagnostics: diagnostics(),
      };
    if (kernel.usage.pressure !== "ok")
      return {
        reason: `warn kernel pressure: ${formatZoneUsage(kernel.usage)} (${formatPressureProbe(kernel)})`,
        measured: true,
        critical: false,
        diagnostics: diagnostics(),
      };
    return null;
  }

  private stopForSafety(
    reason: string,
    persist = true,
    diagnostics?: SafetyStopDiagnostics,
  ): void {
    // Warning already pauses mutation: a stale index costs less than another
    // host crash. Unknown readings are visible stops, never healthy samples.
    try {
      if (persist) latchSafetyStop(reason, undefined, diagnostics);
    } catch (error) {
      console.error(
        "[daemon] Failed to persist safety stop; stopping anyway:",
        error,
      );
    }

    console.log(
      `[daemon] SAFETY STOP: ${reason}. Containment stays in place across restart; review host health before resuming.`,
    );
    this.recycling = true;
    void this.shutdown().finally(() => process.exit(0));
  }

  /**
   * Wait for admitted operations to settle, but never forever. Every operation
   * has just been aborted; one that still does not return within the grace
   * period is wedged on something shutdown cannot influence, and holding the
   * daemon alive for it only leaves the user with a process that ignores
   * SIGTERM. Resources are released regardless — a wedged op loses its work
   * either way, and the next start reconciles the store.
   */
  private async drainOperationsBounded(
    ...drains: Promise<void>[]
  ): Promise<void> {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<"timeout">((resolve) => {
      timer = setTimeout(() => resolve("timeout"), SHUTDOWN_DRAIN_TIMEOUT_MS);
      timer.unref();
    });
    try {
      const outcome = await Promise.race([
        Promise.all(drains).then(() => "drained" as const),
        timeout,
      ]);
      if (outcome === "timeout") {
        const ops = this.operations.activeOperationNames();
        const locks = this.projectMutex.pendingKeys();
        console.error(
          `[daemon] shutdown drain timed out after ${SHUTDOWN_DRAIN_TIMEOUT_MS / 1000}s — ` +
            `abandoning ${ops.length} operation(s) [${ops.join(", ")}] and ` +
            `${locks.length} project lock(s) [${locks.join(", ")}] to finish shutdown`,
        );
      }
    } finally {
      if (timer) clearTimeout(timer);
    }
  }

  shutdown(opts: { relaunch?: boolean } = {}): Promise<void> {
    if (!this.shutdownPromise) {
      this.shutdownPromise = this.performShutdown(opts);
    }
    return this.shutdownPromise;
  }

  private async performShutdown(opts: { relaunch?: boolean }): Promise<void> {
    this.shuttingDown = true;
    this.ready = false;
    // Before the first await: a worker the stop signal reached directly must
    // not be replaced while the rest of shutdown runs.
    this.workerPool?.beginShutdown();
    const strictResourceShutdown = this.hasUnfinishedRebuild();

    console.log("[daemon] Shutting down...");
    let stage = { name: "start", at: Date.now() };
    const mark = (name: string) => {
      const ms = Date.now() - stage.at;
      if (ms >= 1000)
        console.log(
          `[daemon] shutdown step ${stage.name} took ${(ms / 1000).toFixed(1)}s`,
        );
      stage = { name, at: Date.now() };
      this.shutdownStage = name;
    };

    // Announce graceful shutdown BEFORE dropping the liveness markers below, so a
    // successor spawned during the (possibly long) drain sees the draining marker
    // and defers instead of SIGKILLing us mid-cleanup.
    if (this.ownsControlState) writeDrainingMarker(process.pid);

    // Stop accepting new IPC before draining admitted operations. Existing
    // sockets are destroyed below so their close handlers cancel queued work.
    const server = this.server;
    this.server = null;
    const serverClosed = new Promise<void>((resolve) => {
      if (!server?.listening) {
        resolve();
        return;
      }
      server.close(() => resolve());
    });
    for (const connection of this.connections) connection.end();
    const forceCloseConnections = setTimeout(() => {
      for (const connection of this.connections) connection.destroy();
    }, 1000);
    forceCloseConnections.unref();

    // Drop external liveness markers now so interrupted cleanup cannot leave a
    // fresh-looking daemon that silently blocks its successor.
    if (this.ownsControlState) {
      try {
        fs.unlinkSync(PATHS.daemonSocket);
      } catch {}
      try {
        fs.unlinkSync(PATHS.daemonPidFile);
      } catch {}
    }
    mark("lock release");
    if (this.releaseLock) {
      const release = this.releaseLock;
      this.releaseLock = null;
      try {
        await release();
      } catch {}
    }

    if (this.heartbeatInterval) clearInterval(this.heartbeatInterval);
    this.embeddingMigrations.close();
    if (this.idleInterval) clearInterval(this.idleInterval);
    if (this.cleanupInterval) clearInterval(this.cleanupInterval);
    if (this.boundedCleanupInterval) clearInterval(this.boundedCleanupInterval);
    for (const timer of this.pendingIndexRetryTimers.values()) {
      clearTimeout(timer);
    }
    this.pendingIndexRetryTimers.clear();
    this.pendingIndexRetryCounts.clear();

    // Abort explicit operation controllers, close coordinator admission, and
    // reject queued project waiters. Start these drains before watcher teardown
    // so no timer or socket can admit replacement work.
    for (const ac of this.shutdownAbortControllers) {
      ac.abort(new OperationClosedError());
    }
    // An operation blocked in StoreLease.acquireExclusive (remove, repair)
    // only listens to the VectorDB's own lease abort, which `vectorDb.close()`
    // fires — after the drain below. Fire it now, or a lease that never frees
    // (see known-limitations: recycled-PID reader marker) deadlocks shutdown.
    this.vectorDb?.abortLeaseWaits();
    const operationDrain = this.operations.close();
    const projectDrain = this.projectMutex.close();

    // Abort catchup/recovery and remove each processor before worker teardown.
    mark("watcher quiesce");
    await this.watcherManager.quiesceAll();
    mark("operation drain");
    await this.drainOperationsBounded(
      operationDrain,
      projectDrain,
      ...(this.pausePromise ? [this.pausePromise.catch(() => {})] : []),
    );

    // Stop LLM server if running
    mark("LLM server stop");
    try {
      await this.llmServer?.stop();
    } catch {}

    // Destroy worker pool to prevent orphaned child processes
    mark("worker pool destroy");
    if (this.workerPool) {
      if (strictResourceShutdown) {
        await this.workerPool.destroy({
          requireExit: true,
        });
      } else {
        try {
          await this.workerPool.destroy();
        } catch {}
      }
      this.workerPool = null;
      this.resources = null;
    }
    if (isWorkerPoolInitialized()) {
      try {
        await destroyWorkerPool();
      } catch {}
    }

    // Stop MLX embed server only after worker requests have drained.
    mark("MLX server stop");
    await this.mlxServerManager.stopMlxServer();

    // Unregister all
    for (const root of this.processors.keys()) {
      unregisterWatcherByRoot(root);
    }
    if (this.ownsControlState) {
      // lmdb commits the removals in a later batch; exiting first loses them.
      mark("watcher store unregister");
      if (!(await settlesWithinDrainLimit(unregisterDaemon()))) {
        console.error(
          `[daemon] watcher store removal did not commit within ${SHUTDOWN_DRAIN_TIMEOUT_MS / 1000}s — continuing shutdown`,
        );
      }
    }
    this.processors.clear();

    // Close shared resources
    mark("store close");
    try {
      await this.metaCache?.close();
    } catch {}
    if (strictResourceShutdown) {
      await this.vectorDb?.close({ requireClosed: true });
    } else {
      try {
        await this.vectorDb?.close();
      } catch {}
    }
    mark("socket close");
    await serverClosed;
    clearTimeout(forceCloseConnections);
    this.connections.clear();

    // Hand off to a successor only after every resource is released and the
    // liveness markers (socket/pid/lock) are already gone — so the fresh
    // daemon's singleton check sees a clean slate and opens LanceDB/LMDB
    // without contending with this exiting process.
    if (opts.relaunch && this.ownsControlState) {
      mark("successor spawn");
      const pid = await spawnDaemon();
      console.log(
        `[daemon] Spawned successor daemon${pid ? ` (PID: ${pid})` : " (spawn failed)"}`,
      );
    }

    // Cleanly drained — drop the marker so a later start doesn't defer to a
    // process that's already gone (it self-expires after DRAIN_GRACE_MS anyway).
    if (this.ownsControlState) clearDrainingMarker();
    this.ownsControlState = false;

    mark("complete");
    console.log("[daemon] Shutdown complete");
  }
}
