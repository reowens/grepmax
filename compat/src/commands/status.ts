import { execFileSync } from "node:child_process";
import * as os from "node:os";
import { Command } from "commander";
import {
  PATHS,
  resolveWorkerThreads,
  type WorkerThreadsSetting,
  type WorkerThreadsSource,
} from "../config";
import type { WatchLease } from "../lib/daemon/watch-leases";
import type { EmbeddingGenerationConfig } from "../lib/index/embedding-generation";
import {
  countLegacyEmbeddingProjects,
  formatLegacyEmbeddingNotice,
  projectEmbeddingStatus,
} from "../lib/index/embedding-status";
import { type GlobalConfig, readGlobalConfig } from "../lib/index/index-config";
import {
  formatIndexStateFooter,
  formatWatchQueue,
  type IndexState,
} from "../lib/output/index-state-footer";
import type { CompactionResult } from "../lib/store/compaction-result";
import { daemonStartDeniedReason } from "../lib/utils/autostart";
import { sendDaemonCommand } from "../lib/utils/daemon-client";
import { gracefulExit } from "../lib/utils/exit";
import { pathStartsWith } from "../lib/utils/filter-builder";
import { isLocked } from "../lib/utils/lock";
import type { ProjectEntry } from "../lib/utils/project-registry";
import { listProjects } from "../lib/utils/project-registry";
import { findProjectRoot } from "../lib/utils/project-root";
import { QUERY_EXECUTION_OPTIONS } from "../lib/utils/query-timeout";
import {
  formatRepoContext,
  getRepoStatus,
  type RepoStatus,
  readRepoStatus,
} from "../lib/utils/repo-status";
import type { ResourceSnapshot } from "../lib/utils/resource-snapshot";
import {
  classifyLeaseError,
  reportStoreAccessRefusal,
  withStoreRead,
} from "../lib/utils/store-access";
import {
  type StoreInventory,
  storeInventory,
} from "../lib/utils/store-context";
import type { WatcherInfo } from "../lib/utils/watcher-store";
import { getWatcherForProject, listWatchers } from "../lib/utils/watcher-store";
import type { WorkerPoolCpuConfiguration } from "../lib/workers/pool";

/**
 * What `status` needs from the store, however it was obtained: which projects
 * are being watched, and how many chunks each holds right now.
 */
export interface StatusView {
  watchers: Map<string, Pick<WatcherInfo, "status">>;
  chunkCounts: Map<string, number>;
  health?: Map<string, IndexState>;
  leases?: WatchLease[];
  /** Present only when the daemon answered. */
  daemon?: {
    pid: number | null;
    uptimeSec: number | null;
    workers: number | null;
    workerThreads: number | null;
    workerThreadsSetting?: WorkerThreadsSetting | null;
    cpuConfiguration?: WorkerPoolCpuConfiguration | null;
    backgroundEmbedding?: unknown;
    embeddingConfiguration?: DaemonEmbeddingConfiguration | null;
    service?: { mode: "active" | "paused"; reason?: string };
    resources?: ResourceSnapshot | null;
    compaction?: CompactionResult | null;
  };
}

interface DaemonEmbeddingConfiguration {
  generation: EmbeddingGenerationConfig;
  embedMode: "cpu" | "gpu";
}

/**
 * Ask the daemon first. Both verbs already exist, so this works against an
 * unrestarted daemon, and it is what makes `status` survive a sandbox that
 * denies writes to ~/.gmax: `listWatchers()` opens LMDB, which needs its lock
 * file even to read, and died with "Attempting to setup locks" before the
 * command ever reached the store.
 *
 * The in-process branch is entered only when nothing is listening on the
 * socket. A lease/LMDB denial there is converted by withStoreRead into the
 * one-line filesystem hint.
 */
async function loadStatusView(projects: ProjectEntry[]): Promise<StatusView> {
  return withStoreRead<StatusView>("status", {
    daemon: () => sendDaemonCommand({ cmd: "status" }),
    render: async (resp) => {
      const watchers = new Map<string, Pick<WatcherInfo, "status">>();
      const entries = Array.isArray(resp.projects) ? resp.projects : [];
      const health = new Map<string, IndexState>();
      for (const entry of entries as Array<{
        root?: unknown;
        status?: WatcherInfo["status"];
        indexState?: IndexState;
      }>) {
        if (entry && typeof entry.root === "string") {
          watchers.set(entry.root, { status: entry.status ?? "watching" });
          if (entry.indexState) health.set(entry.root, entry.indexState);
        }
      }
      // One project-stats call per project. A failure here is not fatal: the
      // renderer falls back to the registry's cached chunkCount, exactly as
      // the in-process path does when the LanceDB query fails.
      const chunkCounts = new Map<string, number>();
      for (const project of projects) {
        if ((resp.service as { mode?: string } | undefined)?.mode === "paused")
          break;
        const stats = await sendDaemonCommand(
          { cmd: "project-stats", root: project.root },
          { timeoutMs: 30_000 },
        );
        if (stats.ok && typeof stats.chunks === "number") {
          chunkCounts.set(project.root, stats.chunks);
        }
      }
      const daemon = {
        ...(resp.compaction !== undefined
          ? { compaction: resp.compaction as CompactionResult | null }
          : {}),
        ...(resp.resources !== undefined
          ? { resources: resp.resources as ResourceSnapshot | null }
          : {}),
        ...(resp.service
          ? {
              service: resp.service as {
                mode: "active" | "paused";
                reason?: string;
              },
            }
          : {}),
        pid: typeof resp.pid === "number" ? resp.pid : null,
        uptimeSec: typeof resp.uptime === "number" ? resp.uptime : null,
        // Older daemons do not report these.
        workers: typeof resp.workers === "number" ? resp.workers : null,
        workerThreads:
          resp.workerThreads &&
          typeof (resp.workerThreads as { value?: unknown }).value === "number"
            ? (resp.workerThreads as { value: number }).value
            : null,
        workerThreadsSetting: daemonWorkerThreadsSetting(resp.workerThreads),
        cpuConfiguration:
          (resp.cpuConfiguration as WorkerPoolCpuConfiguration | undefined) ??
          null,
        backgroundEmbedding: resp.backgroundEmbedding,
        embeddingConfiguration: readDaemonEmbeddingConfiguration(
          resp.embeddingConfiguration,
        ),
      };
      const leases = Array.isArray(resp.leases)
        ? resp.leases.filter(
            (lease): lease is WatchLease =>
              lease !== null &&
              typeof lease === "object" &&
              typeof lease.root === "string" &&
              typeof lease.holder === "string" &&
              typeof lease.expiresAt === "number" &&
              Number.isFinite(lease.expiresAt) &&
              lease.expiresAt >= 0 &&
              lease.expiresAt <= 8_640_000_000_000_000,
          )
        : undefined;
      return { watchers, chunkCounts, daemon, health, leases };
    },
    inProcess: async () => {
      listWatchers(); // cleans stale entries as side effect
      const watchers = new Map<string, Pick<WatcherInfo, "status">>();
      for (const project of projects) {
        const watcher = getWatcherForProject(project.root);
        if (watcher) watchers.set(project.root, { status: watcher.status });
      }

      const chunkCounts = new Map<string, number>();
      let db: import("../lib/store/vector-db").VectorDB | undefined;
      try {
        const { VectorDB } = await import("../lib/store/vector-db");
        db = new VectorDB(PATHS.lancedbDir);
        const table = await db.ensureTable();
        for (const project of projects) {
          const prefix = project.root.endsWith("/")
            ? project.root
            : `${project.root}/`;
          const rows = await table
            .query()
            .select(["id"])
            .where(pathStartsWith(prefix))
            .toArray(QUERY_EXECUTION_OPTIONS);
          chunkCounts.set(project.root, rows.length);
        }
      } catch (err) {
        // A sandbox denial is not "the query failed" — let it surface as the
        // one-line refusal instead of silently degrading to cached counts.
        if (classifyLeaseError(err) === "sandboxed") throw err;
        console.warn(
          `[status] Failed to query LanceDB for live chunk counts, using cached counts`,
        );
      } finally {
        await db?.close();
      }
      return { watchers, chunkCounts };
    },
  });
}

function daemonWorkerThreadsSetting(
  value: unknown,
): WorkerThreadsSetting | null {
  if (!value || typeof value !== "object") return null;
  const setting = value as Partial<WorkerThreadsSetting>;
  return typeof setting.value === "number" &&
    (setting.source === "env" ||
      setting.source === "config" ||
      setting.source === "default")
    ? { value: setting.value, source: setting.source }
    : null;
}

function readDaemonEmbeddingConfiguration(
  value: unknown,
): DaemonEmbeddingConfiguration | null {
  if (!value || typeof value !== "object") return null;
  const config = value as Partial<DaemonEmbeddingConfiguration>;
  const generation = config.generation;
  if (
    (config.embedMode !== "cpu" && config.embedMode !== "gpu") ||
    !generation ||
    typeof generation.tier !== "string" ||
    !Number.isInteger(generation.vectorDim) ||
    typeof generation.onnxModel !== "string" ||
    typeof generation.mlxModel !== "string" ||
    typeof generation.colbertModel !== "string" ||
    typeof generation.fingerprint !== "string"
  )
    return null;
  return { generation, embedMode: config.embedMode };
}

function savedWorkerNotice(
  daemon: StatusView["daemon"],
  saved: number | undefined,
): string | null {
  const serving = daemon?.workerThreadsSetting;
  if (!serving) return null;
  const savedLabel = saved === undefined ? "auto" : String(saved);
  if (serving.source === "env") {
    if (saved === serving.value) return null;
    return `Saved worker setting: ${savedLabel}; serving GMAX_WORKER_THREADS override: ${serving.value}. Restart alone does not make the saved setting take precedence.`;
  }
  if (
    (serving.source === "config" && saved !== serving.value) ||
    (serving.source === "default" && saved !== undefined)
  ) {
    return `Saved worker setting: ${savedLabel}; serving generation: ${serving.value} (${serving.source}). Awaiting a deliberate daemon restart: gmax watch restart. The saved value is revalidated at startup; GMAX_WORKER_THREADS takes precedence if set in the daemon's environment.`;
  }
  return null;
}

function watchLeaseSummary(root: string, view: StatusView, now: number) {
  if (!view.leases)
    return {
      state: "unavailable" as const,
      count: null,
      latestExpiresAt: null,
    };
  const leases = view.leases.filter((lease) => lease.root === root);
  const live = leases.filter((lease) => lease.expiresAt > now);
  return {
    state: live.length
      ? ("present" as const)
      : leases.length
        ? ("expired" as const)
        : ("unleased" as const),
    count: live.length,
    latestExpiresAt: leases.length
      ? Math.max(
          ...(live.length ? live : leases).map((lease) => lease.expiresAt),
        )
      : null,
  };
}

function idleProjectReason(
  root: string,
  view: StatusView,
  now: number,
): string {
  const health = view.health?.get(root);
  if (
    health?.indexing ||
    health?.pendingFiles ||
    health?.queue?.activeFiles ||
    health?.queue?.live ||
    health?.queue?.catchup ||
    health?.queue?.cleanup
  )
    return "Index work is queued or active; no watcher is reported.";
  const lease = watchLeaseSummary(root, view, now);
  if (lease.state === "unavailable")
    return "Watch lease information unavailable; no watcher is reported.";
  if (lease.state === "present")
    return `${lease.count} watch lease(s) reported, latest expiry ${new Date(lease.latestExpiresAt!).toISOString()}; no watcher is reported.`;
  return `${lease.state === "expired" ? "Reported watch leases expired" : "No live watch lease reported"}; indexed data remains searchable.`;
}

/** Never fill gaps in daemon diagnostics from the invoking client's environment. */
function formatCpuConfiguration(daemon: StatusView["daemon"]): string[] {
  if (!daemon) return ["CPU configuration: unavailable (no serving daemon)"];
  const config = daemon.cpuConfiguration;
  const setting = daemon.workerThreadsSetting;
  const workers = config?.maxWorkers ?? daemon.workerThreads;
  const source =
    setting?.source === "default"
      ? "automatic"
      : setting?.source === "env"
        ? "explicit: GMAX_WORKER_THREADS"
        : setting?.source === "config"
          ? "explicit: config"
          : "source unavailable";
  const unavailable = "unavailable (not reported by daemon)";
  let cpu = unavailable;
  if (config) {
    const capacity = config.capacity;
    const quota =
      capacity.quotaCpus === null
        ? capacity.quotaStatus === "unlimited"
          ? "unlimited"
          : capacity.quotaStatus === "not-applicable"
            ? "not applicable"
            : "unavailable"
        : `${capacity.quotaCpus} CPUs`;
    cpu = `${capacity.effectiveCpus} effective CPUs (affinity: ${capacity.affinityCpus ?? "unavailable"}; cgroup quota: ${quota}${capacity.quotaStatus === "partial" ? "; quota visibility incomplete" : ""})`;
  }
  return [
    `Daemon CPU capacity: ${cpu}`,
    `Configured workers: ${setting?.value ?? workers ?? "unavailable"} (${source}); effective: ${workers ?? "unavailable"}; automatic default: ${config?.automaticWorkerThreads ?? "unavailable"}`,
    `Background indexing allowance: ${config ? `${config.backgroundIndexingLimit} ${config.backgroundIndexingLimit === 1 ? "file" : "files"} across all projects` : unavailable}`,
  ];
}

/** State shown per project; shared by --agent and --json. */
function projectState(
  project: ProjectEntry,
  watcher: Pick<WatcherInfo, "status"> | undefined,
): string {
  const projectStatus = project.status ?? "indexed";
  if (projectStatus === "registered") return "registered";
  if (projectStatus === "pending") return "pending";
  if (projectStatus === "error") return "error";
  if (watcher?.status === "degraded") return "degraded";
  if (watcher?.status === "syncing") return "indexing";
  if (watcher) return "watching";
  return "idle";
}

/**
 * Worker processes under the daemon, from the process table. Used only when
 * the daemon is too old to report its pool size.
 */
function countWorkerProcesses(daemonPid: number): number | null {
  try {
    const out = execFileSync("ps", ["-axo", "ppid=,command="], {
      encoding: "utf8",
      timeout: 2000,
    });
    let n = 0;
    for (const line of out.split("\n")) {
      const m = line.trim().match(/^(\d+)\s+(\S+)/);
      if (m && Number(m[1]) === daemonPid && m[2] === "gmax-worker") n++;
    }
    return n;
  } catch {
    return null;
  }
}

function toMs(iso: string | undefined): number | null {
  if (!iso) return null;
  const t = Date.parse(iso);
  return Number.isFinite(t) ? t : null;
}

export interface StatusJson {
  currentProject?: RepoStatus;
  stores?: StoreInventory[];
  daemon: {
    running: boolean;
    startupBlockedReason?: string;
    pid: number | null;
    since: number | null;
    workerThreads: number | null;
    workerThreadsSetting?: WorkerThreadsSetting | null;
    cpuConfiguration?: WorkerPoolCpuConfiguration | null;
    backgroundEmbedding?: unknown;
    embeddingConfiguration?: DaemonEmbeddingConfiguration | null;
    service?: { mode: "active" | "paused"; reason?: string };
    resources?: ResourceSnapshot | null;
    compaction?: CompactionResult | null;
  };
  settings: {
    embedMode: "cpu" | "gpu";
    modelTier: string;
    vectorDim: number;
    queryLog: boolean;
    workerThreads: { value: number; source: WorkerThreadsSource };
    storedWorkerThreads?: number | null;
  };
  workersRunning: number | null;
  indexing: boolean;
  projects: Array<{
    name: string;
    root: string;
    chunks: number;
    indexedAt: number | null;
    state: string;
    embedding: string;
    health?: IndexState;
    watchLease?: ReturnType<typeof watchLeaseSummary>;
    idleReason?: string;
  }>;
  at: number;
}

export function buildStatusJson(input: {
  currentProject?: RepoStatus;
  stores?: StoreInventory[];
  view: StatusView;
  projects: ProjectEntry[];
  globalConfig: GlobalConfig;
  indexing: boolean;
  startupBlockedReason?: string | null;
  workerThreads: { value: number; source: WorkerThreadsSource };
  now?: number;
  countWorkers?: (daemonPid: number) => number | null;
}): StatusJson {
  const now = input.now ?? Date.now();
  const { view, globalConfig } = input;
  const d = view.daemon;
  let workersRunning: number | null = null;
  if (d) {
    workersRunning =
      d.workers ??
      (d.pid !== null
        ? (input.countWorkers ?? countWorkerProcesses)(d.pid)
        : null);
  }
  return {
    ...(input.currentProject ? { currentProject: input.currentProject } : {}),
    ...(input.stores ? { stores: input.stores } : {}),
    daemon: {
      running: d !== undefined,
      ...(input.startupBlockedReason != null
        ? { startupBlockedReason: input.startupBlockedReason }
        : {}),
      pid: d?.pid ?? null,
      since: d?.uptimeSec != null ? now - d.uptimeSec * 1000 : null,
      workerThreads: d?.workerThreads ?? null,
      workerThreadsSetting: d?.workerThreadsSetting ?? null,
      cpuConfiguration: d?.cpuConfiguration ?? null,
      ...(d?.backgroundEmbedding !== undefined
        ? { backgroundEmbedding: d.backgroundEmbedding }
        : {}),
      embeddingConfiguration: d?.embeddingConfiguration ?? null,
      ...(d?.service ? { service: d.service } : {}),
      ...(d?.resources !== undefined ? { resources: d.resources } : {}),
      ...(d?.compaction !== undefined ? { compaction: d.compaction } : {}),
    },
    settings: {
      embedMode: globalConfig.embedMode,
      modelTier: globalConfig.modelTier,
      vectorDim: globalConfig.vectorDim,
      queryLog: globalConfig.queryLog === true,
      workerThreads: input.workerThreads,
      storedWorkerThreads: globalConfig.workerThreads ?? null,
    },
    workersRunning,
    indexing: input.indexing,
    projects: input.projects.map((project) => ({
      name: project.name,
      root: project.root,
      chunks: view.chunkCounts.get(project.root) ?? project.chunkCount ?? 0,
      indexedAt: toMs(project.lastIndexed),
      state: projectState(project, view.watchers.get(project.root)),
      embedding: projectEmbeddingStatus(project, globalConfig).state,
      watchLease: watchLeaseSummary(project.root, view, now),
      ...(projectState(project, view.watchers.get(project.root)) === "idle"
        ? { idleReason: idleProjectReason(project.root, view, now) }
        : {}),
      ...(view.health?.has(project.root)
        ? { health: view.health.get(project.root) }
        : {}),
    })),
    at: now,
  };
}

const style = {
  bold: (s: string) => `\x1b[1m${s}\x1b[22m`,
  dim: (s: string) => `\x1b[2m${s}\x1b[22m`,
  green: (s: string) => `\x1b[32m${s}\x1b[39m`,
  yellow: (s: string) => `\x1b[33m${s}\x1b[39m`,
  red: (s: string) => `\x1b[31m${s}\x1b[39m`,
  cyan: (s: string) => `\x1b[36m${s}\x1b[39m`,
};

function shortenPath(p: string): string {
  const home = os.homedir();
  if (p.startsWith(home)) return `~${p.slice(home.length)}`;
  return p;
}

function formatAge(isoDate: string): string {
  if (!isoDate) return "never";
  const diff = Date.now() - new Date(isoDate).getTime();
  const seconds = Math.floor(diff / 1000);
  const minutes = Math.floor(seconds / 60);
  const hours = Math.floor(minutes / 60);
  const days = Math.floor(hours / 24);
  if (days > 0) return `${days}d ago`;
  if (hours > 0) return `${hours}h ago`;
  if (minutes > 0) return `${minutes}m ago`;
  return "just now";
}

function formatChunks(n?: number): string {
  if (!n) return "0";
  if (n >= 1000) return `${(n / 1000).toFixed(0)}k`;
  return String(n);
}

export const status = new Command("status")
  .description("Show gmax index status for all projects")
  .option(
    "--current",
    "Bounded current-repo metadata and daemon ping only",
    false,
  )
  .option(
    "--cwd <directory>",
    "Directory for --current (defaults to current directory)",
  )
  .option("--agent", "Compact output for AI agents", false)
  .option(
    "--json",
    "Machine-readable status: daemon, settings, projects",
    false,
  )
  .addHelpText(
    "after",
    `
Examples:
  gmax status              Show status of all indexed projects
  gmax status --json       The same, plus daemon and settings, as JSON
  gmax status --current --json  Current repo only; no store/model/watcher startup
`,
  )
  .action(async (opts) => {
    if (opts.current) {
      const current = await getRepoStatus(opts.cwd ?? process.cwd());
      console.log(
        opts.json ? JSON.stringify(current) : formatRepoContext(current),
      );
      return;
    }
    if (opts.cwd) throw new Error("--cwd requires --current");
    const currentProject = readRepoStatus();
    const globalConfig = readGlobalConfig();
    const projects = listProjects();
    const indexing = isLocked(PATHS.globalRoot);
    const currentRoot = findProjectRoot(process.cwd());
    const stores = storeInventory();

    // Resolved before the header so a sandbox refusal prints one clean line.
    let view: StatusView;
    try {
      view = await loadStatusView(projects);
    } catch (err) {
      if (reportStoreAccessRefusal(err)) {
        await gracefulExit(2);
        return;
      }
      throw err;
    }
    const { watchers, chunkCounts } = view;
    const startupBlockedReason = daemonStartDeniedReason();

    if (opts.json) {
      const json = buildStatusJson({
        currentProject,
        stores,
        view,
        projects,
        globalConfig,
        indexing,
        startupBlockedReason,
        workerThreads: resolveWorkerThreads({
          env: process.env.GMAX_WORKER_THREADS,
          configValue: globalConfig.workerThreads,
        }),
      });
      console.log(JSON.stringify(json));
      await gracefulExit();
      return;
    }

    if (!opts.agent) {
      // Header
      const serving = view.daemon?.embeddingConfiguration;
      console.log(
        `\n${style.bold("gmax")} · ${serving ? `daemon configuration: ${serving.generation.tier} (${serving.generation.vectorDim}d, ${serving.embedMode})` : "daemon embedding configuration unavailable"}${indexing ? style.yellow(" · indexing...") : ""}`,
      );
      if (serving) {
        const model =
          serving.embedMode === "gpu"
            ? serving.generation.mlxModel
            : serving.generation.onnxModel;
        console.log(
          `  Embedding model (configured): ${model}; ColBERT: ${serving.generation.colbertModel}`,
        );
      }
      for (const line of formatCpuConfiguration(view.daemon))
        console.log(`  ${line}`);
      const workerNotice = savedWorkerNotice(
        view.daemon,
        globalConfig.workerThreads,
      );
      if (workerNotice) console.log(`  ${workerNotice}`);
    }

    console.log(formatRepoContext(currentProject));

    if (view.daemon?.service?.mode === "paused") {
      const reason = (view.daemon.service.reason ?? "host pressure").replace(
        /[\r\n\t]/g,
        " ",
      );
      console.log(
        opts.agent
          ? `daemon_service\tmode=paused\treason=${reason}`
          : style.yellow(
              `Bounded reads available; indexing and embeddings paused: ${reason}`,
            ),
      );
    } else if (startupBlockedReason !== null) {
      const reason = startupBlockedReason.replace(/[\r\n\t]/g, " ");
      console.log(
        opts.agent
          ? `daemon_startup\tblocked=true\treason=${reason}`
          : style.red(`Daemon startup blocked: ${reason}`),
      );
    }

    for (const store of stores) {
      if (opts.agent) {
        console.log(
          `store\t${store.home}\t${store.state}\tprefixes=${store.prefixes.join(",")}${store.error ? `\terror=${store.error}` : ""}`,
        );
        for (const project of store.projects)
          console.log(
            `store_project\t${store.home}\t${project.name}\t${project.chunkCount ?? 0}\t${project.status ?? "indexed"}\tcounts=cached`,
          );
      } else {
        console.log(
          `\nStore: ${shortenPath(store.home)} — ${store.state}${store.error ? ` (${store.error})` : ""}`,
        );
        if (store.state === "offline")
          console.log("  Connect the drive to list its projects.");
        for (const project of store.projects)
          console.log(
            `  ${project.name}  ${formatChunks(project.chunkCount)} chunks (cached)  ${project.status ?? "indexed"}`,
          );
      }
    }
    if (projects.length === 0) {
      if (opts.agent) {
        console.log("(none)");
      } else {
        console.log(
          `\nNo projects added yet. Run ${style.cyan("gmax add")} to get started.\n`,
        );
      }
      await gracefulExit();
      return;
    }

    if (opts.agent) {
      for (const project of projects) {
        const st = projectState(project, watchers.get(project.root));
        const isCurrent = project.root === currentRoot;
        const count = chunkCounts.get(project.root) ?? project.chunkCount;
        const identity = projectEmbeddingStatus(project, globalConfig);
        const queue = view.health?.get(project.root)?.queue;
        console.log(
          `${project.name}\t${formatChunks(count)}\t${formatAge(project.lastIndexed)}\t${st}\tembedding=${identity.state}${isCurrent ? "\tcurrent" : ""}${view.health?.get(project.root) ? `\t${formatIndexStateFooter(view.health.get(project.root), { agent: true }) ?? ""}` : ""}${queue ? `\t${formatWatchQueue(queue)}` : ""}`,
        );
      }
      const legacyNotice = formatLegacyEmbeddingNotice(
        countLegacyEmbeddingProjects(projects, globalConfig),
        { agent: true },
      );
      if (legacyNotice) console.log(legacyNotice);
      await gracefulExit();
      return;
    }

    // Column widths
    const nameWidth = Math.max(10, ...projects.map((p) => p.name.length));

    console.log();
    for (const project of projects) {
      const isCurrent = project.root === currentRoot;
      const watcher = watchers.get(project.root);

      // Status column
      let statusStr: string;
      const projectStatus = project.status ?? "indexed";
      if (projectStatus === "registered") {
        statusStr = style.yellow("registered");
      } else if (projectStatus === "pending") {
        statusStr = style.yellow("pending");
      } else if (projectStatus === "error") {
        statusStr = style.red("error");
      } else if (watcher?.status === "degraded") {
        statusStr = style.red("degraded");
      } else if (watcher?.status === "syncing") {
        statusStr = style.yellow("indexing");
      } else if (watcher) {
        statusStr = style.green("watching");
      } else {
        statusStr = style.dim("idle");
      }
      if (
        view.leases?.some(
          (lease) => lease.root === project.root && lease.pinned === true,
        )
      )
        statusStr += style.dim(" pinned");

      // Chunks column
      const count = chunkCounts.get(project.root) ?? project.chunkCount;
      const chunks = `${formatChunks(count)} chunks`;

      // Age column
      const age = formatAge(project.lastIndexed);
      const embedding = projectEmbeddingStatus(project, globalConfig).state;

      // Current marker
      const marker = isCurrent ? style.cyan(" ←") : "";

      const name = project.name.padEnd(nameWidth);
      console.log(
        `  ${name}  ${chunks.padEnd(12)}  ${age.padEnd(10)}  ${statusStr}  embedding:${embedding}${marker}`,
      );
      if (projectState(project, watcher) === "idle")
        console.log(`    ${idleProjectReason(project.root, view, Date.now())}`);
      const health = formatIndexStateFooter(view.health?.get(project.root), {
        agent: false,
      });
      if (health) console.log(`    ${health}`);
      const queue = view.health?.get(project.root)?.queue;
      if (queue) console.log(`    queue: ${formatWatchQueue(queue)}`);
    }

    const legacyNotice = formatLegacyEmbeddingNotice(
      countLegacyEmbeddingProjects(projects, globalConfig),
    );
    if (legacyNotice) console.log(`\n${style.yellow(legacyNotice)}`);

    if (currentRoot) {
      console.log(`\n${style.dim("Current")}: ${shortenPath(currentRoot)}`);
    }

    console.log();
    await gracefulExit();
  });
