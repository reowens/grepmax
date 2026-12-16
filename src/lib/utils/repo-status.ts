import * as path from "node:path";

export interface RepoStatus {
  schemaVersion: 1;
  cwd: string;
  repoRoot: string;
  matchedRoot: string | null;
  indexState:
    | "unknown"
    | "not_registered"
    | "indexed"
    | "registered"
    | "pending"
    | "error"
    | "legacy_unknown"
    | "metadata_unavailable"
    | "store_unavailable";
  source: "registry";
  cachedChunks: number | null;
  storeHome: string | null;
  daemon: {
    state:
      | "unobserved"
      | "unavailable"
      | "offline"
      | "denied"
      | "initializing"
      | "paused"
      | "ready"
      | "legacy_unknown";
  };
  mcp: "client_catalog_required";
  cliHint: string | null;
  /** Set while the daemon moves this repo to a new embedding generation. */
  embeddingMigration?: {
    filesDone: number | null;
    filesLeft: number | null;
  };
  /** The person chose not to index this repo (`gmax decline`). */
  declined: boolean;
  /** `houseRules: true` in the global config selects the stricter text. */
  houseRules: boolean;
}

// Ship one dependency-free implementation with the hooks; plugins/ is already
// part of the npm payload. This adapter supplies types to compiled consumers.
const implementation = require(
  path.join(__dirname, "../../../plugins/grepmax/hooks/repo-status.js"),
) as {
  readRepoStatus(dir?: string): RepoStatus;
  getRepoStatus(dir?: string): Promise<RepoStatus>;
  formatRepoContext(
    status: RepoStatus,
    options?: { subagent?: boolean; session?: boolean; noPerson?: boolean },
  ): string;
  noPersonAt(env?: NodeJS.ProcessEnv): boolean;
  recordDeclined(dir?: string): { root: string; home: string };
  clearDeclined(dir: string, home?: string): number;
};

export const {
  readRepoStatus,
  getRepoStatus,
  formatRepoContext,
  noPersonAt,
  recordDeclined,
  clearDeclined,
} = implementation;
