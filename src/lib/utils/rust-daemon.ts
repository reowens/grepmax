import * as fs from "node:fs";
import * as path from "node:path";
import { PATHS } from "../../config";
import { type GlobalConfig, readGlobalConfig } from "../index/index-config";

/**
 * The daemon switch: `gmaxd` in `config.json`, the path of a `gmaxd` binary.
 * Every launcher (`spawnDaemon`, `ensureDaemonRunning`, the hook's
 * `watch --daemon -b`, the version-mismatch restart and the user unit's
 * `ExecStart`) ends in the foreground `watch --daemon`, which reads it there
 * and replaces itself with `gmaxd serve`: same PID, cgroup, environment and
 * stdio as the Node daemon would have had. Unset, Node's daemon runs.
 */
export function rustDaemonBinary(
  config: Pick<GlobalConfig, "gmaxd"> = readGlobalConfig(),
): string | null {
  const value = config.gmaxd;
  return typeof value === "string" && value.trim() !== "" ? value : null;
}

/** The ONNX Runtime library `onnxruntime-node` ships for this host. */
export function onnxRuntimeLibrary(): string {
  const pkg = require.resolve("onnxruntime-node/package.json");
  return path.join(
    path.dirname(pkg),
    "bin",
    "napi-v6",
    process.platform,
    process.arch,
    "libonnxruntime.so.1",
  );
}

export interface RustDaemonPaths {
  lancedbDir: string;
  daemonSocket: string;
  models: string;
  lmdbPath: string;
}

/**
 * `gmaxd serve`'s argv for this home, owning its control state, and
 * `--read-only 1` for a read-only start. argv0 is `gmaxd` whatever the file
 * is named: the binary picks the CLI when its argv0's basename is `gmax`, as
 * a packaged binary's is.
 */
export function rustDaemonArgv(options: {
  version: string;
  ortLib: string;
  readOnly?: boolean;
  paths?: RustDaemonPaths;
}): string[] {
  const paths = options.paths ?? PATHS;
  return [
    "gmaxd",
    "serve",
    "--store",
    paths.lancedbDir,
    "--socket",
    paths.daemonSocket,
    "--models",
    paths.models,
    "--ort-lib",
    options.ortLib,
    "--meta",
    paths.lmdbPath,
    "--control",
    "1",
    "--daemon-version",
    options.version,
    ...(options.readOnly ? ["--read-only", "1"] : []),
  ];
}

type Execve = (file: string, args: string[], env: NodeJS.ProcessEnv) => never;

/**
 * Run the daemon as `gmaxd serve` when the switch is set: returns false when
 * it is unset (the caller starts Node's daemon), never returns when the exec
 * succeeds, and throws when the switch is set but cannot run, so a broken
 * switch never falls back to Node.
 */
export function execRustDaemonIfSwitched(options: {
  version: string;
  readOnly?: boolean;
  config?: Pick<GlobalConfig, "gmaxd">;
  paths?: RustDaemonPaths;
  ortLib?: string;
  env?: NodeJS.ProcessEnv;
  platform?: NodeJS.Platform;
  execve?: Execve;
}): false {
  const binary = rustDaemonBinary(options.config);
  if (binary === null) return false;
  const where = `config.json sets gmaxd to ${binary}`;
  if ((options.platform ?? process.platform) !== "linux")
    throw new Error(`${where}, but gmaxd runs only on Linux`);
  if (!path.isAbsolute(binary))
    throw new Error(`${where}, which is not an absolute path`);
  try {
    fs.accessSync(binary, fs.constants.X_OK);
  } catch {
    throw new Error(`${where}, which is not an executable file`);
  }
  // A read-only start opens no model, so it needs no ONNX Runtime.
  const ortLib = options.ortLib ?? onnxRuntimeLibrary();
  if (!options.readOnly && !fs.existsSync(ortLib))
    throw new Error(`${where}, but ONNX Runtime is missing at ${ortLib}`);
  const argv = rustDaemonArgv({
    version: options.version,
    ortLib,
    readOnly: options.readOnly,
    paths: options.paths,
  });
  const execve =
    options.execve ?? (process.execve?.bind(process) as Execve | undefined);
  if (!execve)
    throw new Error(
      `${where}, but this Node (${process.version}) has no process.execve; it needs Node 23.11 or later`,
    );
  return execve(binary, argv, options.env ?? process.env);
}
