import * as path from "node:path";
import { ProjectBatchProcessor } from "../index/batch-processor";
import { reconcileMetaEntry } from "../index/cache-coherence";
import { ProjectFilePolicy } from "../index/file-policy";
import { reconcileProject, WatcherSubscription } from "../index/watcher-core";
import {
  CoverageGap,
  FSEVENTS_GAP_SCAN_INTERVAL_MS,
} from "../index/watcher-errors";
import { WatcherRecoveryTracker } from "../index/watcher-recovery";
import type { IndexState } from "../output/index-state-footer";
import type { MetaCache } from "../store/meta-cache";
import type { VectorDB } from "../store/vector-db";
import { computeContentHash, readFileSnapshot } from "../utils/file-utils";
import { debug as dbg } from "../utils/logger";
import { getProject, registerProject } from "../utils/project-registry";
import {
  registerWatcher,
  unregisterWatcherByRoot,
} from "../utils/watcher-store";
import type { WorkerPool } from "../workers/pool";

// Watcher health windows used for FSEvents auto-recovery.
// Poll mode is the expensive state (a full catchup scan every 5 min), and in
// practice the first reattach attempt succeeds once the burst that caused the
// overflows has passed. Probe often; a failed probe just drops back to polling.
const FSEVENTS_RECOVERY_INTERVAL_MS = 15 * 60 * 1000;
const FSEVENTS_HEALTH_WINDOW_MS = 5 * 60 * 1000; // 5 min of quiet = "healthy"
// Terminal subscription failures can arrive in bursts. Every
// recovery inside this window folds into one deferred catchup scan instead of
// each rescanning the project (~25s on a 26k-file tree) or skipping outright
// and leaving its drop window uncovered.
const CATCHUP_COOLDOWN_MS = 5 * 60 * 1000;

interface ActiveCatchup {
  controller: AbortController;
  dirty: boolean;
  promise: Promise<void>;
}

function abortableDelay(ms: number, signal: AbortSignal): Promise<void> {
  if (signal.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    const timer = setTimeout(finish, ms);
    function finish() {
      clearTimeout(timer);
      signal.removeEventListener("abort", finish);
      resolve();
    }
    signal.addEventListener("abort", finish, { once: true });
  });
}

export interface WatcherManagerDeps {
  /** Shared with the daemon (read by search/indexState/shutdown). */
  processors: Map<string, ProjectBatchProcessor>;
  getVectorDb: () => VectorDB | null;
  getMetaCache: () => MetaCache | null;
  getWorkerPool?: () => WorkerPool | null;
  getShuttingDown: () => boolean;
  /** Reset the daemon's idle timer. */
  touchActivity: () => void;
  /** A batch or catchup scan for the root settled. */
  onWorkSettled?: (root: string) => void;
  /** Drop a project's cached Searcher (daemon owns the searchers map). */
  evictSearcher: (root: string) => void;
  runProjectOperation?: <T>(
    root: string,
    name: string,
    signal: AbortSignal | undefined,
    fn: (signal: AbortSignal) => Promise<T>,
  ) => Promise<T>;
}

/**
 * Owns the daemon's per-project file watching: retry and poll-mode recovery
 * around the shared WatcherSubscription, and the catchup scan. Shares the
 * `processors` map with the daemon by reference.
 */
export class WatcherManager {
  private readonly pendingOps = new Set<string>();
  private readonly watcherFailCount = new Map<string, number>();
  private readonly pollIntervals = new Map<
    string,
    ReturnType<typeof setInterval>
  >();
  private readonly pollRecoveryTimers = new Map<
    string,
    ReturnType<typeof setInterval>
  >();
  private readonly recoveryTimeouts = new Map<
    string,
    ReturnType<typeof setTimeout>
  >();
  private readonly lastWatcherFailureMs = new Map<string, number>();
  private readonly lastWatcherErrorLogMs = new Map<string, number>();
  private readonly overflowCounts = new Map<string, number>();
  private readonly reconciledAt = new Map<string, number>();
  private readonly catchupDurations = new Map<string, number>();
  private readonly lastCatchupEndMs = new Map<string, number>();
  private readonly lastCatchupStartMs = new Map<string, number>();
  private readonly overflowPendingRoots = new Set<string>();
  /** An inferred gap per root, cleared by a complete catchup that began after it. */
  private readonly coverageGaps = new Map<
    string,
    { reason: string; seq: number }
  >();
  private coverageGapSeq = 0;
  private readonly deferredCatchups = new Map<
    string,
    ReturnType<typeof setTimeout>
  >();
  private readonly catchups = new Map<string, ActiveCatchup>();
  private readonly degradedRoots = new Set<string>();
  private readonly terminalFailures = new Map<string, Set<string>>();
  private readonly watchLifecycles = new Map<string, AbortController>();
  /** Store writes held for prune-only cleanup; subscriptions stay attached. */
  private paused = false;
  /** Roots whose catchup was interrupted or requested while paused. */
  private readonly pausedCatchups = new Set<string>();

  private readonly recoveryStates = new Map<string, WatcherRecoveryTracker>();

  private recovery(root: string): WatcherRecoveryTracker {
    let tracker = this.recoveryStates.get(root);
    if (!tracker) {
      tracker = new WatcherRecoveryTracker();
      this.recoveryStates.set(root, tracker);
    }
    return tracker;
  }

  constructor(private readonly deps: WatcherManagerDeps) {}

  /** Files of the root whose automatic retries ran out in this daemon run. */
  failedPaths(root: string): ReadonlySet<string> {
    return this.terminalFailures.get(root) ?? new Set<string>();
  }

  health(root: string): Partial<IndexState> {
    const coverage = this.coverageGap(root);
    return {
      failedFiles: this.terminalFailures.get(root)?.size ?? 0,
      degraded: this.isRootDegraded(root),
      watcherMode: this.pollIntervals.has(root)
        ? "polling"
        : coverage
          ? "degraded"
          : this.pendingOps.has(`recover:${root}`) ||
              this.deferredCatchups.has(root) ||
              this.overflowPendingRoots.has(root)
            ? "recovering"
            : "native",
      ...(coverage ? { watcherReason: coverage } : {}),
      catchupRunning: this.catchups.has(root),
      lastReconciledAt: this.reconciledAt.get(root),
      overflowCount: this.overflowCounts.get(root) ?? 0,
      catchupMs: this.catchupDurations.get(root),
      watcherRecovery: this.recoveryStates.get(root)?.snapshot(),
    };
  }

  async watchProject(
    root: string,
    options: { catchup?: boolean } = {},
  ): Promise<void> {
    if (this.deps.processors.has(root) || this.pendingOps.has(root)) return;
    const vectorDb = this.deps.getVectorDb();
    const metaCache = this.deps.getMetaCache();
    const workerPool = this.deps.getWorkerPool?.();
    if (!vectorDb || !metaCache || (this.deps.getWorkerPool && !workerPool))
      return;
    this.pendingOps.add(root);
    const lifecycle = new AbortController();
    this.watchLifecycles.set(root, lifecycle);
    const ownsLifecycle = () =>
      this.watchLifecycles.get(root) === lifecycle &&
      !lifecycle.signal.aborted &&
      !this.deps.getShuttingDown();

    try {
      const filePolicy = new ProjectFilePolicy(root);
      let processor!: ProjectBatchProcessor;
      let lastReindexAt: number | undefined;
      processor = new ProjectBatchProcessor({
        projectRoot: root,
        vectorDb,
        metaCache,
        ...(workerPool ? { workerPool } : {}),
        filePolicy,
        onPolicyChange: () =>
          this.resubscribeAndCatchup(root, processor, "Policy reconciliation"),
        onReindex: async (files, ms) => {
          lastReindexAt = Date.now();
          console.log(
            `[daemon:${path.basename(root)}] Reindexed ${files} file${files !== 1 ? "s" : ""} (${(ms / 1000).toFixed(1)}s)`,
          );
          // Update project registry so gmax status shows fresh data
          const proj = getProject(root);
          if (proj) {
            let chunkCount = proj.chunkCount;
            try {
              chunkCount = await vectorDb.countRowsForPath(root);
            } catch (err) {
              console.warn(
                `[daemon:${path.basename(root)}] Failed to query chunk count: ${err}`,
              );
            }
            registerProject({
              ...proj,
              lastIndexed: new Date().toISOString(),
              chunkCount,
            });
          }
        },
        onBatchSettled: () => {
          this.deps.onWorkSettled?.(root);
          registerWatcher({
            pid: process.pid,
            projectRoot: root,
            startTime: Date.now(),
            status: this.isRootDegraded(root)
              ? "degraded"
              : processor.progress.pendingFiles > 0
                ? "syncing"
                : "watching",
            lastHeartbeat: Date.now(),
            ...(lastReindexAt ? { lastReindex: lastReindexAt } : {}),
          });
        },
        onActivity: () => {
          this.deps.touchActivity();
          // Mark as syncing while processing
          registerWatcher({
            pid: process.pid,
            projectRoot: root,
            startTime: Date.now(),
            status: this.isRootDegraded(root) ? "degraded" : "syncing",
            lastHeartbeat: Date.now(),
          });
        },
        onTerminalFailure: (absPath) => {
          const failed = this.terminalFailures.get(root) ?? new Set<string>();
          failed.add(absPath);
          this.terminalFailures.set(root, failed);
          registerWatcher({
            pid: process.pid,
            projectRoot: root,
            startTime: Date.now(),
            status: "degraded",
            lastError: `${failed.size} file(s) exhausted automatic retries`,
            lastHeartbeat: Date.now(),
          });
        },
        onPathSuccess: (absPath) => {
          const failed = this.terminalFailures.get(root);
          if (!failed?.delete(absPath)) return;
          if (failed.size === 0) this.terminalFailures.delete(root);
          registerWatcher({
            pid: process.pid,
            projectRoot: root,
            startTime: Date.now(),
            status: this.isRootDegraded(root) ? "degraded" : "watching",
            lastHeartbeat: Date.now(),
          });
        },
        runOperation: (fn, signal) =>
          this.deps.runProjectOperation
            ? this.deps.runProjectOperation(root, "watch-batch", signal, fn)
            : fn(signal),
      });

      if (!ownsLifecycle()) {
        await processor.close();
        return;
      }
      if (this.paused) void processor.pause();
      this.deps.processors.set(root, processor);

      // Subscribe with @parcel/watcher — native backend, no polling.
      // If the kernel refuses (e.g. FSEvents slots stuck after a prior kill -9),
      // fall straight through to poll mode. The retry/backoff path inside
      // recoverWatcher is for transient overflows, not hard kernel-level
      // subscribe failures, so we skip it on startup by priming failCount past
      // MAX before invoking it.
      try {
        // An unwatch or shutdown aborts the lifecycle. The native subscribe
        // cannot be cancelled, so stop waiting for it; it unsubscribes itself
        // when it returns to a processor that was removed.
        const subscribing = this.subscribeWatcher(root, processor);
        subscribing.catch(() => {});
        await Promise.race([subscribing, whenAborted(lifecycle.signal)]);
      } catch (err) {
        if (!ownsLifecycle()) return;
        const name = path.basename(root);
        console.error(
          `[daemon:${name}] Subscribe failed at startup (${err instanceof Error ? err.message : err}) — switching to poll mode`,
        );
        this.watcherFailCount.set(root, 1_000); // > MAX_WATCHER_RETRIES
        this.lastWatcherFailureMs.set(root, Date.now());
        this.recoverWatcher(root, processor);
      }

      if (!ownsLifecycle()) return;

      registerWatcher({
        pid: process.pid,
        projectRoot: root,
        startTime: Date.now(),
        status:
          processor.progress.processing || processor.progress.pendingFiles > 0
            ? "syncing"
            : "watching",
        lastHeartbeat: Date.now(),
      });

      // Catchup scan — find files changed while daemon was offline
      if (options.catchup !== false) {
        this.runCatchup(root, processor).catch((err) => {
          console.error(
            `[daemon:${path.basename(root)}] Catchup scan failed:`,
            err,
          );
        });
      }

      console.log(`[daemon] Watching ${root}`);
    } catch (error) {
      await this.unwatchProject(root).catch(() => {});
      throw error;
    } finally {
      this.pendingOps.delete(root);
    }
  }

  private isRootDegraded(root: string): boolean {
    return (
      this.degradedRoots.has(root) ||
      (this.terminalFailures.get(root)?.size ?? 0) > 0 ||
      this.coverageGap(root) !== undefined
    );
  }

  private coverageGap(root: string): string | undefined {
    return (
      this.subscriptions.get(root)?.subscription.coverageGap ??
      this.coverageGaps.get(root)?.reason
    );
  }

  private resubscribeAndCatchup(
    root: string,
    processor: ProjectBatchProcessor,
    label: string,
  ): void {
    void this.subscribeWatcher(root, processor)
      .then(
        () => {
          if (
            this.deps.processors.get(root) === processor &&
            !this.deps.getShuttingDown()
          )
            return this.runCatchup(root, processor);
          return;
        },
        (error) => {
          this.recoverWatcher(root, processor);
          throw error;
        },
      )
      .catch((err) => {
        console.error(`[daemon:${path.basename(root)}] ${label} failed:`, err);
      });
  }

  private readonly subscriptions = new Map<
    string,
    { processor: ProjectBatchProcessor; subscription: WatcherSubscription }
  >();

  private subscribeWatcher(
    root: string,
    processor: ProjectBatchProcessor,
  ): Promise<void> {
    if (
      this.deps.processors.get(root) !== processor ||
      this.deps.getShuttingDown()
    )
      return Promise.resolve();
    let entry = this.subscriptions.get(root);
    if (entry?.processor !== processor) {
      entry?.subscription.retire();
      void entry?.subscription.detach().catch(() => {});
      entry = {
        processor,
        subscription: this.createSubscription(root, processor),
      };
      this.subscriptions.set(root, entry);
    }
    return entry.subscription.update();
  }

  private createSubscription(
    root: string,
    processor: ProjectBatchProcessor,
  ): WatcherSubscription {
    const name = path.basename(root);
    return new WatcherSubscription({
      root,
      recovery: this.recovery(root),
      isActive: () =>
        this.deps.processors.get(root) === processor &&
        !this.deps.getShuttingDown(),
      onError: (err) => {
        this.overflowCounts.set(root, (this.overflowCounts.get(root) ?? 0) + 1);
        const now = Date.now();
        if (
          !this.lastWatcherErrorLogMs.has(root) ||
          now - this.lastWatcherErrorLogMs.get(root)! >= 60_000
        ) {
          this.lastWatcherErrorLogMs.set(root, now);
          console.error(
            `[daemon:${name}] Watcher error (total=${this.overflowCounts.get(root)}):`,
            err,
          );
        }
      },
      onGap: (err) => {
        if (err instanceof CoverageGap)
          this.coverageGaps.set(root, {
            reason: err.message,
            seq: ++this.coverageGapSeq,
          });
        this.overflowPendingRoots.add(root);
        this.requestOverflowCatchup(root, processor);
      },
      onTerminal: () => this.recoverWatcher(root, processor),
      onRetry: (err, vanished, delayMs) =>
        console.error(
          `[daemon:${name}] Subscribe failed on vanished path ${vanished || "(not reported)"}, retrying in ${delayMs / 1000}s (${err.message})`,
        ),
      newFolders: {
        policy: processor.filePolicy,
        onResubscribeDue: () => {
          console.log(`[daemon:${name}] Re-subscribing to watch new folders`);
          this.resubscribeAndCatchup(
            root,
            processor,
            "New-folder re-subscribe",
          );
        },
      },
      onEvents: (events) => {
        // Gaps do not kill Parcel's stream. Only a terminal failure should
        // reset the subscription health window or prevent leaving poll mode.
        const lastOverflow = this.lastWatcherFailureMs.get(root) ?? 0;
        if (Date.now() - lastOverflow > 5 * 60 * 1000) {
          this.watcherFailCount.delete(root);
        }
        for (const event of events) {
          processor.handleFileEvent(
            event.type === "delete" ? "unlink" : "change",
            event.path,
          );
        }
        this.deps.touchActivity();
      },
    });
  }

  private requestOverflowCatchup(
    root: string,
    processor: ProjectBatchProcessor,
  ): void {
    const started = this.lastCatchupStartMs.get(root);
    const remaining =
      started === undefined
        ? 0
        : FSEVENTS_GAP_SCAN_INTERVAL_MS - (Date.now() - started);
    // A gap during a scan may concern a path already visited. Keep one later
    // scan rather than treating the current walk as coverage of that gap.
    if (this.catchups.has(root) || remaining > 0) {
      this.deferCatchup(
        root,
        processor,
        Math.max(remaining, FSEVENTS_GAP_SCAN_INTERVAL_MS),
      );
      return;
    }
    this.cancelDeferredCatchup(root);
    this.runCatchup(root, processor).catch((err) => {
      console.error(
        `[daemon:${path.basename(root)}] Overflow catchup failed:`,
        err,
      );
    });
  }

  private recoverWatcher(root: string, processor: ProjectBatchProcessor): void {
    const name = path.basename(root);
    if (
      this.deps.getShuttingDown() ||
      this.deps.processors.get(root) !== processor
    )
      return;

    // Debounce: avoid multiple overlapping recovery attempts
    const recoveryKey = `recover:${root}`;
    if (this.pendingOps.has(recoveryKey)) return;
    this.pendingOps.add(recoveryKey);

    const fails = (this.watcherFailCount.get(root) ?? 0) + 1;
    this.watcherFailCount.set(root, fails);
    this.lastWatcherFailureMs.set(root, Date.now());

    const MAX_WATCHER_RETRIES = 3;
    const POLL_INTERVAL_MS = 5 * 60 * 1000; // 5 minutes

    if (fails > MAX_WATCHER_RETRIES) {
      // Repeated terminal subscription failures require periodic catchup scans.
      // Always tear down the broken sub, even if poll mode is already active —
      // this can happen if a recovery attempt resubscribed successfully then
      // re-overflowed during the 5-min health window.
      this.subscriptions
        .get(root)
        ?.subscription.detach()
        .catch(() => {});
      if (!this.pollIntervals.has(root)) {
        console.error(
          `[daemon:${name}] Native watcher failed after ${fails} terminal errors — switching to poll mode (${POLL_INTERVAL_MS / 60000}min interval)`,
        );
        // Run an immediate catchup, then schedule periodic ones
        this.runCatchup(root, processor).catch((err) => {
          console.error(`[daemon:${name}] Poll catchup failed:`, err);
        });
        let polls = 0;
        const interval = setInterval(() => {
          if (
            this.deps.getShuttingDown() ||
            this.deps.processors.get(root) !== processor
          )
            return;
          this.deps.touchActivity();
          this.runCatchup(root, processor).catch((err) => {
            console.error(`[daemon:${name}] Poll catchup failed:`, err);
          });
          // On Linux poll mode follows a crawl race, not an event burst, so
          // the first poll already has good odds of reattaching.
          if (++polls === 1 && process.platform === "linux")
            this.probePollModeRecovery(root, processor);
        }, POLL_INTERVAL_MS);
        this.pollIntervals.set(root, interval);
        // Schedule periodic attempts to climb back to native FSEvents — after
        // a transient burst (large git checkout, npm install) the kernel
        // buffer often calms down within an hour.
        this.schedulePollModeRecovery(root, processor);
        registerWatcher({
          pid: process.pid,
          projectRoot: root,
          startTime: Date.now(),
          status: "watching",
          lastHeartbeat: Date.now(),
        });
      }
      this.pendingOps.delete(recoveryKey);
      return;
    }

    // Backoff: wait before re-subscribing (3s, 6s, 12s)
    const delayMs = 3000 * 2 ** (fails - 1);
    console.error(
      `[daemon:${name}] Recovering failed watcher (attempt ${fails}/${MAX_WATCHER_RETRIES}, backoff ${delayMs}ms)...`,
    );

    const timeout = setTimeout(() => {
      this.recoveryTimeouts.delete(root);
      if (
        this.deps.getShuttingDown() ||
        this.deps.processors.get(root) !== processor
      ) {
        this.pendingOps.delete(recoveryKey);
        return;
      }
      (async () => {
        try {
          await this.subscribeWatcher(root, processor);
          if (this.deps.processors.get(root) !== processor) return;
          const sinceLastMs =
            Date.now() - (this.lastCatchupEndMs.get(root) ?? 0);
          if (sinceLastMs < CATCHUP_COOLDOWN_MS) {
            const delayMs = CATCHUP_COOLDOWN_MS - sinceLastMs;
            if (this.deferCatchup(root, processor, delayMs)) {
              console.log(
                `[daemon:${name}] Deferring catchup scan (last completed ${Math.round(sinceLastMs / 1000)}s ago; one coalesced scan in ${Math.round(delayMs / 1000)}s)`,
              );
            }
          } else {
            await this.runCatchup(root, processor);
          }
          console.log(`[daemon:${name}] Watcher recovered`);
        } catch (err) {
          console.error(`[daemon:${name}] Watcher recovery failed:`, err);
        } finally {
          this.pendingOps.delete(recoveryKey);
        }
      })();
    }, delayMs);
    this.recoveryTimeouts.set(root, timeout);
  }

  /**
   * Schedule one catchup scan for the root at the end of the cooldown. Returns
   * false when a deferred scan is already pending — every overflow inside the
   * window is covered by that single scan, since it walks the whole project.
   */
  private deferCatchup(
    root: string,
    processor: ProjectBatchProcessor,
    delayMs: number,
  ): boolean {
    if (this.deferredCatchups.has(root)) return false;
    const name = path.basename(root);
    const timer = setTimeout(() => {
      this.deferredCatchups.delete(root);
      if (
        this.deps.getShuttingDown() ||
        this.deps.processors.get(root) !== processor
      )
        return;
      this.runCatchup(root, processor).catch((err) => {
        console.error(`[daemon:${name}] Deferred catchup failed:`, err);
      });
    }, delayMs);
    this.deferredCatchups.set(root, timer);
    return true;
  }

  private cancelDeferredCatchup(root: string): void {
    const timer = this.deferredCatchups.get(root);
    if (!timer) return;
    clearTimeout(timer);
    this.deferredCatchups.delete(root);
  }

  /**
   * Once a project has fallen back to poll mode, periodically try to upgrade
   * back to native FSEvents. The buffer overflows that triggered the fallback
   * are usually transient (big git checkout, npm install, build output) — no
   * point staying in 5-min poll mode forever.
   */
  private schedulePollModeRecovery(
    root: string,
    processor: ProjectBatchProcessor,
  ): void {
    if (this.pollRecoveryTimers.has(root) || !this.watchLifecycles.has(root))
      return;
    const timer = setInterval(() => {
      if (this.deps.getShuttingDown()) return;
      if (!this.pollIntervals.has(root)) {
        const t = this.pollRecoveryTimers.get(root);
        if (t) clearInterval(t);
        this.pollRecoveryTimers.delete(root);
        return;
      }
      this.probePollModeRecovery(root, processor);
    }, FSEVENTS_RECOVERY_INTERVAL_MS);
    timer.unref();
    this.pollRecoveryTimers.set(root, timer);
  }

  /** Subscribe again and leave poll mode once the subscription survives one
   * health window. A failure falls back into poll mode through recoverWatcher. */
  private probePollModeRecovery(
    root: string,
    processor: ProjectBatchProcessor,
  ): void {
    const probeKey = `probe:${root}`;
    const lifecycle = this.watchLifecycles.get(root);
    if (
      !lifecycle ||
      this.pendingOps.has(`recover:${root}`) ||
      this.pendingOps.has(probeKey)
    )
      return;
    const name = path.basename(root);
    this.pendingOps.add(probeKey);
    void (async () => {
      if (this.deps.processors.get(root) !== processor) return;
      console.log(
        `[daemon:${name}] Attempting to leave poll mode and reattach FSEvents...`,
      );
      try {
        // Reset failure counter so subscribeWatcher's error path treats this
        // as a fresh start. If it fails again, we'll fall right back into
        // poll mode via the same recoverWatcher path.
        this.watcherFailCount.delete(root);
        await this.subscribeWatcher(root, processor);
        if (this.deps.processors.get(root) !== processor) return;

        // Wait one health window — if the new subscription survives without
        // another terminal failure, we consider it recovered and tear down poll mode.
        await abortableDelay(FSEVENTS_HEALTH_WINDOW_MS, lifecycle.signal);
        if (
          this.deps.getShuttingDown() ||
          this.deps.processors.get(root) !== processor
        )
          return;

        const lastOverflow = this.lastWatcherFailureMs.get(root) ?? 0;
        if (Date.now() - lastOverflow < FSEVENTS_HEALTH_WINDOW_MS) {
          console.log(
            `[daemon:${name}] FSEvents recovery aborted — terminal failure within health window, staying in poll mode`,
          );
          return; // recoverWatcher will have re-armed poll mode if needed
        }

        // Healthy — drop poll mode.
        const pollInterval = this.pollIntervals.get(root);
        if (pollInterval) {
          clearInterval(pollInterval);
          this.pollIntervals.delete(root);
        }
        const recoveryTimer = this.pollRecoveryTimers.get(root);
        if (recoveryTimer) {
          clearInterval(recoveryTimer);
          this.pollRecoveryTimers.delete(root);
        }
        console.log(`[daemon:${name}] FSEvents recovered — poll mode disabled`);
      } catch (err) {
        console.error(
          `[daemon:${name}] Poll-mode recovery attempt failed:`,
          err,
        );
      } finally {
        this.pendingOps.delete(probeKey);
      }
    })();
  }

  private async catchupScan(
    root: string,
    processor: ProjectBatchProcessor,
    signal: AbortSignal,
  ): Promise<boolean> {
    const tracker = this.recovery(root);
    const scan = tracker.beginScan();
    let outcome: "complete" | "incomplete" | "failed" = "failed";
    try {
      const scanStart = Date.now();
      const overflowCountAtStart = this.overflowCounts.get(root) ?? 0;
      const coverageSeqAtStart = this.coverageGapSeq;
      const { isFileCached } = await import("../utils/cache-check");

      const metaCache = this.deps.getMetaCache()!;
      const vectorDb = this.deps.getVectorDb()!;
      processor.filePolicy.invalidateIgnoreCache();

      let queued = 0;
      let skipped = 0;
      let debugSamples = 0;
      // Files from another embedding generation are re-embedded through this
      // same catchup path, behind live edits (batch-processor WORK_PRIORITY).
      const target = processor.migrationTarget();
      const result = await reconcileProject({
        root,
        policy: processor.filePolicy,
        processor,
        metaCache,
        vectorDb,
        aborted: () => signal.aborted,
        visit: async ({
          absolute: absPath,
          relative: relPath,
          vectorPaths,
          state,
        }) => {
          let present = false;
          try {
            const classification =
              await processor.filePolicy.classifyFile(absPath);
            if (classification.status === "error") {
              state.protectedPaths.add(classification.protectedPath);
              state.errors.push({
                path: classification.protectedPath,
                error: classification.error,
              });
              return present;
            }
            if (classification.status !== "indexable") return present;
            const stats = classification.stat;
            present = true;
            let cached = metaCache.get(absPath);
            const reconciliation = reconcileMetaEntry(
              absPath,
              cached,
              vectorPaths.has(absPath),
              target,
            );
            if (reconciliation.action === "stamp") {
              cached = reconciliation.entry;
              metaCache.put(absPath, cached);
            } else if (reconciliation.action === "reprocess") {
              processor.handleFileEvent("change", absPath, {
                forceReprocess: true,
                workKind: "catchup",
              });
              queued++;
              if (queued % 500 === 0) {
                dbg(
                  "catchup",
                  `${path.basename(root)}: throttle pause at ${queued} queued`,
                );
                await abortableDelay(5_000, signal);
              }
              return present;
            }
            if (!isFileCached(cached, stats)) {
              // Fast path: if only mtime changed but size is identical and we have a hash,
              // just verify the hash in-process instead of sending to a worker.
              if (cached?.hash && cached.size === stats.size) {
                const observed = { ...cached };
                const snapshot = await readFileSnapshot(absPath, {
                  projectRoot: root,
                });
                if (
                  snapshot.size !== stats.size ||
                  snapshot.mtimeMs !== stats.mtimeMs
                ) {
                  processor.handleFileEvent("change", absPath, {
                    workKind: "catchup",
                  });
                  return present;
                }
                const hash = computeContentHash(snapshot.buffer, absPath);
                if (hash === observed.hash) {
                  // Content unchanged — update mtime in cache and skip worker
                  if (signal.aborted) return present;
                  // A live batch can finish while this read yields. Never replace
                  // newer metadata or resurrect a cache entry it removed.
                  const current = metaCache.get(absPath);
                  if (
                    current &&
                    current.hash === observed.hash &&
                    current.mtimeMs === observed.mtimeMs &&
                    current.size === observed.size &&
                    current.hashVersion === observed.hashVersion &&
                    current.hasVectors === observed.hasVectors
                  ) {
                    metaCache.put(absPath, {
                      ...observed,
                      mtimeMs: stats.mtimeMs,
                    });
                  }
                  skipped++;
                  return present;
                }
              }
              // Debug: log first few misses to diagnose re-queue loops
              if (debugSamples < 5) {
                dbg(
                  "catchup",
                  `miss ${relPath}: cached=${cached ? `mtime=${Math.trunc(cached.mtimeMs)} size=${cached.size}` : "null"} stat=mtime=${Math.trunc(stats.mtimeMs)} size=${stats.size}`,
                );
                debugSamples++;
              }
              if (signal.aborted) return present;
              processor.handleFileEvent("change", absPath, {
                workKind: "catchup",
              });
              queued++;

              // Throttle: pause periodically during large catchup scans to let the
              // batch processor drain and compaction run between bursts.
              if (queued % 500 === 0) {
                dbg(
                  "catchup",
                  `${path.basename(root)}: throttle pause at ${queued} queued`,
                );
                await abortableDelay(5_000, signal);
              }
            } else {
              skipped++;
            }
          } catch (error) {
            state.protectedPaths.add(absPath);
            state.errors.push({ path: absPath, error });
          }
          return present;
        },
      });
      if (!result || signal.aborted) return false;
      const { state: walkState, purged } = result;
      dbg(
        "catchup",
        `${path.basename(root)}: ${queued} queued, ${skipped} skipped (cached ok), ${result.seen} total`,
      );

      const complete = walkState.rootComplete && walkState.errors.length === 0;
      if (!complete) {
        this.degradedRoots.add(root);
        registerWatcher({
          pid: process.pid,
          projectRoot: root,
          startTime: Date.now(),
          status: "degraded",
          lastHeartbeat: Date.now(),
          lastError: `${walkState.errors.length} scan path(s) incomplete`,
        });
      } else {
        this.degradedRoots.delete(root);
        if (
          (this.coverageGaps.get(root)?.seq ?? Infinity) <= coverageSeqAtStart
        )
          this.coverageGaps.delete(root);
        const failedFiles = this.terminalFailures.get(root)?.size ?? 0;
        registerWatcher({
          pid: process.pid,
          projectRoot: root,
          startTime: Date.now(),
          status: this.isRootDegraded(root) ? "degraded" : "watching",
          lastHeartbeat: Date.now(),
          ...(failedFiles > 0
            ? {
                lastError: `${failedFiles} file(s) exhausted automatic retries`,
              }
            : {}),
        });
      }

      if (queued > 0 || purged > 0) {
        const parts: string[] = [];
        if (queued > 0) parts.push(`${queued} changed`);
        if (purged > 0) parts.push(`${purged} deleted`);
        console.log(
          `[daemon:${path.basename(root)}] Catchup: ${parts.join(", ")} file(s) while offline`,
        );
      }

      const ended = Date.now();
      this.lastCatchupEndMs.set(root, ended);
      this.catchupDurations.set(root, ended - scanStart);
      if (complete) {
        this.reconciledAt.set(root, ended);
        // A later gap still needs its deferred scan, even if this walk succeeded.
        if ((this.overflowCounts.get(root) ?? 0) === overflowCountAtStart)
          this.overflowPendingRoots.delete(root);
      }
      outcome = complete ? "complete" : "incomplete";
      this.deps.onWorkSettled?.(root);
      return complete;
    } finally {
      tracker.finishScan(scan, signal.aborted ? "aborted" : outcome);
    }
  }

  private runCatchup(
    root: string,
    processor: ProjectBatchProcessor,
  ): Promise<void> {
    // Every catchup trigger (startup, poll, recovery, gap, policy) lands here.
    // A paused manager remembers the root and runs one scan on resume.
    if (this.paused) {
      this.pausedCatchups.add(root);
      return Promise.resolve();
    }
    const existing = this.catchups.get(root);
    if (existing) {
      existing.dirty = true;
      return existing.promise;
    }
    const active: ActiveCatchup = {
      controller: new AbortController(),
      dirty: false,
      promise: Promise.resolve(),
    };
    const execute = async (signal: AbortSignal) => {
      let incompleteRetries = 0;
      do {
        active.dirty = false;
        this.lastCatchupStartMs.set(root, Date.now());
        const complete = await this.catchupScan(root, processor, signal);
        if (!complete && !signal.aborted && incompleteRetries < 3) {
          incompleteRetries++;
          active.dirty = true;
          await abortableDelay(1000 * 2 ** (incompleteRetries - 1), signal);
        } else if (complete) {
          incompleteRetries = 0;
        }
      } while (active.dirty && !signal.aborted);
    };
    const tracker = this.recovery(root);
    const scansBeforeAttempt = tracker.snapshot().scanCount;
    const run = (async () => {
      try {
        return await (this.deps.runProjectOperation
          ? this.deps.runProjectOperation(
              root,
              "watch-catchup",
              active.controller.signal,
              execute,
            )
          : execute(active.controller.signal));
      } catch (error) {
        tracker.attemptFailed(
          tracker.snapshot().scanCount > scansBeforeAttempt,
          active.controller.signal.aborted,
        );
        throw error;
      }
    })().finally(() => {
      if (this.catchups.get(root) === active) this.catchups.delete(root);
    });
    active.promise = run;
    this.catchups.set(root, active);
    return run;
  }

  private async stopCatchup(root: string): Promise<void> {
    const active = this.catchups.get(root);
    if (!active) return;
    active.controller.abort();
    await active.promise.catch(() => {});
  }

  async unwatchProject(root: string): Promise<void> {
    // Stop poll-mode timers + their FSEvents recovery probe first, so a removed
    // project can't keep scanning until full daemon shutdown. These live
    // independently of the processor, so clear them even on the early return.
    this.watchLifecycles.get(root)?.abort();
    this.watchLifecycles.delete(root);
    const subscription = this.subscriptions.get(root)?.subscription;
    this.subscriptions.delete(root);
    subscription?.retire();
    const pollInterval = this.pollIntervals.get(root);
    if (pollInterval) {
      clearInterval(pollInterval);
      this.pollIntervals.delete(root);
    }
    const recoveryTimer = this.pollRecoveryTimers.get(root);
    if (recoveryTimer) {
      clearInterval(recoveryTimer);
      this.pollRecoveryTimers.delete(root);
    }
    const recoveryTimeout = this.recoveryTimeouts.get(root);
    if (recoveryTimeout) {
      clearTimeout(recoveryTimeout);
      this.recoveryTimeouts.delete(root);
    }
    this.cancelDeferredCatchup(root);
    this.pendingOps.delete(`recover:${root}`);
    this.pausedCatchups.delete(root);

    const processor = this.deps.processors.get(root);
    this.deps.processors.delete(root);

    // A native subscribe cannot be cancelled and takes tens of seconds on a
    // large tree. Shutdown does not wait for it: the retired subscription
    // unsubscribes as soon as it returns.
    if (!this.deps.getShuttingDown()) await subscription?.settled();

    await this.stopCatchup(root);

    if (processor) await processor.close();

    await subscription?.detach();

    this.deps.evictSearcher(root);
    this.lastWatcherFailureMs.delete(root);
    this.lastCatchupEndMs.delete(root);
    this.lastCatchupStartMs.delete(root);
    this.overflowPendingRoots.delete(root);
    this.coverageGaps.delete(root);
    this.degradedRoots.delete(root);
    this.terminalFailures.delete(root);
    this.recoveryStates.delete(root);
    unregisterWatcherByRoot(root);

    console.log(`[daemon] Unwatched ${root}`);
  }

  async quiesceAll(): Promise<string[]> {
    const roots = [
      ...new Set([
        ...this.deps.processors.keys(),
        ...this.subscriptions.keys(),
        ...this.watchLifecycles.keys(),
      ]),
    ];
    await this.teardown();
    await Promise.all(roots.map((root) => this.unwatchProject(root)));
    return roots;
  }

  get isPaused(): boolean {
    return this.paused;
  }

  /**
   * Hold every watched project's store writes without detaching it, for a
   * prune-only cleanup. Native events keep queuing in each processor, so
   * `resumePaused()` needs no full catchup walk — only roots whose scan was
   * interrupted or requested meanwhile are scanned again.
   */
  async pauseAll(graceMs = 0): Promise<string[]> {
    this.paused = true;
    const active = [...this.catchups.entries()];
    for (const [root, catchup] of active) {
      this.pausedCatchups.add(root);
      catchup.controller.abort();
    }
    const roots = [...this.deps.processors.keys()];
    await Promise.all([
      ...Array.from(this.deps.processors.values(), (processor) =>
        processor.pause(graceMs),
      ),
      Promise.allSettled(active.map(([, catchup]) => catchup.promise)),
    ]);
    return roots;
  }

  resumePaused(): void {
    if (!this.paused) return;
    this.paused = false;
    const rescans = [...this.pausedCatchups];
    this.pausedCatchups.clear();
    for (const processor of this.deps.processors.values()) processor.resume();
    for (const root of rescans) {
      const processor = this.deps.processors.get(root);
      if (!processor) continue;
      this.runCatchup(root, processor).catch((err) => {
        console.error(
          `[daemon:${path.basename(root)}] Catchup scan failed:`,
          err,
        );
      });
    }
  }

  async resumeAll(
    roots: readonly string[],
    options: { catchup?: boolean } = {},
  ): Promise<void> {
    if (this.deps.getShuttingDown()) return;
    for (const root of roots) await this.watchProject(root, options);
  }

  async catchupAll(roots: readonly string[]): Promise<void> {
    for (const root of roots) {
      const processor = this.deps.processors.get(root);
      if (processor) await this.runCatchup(root, processor);
    }
  }

  /**
   * Stop all poll intervals + their FSEvents recovery probes and unsubscribe
   * every watcher. Processors are closed by quiesceAll/unwatchProject before
   * worker teardown.
   */
  async teardown(): Promise<void> {
    this.paused = false;
    this.pausedCatchups.clear();
    for (const lifecycle of this.watchLifecycles.values()) lifecycle.abort();
    this.watchLifecycles.clear();
    for (const interval of this.pollIntervals.values()) {
      clearInterval(interval);
    }
    this.pollIntervals.clear();
    for (const interval of this.pollRecoveryTimers.values()) {
      clearInterval(interval);
    }
    this.pollRecoveryTimers.clear();
    for (const timeout of this.recoveryTimeouts.values()) {
      clearTimeout(timeout);
    }
    for (const timeout of this.deferredCatchups.values()) {
      clearTimeout(timeout);
    }
    this.deferredCatchups.clear();
    this.recoveryTimeouts.clear();

    const catchups = [...this.catchups.values()];
    for (const active of catchups) active.controller.abort();
    await Promise.allSettled(catchups.map((active) => active.promise));

    for (const { subscription } of this.subscriptions.values()) {
      await subscription.detach().catch(() => {});
    }
  }
}

function whenAborted(signal: AbortSignal): Promise<void> {
  if (signal.aborted) return Promise.resolve();
  return new Promise((resolve) =>
    signal.addEventListener("abort", () => resolve(), { once: true }),
  );
}
