import { execFileSync, spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { nativeCli } from "../src/lib/utils/native-cli";

const { nodeIsolationFlag } = require("../crates/gmaxd/check/cli/inputs.mjs");

type RunResult = {
  engine: string;
  cwd: string;
  cmd: string[];
  exitCode: number | null;
  signal: NodeJS.Signals | null;
  realSec?: number;
  userSec?: number;
  sysSec?: number;
  maxRssKb?: number;
  peakRssKb?: number;
  stdout: string;
  stderr: string;
  timeOutput: string;
};

type EngineConfig = {
  name: "old" | "new";
  bin: string;
};

const DEFAULT_DATASET = path.resolve(
  __dirname,
  "../../opencode-old/packages/opencode/src",
);
const DEFAULT_RUNS = Number.parseInt(process.env.RUNS || "1", 10) || 1;

function parseTimeOutput(stderr: string) {
  const realSec = matchFloat(stderr, /([\d.]+)\s+real/);
  const userSec = matchFloat(stderr, /([\d.]+)\s+user/);
  const sysSec = matchFloat(stderr, /([\d.]+)\s+sys/);
  const maxRssKb = matchInt(
    stderr,
    /^\s*([\d]+)\s+maximum resident set size/im,
  );
  const peakRssKb = matchInt(stderr, /^\s*([\d]+)\s+peak memory footprint/im);
  return { realSec, userSec, sysSec, maxRssKb, peakRssKb };
}

function matchFloat(text: string, re: RegExp) {
  const m = text.match(re);
  return m ? Number.parseFloat(m[1]) : undefined;
}

function matchInt(text: string, re: RegExp) {
  const m = text.match(re);
  return m ? Number.parseInt(m[1], 10) : undefined;
}

function runTimedIndex(
  engine: EngineConfig,
  cwd: string,
  env: NodeJS.ProcessEnv,
): RunResult {
  const cli = engine.name === "old"
    ? [process.execPath, nodeIsolationFlag, engine.bin]
    : [engine.bin];
  // Register the copy in this run's empty store before timing the reset.
  execFileSync(cli[0], [...cli.slice(1), "add", ".", "--no-index"], { cwd, env });
  const cmd = [...cli, "index", "--reset"];
  const timeCmd = ["/usr/bin/time", "-l", ...cmd];
  const proc = spawnSync(timeCmd[0], timeCmd.slice(1), {
    cwd,
    env,
    encoding: "utf-8",
    maxBuffer: 10 * 1024 * 1024,
  });

  const parsed = parseTimeOutput(proc.stderr ?? "");

  return {
    engine: engine.name,
    cwd,
    cmd,
    exitCode: proc.status,
    signal: proc.signal,
    ...parsed,
    stdout: proc.stdout ?? "",
    stderr: proc.stderr ?? "",
    timeOutput: proc.stderr ?? "",
  };
}

function copyDataset(src: string, dest: string) {
  const marker = path.join(src, ".gmax.json");
  const git = path.join(src, ".git");
  fs.cpSync(src, dest, {
    recursive: true,
    filter: (file) => file !== marker && file !== git,
  });
  // Bound root discovery even if TMPDIR is inside another checkout.
  fs.mkdirSync(path.join(dest, ".git"));
}

function formatMb(kb?: number) {
  if (!kb || Number.isNaN(kb)) return "n/a";
  return `${(kb / 1024).toFixed(1)} MB`;
}

function ensureDir(dir: string) {
  fs.mkdirSync(dir, { recursive: true });
}

function main() {
  const reference = require("./reference.cjs").reference();
  const dataset = fs.realpathSync(process.env.DATASET || DEFAULT_DATASET);
  if (process.env.OLD_BIN && fs.realpathSync(process.env.OLD_BIN) !== reference.entry)
    throw new Error("Use GMAX_TS_REFERENCE to select the pinned TypeScript checkout");
  const newBin = process.env.NEW_BIN
    ? path.resolve(process.env.NEW_BIN)
    : nativeCli();
  const target = fs.realpathSync(newBin);
  if (!fs.statSync(target).isFile() ||
      target.startsWith(reference.root + path.sep) ||
      /\.[cm]?js$/i.test(target))
    throw new Error("Set GMAX_BIN to the prepared native gmax entry outside the reference");
  fs.accessSync(newBin, fs.constants.X_OK);
  const runs = DEFAULT_RUNS;

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-bench-"));
  const resultsDir = path.resolve(__dirname, "../benchmark/results");
  ensureDir(resultsDir);

  const env: NodeJS.ProcessEnv = {
    ...process.env,
    GMAX_WORKER_THREADS: process.env.GMAX_WORKER_THREADS || "4",
    GMAX_WORKER_TASK_TIMEOUT_MS:
      process.env.GMAX_WORKER_TASK_TIMEOUT_MS || "240000",
    GMAX_LOG_PLAIN: "1",
    GMAX_NO_DAEMON: "1",
  };
  for (const name of [
    "GMAX_STORE", "GMAX_NODE_ENTRY", "GMAX_BIN", "NODE_PATH", "NODE_OPTIONS",
  ])
    delete env[name];

  const engines: EngineConfig[] = [
    { name: "old", bin: reference.entry },
    { name: "new", bin: newBin },
  ];

  const results: RunResult[] = [];

  engines.forEach((engine) => {
    for (let i = 0; i < runs; i += 1) {
      const stageDir = path.join(tmpRoot, `${engine.name}-run-${i + 1}`);
      copyDataset(dataset, stageDir);
      const run = runTimedIndex(engine, stageDir, {
        ...env,
        GMAX_HOME: `${stageDir}-store`,
        ...(engine.name === "old"
          ? { GMAX_PACKAGE_ROOT: reference.root, GMAX_NODE_ENTRY: reference.entry }
          : {}),
      });
      results.push(run);
      if (run.exitCode !== 0) process.exitCode = 1;
      console.log(
        `[${engine.name}] run ${i + 1}: real=${run.realSec?.toFixed(2) ?? "?"}s rss=${formatMb(run.maxRssKb)} exit=${run.exitCode}`,
      );
    }
  });

  const timestamp = new Date().toISOString().replace(/[:.]/g, "-");
  const summaryPath = path.join(resultsDir, `engine-compare-${timestamp}.json`);
  const latestPath = path.join(resultsDir, `engine-compare-latest.json`);

  const payload = {
    timestamp,
    dataset,
    reference,
    runs,
    envOverrides: {
      GMAX_NO_DAEMON: env.GMAX_NO_DAEMON,
      GMAX_WORKER_THREADS: env.GMAX_WORKER_THREADS,
      GMAX_WORKER_TASK_TIMEOUT_MS: env.GMAX_WORKER_TASK_TIMEOUT_MS,
    },
    engines,
    results,
  };

  fs.writeFileSync(summaryPath, JSON.stringify(payload, null, 2));
  fs.writeFileSync(latestPath, JSON.stringify(payload, null, 2));
  console.log(`Saved results to ${summaryPath}`);
  console.log(`Latest alias: ${latestPath}`);
  console.log(`Staging kept at: ${tmpRoot}`);
}

main();
