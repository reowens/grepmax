import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ProjectBatchProcessor } from "../src/lib/index/batch-processor";
import { embeddingGenerationMark } from "../src/lib/index/embedding-generation";
import { KeyedMutex } from "../src/lib/utils/keyed-mutex";
import { OperationCoordinator } from "../src/lib/utils/operation-coordinator";
import { EmbeddingBackendUnavailableError } from "../src/lib/workers/embedding-error";
import { getWorkerPool } from "../src/lib/workers/pool";

function makeWorkerResult(absPath: string) {
  const stats = fs.statSync(absPath);
  return {
    hash: "hash",
    mtimeMs: stats.mtimeMs,
    size: stats.size,
    shouldDelete: false,
    vectors: [],
  };
}

describe("ProjectBatchProcessor", () => {
  let tmpDir: string;
  let filePath: string;
  let vectorDb: any;
  let metaCache: any;
  let pool: any;
  let meta: Map<string, unknown>;
  let processors: ProjectBatchProcessor[];

  beforeEach(() => {
    tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-batch-"));
    filePath = path.join(tmpDir, "sample.ts");
    fs.writeFileSync(filePath, "export const sample = 1;\n");

    meta = new Map<string, unknown>();
    metaCache = {
      get: vi.fn((p: string) => meta.get(p)),
      put: vi.fn((p: string, entry: unknown) => meta.set(p, entry)),
      delete: vi.fn((p: string) => meta.delete(p)),
    };
    vectorDb = {
      diskPressure: "ok",
      checkDiskPressure: vi.fn(() => vectorDb.diskPressure),
      insertBatch: vi.fn(async () => {}),
      deletePaths: vi.fn(async () => {}),
      deletePathsExcludingIds: vi.fn(async () => {}),
      compactIfNeeded: vi.fn(async () => {}),
    };

    pool = getWorkerPool() as any;
    pool.processFile.mockReset();
    pool.processFile.mockResolvedValue(makeWorkerResult(filePath));
    pool.isHealthy = vi.fn(() => true);
    processors = [];
  });

  afterEach(async () => {
    vi.useRealTimers();
    await Promise.allSettled(processors.map((processor) => processor.close()));
    pool.processFile.mockReset();
    delete pool.isHealthy;
    fs.rmSync(tmpDir, { recursive: true, force: true });
  });

  function makeProcessor(
    extra: Partial<ConstructorParameters<typeof ProjectBatchProcessor>[0]> = {},
  ): ProjectBatchProcessor {
    const processor = new ProjectBatchProcessor({
      projectRoot: tmpDir,
      vectorDb,
      metaCache,
      ...extra,
    });
    processors.push(processor);
    return processor;
  }

  function makeSavesReady(processor: any): void {
    for (const work of processor.pendingWork.values()) {
      if (work.save) {
        work.save = {
          firstPendingAt: Date.now() - 10_000,
          lastEventAt: Date.now() - 2_000,
        };
      }
    }
  }

  function startReadyBatch(processor: any): void {
    makeSavesReady(processor);
    processor.startBatch();
  }

  function processReadyBatch(processor: any): Promise<void> {
    makeSavesReady(processor);
    return processor.processBatch(new AbortController().signal);
  }

  function makeFiles(count: number): string[] {
    const files = [filePath];
    for (let i = 1; i < count; i++) {
      const candidate = path.join(tmpDir, `sample-${i}.ts`);
      fs.writeFileSync(candidate, `export const sample${i} = ${i};\n`);
      files.push(candidate);
    }
    return files;
  }

  describe("per-file quiet scheduling", () => {
    beforeEach(() => {
      vi.useFakeTimers();
      vi.setSystemTime(new Date("2026-10-29T05:00:00Z"));
      pool.processFile.mockImplementation(async (input: { path: string }) =>
        makeWorkerResult(input.path),
      );
    });

    function scheduled(extra: Parameters<typeof makeProcessor>[0] = {}) {
      return makeProcessor({
        filePolicy: {
          isLexicallyContained: () => true,
          isPolicyFile: () => false,
          classifyFile: async (candidate: string) =>
            fs.existsSync(candidate)
              ? { status: "indexable", stat: fs.statSync(candidate) }
              : { status: "missing" },
        } as any,
        ...extra,
      }) as any;
    }

    async function advance(_processor: any, milliseconds: number) {
      await vi.advanceTimersByTimeAsync(milliseconds);
    }

    it("coalesces five saves until two seconds after the last save", async () => {
      const p = scheduled();
      p.handleFileEvent("change", filePath);
      for (let i = 0; i < 4; i++) {
        await advance(p, 300);
        p.handleFileEvent("change", filePath);
        expect(vi.getTimerCount()).toBe(1);
      }
      expect(p.progress.pendingFiles).toBe(1);
      await advance(p, 1999);
      expect(pool.processFile).not.toHaveBeenCalled();
      await advance(p, 1);
      await p.activeBatch;
      expect(pool.processFile).toHaveBeenCalledOnce();
      expect(p.progress.pendingFiles).toBe(0);
      expect(vi.getTimerCount()).toBe(0);
    });

    it("an earlier project timer runs a ready file without admitting a hot file", async () => {
      const [hot, ready] = makeFiles(2);
      const p = scheduled();
      p.handleFileEvent("change", ready);
      await advance(p, 1000);
      p.handleFileEvent("change", hot);
      await advance(p, 900);
      p.handleFileEvent("change", hot);
      await advance(p, 100);
      await p.activeBatch;
      expect(
        pool.processFile.mock.calls.map(([input]: any[]) => input.path),
      ).toEqual([ready]);
      await advance(p, 1999);
      expect(pool.processFile).toHaveBeenCalledOnce();
      await advance(p, 1);
      await p.activeBatch;
      expect(pool.processFile.mock.calls[1][0].path).toBe(hot);
    });

    it("admits continuous saves at the original ten-second eligibility bound", async () => {
      const p = scheduled();
      p.handleFileEvent("change", filePath);
      for (let i = 0; i < 9; i++) {
        await advance(p, 1000);
        p.handleFileEvent("change", filePath);
      }
      await advance(p, 999);
      expect(pool.processFile).not.toHaveBeenCalled();
      await advance(p, 1);
      await p.activeBatch;
      expect(pool.processFile).toHaveBeenCalledOnce();
      p.handleFileEvent("change", filePath);
      const save = p.pendingWork.get(filePath).save;
      expect(save.firstPendingAt).toBe(Date.now());
    });

    it("continues ready catchup past a hot first path without a quiet delay", async () => {
      const [hot, background] = makeFiles(2);
      const p = scheduled();
      p.handleFileEvent("change", hot);
      p.handleFileEvent("change", background, { workKind: "catchup" });
      await advance(p, 1000);
      p.handleFileEvent("change", hot);
      await advance(p, 1000);
      await p.activeBatch;
      expect(
        pool.processFile.mock.calls.map(([input]: any[]) => input.path),
      ).toEqual([background]);
      expect(p.progress.queue.live).toBe(1);
    });

    it("merges in-flight saves into one fresh followup and rejects the stale result", async () => {
      const p = scheduled();
      let finish!: (result: ReturnType<typeof makeWorkerResult>) => void;
      const old = makeWorkerResult(filePath);
      pool.processFile.mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            finish = resolve;
          }),
      );
      p.handleFileEvent("change", filePath);
      await advance(p, 2000);
      expect(pool.processFile).toHaveBeenCalledOnce();
      for (let i = 0; i < 3; i++) {
        await advance(p, 100);
        fs.writeFileSync(
          filePath,
          `export const sample = ${i}; // changed content\n`,
        );
        p.handleFileEvent("change", filePath);
      }
      expect(p.progress.pendingFiles).toBe(1);
      expect(p.pendingWork.get(filePath).save).toEqual({
        firstPendingAt: Date.now() - 200,
        lastEventAt: Date.now(),
      });
      finish(old);
      await p.activeBatch;
      expect(metaCache.put).not.toHaveBeenCalled();
      await advance(p, 1999);
      expect(pool.processFile).toHaveBeenCalledOnce();
      await advance(p, 1);
      await p.activeBatch;
      expect(pool.processFile).toHaveBeenCalledTimes(2);
      expect(p.progress.pendingFiles).toBe(0);
    });

    it("skips an unchanged followup when the active snapshot already covers it", async () => {
      const p = scheduled();
      let finish!: (result: ReturnType<typeof makeWorkerResult>) => void;
      pool.processFile.mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            finish = resolve;
          }),
      );
      p.handleFileEvent("change", filePath);
      await advance(p, 2000);
      await advance(p, 100);
      p.handleFileEvent("change", filePath);
      p.handleFileEvent("change", filePath);
      finish(makeWorkerResult(filePath));
      await p.activeBatch;
      await advance(p, 2000);
      await p.activeBatch;
      expect(pool.processFile).toHaveBeenCalledOnce();
      expect(p.progress.pendingFiles).toBe(0);
    });

    it("does not re-age live saves on catchup or internal retry bookkeeping", async () => {
      const p = scheduled();
      p.handleFileEvent("change", filePath);
      const original = p.pendingWork.get(filePath);
      await advance(p, 1000);
      p.handleFileEvent("change", filePath, { workKind: "catchup" });
      p.enqueueWork(filePath, "change", original);
      expect(p.pendingWork.get(filePath).save).toEqual(original.save);
      await advance(p, 1000);
      await p.activeBatch;
      expect(pool.processFile).toHaveBeenCalledOnce();
    });

    it("does not postpone unlink cleanup when a save was hot", async () => {
      const p = scheduled();
      p.handleFileEvent("change", filePath);
      await advance(p, 1000);
      fs.unlinkSync(filePath);
      p.handleFileEvent("unlink", filePath);
      await advance(p, 1000);
      await p.activeBatch;
      expect(pool.processFile).not.toHaveBeenCalled();
      expect(vectorDb.deletePaths).toHaveBeenCalledWith([filePath]);
    });

    it("gives a recreated path a fresh quiet window after an unlink", async () => {
      const p = scheduled();
      p.handleFileEvent("unlink", filePath);
      await advance(p, 1000);
      p.handleFileEvent("change", filePath);
      await advance(p, 1999);
      expect(pool.processFile).not.toHaveBeenCalled();
      await advance(p, 1);
      await p.activeBatch;
      expect(pool.processFile).toHaveBeenCalledOnce();
    });

    it("preserves forced repair urgency when an ordinary save follows", async () => {
      const p = scheduled();
      p.handleFileEvent("change", filePath);
      await advance(p, 1000);
      p.handleFileEvent("change", filePath, { forceReprocess: true });
      p.handleFileEvent("change", filePath);
      await advance(p, 1000);
      await p.activeBatch;
      expect(pool.processFile).toHaveBeenCalledOnce();
      expect(p.forcedReprocess.size).toBe(0);
    });

    it("retains a newer forced generation arriving during active repair", async () => {
      const p = scheduled();
      let finish!: (result: ReturnType<typeof makeWorkerResult>) => void;
      pool.processFile.mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            finish = resolve;
          }),
      );
      p.handleFileEvent("change", filePath, { forceReprocess: true });
      await advance(p, 2000);
      await advance(p, 100);
      p.handleFileEvent("change", filePath, { forceReprocess: true });
      finish(makeWorkerResult(filePath));
      await p.activeBatch;
      expect(p.forcedReprocess.size).toBe(1);
      await advance(p, 2000);
      await p.activeBatch;
      expect(pool.processFile).toHaveBeenCalledTimes(2);
      expect(p.forcedReprocess.size).toBe(0);
    });

    it("commits a slow file before maintenance and holds the next file until resume", async ({
      onTestFinished,
    }) => {
      const journal = vi.spyOn(process.stderr, "write");
      onTestFinished(() => {
        journal.mockRestore();
      });
      const [slow, next] = makeFiles(2);
      const operations = new OperationCoordinator();
      const p = scheduled({
        runOperation: (fn, signal) =>
          operations.runShared("watch-batch", signal, fn),
      });
      const result = {
        ...makeWorkerResult(slow),
        vectors: [{ id: "slow", path: slow }],
      };
      pool.processFile.mockImplementationOnce(
        (_input: unknown, signal: AbortSignal) =>
          new Promise((resolve, reject) => {
            const timer = setTimeout(() => resolve(result), 81_000);
            signal.addEventListener(
              "abort",
              () => {
                clearTimeout(timer);
                reject(signal.reason);
              },
              { once: true },
            );
          }),
      );
      p.handleFileEvent("change", slow);
      p.handleFileEvent("change", next);
      await advance(p, 60_000);
      expect(pool.processFile).toHaveBeenCalledOnce();
      const maintenance = vi.fn(async () => {
        expect(vectorDb.insertBatch).toHaveBeenCalledWith(result.vectors);
        expect(meta.has(slow)).toBe(true);
        expect(meta.has(next)).toBe(false);
        expect(p.progress.pendingFiles).toBe(1);
      });
      const cleanup = operations.runExclusive(
        "version-cleanup",
        () => p.pause(30_000),
        maintenance,
      );
      await advance(p, 1);
      expect(maintenance).not.toHaveBeenCalled();
      await advance(p, 23_000);
      await cleanup;
      expect(journal).toHaveBeenCalledWith(
        expect.stringContaining("reasons: maintenance-pause=1"),
      );
      expect(maintenance).toHaveBeenCalledOnce();
      expect(pool.processFile).toHaveBeenCalledOnce();
      p.resume();
      await advance(p, 2000);
      await p.activeBatch;
      expect(meta.has(next)).toBe(true);
      expect(pool.processFile).toHaveBeenCalledTimes(2);
    });

    it("cancels a stuck file at the maintenance deadline and preserves its retry budget", async ({
      onTestFinished,
    }) => {
      const journal = vi.spyOn(process.stderr, "write");
      onTestFinished(() => {
        journal.mockRestore();
      });
      const p = scheduled();
      let workerSignal!: AbortSignal;
      pool.processFile.mockImplementationOnce(
        (_input: unknown, signal: AbortSignal) =>
          new Promise((_resolve, reject) => {
            workerSignal = signal;
            signal.addEventListener("abort", () => reject(signal.reason), {
              once: true,
            });
          }),
      );
      p.handleFileEvent("change", filePath);
      await advance(p, 2000);
      const pause = p.pause(30_000);
      await advance(p, 29_999);
      expect(workerSignal.aborted).toBe(false);
      await advance(p, 1);
      await pause;
      expect(journal).toHaveBeenCalledWith(
        expect.stringContaining("reasons: maintenance-grace-expired=1"),
      );
      expect(workerSignal.aborted).toBe(true);
      expect(p.progress.pendingFiles).toBe(1);
      expect(p.retryCount.size).toBe(0);
      expect(meta.has(filePath)).toBe(false);
    });

    it("preserves save timestamps while paused and the resume scheduling floor", async () => {
      const p = scheduled();
      await p.pause();
      const first = Date.now();
      p.handleFileEvent("change", filePath);
      await advance(p, 1000);
      p.handleFileEvent("change", filePath);
      await advance(p, 3000);
      expect(pool.processFile).not.toHaveBeenCalled();
      expect(p.pendingWork.get(filePath).save).toEqual({
        firstPendingAt: first,
        lastEventAt: first + 1000,
      });
      p.resume();
      await advance(p, 1999);
      expect(pool.processFile).not.toHaveBeenCalled();
      await advance(p, 1);
      await p.activeBatch;
      expect(pool.processFile).toHaveBeenCalledOnce();
    });

    it("closes the only pending timer and ignores later events", async () => {
      const p = scheduled();
      p.handleFileEvent("change", filePath);
      await p.close();
      p.handleFileEvent("change", filePath);
      await advance(p, 20_000);
      expect(pool.processFile).not.toHaveBeenCalled();
      expect(vi.getTimerCount()).toBe(0);
    });

    it("rechecks quiet readiness after a project mutex wait", async () => {
      const mutex = new KeyedMutex();
      let release!: () => void;
      const holder = mutex.run(
        tmpDir,
        undefined,
        () =>
          new Promise<void>((resolve) => {
            release = resolve;
          }),
      );
      const p = scheduled({
        runOperation: (execute, signal) =>
          mutex.run(tmpDir, signal, () => execute(signal)),
      });
      p.handleFileEvent("change", filePath);
      await advance(p, 2000);
      await advance(p, 500);
      p.handleFileEvent("change", filePath);
      release();
      await holder;
      await p.activeBatch;
      expect(pool.processFile).not.toHaveBeenCalled();
      expect(vi.getTimerCount()).toBe(1);
      await advance(p, 1999);
      expect(pool.processFile).not.toHaveBeenCalled();
      await advance(p, 1);
      await p.activeBatch;
      expect(pool.processFile).toHaveBeenCalledOnce();
    });

    it("honors backend and per-path retry deadlines without busy wakeups", async () => {
      const p = scheduled();
      p.handleFileEvent("change", filePath);
      p.backendRetryAt = Date.now() + 5000;
      p.retryAt.set(filePath, Date.now() + 7000);
      p.schedulePendingBatch(0);
      expect(vi.getTimerCount()).toBe(1);
      await advance(p, 6999);
      expect(pool.processFile).not.toHaveBeenCalled();
      expect(vi.getTimerCount()).toBe(1);
      await advance(p, 1);
      await p.activeBatch;
      expect(pool.processFile).toHaveBeenCalledOnce();
    });
  });

  it("indexes a live edit ahead of a 11000-path catchup/cleanup backlog", async () => {
    const processor = makeProcessor() as any;
    for (let i = 0; i < 10000; i++)
      processor.handleFileEvent(
        "change",
        path.join(tmpDir, `catchup-${i}.ts`),
        { workKind: "catchup" },
      );
    for (let i = 0; i < 1000; i++)
      processor.handleFileEvent(
        "unlink",
        path.join(tmpDir, `cleanup-${i}.json`),
        { workKind: "cleanup", forceDelete: true },
      );
    processor.handleFileEvent("change", filePath);
    expect(processor.progress.queue).toMatchObject({
      live: 1,
      catchup: 10000,
      cleanup: 1000,
      activeFiles: 0,
    });
    await processReadyBatch(processor);
    expect(pool.processFile).toHaveBeenCalledOnce();
    expect(pool.processFile.mock.calls[0][0].path).toBe(filePath);
    expect(meta.has(filePath)).toBe(true);
    expect(processor.progress.pendingFiles).toBe(11000);
    expect(processor.progress.queue.oldestLiveEditAgeMs).toBeNull();
  });

  it("commits the current background file then yields to a newly arrived live edit", async ({
    onTestFinished,
  }) => {
    const journal = vi.spyOn(process.stderr, "write");
    onTestFinished(() => {
      journal.mockRestore();
    });
    const files = makeFiles(10);
    const fresh = path.join(tmpDir, "fresh.ts");
    fs.writeFileSync(fresh, "export const fresh = 1;\n");
    let finish!: (result: ReturnType<typeof makeWorkerResult>) => void;
    pool.processFile.mockImplementation(async (input: { path: string }) =>
      makeWorkerResult(input.path),
    );
    pool.processFile.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    const processor = makeProcessor({ concurrency: 3 }) as any;
    for (const file of files)
      processor.handleFileEvent("change", file, { workKind: "catchup" });
    const background = processReadyBatch(processor);
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledOnce());
    processor.handleFileEvent("change", fresh);
    makeSavesReady(processor);
    finish(makeWorkerResult(files[0]));
    await background;
    expect(journal).toHaveBeenCalledWith(
      expect.stringContaining("reasons: live-edit-yield=9"),
    );
    expect(pool.processFile).toHaveBeenCalledOnce();
    expect(meta.has(files[0])).toBe(true);
    expect(processor.progress.queue).toMatchObject({
      live: 1,
      catchup: 9,
      cleanup: 0,
      activeFiles: 0,
    });
    expect(processor.retryCount.size).toBe(0);
    await processReadyBatch(processor);
    expect(pool.processFile.mock.calls[1][0].path).toBe(fresh);
    expect(meta.has(fresh)).toBe(true);
  });

  it("keeps a background batch going after a slow first file", async () => {
    const files = makeFiles(8);
    const now = vi.spyOn(Date, "now").mockReturnValue(1000);
    try {
      pool.processFile.mockImplementation(async (input: { path: string }) => {
        now.mockReturnValue(now() + 60_000);
        return makeWorkerResult(input.path);
      });
      const processor = makeProcessor() as any;
      for (const file of files)
        processor.handleFileEvent("change", file, { workKind: "catchup" });
      await processReadyBatch(processor);
      expect(pool.processFile).toHaveBeenCalledTimes(8);
      expect(processor.progress.queue.catchup).toBe(0);
      expect(processor.progress.failedFiles).toBe(0);
      expect(processor.retryCount.size).toBe(0);
    } finally {
      now.mockRestore();
    }
  });

  it("runs catchup at the pool's background allowance", async () => {
    const files = makeFiles(9);
    let active = 0;
    let maxActive = 0;
    const pending: Array<() => void> = [];
    pool.backgroundIndexingAllowance = vi.fn(() => 2);
    try {
      pool.processFile.mockImplementation(
        (input: { path: string }) =>
          new Promise((resolve) => {
            active++;
            maxActive = Math.max(maxActive, active);
            pending.push(() => {
              active--;
              resolve(makeWorkerResult(input.path));
            });
          }),
      );
      const processor = makeProcessor({ concurrency: 3 }) as any;
      for (const file of files)
        processor.handleFileEvent("change", file, { workKind: "catchup" });
      const run = processReadyBatch(processor);
      let next = 0;
      while (next < files.length) {
        await vi.waitFor(() => expect(pending.length).toBeGreaterThan(next));
        pending[next++]();
      }
      await run;
      expect(maxActive).toBe(2);
      expect(pool.processFile).toHaveBeenCalledTimes(9);
      expect(processor.progress.queue.catchup).toBe(0);
    } finally {
      delete pool.backgroundIndexingAllowance;
    }
  });

  it("commits settled catchup files inside a long batch", async () => {
    const files = makeFiles(23);
    pool.processFile.mockImplementation(async (input: { path: string }) =>
      makeWorkerResult(input.path),
    );
    const processor = makeProcessor() as any;
    const reindexed: number[] = [];
    processor.onReindex = (count: number) => reindexed.push(count);
    for (const file of files)
      processor.handleFileEvent("change", file, { workKind: "catchup" });
    await processReadyBatch(processor);
    expect(pool.processFile).toHaveBeenCalledTimes(23);
    expect(vectorDb.deletePaths).toHaveBeenCalledTimes(3);
    expect(
      vectorDb.deletePaths.mock.calls.map(([p]: [string[]]) => p.length),
    ).toEqual([10, 10, 3]);
    expect(reindexed).toEqual([10, 10, 3]);
    expect(files.every((file) => meta.has(file))).toBe(true);
  });

  it("pausing a catchup batch keeps committed files and requeues only the rest", async () => {
    const files = makeFiles(14);
    let calls = 0;
    pool.processFile.mockImplementation(
      (input: { path: string }, signal: AbortSignal) => {
        calls++;
        if (calls <= 10) return Promise.resolve(makeWorkerResult(input.path));
        return new Promise((_resolve, reject) => {
          signal.addEventListener("abort", () => reject(new Error("aborted")));
        });
      },
    );
    const processor = makeProcessor() as any;
    for (const file of files)
      processor.handleFileEvent("change", file, { workKind: "catchup" });
    startReadyBatch(processor);
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledTimes(11));
    await processor.pause();
    expect(files.slice(0, 10).every((file) => meta.has(file))).toBe(true);
    expect(processor.progress.pendingFiles).toBe(4);
    expect(processor.retryCount.size).toBe(0);
  });

  it("a live save still preempts a catchup batch between files", async () => {
    const files = makeFiles(6);
    const fresh = path.join(tmpDir, "fresh.ts");
    fs.writeFileSync(fresh, "export const fresh = 1;\n");
    let release!: () => void;
    pool.processFile.mockImplementation(async (input: { path: string }) =>
      makeWorkerResult(input.path),
    );
    pool.processFile.mockImplementationOnce(
      (input: { path: string }) =>
        new Promise((resolve) => {
          release = () => resolve(makeWorkerResult(input.path));
        }),
    );
    const processor = makeProcessor() as any;
    for (const file of files)
      processor.handleFileEvent("change", file, { workKind: "catchup" });
    const run = processReadyBatch(processor);
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledOnce());
    processor.handleFileEvent("change", fresh);
    makeSavesReady(processor);
    release();
    await run;
    expect(pool.processFile).toHaveBeenCalledOnce();
    expect(processor.progress.queue.catchup).toBe(5);
    await processReadyBatch(processor);
    expect(pool.processFile.mock.calls[1][0].path).toBe(fresh);
  });

  it("lets catchup and cleanup progress during continuous live traffic", async () => {
    const files = makeFiles(12);
    pool.processFile.mockImplementation(async (input: { path: string }) =>
      makeWorkerResult(input.path),
    );
    const processor = makeProcessor() as any;
    processor.handleFileEvent("change", files[0], { workKind: "catchup" });
    const removed = path.join(tmpDir, "removed.json");
    processor.handleFileEvent("unlink", removed, {
      workKind: "cleanup",
      forceDelete: true,
    });
    for (let round = 1; round <= 8; round++) {
      processor.handleFileEvent("change", files[round]);
      await processReadyBatch(processor);
    }
    expect(meta.has(files[0])).toBe(true);
    expect(
      vectorDb.deletePaths.mock.calls.some(([paths]: [string[]]) =>
        paths.includes(removed),
      ),
    ).toBe(true);
    expect(processor.progress.queue.cleanup).toBe(0);
    expect(processor.progress.queue.catchup).toBe(0);
  });

  it("promotes a background path to live without aging it from the catchup, and preserves age through retry", async () => {
    const now = vi.spyOn(Date, "now").mockReturnValue(1000);
    try {
      const processor = makeProcessor() as any;
      processor.handleFileEvent("change", filePath, { workKind: "cleanup" });
      now.mockReturnValue(6000);
      processor.handleFileEvent("change", filePath);
      now.mockReturnValue(8000);
      processor.handleFileEvent("change", filePath, { workKind: "catchup" });
      expect(processor.progress.queue).toMatchObject({
        live: 1,
        catchup: 0,
        cleanup: 0,
        oldestLiveEditAgeMs: 2000,
      });
      pool.processFile.mockRejectedValueOnce(
        new EmbeddingBackendUnavailableError("offline"),
      );
      await processReadyBatch(processor);
      now.mockReturnValue(10000);
      expect(processor.progress.queue.oldestLiveEditAgeMs).toBe(4000);
      expect(processor.progress.queue.live).toBe(1);
      expect(processor.retryCount.size).toBe(0);
    } finally {
      now.mockRestore();
    }
  });

  it("reports active live edit age until its commit and clears it on completion", async () => {
    const now = vi.spyOn(Date, "now").mockReturnValue(1000);
    try {
      const processor = makeProcessor() as any;
      processor.handleFileEvent("change", filePath);
      let finish!: (result: ReturnType<typeof makeWorkerResult>) => void;
      pool.processFile.mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            finish = resolve;
          }),
      );
      const active = processReadyBatch(processor);
      await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledOnce());
      now.mockReturnValue(3500);
      expect(processor.progress.queue).toMatchObject({
        live: 0,
        activeFiles: 1,
        oldestLiveEditAgeMs: 2500,
      });
      finish(makeWorkerResult(filePath));
      await active;
      expect(processor.progress.queue).toMatchObject({
        live: 0,
        activeFiles: 0,
        oldestLiveEditAgeMs: null,
      });
    } finally {
      now.mockRestore();
    }
  });

  it("preserves retry budgets through a backend outage and recovers without a new file event", async () => {
    const processor = makeProcessor() as any;
    pool.processFile.mockRejectedValue(
      new EmbeddingBackendUnavailableError("backend offline"),
    );
    processor.handleFileEvent("change", filePath);
    for (let i = 0; i < 8; i++) {
      await processReadyBatch(processor);
      expect(processor.progress.failedFiles).toBe(0);
      expect(processor.retryCount.size).toBe(0);
      expect(processor.pending.has(filePath)).toBe(true);
      expect(processor.backendRetryAt - Date.now()).toBeGreaterThan(0);
      expect(processor.backendRetryAt - Date.now()).toBeLessThanOrEqual(60_000);
    }
    expect(vectorDb.deletePaths).not.toHaveBeenCalled();
    expect(metaCache.put).not.toHaveBeenCalled();
    pool.processFile.mockResolvedValue(makeWorkerResult(filePath));
    await processReadyBatch(processor);
    expect(processor.pending.size).toBe(0);
    expect(processor.backendRetryAt).toBe(0);
    expect(metaCache.put).toHaveBeenCalled();
  });

  function queueBehindHeldLock() {
    const mutex = new KeyedMutex();
    let releaseHolder!: () => void;
    const holder = mutex.run(
      tmpDir,
      undefined,
      () => new Promise<void>((resolve) => (releaseHolder = resolve)),
    );
    const admitted = vi.fn();
    const processor = makeProcessor({
      runOperation: (execute, signal) =>
        mutex.run(tmpDir, signal, () => {
          admitted();
          return execute(signal);
        }),
    }) as any;
    return { processor, admitted, holder, release: () => releaseHolder() };
  }

  // indexPendingProject holds the project lock while it unwatches; a batch
  // queued behind that lock must not keep close() waiting for it.
  it("close cancels a batch still queued behind the project lock", async () => {
    const q = queueBehindHeldLock();
    const spy = vi.spyOn(console, "error").mockImplementation(() => {});
    q.processor.handleFileEvent("change", filePath);
    startReadyBatch(q.processor);
    await expect(q.processor.close()).resolves.toBeUndefined();
    expect(q.admitted).not.toHaveBeenCalled();
    expect(spy).not.toHaveBeenCalled();
    q.release();
    await q.holder;
    expect(q.admitted).not.toHaveBeenCalled();
    spy.mockRestore();
  });

  it("pause cancels a queued batch and keeps its files for resume", async () => {
    const q = queueBehindHeldLock();
    q.processor.handleFileEvent("change", filePath);
    startReadyBatch(q.processor);
    await expect(q.processor.pause()).resolves.toBeUndefined();
    expect(q.admitted).not.toHaveBeenCalled();
    expect(q.processor.pending.has(filePath)).toBe(true);
    q.release();
    await q.holder;
    q.processor.resume();
    startReadyBatch(q.processor);
    await q.processor.activeBatch;
    expect(q.admitted).toHaveBeenCalledOnce();
    expect(q.processor.pending.size).toBe(0);
  });

  it("logs shutdown admission cancellation without a failure stack", async () => {
    const error = Object.assign(new Error("Aborted"), { name: "AbortError" });
    const processor = makeProcessor({
      runOperation: async () => {
        throw error;
      },
    }) as any;
    const spy = vi.spyOn(console, "error").mockImplementation(() => {});
    processor.handleFileEvent("change", filePath);
    startReadyBatch(processor);
    await processor.activeBatch;
    expect(spy).not.toHaveBeenCalled();
    expect(processor.retryCount.size).toBe(0);
    spy.mockRestore();
  });
  it("moves an existing event timer behind a newly established backend backoff", async () => {
    vi.useFakeTimers();
    const processor = makeProcessor() as any;
    processor.handleFileEvent("change", filePath);
    const start = vi
      .spyOn(processor, "startBatch")
      .mockImplementation(() => {});
    processor.backendRetryAt = Date.now() + 5000;
    processor.scheduleBatch();
    await vi.advanceTimersByTimeAsync(4999);
    expect(start).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(start).toHaveBeenCalledOnce();
    start.mockRestore();
  });
  it("close waits for the active batch to settle", async () => {
    let resolveWorker!: (result: ReturnType<typeof makeWorkerResult>) => void;
    pool.processFile.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveWorker = resolve;
        }),
    );

    const processor = makeProcessor();
    processor.handleFileEvent("change", filePath);
    startReadyBatch(processor);

    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledTimes(1));

    let closed = false;
    const closePromise = processor.close().then(() => {
      closed = true;
    });
    await Promise.resolve();

    expect(closed).toBe(false);

    resolveWorker(makeWorkerResult(filePath));
    await closePromise;

    expect(closed).toBe(true);
  });

  it("requeues the in-flight file when a batch is aborted", async () => {
    pool.processFile.mockImplementationOnce(
      (_input: unknown, signal: AbortSignal) =>
        new Promise((_resolve, reject) => {
          signal.addEventListener("abort", () => reject(new Error("aborted")));
        }),
    );

    const processor = makeProcessor();
    processor.handleFileEvent("change", filePath);
    startReadyBatch(processor);

    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledTimes(1));
    const activeBatch = (processor as any).activeBatch as Promise<void>;

    (processor as any).currentBatchAc.abort();
    await activeBatch;

    expect(processor.progress.pendingFiles).toBe(1);
  });

  it("pause holds events without starting a batch, then resume indexes them", async () => {
    vi.useFakeTimers();
    const processor = makeProcessor();
    await processor.pause();
    processor.handleFileEvent("change", filePath);
    expect((processor as any).debounceTimer).toBeNull();
    startReadyBatch(processor);
    expect((processor as any).activeBatch).toBeNull();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(pool.processFile).not.toHaveBeenCalled();
    expect(processor.progress.pendingFiles).toBe(1);

    processor.resume();
    await vi.advanceTimersByTimeAsync(2_000);
    vi.useRealTimers();
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledOnce());
    await vi.waitFor(() => expect(meta.has(filePath)).toBe(true));
  });

  it("keeps a corruption backoff armed before a pause through resume", async () => {
    meta.set(filePath, { hash: "old", mtimeMs: 1, size: 1 });
    const corrupt = async () => {
      throw new Error("Not found: deadbeef.lance fragment");
    };
    vectorDb.deletePaths.mockImplementation(corrupt);
    vectorDb.deletePathsExcludingIds.mockImplementation(corrupt);
    vi.spyOn(console, "error").mockImplementation(() => {});
    const processor = makeProcessor() as any;
    processor.handleFileEvent("change", filePath);
    startReadyBatch(processor);
    await processor.activeBatch;
    const writes = () =>
      vectorDb.deletePaths.mock.calls.length +
      vectorDb.deletePathsExcludingIds.mock.calls.length;
    expect(writes()).toBe(1);
    const dueMs = processor.debounceDueMs;
    expect(dueMs - Date.now()).toBeGreaterThan(29 * 60_000);

    await processor.pause();
    processor.resume();

    expect(processor.debounceDueMs).toBe(dueMs);
    await new Promise((resolve) => setTimeout(resolve, 2_500));
    expect(processor.activeBatch).toBeNull();
    expect(writes()).toBe(1);
  });

  it("defers an earlier timer to a backend backoff set while paused", async () => {
    vi.useFakeTimers();
    const processor = makeProcessor() as any;
    processor.handleFileEvent("change", filePath);
    const earlyDue = processor.debounceDueMs;
    await processor.pause();
    // The interrupted batch's settle path sets the backoff while paused.
    processor.backendRetryAt = Date.now() + 5_000;
    processor.resume();
    expect(processor.debounceDueMs).toBeGreaterThan(earlyDue);
    expect(processor.debounceDueMs).toBeGreaterThanOrEqual(
      processor.backendRetryAt,
    );
    await vi.advanceTimersByTimeAsync(4_000);
    expect(pool.processFile).not.toHaveBeenCalled();
  });

  it("runs up to the configured concurrency and dispatches the next file on settlement", async () => {
    const files = makeFiles(12);
    let active = 0;
    let maxActive = 0;
    const pending: Array<{
      path: string;
      resolve: (result: ReturnType<typeof makeWorkerResult>) => void;
    }> = [];
    pool.processFile.mockImplementation(
      (input: { path: string }) =>
        new Promise((resolve) => {
          active++;
          maxActive = Math.max(maxActive, active);
          pending.push({
            path: input.path,
            resolve: (result) => {
              active--;
              resolve(result);
            },
          });
        }),
    );
    const processor = makeProcessor({ concurrency: 3 });
    for (const file of files) processor.handleFileEvent("change", file);

    startReadyBatch(processor);
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledTimes(3));
    expect(maxActive).toBe(3);

    pending[0].resolve(makeWorkerResult(pending[0].path));
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledTimes(4));
    let next = 1;
    while (next < files.length) {
      await vi.waitFor(() => expect(pending.length).toBeGreaterThan(next));
      const task = pending[next++];
      task.resolve(makeWorkerResult(task.path));
    }
    await (processor as any).activeBatch;

    expect(pool.processFile).toHaveBeenCalledTimes(12);
    expect(maxActive).toBe(3);
    expect(processor.progress.pendingFiles).toBe(0);
  });

  it("caps fan-out by batch size so small batches do not spread across workers", async () => {
    const files = makeFiles(6);
    let active = 0;
    let maxActive = 0;
    const pending: Array<() => void> = [];
    pool.processFile.mockImplementation(
      (input: { path: string }) =>
        new Promise((resolve) => {
          active++;
          maxActive = Math.max(maxActive, active);
          pending.push(() => {
            active--;
            resolve(makeWorkerResult(input.path));
          });
        }),
    );
    const processor = makeProcessor({ concurrency: 3 });
    for (const file of files) processor.handleFileEvent("change", file);

    startReadyBatch(processor);
    let resolved = 0;
    while (resolved < files.length) {
      await vi.waitFor(() => expect(pending.length).toBeGreaterThan(resolved));
      pending[resolved++]();
    }
    await (processor as any).activeBatch;

    // ceil(6 / 4) = 2 slots, below the configured 3.
    expect(maxActive).toBe(2);
    expect(processor.progress.pendingFiles).toBe(0);
  });

  it("is strictly sequential when concurrency is one", async () => {
    const files = makeFiles(3);
    const pending: Array<{
      path: string;
      resolve: (result: ReturnType<typeof makeWorkerResult>) => void;
    }> = [];
    pool.processFile.mockImplementation(
      (input: { path: string }) =>
        new Promise((resolve) => pending.push({ path: input.path, resolve })),
    );
    const processor = makeProcessor({ concurrency: 1 });
    for (const file of files) processor.handleFileEvent("change", file);

    startReadyBatch(processor);
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledTimes(1));
    pending[0].resolve(makeWorkerResult(pending[0].path));
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledTimes(2));
    pending[1].resolve(makeWorkerResult(pending[1].path));
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledTimes(3));
    pending[2].resolve(makeWorkerResult(pending[2].path));
    await (processor as any).activeBatch;

    expect(processor.progress.pendingFiles).toBe(0);
  });

  it("waits for out-of-order workers before one insert-then-delete commit", async () => {
    const files = makeFiles(9);
    const pending = new Map<string, (result: any) => void>();
    const dispatched: string[] = [];
    pool.processFile.mockImplementation(
      (input: { path: string }) =>
        new Promise((resolve) => {
          dispatched.push(input.path);
          pending.set(input.path, resolve);
        }),
    );
    const processor = makeProcessor({ concurrency: 3 });
    for (const file of files) processor.handleFileEvent("change", file);

    startReadyBatch(processor);
    // Settle each full wave of three in reverse dispatch order.
    for (let wave = 1; wave <= 3; wave++) {
      await vi.waitFor(() =>
        expect(pool.processFile).toHaveBeenCalledTimes(wave * 3),
      );
      for (const file of dispatched.slice((wave - 1) * 3, wave * 3).reverse()) {
        pending.get(file)?.({
          ...makeWorkerResult(file),
          vectors: [{ id: path.basename(file), path: file }],
        });
      }
    }
    await (processor as any).activeBatch;

    expect(vectorDb.insertBatch).toHaveBeenCalledOnce();
    expect(vectorDb.insertBatch.mock.calls[0][0]).toHaveLength(9);
    expect(vectorDb.deletePathsExcludingIds).toHaveBeenCalledOnce();
    expect(vectorDb.insertBatch.mock.invocationCallOrder[0]).toBeLessThan(
      vectorDb.deletePathsExcludingIds.mock.invocationCallOrder[0],
    );
  });

  it("requeues the whole batch without retry cost when concurrent work is aborted", async () => {
    const files = makeFiles(12);
    pool.processFile.mockImplementation(
      (_input: unknown, signal: AbortSignal) =>
        new Promise((_resolve, reject) => {
          signal.addEventListener("abort", () => reject(new Error("aborted")));
        }),
    );
    const processor = makeProcessor({ concurrency: 3 });
    for (const file of files) processor.handleFileEvent("change", file);

    startReadyBatch(processor);
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledTimes(3));
    (processor as any).currentBatchAc.abort();
    await (processor as any).activeBatch;

    expect(processor.progress.pendingFiles).toBe(12);
    expect((processor as any).retryCount.size).toBe(0);
    expect(vectorDb.insertBatch).not.toHaveBeenCalled();
  });

  it("stops dispatching new work when the worker pool becomes unhealthy", async () => {
    const files = makeFiles(5);
    pool.processFile.mockRejectedValue(new Error("worker exited"));
    pool.isHealthy.mockReturnValue(false);
    const processor = makeProcessor({ concurrency: 2 });
    for (const file of files) processor.handleFileEvent("change", file);

    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(pool.processFile.mock.calls.length).toBeLessThanOrEqual(3);
    expect(processor.progress.pendingFiles).toBe(5);
    expect((processor as any).retryCount.size).toBe(0);
  });

  it("reports settled progress monotonically under concurrent completion", async () => {
    const files = makeFiles(12);
    pool.processFile.mockImplementation(async (input: { path: string }) =>
      makeWorkerResult(input.path),
    );
    const writeSpy = vi.spyOn(process.stderr, "write");
    const processor = makeProcessor({ concurrency: 3 });
    for (const file of files) processor.handleFileEvent("change", file);

    startReadyBatch(processor);
    await (processor as any).activeBatch;

    const progress = writeSpy.mock.calls
      .map(([message]) => String(message).match(/Progress: (\d+)\/12/))
      .filter((match): match is RegExpMatchArray => match !== null)
      .map((match) => Number(match[1]));
    writeSpy.mockRestore();

    expect(progress).toEqual([10, 12]);
  });

  it("removes a cached file after deterministic policy exclusion", async () => {
    const sensitive = path.join(tmpDir, "secrets.ts");
    fs.writeFileSync(sensitive, "export const token = 'secret';\n");
    meta.set(sensitive, { hash: "old", mtimeMs: 1, size: 1 });
    const processor = makeProcessor();

    processor.handleFileEvent("change", sensitive);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(pool.processFile).not.toHaveBeenCalled();
    expect(vectorDb.deletePaths).toHaveBeenCalledWith([sensitive]);
    expect(metaCache.delete).toHaveBeenCalledWith(sensitive);
  });

  it("bypasses the hash fast path for a forced vector repair", async () => {
    const stats = fs.statSync(filePath);
    meta.set(filePath, {
      hash: "hash",
      mtimeMs: stats.mtimeMs,
      size: stats.size,
      hashVersion: 1,
      hasVectors: true,
    });
    pool.processFile.mockResolvedValue({
      ...makeWorkerResult(filePath),
      vectors: [{ id: "replacement", path: filePath }],
    });
    const processor = makeProcessor();

    processor.handleFileEvent("change", filePath, { forceReprocess: true });
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(pool.processFile).toHaveBeenCalledOnce();
    expect(vectorDb.insertBatch).toHaveBeenCalledOnce();
    expect(vectorDb.deletePathsExcludingIds).toHaveBeenCalledWith(
      [filePath],
      ["replacement"],
    );
  });

  it("re-embeds an old-generation file whole on a plain edit while migrating", async () => {
    const stats = fs.statSync(filePath);
    meta.set(filePath, {
      hash: "hash",
      mtimeMs: stats.mtimeMs,
      size: stats.size,
      hashVersion: 1,
      hasVectors: true,
    });
    pool.processFile.mockResolvedValue({
      ...makeWorkerResult(filePath),
      vectors: [{ id: "replacement", path: filePath }],
    });
    const processor = makeProcessor();
    vi.spyOn(processor, "migrationTarget").mockReturnValue("target-mark");
    const loadStoredRows = vi.spyOn(processor as any, "loadStoredRows");

    processor.handleFileEvent("change", filePath);
    await processReadyBatch(processor);

    expect(loadStoredRows).not.toHaveBeenCalled();
    expect(pool.processFile).toHaveBeenCalledOnce();
    expect(pool.processFile.mock.calls[0][0]).not.toHaveProperty(
      "reusableKeys",
    );
    expect(vectorDb.deletePathsExcludingIds).toHaveBeenCalledWith(
      [filePath],
      ["replacement"],
    );
    expect(meta.get(filePath)).toMatchObject({
      generation: embeddingGenerationMark(pool.generation),
    });
  });

  it("keeps the cache hit for a file already on the target generation", async () => {
    const stats = fs.statSync(filePath);
    meta.set(filePath, {
      hash: "hash",
      mtimeMs: stats.mtimeMs,
      size: stats.size,
      hashVersion: 1,
      hasVectors: true,
      generation: "target-mark",
    });
    const processor = makeProcessor();
    vi.spyOn(processor, "migrationTarget").mockReturnValue("target-mark");

    processor.handleFileEvent("change", filePath);
    await processReadyBatch(processor);

    expect(pool.processFile).not.toHaveBeenCalled();
  });

  it("preserves a newer forced repair event while an older one is in flight", async () => {
    const stats = fs.statSync(filePath);
    meta.set(filePath, {
      hash: "hash",
      mtimeMs: stats.mtimeMs,
      size: stats.size,
      hashVersion: 1,
      hasVectors: true,
    });
    const result = {
      ...makeWorkerResult(filePath),
      vectors: [{ id: "replacement", path: filePath }],
    };
    let resolveFirst!: (value: typeof result) => void;
    pool.processFile.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveFirst = resolve;
        }),
    );
    pool.processFile.mockResolvedValue(result);
    const processor = makeProcessor();

    processor.handleFileEvent("change", filePath, { forceReprocess: true });
    startReadyBatch(processor);
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledOnce());

    processor.handleFileEvent("change", filePath, { forceReprocess: true });
    resolveFirst(result);
    await (processor as any).activeBatch;
    expect(processor.progress.pendingFiles).toBe(1);

    startReadyBatch(processor);
    await (processor as any).activeBatch;
    expect(pool.processFile).toHaveBeenCalledTimes(2);
  });

  it("deletes a vector-only orphan with a retired extension", async () => {
    const orphan = path.join(tmpDir, "removed.retired-extension");
    const processor = makeProcessor();

    processor.handleFileEvent("unlink", orphan, { forceDelete: true });
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(vectorDb.deletePaths).toHaveBeenCalledWith([orphan]);
    expect(metaCache.delete).toHaveBeenCalledWith(orphan);
  });

  it("deletes a stale policy-file row without starting another reconciliation", async () => {
    const policyFile = path.join(tmpDir, ".gitignore");
    const onPolicyChange = vi.fn();
    const processor = makeProcessor({ onPolicyChange });

    processor.handleFileEvent("unlink", policyFile, { forceDelete: true });
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(onPolicyChange).not.toHaveBeenCalled();
    expect(vectorDb.deletePaths).toHaveBeenCalledWith([policyFile]);
    expect(metaCache.delete).toHaveBeenCalledWith(policyFile);
  });

  it("drops never-indexed events under a policy-ignored directory before queueing", async () => {
    fs.writeFileSync(path.join(tmpDir, ".gitignore"), ".runlist/\n");
    const processor = makeProcessor();
    await processor.filePolicy.classifyFile(filePath); // loads the root scope
    const lockFile = path.join(tmpDir, ".runlist/locks/a/owner.json");

    processor.handleFileEvent("change", lockFile);
    processor.handleFileEvent("unlink", lockFile);
    expect(processor.progress.pendingFiles).toBe(0);

    // A path the index already knows about must still flow through, so a
    // policy change can retire its vectors.
    meta.set(lockFile, { hash: "h", mtimeMs: 1, size: 1 });
    processor.handleFileEvent("unlink", lockFile);
    expect(processor.progress.pendingFiles).toBe(1);
  });

  it("rejects outside-root events before queueing", () => {
    const processor = makeProcessor();
    processor.handleFileEvent(
      "unlink",
      path.join(path.dirname(tmpDir), "x.ts"),
    );
    expect(processor.progress.pendingFiles).toBe(0);
  });

  it("invalidates policy files and requests reconciliation", () => {
    const onPolicyChange = vi.fn();
    const processor = makeProcessor({ onPolicyChange });
    processor.handleFileEvent("change", path.join(tmpDir, ".gitignore"));

    expect(onPolicyChange).toHaveBeenCalledOnce();
    expect(processor.progress.pendingFiles).toBe(0);
  });

  it("ignores a policy file written inside a folder policy excludes", async () => {
    const onPolicyChange = vi.fn();
    fs.writeFileSync(path.join(tmpDir, ".gitignore"), "tmp/\n");
    fs.mkdirSync(path.join(tmpDir, "tmp/cache"), { recursive: true });
    fs.mkdirSync(path.join(tmpDir, "src"), { recursive: true });
    const processor = makeProcessor({ onPolicyChange });
    // Classification loads the root scope, as a walk does before events.
    await processor.filePolicy.classifyDirectory(path.join(tmpDir, "src"));

    processor.handleFileEvent("change", path.join(tmpDir, "tmp/.gitignore"));
    processor.handleFileEvent(
      "change",
      path.join(tmpDir, "tmp/cache/.gmaxignore"),
    );
    processor.handleFileEvent(
      "change",
      path.join(tmpDir, "node_modules/pkg/.gitignore"),
    );
    expect(onPolicyChange).not.toHaveBeenCalled();

    processor.handleFileEvent("change", path.join(tmpDir, "src/.gitignore"));
    expect(onPolicyChange).toHaveBeenCalledOnce();
    expect(processor.progress.pendingFiles).toBe(0);
  });

  it("treats a policy file as live while its folder's scope is not loaded", () => {
    const onPolicyChange = vi.fn();
    fs.writeFileSync(path.join(tmpDir, ".gitignore"), "tmp/\n");
    const processor = makeProcessor({ onPolicyChange });

    processor.handleFileEvent("change", path.join(tmpDir, "tmp/.gitignore"));
    expect(onPolicyChange).toHaveBeenCalledOnce();
  });

  it("preserves cached state on policy errors", async () => {
    const errorPolicy = {
      isLexicallyContained: () => true,
      isPolicyFile: () => false,
      classifyFile: async () => ({
        status: "error",
        error: new Error("EACCES"),
        protectedPath: filePath,
      }),
    } as any;
    meta.set(filePath, { hash: "old", mtimeMs: 1, size: 1 });
    const processor = makeProcessor({ filePolicy: errorPolicy });

    processor.handleFileEvent("change", filePath);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(vectorDb.deletePaths).not.toHaveBeenCalled();
    expect(metaCache.delete).not.toHaveBeenCalled();
    expect(pool.processFile).not.toHaveBeenCalled();
    expect(processor.progress.pendingFiles).toBe(1);
  });

  it("retries a transient policy error without another filesystem event", async () => {
    vi.useFakeTimers();
    const realPolicy = makeProcessor().filePolicy;
    await processors.pop()?.close();
    let attempts = 0;
    const transientPolicy = {
      isLexicallyContained: (candidate: string) =>
        realPolicy.isLexicallyContained(candidate),
      isPolicyFile: (candidate: string) => realPolicy.isPolicyFile(candidate),
      classifyFile: async (candidate: string) => {
        attempts++;
        if (attempts === 1) {
          return {
            status: "error",
            error: new Error("EIO"),
            protectedPath: candidate,
          };
        }
        return realPolicy.classifyFile(candidate);
      },
    } as any;
    const processor = makeProcessor({ filePolicy: transientPolicy });

    processor.handleFileEvent("change", filePath);
    startReadyBatch(processor);
    await (processor as any).activeBatch;
    expect(processor.progress.pendingFiles).toBe(1);
    expect((processor as any).retryCount.get(filePath)).toBe(1);
    expect((processor as any).retryAt.get(filePath) - Date.now()).toBe(4_000);

    await vi.advanceTimersByTimeAsync(4_000);
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledOnce());

    expect(pool.processFile).toHaveBeenCalledOnce();
    expect(processor.progress.pendingFiles).toBe(0);
    vi.useRealTimers();
  });

  it("preserves a newer event over an older failed event", async () => {
    let rejectWorker!: (error: Error) => void;
    pool.processFile.mockImplementationOnce(
      () =>
        new Promise((_resolve, reject) => {
          rejectWorker = reject;
        }),
    );
    const processor = makeProcessor();

    processor.handleFileEvent("change", filePath);
    startReadyBatch(processor);
    await vi.waitFor(() => expect(pool.processFile).toHaveBeenCalledOnce());
    processor.handleFileEvent("unlink", filePath);
    rejectWorker(new Error("transient worker failure"));
    await (processor as any).activeBatch;

    expect((processor as any).pending.get(filePath)).toBe("unlink");
    expect((processor as any).retryCount.has(filePath)).toBe(false);
  });

  it("stops automatic retries at the per-path failure cap", async () => {
    const onTerminalFailure = vi.fn();
    const errorPolicy = {
      isLexicallyContained: () => true,
      isPolicyFile: () => false,
      classifyFile: async () => ({
        status: "error",
        error: new Error("EIO"),
        protectedPath: filePath,
      }),
    } as any;
    meta.set(filePath, { hash: "old", mtimeMs: 1, size: 1 });
    const processor = makeProcessor({
      filePolicy: errorPolicy,
      onTerminalFailure,
    });
    processor.handleFileEvent("change", filePath);
    (processor as any).retryCount.set(filePath, 4);

    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(processor.progress.pendingFiles).toBe(0);
    expect(processor.progress.failedFiles).toBe(1);
    expect((processor as any).retryCount.has(filePath)).toBe(false);
    expect(onTerminalFailure).toHaveBeenCalledWith(filePath);
    expect(vectorDb.deletePaths).not.toHaveBeenCalled();
    expect(metaCache.delete).not.toHaveBeenCalled();
  });

  it("does not reset retry budget for duplicate watcher events", () => {
    const processor = makeProcessor();
    (processor as any).retryCount.set(filePath, 2);
    (processor as any).retryAt.set(filePath, Date.now() + 30_000);

    processor.handleFileEvent("change", filePath);

    expect((processor as any).retryCount.get(filePath)).toBe(2);
    expect((processor as any).retryAt.has(filePath)).toBe(false);
  });

  it("does not resurrect a capped path after a batch-wide failure", async () => {
    const otherPath = path.join(tmpDir, "other.ts");
    fs.writeFileSync(otherPath, "export const other = 1;\n");
    const policy = {
      isLexicallyContained: () => true,
      isPolicyFile: () => false,
      classifyFile: async (candidate: string) => {
        if (candidate === filePath) {
          return {
            status: "error",
            error: new Error("EIO"),
            protectedPath: candidate,
          };
        }
        return { status: "indexable", stat: fs.statSync(candidate) };
      },
    } as any;
    pool.processFile.mockResolvedValueOnce({
      ...makeWorkerResult(otherPath),
      vectors: [{ id: "other", path: otherPath }],
    });
    vectorDb.insertBatch.mockRejectedValueOnce(new Error("database busy"));
    const processor = makeProcessor({ filePolicy: policy });
    processor.handleFileEvent("change", filePath);
    processor.handleFileEvent("change", otherPath);
    (processor as any).retryCount.set(filePath, 4);

    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect((processor as any).terminalFailures.has(filePath)).toBe(true);
    expect((processor as any).pending.has(filePath)).toBe(false);
    expect((processor as any).pending.get(otherPath)).toBe("change");
  });

  it("does not spend retry budget on store-wide corruption", async () => {
    const sensitive = path.join(tmpDir, "secrets.ts");
    fs.writeFileSync(sensitive, "export const token = 'secret';\n");
    meta.set(sensitive, { hash: "old", mtimeMs: 1, size: 1 });
    vectorDb.deletePaths.mockRejectedValueOnce(
      new Error("Not found: deadbeef.lance fragment"),
    );
    const processor = makeProcessor();

    processor.handleFileEvent("change", sensitive);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(processor.progress.pendingFiles).toBe(1);
    expect((processor as any).retryCount.has(sensitive)).toBe(false);
    expect(metaCache.delete).not.toHaveBeenCalled();
  });

  it("deletes an unlinked file under critical disk pressure", async () => {
    const stats = fs.statSync(filePath);
    meta.set(filePath, {
      hash: "old",
      mtimeMs: stats.mtimeMs,
      size: stats.size,
    });
    fs.unlinkSync(filePath);
    vectorDb.diskPressure = "critical";
    const processor = makeProcessor();

    processor.handleFileEvent("unlink", filePath);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(pool.processFile).not.toHaveBeenCalled();
    expect(vectorDb.deletePaths).toHaveBeenCalledWith([filePath]);
    expect(metaCache.delete).toHaveBeenCalledWith(filePath);
    expect(processor.progress.pendingFiles).toBe(0);
  });

  it("preserves metadata when a critical-pressure delete fails with ENOSPC", async () => {
    const cached = { hash: "old", mtimeMs: 1, size: 1 };
    meta.set(filePath, cached);
    fs.unlinkSync(filePath);
    vectorDb.diskPressure = "critical";
    vectorDb.deletePaths.mockRejectedValueOnce(
      Object.assign(new Error("No space left on device"), { code: "ENOSPC" }),
    );
    const processor = makeProcessor();

    processor.handleFileEvent("unlink", filePath);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(meta.get(filePath)).toBe(cached);
    expect(metaCache.delete).not.toHaveBeenCalled();
    expect(processor.progress.pendingFiles).toBe(1);
    expect((processor as any).retryCount.has(filePath)).toBe(false);
  });

  it("deletes removals and defers indexable changes under critical pressure", async () => {
    const removed = path.join(tmpDir, "removed.ts");
    meta.set(removed, { hash: "old", mtimeMs: 1, size: 1 });
    vectorDb.diskPressure = "critical";
    const processor = makeProcessor();

    processor.handleFileEvent("unlink", removed);
    processor.handleFileEvent("change", filePath);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(pool.processFile).not.toHaveBeenCalled();
    expect(vectorDb.deletePaths).toHaveBeenCalledWith([removed]);
    expect(metaCache.delete).toHaveBeenCalledWith(removed);
    expect(processor.progress.pendingFiles).toBe(1);
    expect((processor as any).retryCount.has(filePath)).toBe(false);
  });

  it("deletes a newly excluded file under critical disk pressure", async () => {
    const sensitive = path.join(tmpDir, "secrets.ts");
    fs.writeFileSync(sensitive, "export const token = 'secret';\n");
    meta.set(sensitive, { hash: "old", mtimeMs: 1, size: 1 });
    vectorDb.diskPressure = "critical";
    const processor = makeProcessor();

    processor.handleFileEvent("change", sensitive);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(pool.processFile).not.toHaveBeenCalled();
    expect(vectorDb.deletePaths).toHaveBeenCalledWith([sensitive]);
    expect(metaCache.delete).toHaveBeenCalledWith(sensitive);
    expect(processor.progress.pendingFiles).toBe(0);
  });

  it("refreshes disk pressure before deciding whether to defer work", async () => {
    vectorDb.diskPressure = "critical";
    vectorDb.checkDiskPressure.mockImplementationOnce(() => {
      vectorDb.diskPressure = "ok";
      return "ok";
    });
    const processor = makeProcessor();

    processor.handleFileEvent("change", filePath);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(vectorDb.checkDiskPressure).toHaveBeenCalledOnce();
    expect(pool.processFile).toHaveBeenCalledOnce();
    expect(processor.progress.pendingFiles).toBe(0);
  });

  it("does not spend retry budget while disk pressure defers work", async () => {
    vectorDb.diskPressure = "critical";
    const processor = makeProcessor();

    processor.handleFileEvent("change", filePath);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(processor.progress.pendingFiles).toBe(1);
    expect((processor as any).retryCount.has(filePath)).toBe(false);
  });

  it("treats an unlink for a recreated file as a change", async () => {
    meta.set(filePath, { hash: "old", mtimeMs: 1, size: 1 });
    const processor = makeProcessor();

    processor.handleFileEvent("unlink", filePath);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(pool.processFile).toHaveBeenCalledOnce();
    expect(metaCache.put).toHaveBeenCalledWith(
      filePath,
      expect.objectContaining({ hash: "hash" }),
      true,
    );
    expect(metaCache.delete).not.toHaveBeenCalled();
  });

  it("revalidates a pure delete immediately before database application", async () => {
    const realPolicy = makeProcessor().filePolicy;
    await processors.pop()?.close();
    let classifications = 0;
    const recreatedPolicy = {
      isLexicallyContained: (candidate: string) =>
        realPolicy.isLexicallyContained(candidate),
      isPolicyFile: () => false,
      classifyFile: async (candidate: string) => {
        classifications++;
        return classifications === 1
          ? { status: "missing" }
          : realPolicy.classifyFile(candidate);
      },
    } as any;
    meta.set(filePath, { hash: "old", mtimeMs: 1, size: 1 });
    const processor = makeProcessor({ filePolicy: recreatedPolicy });

    processor.handleFileEvent("unlink", filePath);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(vectorDb.deletePaths).not.toHaveBeenCalled();
    expect(metaCache.delete).not.toHaveBeenCalled();
    expect(processor.progress.pendingFiles).toBe(1);
  });

  it("normalizes canonical events into a symlinked project root", async () => {
    const alias = `${tmpDir}-alias`;
    fs.symlinkSync(tmpDir, alias, "dir");
    try {
      const processor = makeProcessor({ projectRoot: alias });
      processor.handleFileEvent("change", fs.realpathSync(filePath));
      expect(processor.progress.pendingFiles).toBe(1);
      startReadyBatch(processor);
      await (processor as any).activeBatch;

      expect(pool.processFile).toHaveBeenCalledWith(
        expect.objectContaining({
          absolutePath: path.join(alias, "sample.ts"),
          projectRoot: alias,
        }),
        expect.any(AbortSignal),
      );
    } finally {
      fs.unlinkSync(alias);
    }
  });

  it("rechecks policy after worker latency before committing vectors", async () => {
    const stats = fs.statSync(filePath);
    let classifications = 0;
    const changingPolicy = {
      isLexicallyContained: () => true,
      isPolicyFile: () => false,
      classifyFile: async () => {
        classifications++;
        return classifications === 1
          ? { status: "indexable", stat: stats }
          : { status: "excluded", reason: "new ignore rule" };
      },
    } as any;
    pool.processFile.mockResolvedValue({
      ...makeWorkerResult(filePath),
      vectors: [{ id: "new", path: filePath }],
    });
    const processor = makeProcessor({ filePolicy: changingPolicy });

    processor.handleFileEvent("change", filePath);
    startReadyBatch(processor);
    await (processor as any).activeBatch;

    expect(vectorDb.insertBatch).not.toHaveBeenCalled();
    expect(vectorDb.deletePaths).toHaveBeenCalledWith([filePath]);
    expect(metaCache.delete).toHaveBeenCalledWith(filePath);
  });

  describe("embedding reuse", () => {
    const stored = {
      vector: new Float32Array([1, 2, 3]),
      colbert: Buffer.from([4, 5]),
      colbert_scale: 0.5,
      pooled_colbert_48d: new Float32Array([6]),
      doc_token_ids: new Int32Array([7, 8]),
    };

    function seedIndexedMeta() {
      const stats = fs.statSync(filePath);
      meta.set(filePath, {
        hash: "old-hash",
        mtimeMs: stats.mtimeMs - 1000,
        size: stats.size + 1,
        hashVersion: 1,
        hasVectors: true,
      });
    }

    it("offers stored keys and fills the chunks the worker reused", async () => {
      seedIndexedMeta();
      vectorDb.getStoredRows = vi.fn(async () => ({
        embeddings: new Map([["kept-key", stored]]),
        rows: [],
      }));
      pool.processFile.mockResolvedValue({
        ...makeWorkerResult(filePath),
        vectors: [
          { id: "fresh", path: filePath, vector: new Float32Array([9]) },
          { id: "kept", path: filePath, vector: new Float32Array() },
        ],
        reused: [{ index: 1, key: "kept-key" }],
      });
      const processor = makeProcessor();

      processor.handleFileEvent("change", filePath);
      startReadyBatch(processor);
      await (processor as any).activeBatch;

      expect(vectorDb.getStoredRows).toHaveBeenCalledWith(filePath);
      expect(pool.processFile.mock.calls[0][0].reusableKeys).toEqual([
        "kept-key",
      ]);
      const inserted = vectorDb.insertBatch.mock.calls[0][0];
      expect(inserted[0].vector).toEqual(new Float32Array([9]));
      expect(inserted[1]).toMatchObject({ id: "kept", ...stored });
    });

    it("does not offer stored embeddings to a forced repair", async () => {
      seedIndexedMeta();
      vectorDb.getStoredRows = vi.fn(async () => ({
        embeddings: new Map([["kept-key", stored]]),
        rows: [],
      }));
      const processor = makeProcessor();

      processor.handleFileEvent("change", filePath, { forceReprocess: true });
      startReadyBatch(processor);
      await (processor as any).activeBatch;

      expect(vectorDb.getStoredRows).not.toHaveBeenCalled();
      expect(pool.processFile.mock.calls[0][0].reusableKeys).toBeUndefined();
    });

    it("does not look up a file that was never indexed", async () => {
      vectorDb.getStoredRows = vi.fn(async () => ({
        embeddings: new Map(),
        rows: [],
      }));
      const processor = makeProcessor();

      processor.handleFileEvent("change", filePath);
      startReadyBatch(processor);
      await (processor as any).activeBatch;

      expect(vectorDb.getStoredRows).not.toHaveBeenCalled();
    });

    it("re-embeds everything when the lookup fails", async () => {
      seedIndexedMeta();
      vectorDb.getStoredRows = vi.fn(async () => {
        throw new Error("store busy");
      });
      const processor = makeProcessor();

      processor.handleFileEvent("change", filePath);
      startReadyBatch(processor);
      await (processor as any).activeBatch;

      expect(pool.processFile).toHaveBeenCalledOnce();
      expect(pool.processFile.mock.calls[0][0].reusableKeys).toBeUndefined();
    });

    it("retries instead of storing a reused chunk it cannot fill", async () => {
      seedIndexedMeta();
      vectorDb.getStoredRows = vi.fn(async () => ({
        embeddings: new Map([["kept-key", stored]]),
        rows: [],
      }));
      pool.processFile.mockResolvedValue({
        ...makeWorkerResult(filePath),
        vectors: [{ id: "kept", path: filePath, vector: new Float32Array() }],
        reused: [{ index: 0, key: "unknown-key" }],
      });
      const errors = vi.spyOn(console, "error").mockImplementation(() => {});
      const processor = makeProcessor();

      processor.handleFileEvent("change", filePath);
      startReadyBatch(processor);
      await (processor as any).activeBatch;

      expect(vectorDb.insertBatch).not.toHaveBeenCalled();
      expect((processor as any).pending.has(filePath)).toBe(true);
      errors.mockRestore();
    });
  });
});
