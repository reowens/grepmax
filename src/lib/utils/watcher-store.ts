import { assertOrdinaryStore } from "./store-policy";
/**
 * LMDB-backed watcher registry — replaces the JSON-based watcher-registry.ts.
 *
 * Provides ACID transactions for watcher state, eliminating race conditions
 * when multiple processes (Claude sessions, MCP, CLI) read/write concurrently.
 *
 * Stored in ~/.gmax/cache/watchers.lmdb
 */

import * as fs from "node:fs";
import * as path from "node:path";
import { open, type RootDatabase } from "lmdb";
import { PATHS } from "../../config";
import type { IndexState } from "../output/index-state-footer";
import { legacyLmdbKey, lmdbKey } from "../store/lmdb-key";

export interface WatcherInfo {
  pid: number;
  projectRoot: string;
  startTime: number;
  status?: "syncing" | "watching" | "summarizing" | "degraded";
  lastError?: string;
  lastReindex?: number;
  lastHeartbeat?: number;
  /** Standalone watcher heartbeat snapshot, explicitly timestamped. */
  indexState?: IndexState;
  indexStateAt?: number;
}

const STORE_PATH = path.join(PATHS.cacheDir, "watchers.lmdb");
const HEARTBEAT_STALE_MS = 5 * 60 * 1000; // 5 minutes

let _db: RootDatabase<WatcherInfo> | null = null;

function getDb(): RootDatabase<WatcherInfo> {
  if (!_db) {
    assertOrdinaryStore(STORE_PATH);
    fs.mkdirSync(path.dirname(STORE_PATH), { recursive: true });
    _db = open<WatcherInfo>({
      path: STORE_PATH,
      compression: true,
    });
  }
  return _db;
}

type Db = RootDatabase<WatcherInfo>;

/**
 * The entry for a root: under its key (`lmdbKey`), or under the unescaped
 * key an older gmax wrote for a long root holding a character 0 to 4.
 */
function read(db: Db, root: string): WatcherInfo | undefined {
  const info = db.get(lmdbKey(root));
  if (info !== undefined) return info;
  const legacy = legacyLmdbKey(root);
  return legacy === undefined ? undefined : db.get(legacy);
}

function write(db: Db, root: string, info: WatcherInfo): void {
  db.put(lmdbKey(root), info);
  removeLegacy(db, root);
}

function remove(db: Db, root: string): void {
  db.remove(lmdbKey(root));
  removeLegacy(db, root);
}

function removeLegacy(db: Db, root: string): void {
  const legacy = legacyLmdbKey(root);
  if (legacy !== undefined) db.remove(legacy);
}

/**
 * The root a ranged entry is kept under: its `projectRoot`, which every
 * entry is keyed by, since a long root an older gmax wrote with a
 * character 0 to 4 reads back as an array or as another string.
 */
function rootOf(key: unknown, value: WatcherInfo): string | undefined {
  if (typeof value.projectRoot === "string") return value.projectRoot;
  return typeof key === "string" ? key : undefined;
}

function isProcessRunning(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

function isAlive(info: WatcherInfo): boolean {
  if (!isProcessRunning(info.pid)) return false;
  // If heartbeat exists and is stale, treat as dead (possibly deadlocked)
  if (
    info.lastHeartbeat &&
    Date.now() - info.lastHeartbeat > HEARTBEAT_STALE_MS
  ) {
    return false;
  }
  return true;
}

export function registerWatcher(info: WatcherInfo): void {
  const db = getDb();
  // Prune any existing dead entry for this project
  const existing = read(db, info.projectRoot);
  if (existing && !isAlive(existing)) {
    remove(db, info.projectRoot);
  }
  write(db, info.projectRoot, { ...info, lastHeartbeat: Date.now() });
}

export function updateWatcherStatus(
  pid: number,
  status: WatcherInfo["status"],
  lastReindex?: number,
  lastError?: string,
): void {
  const db = getDb();
  // Find entry by PID (iterate since key is projectRoot)
  for (const { key, value } of db.getRange()) {
    if (value && value.pid === pid) {
      const root = rootOf(key, value);
      if (root === undefined) continue;
      write(db, root, {
        ...value,
        status,
        lastHeartbeat: Date.now(),
        ...(lastReindex ? { lastReindex } : {}),
        ...(lastError ? { lastError } : { lastError: undefined }),
      });
      return;
    }
  }
}

export function heartbeat(pid: number, indexState?: IndexState): void {
  const db = getDb();
  for (const { key, value } of db.getRange()) {
    if (value && value.pid === pid) {
      const root = rootOf(key, value);
      if (root === undefined) continue;
      const now = Date.now();
      write(db, root, {
        ...value,
        lastHeartbeat: now,
        ...(indexState ? { indexState, indexStateAt: now } : {}),
      });
    }
  }
}

export function unregisterWatcher(pid: number): void {
  const db = getDb();
  for (const { key, value } of db.getRange()) {
    if (value && value.pid === pid) {
      const root = rootOf(key, value);
      if (root === undefined) continue;
      remove(db, root);
      return;
    }
  }
}

export function getWatcherForProject(
  projectRoot: string,
): WatcherInfo | undefined {
  const db = getDb();
  const info = read(db, projectRoot);
  if (!info) return undefined;
  if (isAlive(info)) return info;
  // Clean stale entry
  remove(db, projectRoot);
  return undefined;
}

export function getWatcherCoveringPath(dir: string): WatcherInfo | undefined {
  const resolved = dir.endsWith("/") ? dir : `${dir}/`;
  const db = getDb();
  for (const { key, value } of db.getRange()) {
    if (!value) continue;
    const root = rootOf(key, value);
    if (root === undefined) continue;
    const prefix = root.endsWith("/") ? root : `${root}/`;
    if (resolved.startsWith(prefix) && isAlive(value)) {
      return value;
    }
  }
  return undefined;
}

/** Startup can inspect all registered PIDs without guessing liveness or pruning. */
export function listWatchers(
  options: { includeStale?: boolean } = {},
): WatcherInfo[] {
  const db = getDb();
  const alive: WatcherInfo[] = [];
  const dead: string[] = [];

  for (const { key, value } of db.getRange()) {
    if (!value) continue;
    const root = rootOf(key, value);
    if (root === undefined || root === DAEMON_KEY) continue;
    if (options.includeStale || isAlive(value)) {
      alive.push(value);
    } else {
      dead.push(root);
    }
  }

  // Prune dead entries
  for (const root of dead) {
    remove(db, root);
  }

  return alive;
}

// --- Daemon registry ---

export const DAEMON_KEY = "__daemon__";

export function registerDaemon(pid: number): void {
  getDb().put(DAEMON_KEY, {
    pid,
    projectRoot: DAEMON_KEY,
    startTime: Date.now(),
    status: "watching",
    lastHeartbeat: Date.now(),
  });
}

/** Resolves once the removal is committed; a process exiting before then loses it. */
export async function unregisterDaemon(): Promise<void> {
  try {
    await getDb().remove(DAEMON_KEY);
  } catch {}
}

export function getDaemonInfo(): WatcherInfo | undefined {
  const info = getDb().get(DAEMON_KEY);
  if (info && isAlive(info)) return info;
  if (info) {
    try {
      getDb().remove(DAEMON_KEY);
    } catch {}
  }
  return undefined;
}

export function unregisterWatcherByRoot(projectRoot: string): void {
  try {
    remove(getDb(), projectRoot);
  } catch {}
}

export { isProcessRunning };
