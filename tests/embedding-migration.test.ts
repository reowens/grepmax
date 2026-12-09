import * as fs from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { CONFIG } from "../src/config";
import {
  computeEmbeddingFingerprint,
  embeddingGenerationMark,
  resolveEmbeddingGeneration,
} from "../src/lib/index/embedding-generation";
import type { ProjectEntry } from "../src/lib/utils/project-registry";

const registry = vi.hoisted(() => ({
  projects: new Map<string, unknown>(),
  stamps: [] as unknown[],
}));

vi.mock("../src/lib/utils/project-registry", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("../src/lib/utils/project-registry")>();
  return {
    ...actual,
    getProject: (root: string) => registry.projects.get(root),
    stampProjectFullSync: (stamp: unknown) => {
      registry.stamps.push(stamp);
      return stamp;
    },
  };
});

import { EmbeddingMigrations } from "../src/lib/daemon/embedding-migration";
import {
  type DaemonSearchDeps,
  handleDaemonSearch,
} from "../src/lib/daemon/search-handler";
import { formatIndexStateFooter } from "../src/lib/output/index-state-footer";
import type { Searcher } from "../src/lib/search/searcher";
import { MetaCache } from "../src/lib/store/meta-cache";

const configured = resolveEmbeddingGeneration({ modelTier: "small" });
const PREVIOUS_PROFILE = "dense=model_quantized.onnx;colbert=1-per-call";

function stampedProject(
  root: string,
  overrides: { onnxProfile?: string; mlxModel?: string } = {},
): ProjectEntry {
  const identity = {
    tier: configured.tier,
    vectorDim: configured.vectorDim,
    onnxModel: configured.onnxModel,
    mlxModel: overrides.mlxModel ?? configured.mlxModel,
    colbertModel: configured.colbertModel,
    onnxProfile: overrides.onnxProfile ?? PREVIOUS_PROFILE,
  };
  return {
    root,
    name: "app",
    modelTier: identity.tier,
    vectorDim: identity.vectorDim,
    embedMode: "cpu",
    lastIndexed: "2026-12-01T00:00:00.000Z",
    chunkCount: 12,
    status: "indexed",
    chunkerVersion: CONFIG.CHUNKER_VERSION,
    embedModel: identity.onnxModel,
    mlxModel: identity.mlxModel,
    colbertModel: identity.colbertModel,
    onnxProfile: identity.onnxProfile,
    embeddingFingerprint: computeEmbeddingFingerprint(identity),
  };
}

beforeEach(() => {
  registry.projects.clear();
  registry.stamps.length = 0;
});

describe("daemon search while a project migrates", () => {
  function deps(
    indexState: ReturnType<DaemonSearchDeps["getIndexState"]>,
  ): DaemonSearchDeps {
    const search = vi.fn(async () => ({ data: [] }));
    return {
      vectorDb: {} as NonNullable<DaemonSearchDeps["vectorDb"]>,
      workerPool: {} as NonNullable<DaemonSearchDeps["workerPool"]>,
      processors: new Map([["/repo", {}]]),
      indexProgress: new Map(),
      searchers: new Map([["/repo", { search } as unknown as Searcher]]),
      getIndexState: () => indexState,
      touchActivity: vi.fn(),
      generation: configured,
    };
  }

  it("answers a migrating project flagged partial with files done and left", async () => {
    registry.projects.set("/repo", stampedProject("/repo"));
    const state = {
      indexing: true,
      pendingFiles: 30,
      migration: { filesDone: 70, filesLeft: 30 },
    };
    const response = await handleDaemonSearch(
      deps(state),
      { projectRoot: "/repo", query: "q", limit: 5 },
      new AbortController().signal,
    );
    expect(response.ok).toBe(true);
    expect(response.indexState).toEqual(state);
    expect(formatIndexStateFooter(response.indexState, { agent: true })).toBe(
      "[index: migrating embeddings · 70 files done · 30 left · results may be incomplete — retry for full coverage]",
    );
  });

  it("shows the migration's progress while its catch-up scan runs", () => {
    expect(
      formatIndexStateFooter(
        {
          indexing: true,
          pendingFiles: 30,
          catchupRunning: true,
          migration: { filesDone: 70, filesLeft: 30 },
        },
        { agent: true },
      ),
    ).toBe(
      "[index: migrating embeddings · 70 files done · 30 left · results may be incomplete — retry for full coverage]",
    );
  });

  it("still refuses a model change that cannot migrate in place", async () => {
    registry.projects.set(
      "/repo",
      stampedProject("/repo", { mlxModel: "other/mlx" }),
    );
    const response = await handleDaemonSearch(
      deps({ indexing: false, pendingFiles: 0 }),
      { projectRoot: "/repo", query: "q", limit: 5 },
      new AbortController().signal,
    );
    expect(response).toMatchObject({ ok: false, error: "stale_embedding" });
  });
});

describe("EmbeddingMigrations", () => {
  const mark = embeddingGenerationMark(configured);

  function tracker(
    counts: { done: number; left: number; failed?: number },
    idle = true,
    failed: ReadonlySet<string> = new Set(),
  ) {
    const countGeneration = vi.fn(async () => ({ failed: 0, ...counts }));
    return {
      countGeneration,
      migrations: new EmbeddingMigrations({
        metaCache: () => ({ countGeneration }),
        generation: () => configured,
        chunkerVersion: CONFIG.CHUNKER_VERSION,
        idle: () => idle,
        failed: () => failed,
      }),
    };
  }

  it("counts files by mark and does not finish while files are left", async () => {
    registry.projects.set("/repo", stampedProject("/repo"));
    const { migrations, countGeneration } = tracker({ done: 3, left: 2 });
    expect(await migrations.refresh("/repo")).toEqual({
      filesDone: 3,
      filesLeft: 2,
      filesFailed: 0,
    });
    expect(countGeneration).toHaveBeenCalledWith("/repo/", mark, new Set());
    expect(registry.stamps).toEqual([]);
    migrations.close();
  });

  it("waits for queued work before the finish stamp", async () => {
    registry.projects.set("/repo", stampedProject("/repo"));
    const { migrations } = tracker({ done: 5, left: 0 }, false);
    await migrations.refresh("/repo");
    expect(registry.stamps).toEqual([]);
    migrations.close();
  });

  it("stamps the new fingerprint and chunker version when no file is left", async () => {
    const project = stampedProject("/repo");
    registry.projects.set("/repo", project);
    const { migrations } = tracker({ done: 5, left: 0 });
    expect(await migrations.refresh("/repo")).toBeUndefined();
    expect(registry.stamps).toEqual([
      {
        root: "/repo",
        name: "app",
        generation: configured,
        embedMode: "cpu",
        chunkCount: 12,
        chunkerVersion: CONFIG.CHUNKER_VERSION,
        indexedAt: project.lastIndexed,
        expectedFingerprint: project.embeddingFingerprint,
      },
    ]);
    migrations.close();
  });

  it("finishes when only files whose retries ran out are left", async () => {
    registry.projects.set("/repo", stampedProject("/repo"));
    const failed = new Set(["/repo/broken.ts"]);
    const { migrations, countGeneration } = tracker(
      { done: 5, left: 0, failed: 1 },
      true,
      failed,
    );
    await migrations.refresh("/repo");
    expect(countGeneration).toHaveBeenCalledWith("/repo/", mark, failed);
    expect(registry.stamps).toHaveLength(1);
    migrations.close();
  });

  it("does nothing for a project that is not migrating", async () => {
    registry.projects.set(
      "/repo",
      stampedProject("/repo", { onnxProfile: configured.onnxProfile }),
    );
    const { migrations, countGeneration } = tracker({ done: 0, left: 9 });
    expect(migrations.snapshot("/repo")).toBeUndefined();
    expect(await migrations.refresh("/repo")).toBeUndefined();
    expect(countGeneration).not.toHaveBeenCalled();
    migrations.close();
  });
});

describe("MetaCache.countGeneration", () => {
  let directory: string;
  let cache: MetaCache;

  beforeEach(async () => {
    directory = await fs.mkdtemp(join(tmpdir(), "gmax-generation-count-"));
    cache = new MetaCache(join(directory, "meta.lmdb"));
  });

  afterEach(async () => {
    await cache.close();
    await fs.rm(directory, { recursive: true, force: true });
  });

  it("counts only the project's entries, reading a missing mark as old", async () => {
    const base = { hash: "h", mtimeMs: 1, size: 1, hashVersion: 1 };
    cache.put("/repo/a.ts", { ...base, hasVectors: true, generation: "new" });
    cache.put("/repo/b.ts", { ...base, hasVectors: true, generation: "old" });
    cache.put("/repo/c.ts", { ...base, hasVectors: true });
    cache.put("/repo2/d.ts", { ...base, hasVectors: true });
    cache.put("/rep/e.ts", { ...base, hasVectors: true });
    await cache.flushed();
    expect(await cache.countGeneration("/repo/", "new")).toEqual({
      done: 1,
      left: 2,
      failed: 0,
    });
    expect(
      await cache.countGeneration("/repo/", "new", new Set(["/repo/b.ts"])),
    ).toEqual({ done: 1, left: 1, failed: 1 });
  });
});
