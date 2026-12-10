// The scripted edits R6-2a compares watchers on. Copies the fixture repo to a
// fresh folder, starts the watcher command on it with `--root <copy>`, waits
// for its catch-up batches to finish, then runs fixed steps with fixed waits
// and records every batch line it prints with the time it arrived.
//
// usage: node edits.mjs --out <recording.json> (--work <scratch dir> | --run <fixed dir>)
//          [--home <dir>] [--probe <module>] -- <command> [args...]
// The copy goes to a new folder under <scratch dir>, or with --run to
// <fixed dir>/repo (the folder is emptied first), so 2 commands can index
// the same absolute path. The command runs with HOME (or --home, a home that
// holds models and grammars) and GMAX_HOME in that folder, and with
// GMAX_DRY_DELAY and GMAXD_DRY_DELAY set to <copy>/tests/math.test.ts:3000.
// --probe imports <module> and awaits its default export once the catch-up
// settles and again at the end of each step's wait, with
// { after, root, args } (after is "catch-up" or the step's name, args the
// command's arguments); each answer is recorded under "probes".
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";

export const FIXTURE = path.join(os.homedir(), ".local/state/gmax-handover/r6-1b/fixture-root/repo");
export const DELAYED = "tests/math.test.ts";
export const DELAY_MS = 3000;
// The processor's 2 s batch floor, plus margin.
const CATCHUP_QUIET_MS = 4000;
const CATCHUP_TIMEOUT_MS = 90_000;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Each step's wait covers Parcel's 500 ms, the 2 s save quiet window and the
// 2 s batch floor, so its batches finish before the next step starts.
const STEPS = [
  { name: "create", wait: 5000, run: (r) => write(r, "src/created.ts", "export const created = 1;\n") },
  { name: "modify", wait: 5000, run: (r) => append(r, "src/math.ts", "export const modified = 2;\n") },
  { name: "rename", wait: 5000, run: (r) => fs.renameSync(path.join(r, "src/format.ts"), path.join(r, "src/formatted.ts")) },
  { name: "delete", wait: 5000, run: (r) => fs.unlinkSync(path.join(r, "py/stats.py")) },
  {
    name: "burst",
    // 20 saves 50 ms apart, then the 2 s quiet window and the batch.
    wait: 6000,
    run: async (r) => {
      for (let i = 0; i < 20; i++) {
        append(r, "src/app.ts", `// save ${i}\n`);
        if (i < 19) await sleep(50);
      }
    },
  },
  {
    name: "new-folder",
    wait: 5000,
    run: (r) => {
      write(r, "lib/a.ts", "export const a = 1;\n");
      write(r, "lib/b.ts", "export const b = 2;\n");
      write(r, "lib/deep/c.ts", "export const c = 3;\n");
    },
  },
  // Indexable by extension, excluded by the default *.generated.ts rule.
  { name: "ignored", wait: 5000, run: (r) => write(r, "src/schema.generated.ts", "export const g = 1;\n") },
  // Excludes an indexed file, so the catch-up after the policy change deletes it.
  { name: "gitignore", wait: 7000, run: (r) => write(r, ".gitignore", "docs/\n") },
  {
    name: "mid-read",
    // The save is read 2 s later and held 3 s (the delay); the second write
    // lands inside that hold. The requeued file waits out a new quiet window
    // and the 2 s floor, then its read is held 3 s again.
    wait: 12_000,
    run: async (r) => {
      append(r, DELAYED, "// first\n");
      await sleep(3500);
      append(r, DELAYED, "// during the read\n");
    },
  },
];

function write(root, rel, text) {
  const file = path.join(root, rel);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, text);
}

function append(root, rel, text) {
  fs.appendFileSync(path.join(root, rel), text);
}

export async function runEdits({ command, args, out, work, run: fixed, home, probe: probeModule }) {
  let run;
  if (fixed) {
    run = path.resolve(fixed);
    fs.rmSync(run, { recursive: true, force: true });
    fs.mkdirSync(run, { recursive: true });
  } else {
    fs.mkdirSync(work, { recursive: true });
    run = fs.mkdtempSync(path.join(work, "run-"));
  }
  const root = path.join(run, "repo");
  fs.cpSync(FIXTURE, root, { recursive: true });
  for (const d of ["home", "gmax-home"]) fs.mkdirSync(path.join(run, d));
  const probe = probeModule ? (await import(path.resolve(probeModule))).default : null;
  const probes = [];
  const delay = `${path.join(root, DELAYED)}:${DELAY_MS}`;
  const env = {
    ...process.env,
    HOME: home ? path.resolve(home) : path.join(run, "home"),
    GMAX_HOME: path.join(run, "gmax-home"),
    GMAX_DRY_DELAY: delay,
    GMAXD_DRY_DELAY: delay,
  };
  const t0 = performance.now();
  const now = () => Math.round(performance.now() - t0);
  const child = spawn(command, [...args, "--root", root], { env, stdio: ["ignore", "pipe", "pipe"] });
  const batches = [];
  const unreadable = [];
  const stderr = fs.createWriteStream(path.join(run, "watcher.err"));
  child.stderr.pipe(stderr);
  let buffered = "";
  child.stdout.on("data", (chunk) => {
    buffered += chunk;
    let nl;
    while ((nl = buffered.indexOf("\n")) >= 0) {
      const line = buffered.slice(0, nl);
      buffered = buffered.slice(nl + 1);
      if (!line.trim()) continue;
      try {
        batches.push({ t: now(), line, batch: JSON.parse(line) });
      } catch (err) {
        unreadable.push({ t: now(), line, error: String(err) });
      }
    }
  });
  let exit = null;
  const exited = new Promise((resolve) =>
    child.on("exit", (code, signal) => {
      exit = { code, signal, t: now() };
      resolve();
    }),
  );

  const steps = [];
  const probeAfter = async (after) => {
    if (!probe) return;
    const t = now();
    try {
      probes.push({ after, t, result: await probe({ after, root, args }) });
    } catch (err) {
      probes.push({ after, t, error: String(err?.stack ?? err) });
    }
  };
  try {
    // Catch-up is done once a batch has printed and none follows for the quiet time.
    const started = now();
    for (;;) {
      if (exit) throw new Error(`watcher exited during catch-up: ${JSON.stringify(exit)}`);
      const last = batches.at(-1);
      if (last && now() - last.t >= CATCHUP_QUIET_MS) break;
      if (now() - started > CATCHUP_TIMEOUT_MS) throw new Error("no catch-up batch settled");
      await sleep(100);
    }
    await probeAfter("catch-up");
    for (const step of STEPS) {
      if (exit) throw new Error(`watcher exited before ${step.name}: ${JSON.stringify(exit)}`);
      const t = now();
      await step.run(root);
      steps.push({ name: step.name, t, ran: now() - t });
      await sleep(step.wait);
      await probeAfter(step.name);
    }
  } finally {
    const stopAt = now();
    if (!exit) child.kill("SIGTERM");
    await Promise.race([exited, sleep(20_000)]);
    if (!exit) child.kill("SIGKILL");
    await exited;
    const recording = { command: [command, ...args], root, fixture: FIXTURE, delay, steps, stopAt, exit, batches, unreadable, probes };
    fs.writeFileSync(out, `${JSON.stringify(recording, null, 1)}\n`);
  }
  return out;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const argv = process.argv.slice(2);
  const dash = argv.indexOf("--");
  const opt = (name) => {
    const i = argv.indexOf(name);
    return i >= 0 && i < dash ? argv[i + 1] : undefined;
  };
  const out = opt("--out");
  const work = opt("--work");
  const run = opt("--run");
  if (dash < 0 || !out || !(work || run) || !argv[dash + 1]) {
    process.stderr.write(
      "usage: node edits.mjs --out <recording.json> (--work <scratch dir> | --run <fixed dir>) [--home <dir>] [--probe <module>] -- <command> [args...]\n",
    );
    process.exit(2);
  }
  await runEdits({ command: argv[dash + 1], args: argv.slice(dash + 2), out, work, run, home: opt("--home"), probe: opt("--probe") });
  process.stderr.write(`recorded ${out}\n`);
}
