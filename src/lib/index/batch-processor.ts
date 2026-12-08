import * as path from "node:path";
import { CONFIG } from "../../config";
import type {
  WatchQueueState,
  WatchWorkKind,
} from "../output/index-state-footer";
import type { MetaCache, MetaEntry } from "../store/meta-cache";
import type { VectorRecord } from "../store/types";
import type { VectorDB } from "../store/vector-db";
import { DiskPressureError, isLanceCorruptionError } from "../store/vector-db";
import { isFileCached } from "../utils/cache-check";
import {
  computeContentHash,
  isIndexableFile,
  readFileSnapshot,
} from "../utils/file-utils";
import { debug, log } from "../utils/logger";
import { getProject } from "../utils/project-registry";
import {
  EmbeddingBackendUnavailableError,
  isEmbeddingBackendUnavailable,
} from "../workers/embedding-error";
import type { ProcessFileResult } from "../workers/orchestrator";
import { getWorkerPool, type WorkerPool } from "../workers/pool";
import {
  backgroundEmbeddingClient,
  readBackgroundEmbeddingConfig,
} from "../workers/remote-embedding/client";
import { hardDeadlineMs } from "../workers/task-deadline";
import {
  CURRENT_META_HASH_VERSION,
  isMetaEntryCacheCurrent,
  isOffGeneration,
} from "./cache-coherence";
import { embeddingGenerationMark } from "./embedding-generation";
import type { ReusableEmbedding } from "./embedding-reuse";
import { migrationTarget } from "./embedding-status";
import { ProjectFilePolicy } from "./file-policy";
import {
  keepStoredRows,
  type RowPatch,
  type StoredFileRows,
  writeRows,
} from "./kept-rows";
import { computePathRetry } from "./watcher-batch";

export interface BatchProcessorOptions {
  projectRoot: string;
  vectorDb: VectorDB;
  metaCache: MetaCache;
  workerPool?: WorkerPool;
  onReindex?: (files: number, durationMs: number) => void;
  onActivity?: () => void;
  onBatchSettled?: () => void;
  filePolicy?: ProjectFilePolicy;
  onPolicyChange?: () => void;
  onTerminalFailure?: (absPath: string) => void;
  onPathSuccess?: (absPath: string) => void;
  /** `signal` aborts on close/pause, including while waiting for admission. */
  runOperation?: (
    fn: (signal: AbortSignal) => Promise<void>,
    signal: AbortSignal,
  ) => Promise<void>;
  concurrency?: number;
}

const MAINTENANCE_GRACE_EXPIRED = new DOMException(
  "Maintenance grace expired",
  "AbortError",
);
const WATCHDOG_EXPIRED = new DOMException(
  "Watcher watchdog expired",
  "AbortError",
);
const DEBOUNCE_MS = 2000;
const MAX_RETRIES = 5;
const MAX_BATCH_SIZE = 50;
// A background batch commits what has settled every few files or seconds, so a
// long batch publishes progress and an abort loses at most the files in flight.
const BACKGROUND_COMMIT_FILES = 10;
const BACKGROUND_COMMIT_MS = 30_000;
const MAX_CONSECUTIVE_LIVE_BATCHES = 3;
const SAVE_QUIET_MS = 2000;
const SAVE_MAX_WAIT_MS = 10_000;
type PendingWork = {
  kind: WatchWorkKind;
  queuedAt: number;
  save?: { firstPendingAt: number; lastEventAt: number };
  bypassQuiet?: boolean;
};
const WORK_PRIORITY = { live: 0, catchup: 1, cleanup: 2 };
// Pool priority cannot preempt an active processFile, so keep one worker free
// for latency-sensitive encodeQuery/rerank work during indexing bursts.
const DEFAULT_BATCH_CONCURRENCY = Math.max(1, CONFIG.WORKER_THREADS - 1);
// Files per concurrent task slot. A watcher batch of a handful of small files
// finishes in a second or two on one worker, so fanning it out only makes the
// pool cold-spawn workers (each loads the models, ~1 GB) that are reaped
// unused 60s later. Scale fan-out with the batch instead.
const FILES_PER_BATCH_SLOT = 4;

export class ProjectBatchProcessor {
  readonly projectRoot: string;
  private readonly vectorDb: VectorDB;
  private readonly metaCache: MetaCache;
  private readonly workerPool: WorkerPool;
  private readonly onReindex?: (files: number, durationMs: number) => void;
  private readonly onActivity?: () => void;
  private readonly onBatchSettled?: () => void;
  private readonly onPolicyChange?: () => void;
  private readonly onTerminalFailure?: (absPath: string) => void;
  private readonly onPathSuccess?: (absPath: string) => void;
  private readonly runOperation?: BatchProcessorOptions["runOperation"];
  readonly filePolicy: ProjectFilePolicy;
  private readonly wtag: string;
  private readonly batchTimeoutMs: number;
  private readonly concurrency: number;
  private readonly unsubscribeRemote: () => void;

  private readonly pending = new Map<string, "change" | "unlink">();
  private readonly pendingWork = new Map<string, PendingWork>();
  private activeWork = new Map<string, PendingWork>();
  private liveBatches = 0;
  private nextBackground: "catchup" | "cleanup" = "catchup";
  private readonly retryCount = new Map<string, number>();
  private readonly retryAt = new Map<string, number>();
  private readonly terminalFailures = new Set<string>();
  private readonly forcedReprocess = new Map<string, number>();
  private forceGeneration = 0;
  private debounceTimer: ReturnType<typeof setTimeout> | null = null;
  private debounceDueMs = 0;
  private batchNotBeforeMs = 0;
  private activeBatch: Promise<void> | null = null;
  private processing = false;
  private closed = false;
  private pauseReason: "maintenance-pause" | "watcher-paused" | null = null;
  private currentBatchAc: AbortController | null = null;
  // Lets close/pause cancel a batch still queued behind the project lock;
  // a caller holding that lock while it closes would otherwise wait forever.
  private batchStartAc: AbortController | null = null;
  private lastCorruptionLogMs = 0;
  private backendFailures = 0;
  private backendRetryAt = 0;
  private policyChangedDuringBatch = false;
  /** Rolling window of recent batch outcomes — see `progress`. */
  private readonly recentBatches: { files: number; reindexed: number }[] = [];
  private static readonly RECENT_BATCH_WINDOW = 5;

  constructor(opts: BatchProcessorOptions) {
    this.projectRoot = opts.projectRoot;
    this.vectorDb = opts.vectorDb;
    this.metaCache = opts.metaCache;
    this.workerPool = opts.workerPool ?? getWorkerPool();
    this.onReindex = opts.onReindex;
    this.onActivity = opts.onActivity;
    this.onBatchSettled = opts.onBatchSettled;
    this.onPolicyChange = opts.onPolicyChange;
    this.onTerminalFailure = opts.onTerminalFailure;
    this.onPathSuccess = opts.onPathSuccess;
    this.runOperation = opts.runOperation;
    this.filePolicy =
      opts.filePolicy ?? new ProjectFilePolicy(opts.projectRoot);
    this.wtag = `watch:${path.basename(opts.projectRoot)}`;
    this.concurrency = Math.max(
      1,
      Math.floor(opts.concurrency ?? DEFAULT_BATCH_CONCURRENCY),
    );

    const taskTimeoutMs = (() => {
      const fromEnv = Number.parseInt(
        process.env.GMAX_WORKER_TASK_TIMEOUT_MS ?? "",
        10,
      );
      return Number.isFinite(fromEnv) && fromEnv > 0 ? fromEnv : 120_000;
    })();
    // The batch aborts only when no file settles for this long, and never
    // before the pool's own deadline for one file has passed.
    this.batchTimeoutMs = Math.max(
      Math.ceil(taskTimeoutMs * 1.5),
      120_000,
      hardDeadlineMs(this.workerPool.embedMode === "cpu" ? "cpu" : "gpu") +
        60_000,
    );
    this.unsubscribeRemote = backgroundEmbeddingClient.onSettled(() =>
      this.schedulePendingBatch(0),
    );
  }

  handleFileEvent(
    event: "change" | "unlink",
    absPath: string,
    options?: {
      forceReprocess?: boolean;
      forceDelete?: boolean;
      workKind?: WatchWorkKind;
    },
  ): void {
    if (this.closed) return;
    const normalize = (
      this.filePolicy as ProjectFilePolicy & {
        normalizeEventPath?: (candidate: string) => string | null;
      }
    ).normalizeEventPath;
    const normalized = normalize
      ? normalize.call(this.filePolicy, absPath)
      : this.filePolicy.isLexicallyContained(absPath)
        ? path.resolve(absPath)
        : null;
    if (!normalized) return;
    const isIgnored = (
      this.filePolicy as ProjectFilePolicy & {
        isIgnoredByLoadedPolicy?: (
          candidate: string,
          isDirectory?: boolean,
        ) => boolean;
      }
    ).isIgnoredByLoadedPolicy;
    if (this.filePolicy.isPolicyFile(normalized) && !options?.forceDelete) {
      // The walk never enters a folder policy excludes, so it never reads a
      // policy file inside one: nothing changes and nothing needs a rescan.
      if (isIgnored?.call(this.filePolicy, path.dirname(normalized), true))
        return;
      this.filePolicy.invalidateIgnoreCache();
      if (this.processing) this.policyChangedDuringBatch = true;
      this.onPolicyChange?.();
      return;
    }
    if (
      !isIndexableFile(normalized, 1) &&
      !this.metaCache.get(normalized) &&
      !(event === "unlink" && options?.forceDelete)
    )
      return;
    // A policy-ignored path that was never indexed has nothing to add and
    // nothing to delete. Drop it here rather than after a debounce, a batch
    // slot, and an lstat — transient lock/build files under a gitignored
    // directory can arrive thousands of times a day. Anything with a meta
    // entry still flows through so a policy change can retire its vectors,
    // and forced repairs/deletes bypass the check because they target
    // vectors the meta cache may not know about.
    if (
      isIgnored &&
      !options?.forceDelete &&
      !options?.forceReprocess &&
      !this.metaCache.get(normalized) &&
      isIgnored.call(this.filePolicy, normalized)
    )
      return;
    if (options?.forceReprocess) {
      this.forcedReprocess.set(normalized, ++this.forceGeneration);
    }
    this.retryAt.delete(normalized);
    this.enqueueWork(
      normalized,
      event,
      {
        kind: options?.workKind ?? "live",
        queuedAt: Date.now(),
        bypassQuiet: options?.forceReprocess === true,
      },
      true,
    );
    this.onActivity?.();
    this.scheduleBatch();
  }

  private enqueueWork(
    absPath: string,
    event: "change" | "unlink",
    work: PendingWork,
    freshEvent = false,
  ): void {
    const pending = this.pendingWork.get(absPath);
    const previous = pending ?? this.activeWork.get(absPath);
    const priority =
      !previous || WORK_PRIORITY[work.kind] < WORK_PRIORITY[previous.kind]
        ? work
        : { kind: previous.kind, queuedAt: previous.queuedAt };
    // A save during active work starts a new pending window. Only pending
    // saves merge into it; retries and catchup never refresh the last-save time.
    let save = pending?.save ?? (freshEvent ? undefined : work.save);
    if (freshEvent && event === "unlink") save = undefined;
    else if (freshEvent && work.kind === "live" && !work.bypassQuiet) {
      save = {
        firstPendingAt: pending?.save?.firstPendingAt ?? work.queuedAt,
        lastEventAt: work.queuedAt,
      };
    }
    this.pending.set(absPath, event);
    this.pendingWork.set(absPath, {
      ...priority,
      queuedAt:
        previous?.kind === work.kind
          ? Math.min(previous.queuedAt, work.queuedAt)
          : priority.queuedAt,
      save,
      bypassQuiet: pending?.bypassQuiet || work.bypassQuiet,
    });
  }

  private eligibleAt(absPath: string): number {
    const work = this.pendingWork.get(absPath);
    const save = work?.save;
    const quietAt =
      this.pending.get(absPath) === "change" && !work?.bypassQuiet && save
        ? Math.min(
            save.lastEventAt + SAVE_QUIET_MS,
            save.firstPendingAt + SAVE_MAX_WAIT_MS,
          )
        : 0;
    return Math.max(quietAt, this.retryAt.get(absPath) ?? 0);
  }

  private hasReadyLiveWork(): boolean {
    const now = Date.now();
    for (const [file, work] of this.pendingWork) {
      if (work.kind === "live" && this.eligibleAt(file) <= now) return true;
    }
    return false;
  }

  /** Live (re)index progress: files queued + whether a batch is running.
   *
   *  recentFiles/recentReindexed summarize the last few batches so callers can
   *  tell a real backlog from a queue draining as cache hits. A catchup after an
   *  FSEvents drop queues the whole project — on a large repo that is 10k+ files
   *  clearing at ~0.0s per 50-file batch with 0 reindexed, which is verification,
   *  not pending work. Without this, a large pendingFiles alone reads as "the
   *  index is far behind" and search callers caveat correct results. */
  /** The mark every file must carry while this project migrates, else null. */
  migrationTarget(): string | null {
    return migrationTarget(
      getProject(this.projectRoot),
      this.workerPool.generation,
    );
  }

  get progress(): {
    pendingFiles: number;
    processing: boolean;
    failedFiles: number;
    recentFiles: number;
    recentReindexed: number;
    queue: WatchQueueState;
  } {
    let recentFiles = 0;
    let recentReindexed = 0;
    for (const b of this.recentBatches) {
      recentFiles += b.files;
      recentReindexed += b.reindexed;
    }
    const queue: WatchQueueState = {
      live: 0,
      catchup: 0,
      cleanup: 0,
      activeFiles: this.activeWork.size,
      oldestLiveEditAgeMs: null,
    };
    let oldest = Number.POSITIVE_INFINITY;
    for (const file of this.pending.keys()) {
      const work = this.pendingWork.get(file);
      queue[work?.kind ?? "live"]++;
      if (work?.kind === "live") oldest = Math.min(oldest, work.queuedAt);
    }
    for (const work of this.activeWork.values()) {
      if (work.kind === "live") oldest = Math.min(oldest, work.queuedAt);
    }
    if (Number.isFinite(oldest))
      queue.oldestLiveEditAgeMs = Math.max(0, Date.now() - oldest);
    return {
      pendingFiles: this.pending.size,
      processing: this.processing,
      failedFiles: this.terminalFailures.size,
      recentFiles,
      recentReindexed,
      queue,
    };
  }

  private async loadStoredRows(
    absPath: string,
  ): Promise<StoredFileRows | undefined> {
    // An optimisation only: a failed lookup costs a full rewrite, nothing more.
    try {
      return await this.vectorDb.getStoredRows(absPath);
    } catch (err) {
      debug(
        this.wtag,
        `stored row lookup failed for ${absPath}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return undefined;
    }
  }

  async close(): Promise<void> {
    this.closed = true;
    this.unsubscribeRemote();
    this.batchStartAc?.abort();
    this.currentBatchAc?.abort();
    if (this.debounceTimer) {
      clearTimeout(this.debounceTimer);
      this.debounceTimer = null;
      this.debounceDueMs = 0;
    }
    if (this.activeBatch) {
      await this.activeBatch;
    }
  }

  /**
   * Stop starting batches and let the current one settle, without detaching.
   * Events keep queuing in `pending`; an interrupted batch requeues its
   * unfinished files exactly as on close. A pending timer is kept, since it
   * may carry a corruption or disk-pressure backoff; it starts nothing while
   * paused. Routine maintenance can give already dispatched files a grace
   * period. Explicit pauses cancel immediately. Both wait for writes to settle.
   */
  async pause(graceMs = 0): Promise<void> {
    this.pauseReason = graceMs > 0 ? "maintenance-pause" : "watcher-paused";
    const batch = this.currentBatchAc;
    if (!batch || graceMs <= 0) {
      // A batch waiting for the project lock cannot make progress here.
      this.batchStartAc?.abort();
      batch?.abort();
      await this.activeBatch;
      return;
    }
    const timer = setTimeout(() => {
      log(
        this.wtag,
        `Maintenance grace expired after ${graceMs}ms; cancelling watcher work`,
      );
      batch.abort(MAINTENANCE_GRACE_EXPIRED);
    }, graceMs);
    try {
      await this.activeBatch;
    } finally {
      clearTimeout(timer);
    }
  }

  resume(): void {
    if (!this.pauseReason) return;
    this.pauseReason = null;
    this.schedulePendingBatch();
  }

  private scheduleBatch(delayMs = DEBOUNCE_MS): void {
    if (this.closed || this.pauseReason) return;
    // Keep the project's original batching floor while recalculating the
    // per-path quiet deadlines, which can move either earlier or later.
    if (!this.activeBatch && !this.debounceTimer)
      this.batchNotBeforeMs = Math.max(
        this.batchNotBeforeMs,
        Date.now() + delayMs,
      );
    this.schedulePendingBatch(0);
  }

  private schedulePendingBatch(defaultDelayMs = DEBOUNCE_MS): void {
    try {
      const route = readBackgroundEmbeddingConfig();
      if (
        route.mode === "remote" &&
        route.identity?.generation.fingerprint !==
          this.workerPool.generation.fingerprint
      )
        throw new Error("Remote generation differs from P3");
      backgroundEmbeddingClient.requireAvailable(route);
    } catch {
      if (this.debounceTimer) clearTimeout(this.debounceTimer);
      this.debounceTimer = null;
      this.debounceDueMs = 0;
      return; // Keep pending events; never spin or silently run document models locally.
    }
    if (this.closed || this.pauseReason) return;
    const now = Date.now();
    if (defaultDelayMs > 0)
      this.batchNotBeforeMs = Math.max(
        this.batchNotBeforeMs,
        now + defaultDelayMs,
      );
    // The active batch (including a mutex waiter) schedules after settling.
    if (this.activeBatch) return;
    let next = Number.POSITIVE_INFINITY;
    for (const absPath of this.pending.keys())
      next = Math.min(next, this.eligibleAt(absPath));
    if (!Number.isFinite(next)) {
      if (this.debounceTimer) clearTimeout(this.debounceTimer);
      this.debounceTimer = null;
      this.debounceDueMs = 0;
      return;
    }
    const dueMs = Math.max(
      now,
      next,
      this.batchNotBeforeMs,
      this.backendRetryAt,
    );
    if (this.debounceTimer && this.debounceDueMs === dueMs) return;
    if (this.debounceTimer) clearTimeout(this.debounceTimer);
    this.debounceDueMs = dueMs;
    this.debounceTimer = setTimeout(() => {
      this.debounceTimer = null;
      this.debounceDueMs = 0;
      this.startBatch();
    }, dueMs - now);
  }

  private startBatch(): void {
    if (this.activeBatch || this.pauseReason) return;
    const execute = (signal: AbortSignal) => this.processBatch(signal);
    const startAc = new AbortController();
    this.batchStartAc = startAc;
    const run = (
      this.runOperation
        ? this.runOperation(execute, startAc.signal)
        : execute(startAc.signal)
    ).catch((err) => {
      if ((err as Error)?.name === "AbortError")
        log(this.wtag, "Batch cancelled during shutdown");
      else console.error(`[${this.wtag}] Batch processing failed:`, err);
    });
    this.activeBatch = run;
    void run.finally(() => {
      if (this.activeBatch === run) this.activeBatch = null;
      if (this.batchStartAc === startAc) this.batchStartAc = null;
      this.schedulePendingBatch(0);
    });
  }

  private async processBatch(operationSignal: AbortSignal): Promise<void> {
    if (
      this.closed ||
      this.pauseReason ||
      this.processing ||
      this.pending.size === 0
    )
      return;

    const diskPressure = this.vectorDb.checkDiskPressure();
    if (diskPressure === "critical") {
      log(
        this.wtag,
        "Disk critically low — applying deletions and deferring indexing",
      );
    }

    const batch = new Map<string, "change" | "unlink">();
    const batchForceGenerations = new Map<string, number>();
    const batchWork = new Map<string, PendingWork>();
    const now = Date.now();
    const ready: Record<WatchWorkKind, string[]> = {
      live: [],
      catchup: [],
      cleanup: [],
    };
    for (const absPath of this.pending.keys()) {
      if (this.eligibleAt(absPath) > now) continue;
      const kind = this.pendingWork.get(absPath)?.kind ?? "live";
      if (ready[kind].length < MAX_BATCH_SIZE) ready[kind].push(absPath);
    }
    const background = ready[this.nextBackground].length
      ? this.nextBackground
      : this.nextBackground === "catchup"
        ? "cleanup"
        : "catchup";
    const fairBackground =
      ready.live.length > 0 &&
      ready[background].length > 0 &&
      this.liveBatches >= MAX_CONSECUTIVE_LIVE_BATCHES;
    const kind: WatchWorkKind =
      ready.live.length > 0 && !fairBackground ? "live" : background;
    const limit = fairBackground ? 1 : MAX_BATCH_SIZE;
    for (const absPath of ready[kind].slice(0, limit)) {
      const event = this.pending.get(absPath)!;
      batch.set(absPath, event);
      batchWork.set(
        absPath,
        this.pendingWork.get(absPath) ?? { kind, queuedAt: now },
      );
      const forceGeneration = this.forcedReprocess.get(absPath);
      if (forceGeneration !== undefined) {
        batchForceGenerations.set(absPath, forceGeneration);
      }
    }
    if (batch.size === 0) {
      this.schedulePendingBatch(0);
      return;
    }

    this.processing = true;
    this.activeWork = batchWork;
    if (kind === "live") this.liveBatches++;
    else {
      this.liveBatches = 0;
      this.nextBackground = kind === "catchup" ? "cleanup" : "catchup";
    }

    const batchAc = new AbortController();
    const abortBatch = () => batchAc.abort(operationSignal.reason);
    if (operationSignal.aborted) abortBatch();
    else operationSignal.addEventListener("abort", abortBatch, { once: true });
    this.currentBatchAc = batchAc;
    let batchTimeout: NodeJS.Timeout | undefined;
    const armBatchTimeout = () => {
      clearTimeout(batchTimeout);
      batchTimeout = setTimeout(() => {
        log(
          this.wtag,
          `Batch made no progress for ${this.batchTimeoutMs}ms, aborting`,
        );
        batchAc.abort(WATCHDOG_EXPIRED);
      }, this.batchTimeoutMs);
    };
    armBatchTimeout();

    for (const key of batch.keys()) {
      this.pending.delete(key);
      this.pendingWork.delete(key);
      this.retryAt.delete(key);
    }
    const filenames = [...batch.keys()].map((p) => path.basename(p));
    log(
      this.wtag,
      `Processing ${batch.size} changed files: ${filenames.join(", ")}`,
    );

    const start = Date.now();
    let reindexed = 0;
    let settled = 0;
    let requeued = 0;
    let backoffOverrideMs = 0;

    try {
      // No lock needed — daemon is the single writer to LanceDB/MetaCache
      const pool = this.workerPool;
      const generationTarget = this.migrationTarget();
      const generationMark = embeddingGenerationMark(pool.generation);
      const deletes: string[] = [];
      const vectors: VectorRecord[] = [];
      const keptIds: string[] = [];
      const patches: RowPatch[] = [];
      const metaUpdates = new Map<string, MetaEntry>();
      const metaDeletes: string[] = [];
      const completed = new Set<string>();
      const retryFailures = new Set<string>();
      let backendUnavailable = false;
      const requeuePath = (
        absPath: string,
        event: "change" | "unlink",
        failed: boolean,
      ) => {
        if (this.pending.has(absPath)) {
          this.enqueueWork(
            absPath,
            this.pending.get(absPath)!,
            batchWork.get(absPath)!,
          );
          return;
        }
        if (failed) {
          const retry = computePathRetry(
            this.retryCount.get(absPath) ?? 0,
            MAX_RETRIES,
            DEBOUNCE_MS,
          );
          if (!retry.retry) {
            log(
              this.wtag,
              `Dropped ${path.basename(absPath)} after ${MAX_RETRIES} retries`,
            );
            this.retryCount.delete(absPath);
            this.retryAt.delete(absPath);
            this.terminalFailures.add(absPath);
            this.onTerminalFailure?.(absPath);
            return;
          }
          this.retryCount.set(absPath, retry.failures);
          this.retryAt.set(absPath, Date.now() + retry.backoffMs);
        }
        this.enqueueWork(absPath, event, batchWork.get(absPath)!);
      };

      let stopDispatch: string | undefined;
      const fileDeferrals = new Map<string, string>();
      // Keep the batch summary bounded regardless of the number of paths.
      const requeueReasons = new Map<string, number>();
      const countRequeue = (reason: string) => {
        requeued++;
        requeueReasons.set(reason, (requeueReasons.get(reason) ?? 0) + 1);
      };
      const cancellationReason = () => {
        if (batchAc.signal.reason === MAINTENANCE_GRACE_EXPIRED)
          return "maintenance-grace-expired";
        if (batchAc.signal.reason === WATCHDOG_EXPIRED)
          return "watchdog-expired";
        return "cancelled";
      };

      const markSucceeded = (absPath: string) => {
        const processedForce = batchForceGenerations.get(absPath);
        if (
          processedForce !== undefined &&
          this.forcedReprocess.get(absPath) === processedForce
        ) {
          this.forcedReprocess.delete(absPath);
        }
        this.retryCount.delete(absPath);
        this.retryAt.delete(absPath);
        this.terminalFailures.delete(absPath);
        this.onPathSuccess?.(absPath);
      };

      // Background batches commit settled embeddings as they go. Pure deletes
      // wait for the end-of-batch authority check, as before.
      let committedReindexed = 0;
      let lastCommitAt = start;
      let commitChain: Promise<void> = Promise.resolve();
      const reindexedTotal = () => reindexed + committedReindexed;
      const takeSettled = () => {
        const pure = new Set(metaDeletes);
        const commitDeletes: string[] = [];
        for (let i = deletes.length - 1; i >= 0; i--) {
          if (!pure.has(deletes[i]))
            commitDeletes.push(...deletes.splice(i, 1));
        }
        const taken = {
          vectors: vectors.splice(0, vectors.length),
          keptIds: keptIds.splice(0, keptIds.length),
          patches: patches.splice(0, patches.length),
          deletes: commitDeletes,
          meta: new Map(metaUpdates),
          reindexed,
          elapsed: Date.now() - lastCommitAt,
        };
        metaUpdates.clear();
        committedReindexed += reindexed;
        reindexed = 0;
        lastCommitAt = Date.now();
        return taken;
      };
      const writeSettled = async (taken: ReturnType<typeof takeSettled>) => {
        await writeRows(
          this.vectorDb,
          {
            records: taken.vectors,
            keptIds: taken.keptIds,
            patches: taken.patches,
          },
          taken.deletes,
        );
        const replaced = new Set(taken.deletes);
        for (const [p, entry] of taken.meta) {
          this.metaCache.put(p, entry, replaced.has(p));
          completed.delete(p);
          batch.delete(p);
          markSucceeded(p);
        }
        if (taken.reindexed > 0)
          this.onReindex?.(taken.reindexed, taken.elapsed);
      };
      const maybeCommitSettled = () => {
        if (
          kind === "live" ||
          diskPressure === "critical" ||
          metaUpdates.size === 0 ||
          (metaUpdates.size < BACKGROUND_COMMIT_FILES &&
            Date.now() - lastCommitAt < BACKGROUND_COMMIT_MS)
        )
          return;
        const taken = takeSettled();
        commitChain = commitChain.then(() => writeSettled(taken));
        commitChain.catch(() => {
          stopDispatch = "write-failure";
        });
      };
      const processOne = async (
        absPath: string,
        event: "change" | "unlink",
      ): Promise<void> => {
        // Reclassify every event at apply time. A catchup-derived unlink may be
        // stale if the file was recreated after its directory was scanned.
        try {
          const classification = await this.filePolicy.classifyFile(absPath);
          if (classification.status === "error") {
            console.error(
              `[${this.wtag}] Policy could not classify ${absPath}:`,
              classification.error,
            );
            retryFailures.add(absPath);
            return;
          }
          if (
            classification.status === "excluded" ||
            classification.status === "missing"
          ) {
            if (event === "unlink" || this.metaCache.get(absPath)) {
              deletes.push(absPath);
              metaDeletes.push(absPath);
              reindexed++;
            }
            completed.add(absPath);
            return;
          }
          const stats = classification.stat;

          if (diskPressure === "critical") {
            fileDeferrals.set(absPath, "disk-pressure");
            return;
          }

          const cached = this.metaCache.get(absPath);
          // A file from another generation is re-embedded whole even on a
          // plain edit: its stored vectors must not be reused.
          const forceReprocess =
            batchForceGenerations.has(absPath) ||
            isOffGeneration(cached, generationTarget);
          const cacheCurrent = isMetaEntryCacheCurrent(
            cached,
            absPath,
            generationTarget,
          );
          if (!forceReprocess && cacheCurrent && isFileCached(cached, stats)) {
            completed.add(absPath);
            return;
          }

          // Fast path: if only mtime changed but size matches and we have a hash,
          // verify in-process instead of dispatching to a worker (~220ms saved).
          if (
            !forceReprocess &&
            cached?.docStatusRefresh !== "pending" &&
            cached?.hash &&
            cached.size === stats.size
          ) {
            const snapshot = await readFileSnapshot(absPath, {
              projectRoot: this.projectRoot,
            });
            if (
              snapshot.size !== stats.size ||
              snapshot.mtimeMs !== stats.mtimeMs
            ) {
              throw new Error("File changed after policy classification");
            }
            const hash = computeContentHash(snapshot.buffer, absPath);
            if (hash === cached.hash) {
              metaUpdates.set(absPath, {
                ...cached,
                mtimeMs: snapshot.mtimeMs,
              });
              completed.add(absPath);
              return;
            }
          }

          // A forced reprocess is a repair; it must not trust what is stored.
          const stored =
            !forceReprocess && cached?.hasVectors !== false && cached?.hash
              ? await this.loadStoredRows(absPath)
              : undefined;
          const fileStart = Date.now();
          const route = readBackgroundEmbeddingConfig();
          if (
            route.mode === "remote" &&
            route.identity?.generation.fingerprint !==
              pool.generation.fingerprint
          )
            throw new EmbeddingBackendUnavailableError(
              "Remote generation differs from P3",
            );
          backgroundEmbeddingClient.requireAvailable(route);
          let result = await pool.processFile(
            {
              path: absPath,
              absolutePath: absPath,
              projectRoot: this.projectRoot,
              remoteEmbedding: route.mode === "remote",
              ...(stored?.embeddings.size
                ? { reusableKeys: Array.from(stored.embeddings.keys()) }
                : {}),
            },
            batchAc.signal,
          );
          result = await backgroundEmbeddingClient.complete(
            result,
            route,
            batchAc.signal,
          );
          if (route.mode === "remote") {
            const fresh = await readFileSnapshot(absPath, {
              projectRoot: this.projectRoot,
            });
            if (
              fresh.size !== result.size ||
              fresh.mtimeMs !== result.mtimeMs ||
              computeContentHash(fresh.buffer, absPath) !== result.hash
            ) {
              retryFailures.add(absPath);
              return;
            }
          }
          applyReusedEmbeddings(result, stored?.embeddings);
          const rows = keepStoredRows(
            result.vectors,
            result.reused?.map((r) => r.index) ?? [],
            stored?.rows,
          );
          log(
            this.wtag,
            `Embedded ${path.basename(absPath)}: ${result.vectors.length} chunks, ${result.reused?.length ?? 0} reused, ${rows.keptIds.length + rows.patches.length} kept (${rows.patches.length} moved), ${rows.records.length} written (${((Date.now() - fileStart) / 1000).toFixed(1)}s)`,
          );

          // Policy and filesystem state can change while embedding is in
          // flight. Never commit a result that no longer describes the path.
          const current = await this.filePolicy.classifyFile(absPath);
          if (current.status === "error") {
            retryFailures.add(absPath);
            return;
          }
          if (current.status === "excluded" || current.status === "missing") {
            deletes.push(absPath);
            metaDeletes.push(absPath);
            reindexed++;
            completed.add(absPath);
            return;
          }
          if (
            current.stat.mtimeMs !== result.mtimeMs ||
            current.stat.size !== result.size
          ) {
            retryFailures.add(absPath);
            return;
          }

          const metaEntry: MetaEntry = {
            hash: result.hash,
            mtimeMs: result.mtimeMs,
            size: result.size,
            hashVersion: CURRENT_META_HASH_VERSION,
            hasVectors: result.vectors.length > 0,
            generation: generationMark,
          };

          if (
            !forceReprocess &&
            cacheCurrent &&
            cached.hash === result.hash &&
            cached.hasVectors === result.vectors.length > 0
          ) {
            metaUpdates.set(absPath, metaEntry);
            completed.add(absPath);
            return;
          }

          if (result.shouldDelete) {
            deletes.push(absPath);
            metaUpdates.set(absPath, metaEntry);
            reindexed++;
            completed.add(absPath);
            return;
          }

          deletes.push(absPath);
          vectors.push(...rows.records);
          keptIds.push(...rows.keptIds);
          patches.push(...rows.patches);
          metaUpdates.set(absPath, metaEntry);
          reindexed++;
          completed.add(absPath);
        } catch (err) {
          if (batchAc.signal.aborted) {
            fileDeferrals.set(absPath, cancellationReason());
            return;
          }
          const code = (err as NodeJS.ErrnoException)?.code;
          if (isEmbeddingBackendUnavailable(err)) {
            backendUnavailable = true;
            fileDeferrals.set(absPath, "embedding-backend-unavailable");
            stopDispatch = "embedding-backend-unavailable";
            return;
          }
          if (code === "ENOENT") {
            deletes.push(absPath);
            metaDeletes.push(absPath);
            reindexed++;
            completed.add(absPath);
          } else {
            console.error(`[${this.wtag}] Failed to process ${absPath}:`, err);
            if (!pool.isHealthy()) {
              console.error(
                `[${this.wtag}] Worker pool unhealthy, aborting batch`,
              );
              fileDeferrals.set(absPath, "worker-pool-unhealthy");
              stopDispatch = "worker-pool-unhealthy";
              return;
            }
            retryFailures.add(absPath);
          }
        } finally {
          settled++;
          armBatchTimeout();
          maybeCommitSettled();
          if (
            batch.size > 10 &&
            (settled % 10 === 0 || settled === batch.size)
          ) {
            log(
              this.wtag,
              `Progress: ${settled}/${batch.size} (${reindexed} reindexed)`,
            );
          }
        }
      };

      const batchConcurrency = Math.min(
        readBackgroundEmbeddingConfig().mode === "remote"
          ? 1
          : kind === "live"
            ? this.concurrency
            : Math.min(
                this.concurrency,
                pool.backgroundIndexingAllowance?.() ?? 1,
              ),
        Math.max(1, Math.ceil(batch.size / FILES_PER_BATCH_SLOT)),
      );
      const activeTasks: Promise<void>[] = [];
      const schedule = async (task: () => Promise<void>): Promise<void> => {
        const taskPromise = task();
        activeTasks.push(taskPromise);
        const removeActiveTask = () => {
          const index = activeTasks.indexOf(taskPromise);
          if (index !== -1) activeTasks.splice(index, 1);
        };
        void taskPromise.then(removeActiveTask, removeActiveTask);
        if (activeTasks.length >= batchConcurrency) {
          await Promise.race(activeTasks);
        }
      };

      let dispatchYield: string | undefined;
      for (const [absPath, event] of batch) {
        if (this.pauseReason || batchAc.signal.aborted || stopDispatch) {
          dispatchYield = batchAc.signal.aborted
            ? cancellationReason()
            : (this.pauseReason ?? stopDispatch);
          break;
        }
        // Background work yields to a waiting live edit once a file has
        // settled; the files in flight finish and the rest are requeued. A
        // single fairness file still runs during continuous live traffic.
        if (
          kind !== "live" &&
          settled > 0 &&
          !fairBackground &&
          this.hasReadyLiveWork()
        ) {
          dispatchYield = "live-edit-yield";
          break;
        }
        await schedule(() => processOne(absPath, event));
      }
      await Promise.allSettled(activeTasks);
      await commitChain;

      if (backendUnavailable) {
        this.backendFailures++;
        const backoffMs = Math.min(
          60_000,
          5_000 * 2 ** Math.min(this.backendFailures - 1, 4),
        );
        this.backendRetryAt = Date.now() + backoffMs;
        log(
          this.wtag,
          `Embedding backend unavailable — preserving file retry budgets; retry in ${backoffMs / 1000}s`,
        );
      } else {
        this.backendFailures = 0;
        this.backendRetryAt = 0;
      }

      const pureDeleteCandidates = new Set(metaDeletes);
      const authoritativeMetaDeletes = new Set<string>();
      for (const absPath of pureDeleteCandidates) {
        const current = await this.filePolicy.classifyFile(absPath);
        if (current.status === "missing" || current.status === "excluded") {
          authoritativeMetaDeletes.add(absPath);
          continue;
        }
        completed.delete(absPath);
        fileDeferrals.set(absPath, "delete-recheck");
        batch.set(absPath, "change");
        if (current.status === "error") retryFailures.add(absPath);
      }

      // Requeue files that didn't reach a terminal outcome. This includes the
      // file whose worker was in flight when the batch was aborted.
      for (const [absPath, event] of batch) {
        if (!completed.has(absPath)) {
          const failed = retryFailures.has(absPath);
          countRequeue(
            fileDeferrals.get(absPath) ??
              (failed ? "file-retry" : (dispatchYield ?? "unfinished")),
          );
          requeuePath(absPath, event, failed);
        }
      }
      if (diskPressure === "critical" && this.pending.size > 0) {
        backoffOverrideMs = 60_000;
      }

      // Pure deletes are classified once more after the insert, right before
      // their rows go.
      await writeRows(
        this.vectorDb,
        { records: vectors, keptIds, patches },
        async () => {
          for (const absPath of [...authoritativeMetaDeletes]) {
            const current = await this.filePolicy.classifyFile(absPath);
            if (current.status === "missing" || current.status === "excluded") {
              continue;
            }
            authoritativeMetaDeletes.delete(absPath);
            completed.delete(absPath);
            batch.set(absPath, "change");
            countRequeue("delete-recheck");
            requeuePath(absPath, "change", current.status === "error");
          }
          return deletes.filter(
            (absPath) =>
              !pureDeleteCandidates.has(absPath) ||
              authoritativeMetaDeletes.has(absPath),
          );
        },
      );

      // Update MetaCache
      const replaced = new Set(deletes);
      for (const [p, entry] of metaUpdates) {
        this.metaCache.put(p, entry, replaced.has(p));
      }
      for (const p of authoritativeMetaDeletes) {
        this.metaCache.delete(p);
      }

      const duration = Date.now() - start;
      if (reindexed > 0) {
        this.onReindex?.(reindexed, Date.now() - lastCommitAt);
      }
      this.recentBatches.push({ files: settled, reindexed: reindexedTotal() });
      if (
        this.recentBatches.length > ProjectBatchProcessor.RECENT_BATCH_WINDOW
      ) {
        this.recentBatches.shift();
      }
      const remaining = this.pending.size;
      const reasons = [...requeueReasons]
        .map(([reason, count]) => `${reason}=${count}`)
        .join(", ");
      log(
        this.wtag,
        `Batch complete: ${settled} settled, ${reindexedTotal()} reindexed, ${requeued} requeued (${(duration / 1000).toFixed(1)}s)${remaining > 0 ? ` — ${remaining} remaining` : ""}${reasons ? ` — reasons: ${reasons}` : ""}`,
      );
      for (const absPath of completed) markSucceeded(absPath);

      // Trigger compaction if fragments are accumulating
      if (reindexedTotal() > 0 && diskPressure !== "critical") {
        try {
          await this.vectorDb.compactIfNeeded();
        } catch (e) {
          log(this.wtag, `Post-batch compaction failed: ${e}`);
        }
      }
    } catch (err) {
      // Disk pressure: requeue without counting as retries (not the file's fault)
      const code = (err as NodeJS.ErrnoException)?.code;
      if (
        err instanceof DiskPressureError ||
        (diskPressure === "critical" && code === "ENOSPC")
      ) {
        for (const [absPath, event] of batch) {
          if (this.terminalFailures.has(absPath)) continue;
          if (!this.pending.has(absPath)) {
            this.enqueueWork(absPath, event, batchWork.get(absPath)!);
          }
        }
        log(this.wtag, "Disk pressure — requeued batch, will retry in 60s");
        // Use batchTimeoutMs slot to signal finally not to reschedule at 2s
        backoffOverrideMs = 60_000;
      } else if (isLanceCorruptionError(err)) {
        // Manifest references a missing fragment — retrying every 2s burns CPU
        // and floods logs without making progress. Log once per hour, preserve
        // non-terminal events, and back off 30 min for manual recovery.
        const now = Date.now();
        if (now - this.lastCorruptionLogMs > 60 * 60 * 1000) {
          this.lastCorruptionLogMs = now;
          const msg = err instanceof Error ? err.message : String(err);
          console.error(
            `[${this.wtag}] DATA CORRUPTION: LanceDB manifest references a missing fragment. ` +
              `Backing off this project's batch processor for 30 min. ` +
              `Preserve the store for diagnosis, then run 'gmax repair --rebuild' only when whole-corpus replacement is intended. Original: ${msg}`,
          );
        }
        for (const [absPath, event] of batch) {
          if (this.terminalFailures.has(absPath)) continue;
          if (!this.pending.has(absPath))
            this.enqueueWork(absPath, event, batchWork.get(absPath)!);
        }
        backoffOverrideMs = 30 * 60 * 1000;
      } else {
        console.error(`[${this.wtag}] Batch processing failed:`, err);
        let dropped = 0;
        const droppedPaths: string[] = [];
        for (const [absPath, event] of batch) {
          if (this.terminalFailures.has(absPath)) continue;
          if (this.pending.has(absPath)) continue;
          const retry = computePathRetry(
            this.retryCount.get(absPath) ?? 0,
            MAX_RETRIES,
            DEBOUNCE_MS,
          );
          if (!retry.retry) {
            this.retryCount.delete(absPath);
            this.retryAt.delete(absPath);
            this.terminalFailures.add(absPath);
            this.onTerminalFailure?.(absPath);
            dropped++;
            droppedPaths.push(absPath);
            continue;
          }
          this.retryCount.set(absPath, retry.failures);
          this.retryAt.set(absPath, Date.now() + retry.backoffMs);
          this.enqueueWork(absPath, event, batchWork.get(absPath)!);
        }
        if (dropped > 0) {
          log(
            this.wtag,
            `Dropped ${dropped} file(s) after ${MAX_RETRIES} retries: ${droppedPaths.map((p) => path.basename(p)).join(", ")}`,
          );
        }
        backoffOverrideMs = 0;
      }
    } finally {
      clearTimeout(batchTimeout);
      operationSignal.removeEventListener("abort", abortBatch);
      this.currentBatchAc = null;
      this.processing = false;
      if (this.policyChangedDuringBatch) {
        this.policyChangedDuringBatch = false;
        for (const absPath of batch.keys()) {
          if (!this.pending.has(absPath)) {
            this.retryCount.delete(absPath);
            this.retryAt.delete(absPath);
            this.enqueueWork(absPath, "change", batchWork.get(absPath)!);
          }
        }
      }
      this.activeWork = new Map();
      if (!this.closed && this.pending.size > 0) {
        if (backoffOverrideMs > 0)
          this.batchNotBeforeMs = Math.max(
            this.batchNotBeforeMs,
            Date.now() + backoffOverrideMs,
          );
        this.schedulePendingBatch(backoffOverrideMs > 0 ? 0 : DEBOUNCE_MS);
      }
      if (!this.closed) this.onBatchSettled?.();
    }
  }
}

/**
 * Fill the records a worker left unembedded from the embeddings offered to it.
 * Throws when one cannot be filled, so the file is retried rather than stored
 * with an empty vector.
 */
export function applyReusedEmbeddings(
  result: ProcessFileResult,
  reusable: Map<string, ReusableEmbedding> | undefined,
): void {
  if (!result.reused?.length) return;
  for (const { index, key } of result.reused) {
    const record = result.vectors[index];
    const embedding = reusable?.get(key);
    if (!record || !embedding) {
      throw new Error(
        `worker reused an embedding that was not offered (chunk ${index})`,
      );
    }
    record.vector = embedding.vector;
    record.colbert = embedding.colbert;
    record.colbert_scale = embedding.colbert_scale;
    record.pooled_colbert_48d = embedding.pooled_colbert_48d;
    record.doc_token_ids = embedding.doc_token_ids;
  }
}
