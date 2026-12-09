// Phase 6 — partial-index signal for agent-mode search.
//
// During the catchup window the index is incomplete but search still returns
// (partial) results. Non-agent output already warns about this; agent output
// historically did not. This formats a single machine-readable footer so an
// agent can decide to caveat its answer or retry once indexing settles.

import type { WatcherRecoveryState } from "../index/watcher-recovery";

export type WatchWorkKind = "live" | "catchup" | "cleanup";

export interface WatchQueueState {
  /** Waiting paths only; active files are reported separately. */
  live: number;
  catchup: number;
  cleanup: number;
  activeFiles: number;
  /** Includes active live edits until their batch commits. */
  oldestLiveEditAgeMs: number | null;
}

export interface IndexState {
  /** A batch is running, files are queued, or the initial index isn't done. */
  indexing: boolean;
  /** Files queued for (re)index. 0 when unknown (e.g. initial sync) or settled. */
  pendingFiles: number;
  queue?: WatchQueueState;
  /**
   * Recent batches were cache hits. Pending files still need verification;
   * this sample cannot establish that the remaining queue is unchanged.
   */
  verifying?: boolean;
  failedFiles?: number;
  degraded?: boolean;
  watcherMode?: "native" | "polling" | "recovering" | "degraded";
  /** Why a degraded watcher misses part of the tree. */
  watcherReason?: string;
  catchupRunning?: boolean;
  lastReconciledAt?: number;
  overflowCount?: number;
  catchupMs?: number;
  /** Files on the new embedding generation and files still on the old one. */
  migration?: { filesDone: number; filesLeft: number; filesFailed?: number };
  /** Optional bounded evidence; scan coverage does not imply ingestion drained. */
  watcherRecovery?: WatcherRecoveryState;
}

export function formatWatchQueue(queue: WatchQueueState): string {
  const age =
    queue.oldestLiveEditAgeMs === null
      ? "none"
      : `${Math.ceil(queue.oldestLiveEditAgeMs / 1000)}s`;
  return `live=${queue.live} catchup=${queue.catchup} cleanup=${queue.cleanup} active=${queue.activeFiles} oldestLiveEdit=${age}`;
}

export function formatWatcherRecovery(
  state: WatcherRecoveryState | undefined,
): string | null {
  if (!state) return null;
  return `gaps=${state.gapCount} covered=${state.coveredGapCount} outstanding=${state.outstandingGapCount} terminalErrors=${state.terminalErrorCount} reconciliationNeeded=${state.reconciliationNeeded} scan=${state.lastScan?.id ?? "none"}/${state.lastScan?.outcome ?? "none"} exclusions=${state.exclusions ? `${state.exclusions.attached ? "attached" : "detached"}:${state.exclusions.literalCount}+${state.exclusions.filterCount}:${state.exclusions.fingerprint}` : "unknown"}`;
}

/**
 * One-line footer describing an in-progress index, or null when there's
 * nothing to say (no state, or the index is settled). Suppressing the
 * settled case keeps steady-state search silent — the footer only appears
 * while results may actually be incomplete.
 */
export function formatIndexStateFooter(
  state: IndexState | undefined,
  opts: { agent: boolean },
): string | null {
  if (!state) return null;
  const issues: string[] = [];
  if (state.failedFiles) issues.push(`${state.failedFiles} files failed`);
  if (state.degraded && !state.failedFiles && state.watcherMode !== "degraded")
    issues.push("reconciliation incomplete");
  if (state.watcherMode === "polling")
    issues.push("polling; changes may lag up to 5min");
  if (state.watcherMode === "recovering") issues.push("watcher recovering");
  if (state.watcherMode === "degraded")
    issues.push(
      `watcher degraded: ${state.watcherReason ?? "coverage incomplete"}`,
    );
  // A migration re-embeds through the catch-up scan, so its own line, with
  // files done and left, stands for the catch-up while files are left.
  const migrating = (state.migration?.filesLeft ?? 0) > 0;
  if (state.catchupRunning && !migrating)
    issues.push("reconciling filesystem changes");
  if (issues.length) {
    const next =
      state.failedFiles || state.degraded
        ? "inspect gmax watch status; retry after recovery"
        : "retry after reconciliation";
    return opts.agent
      ? `[index: ${issues.join(" · ")} · results may be incomplete · ${next}]`
      : `Index: ${issues.join("; ")} — results may be incomplete; ${next}.`;
  }
  if (!state.indexing) return null;

  // Cache-hit samples suggest verification, but do not prove the remaining
  // files are unchanged. Keep that distinction without claiming full coverage.
  if (state.verifying) {
    const n = state.pendingFiles;
    if (opts.agent) {
      return `[index: verifying ~${n} files · coverage not yet verified]`;
    }
    return `Index verifying ${n} file${n === 1 ? "" : "s"} — coverage is not yet verified.`;
  }

  if (state.migration && state.migration.filesLeft > 0) {
    const { filesDone, filesLeft } = state.migration;
    const failed = state.migration.filesFailed ?? 0;
    return opts.agent
      ? `[index: migrating embeddings · ${filesDone} files done · ${filesLeft} left${failed ? ` · ${failed} failed` : ""} · results may be incomplete — retry for full coverage]`
      : `⚠️  Index moving to a new embedding generation (${filesDone} files done, ${filesLeft} left${failed ? `, ${failed} failed` : ""}) — results may be incomplete.`;
  }

  const count =
    state.pendingFiles > 0 ? `~${state.pendingFiles} files pending` : null;

  if (opts.agent) {
    const parts = ["index: syncing"];
    if (count) parts.push(count);
    parts.push("results may be incomplete — retry for full coverage");
    return `[${parts.join(" · ")}]`;
  }

  const detail = count ? ` (${count})` : "";
  return `⚠️  Index still syncing${detail} — results may be incomplete.`;
}
