import { afterEach, describe, expect, it, vi } from "vitest";
import { Daemon } from "../src/lib/daemon/daemon";
import { boundedMaintenanceReceiptState } from "../src/lib/store/bounded-maintenance";
import { prepareBoundedMaintenanceRuntime } from "../src/lib/store/bounded-runtime";
import { resourceBudget } from "../src/lib/utils/resource-budget";

vi.mock("../src/lib/store/bounded-maintenance", async (original) => ({
  ...(await original<typeof import("../src/lib/store/bounded-maintenance")>()),
  boundedMaintenanceReceiptState: vi.fn(() => "missing"),
}));

vi.mock("../src/lib/store/bounded-runtime", () => ({
  prepareBoundedMaintenanceRuntime: vi.fn(async () => ({
    executable: "fixture",
  })),
}));
vi.mock("../src/lib/store/version-cleanup", async (original) => ({
  ...(await original<typeof import("../src/lib/store/version-cleanup")>()),
  prepareVersionCleanup: vi.fn(async () => ({
    python: "fixture",
    script: "prune.py",
  })),
}));

const completed = { status: "completed", at: 1, attempts: 1, elapsedMs: 1 };
function fixture() {
  const daemon = new Daemon();
  const d = daemon as any;
  d.ready = true;
  d.vectorDb = {
    cleanupDeletedRows: vi.fn(async () => completed),
    cleanupVersions: vi.fn(async () => ({
      ...completed,
      eligibleVersionsRemaining: 0,
    })),
    versionCleanupStatus: () => ({
      ...completed,
      eligibleVersionsRemaining: 0,
    }),
    close: vi.fn(async () => {}),
  };
  d.processors.set("/fixture", {});
  d.watcherManager = {
    isPaused: false,
    pauseAll: vi.fn(async () => {
      d.watcherManager.isPaused = true;
      return ["/fixture"];
    }),
    resumePaused: vi.fn(() => {
      d.watcherManager.isPaused = false;
    }),
    quiesceAll: vi.fn(async () => {}),
    resumeAll: vi.fn(async () => {}),
    catchupAll: vi.fn(async () => {}),
  };
  vi.spyOn(d, "assertHeavyOperationAdmission").mockImplementation(() => {});
  vi.spyOn(resourceBudget, "check").mockImplementation(() => null);
  return { daemon, d };
}

describe("daemon bounded deleted-row cleanup lifecycle", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.clearAllMocks();
    vi.mocked(boundedMaintenanceReceiptState).mockReturnValue("missing");
  });

  it("recovers a pending startup receipt before any writers or watcher work", async () => {
    const { d } = fixture();
    d.ready = false;
    vi.mocked(boundedMaintenanceReceiptState).mockReturnValue("pending");
    d.vectorDb.cleanupDeletedRows.mockResolvedValue({
      ...completed,
      recoveryPending: false,
      aborted: true,
      remainingDeletedRows: 64,
    });
    await d.recoverBoundedMaintenanceBeforeWriters("/fixture");
    expect(d.vectorDb.cleanupDeletedRows.mock.calls[0][3]).toBe("recover");
    expect(d.pausedReason).toBeNull();
    expect(d.ready).toBe(false);
    expect(d.workerPool).toBeNull();
    expect(d.watcherManager.quiesceAll).not.toHaveBeenCalled();
    expect(d.lastBoundedCleanupOutcome).toMatchObject({
      aborted: true,
      remainingDeletedRows: 64,
    });
  });

  it.each(["missing", "finalized"] as const)(
    "does not require a helper for %s historical startup state",
    async (state) => {
      const { d } = fixture();
      d.ready = false;
      vi.mocked(boundedMaintenanceReceiptState).mockReturnValue(state);
      vi.mocked(prepareBoundedMaintenanceRuntime).mockResolvedValueOnce(null);
      await d.recoverBoundedMaintenanceBeforeWriters("/fixture");
      expect(prepareBoundedMaintenanceRuntime).not.toHaveBeenCalled();
      expect(d.vectorDb.cleanupDeletedRows).not.toHaveBeenCalled();
      expect(d.pausedReason).toBeNull();
      // This path never consumes the one-shot absent-helper setup.
      vi.mocked(prepareBoundedMaintenanceRuntime)
        .mockReset()
        .mockResolvedValue({ executable: "fixture" });
    },
  );

  it.each(["corrupt", "missing helper", "recover error", "pending result"])(
    "keeps bounded startup reads and exposes pending state after %s",
    async (failure) => {
      const { d } = fixture();
      d.ready = false;
      const before = d.vectorDb;
      vi.mocked(boundedMaintenanceReceiptState).mockReturnValue(
        failure === "corrupt" ? "unknown" : "pending",
      );
      if (failure === "missing helper")
        vi.mocked(prepareBoundedMaintenanceRuntime).mockResolvedValueOnce(null);
      else if (failure === "pending result")
        before.cleanupDeletedRows.mockResolvedValue({
          ...completed,
          recoveryPending: true,
        });
      else before.cleanupDeletedRows.mockRejectedValue(new Error(failure));
      await d.recoverBoundedMaintenanceBeforeWriters("/fixture");
      expect(d.pausedReason).toMatch(/requires native recovery/);
      expect(before.close).toHaveBeenCalledOnce();
      expect(d.vectorDb).not.toBe(before);
      expect(d.lastBoundedCleanupOutcome).toMatchObject({
        status: "failed",
        recoveryPending: true,
        reason: expect.stringContaining("startup deleted-row recovery pending"),
      });
      expect(d.workerPool).toBeNull();
      expect(d.watcherManager.quiesceAll).not.toHaveBeenCalled();
      await d.vectorDb.close();
    },
  );

  it("runs bounded work after ten minutes while preserving independent history cadence", async () => {
    vi.useFakeTimers();
    const { d } = fixture();
    d.startVersionCleanupLoop();
    d.startBoundedCleanupLoop();
    await vi.advanceTimersByTimeAsync(10 * 60_000 - 1);
    expect(d.vectorDb.cleanupDeletedRows).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(d.vectorDb.cleanupDeletedRows).toHaveBeenCalledOnce();
    expect(d.vectorDb.cleanupVersions).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(d.vectorDb.cleanupDeletedRows).toHaveBeenCalledTimes(2);
    clearInterval(d.cleanupInterval);
    clearInterval(d.boundedCleanupInterval);
  });

  it("backs off a repeated refusal and resets on a new reason or success", async () => {
    vi.useFakeTimers();
    const { d } = fixture();
    let outcome: Record<string, unknown> = {
      ...completed,
      status: "failed",
      reason: "Too many fragments for bounded metadata",
    };
    d.vectorDb.cleanupDeletedRows.mockImplementation(async () => outcome);
    const calls = () => d.vectorDb.cleanupDeletedRows.mock.calls.length;
    d.startVersionCleanupLoop();
    d.startBoundedCleanupLoop();
    await vi.advanceTimersByTimeAsync(10 * 60_000);
    expect(calls()).toBe(1);
    await vi.advanceTimersByTimeAsync(10 * 60_000);
    expect(calls()).toBe(2);
    await vi.advanceTimersByTimeAsync(60 * 60_000 - 60_000);
    expect(calls()).toBe(2);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(calls()).toBe(3);
    await vi.advanceTimersByTimeAsync(2 * 60 * 60_000 - 60_000);
    expect(calls()).toBe(3);
    outcome = { ...outcome, reason: "Cumulative total write budget exceeded" };
    await vi.advanceTimersByTimeAsync(60_000);
    expect(calls()).toBe(4);
    outcome = completed;
    await vi.advanceTimersByTimeAsync(10 * 60_000);
    expect(calls()).toBe(5);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(calls()).toBe(6);
    clearInterval(d.cleanupInterval);
    clearInterval(d.boundedCleanupInterval);
  });

  it("backs off a refused operation alone while the others keep their cadence", async () => {
    vi.useFakeTimers();
    vi.mocked(prepareBoundedMaintenanceRuntime).mockResolvedValue({
      executable: "fixture",
      incrementalRepairProtocol: 1,
      deferredOperationsProtocol: 1,
    });
    try {
      const { d } = fixture();
      const refused = {
        ...completed,
        status: "failed",
        operation: "row-relocation",
        reason:
          "native write budget or ledger verification refused; copy interrupted; unfinished copy discarded",
      };
      const refreshed = { ...completed, operation: "index-refresh" };
      // The helper refuses relocation whenever it is offered and refreshes the
      // index while relocation is deferred.
      d.vectorDb.cleanupDeletedRows.mockImplementation(
        async (...args: unknown[]) =>
          ((args[4] as string[] | undefined) ?? []).includes("row-relocation")
            ? refreshed
            : refused,
      );
      const offered = () =>
        d.vectorDb.cleanupDeletedRows.mock.calls.map(
          (call: unknown[]) => !((call[4] as string[]) ?? []).length,
        );
      d.startVersionCleanupLoop();
      d.startBoundedCleanupLoop();
      await vi.advanceTimersByTimeAsync(10 * 60_000);
      expect(offered()).toEqual([true]);
      // Index refresh keeps the 1-minute cadence for the 10 minutes relocation waits.
      await vi.advanceTimersByTimeAsync(9 * 60_000);
      expect(offered()).toEqual([true, ...Array(9).fill(false)]);
      await vi.advanceTimersByTimeAsync(60_000);
      expect(offered()).toHaveLength(11);
      expect(offered()[10]).toBe(true);
      // The same refusal again defers relocation for 1 h, not the attempts.
      await vi.advanceTimersByTimeAsync(59 * 60_000);
      expect(offered()).toHaveLength(70);
      expect(offered().slice(11).some(Boolean)).toBe(false);
      // Relocation is offered again after the hour; its success clears the backoff.
      d.vectorDb.cleanupDeletedRows.mockImplementation(async () => ({
        ...completed,
        operation: "row-relocation",
      }));
      await vi.advanceTimersByTimeAsync(3 * 60_000);
      expect(offered().slice(70)).toEqual([true, true, true]);
      clearInterval(d.cleanupInterval);
      clearInterval(d.boundedCleanupInterval);
    } finally {
      vi.mocked(prepareBoundedMaintenanceRuntime).mockResolvedValue({
        executable: "fixture",
      });
    }
  });

  it("waits for the first backoff to end when every operation is refused", async () => {
    vi.useFakeTimers();
    vi.mocked(prepareBoundedMaintenanceRuntime).mockResolvedValue({
      executable: "fixture",
      incrementalRepairProtocol: 1,
      deferredOperationsProtocol: 1,
    });
    try {
      const { d } = fixture();
      const order = [
        "cleanup",
        "index-refresh",
        "row-relocation",
        "orphan-reclamation",
      ];
      // The helper refuses the first operation it is offered and finds no work
      // when every operation is deferred.
      d.vectorDb.cleanupDeletedRows.mockImplementation(
        async (...args: unknown[]) => {
          const deferred = (args[4] as string[] | undefined) ?? [];
          const operation = order.find((name) => !deferred.includes(name));
          return operation
            ? {
                ...completed,
                status: "failed",
                operation,
                reason: "Relocation index segment bound",
              }
            : { ...completed, status: "skipped", reason: "no work" };
        },
      );
      const calls = () => d.vectorDb.cleanupDeletedRows.mock.calls.length;
      d.startVersionCleanupLoop();
      d.startBoundedCleanupLoop();
      await vi.advanceTimersByTimeAsync(13 * 60_000);
      expect(calls()).toBe(4);
      // All 4 are deferred: no attempt until cleanup's 10 minutes end at 20 min.
      await vi.advanceTimersByTimeAsync(7 * 60_000 - 1);
      expect(calls()).toBe(4);
      await vi.advanceTimersByTimeAsync(1);
      expect(calls()).toBe(5);
      expect(d.vectorDb.cleanupDeletedRows.mock.calls[4][4]).toEqual([
        "index-refresh",
        "row-relocation",
        "orphan-reclamation",
      ]);
      clearInterval(d.cleanupInterval);
      clearInterval(d.boundedCleanupInterval);
    } finally {
      vi.mocked(prepareBoundedMaintenanceRuntime).mockResolvedValue({
        executable: "fixture",
      });
    }
  });

  it("waits out an operation's backoff when the helper cannot defer it", async () => {
    vi.useFakeTimers();
    const { d } = fixture();
    d.vectorDb.cleanupDeletedRows.mockImplementation(async () => ({
      ...completed,
      status: "failed",
      operation: "row-relocation",
      reason: "copy interrupted",
    }));
    const calls = () => d.vectorDb.cleanupDeletedRows.mock.calls.length;
    d.startVersionCleanupLoop();
    d.startBoundedCleanupLoop();
    await vi.advanceTimersByTimeAsync(10 * 60_000);
    expect(calls()).toBe(1);
    await vi.advanceTimersByTimeAsync(10 * 60_000);
    expect(calls()).toBe(1);
    expect(d.lastBoundedCleanupOutcome).toMatchObject({ status: "skipped" });
    await vi.advanceTimersByTimeAsync(60_000);
    expect(calls()).toBe(2);
    clearInterval(d.cleanupInterval);
    clearInterval(d.boundedCleanupInterval);
  });

  it("gives history backlog priority and keeps reads open while bounded work defers", async () => {
    vi.useFakeTimers();
    const { d } = fixture();
    let backlog = 20;
    d.vectorDb.versionCleanupStatus = () => ({
      ...completed,
      eligibleVersionsRemaining: backlog,
    });
    d.startVersionCleanupLoop();
    d.startBoundedCleanupLoop();
    await vi.advanceTimersByTimeAsync(10 * 60_000);
    expect(d.vectorDb.cleanupDeletedRows).not.toHaveBeenCalled();
    expect(d.vectorDb.cleanupVersions).toHaveBeenCalledTimes(10);
    await expect(
      d.operations.runShared("search", undefined, async () => "open"),
    ).resolves.toBe("open");
    backlog = 0;
    await vi.advanceTimersByTimeAsync(60_000);
    expect(d.vectorDb.cleanupDeletedRows).toHaveBeenCalledOnce();
    clearInterval(d.cleanupInterval);
    clearInterval(d.boundedCleanupInterval);
  });

  it("does not repeatedly prepare unavailable helpers or pause reads/watchers", async () => {
    vi.useFakeTimers();
    const { d } = fixture();
    vi.mocked(prepareBoundedMaintenanceRuntime).mockResolvedValueOnce(null);
    d.startBoundedCleanupLoop();
    await vi.advanceTimersByTimeAsync(9 * 60_000);
    d.lastCleanupAttempt = Date.now();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(prepareBoundedMaintenanceRuntime).toHaveBeenCalledOnce();
    expect(d.lastBoundedCleanupOutcome).toMatchObject({
      status: "skipped",
      attempts: 0,
    });
    await vi.advanceTimersByTimeAsync(4 * 60_000);
    expect(prepareBoundedMaintenanceRuntime).toHaveBeenCalledOnce();
    expect(d.watcherManager.quiesceAll).not.toHaveBeenCalled();
    expect(d.watcherManager.pauseAll).not.toHaveBeenCalled();
    expect(d.vectorDb.cleanupDeletedRows).not.toHaveBeenCalled();
    await expect(
      d.operations.runShared("search", undefined, async () => "available"),
    ).resolves.toBe("available");
    clearInterval(d.boundedCleanupInterval);
  });

  it("does not enter preparation or query gates on scheduled bulk indexing", async () => {
    vi.useFakeTimers();
    const { d } = fixture();
    d.startBoundedCleanupLoop();
    let release!: () => void;
    const bulk = d.operations.runShared(
      "index-project",
      undefined,
      () => new Promise<void>((resolve) => (release = resolve)),
    );
    await vi.advanceTimersByTimeAsync(9 * 60_000);
    d.lastCleanupAttempt = Date.now();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(prepareBoundedMaintenanceRuntime).not.toHaveBeenCalled();
    expect(d.operations.status).toBe("open");
    release();
    await bulk;
    clearInterval(d.boundedCleanupInterval);
  });

  it.each([
    "add-project",
    "ensure-project",
    "index-project",
    "index-pending",
    "fts-build",
  ])("defers active %s before runtime/watcher/read admission", async (name) => {
    const { daemon, d } = fixture();
    let release!: () => void;
    const bulk = d.operations.runShared(
      name,
      undefined,
      () => new Promise<void>((resolve) => (release = resolve)),
    );
    await expect(daemon.runBoundedMaintenance()).resolves.toMatchObject({
      status: "skipped",
      reason: expect.stringContaining("indexing is active"),
    });
    expect(prepareBoundedMaintenanceRuntime).not.toHaveBeenCalled();
    expect(d.watcherManager.quiesceAll).not.toHaveBeenCalled();
    expect(d.watcherManager.pauseAll).not.toHaveBeenCalled();
    expect(daemon.operationStatus()).toBe("open");
    release();
    await bulk;
  });

  it("rechecks indexing after runtime preparation yields", async () => {
    const { daemon, d } = fixture();
    let prepared!: (runtime: { executable: string }) => void;
    vi.mocked(prepareBoundedMaintenanceRuntime).mockImplementationOnce(
      () => new Promise((resolve) => (prepared = resolve)),
    );
    const cleanup = daemon.runBoundedMaintenance();
    let release!: () => void;
    const bulk = d.operations.runShared(
      "index-project",
      undefined,
      () => new Promise<void>((resolve) => (release = resolve)),
    );
    prepared({ executable: "fixture" });
    await expect(cleanup).resolves.toMatchObject({ status: "skipped" });
    expect(d.watcherManager.quiesceAll).not.toHaveBeenCalled();
    expect(d.watcherManager.pauseAll).not.toHaveBeenCalled();
    release();
    await bulk;
  });

  it("keeps searches available while watcher writes pause, then resumes without detaching", async () => {
    const { daemon, d } = fixture();
    let releaseQuiesce!: () => void;
    d.watcherManager.pauseAll.mockImplementationOnce(
      () =>
        new Promise<string[]>((resolve) => {
          d.watcherManager.isPaused = true;
          releaseQuiesce = () => resolve(["/fixture"]);
        }),
    );
    const cleanup = daemon.runBoundedMaintenance();
    await Promise.resolve();
    await Promise.resolve();
    await expect(
      d.operations.runShared("search", undefined, async () => "before tag"),
    ).resolves.toBe("before tag");
    // A competing cleanup refused admission must leave the owner's pause intact.
    await expect(daemon.runVersionCleanup()).rejects.toThrow("daemon busy");
    expect(d.watcherManager.isPaused).toBe(true);
    d.vectorDb.cleanupDeletedRows.mockImplementationOnce(
      async (_runtime: unknown, readers: any) => {
        readers.open({
          beforeVersion: 7,
          readerTag: "gmax-before-1",
          receiptId: "attempt-1",
        });
        await expect(
          d.operations.runShared(
            "search",
            undefined,
            async () => "tag protected",
          ),
        ).resolves.toBe("tag protected");
        await readers.drain();
        return completed;
      },
    );
    releaseQuiesce();
    await expect(cleanup).resolves.toEqual(completed);
    expect(d.watcherManager.pauseAll).toHaveBeenCalledWith(30_000);
    expect(d.watcherManager.resumePaused).toHaveBeenCalledOnce();
    expect(d.watcherManager.isPaused).toBe(false);
    // Unsubscribing re-crawled the tree and walked it again on every attempt.
    expect(d.watcherManager.quiesceAll).not.toHaveBeenCalled();
    expect(d.watcherManager.resumeAll).not.toHaveBeenCalled();
    expect(d.watcherManager.catchupAll).not.toHaveBeenCalled();
    expect(daemon.operationStatus()).toBe("open");
  });

  it("detaches paused watchers when the service pauses during maintenance", async () => {
    const { daemon, d } = fixture();
    d.vectorDb.cleanupDeletedRows.mockImplementationOnce(async () => {
      d.pausedReason = "critical pressure";
      return completed;
    });
    await daemon.runBoundedMaintenance();
    expect(d.watcherManager.resumePaused).not.toHaveBeenCalled();
    expect(d.watcherManager.quiesceAll).toHaveBeenCalledOnce();
  });

  it("coalesces concurrent requests and restores watchers after uncertainty", async () => {
    const { daemon, d } = fixture();
    d.vectorDb.cleanupDeletedRows.mockRejectedValueOnce(
      new Error("native attempt uncertain"),
    );
    const first = daemon.runBoundedMaintenance();
    const second = daemon.runBoundedMaintenance();
    expect(first).toBe(second);
    await expect(first).rejects.toThrow("uncertain");
    expect(d.vectorDb.cleanupDeletedRows).toHaveBeenCalledOnce();
    expect(d.watcherManager.resumePaused).toHaveBeenCalledOnce();
    expect(d.watcherManager.isPaused).toBe(false);
    expect(daemon.operationStatus()).toBe("open");
  });
});

describe("watched batches behind an exclusive operation", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  function holdExclusive() {
    const daemon = new Daemon();
    const d = daemon as any;
    vi.spyOn(d, "assertHeavyOperationAdmission").mockImplementation(() => {});
    let release!: () => void;
    const exclusive = d.operations.runExclusive(
      "bounded-maintenance",
      async () => {},
      () => new Promise<void>((resolve) => (release = resolve)),
    );
    const runBatch = <T>(signal: AbortSignal, fn: () => Promise<T>) =>
      d.watcherManager.deps.runProjectOperation(
        "/fixture",
        "watch-batch",
        signal,
        fn,
      ) as Promise<T>;
    return { d, exclusive, release: () => release(), runBatch };
  }

  it("wait with a backoff and run once the store is free", async () => {
    vi.useFakeTimers();
    const { d, exclusive, release, runBatch } = holdExclusive();
    await vi.advanceTimersByTimeAsync(0);
    const shared = vi.spyOn(d.operations, "runShared");
    const fn = vi.fn(async () => "written");
    const settled = runBatch(new AbortController().signal, fn).then(
      (value) => ({ value }),
      (error: unknown) => ({ error }),
    );
    await vi.advanceTimersByTimeAsync(60_000);
    expect(fn).not.toHaveBeenCalled();
    // 250 ms doubling to 5 s: about 15 refusals a minute, not thousands.
    expect(shared.mock.calls.length).toBeGreaterThan(1);
    expect(shared.mock.calls.length).toBeLessThanOrEqual(16);
    release();
    await exclusive;
    await vi.advanceTimersByTimeAsync(5000);
    await expect(settled).resolves.toEqual({ value: "written" });
    expect(fn).toHaveBeenCalledOnce();
  });

  it("stop waiting when the batch is cancelled", async () => {
    vi.useFakeTimers();
    const { exclusive, release, runBatch } = holdExclusive();
    await vi.advanceTimersByTimeAsync(0);
    const ac = new AbortController();
    const fn = vi.fn(async () => "written");
    const settled = runBatch(ac.signal, fn).then(
      (value) => ({ value }),
      (error: unknown) => ({ error }),
    );
    await vi.advanceTimersByTimeAsync(1000);
    ac.abort();
    await expect(settled).resolves.toMatchObject({
      error: expect.objectContaining({ name: "AbortError" }),
    });
    release();
    await exclusive;
    await vi.advanceTimersByTimeAsync(10_000);
    expect(fn).not.toHaveBeenCalled();
  });
});
