import * as fs from "node:fs";
import * as path from "node:path";
import { PATHS } from "../../config";
import { isGemma2Profile } from "../workers/embeddings/gemma2";
import { safetyStopReason } from "./safety-latch";
import { isDaemonBypassed } from "./store-access";

/**
 * Kill switch for *implicit* daemon auto-start. Create
 * ~/.gmax/autostart-disabled (or export GMAX_NO_AUTOSTART=1) to keep session
 * hooks and ordinary commands (`gmax add`, `gmax index`, search, MCP) from
 * reviving the daemon — needed when the host is quarantined and the daemon's
 * write volume is the thing under investigation.
 *
 * Safety containment also gates explicit daemon launches. A launch is not
 * authorization to remove an existing host quarantine.
 *
 * plugins/grepmax/hooks/watch-lease.js carries a plain-JS copy of these semantics
 * (env var checked first, then the file) because a SessionStart hook cannot
 * import from dist. Keep the two in sync.
 */
export function autostartDisabledReason({
  quarantineOnly = false,
}: { quarantineOnly?: boolean } = {}): "env" | "file" | "safety" | "profile" | null {
  // A secondary store turns autostart off itself (src/bin.ts) so no daemon
  // holds its drive; that keeps daemons away but is not a quarantine of its
  // writes or of in-process work.
  const secondaryOwnsEnv =
    quarantineOnly && process.env.GMAX_SECONDARY_STORE === "1";
  if (process.env.GMAX_NO_AUTOSTART === "1" && !secondaryOwnsEnv) return "env";
  if (safetyStopReason() !== null) return "safety";
  const markers = new Set([
    PATHS.autostartDisabledFile,
    ...(PATHS.sharedRoot
      ? [path.join(PATHS.sharedRoot, "autostart-disabled")]
      : []),
  ]);
  for (const marker of markers) {
    try {
      fs.lstatSync(marker);
      return "file";
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") return "file";
    }
  }
  return isGemma2Profile(PATHS.globalRoot) ? "profile" : null;
}

export function isAutostartDisabled(): boolean {
  return autostartDisabledReason() !== null;
}

export function daemonStartDeniedReason(): string | null {
  const safety = safetyStopReason();
  if (safety !== null) return `host safety stop: ${safety}`;
  const reason = autostartDisabledReason({ quarantineOnly: true });
  // A standalone profile disables implicit daemons, not admitted in-process
  // work. Explicit env/file quarantines and safety stops still block both.
  return reason && reason !== "profile"
    ? "daemon startup is quarantined"
    : null;
}

/**
 * One-line notice for commands that fell back to in-process work because the
 * kill switch is on, or null when it isn't. Names the specific undo step so
 * the message is actionable whichever way autostart was disabled.
 */
/** The shell command that re-enables autostart, or null when it is not disabled. */
export function autostartDisabledUndo(): string | null {
  const reason = autostartDisabledReason();
  if (!reason) return null;
  if (reason === "profile") return "return to the original Small profile";
  if (reason === "safety")
    return "review the persistent host safety stop before resuming";
  return reason === "env"
    ? "unset GMAX_NO_AUTOSTART"
    : `rm ${PATHS.autostartDisabledFile}`;
}

export function autostartDisabledNotice(): string | null {
  const safety = safetyStopReason();
  if (safety !== null)
    return `Gmax is paused by a persistent host safety stop: ${safety}. Mutations remain blocked until containment is reviewed.`;
  if (autostartDisabledReason() === "profile")
    return "Gemma profile: running in-process, without a daemon or watcher. Run gmax index after source changes.";
  // A secondary store (src/bin.ts) runs in-process by design, not because the
  // kill switch is on, so say that instead of naming an undo step. Callers use
  // a non-null notice as the gate, so this must stay non-null.
  if (process.env.GMAX_SECONDARY_STORE === "1") {
    return `This project's index lives in ${PATHS.globalRoot} on an external drive — running in-process, not watched. Run \`gmax index\` after changing it.`;
  }
  const undo = autostartDisabledUndo();
  if (!undo) return null;
  return `Daemon autostart is disabled — running in-process. Re-enable with: ${undo}`;
}

/**
 * GMAX_NO_DAEMON=1 asks for in-process work only: no command starts a daemon
 * or watcher, a typed `gmax watch` included. GMAX_NO_AUTOSTART is the softer
 * switch that still lets a typed start through.
 */
export function daemonBypassNotice(): string | null {
  return isDaemonBypassed()
    ? "GMAX_NO_DAEMON=1 is set, so gmax started no daemon or watcher"
    : null;
}

/** The refusal for a command that cannot run without the daemon. */
export function daemonRequiredRefusal(what: string): string | null {
  return isDaemonBypassed()
    ? `${what} needs the gmax daemon, and GMAX_NO_DAEMON=1 is set, so none was started; unset GMAX_NO_DAEMON to run it`
    : null;
}
