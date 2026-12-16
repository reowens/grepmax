import { createRequire } from "node:module";
import { realpathSync } from "node:fs";
import * as path from "node:path";

const registryFile = "data/projects.json";
const daemonLog = "data/logs/daemon.log";
const alternateArgv = "gmaxd-argv.log";

const registrations = new Map([
  ["add no-index", "repo"],
  ["add path no-index", "repo"],
  ["add no-index downloads nothing", "repo"],
  ["add absorb no daemon", "outer"],
  ["add absorb daemon up", "outer"],
]);

const alternateStarts = new Map([
  ["watch gmaxd read-only", { calls: 1, foreground: true, readOnly: true }],
  ["watch gmaxd exec", { calls: 1, foreground: true }],
  ["add absorb no daemon", { calls: 1 }],
  ["add index daemon fails", { calls: 2 }],
]);

function regularFile(body) {
  const mode = (0o666 & ~process.umask()).toString(8);
  return `[${mode}] ${body}`;
}

function idleRegistry(W, name, status) {
  const project = {
    root: path.join(W, name),
    name,
    vectorDim: 384,
    modelTier: "small",
    embedMode: "cpu",
    lastIndexed: "",
    chunkCount: 0,
    status,
  };
  const body = JSON.stringify([project], null, 2) + "\n";
  return status === "registered" ? `[600] ${body}` : regularFile(body);
}

function hasIndexedRepo(run, W, native) {
  const snapshot = run.files[registryFile];
  // A reference command can also be talking to the shared Rust daemon.
  const prefix = native || snapshot?.startsWith("[600] ") ? "[600] " : regularFile("");
  if (!snapshot?.startsWith(prefix)) return false;
  try {
    const entries = JSON.parse(snapshot.slice(prefix.length));
    if (!Array.isArray(entries) || entries.length !== 1) return false;
    const [project] = entries;
    return project?.root === path.join(W, "repo") &&
      project.name === "repo" && project.status === "indexed" &&
      project.lastIndexed === "<iso>" && Number.isSafeInteger(project.chunkCount) &&
      project.chunkCount > 0;
  } catch {
    return false;
  }
}

function referenceDaemonArgs(reference, ctx, readOnly) {
  const ortPackage = realpathSync(createRequire(reference.entry).resolve("onnxruntime-node/package.json"));
  const ort = path.join(path.dirname(ortPackage), "bin/napi-v6", process.platform, process.arch, "libonnxruntime.so.1");
  return [
    "serve", "--store", path.join(ctx.data, "lancedb"),
    "--socket", path.join(ctx.data, "daemon.sock"),
    "--models", path.join(ctx.home, ".gmax/models"), "--ort-lib", ort,
    "--meta", path.join(ctx.data, "cache/meta.lmdb"), "--control", "1",
    "--daemon-version", reference.version, ...(readOnly ? ["--read-only", "1"] : []),
  ].join(" ") + "\n";
}

function resetProgress(stdout) {
  const lines = stdout.split("\n");
  if (lines.shift() !== "Resetting index..." || lines.pop() !== "") return false;
  // Both clients talk to the harness's native daemon, which emits progress at
  // most once per 100 ms. Each may see a different subset of these three files.
  const files = ["  → README.md", "  → src/a.ts", "  → src/deep/b.py"];
  return new Set(lines).size === lines.length && lines.every(line => files.includes(line));
}

// Four failed in-process indexing fixtures can also replace projects.json.
// The reference decorates failed-file diagnostics with Error: and V8 stacks.
// Check the complete failure list and the native messages against the pin.
export function registryFailureMatches(c, node, rust) {
  const gemma = c.name === "add index gemma2 no daemon" || c.name === "add index gemma2 respawn limit";
  if (!gemma && c.name !== "add index standard bypassed" && c.name !== "index standard bypassed") return false;
  if (node.code !== 1 || rust.code !== 1 || node.stdout !== rust.stdout) return false;

  const files = ["README.md", "src/a.ts", "src/deep/b.py"];
  if (c.name === "add index gemma2 respawn limit")
    files.push(...Array.from({ length: 12 }, (_, i) => `src/f${i}.ts`));
  files.sort();
  const reference = node.stderr.split("\n").map(line =>
    line.replace(/^(\[sync\] Failed to process .+?: )Error: /, "$1"));
  const native = rust.stderr.split("\n");
  const failures = lines => lines.filter(line => line.startsWith("[sync] Failed to process ")).sort();
  const actual = failures(native);
  const expected = failures(reference);
  const diagnostic = gemma ? "Error: Gemma profile requires the configured gemma2 tier" : "Granite ONNX model not found:";
  return rust.stderr.includes(diagnostic) &&
    native.includes(`[index] Embed: 0 new, 0 cached, ${files.length} failed`) &&
    actual.length === files.length && expected.length === files.length &&
    actual.every((line, i) => line === expected[i] && line.startsWith(`[sync] Failed to process ${files[i]}: `)) &&
    native.every(line => reference.includes(line));
}

// Match only the version field emitted by the client in these watch cases.
// Keep both raw replies and compare all remaining bytes and effects.
function watchVersionExpectation({ c, node, rust, fileDiffs, reference, candidate }) {
  let prefix;
  let exit = 0;
  if (c.foreground && c.name.startsWith("watch daemon foreground, ")) {
    prefix = version => `{"ready":true,"version":"${version}",`;
  } else if (c.name === "watch daemon bg, other version") {
    prefix = version => `Daemon version mismatch (${c.daemonVersion} → ${version}), restarting...\n`;
    exit = 1;
  } else if (c.name === "watch restart, no daemon" || c.name === "watch restart, daemon up") {
    const first = c.name === "watch restart, no daemon" ? "No daemon was running." : "Stopped daemon (PID <pid>).";
    prefix = version => `${first}\nDaemon started (PID <pid>, v${version},`;
  } else {
    return null;
  }
  const misses = [];
  const before = prefix(reference.version);
  const after = prefix(candidate.version);
  if (!node.stdout.startsWith(before) || !rust.stdout.startsWith(after)) misses.push("watch client version");
  if (node.stdout.slice(before.length) !== rust.stdout.slice(after.length)) misses.push("watch reply");
  if (node.code !== exit || rust.code !== exit || node.signal || rust.signal) misses.push("watch exit");
  if (node.stderr !== rust.stderr || fileDiffs.length || node.handoffs.length || rust.handoffs.length)
    misses.push("watch stderr, files or handoffs");
  return { reason: "Each watch client reports its own version", misses };
}

export function lifecycleExpectation({ c, ctx, node, rust, fileDiffs, reference, candidate, W }) {
  const watch = watchVersionExpectation({ c, node, rust, fileDiffs, reference, candidate });
  if (watch) return watch;
  const idle = registrations.get(c.name);
  const alternate = alternateStarts.get(c.name);
  const reset = c.name === "index reset verbose";
  if (!idle && !alternate && !reset) return null;

  const misses = [];
  const expectedFileDiffs = new Set();
  const nativeExit = alternate?.foreground ? 2 : 0;
  if (node.code !== 0 || node.signal !== null) misses.push("reference exit");
  if (rust.code !== nativeExit || rust.signal !== null) misses.push("native exit");
  if (node.handoffs.length || rust.handoffs.length) misses.push("unexpected Node handoff");

  if (idle) {
    expectedFileDiffs.add(registryFile);
    if (node.files[registryFile] !== idleRegistry(W, idle, "pending")) misses.push("reference pending registration");
    if (rust.files[registryFile] !== idleRegistry(W, idle, "registered")) misses.push("native idle registration");
    const absorption = idle === "outer" ? "Absorbing 2 sub-project(s): a, b\n" : "";
    const stdout = absorption + `Registered ${idle}. Run \`gmax index\` when ready to index.\n`;
    if (node.stdout !== stdout || rust.stdout !== stdout) misses.push("registration stdout");
    if (node.stderr || rust.stderr) misses.push("registration stderr");
    if (c.downloads && [node, rust].some(run => Object.keys(run.files).some(file => file.startsWith("dl/"))))
      misses.push("idle registration downloaded assets");
  }

  if (!c.daemon) {
    const controlFiles = ["data/daemon.sock", "data/daemon.pid", "data/daemon.lock", "data/daemon.draining",
      "data/daemon.lock.lock/", "data/watch-leases.json", "stub-calls.log"];
    for (const [side, run] of [["reference", node], ["native", rust]]) {
      for (const file of controlFiles) {
        if (file in run.files) misses.push(`${side} unexpected ${file}`);
      }
    }
  }

  if (alternate) {
    expectedFileDiffs.add(alternateArgv);
    if (node.files[alternateArgv] !== regularFile(referenceDaemonArgs(reference, ctx, alternate.readOnly).repeat(alternate.calls)))
      misses.push("reference alternate daemon argv");
    if (alternateArgv in rust.files) misses.push("native executed the incompatible daemon");

    const denial = stub => `config.json sets gmaxd to ${stub}: ${stub} is incompatible with ${candidate.root}: wrong type or size for ${stub}`;
    if (alternate.foreground) {
      if (node.stdout || node.stderr || rust.stdout) misses.push("foreground daemon streams");
      if (rust.stderr !== `gmax: ${denial("<W>/stub-gmaxd")}; no daemon was started\n`) misses.push("native daemon identity refusal");
      if (daemonLog in node.files || daemonLog in rust.files) misses.push("unexpected background daemon log");
    } else {
      expectedFileDiffs.add(daemonLog);
      const started = `Daemon started (PID: <pid>, log: ${path.join(ctx.data, "logs/daemon.log")})\n`;
      const refused = `Failed to start daemon: ${denial(path.join(W, "stub-gmaxd"))}\n`;
      if (node.files[daemonLog] !== regularFile(started.repeat(alternate.calls))) misses.push("reference daemon startup log");
      if (rust.files[daemonLog] !== regularFile(refused.repeat(alternate.calls))) misses.push("native daemon identity log");
    }
  } else if (!c.daemon && [node, rust].some(run => daemonLog in run.files || alternateArgv in run.files)) {
    misses.push("unexpected daemon start during idle registration");
  }

  if (c.name === "add index daemon fails") {
    if (node.stdout || rust.stdout || node.stderr !== rust.stderr ||
        !node.stderr.includes("[index] Embed: 3 new, 0 cached, 0 failed\n"))
      misses.push("local indexing streams");
    if (!hasIndexedRepo(node, W, false) || !hasIndexedRepo(rust, W, true)) misses.push("local indexing registry");
  }

  if (reset) {
    if (!resetProgress(node.stdout)) misses.push("reference reset progress");
    if (!resetProgress(rust.stdout)) misses.push("native reset progress");
    if (node.stderr !== "[index] Scanning...\n" || rust.stderr !== node.stderr) misses.push("reset scan diagnostic");
    if (!hasIndexedRepo(node, W, false) || !hasIndexedRepo(rust, W, true)) misses.push("reset registry");
    if ([node, rust].some(run => alternateArgv in run.files)) misses.push("unexpected alternate daemon start");
  }

  for (const { file } of fileDiffs) {
    if (!expectedFileDiffs.has(file)) misses.push(`unexpected file change: ${file}`);
  }
  const reason = reset ? "Reset reports sampled file progress; full-text maintenance is separate"
    : idle && alternate ? "Register without queueing indexing and reject the incompatible alternate daemon"
    : idle ? "Register the project without queueing indexing"
    : "Reject an alternate daemon that does not match the installed payload";
  return { reason, misses };
}
