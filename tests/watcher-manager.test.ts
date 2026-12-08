import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import type { AsyncSubscription, SubscribeCallback } from "@parcel/watcher";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@parcel/watcher", () => ({ subscribe: vi.fn() }));

vi.mock("../src/lib/utils/watcher-store", () => ({
  registerWatcher: vi.fn(),
  unregisterWatcherByRoot: vi.fn(),
}));

vi.mock("../src/lib/utils/project-registry", () => ({
  getProject: vi.fn(),
  registerProject: vi.fn(),
}));

import { WatcherManager } from "../src/lib/daemon/watcher-manager";
import { ProjectBatchProcessor } from "../src/lib/index/batch-processor";
import { ProjectFilePolicy } from "../src/lib/index/file-policy";
import {
  NEW_FOLDER_RESUBSCRIBE_DELAY_MS,
  NEW_FOLDERS_UNWATCHED,
  POSSIBLE_OVERFLOW_EVENT_COUNT,
} from "../src/lib/index/watcher-core";
import * as fileUtils from "../src/lib/utils/file-utils";
import { KeyedMutex } from "../src/lib/utils/keyed-mutex";
import { registerWatcher } from "../src/lib/utils/watcher-store";

describe("WatcherManager.unwatchProject", () => {
  afterEach(() => vi.restoreAllMocks());

  function deps() {
    return {
      processors: new Map(),
      evictSearcher: vi.fn(),
      touchActivity: vi.fn(),
      getShuttingDown: () => false,
    } as any;
  }

  it.each(["updated", "retimed", "deleted", "unchanged"])(
    "does not restore old metadata when a live file is %s during hash verification",
    async (change) => {
      const root = await fs.mkdtemp(
        path.join(os.tmpdir(), "gmax-catchup-meta-race-"),
      );
      const source = path.join(root, "source.ts");
      const content = Buffer.from("export const value = 1;\n");
      await fs.writeFile(source, content);
      const stat = await fs.stat(source);
      let current: any = {
        hash: fileUtils.computeContentHash(content, source),
        mtimeMs: stat.mtimeMs - 1000,
        size: stat.size,
        hashVersion: 1,
        hasVectors: true,
      };
      const metaCache = {
        getKeysWithPrefix: vi.fn(async () => new Set([source])),
        get: vi.fn(() => current),
        put: vi.fn((_path, entry) => {
          current = entry;
        }),
      };
      const read = fileUtils.readFileSnapshot;
      vi.spyOn(fileUtils, "readFileSnapshot").mockImplementation(
        async (...args) => {
          const snapshot = await read(...args);
          // A live batch commits its metadata while the background read yields.
          if (change === "updated")
            current = {
              ...current,
              hash: "new live hash",
              mtimeMs: stat.mtimeMs + 1000,
            };
          else if (change === "retimed")
            current = { ...current, mtimeMs: stat.mtimeMs + 1000 };
          else if (change === "deleted") current = undefined;
          return snapshot;
        },
      );
      const vectorDb = {
        getDistinctPathsForPrefix: vi.fn(async () => new Set([source])),
      };
      const manager = new WatcherManager({
        ...deps(),
        getMetaCache: () => metaCache,
        getVectorDb: () => vectorDb,
      } as any) as any;
      const processor = new ProjectBatchProcessor({
        projectRoot: root,
        metaCache: metaCache as any,
        vectorDb: vectorDb as any,
      });
      try {
        await manager.catchupScan(
          root,
          processor,
          new AbortController().signal,
        );
        if (change === "unchanged") {
          expect(metaCache.put).toHaveBeenCalledOnce();
          expect(current.mtimeMs).toBe(stat.mtimeMs);
        } else {
          expect(metaCache.put).not.toHaveBeenCalled();
          if (change === "updated") expect(current.hash).toBe("new live hash");
          else if (change === "retimed")
            expect(current.mtimeMs).toBe(stat.mtimeMs + 1000);
          else expect(current).toBeUndefined();
        }
      } finally {
        await processor.close();
        await fs.rm(root, { recursive: true, force: true });
      }
    },
  );

  it("tags reconciliation changes and retirements as background work", async () => {
    const root = await fs.mkdtemp(
      path.join(os.tmpdir(), "gmax-catchup-queue-"),
    );
    const source = path.join(root, "source.ts");
    const removed = path.join(root, "removed.json");
    await fs.writeFile(source, "export const source = 1;\n");
    const metaCache = {
      getKeysWithPrefix: vi.fn(async () => new Set([removed])),
      get: vi.fn(),
      put: vi.fn(),
      delete: vi.fn(),
    };
    const vectorDb = {
      getDistinctPathsForPrefix: vi.fn(async () => new Set([removed])),
    };
    const dependencies = {
      ...deps(),
      getMetaCache: () => metaCache,
      getVectorDb: () => vectorDb,
    } as any;
    const processor = new ProjectBatchProcessor({
      projectRoot: root,
      metaCache: metaCache as any,
      vectorDb: vectorDb as any,
    });
    dependencies.processors.set(root, processor);
    const wm = new WatcherManager(dependencies) as any;
    try {
      await wm.catchupScan(root, processor, new AbortController().signal);
      expect(processor.progress.queue).toMatchObject({
        live: 0,
        catchup: 1,
        cleanup: 1,
        oldestLiveEditAgeMs: null,
      });
    } finally {
      await wm.unwatchProject(root);
      await fs.rm(root, { recursive: true, force: true });
    }
  });

  // indexPendingProject unwatches while it holds the project lock. A live
  // batch already queued for that lock must be cancelled, not awaited.
  it("unwatches under the project lock while a live batch waits for it", async () => {
    const root = await fs.mkdtemp(
      path.join(os.tmpdir(), "gmax-manager-queued-batch-"),
    );
    const source = path.join(root, "source.ts");
    await fs.writeFile(source, "export const value = 1;\n");
    const watcher = await import("@parcel/watcher");
    vi.mocked(watcher.subscribe)
      .mockClear()
      .mockImplementation(async () => ({ unsubscribe: vi.fn(async () => {}) }));
    const mutex = new KeyedMutex();
    const admitted = vi.fn();
    const dependencies = {
      ...deps(),
      getVectorDb: () => ({ diskPressure: "ok" }),
      getMetaCache: () => ({ get: vi.fn() }),
      runProjectOperation: (
        projectRoot: string,
        _name: string,
        signal: AbortSignal | undefined,
        fn: (signal: AbortSignal) => Promise<unknown>,
      ) =>
        mutex.run(projectRoot, signal, () => {
          admitted();
          return fn(signal ?? new AbortController().signal);
        }),
    } as any;
    const wm = new WatcherManager(dependencies);
    vi.spyOn(wm as any, "runCatchup").mockResolvedValue(undefined);
    try {
      await wm.watchProject(root, { catchup: false });
      const processor = dependencies.processors.get(root) as any;
      await mutex.run(root, undefined, async () => {
        processor.handleFileEvent("change", source);
        processor.startBatch();
        await wm.unwatchProject(root);
      });
      expect(admitted).not.toHaveBeenCalled();
      expect(dependencies.processors.has(root)).toBe(false);
    } finally {
      await wm.unwatchProject(root);
      await fs.rm(root, { recursive: true, force: true });
    }
  });

  it("refreshes native exclusions on policy edits, including re-inclusions and deletion", async () => {
    const root = await fs.mkdtemp(
      path.join(os.tmpdir(), "gmax-manager-ignore-"),
    );
    const policy = path.join(root, ".gmaxignore");
    const watcher = await import("@parcel/watcher");
    let notify!: SubscribeCallback;
    const unsubscribe = vi.fn(async () => {});
    vi.mocked(watcher.subscribe)
      .mockClear()
      .mockImplementation(async (_root, callback) => {
        notify = callback;
        return { unsubscribe };
      });
    const dependencies = {
      ...deps(),
      getVectorDb: () => ({ diskPressure: "ok" }),
      getMetaCache: () => ({ get: vi.fn() }),
      getShuttingDown: () => false,
      touchActivity: vi.fn(),
    } as any;
    const wm = new WatcherManager(dependencies);
    const catchup = vi
      .spyOn(wm as any, "runCatchup")
      .mockResolvedValue(undefined);
    try {
      await fs.writeFile(policy, "/artifacts/**/*.json\n");
      await wm.watchProject(root, { catchup: false });
      expect(vi.mocked(watcher.subscribe).mock.calls[0][2]?.ignore).toContain(
        "artifacts/**/*.json",
      );
      await fs.writeFile(
        policy,
        "/artifacts/**/*.json\n!artifacts/source.json\n",
      );
      notify(null, [{ type: "update", path: policy }]);
      await vi.waitFor(() => expect(catchup).toHaveBeenCalledTimes(1));
      expect(
        vi.mocked(watcher.subscribe).mock.calls[1][2]?.ignore,
      ).not.toContain("artifacts/**/*.json");
      expect(unsubscribe).toHaveBeenCalledOnce();
      await fs.unlink(policy);
      notify(null, [{ type: "delete", path: policy }]);
      await vi.waitFor(() => expect(catchup).toHaveBeenCalledTimes(2));
      // Removing an already empty native policy needs no subscription churn.
      expect(watcher.subscribe).toHaveBeenCalledTimes(2);
      expect(unsubscribe).toHaveBeenCalledOnce();
    } finally {
      await wm.unwatchProject(root);
      await fs.rm(root, { recursive: true, force: true });
    }
  });

  it("disposes a subscription that finishes after unwatch begins", async () => {
    const watcher = await import("@parcel/watcher");
    let finish!: (value: AsyncSubscription) => void;
    vi.mocked(watcher.subscribe)
      .mockClear()
      .mockImplementation(
        () =>
          new Promise((resolve) => {
            finish = resolve;
          }),
      );
    const dependencies = deps();
    const root = "/p/app";
    const processor = { close: vi.fn(async () => {}) };
    dependencies.processors.set(root, processor);
    const wm = new WatcherManager(dependencies) as any;
    const subscribing = wm.subscribeWatcher(root, processor);
    await vi.waitFor(() => expect(watcher.subscribe).toHaveBeenCalledOnce());
    const unwatching = wm.unwatchProject(root);
    const unsubscribe = vi.fn(async () => {});
    finish({ unsubscribe });
    await Promise.all([subscribing, unwatching]);
    expect(unsubscribe).toHaveBeenCalledOnce();
    expect(wm.subscriptions.size).toBe(0);
    expect(processor.close).toHaveBeenCalledOnce();
  });

  it("counts every watcher drop and recovers while throttling repeated error logs", async () => {
    const watcher = await import("@parcel/watcher");
    let notify!: (error: Error, events: []) => void;
    vi.mocked(watcher.subscribe).mockImplementation(async (_root, callback) => {
      notify = callback;
      return { unsubscribe: async () => {} };
    });
    const d = deps();
    const root = "/p/app";
    const processor = {};
    d.processors.set(root, processor);
    const wm = new WatcherManager(d) as any;
    const recover = vi.spyOn(wm, "recoverWatcher").mockImplementation(() => {});
    const logs = vi.spyOn(console, "error").mockImplementation(() => {});
    const now = vi.spyOn(Date, "now").mockReturnValue(1000);
    await wm.subscribeWatcher(root, processor);
    for (let i = 0; i < 5; i++) notify(new Error("Events were dropped"), []);
    expect(wm.health(root).overflowCount).toBe(5);
    expect(logs).toHaveBeenCalledOnce();
    expect(recover).toHaveBeenCalledTimes(5);
    now.mockReturnValue(61_000);
    notify(new Error("Events were dropped"), []);
    expect(wm.health(root).overflowCount).toBe(6);
    expect(logs).toHaveBeenCalledTimes(2);
  });

  it.each([
    "Events were dropped by the FSEvents client. File system must be re-scanned.",
    "Events were dropped by the kernel. File system must be re-scanned.",
    "Too many events. File system must be re-scanned.",
  ])(
    "keeps native edits and reconciles a continuing FSEvents stream: %s",
    async (message) => {
      const watcher = await import("@parcel/watcher");
      let notify!: SubscribeCallback;
      const unsubscribe = vi.fn(async () => {});
      vi.mocked(watcher.subscribe).mockClear();
      vi.mocked(watcher.subscribe).mockImplementation(
        async (_root, callback) => {
          notify = callback;
          return { unsubscribe };
        },
      );
      const d = deps();
      const root = "/p/app";
      const processor = {
        handleFileEvent: vi.fn(),
        close: vi.fn(async () => {}),
      };
      d.processors.set(root, processor);
      const wm = new WatcherManager(d) as any;
      const recover = vi.spyOn(wm, "recoverWatcher");
      const scan = vi.spyOn(wm, "runCatchup").mockResolvedValue(undefined);
      vi.spyOn(console, "error").mockImplementation(() => {});
      await wm.subscribeWatcher(root, processor);
      notify(new Error(message), [
        { type: "update", path: `${root}/saved.ts` },
      ]);
      notify(null, [{ type: "delete", path: `${root}/removed.ts` }]);
      expect(processor.handleFileEvent.mock.calls).toEqual([
        ["change", `${root}/saved.ts`],
        ["unlink", `${root}/removed.ts`],
      ]);
      expect(scan).toHaveBeenCalledOnce();
      expect(recover).not.toHaveBeenCalled();
      expect(unsubscribe).not.toHaveBeenCalled();
      expect(watcher.subscribe).toHaveBeenCalledOnce();
      expect(wm.health(root)).toMatchObject({
        overflowCount: 1,
        watcherMode: "recovering",
      });
      await wm.unwatchProject(root);
    },
  );

  it("coalesces gaps during a scan and cancels the follow-up on unwatch", async () => {
    vi.useFakeTimers();
    try {
      const watcher = await import("@parcel/watcher");
      let notify!: SubscribeCallback;
      vi.mocked(watcher.subscribe).mockClear();
      vi.mocked(watcher.subscribe).mockImplementation(
        async (_root, callback) => {
          notify = callback;
          return { unsubscribe: vi.fn(async () => {}) };
        },
      );
      const d = deps();
      const root = "/p/app";
      const processor = {
        handleFileEvent: vi.fn(),
        close: vi.fn(async () => {}),
      };
      d.processors.set(root, processor);
      const wm = new WatcherManager(d) as any;
      const scan = vi.spyOn(wm, "catchupScan").mockImplementation(async () => {
        (wm as any).overflowPendingRoots.delete(root);
        return true;
      });
      vi.spyOn(console, "error").mockImplementation(() => {});
      await wm.subscribeWatcher(root, processor);
      const gap = new Error(
        "Events were dropped by the FSEvents client. File system must be re-scanned.",
      );
      notify(gap, []);
      await Promise.resolve();
      await Promise.resolve();
      for (let i = 0; i < 50; i++) notify(gap, []);
      expect(scan).toHaveBeenCalledOnce();
      expect(wm.deferredCatchups.size).toBe(1);
      expect(wm.health(root).overflowCount).toBe(51);
      await vi.advanceTimersByTimeAsync(29_999);
      expect(scan).toHaveBeenCalledOnce();
      await vi.advanceTimersByTimeAsync(1);
      expect(scan).toHaveBeenCalledTimes(2);
      expect(wm.health(root).watcherMode).toBe("native");
      notify(gap, []);
      await wm.unwatchProject(root);
      await vi.advanceTimersByTimeAsync(60_000);
      expect(scan).toHaveBeenCalledTimes(2);
      expect(watcher.subscribe).toHaveBeenCalledOnce();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a gap arriving during reconciliation visible until a later complete scan", async () => {
    const watcher = await import("@parcel/watcher");
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "gmax-gap-scan-"));
    let notify!: SubscribeCallback;
    vi.mocked(watcher.subscribe).mockImplementation(async (_root, callback) => {
      notify = callback;
      return { unsubscribe: vi.fn(async () => {}) };
    });
    const metaCache = {
      getKeysWithPrefix: vi.fn(async () => new Set<string>()),
      get: vi.fn(),
      put: vi.fn(),
    };
    const vectorDb = {
      getDistinctPathsForPrefix: vi.fn(async () => new Set<string>()),
    };
    const d = {
      ...deps(),
      getMetaCache: () => metaCache,
      getVectorDb: () => vectorDb,
    };
    const processor = new ProjectBatchProcessor({
      projectRoot: root,
      metaCache: metaCache as any,
      vectorDb: vectorDb as any,
    });
    d.processors.set(root, processor);
    const wm = new WatcherManager(d) as any;
    vi.spyOn(wm, "requestOverflowCatchup").mockImplementation(() => {});
    vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      await wm.subscribeWatcher(root, processor);
      const gap = new Error("Too many events. File system must be re-scanned.");
      notify(gap, []);
      metaCache.getKeysWithPrefix.mockImplementationOnce(async () => {
        notify(gap, []);
        return new Set<string>();
      });
      await wm.catchupScan(root, processor, new AbortController().signal);
      expect(wm.health(root)).toMatchObject({
        overflowCount: 2,
        watcherMode: "recovering",
        watcherRecovery: {
          gapCount: 2,
          terminalErrorCount: 0,
          coveredGapCount: 1,
          outstandingGapCount: 1,
          reconciliationNeeded: true,
          lastScan: { id: 1, outcome: "complete", gapCountAtStart: 1 },
        },
      });
      await wm.catchupScan(root, processor, new AbortController().signal);
      expect(wm.health(root)).toMatchObject({
        watcherMode: "native",
        watcherRecovery: {
          coveredGapCount: 2,
          outstandingGapCount: 0,
          reconciliationNeeded: false,
          lastCompleteScan: { id: 2, gapCountAtStart: 2 },
        },
      });
    } finally {
      await wm.unwatchProject(root);
      await fs.rm(root, { recursive: true, force: true });
    }
  });

  it.each(["refused", "failed", "aborted", "incomplete"])(
    "does not cover a gap when recovery is %s",
    async (outcome) => {
      const root = await fs.mkdtemp(
        path.join(os.tmpdir(), "gmax-gap-evidence-"),
      );
      const watcher = await import("@parcel/watcher");
      let notify!: SubscribeCallback;
      vi.mocked(watcher.subscribe).mockImplementation(
        async (_root, callback) => {
          notify = callback;
          return { unsubscribe: vi.fn(async () => {}) };
        },
      );
      const cache = {
        getKeysWithPrefix: vi.fn(async () => new Set<string>()),
        get: vi.fn(),
        put: vi.fn(),
      };
      const db = {
        getDistinctPathsForPrefix: vi.fn(async () => new Set<string>()),
      };
      const d = { ...deps(), getMetaCache: () => cache, getVectorDb: () => db };
      const processor = new ProjectBatchProcessor({
        projectRoot: root,
        metaCache: cache as any,
        vectorDb: db as any,
      });
      d.processors.set(root, processor);
      const wm = new WatcherManager(d) as any;
      vi.spyOn(wm, "requestOverflowCatchup").mockImplementation(() => {});
      vi.spyOn(console, "error").mockImplementation(() => {});
      try {
        await wm.subscribeWatcher(root, processor);
        await wm.catchupScan(root, processor, new AbortController().signal);
        notify(
          new Error("Too many events. File system must be re-scanned."),
          [],
        );
        const controller = new AbortController();
        if (outcome === "refused") {
          d.runProjectOperation = vi.fn(async () => {
            throw new Error("admission refused /private-path");
          });
          await expect(wm.runCatchup(root, processor)).rejects.toThrow(
            "admission refused",
          );
        } else if (outcome === "failed") {
          cache.getKeysWithPrefix.mockRejectedValueOnce(
            new Error("private backend error"),
          );
          await expect(
            wm.catchupScan(root, processor, controller.signal),
          ).rejects.toThrow("private backend error");
        } else {
          if (outcome === "aborted") controller.abort();
          else await fs.rm(root, { recursive: true, force: true });
          expect(await wm.catchupScan(root, processor, controller.signal)).toBe(
            false,
          );
        }
        const recovery = wm.health(root).watcherRecovery;
        expect(recovery).toMatchObject({
          gapCount: 1,
          coveredGapCount: 0,
          outstandingGapCount: 1,
          reconciliationNeeded: true,
          lastCompleteScan: { id: 1, outcome: "complete" },
        });
        if (outcome === "refused")
          expect(recovery.lastAttemptFailure).toMatchObject({
            scanStarted: false,
          });
        else expect(recovery.lastScan.outcome).toBe(outcome);
        expect(JSON.stringify(recovery)).not.toContain("private");
      } finally {
        await wm.unwatchProject(root);
        await fs.rm(root, { recursive: true, force: true });
      }
    },
  );

  it("still retries terminal failures and falls back after repeated failed streams", async () => {
    vi.useFakeTimers();
    try {
      const watcher = await import("@parcel/watcher");
      let notify!: SubscribeCallback;
      const unsubscribe = vi.fn(async () => {});
      vi.mocked(watcher.subscribe).mockClear();
      vi.mocked(watcher.subscribe).mockImplementation(
        async (_root, callback) => {
          notify = callback;
          return { unsubscribe };
        },
      );
      const d = deps();
      const root = "/p/app";
      const processor = {
        handleFileEvent: vi.fn(),
        close: vi.fn(async () => {}),
      };
      d.processors.set(root, processor);
      const wm = new WatcherManager(d) as any;
      vi.spyOn(wm, "runCatchup").mockResolvedValue(undefined);
      vi.spyOn(console, "error").mockImplementation(() => {});
      await wm.subscribeWatcher(root, processor);
      for (const delay of [3000, 6000, 12000]) {
        notify(new Error("backend stopped"), []);
        await vi.advanceTimersByTimeAsync(delay);
        // Native policy reads use real filesystem I/O even under fake timers.
        // Wait for the new callback to attach before failing that generation.
        await vi.waitFor(() =>
          expect(wm.pendingOps.has(`recover:${root}`)).toBe(false),
        );
      }
      notify(new Error("backend stopped"), []);
      expect(wm.health(root)).toMatchObject({
        watcherMode: "polling",
        overflowCount: 4,
      });
      expect(unsubscribe).toHaveBeenCalledTimes(4);
      expect(watcher.subscribe).toHaveBeenCalledTimes(4);
      await wm.unwatchProject(root);
    } finally {
      vi.useRealTimers();
    }
  });

  it("ignores errors and events from an obsolete subscription generation", async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "gmax-generation-"));
    const watcher = await import("@parcel/watcher");
    const callbacks: SubscribeCallback[] = [];
    vi.mocked(watcher.subscribe).mockImplementation(async (_root, callback) => {
      callbacks.push(callback);
      return { unsubscribe: vi.fn(async () => {}) };
    });
    const d = deps();
    const processor = {
      handleFileEvent: vi.fn(),
      close: vi.fn(async () => {}),
    };
    d.processors.set(root, processor);
    const wm = new WatcherManager(d) as any;
    const recover = vi.spyOn(wm, "recoverWatcher");
    try {
      await fs.writeFile(path.join(root, ".gmaxignore"), "/first/**/*.json\n");
      await wm.subscribeWatcher(root, processor);
      await fs.writeFile(path.join(root, ".gmaxignore"), "/second/**/*.json\n");
      await wm.subscribeWatcher(root, processor);
      expect(callbacks).toHaveLength(2);
      callbacks[0](new Error("backend stopped"), [
        { type: "update", path: `${root}/old.ts` },
      ]);
      callbacks[1](null, [{ type: "update", path: `${root}/new.ts` }]);
      expect(recover).not.toHaveBeenCalled();
      expect(wm.health(root).overflowCount).toBe(0);
      expect(processor.handleFileEvent).toHaveBeenCalledExactlyOnceWith(
        "change",
        `${root}/new.ts`,
      );
    } finally {
      await wm.unwatchProject(root);
      await fs.rm(root, { recursive: true, force: true });
    }
  });

  it("skips the re-subscribe on a policy event that leaves the ignore identity unchanged", async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "gmax-same-policy-"));
    const policy = path.join(root, ".gmaxignore");
    const watcher = await import("@parcel/watcher");
    let notify!: SubscribeCallback;
    const unsubscribe = vi.fn(async () => {});
    vi.mocked(watcher.subscribe)
      .mockClear()
      .mockImplementation(async (_root, callback) => {
        notify = callback;
        return { unsubscribe };
      });
    const dependencies = {
      ...deps(),
      getVectorDb: () => ({ diskPressure: "ok" }),
      getMetaCache: () => ({ get: vi.fn() }),
    } as any;
    const wm = new WatcherManager(dependencies);
    const catchup = vi
      .spyOn(wm as any, "runCatchup")
      .mockResolvedValue(undefined);
    try {
      await fs.writeFile(policy, "/artifacts/**/*.json\n");
      await wm.watchProject(root, { catchup: false });
      expect(watcher.subscribe).toHaveBeenCalledOnce();
      await fs.writeFile(policy, "# comment\n/artifacts/**/*.json\n");
      notify(null, [{ type: "update", path: policy }]);
      await vi.waitFor(() => expect(catchup).toHaveBeenCalledOnce());
      expect(watcher.subscribe).toHaveBeenCalledOnce();
      expect(unsubscribe).not.toHaveBeenCalled();
      expect(wm.health(root).watcherRecovery?.exclusions?.attached).toBe(true);

      // A terminal failure still forces a fresh subscription with that policy.
      vi.spyOn(console, "error").mockImplementation(() => {});
      await (wm as any).subscribeWatcher(
        root,
        dependencies.processors.get(root),
      );
      expect(watcher.subscribe).toHaveBeenCalledOnce();
      vi.spyOn(wm as any, "recoverWatcher").mockImplementation(() => {});
      notify(new Error("backend stopped"), []);
      await (wm as any).subscribeWatcher(
        root,
        dependencies.processors.get(root),
      );
      expect(watcher.subscribe).toHaveBeenCalledTimes(2);
      expect(unsubscribe).toHaveBeenCalledOnce();
    } finally {
      await wm.unwatchProject(root);
      await fs.rm(root, { recursive: true, force: true });
    }
  });

  it("reports polling, recovery, failures, and successful reconciliation independently", async () => {
    const wm = new WatcherManager(deps());
    const root = "/p/app";
    const poll = setInterval(() => {}, 1_000_000);
    (wm as any).pollIntervals.set(root, poll);
    (wm as any).terminalFailures.set(root, new Set(["/p/app/a.ts"]));
    (wm as any).reconciledAt.set(root, 123);
    (wm as any).catchupDurations.set(root, 45);
    (wm as any).overflowCounts.set(root, 8);
    expect(wm.health(root)).toMatchObject({
      watcherMode: "polling",
      failedFiles: 1,
      degraded: true,
      lastReconciledAt: 123,
      catchupMs: 45,
      overflowCount: 8,
    });
    await wm.unwatchProject(root);
  });
  it("stops poll-mode timers and the FSEvents recovery probe for the root", async () => {
    // Empty processors map → unwatchProject early-returns after timer cleanup,
    // which is exactly the path we're exercising. Other deps go unused here.
    const wm = new WatcherManager(deps());
    const clearSpy = vi.spyOn(globalThis, "clearInterval");

    const poll = setInterval(() => {}, 1_000_000);
    const recovery = setInterval(() => {}, 1_000_000);
    const lifecycle = new AbortController();
    (wm as any).pollIntervals.set("/p/app", poll);
    (wm as any).pollRecoveryTimers.set("/p/app", recovery);
    (wm as any).watchLifecycles.set("/p/app", lifecycle);

    await wm.unwatchProject("/p/app");

    expect((wm as any).pollIntervals.has("/p/app")).toBe(false);
    expect((wm as any).pollRecoveryTimers.has("/p/app")).toBe(false);
    expect(clearSpy).toHaveBeenCalledWith(poll);
    expect(clearSpy).toHaveBeenCalledWith(recovery);
    expect(lifecycle.signal.aborted).toBe(true);
  });

  it("leaves another project's poll timers untouched", async () => {
    const wm = new WatcherManager(deps());
    const other = setInterval(() => {}, 1_000_000);
    (wm as any).pollIntervals.set("/p/other", other);

    await wm.unwatchProject("/p/app");

    expect((wm as any).pollIntervals.has("/p/other")).toBe(true);
    clearInterval(other);
  });

  it("coalesces overflow recoveries inside the cooldown into one catchup", async () => {
    vi.useFakeTimers();
    try {
      const processor = {} as any;
      const d = deps();
      d.processors.set("/p/app", processor);
      d.getShuttingDown = () => false;
      const wm = new WatcherManager(d);
      const runCatchup = vi.fn(async () => {});
      (wm as any).runCatchup = runCatchup;

      expect((wm as any).deferCatchup("/p/app", processor, 1000)).toBe(true);
      expect((wm as any).deferCatchup("/p/app", processor, 1000)).toBe(false);
      expect((wm as any).deferCatchup("/p/app", processor, 1000)).toBe(false);

      await vi.advanceTimersByTimeAsync(999);
      expect(runCatchup).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1);
      expect(runCatchup).toHaveBeenCalledTimes(1);
      expect((wm as any).deferredCatchups.has("/p/app")).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("drops a deferred catchup when the project is unwatched", async () => {
    vi.useFakeTimers();
    try {
      const wm = new WatcherManager(deps());
      const runCatchup = vi.fn(async () => {});
      (wm as any).runCatchup = runCatchup;
      (wm as any).deferCatchup("/p/app", {} as any, 1000);

      await wm.unwatchProject("/p/app");
      await vi.advanceTimersByTimeAsync(2000);

      expect((wm as any).deferredCatchups.has("/p/app")).toBe(false);
      expect(runCatchup).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("cancels a delayed recovery before closing the old processor", async () => {
    const root = "/p/app";
    const processor = { close: vi.fn(async () => {}) };
    const dependencies = deps();
    dependencies.processors.set(root, processor);
    const wm = new WatcherManager(dependencies);
    const timeout = setTimeout(() => {}, 1_000_000);
    const clearSpy = vi.spyOn(globalThis, "clearTimeout");
    (wm as any).recoveryTimeouts.set(root, timeout);
    (wm as any).pendingOps.add(`recover:${root}`);

    await wm.unwatchProject(root);

    expect(clearSpy).toHaveBeenCalledWith(timeout);
    expect((wm as any).pendingOps.has(`recover:${root}`)).toBe(false);
    expect(dependencies.processors.has(root)).toBe(false);
    expect(processor.close).toHaveBeenCalledOnce();
  });

  it("does not resurrect a watcher generation aborted during subscribe", async () => {
    const root = "/p/app";
    let finishSubscribe!: () => void;
    const subscribe = new Promise<void>((resolve) => {
      finishSubscribe = resolve;
    });
    const dependencies = {
      ...deps(),
      getVectorDb: () => ({ diskPressure: "ok" }),
      getMetaCache: () => ({ get: vi.fn() }),
      getShuttingDown: () => false,
      touchActivity: vi.fn(),
    } as any;
    const wm = new WatcherManager(dependencies);
    vi.spyOn(wm as any, "subscribeWatcher").mockReturnValue(subscribe);
    vi.spyOn(wm as any, "runCatchup").mockResolvedValue(true);

    const watching = wm.watchProject(root);
    await vi.waitFor(() =>
      expect(dependencies.processors.has(root)).toBe(true),
    );
    await wm.unwatchProject(root);
    finishSubscribe();
    await watching;

    expect(dependencies.processors.has(root)).toBe(false);
    expect((wm as any).watchLifecycles.has(root)).toBe(false);
  });

  it("keeps daemon watcher health degraded until a capped path succeeds", async () => {
    const root = "/p/app";
    const dependencies = {
      ...deps(),
      getVectorDb: () => ({ diskPressure: "ok" }),
      getMetaCache: () => ({ get: vi.fn() }),
      getShuttingDown: () => false,
      touchActivity: vi.fn(),
    } as any;
    const wm = new WatcherManager(dependencies);
    vi.spyOn(wm as any, "subscribeWatcher").mockResolvedValue(undefined);
    vi.spyOn(wm as any, "runCatchup").mockResolvedValue(true);

    await wm.watchProject(root);
    const processor = dependencies.processors.get(root) as any;
    processor.onTerminalFailure("/p/app/source.ts");
    expect((wm as any).isRootDegraded(root)).toBe(true);

    processor.onPathSuccess("/p/app/source.ts");
    expect((wm as any).isRootDegraded(root)).toBe(false);
    await wm.unwatchProject(root);
  });

  it("does not wait for an in-flight native subscribe during shutdown", async () => {
    const root = "/p/app";
    let shuttingDown = false;
    const dependencies = {
      ...deps(),
      getVectorDb: () => ({
        diskPressure: "ok",
        checkDiskPressure: () => "ok",
        deletePaths: vi.fn(async () => {}),
        compactIfNeeded: vi.fn(async () => {}),
      }),
      getMetaCache: () => ({ get: vi.fn() }),
      getShuttingDown: () => shuttingDown,
      touchActivity: vi.fn(),
    } as any;
    const wm = new WatcherManager(dependencies);
    const watcher = await import("@parcel/watcher");
    let finishSubscribe!: () => void;
    vi.mocked(watcher.subscribe)
      .mockClear()
      .mockImplementation(
        () =>
          new Promise((resolve) => {
            finishSubscribe = () =>
              resolve({ unsubscribe: vi.fn(async () => {}) });
          }),
      );
    let watched = false;
    const watching = wm
      .watchProject(root, { catchup: false })
      .finally(() => (watched = true));
    await vi.waitFor(() => expect(finishSubscribe).toBeTypeOf("function"));

    shuttingDown = true;
    let unwatched = false;
    const unwatch = wm.unwatchProject(root).then(() => (unwatched = true));
    // Both the unwatch and the watch that admitted the subscribe return.
    await vi.waitFor(() => expect(unwatched && watched).toBe(true));
    expect(dependencies.processors.has(root)).toBe(false);

    finishSubscribe();
    await unwatch;
    await watching;
  });

  it("returns to watching after a settled zero-reindex batch", async () => {
    const root = "/p/app";
    const dependencies = {
      ...deps(),
      getVectorDb: () => ({
        diskPressure: "ok",
        checkDiskPressure: () => "ok",
        deletePaths: vi.fn(async () => {}),
        compactIfNeeded: vi.fn(async () => {}),
      }),
      getMetaCache: () => ({ get: vi.fn() }),
      getShuttingDown: () => false,
      touchActivity: vi.fn(),
    } as any;
    const wm = new WatcherManager(dependencies);
    vi.spyOn(wm as any, "subscribeWatcher").mockResolvedValue(undefined);
    vi.spyOn(wm as any, "runCatchup").mockResolvedValue(true);
    await wm.watchProject(root, { catchup: false });
    const processor = dependencies.processors.get(root) as any;
    const register = vi.mocked(registerWatcher);
    register.mockClear();

    processor.handleFileEvent("change", "/p/app/missing.ts");
    expect(register).toHaveBeenLastCalledWith(
      expect.objectContaining({ status: "syncing" }),
    );

    // A saved change waits out the 2 s save-quiet window before a batch takes it.
    vi.useFakeTimers({ toFake: ["Date"] });
    try {
      vi.setSystemTime(Date.now() + 2_001);
      processor.startBatch();
      await processor.activeBatch;
    } finally {
      vi.useRealTimers();
    }

    expect(register).toHaveBeenLastCalledWith(
      expect.objectContaining({ status: "watching" }),
    );

    processor.onReindex(1, 5);
    processor.onBatchSettled();
    expect(register).toHaveBeenLastCalledWith(
      expect.objectContaining({
        status: "watching",
        lastReindex: expect.any(Number),
      }),
    );
    await wm.unwatchProject(root);
  });

  it("pauses writes without detaching and rescans only interrupted or requested roots", async () => {
    const dependencies = deps();
    const processor = (name: string) => ({
      name,
      pause: vi.fn(async () => {}),
      resume: vi.fn(),
      close: vi.fn(async () => {}),
    });
    const busy = processor("busy");
    const idle = processor("idle");
    const quiet = processor("quiet");
    dependencies.processors.set("/p/busy", busy);
    dependencies.processors.set("/p/idle", idle);
    dependencies.processors.set("/p/quiet", quiet);
    const wm = new WatcherManager(dependencies) as any;
    const subscription = { detach: vi.fn(async () => {}), retire: vi.fn() };
    wm.subscriptions.set("/p/busy", { processor: busy, subscription });
    let scanAborted = false;
    const scan = vi.spyOn(wm, "catchupScan").mockImplementation(
      async (_root: unknown, _processor: unknown, signal: any) =>
        new Promise<boolean>((resolve) => {
          if (signal.aborted) return resolve(false);
          signal.addEventListener("abort", () => {
            scanAborted = true;
            resolve(false);
          });
        }),
    );
    void wm.runCatchup("/p/busy", busy);
    await Promise.resolve();

    const roots = await wm.pauseAll(30_000);

    expect(new Set(roots)).toEqual(new Set(["/p/busy", "/p/idle", "/p/quiet"]));
    expect(scanAborted).toBe(true);
    for (const p of [busy, idle, quiet]) {
      expect(p.pause).toHaveBeenCalledOnce();
      expect(p.pause).toHaveBeenCalledWith(30_000);
      expect(p.close).not.toHaveBeenCalled();
    }
    expect(subscription.detach).not.toHaveBeenCalled();
    expect(subscription.retire).not.toHaveBeenCalled();
    expect(wm.subscriptions.size).toBe(1);
    expect(dependencies.processors.size).toBe(3);

    // A gap or poll scan requested while paused waits for resume.
    await wm.runCatchup("/p/idle", idle);
    expect(scan).toHaveBeenCalledOnce();

    scan.mockClear();
    scan.mockImplementation(async () => true);
    wm.resumePaused();
    expect(wm.isPaused).toBe(false);
    for (const p of [busy, idle, quiet])
      expect(p.resume).toHaveBeenCalledOnce();
    await vi.waitFor(() => expect(scan).toHaveBeenCalledTimes(2));
    expect(new Set(scan.mock.calls.map(([root]) => root))).toEqual(
      new Set(["/p/busy", "/p/idle"]),
    );
  });

  it("quiesces every processor and returns a resumable root snapshot", async () => {
    const dependencies = deps();
    const first = { close: vi.fn(async () => {}) };
    const second = { close: vi.fn(async () => {}) };
    dependencies.processors.set("/p/first", first);
    dependencies.processors.set("/p/second", second);
    const wm = new WatcherManager(dependencies);

    const roots = await wm.quiesceAll();

    expect(new Set(roots)).toEqual(new Set(["/p/first", "/p/second"]));
    expect(first.close).toHaveBeenCalledOnce();
    expect(second.close).toHaveBeenCalledOnce();
    expect(dependencies.processors.size).toBe(0);
  });

  describe("startup subscribe failures", () => {
    const root = "/p/app";
    const vanished = new Error(
      `inotify_add_watch on '${root}/docs/gone' failed: No such file or directory`,
    );
    let restorePlatform: () => void = () => {};

    function setPlatform(platform: NodeJS.Platform) {
      const original = Object.getOwnPropertyDescriptor(process, "platform")!;
      Object.defineProperty(process, "platform", {
        ...original,
        value: platform,
      });
      restorePlatform = () =>
        Object.defineProperty(process, "platform", original);
    }

    async function manager() {
      const dependencies = {
        ...deps(),
        getVectorDb: () => ({
          diskPressure: "ok",
          checkDiskPressure: () => "ok",
          deletePaths: vi.fn(async () => {}),
          compactIfNeeded: vi.fn(async () => {}),
        }),
        getMetaCache: () => ({ get: vi.fn() }),
      } as any;
      const wm = new WatcherManager(dependencies) as any;
      vi.spyOn(wm, "runCatchup").mockResolvedValue(undefined);
      vi.spyOn(console, "error").mockImplementation(() => {});
      vi.spyOn(console, "log").mockImplementation(() => {});
      return wm;
    }

    async function subscribeCalls(count: number) {
      const watcher = await import("@parcel/watcher");
      await vi.waitFor(() =>
        expect(watcher.subscribe).toHaveBeenCalledTimes(count),
      );
    }

    afterEach(() => {
      vi.useRealTimers();
      restorePlatform();
      restorePlatform = () => {};
    });

    it("falls to poll mode only after the vanished-path retries", async () => {
      vi.useFakeTimers();
      const watcher = await import("@parcel/watcher");
      vi.mocked(watcher.subscribe).mockReset().mockRejectedValue(vanished);
      const wm = await manager();

      const watching = wm.watchProject(root, { catchup: false });
      for (const [index, delay] of [2_000, 4_000, 8_000].entries()) {
        await subscribeCalls(index + 1);
        expect(wm.health(root).watcherMode).toBe("native");
        await vi.advanceTimersByTimeAsync(delay);
      }
      await watching;

      expect(watcher.subscribe).toHaveBeenCalledTimes(4);
      expect(wm.health(root).watcherMode).toBe("polling");
      expect(console.error).toHaveBeenCalledWith(
        expect.stringContaining(`vanished path ${root}/docs/gone`),
      );
      await wm.unwatchProject(root);
    });

    it("falls to poll mode at once on any other subscribe error", async () => {
      vi.useFakeTimers();
      const watcher = await import("@parcel/watcher");
      vi.mocked(watcher.subscribe)
        .mockReset()
        .mockRejectedValue(
          new Error("inotify_init1 failed: Too many open files"),
        );
      const wm = await manager();

      await wm.watchProject(root, { catchup: false });

      expect(watcher.subscribe).toHaveBeenCalledOnce();
      expect(wm.health(root).watcherMode).toBe("polling");
      await wm.unwatchProject(root);
    });

    it.each([
      ["linux", 5],
      ["darwin", 15],
    ] as const)(
      "on %s, probes back to native %i minutes into poll mode",
      async (platform, minutes) => {
        setPlatform(platform);
        vi.useFakeTimers();
        const watcher = await import("@parcel/watcher");
        vi.mocked(watcher.subscribe)
          .mockReset()
          .mockRejectedValueOnce(new Error("backend refused"))
          .mockResolvedValue({ unsubscribe: vi.fn(async () => {}) });
        const wm = await manager();
        await wm.watchProject(root, { catchup: false });
        expect(wm.health(root).watcherMode).toBe("polling");

        for (let minute = 5; minute < minutes; minute += 5) {
          await vi.advanceTimersByTimeAsync(5 * 60 * 1000);
          expect(wm.pendingOps.has(`probe:${root}`)).toBe(false);
        }
        await vi.advanceTimersByTimeAsync(5 * 60 * 1000);
        expect(wm.pendingOps.has(`probe:${root}`)).toBe(true);
        await subscribeCalls(2);
        await vi.waitFor(() =>
          expect(wm.health(root).watcherRecovery?.exclusions?.attached).toBe(
            true,
          ),
        );

        await vi.advanceTimersByTimeAsync(5 * 60 * 1000);
        await vi.waitFor(() =>
          expect(wm.pendingOps.has(`probe:${root}`)).toBe(false),
        );
        expect(wm.health(root).watcherMode).toBe("native");
        expect(wm.pollRecoveryTimers.has(root)).toBe(false);
        await wm.unwatchProject(root);
      },
    );
  });
});

describe("WatcherManager coverage on Linux", () => {
  let root: string;
  let notify: SubscribeCallback;
  let restorePlatform: () => void = () => {};

  async function setup() {
    const original = Object.getOwnPropertyDescriptor(process, "platform")!;
    Object.defineProperty(process, "platform", { ...original, value: "linux" });
    restorePlatform = () =>
      Object.defineProperty(process, "platform", original);
    root = await fs.mkdtemp(path.join(os.tmpdir(), "gmax-coverage-"));
    const watcher = await import("@parcel/watcher");
    vi.mocked(watcher.subscribe)
      .mockReset()
      .mockImplementation(async (_root, callback) => {
        notify = callback;
        return { unsubscribe: vi.fn(async () => {}) };
      });
    const dependencies = {
      processors: new Map(),
      evictSearcher: vi.fn(),
      touchActivity: vi.fn(),
      getShuttingDown: () => false,
      getMetaCache: () => ({
        getKeysWithPrefix: vi.fn(async () => new Set<string>()),
        get: vi.fn(),
      }),
      getVectorDb: () => ({
        getDistinctPathsForPrefix: vi.fn(async () => new Set<string>()),
      }),
    } as any;
    const processor = {
      handleFileEvent: vi.fn(),
      close: vi.fn(async () => {}),
      filePolicy: new ProjectFilePolicy(root),
      migrationTarget: () => null,
    };
    dependencies.processors.set(root, processor);
    const wm = new WatcherManager(dependencies) as any;
    vi.spyOn(console, "error").mockImplementation(() => {});
    vi.spyOn(console, "log").mockImplementation(() => {});
    await wm.subscribeWatcher(root, processor);
    return { wm, processor, watcher };
  }

  afterEach(async () => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    restorePlatform();
    restorePlatform = () => {};
    await fs.rm(root, { recursive: true, force: true });
  });

  it("is degraded while new folders wait for 1 re-subscribe, then catches up", async () => {
    vi.useFakeTimers();
    const { wm, processor, watcher } = await setup();
    const scan = vi.spyOn(wm, "runCatchup").mockResolvedValue(undefined);
    const nested = path.join(root, "made", "by", "mkdir", "a.ts");
    await fs.mkdir(path.dirname(nested), { recursive: true });
    await fs.writeFile(nested, "export const a = 1;\n");

    notify(null, [{ type: "create", path: path.join(root, "made") }]);
    await vi.waitFor(() =>
      expect(processor.handleFileEvent).toHaveBeenCalledWith("change", nested),
    );
    await vi.waitFor(() =>
      expect(wm.health(root)).toMatchObject({
        degraded: true,
        watcherMode: "degraded",
        watcherReason: NEW_FOLDERS_UNWATCHED,
      }),
    );

    await vi.advanceTimersByTimeAsync(NEW_FOLDER_RESUBSCRIBE_DELAY_MS);
    await vi.waitFor(() => expect(scan).toHaveBeenCalledOnce());
    expect(watcher.subscribe).toHaveBeenCalledTimes(2);
    const health = wm.health(root);
    expect(health).toMatchObject({ degraded: false, watcherMode: "native" });
    expect(health.watcherReason).toBeUndefined();
    await wm.unwatchProject(root);
  });

  it("is degraded after a possible inotify overflow until a complete catch-up that began after it", async () => {
    const { wm } = await setup();
    const request = vi
      .spyOn(wm, "requestOverflowCatchup")
      .mockImplementation(() => {});
    notify(
      null,
      Array.from({ length: POSSIBLE_OVERFLOW_EVENT_COUNT }, (_, index) => ({
        type: "update" as const,
        path: `${root}/f${index}.bin`,
      })),
    );

    expect(request).toHaveBeenCalledOnce();
    const health = wm.health(root);
    expect(health).toMatchObject({
      degraded: true,
      watcherMode: "degraded",
      overflowCount: 1,
      watcherRecovery: { gapCount: 1, terminalErrorCount: 0 },
    });
    expect(health.watcherReason).toContain("possible inotify overflow");

    await wm.catchupScan(
      root,
      wm.subscriptions.get(root).processor,
      new AbortController().signal,
    );
    expect(wm.health(root)).toMatchObject({
      degraded: false,
      watcherMode: "native",
      watcherRecovery: { outstandingGapCount: 0 },
    });
    await wm.unwatchProject(root);
  });
});
