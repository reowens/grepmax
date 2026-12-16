import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import { privateRootBlocked, PRIVATE_REFUSAL } from "../lib/index/private-root";
import { Command } from "commander";
import { CONFIG, PATHS } from "../config";
import { PIN_HOLDER } from "../lib/daemon/watch-leases";
import { initialSync } from "../lib/index/syncer";
import { startWatcher } from "../lib/index/watcher";
import {
  formatIndexStateFooter,
  formatWatcherRecovery,
  formatWatchQueue,
  type IndexState,
} from "../lib/output/index-state-footer";
import { MetaCache } from "../lib/store/meta-cache";
import { VectorDB } from "../lib/store/vector-db";
import {
  daemonBypassNotice,
  daemonStartDeniedReason,
  isAutostartDisabled,
} from "../lib/utils/autostart";
import {
  formatRestartResult,
  type RestartResult,
  restartDaemon,
} from "../lib/utils/daemon-restart";
import { gracefulExit } from "../lib/utils/exit";
import { pathStartsWith } from "../lib/utils/filter-builder";
import { openRotatedLog } from "../lib/utils/log-rotate";
import { killProcess } from "../lib/utils/process";
import {
  getProject,
  stampProjectFullSync,
} from "../lib/utils/project-registry";
import { ensureProjectPaths, findProjectRoot } from "../lib/utils/project-root";
import { QUERY_EXECUTION_OPTIONS } from "../lib/utils/query-timeout";
import { systemdServiceUnit } from "../lib/utils/service-unit";
import {
  getWatcherCoveringPath,
  getWatcherForProject,
  heartbeat,
  isProcessRunning,
  listWatchers,
  registerWatcher,
  unregisterWatcher,
  updateWatcherStatus,
} from "../lib/utils/watcher-store";
import { isGemma2Profile } from "../lib/workers/embeddings/gemma2";

// Hard ceiling on signal-driven shutdown: above the daemon's own 30s
// operation-drain grace so the orderly path normally wins, and well under a
// service manager's stop timeout (90s in the documented unit) so a wedged step
// ends in this logged exit rather than a SIGKILL.
const SIGNAL_EXIT_BACKSTOP_MS = 45_000;

// A busy daemon misses the 2-second ping but still answers a pause once its
// event loop frees up.
const READ_ONLY_PAUSE_TIMEOUT_MS = 30_000;

type DaemonSend = (
  cmd: Record<string, unknown>,
  opts?: { timeoutMs?: number },
) => Promise<{ ok: boolean; [key: string]: unknown }>;

function pauseForReadOnly(send: DaemonSend) {
  return send(
    { cmd: "pause", reason: "read-only service requested" },
    { timeoutMs: READ_ONLY_PAUSE_TIMEOUT_MS },
  );
}

const IDLE_TIMEOUT_MS = 30 * 60 * 1000; // 30 minutes
const IDLE_CHECK_INTERVAL_MS = 60 * 1000; // check every minute

export const watch = new Command("watch")
  .description("Start background file watcher for live reindexing")
  .option("-b, --background", "Run watcher in background and exit")
  .option(
    "-d, --daemon",
    "Run as centralized daemon watching projects that active sessions hold",
  )
  .option(
    "--read-only",
    "Serve bounded reads without indexing, models, or clearing quarantine",
  )
  .option("-p, --path <dir>", "Directory to watch (defaults to project root)")
  .option("--no-idle-timeout", "Disable the 30-minute idle shutdown")
  .action(
    async (options: {
      background?: boolean;
      daemon?: boolean;
      readOnly?: boolean;
      path?: string;
      idleTimeout?: boolean;
    }) => {
      if (isGemma2Profile(PATHS.globalRoot)) {
        console.error(
          "Gemma profiles run in-process; daemon and watcher startup are disabled. Run gmax index explicitly.",
        );
        process.exitCode = 2;
        return;
      }
      if (options.readOnly && !options.daemon) {
        console.error("gmax: --read-only requires --daemon");
        process.exitCode = 2;
        return;
      }
      const bypassed = daemonBypassNotice();
      if (bypassed) {
        console.error(`gmax: ${bypassed}; unset GMAX_NO_DAEMON to start one`);
        process.exitCode = 2;
        return;
      }
      const safetyDenied = daemonStartDeniedReason();
      if (safetyDenied !== null && !options.readOnly) {
        console.error(`gmax: ${safetyDenied}; preserving containment`);
        process.exitCode = 2;
        return;
      }
      // A secondary store (src/bin.ts) never runs a daemon or a watcher: one
      // would hold the external drive open, and its startup sweep of stale
      // daemons judges liveness by its own home's lock and socket, so it takes
      // the primary daemon for dead and shuts it down (seen 2026-09-22).
      if (process.env.GMAX_SECONDARY_STORE === "1") {
        console.error(
          "gmax: this project's index lives on an external drive and runs in-process; it is never watched. Run `gmax index` after changing it.",
        );
        process.exitCode = 2;
        return;
      }
      // --- Daemon mode ---
      if (options.daemon) {
        if (options.path) {
          console.error(
            "Error: --daemon watches all projects globally; --path is not allowed with --daemon",
          );
          process.exitCode = 1;
          return;
        }

        if (options.background) {
          const startOnly = process.env.GMAX_DAEMON_START_ONLY === "1";
          // Plugin hooks are implicit starts. Recheck quarantine in this child
          // and never use their launch as a version-upgrade restart.
          if (startOnly && isAutostartDisabled()) return;
          // Skip spawn if daemon already running at the same version.
          // If version mismatches (e.g. after npm install -g), shut down the old
          // daemon so we can start a fresh one with the new code.
          const {
            isDaemonRunning,
            daemonProcessMayExist,
            isDaemonDraining,
            isDaemonHeartbeatFresh,
            sendDaemonCommand,
            readDaemonPid,
          } = await import("../lib/utils/daemon-client");
          if (await isDaemonRunning()) {
            if (startOnly) return;
            const cliVersion = JSON.parse(
              fs.readFileSync(
                path.join(__dirname, "../../package.json"),
                "utf-8",
              ),
            ).version;
            const resp = await sendDaemonCommand({ cmd: "ping" });
            if (resp.version && resp.version === cliVersion) {
              if (options.readOnly) {
                const paused = await pauseForReadOnly(sendDaemonCommand);
                if (!paused.ok) throw new Error(String(paused.error));
              }
              process.exit(0);
            }
            const unit = systemdServiceUnit(
              typeof resp.pid === "number" ? resp.pid : (readDaemonPid() ?? 0),
            );
            if (unit) {
              console.error(
                `Daemon version mismatch (${resp.version} → ${cliVersion}); the daemon runs as ${unit.name}, which holds its limits. Restart it with: ${unit.restart}`,
              );
              process.exitCode = 2;
              return;
            }
            console.log(
              `Daemon version mismatch (${resp.version} → ${cliVersion}), restarting...`,
            );
            const result = await restartDaemon({
              ping: (timeoutMs) =>
                sendDaemonCommand({ cmd: "ping" }, { timeoutMs }),
              status: () => sendDaemonCommand({ cmd: "status" }),
              requestShutdown: () =>
                sendDaemonCommand(
                  {
                    cmd: "shutdown",
                    reason: "version-mismatch",
                    from_pid: process.pid,
                    from_ppid: process.ppid,
                    from_version: cliVersion,
                    from_argv: process.argv.slice(0, 4),
                  },
                  { timeoutMs: 10_000 },
                ),
              liveDaemonPidFromFiles: () =>
                isDaemonHeartbeatFresh() ? readDaemonPid() : null,
              isAlive: daemonProcessMayExist,
              spawn: async () => {
                const { spawnDaemonProcess } = await import(
                  "../lib/utils/daemon-launcher"
                );
                try {
                  return (
                    await spawnDaemonProcess(
                      options.readOnly ? { readOnly: true } : {},
                    )
                  ).pid;
                } catch {
                  return null;
                }
              },
              sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
              now: () => Date.now(),
            });
            console.log(formatRestartResult(result));
            process.exitCode = result.ok ? 0 : 1;
            return;
          }
          // The ping failed, but a fresh heartbeat or a live PID in daemon.pid
          // means a daemon is too busy to answer (e.g. mid-index). A second
          // daemon would refuse startup for that same PID, so never spawn one
          // unless it is draining; a read-only request still has to reach the
          // busy daemon as a pause.
          const peerPid = readDaemonPid();
          if (
            isDaemonHeartbeatFresh() ||
            (peerPid !== null &&
              daemonProcessMayExist(peerPid) &&
              !isDaemonDraining(peerPid))
          ) {
            if (!options.readOnly) {
              if (!startOnly)
                console.log(
                  `Daemon PID ${peerPid ?? "?"} is running but busy; not starting another`,
                );
              return;
            }
            const paused = await pauseForReadOnly(sendDaemonCommand);
            if (!paused.ok) {
              console.error(
                `gmax: daemon PID ${peerPid ?? "?"} is running but did not accept the read-only pause within ${READ_ONLY_PAUSE_TIMEOUT_MS / 1000}s (${String(paused.error)}); nothing was started`,
              );
              process.exitCode = 1;
              return;
            }
            console.log(
              `Daemon PID ${peerPid ?? "?"} paused for read-only service`,
            );
            return;
          }

          const { spawnDaemonProcess } = await import(
            "../lib/utils/daemon-launcher"
          );
          let started: { pid: number; logFile: string; service?: string };
          try {
            started = options.readOnly
              ? await spawnDaemonProcess({ readOnly: true })
              : await spawnDaemonProcess();
          } catch (error) {
            const message =
              error instanceof Error ? error.message : String(error);
            console.error(`Failed to start daemon: ${message}`);
            process.exitCode = 1;
            return;
          }

          console.log(
            started.service
              ? `Daemon started via ${started.service} (PID: ${started.pid}; logs: journalctl --user -u ${started.service})`
              : `Daemon started (PID: ${started.pid}, log: ${started.logFile})`,
          );
          process.exit(0);
        }

        // Daemon foreground
        // The switch: config.json's gmaxd replaces this process with
        // `gmaxd serve`, so every launcher that ends here starts it.
        try {
          const { execRustDaemonIfSwitched } = await import(
            "../lib/utils/rust-daemon"
          );
          execRustDaemonIfSwitched({
            version: JSON.parse(
              fs.readFileSync(
                path.join(__dirname, "../../package.json"),
                "utf-8",
              ),
            ).version,
            readOnly: options.readOnly,
          });
        } catch (error) {
          const message =
            error instanceof Error ? error.message : String(error);
          console.error(`gmax: ${message}; no daemon was started`);
          process.exitCode = 2;
          return;
        }
        // Stamp every daemon.log line so incidents can be correlated with the
        // timestamped MLX/LLM server logs. Workers inherit via env flag.
        const { installTimestampedOutput } = await import(
          "../lib/utils/logger"
        );
        installTimestampedOutput();
        const { Daemon } = await import("../lib/daemon/daemon");
        const daemon = new Daemon();
        // A shutdown that never resolves must still end the process: both
        // signals arm a hard-exit backstop, the same way the lock-compromised
        // path does. Without it the daemon sat idle in uv_run for minutes after
        // SIGTERM (and ignored Activity Monitor's Quit) while a remove waited on
        // a store lease that could never free.
        const shutdownOnSignal = (signal: NodeJS.Signals) => {
          const backstop = setTimeout(() => {
            console.error(
              `[daemon] shutdown did not complete within ${SIGNAL_EXIT_BACKSTOP_MS / 1000}s of ${signal} (stuck in: ${daemon.shutdownStage ?? "start"}) — forcing exit`,
            );
            // Not process.exit: it waits for native threadpool work, the
            // likely wedge. SIGKILL ends now and reports the failure.
            process.kill(process.pid, "SIGKILL");
          }, SIGNAL_EXIT_BACKSTOP_MS);
          backstop.unref();
          daemon.shutdown().then(() => {
            clearTimeout(backstop);
            return gracefulExit(0, { bySignal: signal });
          });
        };
        process.on("SIGINT", () => shutdownOnSignal("SIGINT"));
        process.on("SIGTERM", () => shutdownOnSignal("SIGTERM"));
        process.on("uncaughtException", (err) => {
          console.error("[daemon] uncaughtException:", err);
          daemon.shutdown().then(() => gracefulExit(1));
        });
        process.on("unhandledRejection", (reason) => {
          console.error("[daemon] unhandledRejection:", reason);
        });

        try {
          if (options.readOnly) await daemon.start({ readOnly: true });
          else await daemon.start();
        } catch (err) {
          const code = (err as NodeJS.ErrnoException)?.code;
          if (code === "EADDRINUSE") {
            // Another daemon already running — not an error
            process.exit(0);
          }
          console.error("[daemon] Failed to start:", err);
          // Tear down any half-opened state — the listening socket, PID, and
          // lock — so we don't leave a zombie that answers pings but has no
          // resources. The socket also keeps the event loop alive otherwise.
          try {
            await daemon.shutdown();
          } catch {}
          process.exitCode = 1;
          return;
        }

        return;
      }

      // --- Per-project mode ---
      const target = options.path ? path.resolve(options.path) : process.cwd();
      const projectRoot = options.path ? target : (findProjectRoot(target) ?? target);
      const projectName = path.basename(projectRoot);

      if (privateRootBlocked(target) || privateRootBlocked(projectRoot)) {
        console.error(PRIVATE_REFUSAL);
        process.exitCode = 1;
        return;
      }
      if (getProject(projectRoot)?.status === "registered") {
        console.error("Registered without indexing. Run gmax index to start indexing.");
        process.exitCode = 1;
        return;
      }
      // Check if watcher already running (exact match or parent covering this dir)
      const existing =
        getWatcherForProject(projectRoot) ??
        getWatcherCoveringPath(projectRoot);
      if (existing && isProcessRunning(existing.pid)) {
        console.log(
          `Watcher already running for ${path.basename(existing.projectRoot)} (PID: ${existing.pid})`,
        );
        return;
      }

      // Background spawn
      if (options.background) {
        const args = process.argv
          .slice(2)
          .filter((arg) => arg !== "-b" && arg !== "--background");

        const safeName = projectName.replace(/[^a-zA-Z0-9._-]/g, "_");
        const logFile = path.join(PATHS.logsDir, `watch-${safeName}.log`);
        const out = openRotatedLog(logFile);

        let child: ReturnType<typeof spawn>;
        try {
          child = spawn(process.argv[0], [process.argv[1], ...args], {
            detached: true,
            stdio: ["ignore", out, out],
            cwd: process.cwd(),
            env: { ...process.env, GMAX_BACKGROUND: "true" },
          });
          await new Promise<void>((resolve, reject) => {
            child.once("spawn", resolve);
            child.once("error", reject);
          });
        } catch (error) {
          const message =
            error instanceof Error ? error.message : String(error);
          console.error(
            `Failed to start watcher for ${projectName}: ${message}`,
          );
          process.exitCode = 1;
          return;
        } finally {
          try {
            fs.closeSync(out);
          } catch {}
        }
        child.unref();

        console.log(
          `Watcher started for ${projectName} (PID: ${child.pid}, log: ${logFile})`,
        );
        process.exit(0);
      }

      // --- Per-project foreground mode ---

      // Watcher requires project to be registered
      if (!getProject(projectRoot)) {
        console.error(
          `[watch:${projectName}] Project not registered. Run: gmax add ${projectRoot}`,
        );
        process.exitCode = 1;
        return;
      }

      const paths = ensureProjectPaths(projectRoot);

      // Propagate project root to worker processes
      process.env.GMAX_PROJECT_ROOT = paths.root;

      console.log(`[watch:${projectName}] Starting...`);

      // Register early so MCP can see status
      registerWatcher({
        pid: process.pid,
        projectRoot,
        startTime: Date.now(),
        status: "syncing",
      });

      // Initial sync if this directory isn't indexed yet
      const vectorDb = new VectorDB(paths.lancedbDir);
      const table = await vectorDb.ensureTable();
      const prefix = projectRoot.endsWith("/")
        ? projectRoot
        : `${projectRoot}/`;
      const indexed = await table
        .query()
        .select(["id"])
        .where(pathStartsWith(prefix))
        .limit(1)
        .toArray(QUERY_EXECUTION_OPTIONS);

      let degraded = false;
      let degradedErrors = 0;
      let initialScanErrors = 0;
      let initialFailedFiles = 0;
      if (indexed.length === 0) {
        console.log(
          `[watch:${projectName}] No index found for ${projectRoot}, running initial sync...`,
        );
        const syncResult = await initialSync({ projectRoot });

        if (syncResult.degraded) {
          degraded = true;
          degradedErrors = syncResult.scanErrors + syncResult.failedFiles;
          initialScanErrors = syncResult.scanErrors;
          initialFailedFiles = syncResult.failedFiles;
          console.warn(
            `[watch:${projectName}] Initial sync incomplete: ${syncResult.scanErrors} scan error(s), ${syncResult.failedFiles} file failure(s). Preserving pending registry state.`,
          );
        } else {
          const chunkCount = await vectorDb.countRowsForPath(prefix);
          stampProjectFullSync({
            root: projectRoot,
            name: projectName,
            generation: syncResult.generation,
            embedMode: syncResult.embedMode,
            chunkCount,
            chunkerVersion: CONFIG.CHUNKER_VERSION,
            expectedFingerprint:
              syncResult.registryExpectation.embeddingFingerprint,
            expectedRebuildId: syncResult.registryExpectation.rebuildId,
          });

          console.log(`[watch:${projectName}] Initial sync complete.`);
        }
      }

      updateWatcherStatus(
        process.pid,
        degraded ? "degraded" : "watching",
        undefined,
        degraded ? `${degradedErrors} incomplete scan path(s)` : undefined,
      );

      // Open resources for watcher
      const metaCache = new MetaCache(paths.lmdbPath);

      // Start watching
      const watcher = await startWatcher({
        projectRoot,
        vectorDb,
        metaCache,
        dataDir: paths.dataDir,
        initialScanErrors,
        initialFailedFiles,
        onReindex: (files, ms) => {
          console.log(
            `[watch:${projectName}] Reindexed ${files} file${files !== 1 ? "s" : ""} (${(ms / 1000).toFixed(1)}s)`,
          );
          lastActivity = Date.now();
          updateWatcherStatus(
            process.pid,
            degraded ? "degraded" : "watching",
            Date.now(),
            degraded ? `${degradedErrors} incomplete scan path(s)` : undefined,
          );
        },
        onHealthChange: (complete, errors) => {
          degraded = !complete;
          degradedErrors = errors;
          updateWatcherStatus(
            process.pid,
            complete ? "watching" : "degraded",
            undefined,
            complete ? undefined : `${errors} incomplete scan path(s)`,
          );
        },
      });

      console.log(`[watch:${projectName}] File watcher active`);
      heartbeat(process.pid, watcher.health);

      // Heartbeat — update LMDB every 60s so other processes can detect liveliness
      const heartbeatInterval = setInterval(() => {
        heartbeat(process.pid, watcher.health);
      }, IDLE_CHECK_INTERVAL_MS);

      // Idle timeout
      let lastActivity = Date.now();
      if (options.idleTimeout !== false) {
        setInterval(() => {
          if (Date.now() - lastActivity > IDLE_TIMEOUT_MS) {
            console.log(
              `[watch:${projectName}] Idle for 30 minutes, shutting down`,
            );
            shutdown();
          }
        }, IDLE_CHECK_INTERVAL_MS);
      }

      // Graceful shutdown
      async function shutdown() {
        clearInterval(heartbeatInterval);
        try {
          await watcher.close();
        } catch {}
        await metaCache.close();
        await vectorDb.close();
        unregisterWatcher(process.pid);
        await gracefulExit();
      }

      process.on("SIGINT", shutdown);
      process.on("SIGTERM", shutdown);
    },
  );

// --- Subcommands ---

watch
  .command("status")
  .description("Show running watchers")
  .action(async () => {
    const { sendDaemonCommand } = await import("../lib/utils/daemon-client");
    const resp = await sendDaemonCommand({ cmd: "status" });

    if (resp.ok) {
      const projects = resp.projects as Array<{
        root: string;
        status: string;
        indexState?: IndexState;
      }>;
      const uptime = Math.floor((resp.uptime as number) / 60);
      console.log(`Daemon (PID: ${resp.pid}, uptime: ${uptime}m):`);
      const mlx = resp.mlx as
        | { state: string; model: string; pid: number | null; error?: string }
        | undefined;
      if (mlx) {
        console.log(
          `  MLX: ${mlx.state} (${mlx.model}${mlx.pid ? `, PID ${mlx.pid}` : ""})${mlx.error ? ` — ${mlx.error}` : ""}`,
        );
      }
      for (const p of projects) {
        console.log(`  - ${p.root} [${p.status}]`);
        const health = formatIndexStateFooter(p.indexState, { agent: true });
        if (health) console.log(`    ${health}`);
        if (p.indexState?.queue)
          console.log(`    queue: ${formatWatchQueue(p.indexState.queue)}`);
        if (p.indexState)
          console.log(
            `    watcher=${p.indexState.watcherMode ?? "unknown"} overflows=${p.indexState.overflowCount ?? 0} lastReconciled=${p.indexState.lastReconciledAt ? new Date(p.indexState.lastReconciledAt).toISOString() : "unknown"} catchupMs=${p.indexState.catchupMs ?? "unknown"}${p.indexState.watcherReason ? ` reason="${p.indexState.watcherReason}"` : ""}`,
          );
        const recovery = formatWatcherRecovery(p.indexState?.watcherRecovery);
        if (recovery) console.log(`    recovery: ${recovery}`);
      }
      if (projects.length === 0) {
        console.log("  (no projects)");
      }
    }

    // Also show any per-project watchers not managed by daemon
    const watchers = listWatchers().filter(
      (w) => !resp.ok || w.pid !== resp.pid,
    );
    if (watchers.length > 0) {
      console.log("Per-project watchers:");
      for (const w of watchers) {
        const age = Math.floor((Date.now() - w.startTime) / 60000);
        console.log(
          `  - PID: ${w.pid} | Root: ${w.projectRoot} | Running: ${age}m`,
        );
        const recovery = formatWatcherRecovery(w.indexState?.watcherRecovery);
        if (recovery) {
          console.log(
            `    health sample: ${w.indexStateAt ? new Date(w.indexStateAt).toISOString() : "unknown"}`,
          );
          console.log(`    recovery: ${recovery}`);
          if (w.indexState?.queue)
            console.log(`    queue: ${formatWatchQueue(w.indexState.queue)}`);
        }
      }
    }

    if (!resp.ok && watchers.length === 0) {
      console.log("No running watchers.");
    }

    await gracefulExit();
  });

watch
  .command("restart")
  .description(
    "Stop the daemon and start a fresh one; waits for the old one to exit",
  )
  .option("--json", "Machine-readable result", false)
  .action(async (options: { json?: boolean }) => {
    const emit = (result: RestartResult) => {
      if (options.json) console.log(JSON.stringify(result));
      else if (result.ok) console.log(formatRestartResult(result));
      else console.error(formatRestartResult(result));
    };
    const refuse = (error: string) => {
      emit({
        ok: false,
        previousPid: null,
        stoppedVia: null,
        pid: null,
        version: null,
        workers: null,
        workerThreads: null,
        adopted: false,
        readyMs: null,
        error,
      });
    };

    if (isGemma2Profile(PATHS.globalRoot)) {
      refuse("Gemma profiles run in-process; daemon restart is disabled");
      await gracefulExit(2);
      return;
    }

    const bypassed = daemonBypassNotice();
    if (bypassed) {
      refuse(`${bypassed}; unset GMAX_NO_DAEMON to restart the daemon`);
      await gracefulExit(2);
      return;
    }

    const deniedStartup = daemonStartDeniedReason();
    if (deniedStartup !== null) {
      refuse(`${deniedStartup}; preserving containment`);
      await gracefulExit(2);
      return;
    }

    // Refused before anything is stopped: a daemon that cannot be started
    // again from here must not be taken down.
    if (process.env.GMAX_SECONDARY_STORE === "1") {
      refuse(
        "this project's index lives on an external drive and never runs a daemon",
      );
      await gracefulExit(2);
      return;
    }
    const { storeWriteDeniedNotice } = await import(
      "../lib/utils/store-access"
    );
    const denied = storeWriteDeniedNotice();
    if (denied) {
      refuse(denied);
      await gracefulExit(2);
      return;
    }

    const client = await import("../lib/utils/daemon-client");
    const unitPid = client.readDaemonPid();
    const unit = unitPid === null ? null : systemdServiceUnit(unitPid);
    if (unit) {
      refuse(
        `the daemon runs as ${unit.name}, which holds its limits; restart it with: ${unit.restart}`,
      );
      await gracefulExit(2);
      return;
    }
    const { spawnDaemonProcess } = await import("../lib/utils/daemon-launcher");
    let parentCmd = "?";
    try {
      const { execSync } = await import("node:child_process");
      parentCmd = execSync(`ps -o command= -p ${process.ppid}`, {
        encoding: "utf8",
      }).trim();
    } catch {}

    const result = await restartDaemon({
      ping: (timeoutMs) =>
        client.sendDaemonCommand({ cmd: "ping" }, { timeoutMs }),
      status: () => client.sendDaemonCommand({ cmd: "status" }),
      requestShutdown: () =>
        client.sendDaemonCommand(
          {
            cmd: "shutdown",
            reason: "gmax-watch-restart",
            from_pid: process.pid,
            from_ppid: process.ppid,
            from_argv: process.argv.slice(0, 4),
            from_parent_cmd: parentCmd,
          },
          { timeoutMs: 10_000 },
        ),
      liveDaemonPidFromFiles: () =>
        client.isDaemonHeartbeatFresh() ? client.readDaemonPid() : null,
      isAlive: client.daemonProcessMayExist,
      spawn: async () => {
        try {
          return (await spawnDaemonProcess()).pid;
        } catch {
          return null;
        }
      },
      sleep: (ms) => new Promise((r) => setTimeout(r, ms)),
      now: () => Date.now(),
    });

    emit(result);
    await gracefulExit(result.ok ? 0 : 1);
  });

watch
  .command("stop")
  .description("Stop watcher for current project")
  .option("--all", "Stop all running watchers")
  .action(async (options: { all?: boolean }) => {
    const { isDaemonRunning, sendDaemonCommand } = await import(
      "../lib/utils/daemon-client"
    );
    let stoppedDaemon = false;
    let daemonPid: number | undefined;

    // Try shutting down daemon first
    if (await isDaemonRunning()) {
      // Capture PID before IPC shutdown so the --all loop below can skip the
      // daemon's own watcher-store entries (it registers itself under every
      // watched project's PID — racing killProcess against the in-flight
      // graceful shutdown is what produced "did not exit after SIGKILL"
      // storms and the orphaned pid/sock/lock files this code path used to
      // leave behind).
      try {
        const pidRaw = await fs.promises.readFile(PATHS.daemonPidFile, "utf-8");
        const parsed = parseInt(pidRaw.trim(), 10);
        if (Number.isFinite(parsed) && parsed > 0) daemonPid = parsed;
      } catch {}
      let parentCmd = "?";
      try {
        const { execSync } = await import("node:child_process");
        parentCmd = execSync(`ps -o command= -p ${process.ppid}`, {
          encoding: "utf8",
        }).trim();
      } catch {}
      await sendDaemonCommand({
        cmd: "shutdown",
        reason: "gmax-watch-stop",
        from_pid: process.pid,
        from_ppid: process.ppid,
        from_argv: process.argv.slice(0, 4),
        from_parent_cmd: parentCmd,
      });
      // Wait for the daemon to actually exit before we start killing watcher
      // entries — many of those entries share the daemon's PID. Poll for up
      // to 10s; shutdown work can take a few seconds on large indexes.
      if (daemonPid) {
        for (let i = 0; i < 100; i++) {
          if (!isProcessRunning(daemonPid)) break;
          await new Promise((r) => setTimeout(r, 100));
        }
      }
      console.log("Daemon stopped.");
      stoppedDaemon = true;
    }

    if (options.all) {
      const watchers = listWatchers();
      const seenPids = new Set<number>();
      let projectStops = 0;
      for (const w of watchers) {
        if (daemonPid && w.pid === daemonPid) continue;
        if (seenPids.has(w.pid)) continue;
        seenPids.add(w.pid);
        const killed = await killProcess(w.pid);
        unregisterWatcher(w.pid);
        projectStops++;
        if (!killed) {
          console.warn(`Warning: PID ${w.pid} did not exit after SIGKILL`);
        }
      }
      if (projectStops > 0) {
        console.log(`Stopped ${projectStops} per-project watcher(s).`);
      } else if (!stoppedDaemon) {
        console.log("No running watchers.");
      }
      await gracefulExit();
      return;
    }

    // Single project stop
    const projectRoot = findProjectRoot(process.cwd()) ?? process.cwd();
    const watcher = getWatcherForProject(projectRoot);

    if (!watcher) {
      if (!stoppedDaemon) {
        console.log("No watcher running for this project.");
      }
      await gracefulExit();
      return;
    }

    const killed = await killProcess(watcher.pid);
    unregisterWatcher(watcher.pid);
    if (killed) {
      console.log(`Stopped watcher (PID: ${watcher.pid})`);
    } else {
      console.warn(`Warning: watcher PID ${watcher.pid} did not exit`);
    }
    await gracefulExit();
  });

async function failWatchCommand(message: string): Promise<void> {
  console.error(message);
  await gracefulExit(1);
}

watch
  .command("pin")
  .description(
    "Keep the daemon watching a project with no session open, across restarts",
  )
  .argument("[dir]", "Project directory (defaults to the current project)")
  .action(async (dir: string | undefined) => {
    const target = path.resolve(dir ?? process.cwd());
    const root = findProjectRoot(target);
    if (privateRootBlocked(target) || privateRootBlocked(root))
      return failWatchCommand(PRIVATE_REFUSAL);
    const project = getProject(root);
    if (!project)
      return failWatchCommand(`Project not registered. Run: gmax add ${root}`);
    if (project.status === "registered")
      return failWatchCommand("Registered without indexing. Run gmax index to start indexing.");
    const { sendDaemonCommand } = await import("../lib/utils/daemon-client");
    const resp = await sendDaemonCommand(
      { cmd: "watch", root, holder: PIN_HOLDER, pinned: true },
      { timeoutMs: 120_000 },
    );
    if (!resp.ok)
      return failWatchCommand(
        `Pin failed: ${resp.error ?? "daemon did not answer"}`,
      );
    if (resp.pinned !== true) {
      // An older daemon took it as a plain lease that lapses in 30 minutes.
      await sendDaemonCommand({ cmd: "unwatch", root, holder: PIN_HOLDER });
      return failWatchCommand(
        "The running daemon does not support pins. Run: gmax watch restart",
      );
    }
    console.log(`Pinned ${root}: the daemon watches it until unpinned.`);
    await gracefulExit();
  });

watch
  .command("unpin")
  .description(
    "Drop a project's pin; it stays watched only while a session holds it",
  )
  .argument("[dir]", "Project directory (defaults to the current project)")
  .action(async (dir: string | undefined) => {
    const root = findProjectRoot(path.resolve(dir ?? process.cwd()));
    if (!getProject(root))
      return failWatchCommand(`Project not registered. Run: gmax add ${root}`);
    const { sendDaemonCommand } = await import("../lib/utils/daemon-client");
    const resp = await sendDaemonCommand({
      cmd: "unwatch",
      root,
      holder: PIN_HOLDER,
    });
    if (!resp.ok)
      return failWatchCommand(
        `Unpin failed: ${resp.error ?? "daemon did not answer"}`,
      );
    console.log(`Unpinned ${root}.`);
    await gracefulExit();
  });
