import type { EmbeddingGenerationConfig } from "../index/embedding-generation";
import { migrationTarget } from "../index/embedding-status";
import type { MetaCache } from "../store/meta-cache";
import {
  getProject,
  ProjectRegistryConflictError,
  stampProjectFullSync,
} from "../utils/project-registry";

export interface EmbeddingMigrationProgress {
  filesDone: number;
  filesLeft: number;
  /** Old-generation files whose retries ran out; they do not hold the finish. */
  filesFailed: number;
}

interface Deps {
  metaCache: () => Pick<MetaCache, "countGeneration"> | null;
  generation: () => Readonly<EmbeddingGenerationConfig> | null;
  chunkerVersion: number;
  /** No queued, active or catchup work for the root. */
  idle: (root: string) => boolean;
  /** Files of the root whose automatic retries ran out in this daemon run. */
  failed: (root: string) => ReadonlySet<string>;
  log?: (message: string) => void;
}

const REFRESH_INTERVAL_MS = 2_000;

/**
 * Tracks projects moving to a new embedding generation in place. Progress is
 * counted from the per-file marks in the MetaCache, so a restart resumes with
 * no saved state; when no file is left on the old generation the registry is
 * stamped with the new identity and the project reads current again.
 */
export class EmbeddingMigrations {
  private readonly progress = new Map<
    string,
    EmbeddingMigrationProgress & { at: number }
  >();
  private readonly running = new Map<string, Promise<void>>();
  private readonly again = new Set<string>();
  private readonly timers = new Map<string, ReturnType<typeof setTimeout>>();

  constructor(private readonly deps: Deps) {}

  /** The last counted progress for a migrating root; schedules a recount. */
  snapshot(root: string): EmbeddingMigrationProgress | undefined {
    const project = getProject(root);
    if (!migrationTarget(project, this.deps.generation())) {
      this.progress.delete(root);
      return undefined;
    }
    const known = this.progress.get(root);
    if (!known || Date.now() - known.at >= REFRESH_INTERVAL_MS)
      this.schedule(root);
    return known ? progressOf(known) : undefined;
  }

  /** Recount soon (batched to one count per interval), then maybe finish. */
  schedule(root: string): void {
    if (this.timers.has(root)) return;
    const known = this.progress.get(root);
    const wait = known
      ? Math.max(0, REFRESH_INTERVAL_MS - (Date.now() - known.at))
      : 0;
    const timer = setTimeout(() => {
      this.timers.delete(root);
      void this.refresh(root).catch((err) =>
        this.deps.log?.(`migration count failed for ${root}: ${err}`),
      );
    }, wait);
    timer.unref?.();
    this.timers.set(root, timer);
  }

  async refresh(root: string): Promise<EmbeddingMigrationProgress | undefined> {
    const active = this.running.get(root);
    if (active) {
      this.again.add(root);
      await active;
      return this.current(root);
    }
    const run = this.count(root).finally(() => {
      this.running.delete(root);
      if (this.again.delete(root)) this.schedule(root);
    });
    this.running.set(root, run);
    await run;
    return this.current(root);
  }

  close(): void {
    for (const timer of this.timers.values()) clearTimeout(timer);
    this.timers.clear();
  }

  private current(root: string): EmbeddingMigrationProgress | undefined {
    const known = this.progress.get(root);
    return known ? progressOf(known) : undefined;
  }

  private async count(root: string): Promise<void> {
    const generation = this.deps.generation();
    const metaCache = this.deps.metaCache();
    const project = getProject(root);
    const target = migrationTarget(project, generation);
    if (!target || !generation || !metaCache || !project) {
      this.progress.delete(root);
      return;
    }
    const prefix = root.endsWith("/") ? root : `${root}/`;
    const { done, left, failed } = await metaCache.countGeneration(
      prefix,
      target,
      this.deps.failed(root),
    );
    this.progress.set(root, {
      filesDone: done,
      filesLeft: left,
      filesFailed: failed,
      at: Date.now(),
    });
    if (left > 0 || !this.deps.idle(root)) return;
    try {
      stampProjectFullSync({
        root,
        name: project.name,
        generation,
        embedMode: project.embedMode === "cpu" ? "cpu" : "gpu",
        chunkCount: project.chunkCount ?? 0,
        chunkerVersion: this.deps.chunkerVersion,
        indexedAt: project.lastIndexed,
        expectedFingerprint: project.embeddingFingerprint ?? null,
      });
      this.progress.delete(root);
      this.deps.log?.(
        `embedding migration finished for ${root}: ${done} files on the new generation${failed ? `, ${failed} failed and keep their old rows until they index` : ""}`,
      );
    } catch (err) {
      if (!(err instanceof ProjectRegistryConflictError)) throw err;
      this.deps.log?.(`migration finish deferred for ${root}: ${err.message}`);
    }
  }
}

function progressOf(p: EmbeddingMigrationProgress): EmbeddingMigrationProgress {
  return {
    filesDone: p.filesDone,
    filesLeft: p.filesLeft,
    filesFailed: p.filesFailed,
  };
}
