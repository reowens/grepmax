import * as fs from "node:fs";
import type * as net from "node:net";
import * as path from "node:path";
import { WORKER_THREADS_SETTING } from "../../config";
import { validateMaxPerFile } from "../search/per-file";
import type { SearchFilter } from "../store/types";
import type { DaemonResponse } from "../utils/daemon-client";
import { debug } from "../utils/logger";
import {
  OperationBusyError,
  OperationClosedError,
} from "../utils/operation-coordinator";
import { resolveContainedPath } from "../utils/path-containment";
import { listProjects } from "../utils/project-registry";
import { backgroundEmbeddingStatus } from "../workers/remote-embedding/client";
import type { Daemon } from "./daemon";
import {
  DaemonPausedError,
  PAUSED_RESULT_LIMIT,
  validatePausedRead,
} from "./paused-reads";
import { getReadVerb, READ_VERBS_PROTOCOL, runReadVerb } from "./read-verbs";

const DAEMON_VERSION = (() => {
  try {
    return JSON.parse(
      fs.readFileSync(path.join(__dirname, "../../../package.json"), "utf-8"),
    ).version;
  } catch {
    return "unknown";
  }
})();

export const EXCLUSIVE_GENERATION_REBUILD_PROTOCOL = 1;

/**
 * Write a streaming progress line to the IPC connection.
 */
export function writeProgress(
  conn: net.Socket,
  data: Record<string, unknown>,
): void {
  if (!conn.writable) return;
  conn.write(`${JSON.stringify({ type: "progress", ...data })}\n`);
}

/**
 * Write the final streaming done line and end the connection.
 */
export function writeDone(
  conn: net.Socket,
  data: Record<string, unknown>,
): void {
  if (!conn.writable) return;
  conn.write(`${JSON.stringify({ type: "done", ...data })}\n`);
  conn.end();
}

/** Present only while a project migrates, so a settled daemon's ping is unchanged. */
function embeddingMigrationsField(daemon: Daemon): {
  embeddingMigrations?: ReturnType<Daemon["embeddingMigrationStatus"]>;
} {
  const migrations = daemon.embeddingMigrationStatus?.() ?? [];
  return migrations.length > 0 ? { embeddingMigrations: migrations } : {};
}

function errorResponse(err: unknown): DaemonResponse {
  if (
    err instanceof DaemonPausedError ||
    err instanceof OperationBusyError ||
    err instanceof OperationClosedError
  ) {
    return { ok: false, error: err.message, code: err.code };
  }
  return {
    ok: false,
    error: err instanceof Error ? err.message : String(err),
  };
}

function startStreaming(
  conn: net.Socket,
  operation: () => Promise<void>,
): void {
  void operation().catch((err) => writeDone(conn, errorResponse(err)));
}

const HEARTBEAT_INTERVAL_MS = 5_000;

/**
 * Emit periodic heartbeat lines so the client's watchdog timer resets even
 * when no progress is reported (e.g., during a long DB flush or compaction).
 * The client treats heartbeat lines as proof-of-life but not as progress.
 *
 * Returns a stop function; caller MUST call it before writeDone to avoid a
 * stray heartbeat racing the done line.
 */
export function startHeartbeat(
  conn: net.Socket,
  intervalMs = HEARTBEAT_INTERVAL_MS,
): () => void {
  const timer = setInterval(() => {
    if (!conn.writable) {
      clearInterval(timer);
      return;
    }
    conn.write(`${JSON.stringify({ type: "heartbeat", ts: Date.now() })}\n`);
  }, intervalMs);
  conn.once("close", () => clearInterval(timer));
  return () => clearInterval(timer);
}

/**
 * Handle a single IPC command.
 *
 * Returns a DaemonResponse for simple commands (caller writes + closes).
 * Returns null for streaming commands (handler manages connection lifecycle).
 */
export async function handleCommand(
  daemon: Daemon,
  cmd: Record<string, unknown>,
  conn: net.Socket,
): Promise<DaemonResponse | null> {
  try {
    debug("daemon", `ipc cmd=${cmd.cmd}${cmd.root ? ` root=${cmd.root}` : ""}`);
    if (
      cmd.cmd !== "ping" &&
      cmd.cmd !== "shutdown" &&
      (daemon.operationStatus() === "closing" ||
        daemon.operationStatus() === "closed")
    ) {
      return cmd.cmd === "documents.status" || cmd.cmd === "documents.search"
        ? { ok: false, state: "busy" }
        : errorResponse(new OperationClosedError());
    }
    // The socket listens before LanceDB/MetaCache are open so liveness probes
    // succeed during slow startup. Gate resource-dependent commands until those
    // stores exist; ping/shutdown must always work (probes + restart).
    if (cmd.cmd !== "ping" && cmd.cmd !== "shutdown" && !daemon.isReady()) {
      return cmd.cmd === "documents.status" || cmd.cmd === "documents.search"
        ? { ok: false, state: "index_unavailable" }
        : { ok: false, error: "daemon initializing" };
    }
    switch (cmd.cmd) {
      case "ping":
        return {
          ok: true,
          ready: daemon.isReady(),
          pid: process.pid,
          uptime: daemon.uptime(),
          version: DAEMON_VERSION,
          operationStatus: daemon.operationStatus(),
          service: daemon.serviceStatus?.(),
          resourceGeneration: daemon.resourceGenerationId(),
          rebuildPending: daemon.hasUnfinishedRebuild(),
          ...embeddingMigrationsField(daemon),
          capabilities: {
            exclusiveGenerationRebuild: EXCLUSIVE_GENERATION_REBUILD_PROTOCOL,
            readVerbs: READ_VERBS_PROTOCOL,
            searchDiagnostics: 1,
            existingIndexOnlySearch: 1,
            perFileSearch: 1,
            ftsBuild: 1,
            // `watch`/`unwatch` accept holder/pid/ttlMs. A daemon without this
            // treats `unwatch` as unwatch-for-everyone, so clients releasing a
            // single lease must check it first.
            watchLeases: 1,
            // `watch` accepts `pinned: true` and answers with `pinned: true`.
            watchPins: 1,
          },
        };

      case "watch": {
        const root = String(cmd.root || "");
        if (!root) return { ok: false, error: "missing root" };
        await daemon.requestWatch(root, {
          holder: typeof cmd.holder === "string" ? cmd.holder : undefined,
          pid: typeof cmd.pid === "number" ? cmd.pid : undefined,
          ttlMs: typeof cmd.ttlMs === "number" ? cmd.ttlMs : undefined,
          pinned: cmd.pinned === true,
        });
        return {
          ok: true,
          pid: process.pid,
          ...(cmd.pinned === true ? { pinned: true } : {}),
        };
      }

      case "unwatch": {
        const root = String(cmd.root || "");
        if (!root) return { ok: false, error: "missing root" };
        await daemon.releaseWatch(
          root,
          typeof cmd.holder === "string" ? cmd.holder : undefined,
        );
        return { ok: true };
      }

      case "status":
        return {
          backgroundEmbedding: backgroundEmbeddingStatus(
            daemon.embeddingConfiguration?.()?.generation.fingerprint,
          ),
          ok: true,
          pid: process.pid,
          uptime: daemon.uptime(),
          projects: daemon.listProjects(),
          leases: daemon.listWatchLeases(),
          diskPressure: daemon.getDiskPressure(),
          mlx: daemon.getMlxStatus(),
          workers: daemon.workerCount(),
          resources: daemon.resourceSnapshot?.() ?? null,
          compaction: daemon.compactionStatus?.() ?? null,
          versionCleanup: daemon.versionCleanupStatus?.() ?? null,
          boundedMaintenance: daemon.boundedMaintenanceStatus?.() ?? null,
          workerThreads: WORKER_THREADS_SETTING,
          cpuConfiguration: daemon.cpuConfiguration?.() ?? null,
          embeddingConfiguration: daemon.embeddingConfiguration?.() ?? null,
          service: daemon.serviceStatus?.(),
        };

      case "pause":
        daemon.pauseWork(String(cmd.reason ?? "read-only service requested"));
        return { ok: true, service: daemon.serviceStatus() };

      case "optimize":
        // Keeps compaction single-writer: see Daemon.runOptimize.
        return await daemon.runOptimize();

      case "fts-build":
        // Builds only a missing FTS index; see Daemon.buildMissingFTSIndex.
        return await daemon.buildMissingFTSIndex();

      case "project-stats": {
        const root = String(cmd.root || "");
        if (!root) return { ok: false, error: "missing root" };
        const project = listProjects().find((entry) => entry.root === root);
        if (!project) return { ok: false, error: "project not registered" };
        return { ok: true, ...(await daemon.projectStats(root)) };
      }

      case "shutdown": {
        const reason = String(cmd.reason ?? "unknown");
        const fromPid = cmd.from_pid ?? "?";
        const fromPpid = cmd.from_ppid ?? "?";
        const fromVer = cmd.from_version ?? "?";
        const fromArgv = Array.isArray(cmd.from_argv)
          ? cmd.from_argv.join(" ")
          : "?";
        const fromParentCmd = cmd.from_parent_cmd ?? "?";
        console.log(
          `[daemon] shutdown command received via IPC: reason=${reason} from_pid=${fromPid} from_ppid=${fromPpid} from_version=${fromVer} from_argv=[${fromArgv}] from_parent_cmd=[${fromParentCmd}]`,
        );
        setImmediate(
          () => void daemon.shutdown().finally(() => process.exit(0)),
        );
        return { ok: true };
      }

      case "documents.status":
      case "documents.search": {
        const ac = new AbortController();
        const close = () => ac.abort();
        conn.once("close", close);
        try {
          return await daemon.documentSearch(cmd, ac.signal);
        } catch (error) {
          return {
            ok: false,
            state: ac.signal.aborted
              ? "cancelled"
              : error instanceof OperationBusyError
                ? "busy"
                : "index_unavailable",
          };
        } finally {
          conn.off("close", close);
        }
      }

      case "search":
      case "search-v2": {
        const isV2 = cmd.cmd === "search-v2";
        const projectRoot = String(cmd.projectRoot || "");
        if (!projectRoot) return { ok: false, error: "missing projectRoot" };
        const query = String(cmd.query || "");
        if (!query) return { ok: false, error: "missing query" };

        // Bind abort to socket close so client ctrl-C cancels the in-flight
        // search instead of letting it run on uselessly.
        const ac = new AbortController();
        const onClose = () => ac.abort();
        conn.on("close", onClose);
        try {
          const limitRaw = typeof cmd.limit === "number" ? cmd.limit : 10;
          let maxPerFile: number | undefined;
          try {
            maxPerFile = validateMaxPerFile(cmd.maxPerFile);
          } catch {
            return { ok: false, error: "invalid maxPerFile" };
          }
          if (!Number.isInteger(limitRaw) || limitRaw < 1 || limitRaw > 1000) {
            return { ok: false, error: "invalid limit" };
          }
          const skeletonLimitRaw =
            typeof cmd.skeletonLimit === "number"
              ? cmd.skeletonLimit
              : undefined;
          // Accept both the legacy single-string `exclude` and the new
          // `excludePrefixes`/`inPrefixes` arrays (--in/--exclude on the CLI).
          // Daemon may outlive a CLI restart, so keep both wire shapes for
          // one release; drop the single-string form in v0.17.x.
          const filters =
            cmd.filters &&
            typeof cmd.filters === "object" &&
            !Array.isArray(cmd.filters)
              ? (cmd.filters as SearchFilter)
              : undefined;
          const projectRoots = filters?.projectRoots;
          const eligibleProjects = new Set(
            listProjects()
              .filter((project) => project.status !== "error" && project.status !== "registered")
              .map((project) => project.root),
          );
          if (isV2) {
            if (!Array.isArray(projectRoots) || projectRoots.length === 0) {
              return { ok: false, error: "missing projectRoots" };
            }
            if (
              projectRoots.some(
                (root) =>
                  typeof root !== "string" || !eligibleProjects.has(root),
              )
            ) {
              return { ok: false, error: "invalid projectRoots" };
            }
            if (
              filters?.inPrefixes !== undefined ||
              filters?.excludePrefixes !== undefined
            ) {
              return {
                ok: false,
                error:
                  "project path filters are not valid for cross-project search",
              };
            }
          } else if (projectRoots !== undefined) {
            return { ok: false, error: "projectRoots requires search-v2" };
          } else {
            const legacyRoots = filters?.project_roots;
            if (
              typeof legacyRoots === "string" &&
              legacyRoots.split(",").some((root) => !eligibleProjects.has(root))
            ) {
              return { ok: false, error: "invalid project_roots" };
            }
            for (const prefix of [
              ...(filters?.inPrefixes ?? []),
              ...(filters?.excludePrefixes ?? []),
            ]) {
              resolveContainedPath(projectRoot, prefix);
            }
          }

          let pathPrefix: string | undefined;
          if (typeof cmd.pathPrefix === "string") {
            if (isV2) {
              return {
                ok: false,
                error: "pathPrefix is not valid for cross-project search",
              };
            }
            pathPrefix = `${resolveContainedPath(projectRoot, cmd.pathPrefix).replace(/\/$/, "")}/`;
          }
          const resp = await daemon.search(
            {
              projectRoot,
              query,
              limit: limitRaw,
              maxPerFile,
              filters,
              pathPrefix,
              rerank: cmd.rerank === true,
              explain: cmd.explain === true,
              diagnostics: cmd.diagnostics === true,
              seeds:
                cmd.seeds &&
                typeof cmd.seeds === "object" &&
                !Array.isArray(cmd.seeds)
                  ? (cmd.seeds as { files?: string[]; symbols?: string[] })
                  : undefined,
              history: cmd.history === true,
              includeSkeletons: cmd.includeSkeletons === true,
              skeletonLimit: skeletonLimitRaw,
              includeGraph: cmd.includeGraph === true,
            },
            ac.signal,
          );
          return resp;
        } finally {
          conn.off("close", onClose);
        }
      }

      // --- Streaming commands (daemon manages connection) ---

      case "add": {
        const root = String(cmd.root || "");
        if (!root) return { ok: false, error: "missing root" };
        daemon.leaseForCli(root);
        startStreaming(conn, () => daemon.addProject(root, conn));
        return null;
      }

      case "ensure-project": {
        const root = String(cmd.root || "");
        if (!root) return { ok: false, error: "missing root" };
        daemon.leaseForCli(root);
        startStreaming(conn, () => daemon.ensureProject(root, conn));
        return null;
      }

      case "index": {
        const root = String(cmd.root || "");
        if (!root) return { ok: false, error: "missing root" };
        daemon.leaseForCli(root);
        startStreaming(conn, () =>
          daemon.indexProject(root, conn, {
            reset: !!cmd.reset,
            dryRun: !!cmd.dryRun,
          }),
        );
        return null;
      }

      case "remove": {
        const root = String(cmd.root || "");
        if (!root) return { ok: false, error: "missing root" };
        startStreaming(conn, () => daemon.removeProject(root, conn));
        return null;
      }

      case "repair":
        return {
          ok: false,
          error:
            "legacy repair protocol is disabled; restart gmax and use repair-v2",
          code: "REBUILD_PROTOCOL_REQUIRED",
        };

      case "repair-v2": {
        if (cmd.protocol !== EXCLUSIVE_GENERATION_REBUILD_PROTOCOL) {
          return {
            ok: false,
            error: "unsupported exclusive rebuild protocol",
            code: "REBUILD_PROTOCOL_REQUIRED",
          };
        }
        // Global drop-and-rebuild recovery for a physical table-width mismatch.
        // Streams per-project progress; daemon manages the connection.
        startStreaming(conn, () => daemon.repairRebuild(conn));
        return null;
      }

      case "summarize": {
        const root = String(cmd.root || "");
        if (!root) return { ok: false, error: "missing root" };
        startStreaming(conn, () =>
          daemon.summarizeProject(root, conn, {
            limit: typeof cmd.limit === "number" ? cmd.limit : undefined,
            pathPrefix:
              typeof cmd.pathPrefix === "string" ? cmd.pathPrefix : undefined,
          }),
        );
        return null;
      }

      // --- LLM server management ---

      case "review": {
        const root = String(cmd.root || "");
        const commitRef = String(cmd.commitRef || "HEAD");
        if (!root) return { ok: false, error: "missing root" };
        setImmediate(() => daemon.reviewCommit(root, commitRef));
        return { ok: true };
      }

      case "llm-start":
        return await daemon.llmStart();

      case "llm-stop":
        return await daemon.llmStop();

      case "llm-status":
        return daemon.llmStatus();

      // --- Read verbs (registry in read-verbs.ts) ---

      default: {
        const verb = getReadVerb(cmd.cmd);
        if (!verb) return { ok: false, error: `unknown command: ${cmd.cmd}` };
        // Same abort wiring as `search`: a client ctrl-C closes the socket,
        // which cancels the in-flight read instead of letting it run on.
        const ac = new AbortController();
        const onClose = () => ac.abort();
        conn.on("close", onClose);
        const name = String(cmd.cmd);
        const timed = name === "rows.locate" && cmd.diagnostics === true;
        const locateTimings = timed
          ? { tableMs: 0, queryMs: 0, normalizeMs: 0 }
          : undefined;
        const started = timed ? performance.now() : 0;
        let gateEntered: number | undefined;
        let admitted: number | undefined;
        const finish = (response: DaemonResponse): DaemonResponse => {
          if (!timed) return response;
          const finished = performance.now();
          return {
            ...response,
            readTimings: {
              ...locateTimings,
              ...(response.readTimings as Record<string, unknown> | undefined),
              schemaVersion: 1,
              gateWaitMs: (gateEntered ?? finished) - started,
              admissionWaitMs:
                gateEntered === undefined
                  ? 0
                  : (admitted ?? finished) - gateEntered,
              handlerMs: admitted === undefined ? 0 : finished - admitted,
              totalMs: finished - started,
            },
          };
        };
        try {
          // Heavy verbs queue on a global gate before admission; see
          // HEAVY_READ_VERBS in read-verbs.ts.
          const response = await runReadVerb(name, ac.signal, () => {
            if (timed) gateEntered = performance.now();
            return daemon.runSharedOperation(
              name,
              ac.signal,
              async (signal) => {
                if (timed) admitted = performance.now();
                // Validate after admission: pressure can change while queued.
                const paused = daemon.serviceStatus?.().mode === "paused";
                if (paused) {
                  validatePausedRead(name, cmd);
                  if (name === "rows.locate" && cmd.limit === undefined)
                    cmd = { ...cmd, limit: PAUSED_RESULT_LIMIT };
                }
                const response = await verb(cmd, {
                  daemon,
                  conn,
                  signal,
                  locateTimings,
                });
                if (
                  paused &&
                  Buffer.byteLength(JSON.stringify(response)) > 262144
                )
                  throw new DaemonPausedError(
                    "read response exceeds the paused service budget; narrow the request",
                  );
                return response;
              },
            );
          });
          return finish(response);
        } catch (error) {
          if (!timed) throw error;
          return finish(errorResponse(error));
        } finally {
          conn.off("close", onClose);
        }
      }
    }
  } catch (err) {
    return errorResponse(err);
  }
}
