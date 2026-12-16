import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { Command } from "commander";
import {
  CONFIG,
  DISK_CRITICAL_BYTES,
  DISK_LOW_BYTES,
  describeChunkerGap,
  describeSchemaDimGap,
  FRAGMENT_COMPACT_THRESHOLD,
  MODEL_IDS,
  MODEL_TIERS,
  PATHS,
  schemaDimAgentRow,
  VERSION_PRUNE_THRESHOLD,
} from "../config";
import {
  countLegacyEmbeddingProjects,
  formatLegacyEmbeddingNotice,
  projectEmbeddingStatus,
} from "../lib/index/embedding-status";
import { readGlobalConfig } from "../lib/index/index-config";
import { storeMutationDeniedReason } from "../lib/store/maintenance-policy";
import { daemonStartDeniedReason } from "../lib/utils/autostart";
import {
  formatDoctorOptimize,
  runDoctorOptimize,
} from "../lib/utils/doctor-optimize";
import {
  gpuEmbedModelStatus,
  onnxModelStatus,
  summarizerServerStatus,
  summaryCoverageStatus,
} from "../lib/utils/doctor-status";
import { gracefulExit } from "../lib/utils/exit";
import { isProcessAlive, parseLock, removeLock } from "../lib/utils/lock";
import { isMlxModelCached } from "../lib/utils/mlx-hf-cache";
import { listProjects, removeProject } from "../lib/utils/project-registry";
import { findProjectRoot } from "../lib/utils/project-root";
import { QUERY_EXECUTION_OPTIONS } from "../lib/utils/query-timeout";
import { classifyRoot } from "../lib/utils/root-availability";
import {
  LEASE_DENIED_MESSAGE,
  SOCKET_DENIED_MESSAGE,
} from "../lib/utils/store-access";

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024)
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}

function getDirectorySize(dirPath: string): number {
  let totalSize = 0;
  try {
    const items = fs.readdirSync(dirPath);
    for (const item of items) {
      const itemPath = path.join(dirPath, item);
      const stats = fs.statSync(itemPath);
      if (stats.isDirectory()) {
        totalSize += getDirectorySize(itemPath);
      } else {
        totalSize += stats.size;
      }
    }
  } catch {}
  return totalSize;
}

// --- Claude Code sandbox ---------------------------------------------------
//
// Claude Code's Bash sandbox (the default on macOS) allows writes only under
// the working directory, the added directories, and the session temp dir, and
// blocks every Unix socket unless `sandbox.network.allowUnixSockets` lists it.
// Child processes inherit the profile, so a gmax run from an agent shell hits
// both walls at once: the daemon socket is unreachable *and* the store lease
// mkdir under ~/.gmax is denied, because taking a read lease is a write.
//
// The runtime already answers that with one actionable line (store-access.ts).
// Doctor's job is to say it *before* the user hits it, because the fix lives in
// files gmax does not own and must not edit — hence the check reads the
// settings and prints the snippet, and `--fix` deliberately does nothing here.

type SandboxSymbol = "ok" | "WARN" | "INFO";

interface SandboxScope {
  /** Settings file path. Scopes are ordered lowest precedence first. */
  path: string;
  /** Parsed `sandbox` object, absent when the file carries none. */
  sandbox?: Record<string, unknown>;
  /** The file exists but is not parseable JSON. */
  unreadable?: boolean;
}

export interface SandboxCheckResult {
  symbol: SandboxSymbol;
  /** The text after the symbol on the status line. */
  message: string;
  /** Continuation lines, printed indented under the status line. */
  details: string[];
  /** Tab-delimited row for `--agent`. */
  agentRow: string;
  enabled: boolean;
  socketAllowed: boolean;
  writeAllowed: boolean;
}

export interface SandboxCheckOptions {
  /** Home directory holding `~/.claude` and (by default) `~/.gmax`. */
  home: string;
  /** Project whose `.claude/settings*.json` apply; omitted means user scope only. */
  projectRoot?: string;
  /** Defaults to the real daemon socket. */
  socketPath?: string;
  /** Defaults to the real `~/.gmax`. */
  storeDir?: string;
  /** Defaults to `process.platform`. */
  platform?: NodeJS.Platform;
}

/**
 * The settings files Claude Code merges, lowest precedence first. Project
 * settings override user settings, and `.local.json` overrides its sibling.
 */
function claudeSettingsFiles(home: string, projectRoot?: string): string[] {
  const files = [
    path.join(home, ".claude", "settings.json"),
    path.join(home, ".claude", "settings.local.json"),
  ];
  if (projectRoot) {
    files.push(path.join(projectRoot, ".claude", "settings.json"));
    files.push(path.join(projectRoot, ".claude", "settings.local.json"));
  }
  return files;
}

function asObject(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

function readSandboxScopes(files: string[]): SandboxScope[] {
  const scopes: SandboxScope[] = [];
  for (const file of files) {
    let raw: string;
    try {
      raw = fs.readFileSync(file, "utf8");
    } catch {
      continue; // absent (or unreadable) — that scope simply contributes nothing
    }
    try {
      const sandbox = asObject(asObject(JSON.parse(raw))?.sandbox);
      scopes.push({ path: file, sandbox });
    } catch {
      scopes.push({ path: file, unreadable: true });
    }
  }
  return scopes;
}

/** Matches a leading `$HOME` or `${HOME}`, whole segment only. */
const HOME_VAR = /^\$\{?HOME\}?(?=$|\/)/;

/** Expand `~`/`$HOME` and resolve relative entries against the project dir. */
function expandSettingsPath(entry: string, home: string, base: string): string {
  let p = entry.trim();
  if (p === "~") p = home;
  else if (p.startsWith("~/")) p = path.join(home, p.slice(2));
  // Function replacement: a `$` inside the home path must not be read as a
  // capture reference.
  else p = p.replace(HOME_VAR, () => home);
  return path.isAbsolute(p) ? path.normalize(p) : path.resolve(base, p);
}

function globToRegExp(pattern: string): RegExp {
  let out = "";
  for (let i = 0; i < pattern.length; i++) {
    const ch = pattern[i];
    if (ch === "*") {
      if (pattern[i + 1] === "*") {
        out += ".*";
        i++;
      } else {
        out += "[^/]*";
      }
      continue;
    }
    out += ch.replace(/[.+?^${}()|[\]\\]/g, "\\$&");
  }
  return new RegExp(`^${out}$`);
}

/** `~/.gmax/**` and `~/.gmax/*` both stand for the directory itself. */
function stripGlobSuffix(p: string): string {
  return p.replace(/\/(?:\*\*\/\*|\*\*|\*)$/, "");
}

/** An allow entry covers a target when it is the target or contains it. */
function coversPath(entry: string, target: string): boolean {
  const normalized = entry.replace(/\/+$/, "");
  return target === normalized || target.startsWith(`${normalized}/`);
}

function entryAllows(
  entry: unknown,
  target: string,
  home: string,
  base: string,
): boolean {
  if (typeof entry !== "string" || entry.trim() === "") return false;
  const expanded = expandSettingsPath(entry, home, base);
  if (expanded.includes("*")) {
    if (globToRegExp(expanded).test(target)) return true;
    return coversPath(stripGlobSuffix(expanded), target);
  }
  return coversPath(expanded, target);
}

interface EffectiveSandbox {
  present: boolean;
  enabled: boolean;
  allowAllUnixSockets: boolean;
  allowUnixSockets: unknown[];
  allowWrite: unknown[];
  /** Highest-precedence file carrying a `sandbox` block. */
  source?: string;
}

/**
 * Collapse the scopes into what Claude Code would actually apply: the
 * highest-precedence definition of each leaf key wins. Union-ing the arrays
 * instead would report a socket as allowed when a project override had in fact
 * replaced the user-level list — a false OK, which is the worse failure here.
 */
function effectiveSandbox(scopes: SandboxScope[]): EffectiveSandbox {
  const eff: EffectiveSandbox = {
    present: false,
    enabled: true,
    allowAllUnixSockets: false,
    allowUnixSockets: [],
    allowWrite: [],
  };
  for (const scope of scopes) {
    const sandbox = scope.sandbox;
    if (!sandbox) continue;
    eff.present = true;
    eff.source = scope.path;
    // A `sandbox` block with no `enabled` key is on: the key only exists to
    // turn it off, and the default flipped to on for macOS Bash.
    if (typeof sandbox.enabled === "boolean") eff.enabled = sandbox.enabled;
    const network = asObject(sandbox.network);
    if (network) {
      if (typeof network.allowAllUnixSockets === "boolean")
        eff.allowAllUnixSockets = network.allowAllUnixSockets;
      if (Array.isArray(network.allowUnixSockets))
        eff.allowUnixSockets = network.allowUnixSockets;
    }
    const filesystem = asObject(sandbox.filesystem);
    if (filesystem && Array.isArray(filesystem.allowWrite))
      eff.allowWrite = filesystem.allowWrite;
  }
  return eff;
}

function tildify(p: string, home: string): string {
  return p === home || p.startsWith(`${home}/`)
    ? `~${p.slice(home.length)}`
    : p;
}

/**
 * Report whether a sandboxed Claude Code shell can reach the gmax store.
 *
 * Returns null when the machine has no Claude Code settings at all — gmax has
 * nothing to say about a sandbox that is not configured anywhere.
 */
export function checkClaudeSandbox(
  opts: SandboxCheckOptions,
): SandboxCheckResult | null {
  const home = opts.home;
  const socketPath = opts.socketPath ?? PATHS.daemonSocket;
  const storeDir = opts.storeDir ?? PATHS.globalRoot;
  const base = opts.projectRoot ?? home;
  const platform = opts.platform ?? process.platform;

  const scopes = readSandboxScopes(claudeSettingsFiles(home, opts.projectRoot));
  if (scopes.length === 0) return null;

  const unreadable = scopes.filter((s) => s.unreadable).map((s) => s.path);
  const eff = effectiveSandbox(scopes);
  const parseNote =
    unreadable.length > 0
      ? [
          `could not parse ${unreadable.map((p) => tildify(p, home)).join(", ")} — checked the remaining scopes only`,
        ]
      : [];

  if (!eff.present || !eff.enabled) {
    // Nothing under ~/.gmax is at risk, so there is nothing to prescribe. Say
    // so rather than staying silent: "not enabled" is the answer to the
    // question anyone reaching for this check is actually asking.
    if (!eff.present && unreadable.length > 0) {
      return {
        symbol: "INFO",
        message: `Claude Code sandbox: ${parseNote[0]}`,
        details: [],
        agentRow: ["claude_sandbox", "enabled=unknown"].join("\t"),
        enabled: false,
        socketAllowed: true,
        writeAllowed: true,
      };
    }
    return {
      symbol: "ok",
      message: eff.present
        ? "Claude Code sandbox: disabled in settings"
        : "Claude Code sandbox: not enabled",
      details: parseNote,
      agentRow: ["claude_sandbox", "enabled=false"].join("\t"),
      enabled: false,
      socketAllowed: true,
      writeAllowed: true,
    };
  }

  const socketAllowed =
    eff.allowAllUnixSockets ||
    eff.allowUnixSockets.some((e) => entryAllows(e, socketPath, home, base));
  const writeAllowed = eff.allowWrite.some((e) =>
    entryAllows(e, storeDir, home, base),
  );

  const agentRow = [
    "claude_sandbox",
    "enabled=true",
    `socket=${socketAllowed ? (eff.allowAllUnixSockets ? "all" : "allowed") : "blocked"}`,
    `write=${writeAllowed ? "allowed" : "blocked"}`,
    `source=${eff.source ?? "none"}`,
  ].join("\t");

  if (socketAllowed && writeAllowed) {
    return {
      symbol: "ok",
      message: `Claude Code sandbox: enabled; daemon socket ${eff.allowAllUnixSockets ? "reachable (all Unix sockets allowed)" : "allowed"} and ${tildify(storeDir, home)} writable`,
      details: parseNote,
      agentRow,
      enabled: true,
      socketAllowed,
      writeAllowed,
    };
  }

  const blocked = [
    socketAllowed ? null : "the daemon socket",
    writeAllowed ? null : `writes to ${tildify(storeDir, home)}`,
  ].filter(Boolean);

  const details: string[] = [...parseNote];
  if (!socketAllowed) {
    details.push(SOCKET_DENIED_MESSAGE);
    if (platform === "linux") {
      details.push(
        'on Linux the per-socket list does not exist — use "allowAllUnixSockets": true',
      );
    }
  }
  if (!writeAllowed) {
    details.push(LEASE_DENIED_MESSAGE);
    details.push(
      "the write allowance only matters with no daemon running; with one up every read command goes over the socket",
    );
  }

  // The snippet is the point of the WARN: the fix is one or two keys in a file
  // gmax must not touch, so print exactly what to paste, carrying only the keys
  // that are actually missing.
  const snippetKeys: string[] = [];
  if (!socketAllowed) {
    snippetKeys.push(
      platform === "linux"
        ? '  "network": { "allowAllUnixSockets": true }'
        : '  "network": { "allowUnixSockets": ["~/.gmax/daemon.sock"] }',
    );
  }
  if (!writeAllowed) {
    snippetKeys.push('  "filesystem": { "allowWrite": ["~/.gmax"] }');
  }
  const target = eff.source ?? path.join(home, ".claude", "settings.json");
  details.push(
    `add to ${tildify(target, home)} (gmax doctor --fix never edits Claude Code settings):`,
  );
  details.push('"sandbox": {');
  snippetKeys.forEach((line, i) => {
    details.push(i < snippetKeys.length - 1 ? `${line},` : line);
  });
  details.push("}");

  return {
    symbol: "WARN",
    message: `Claude Code sandbox: enabled, but ${blocked.join(" and ")} ${blocked.length > 1 ? "are" : "is"} blocked`,
    details,
    agentRow,
    enabled: true,
    socketAllowed,
    writeAllowed,
  };
}

export const doctor = new Command("doctor")
  .description("Check installation health, models, and index status")
  .option(
    "--fix",
    "Auto-fix detected issues (compact, prune, remove stale locks)",
    false,
  )
  .option("--agent", "Compact output for AI agents", false)
  .option(
    "--torn-store",
    "Check the store for commits a power loss left empty (with --fix: roll back to the newest whole version)",
    false,
  )
  .action(async (opts) => {
    if (opts.tornStore) {
      const { runTornStoreDoctor } = await import("./doctor-torn-store");
      process.exitCode = await runTornStoreDoctor({
        fix: opts.fix,
        agent: opts.agent,
      });
      return;
    }
    if (opts.fix) {
      const denied = storeMutationDeniedReason();
      if (denied !== null) {
        console.error(
          `gmax doctor --fix refused: ${denied}; preserving containment`,
        );
        process.exitCode = 2;
        return;
      }
    }
    if (!opts.agent) console.log("gmax Doctor\n");

    // Metadata-only diagnostics while paused: never open a second native
    // reader or scan the retained corpus on a pressured host.
    const { sendDaemonCommand } = await import("../lib/utils/daemon-client");
    const daemonStatus = await sendDaemonCommand({ cmd: "status" });
    const service = daemonStatus.service as
      | { mode?: string; reason?: string }
      | undefined;
    if (daemonStatus.ok && service?.mode === "paused") {
      const reason = String(
        service.reason ?? "read-only service requested",
      ).replace(/[\r\n\t]/g, " ");
      console.log(
        opts.agent
          ? `daemon_service\tmode=paused\treads=bounded\treason=${reason}`
          : `WARN  Daemon available for bounded reads; indexing and embeddings paused: ${reason}`,
      );
      console.log(
        opts.agent
          ? "index_diagnostics\tskipped=paused_service"
          : "INFO  Native index diagnostics skipped while heavy work is paused",
      );
      process.exitCode = 2;
      return;
    }

    const startupBlockedReason = daemonStartDeniedReason();
    if (startupBlockedReason !== null) {
      const reason = startupBlockedReason.replace(/[\r\n\t]/g, " ");
      console.log(
        opts.agent
          ? `daemon_startup\tblocked=true\treason=${reason}`
          : `FAIL  Daemon startup blocked: ${reason}`,
      );
      // Inspect the retained index, but do not report a healthy installation
      // while the persistent host stop or autostart quarantine prevents use.
      process.exitCode = 2;
    }

    const root = PATHS.globalRoot;
    const models = PATHS.models;
    const grammars = PATHS.grammars;

    if (!opts.agent) {
      const checkDir = (name: string, p: string) => {
        const exists = fs.existsSync(p);
        const symbol = exists ? "ok" : "MISSING";
        console.log(`${symbol}  ${name}: ${p}`);
      };
      checkDir("Root", root);
      checkDir("Models", models);
      checkDir("Grammars", grammars);
    }

    const globalConfig = readGlobalConfig();
    const tier = MODEL_TIERS[globalConfig.modelTier] ?? MODEL_TIERS.small;
    if (!MODEL_TIERS[globalConfig.modelTier]) {
      console.log(
        `WARN  Unknown model tier '${globalConfig.modelTier}', falling back to 'small'`,
      );
    }
    const embedModel =
      globalConfig.embedMode === "gpu"
        ? (globalConfig.mlxModel ?? tier.mlxModel)
        : tier.onnxModel;

    if (!opts.agent) {
      console.log(
        `\nEmbed mode: ${globalConfig.embedMode} | Model tier: ${globalConfig.modelTier} (${tier.vectorDim}d)`,
      );
      console.log(`Embed model: ${embedModel}`);
      console.log(`ColBERT model: ${MODEL_IDS.colbert}`);

      // Probe the MLX embed server once, up front: the gpu-mode embed model
      // status is derived from it (the server, not the ONNX models dir, is the
      // source of truth in gpu mode). Reused below for the "MLX Embed" line.
      let embedUp = false;
      let embedError = "";
      try {
        const res = await fetch("http://127.0.0.1:8100/health");
        const health = (await res.json()) as {
          status?: unknown;
          model?: unknown;
        };
        embedUp =
          res.ok && health.status === "ok" && health.model === embedModel;
        if (res.ok && health.model !== embedModel) {
          embedError = `wrong model ${String(health.model)}; expected ${embedModel}`;
        } else if (res.ok && health.status !== "ok") {
          embedError = "invalid health response";
        }
      } catch (err: any) {
        embedError =
          err.code === "ECONNREFUSED"
            ? "connection refused"
            : err.message || String(err);
      }

      // Embed model availability. In gpu mode the model is served by MLX from
      // the pinned HF cache (~/.gmax/hf), never the ONNX models dir — report
      // from the live server / HF cache. In cpu mode it's an ONNX model in
      // ~/.gmax/models. ColBERT is always ONNX in-worker regardless of mode.
      const onnxExists = (id: string) =>
        fs.existsSync(path.join(models, ...id.split("/")));
      const embedStatus =
        globalConfig.embedMode === "gpu"
          ? gpuEmbedModelStatus(
              embedModel,
              { up: embedUp },
              isMlxModelCached(embedModel),
            )
          : onnxModelStatus(embedModel, onnxExists(embedModel));
      const colbertStatus = onnxModelStatus(
        MODEL_IDS.colbert,
        onnxExists(MODEL_IDS.colbert),
      );
      for (const s of [embedStatus, colbertStatus]) {
        console.log(`${s.symbol}  ${s.message}`);
      }

      console.log(`\nLocal Project: ${process.cwd()}`);
      const projectRoot = findProjectRoot(process.cwd());
      if (projectRoot) {
        console.log(`ok  Project root: ${projectRoot}`);
        console.log(`    Centralized index at: ~/.gmax/lancedb/`);
      } else {
        console.log(
          `INFO  No index found in current directory (run 'gmax index' to create one)`,
        );
      }

      // MLX embed server (probed once above).
      console.log(
        `${embedUp ? "ok" : "WARN"}  MLX Embed: ${embedUp ? "running (port 8100)" : `not running${embedError ? ` (${embedError})` : ""}`}`,
      );

      if (embedUp) {
        try {
          const start = Date.now();
          const embedRes = await fetch("http://127.0.0.1:8100/embed", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ texts: ["gmax health check"] }),
          });
          const embedData = await embedRes.json();
          const dim = embedData?.vectors?.[0]?.length ?? 0;
          const ms = Date.now() - start;
          const expectedDim = tier.vectorDim || 384;
          if (dim === expectedDim) {
            console.log(`ok  Embedding: working (${dim}d, ${ms}ms)`);
          } else {
            console.log(
              `FAIL  Embedding: wrong dimensions (got ${dim}, expected ${expectedDim})`,
            );
          }
        } catch (err: any) {
          console.log(`FAIL  Embedding: test failed (${err.message || err})`);
        }
      }

      // Check summarizer server. Down is INFO, not WARN — opt-in, respawns on
      // demand, idles out after 10min (see summarizerServerStatus).
      const summarizerUp = await fetch("http://127.0.0.1:8101/health")
        .then((r) => r.ok)
        .catch(() => false);
      const summarizerStatus = summarizerServerStatus(summarizerUp);
      console.log(`${summarizerStatus.symbol}  ${summarizerStatus.message}`);
    }

    // --- Claude Code sandbox ---
    // Runs in both modes: an agent reading `--agent` output is exactly the
    // caller most likely to be inside the sandbox this check is about.
    const sandbox = checkClaudeSandbox({
      home: os.homedir(),
      projectRoot: findProjectRoot(process.cwd()) ?? process.cwd(),
    });
    if (sandbox) {
      if (opts.agent) {
        console.log(sandbox.agentRow);
      } else {
        console.log(`${sandbox.symbol}  ${sandbox.message}`);
        for (const line of sandbox.details) console.log(`       ${line}`);
      }
    }

    // --- Index Health ---
    let needsOptimize = false;
    let staleLock = false;
    const orphanedProjects: string[] = [];
    const unavailableProjects: string[] = [];

    try {
      const { VectorDB, findStaleLanceTempFiles, sweepStaleLanceTempFiles } =
        await import("../lib/store/vector-db");
      const db = new VectorDB(PATHS.lancedbDir);
      const table = await db.ensureTable();
      const totalChunks = await table.countRows();

      // Physical schema-width check: the shared `chunks` table is fixed-width at
      // creation, so a tier/dim change strands it at the old width and every
      // write throws. This is independent of the per-project registry drift
      // checked below — the table can match the registry yet still be physically
      // stranded — so we surface it as its own line.
      const physicalDim = await db.getSchemaVectorDim();
      const schemaGap = describeSchemaDimGap(
        physicalDim,
        globalConfig.vectorDim,
      );

      // Summary coverage (existing check)
      if (!opts.agent && totalChunks > 0) {
        const withSummary = (
          await table
            .query()
            .where("length(summary) > 5")
            .select(["id"])
            .toArray(QUERY_EXECUTION_OPTIONS)
        ).length;
        const coverage = summaryCoverageStatus(withSummary, totalChunks);
        console.log(`${coverage.symbol}  ${coverage.message}`);
      } else if (!opts.agent && totalChunks === 0) {
        console.log("INFO  No indexed chunks yet");
      }

      // Index health checks
      const tableStats = await table.stats();
      const diskSize = getDirectorySize(PATHS.lancedbDir);
      const logicalSize = tableStats.totalBytes;
      const { numFragments, numSmallFragments } = tableStats.fragmentStats;
      const versions = await table.listVersions();
      const indices = await table.listIndices();
      const vectorIndex = indices.find(
        (index) =>
          index.name === "vector_idx" || index.columns.includes("vector"),
      );
      const vectorIndexStats = vectorIndex
        ? await table.indexStats(vectorIndex.name).catch(() => undefined)
        : undefined;

      // Lock status
      const lockPath = path.join(PATHS.globalRoot, "LOCK");
      let lockStatus = "none";
      if (fs.existsSync(lockPath)) {
        const { pid, startedAt } = parseLock(lockPath);
        const alive = isProcessAlive(pid);
        if (alive) {
          lockStatus = `active (PID ${pid})`;
        } else {
          lockStatus = `stale (PID ${pid}${startedAt ? ` @ ${startedAt}` : ""})`;
          staleLock = true;
        }
      }

      // Daemon status
      const { isDaemonRunning } = await import("../lib/utils/daemon-client");
      const daemonUp = await isDaemonRunning();

      // Project registry health.
      //
      // A root can be unreadable for two very different reasons, and only one of
      // them is the project's fault. An unplugged external drive or a downed
      // network share leaves the project perfectly intact — deregistering it
      // would strand its vectors in the shared table with no owning project and
      // would not come back when the volume returns. Only a root whose volume is
      // mounted, and whose directory is still gone, is actually orphaned.
      const projects = listProjects();
      for (const p of projects) {
        const availability = classifyRoot(p.root);
        if (availability === "missing") orphanedProjects.push(p.root);
        else if (availability === "unavailable")
          unavailableProjects.push(p.root);
      }

      // Compute warning flags
      //
      // Abandoned `.tmp*` scratch files are disk that optimize provably cannot
      // reclaim (no manifest entry, so `deleteUnverified` will not touch them).
      // They get their own remediation — a sweep — and are excluded from the
      // ratio that decides whether to run a whole-table optimize, because
      // counting them there prescribes a slow rewrite for bytes it cannot free.
      const staleTempFiles = findStaleLanceTempFiles(PATHS.lancedbDir);
      const staleTempBytes = staleTempFiles.reduce((n, f) => n + f.size, 0);
      const reclaimableDiskSize = Math.max(0, diskSize - staleTempBytes);
      const bloatRatio =
        logicalSize > 0 ? reclaimableDiskSize / logicalSize : 0;
      if (bloatRatio > 2.0) needsOptimize = true;
      // Track the compactor's own threshold. Warning (and worse, --fix forcing a
      // full optimize) at a lower count than the compactor uses would re-trigger
      // the whole-table rewrite that raising the threshold exists to avoid.
      if (numSmallFragments > FRAGMENT_COMPACT_THRESHOLD) needsOptimize = true;
      if (versions.length > VERSION_PRUNE_THRESHOLD) needsOptimize = true;

      // Disk space check
      let availBytes = 0;
      let diskLevel = "ok";
      try {
        const diskStats = fs.statfsSync(PATHS.lancedbDir);
        availBytes = diskStats.bavail * diskStats.bsize;
        diskLevel =
          availBytes < DISK_CRITICAL_BYTES
            ? "CRITICAL"
            : availBytes < DISK_LOW_BYTES
              ? "LOW"
              : "ok";
      } catch {}

      // A stamped chunker version behind the current one migrates in place
      // (embedding state `migrating`); only an unstamped index needs a reindex.
      const migratingProjects = projects.filter(
        (p) =>
          p.status === "indexed" &&
          projectEmbeddingStatus(p, globalConfig).state === "migrating",
      );
      const staleChunkerProjects = projects.filter(
        (p) =>
          p.status === "indexed" &&
          (p.chunkerVersion ?? 1) < CONFIG.CHUNKER_VERSION &&
          !migratingProjects.includes(p),
      );
      const migrationProgress = new Map<
        string,
        { filesDone: number | null; filesLeft: number | null }
      >();
      if (daemonUp && migratingProjects.length > 0) {
        try {
          const { sendDaemonCommand } = await import(
            "../lib/utils/daemon-client"
          );
          const ping = await sendDaemonCommand({ cmd: "ping" });
          const entries = Array.isArray(ping.embeddingMigrations)
            ? (ping.embeddingMigrations as Array<{
                root: string;
                filesDone: number | null;
                filesLeft: number | null;
              }>)
            : [];
          for (const entry of entries) migrationProgress.set(entry.root, entry);
        } catch {}
      }
      const migrationCounts = (root: string) => {
        const progress = migrationProgress.get(root);
        return progress && progress.filesDone !== null
          ? { done: progress.filesDone, left: progress.filesLeft }
          : null;
      };

      const staleEmbeddingProjects = projects.filter(
        (p) =>
          p.status === "indexed" &&
          projectEmbeddingStatus(p, globalConfig).state === "stale",
      );
      const legacyEmbeddingCount = countLegacyEmbeddingProjects(
        projects,
        globalConfig,
      );

      if (opts.agent) {
        const fields = [
          "index_health",
          `rows=${totalChunks}`,
          `logical=${formatSize(logicalSize)}`,
          `disk=${formatSize(diskSize)}`,
          `free=${formatSize(availBytes)}`,
          `disk_pressure=${diskLevel}`,
          `fragments=${numFragments}`,
          `small=${numSmallFragments}`,
          `versions=${versions.length}`,
          `lock=${lockStatus.split(" ")[0]}`,
          `daemon=${daemonUp ? "running" : "stopped"}`,
          `orphaned=${orphanedProjects.length}`,
          `offline=${unavailableProjects.length}`,
          `stale_temp=${staleTempFiles.length}`,
          `stale_temp_bytes=${staleTempBytes}`,
          `stale_chunker=${staleChunkerProjects.length}`,
          `migrating_embedding=${migratingProjects.length}`,
          `stale_embedding=${staleEmbeddingProjects.length}`,
          `legacy_embedding=${legacyEmbeddingCount}`,
          `schema_dim=${physicalDim ?? "none"}`,
          `schema_dim_ok=${schemaGap ? "false" : "true"}`,
          `ann_index=${vectorIndex ? "present" : "absent"}`,
          `ann_indexed=${vectorIndexStats?.numIndexedRows ?? 0}`,
          `ann_unindexed=${vectorIndexStats?.numUnindexedRows ?? 0}`,
          `ann_metric=${vectorIndexStats?.distanceType ?? "none"}`,
        ];
        console.log(fields.join("\t"));
        if (schemaGap) {
          console.log(schemaDimAgentRow(schemaGap));
        }
        for (const p of staleChunkerProjects) {
          const gap = describeChunkerGap(p.chunkerVersion);
          if (!gap) continue;
          console.log(
            [
              "stale_chunker_project",
              `name=${p.name || path.basename(p.root)}`,
              `indexed_v=${gap.fromVersion}`,
              `current_v=${gap.toVersion}`,
              `severity=${gap.severity}`,
              `note=${gap.notes.join("; ")}`,
              `fix=gmax index --reset (in ${p.root})`,
            ].join("\t"),
          );
        }
        for (const p of migratingProjects) {
          const counts = migrationCounts(p.root);
          console.log(
            [
              "migrating_embedding_project",
              `name=${p.name || path.basename(p.root)}`,
              `files_done=${counts?.done ?? "unknown"}`,
              `files_left=${counts?.left ?? "unknown"}`,
              "search=partial",
              "fix=none (the daemon re-embeds each file while the project is watched)",
            ].join("\t"),
          );
        }
        for (const p of staleEmbeddingProjects) {
          const identity = projectEmbeddingStatus(p, globalConfig);
          if (!identity.built) continue;
          console.log(
            [
              "stale_embedding_project",
              `name=${p.name || path.basename(p.root)}`,
              `indexed_model=${identity.built.tier}`,
              `current_model=${identity.configured.tier}`,
              `indexed_dim=${identity.built.vectorDim}`,
              `current_dim=${identity.configured.vectorDim}`,
              `indexed_fingerprint=${identity.built.fingerprint}`,
              `current_fingerprint=${identity.configured.fingerprint}`,
              "severity=breaking",
              "fix=gmax repair --rebuild",
            ].join("\t"),
          );
        }
        const legacyNotice = formatLegacyEmbeddingNotice(legacyEmbeddingCount, {
          agent: true,
        });
        if (legacyNotice) console.log(legacyNotice);
      } else {
        console.log("\nIndex Health\n");

        // Physical schema width mismatch remains fail-closed until the user
        // explicitly runs the guarded whole-corpus rebuild.
        if (schemaGap) {
          console.log(
            `FAIL  Schema: vector table is ${schemaGap.tableDim}d, config expects ${schemaGap.configDim}d`,
          );
          console.log(
            "       run 'gmax repair --rebuild' to rebuild the whole corpus",
          );
        } else if (physicalDim) {
          console.log(`ok  Schema: vector table is ${physicalDim}d`);
        }

        if (vectorIndexStats) {
          console.log(
            `ok  ANN: ${vectorIndexStats.numIndexedRows.toLocaleString()} indexed, ${vectorIndexStats.numUnindexedRows.toLocaleString()} unindexed, metric=${vectorIndexStats.distanceType ?? "unknown"}`,
          );
        } else {
          console.log("INFO  ANN: vector index not built (set GMAX_ANN=1)");
        }

        // Disk space
        if (diskLevel !== "ok") {
          console.log(
            `WARN  Disk: ${formatSize(availBytes)} available (${diskLevel})`,
          );
        } else {
          console.log(`ok  Disk: ${formatSize(availBytes)} available`);
        }

        // Storage
        const storageLine = `${totalChunks.toLocaleString()} rows, ${formatSize(logicalSize)} logical, ${formatSize(diskSize)} disk`;
        if (bloatRatio > 2.0) {
          console.log(
            `WARN  Storage: ${storageLine} (${bloatRatio.toFixed(1)}x — orphaned files)`,
          );
        } else {
          console.log(`ok  Storage: ${storageLine}`);
        }
        if (staleTempFiles.length > 0) {
          console.log(
            `WARN  Abandoned temp files: ${staleTempFiles.length} (${formatSize(staleTempBytes)}) — leftover from interrupted compaction, run with --fix`,
          );
        }

        // Fragments
        if (numSmallFragments > FRAGMENT_COMPACT_THRESHOLD) {
          console.log(
            `WARN  Fragments: ${numFragments} total, ${numSmallFragments} small — needs compaction`,
          );
        } else {
          console.log(
            `ok  Fragments: ${numFragments} total, ${numSmallFragments} small`,
          );
        }

        // Versions
        if (versions.length > VERSION_PRUNE_THRESHOLD) {
          console.log(
            `WARN  Versions: ${versions.length} — pruning recommended`,
          );
        } else {
          console.log(`ok  Versions: ${versions.length}`);
        }

        // Lock
        if (staleLock) {
          console.log(`WARN  Lock: ${lockStatus}`);
        } else if (lockStatus === "none") {
          console.log("ok  Lock: none");
        } else {
          console.log(`ok  Lock: ${lockStatus}`);
        }

        // Daemon
        console.log(
          `${daemonUp ? "ok" : "INFO"}  Daemon: ${daemonUp ? "running" : "not running"}`,
        );

        // Index built by an older chunker — graph metadata fixes need a reindex.
        // Severity (and the WARN/INFO label) is driven by CHUNKER_VERSION_HISTORY:
        // a breaking gap means stale metadata is wrong, an additive gap only
        // means newer edges are missing.
        if (staleChunkerProjects.length > 0) {
          const anyBreaking = staleChunkerProjects.some(
            (p) =>
              describeChunkerGap(p.chunkerVersion)?.severity === "breaking",
          );
          console.log(
            `${anyBreaking ? "WARN" : "INFO"}  Stale chunker: ${staleChunkerProjects.length} project(s) indexed before chunker v${CONFIG.CHUNKER_VERSION} — run 'gmax doctor --fix' to reindex`,
          );
          for (const p of staleChunkerProjects) {
            const gap = describeChunkerGap(p.chunkerVersion);
            if (!gap) continue;
            console.log(
              `       - ${p.name || path.basename(p.root)} (v${gap.fromVersion}→v${gap.toVersion}, ${gap.severity}): ${gap.notes.join(" ")}`,
            );
            console.log(`         run 'gmax index --reset' in ${p.root}`);
          }
        }

        if (migratingProjects.length > 0) {
          console.log(
            `INFO  Migrating embedding: ${migratingProjects.length} project(s) moving to a new embedding generation in place; search stays up and is flagged partial until each finishes`,
          );
          for (const p of migratingProjects) {
            const counts = migrationCounts(p.root);
            console.log(
              `       - ${p.name || path.basename(p.root)}: ${counts ? `${counts.done} files done, ${counts.left} left` : daemonUp ? "counting files" : "resumes when the daemon watches it"}`,
            );
          }
        }

        if (staleEmbeddingProjects.length > 0) {
          console.log(
            `WARN  Stale embedding: ${staleEmbeddingProjects.length} project(s) use a different embedding generation — run 'gmax repair --rebuild'`,
          );
          staleEmbeddingProjects.forEach((p) => {
            const identity = projectEmbeddingStatus(p, globalConfig);
            if (!identity.built) return;
            console.log(
              `       - ${p.name || path.basename(p.root)} (${identity.built.tier} ${identity.built.vectorDim}d → ${identity.configured.tier} ${identity.configured.vectorDim}d, breaking)`,
            );
          });
        }

        const legacyNotice = formatLegacyEmbeddingNotice(legacyEmbeddingCount);
        if (legacyNotice) console.log(legacyNotice);

        // Projects
        if (unavailableProjects.length > 0) {
          console.log(
            `INFO  Offline projects: ${unavailableProjects.length} (volume not mounted — kept, reconnect to resume)`,
          );
          for (const up of unavailableProjects) {
            console.log(`       - ${up}`);
          }
        }
        if (orphanedProjects.length > 0) {
          console.log(
            `WARN  Orphaned projects: ${orphanedProjects.length} (directories no longer exist)`,
          );
          for (const op of orphanedProjects) {
            console.log(`       - ${op}`);
          }
        } else if (projects.length > 0 && unavailableProjects.length === 0) {
          console.log(
            `ok  Projects: ${projects.length} registered, all directories exist`,
          );
        }

        // Cache Coherence
        if (projects.length > 0) {
          console.log("\nCache Coherence\n");
          try {
            const { reconcileMetaEntry } = await import(
              "../lib/index/cache-coherence"
            );
            const { MetaCache } = await import("../lib/store/meta-cache");
            const mc = new MetaCache(PATHS.lmdbPath);

            try {
              for (const project of projects.filter(
                (p) => p.status === "indexed",
              )) {
                const prefix = project.root.endsWith("/")
                  ? project.root
                  : `${project.root}/`;
                const cachedPaths = await mc.getKeysWithPrefix(prefix);
                const vectorPaths = await db.getDistinctPathsForPrefix(prefix);
                let pending = 0;
                let legacy = 0;
                for (const cachedPath of cachedPaths) {
                  const reconciliation = reconcileMetaEntry(
                    cachedPath,
                    mc.get(cachedPath),
                    vectorPaths.has(cachedPath),
                    // An in-place migration is reported under Embedding, not here.
                    null,
                  );
                  if (reconciliation.action === "reprocess") pending++;
                  else if (reconciliation.action === "stamp") legacy++;
                }
                for (const vectorPath of vectorPaths) {
                  if (!cachedPaths.has(vectorPath)) pending++;
                }
                if (cachedPaths.size > 0 || vectorPaths.size > 0) {
                  const status = pending === 0 ? "ok" : "WARN";
                  console.log(
                    `${status}  ${project.name || path.basename(project.root)}: ${vectorPaths.size} vector-backed / ${cachedPaths.size} cached; ${pending} pending reconciliation, ${legacy} legacy metadata`,
                  );
                }
              }
            } finally {
              await mc.close();
            }
          } catch {}
        }
      }

      // --fix auto-remediation
      if (opts.fix) {
        if (!opts.agent) console.log("\nAuto-fix\n");

        let fixed = 0;

        if (staleLock) {
          await removeLock(lockPath);
          if (!opts.agent) console.log("ok  Removed stale lock");
          fixed++;
        }

        // Sweep before optimize: these bytes are unreachable by optimize, and
        // clearing them first means any bloat still visible afterwards is real.
        // Unlike optimize this needs no single-writer routing — the age gate in
        // findStaleLanceTempFiles already excludes anything a writer could hold.
        if (staleTempFiles.length > 0) {
          const swept = sweepStaleLanceTempFiles(PATHS.lancedbDir);
          if (!opts.agent)
            console.log(
              `ok  Removed ${swept.filesRemoved} abandoned temp file(s), freed ${formatSize(swept.bytesFreed)}`,
            );
          fixed++;
        }

        if (needsOptimize) {
          if (!opts.agent)
            console.log("...  Running optimize (compact + prune)...");
          // Prefer the daemon. Lance's optimize deletes unverified files, which
          // is only safe with a single writer on the store — optimizing here
          // while the daemon compacts made this command a second writer. With a
          // daemon up it owns compaction; without one we are the sole process
          // and can do it in-process safely.
          const { sendDaemonCommand } = await import(
            "../lib/utils/daemon-client"
          );
          // Release the diagnostic reader before the daemon prunes old files.
          await db.close();
          const report = await runDoctorOptimize(
            () =>
              sendDaemonCommand(
                { cmd: "optimize" },
                { timeoutMs: 10 * 60 * 1000 },
              ),
            async () => {
              const repairDb = new VectorDB(PATHS.lancedbDir);
              try {
                return await repairDb.optimize();
              } finally {
                await repairDb.close();
              }
            },
          );
          console.log(formatDoctorOptimize(report, opts.agent));
          if (report.status === "completed") fixed++;
          else process.exitCode = 1;
        }

        // Only roots whose volume is mounted and whose directory is still gone
        // reach this list — projects on an unplugged drive are classified
        // `unavailable` and never enter it, so --fix cannot deregister them.
        if (orphanedProjects.length > 0) {
          for (const op of orphanedProjects) {
            removeProject(op);
          }
          if (!opts.agent)
            console.log(
              `ok  Removed ${orphanedProjects.length} orphaned project(s) from registry`,
            );
          fixed++;
        }

        // Reindex projects whose index predates the current chunker. This is a
        // full `--reset` reindex per project (routed through the daemon), so it
        // can be slow on large repos — unlike the cheap fixes above.
        if (staleChunkerProjects.length > 0) {
          const { ensureDaemonRunning, sendStreamingCommand } = await import(
            "../lib/utils/daemon-client"
          );
          if (!(await ensureDaemonRunning())) {
            const { daemonBypassNotice } = await import(
              "../lib/utils/autostart"
            );
            const bypassed = daemonBypassNotice();
            if (!opts.agent)
              console.log(
                bypassed
                  ? `WARN  Stale chunker: ${bypassed}; run 'gmax index --reset' per project`
                  : "WARN  Stale chunker: daemon not running — start it (gmax watch --daemon -b) or run 'gmax index --reset' per project",
              );
          } else {
            for (const p of staleChunkerProjects) {
              const name = p.name || path.basename(p.root);
              if (!opts.agent)
                console.log(`...  Reindexing ${name} (--reset)...`);
              const done = await sendStreamingCommand(
                { cmd: "index", root: p.root, reset: true },
                () => {},
              ).catch((e) => ({ ok: false, error: String(e) }) as const);
              if (
                done.ok &&
                (!("degraded" in done) || done.degraded !== true)
              ) {
                const chunks = (done.indexed as number) ?? 0;
                if (opts.agent) {
                  console.log(
                    `stale_chunker_reindexed\tname=${name}\tchunks=${chunks}`,
                  );
                } else {
                  console.log(`ok  ${name} reindexed (${chunks} chunks)`);
                }
                fixed++;
              } else if (!opts.agent) {
                const degraded = "degraded" in done && done.degraded === true;
                const reason = degraded
                  ? `${("scanErrors" in done ? (done.scanErrors as number) : 0) ?? 0} scan errors, ${("failedFiles" in done ? (done.failedFiles as number) : 0) ?? 0} file failures`
                  : done.error;
                console.log(`FAIL  ${name}: reindex failed (${reason})`);
              }
            }
          }
        }

        if (fixed === 0 && !needsOptimize) {
          if (!opts.agent) console.log("ok  Nothing to fix");
        }
      }

      await db.close();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (opts.agent) {
        console.log(`index_health\terror=${msg.replace(/\t/g, " ")}`);
      } else {
        console.log(`\nWARN  Could not check index health: ${msg}`);
      }
    }

    if (!opts.agent) {
      const { version } = JSON.parse(
        fs.readFileSync(path.join(__dirname, "../../package.json"), "utf8"),
      );
      console.log(
        `\nSystem: ${os.platform()} ${os.arch()} | gmax: ${version}`,
      );
    }

    await gracefulExit();
  });
