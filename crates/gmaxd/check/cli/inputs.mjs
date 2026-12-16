// Inputs are prepared outside the runner. Never build, install or resolve a CLI from PATH.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import * as net from "node:net";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { gmaxdSourceDigest } from "../../../../scripts/bounded-source-digest.cjs";
import { EXECUTABLE, MANIFEST, hashFile, regularFile, verifyAssets } from "../../../../scripts/gmax-assets.cjs";
import { targetKind } from "../../../../scripts/gmaxd-acceptance.cjs";

const checkout = fileURLToPath(new URL("../../../../", import.meta.url));
export const pin = "1e37845a0c05781c5ba1f4974aa9f44c7d39a436";
export const fixture = "/tmp/gmax-ipc-contract";
const platform = "linux-x64-gnu";
const transient = new Set(["daemon.sock", "daemon.pid", "daemon.lock", "LOCK"]);
export const nodeIsolationFlag = "--no-global-search-paths";

// Determine expected copy from the verified layout, independently of what
// either CLI printed. All four installation-aware drivers use this contract.
const installationText = {
  direct: {
    guidance: "Direct installation. Use the original installer with the same prefix to update or roll back.",
    repair: "Restore a complete verified release with the original installer and prefix, or roll back to the previous version.",
    pathHint: "restore the direct installation's bin directory to PATH",
  },
  npm: {
    guidance: "npm installation. Update grepmax in the original project or global prefix.",
    repair: "Reinstall the same grepmax version through npm in the original project or global prefix.",
    pathHint: "restore the npm installation's bin directory to PATH",
  },
  standalone: {
    guidance: "Standalone payload. Keep bin/gmaxd, gmax-assets.json and the matching runtime files together.",
    repair: "Restore the complete matching native payload from a verified archive.",
    pathHint: "restore the native gmax entry to PATH",
  },
};

// The drivers capture help through pipes at the CLI's default 80 columns.
function wrapHelp(text) {
  const lines = [];
  for (const word of text.split(" ")) {
    if (!lines.length || lines.at(-1).length + 1 + word.length > 80) lines.push(word);
    else lines[lines.length - 1] += " " + word;
  }
  return lines.join("\n");
}

export function installationExpectation(root) {
  const channel = path.dirname(root).endsWith("/lib/gmax/releases") ? "direct"
    : fs.statSync(path.join(root, "package.json"), { throwIfNoEntry: false })?.isFile() ||
      (path.basename(root) === "native" && fs.existsSync(path.join(root, "../package.json"))) ? "npm" : "standalone";
  const { guidance, repair, pathHint } = installationText[channel];
  return { guidance, pathHint, help: wrapHelp(guidance),
    repairHelp: wrapHelp(`This command repairs index data. For damaged application files, use your installation channel. ${repair}`) };
}

export function requireReferenceLoaded(stderr, label) {
  if (/\b(?:ERR_)?MODULE_NOT_FOUND\b|\bERR_DLOPEN_FAILED\b/.test(stderr ?? ""))
    throw new Error(`Reference dependency unavailable for ${label}\n${stderr}`);
}

function contains(root, file) {
  const rel = path.relative(root, file);
  return rel === "" || (rel !== ".." && !rel.startsWith("../") && !path.isAbsolute(rel));
}

// Only the runner's own work directory may be reset. Claim a new output
// directory, even for filtered runs, so stale results cannot survive a failure.
export function outputDirectory(args) {
  const dir = path.resolve(args.out);
  const out = path.join(fs.realpathSync(path.dirname(dir)), path.basename(dir));
  const liveRoot = typeof args.live === "string" ? args.live : undefined;
  for (const input of [fixture, args.reference, args.payload, args.rust, args["cleanup-runtime"], args.uv, liveRoot].filter(Boolean)) {
    if (contains(fs.existsSync(input) ? fs.realpathSync(input) : path.resolve(input), out))
      throw new Error(`Output overlaps input: ${input}`);
  }
  fs.mkdirSync(out, { mode: 0o700 });
  return out;
}

export function treeDigest(root, skip = new Set()) {
  const hash = createHash("sha256");
  function visit(file, name) {
    const stat = fs.lstatSync(file);
    if (stat.isFile()) hash.update(JSON.stringify([name, hashFile(file)]) + "\n");
    else if (stat.isDirectory()) {
      for (const part of fs.readdirSync(file).sort()) {
        if (!name && skip.has(part)) continue;
        visit(path.join(file, part), path.join(name, part));
      }
    } else throw new Error(`Unexpected link or special file: ${file}`);
  }
  visit(root, "");
  return hash.digest("hex");
}

export function pinnedSource(root) {
  const git = (...args) => execFileSync("git", ["--no-optional-locks", "--no-replace-objects", ...args],
    { cwd: root, env: { PATH: "/usr/bin:/bin" }, encoding: "utf8" }).trim();
  if (git("rev-parse", "--show-toplevel") !== root || git("rev-parse", "HEAD") !== pin ||
      git("status", "--porcelain", "--untracked-files=normal"))
    throw new Error(`Expected a separate clean reference checkout at ${pin}`);
  return git;
}

export function referenceInputs(root) {
  const git = pinnedSource(root);
  const entry = regularFile(root, "dist/bin.js");
  regularFile(root, "dist/index.js");
  regularFile(root, "plugins/grepmax/hooks/repo-status.js");
  const modules = path.join(root, "node_modules");
  if (fs.realpathSync(modules) !== modules) throw new Error("Linked reference node_modules");
  // pnpm links packages into the local virtual store. Reject links back to
  // the development checkout and prevent parent node_modules fallback.
  for (let dir = path.dirname(root); ; dir = path.dirname(dir)) {
    if (fs.existsSync(path.join(dir, "node_modules"))) throw new Error(`Ambient node_modules in ${dir}`);
    if (dir === path.dirname(dir)) break;
  }
  const dependencies = {};
  for (const name of ["commander", "lmdb", "@lancedb/lancedb", "onnxruntime-node"]) {
    const file = fs.realpathSync(path.join(modules, name, "package.json"));
    if (!contains(modules, file)) throw new Error(`External reference dependency: ${name}`);
    dependencies[name] = JSON.parse(fs.readFileSync(file)).version;
  }
  return {
    root, entry, commit: pin, node: process.version, dependencies,
    version: JSON.parse(fs.readFileSync(regularFile(root, "package.json"))).version,
    lockSha256: hashFile(regularFile(root, "pnpm-lock.yaml")),
    distSha256: treeDigest(path.join(root, "dist")),
    recorder: git("rev-parse", "HEAD:scripts/record-ipc-fixtures.ts"),
    contracts: git("rev-parse", "HEAD:tests/fixtures/ipc-contract"),
  };
}

function candidateInputs(root, binary, env, cwd) {
  const file = regularFile(root, MANIFEST);
  if (fs.statSync(file).size > 1024 * 1024) throw new Error("Oversized asset manifest");
  const { target, version } = JSON.parse(fs.readFileSync(file));
  if (typeof target !== "string" || !targetKind(platform, target)) throw new Error("Expected Linux x64 GNU payload");
  if (!fs.statSync(binary).isFile()) throw new Error(`Expected candidate executable: ${binary}`);
  fs.accessSync(binary, fs.constants.X_OK);
  const assetsSha256 = hashFile(file);
  const binarySha256 = hashFile(binary);
  const sourceSha256 = gmaxdSourceDigest(checkout);
  // Bind the inventory to the supplied executable and current native sources.
  // This checks consistency before qualification, not release authenticity.
  const manifest = verifyAssets(root, {
    schemaVersion: 1, version, sourceSha256,
    binaries: { [platform]: { target, file: EXECUTABLE, assetsSha256, sha256: binarySha256, size: fs.statSync(binary).size } },
  }, platform);
  const identity = execFileSync(binary, ["--installation-identity"], {
    env: { ...env, GMAX_PACKAGE_ROOT: root }, cwd, argv0: "gmaxd", encoding: "utf8", timeout: 10_000,
  });
  if (identity.trim() !== `${version} ${assetsSha256}`) throw new Error("Candidate installation identity mismatch");
  const onnx = manifest.onnx;
  return { root, binary, version, platform, target, assetsSha256, binarySha256, sourceSha256,
    ort: regularFile(root, onnx.path), ortVersion: onnx.version,
    ortSha256: manifest.files.find(f => f.path === onnx.path).sha256 };
}

export function inputs(args, env, out, useFixture = true) {
  const reference = fs.realpathSync(args.reference);
  const payload = fs.realpathSync(args.payload);
  const binary = fs.realpathSync(args.rust);
  if ([checkout, payload, binary, fixture, out].some(p => contains(reference, p) || contains(p, reference)) ||
      contains(payload, fixture) || contains(fixture, payload) || contains(fixture, binary) || (useFixture && fs.realpathSync(fixture) !== fixture))
    throw new Error("Keep reference, candidate, fixture and output separate");
  let fixtureInputs = null;
  if (useFixture) {
    regularFile(fixture, "data/projects.json");
    const models = "home/.gmax/models";
    for (const [model, file] of [
      ["onnx-community/granite-embedding-small-english-r2-ONNX", "model_quantized.onnx"],
      ["ryandono/mxbai-edge-colbert-v0-17m-onnx-int8", "model_int8.onnx"],
    ]) {
      regularFile(fixture, `${models}/${model}/tokenizer.json`);
      regularFile(fixture, `${models}/${model}/onnx/${file}`);
    }
    fixtureInputs = {
      root: fixture, repoSha256: treeDigest(path.join(fixture, "repo")),
      scratchSha256: treeDigest(path.join(fixture, "scratch")),
      dataSha256: treeDigest(path.join(fixture, "data"), transient),
      modelsSha256: treeDigest(path.join(fixture, models)),
    };
  }
  return {
    reference: referenceInputs(reference),
    candidate: candidateInputs(payload, binary, env, out),
    fixture: fixtureInputs,
  };
}

export function copyStore(data) {
  const source = path.join(fixture, "data");
  fs.cpSync(source, data, { recursive: true, preserveTimestamps: true,
    filter: file => !transient.has(path.relative(source, file)) });
}

// Exact IDs include the variant, so recovery cannot pick up a passing
// duplicate just because its display label is identical.
export function caseIds(args, group) {
  if (args["case-ids"] === undefined) return null;
  if (args.only || args.commands) throw new Error("Use --case-ids without --only or --commands");
  const ids = JSON.parse(fs.readFileSync(args["case-ids"], "utf8"));
  if (!Array.isArray(ids) || !ids.length || new Set(ids).size !== ids.length ||
      ids.some(id => typeof id !== "string" || JSON.parse(id)?.[0] !== group))
    throw new Error(`Expected a nonempty array of unique ${group} inventory IDs`);
  return new Set(ids);
}

function comparisonArgs(group) {
  const strings = ["reference", "rust", "payload", "out", "only", "case-ids"];
  const flags = [];
  if (group === "read") strings.push("live", "commands");
  if (group === "admin") strings.push("cleanup-runtime", "uv");
  if (group === "replay") {
    strings.push("symbol", "query", "target");
    flags.push("live");
  }
  if (group === "hooks") {
    flags.push("node-only");
    strings.push("timing");
  }
  const options = Object.fromEntries([...strings.map(k => [k, { type: "string" }]),
    ...flags.map(k => [k, { type: "boolean" }])]);
  const { values } = parseArgs({ options });
  for (const name of ["live", "commands", "only", "timing"])
    if (values[name] === "") throw new Error(`Empty --${name}`);
  return values;
}

// The five companion runners keep their own observations and normalizers.
// Register scenarios before filtering so a partial run cannot look complete.
export function comparison(group, url) {
  const args = comparisonArgs(group);
  const nodeOnly = group === "hooks" && args["node-only"] === true;
  for (const k of nodeOnly ? ["reference", "out"] : ["reference", "out", "rust", "payload"]) {
    if (typeof args[k] !== "string" || !args[k] || args[k].startsWith("--")) throw new Error(`Expected --${k} <path>`);
  }
  if (args.only !== undefined && (typeof args.only !== "string" || !args.only)) throw new Error("Expected --only <text>");
  const OUT = outputDirectory(args);
  const requested = caseIds(args, group);
  const inventory = [];
  const report = { group, pin, options: args, only: args.only ?? null, commands: args.commands, live: args.live,
    nodeOnly, driverSha256: hashFile(new URL(url)), inputsSha256: hashFile(new URL(import.meta.url)), inventory };
  const counts = new Map();
  const write = () => {
    report.counts = report.inputError ? null : Object.fromEntries(["filtered", "uncovered", "unstable", "failed", "equal",
      "intended", "independent", "mixed-chain", "reference-only"].map(status =>
      [status, inventory.filter(row => row.status === status).length]));
    fs.writeFileSync(path.join(OUT, "inventory.json"), JSON.stringify(report, null, 1) + "\n");
  };
  report.complete = false;
  write();
  process.once("uncaughtExceptionMonitor", e => {
    report.complete = false;
    report.error = e.message;
  });
  process.once("exit", write);
  const env = { PATH: "/usr/bin:/bin", HOME: OUT, GMAX_HOME: path.join(OUT, ".identity") };
  try {
    if (nodeOnly) {
      const ref = fs.realpathSync(args.reference);
      if ([checkout, OUT, fixture].some(p => contains(ref, p) || contains(p, ref)))
        throw new Error("Keep reference, checkout, fixture and output separate");
      report.inputs = { reference: referenceInputs(ref) };
    } else {
      report.inputs = inputs(args, env, OUT, group !== "hooks" && !(group === "replay" && args.live === true));
    }
    if (report.inputs.fixture && ["admin", "read", "serve"].includes(group))
      report.inputs.fixture.grammarsSha256 = treeDigest(path.join(fixture, "home/.gmax/grammars"));
  } catch (error) {
    report.inputError = error.message;
    throw error;
  }
  const { reference, candidate } = report.inputs;
  report.rules = {
    read: "maskStderr, uncaught subset, signal, MLX requests, denied Node handoff",
    admin: "NORMALIZE, uncaught subset, files and modes, handoffs, refusals and case-specific native expectations",
    serve: "mask, KEYS and case-specific intendedMet",
    replay: "verified serverInfo versions, normalize, ordered steps, explicit unordered batches, side logs, tail, exit and stderr",
    hooks: "snapshot, errorLine, sorted peer messages with per-case deduplication, lease chains",
  }[group];
  report.helpers = {};
  // Keep the expectations bound to each inventory alongside the fixture inputs.
  const helpers = {
    admin: ["cases.mjs", "downloads.mjs", "../download-stub.mjs", "../download-preload.mjs",
      "guidance.mjs", "doctor.mjs", "droid.mjs", "adapters.mjs", "lifecycle.mjs"],
    read: ["../mlx-stub.mjs"],
    replay: ["llm-stub.mjs", "../mlx-stub.mjs", "server-info.mjs"],
    hooks: ["cases.mjs"],
  };
  for (const file of helpers[group] ?? [])
    report.helpers[file] = hashFile(new URL(file, url));
  const sideEnv = side => side === "node"
    ? { GMAX_NODE_ENTRY: reference.entry, GMAX_PACKAGE_ROOT: reference.root }
    : { GMAX_PACKAGE_ROOT: candidate.root };

  function plan(label, steps, selected = !args.only || label.includes(args.only)) {
    const key = label.replaceAll(OUT, "<out>");
    const variant = (counts.get(key) ?? 0) + 1;
    counts.set(key, variant);
    const id = JSON.stringify([group, key, variant]);
    if (requested) selected = selected && requested.has(id);
    const row = { id, label, variant, steps, selected,
      status: selected ? "uncovered" : "filtered" };
    inventory.push(row);
    return row;
  }
  function finish() {
    const selected = inventory.filter(r => r.selected);
    const missing = selected.filter(r => r.status === "uncovered");
    if (requested && selected.length !== requested.size) throw new Error(`${group}: unknown or unavailable case IDs`);
    report.complete = !requested && !!selected.length && !nodeOnly && !args.commands && !args.only && !args.live &&
      !missing.length && !selected.some(r => r.status === "unstable") &&
      (group !== "replay" || !["symbol", "query", "target"].some(k => args[k] !== undefined));
    write();
    if (!selected.length || missing.length) throw new Error(`${group}: ${selected.length} selected, ${missing.length} uncovered`);
    if (selected.some(r => r.status === "failed")) process.exitCode = 1;
  }
  return { args, OUT, FIXTURE: fixture, NODE_ENTRY: reference.entry, reference, candidate, sideEnv, plan, finish,
    RUST: candidate?.binary, ORT_LIB: candidate?.ort, VERSION: candidate?.version };
}

// A ready socket can still be reconciling the fixture. Hold only the
// requested roots on the owned daemon until its initial queue has drained.
export async function settleFixture(child, data, names) {
  const request = msg => new Promise((resolve, reject) => {
    const socket = net.createConnection(path.join(data, "daemon.sock"));
    let line = "";
    socket.setEncoding("utf8");
    socket.setTimeout(5000, () => socket.destroy(new Error("Fixture IPC timed out")));
    socket.on("error", reject);
    socket.on("connect", () => socket.write(JSON.stringify(msg) + "\n"));
    socket.on("data", chunk => {
      line += chunk;
      if (!line.includes("\n")) return;
      socket.destroy();
      try { resolve(JSON.parse(line.split("\n")[0])); } catch (error) { reject(error); }
    });
    socket.on("close", () => reject(new Error("Fixture IPC closed without a reply")));
  });
  const roots = names.map(name => path.join(fixture, name));
  for (const root of roots) {
    const reply = await request({ cmd: "watch", root, holder: "comparison", pid: process.pid, ttlMs: 3600000 });
    if (!reply.ok) throw new Error(`Fixture watch failed: ${JSON.stringify(reply)}`);
  }
  for (const deadline = Date.now() + 60000; Date.now() < deadline;) {
    const status = await request({ cmd: "status" });
    if (!status.ok || status.pid !== child.pid) throw new Error("Wrong fixture daemon");
    if (roots.every(root => {
      const state = status.projects.find(p => p.root === root)?.indexState;
      return state?.lastReconciledAt && !state.catchupRunning && !state.indexing &&
        !state.pendingFiles && !state.failedFiles && !state.degraded;
    })) return;
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  throw new Error("Fixture did not finish reconciliation");
}

// Reap only the child this runner started, including readiness failures.
export async function stopDaemon(child, grace = 20_000) {
  if (!child?.pid || child.exitCode !== null || child.signalCode !== null) return;
  const exited = new Promise(resolve => child.once("exit", resolve));
  child.kill("SIGTERM");
  const timer = setTimeout(() => child.kill("SIGKILL"), grace);
  try { await exited; } finally { clearTimeout(timer); }
}
