import { realpathSync } from "node:fs";
import path from "node:path";
import { installationExpectation } from "../inputs.mjs";
import { nativeOpenCodeEntry, setupAdapterMisses } from "./adapters.mjs";

const setupCases = new Set([
  "setup stdin closed", "setup enter", "setup down enter", "setup vim keys", "setup wrap up",
  "setup newline does not submit", "setup y at select", "setup ctrl-c", "setup escape", "setup escape then down",
  "setup ctrl-d", "setup ctrl-d then enter", "setup text ctrl-d", "setup second read no",
  "setup second read yes", "setup second read enter", "setup second read toggle enter",
  "setup second read escape", "setup second read ctrl-c", "setup standard gpu stored",
  "setup tier changed", "setup tier changed no dim", "setup mode changed", "setup mode null", "setup gemma2 stored",
  "setup unknown tier", "setup bad json", "setup array config", "setup TERM linux", "setup accessible",
  "setup force color", "setup grammar missing", "setup home missing", "setup home read-only", "setup daemon up",
  "setup downloads models", "setup downloads one model's onnx files", "setup downloads grammars",
  "setup updates a stale grammar", "setup grammar fails", "setup model missing upstream",
  "setup skiplist", "setup skiplist missing upstream", "setup worker skiplist missing upstream",
]);
const setupAdapters = new Set(["setup second read yes", "setup second read enter", "setup standard gpu stored"]);

function replaceOnce(text, before, after) {
  const index = text.indexOf(before);
  if (index === -1 || index !== text.lastIndexOf(before)) return null;
  return text.slice(0, index) + after + text.slice(index + before.length);
}

function expectedStdout(c, stdout, adapter, reference, candidate, bin) {
  const { guidance, help, repairHelp } = installationExpectation(candidate.root);
  const helpOption = "  -h, --help  display help for command\n";
  if (c.name === "setup help") {
    if (!stdout.startsWith("Usage: gmax setup [options]\n") || !stdout.endsWith(helpOption)) return null;
    return `${stdout}\n${help}\n`;
  }
  if (c.name === "repair help") {
    if (!stdout.startsWith("Usage: gmax repair [options]\n")) return null;
    const repairNotes = "The shared LanceDB `chunks` table is fixed-width at creation.";
    return replaceOnce(stdout, `${helpOption}\n${repairNotes}`, `${helpOption}\n${repairHelp}\n\n${repairNotes}`);
  }

  const linux = c.name === "setup TERM linux";
  const intro = `${linux ? "T" : "┌"}  gmax setup\n`;
  if (!stdout.startsWith(intro) || stdout.includes(guidance)) return null;
  const note = linux ? `|\n•  ${guidance}\n` : `│\n●  ${guidance}\n`;
  const withGuidance = intro + note + stdout.slice(intro.length);
  if (!adapter) return withGuidance;

  const stub = path.join(path.dirname(bin), "stubs", "gmax");
  const entry = nativeOpenCodeEntry(candidate.root, stub);
  return replaceOnce(withGuidance, `\nInstalling plugin from ${reference.root}\n   Resolved gmax binary: ${stub}\n`,
    `\nInstalling plugin from ${candidate.root}\n   Resolved gmax binary: ${entry}\n`);
}

const escapeRegex = value => value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
function frame(name, file, suffix = "") {
  const location = `${escapeRegex(file)}:\\d+:\\d+`;
  const source = name ? `${escapeRegex(name)} \\(${location}\\)` : location;
  return new RegExp(`^    at ${source}${escapeRegex(suffix)}(?![\\s\\S])`);
}

function matchesLines(text, expected) {
  const lines = text.split("\n");
  return lines.length === expected.length && expected.every((line, i) =>
    typeof line === "string" ? lines[i] === line : line.test(lines[i]));
}

// These cases have the same diagnostics with V8's stack and exception
// metadata attached on the pinned side. Name each permitted frame in order.
function setupDiagnostics(c, adapter, reference) {
  const dist = file => path.join(reference.root, "dist", file);
  const next = "    at Generator.next (<anonymous>)";
  const tick = frame("process.processTicksAndRejections", "node:internal/process/task_queues");

  if (adapter) {
    const header = ["❌ Error installing plugin:", "SyntaxError: Unexpected end of JSON input"];
    const tail = ["", "Troubleshooting:",
      "- Ensure you have Claude Code version 2.0.36 or higher installed",
      "- Try running: claude plugin marketplace list",
      "❌ Error installing Codex plugin: SyntaxError: Unexpected end of JSON input", ""];
    const script = dist("commands/claude-code.js");
    const stack = [...header, "    at JSON.parse (<anonymous>)", frame("parseList", script), frame(null, script),
      next, frame("fulfilled", script)];
    return {
      rust: [...header, ...tail],
      node: [...stack, ...tail],
      // V8 sometimes includes the task queue that resumed the final promise.
      nodeWithTick: [...stack, tick, ...tail],
    };
  }
  if (c.name === "setup home read-only") {
    const message = "Error: EACCES: permission denied, mkdir '<W>/data/lancedb'";
    const setup = dist("commands/setup.js");
    return {
      rust: [message, ""],
      node: [/^node:fs:\d+$/, "  const result = binding.mkdir(", "                         ^", "", message,
        frame("Object.mkdirSync", "node:fs"), frame("ensureProjectPaths", dist("lib/utils/project-root.js")),
        frame(null, setup), next, frame("fulfilled", setup, " {"), "  errno: -13,", "  code: 'EACCES',",
        "  syscall: 'mkdir',", "  path: '<W>/data/lancedb'", "}", "", `Node.js ${reference.node}`, ""],
    };
  }
  if (c.name === "setup grammar fails") {
    const messages = [
      "  Error installing python: Error: Failed to download https://github.com/tree-sitter/tree-sitter-python/releases/download/v0.25.0/tree-sitter-python.wasm: HTTP 503",
      "  Error installing go: Error: go grammar does not match its pinned sha256",
    ];
    const loader = dist("lib/index/grammar-loader.js");
    return { rust: [...messages, ""], node: [...messages.flatMap(message =>
      [message, frame(null, loader), next, frame("fulfilled", loader), tick]), ""] };
  }
  if (c.name === "setup model missing upstream") {
    const transformers = realpathSync(path.join(reference.root, "node_modules/@huggingface/transformers/dist/transformers.node.cjs"));
    const message = 'Could not locate file: "https://huggingface.co/onnx-community/granite-embedding-small-english-r2-ONNX/resolve/main/config.json".';
    const header = ["- Downloading models (first run)...", `Worker failed to download models: ModelFileNotFoundError: ${message}`];
    const tail = ["✖ Failed to download models", `Error: ${message}`];
    return {
      rust: [...header, ...tail, ""],
      node: [...header, frame("handleError", transformers), frame("loadResourceFile", transformers), tick,
        ...["getModelFile", "getModelText", "getModelJSON", "loadConfig", "_PretrainedConfig.from_pretrained", "get_model_files"]
          .map(name => frame(`async ${name}`, transformers)),
        frame("async get_files", transformers, " {"), "  status: 404", "}", ...tail,
        frame("Worker.<anonymous>", dist("lib/setup/model-loader.js")), frame("Worker.emit", "node:events"),
        frame("MessagePort.<anonymous>", "node:internal/worker"),
        frame("[nodejs.internal.kHybridDispatch]", "node:internal/event_target"),
        frame("MessagePort.<anonymous>", "node:internal/per_context/messageport"), ""],
    };
  }
  let lines = [""];
  if (c.name === "setup home missing") lines = ["- Preparing gmax directories...", "✔ Directories ready", ""];
  if (["setup downloads models", "setup downloads one model's onnx files", "setup worker skiplist missing upstream"].includes(c.name)) {
    lines = ["- Downloading models (first run)...", "✔ Models downloaded and ready", ""];
    if (c.name === "setup worker skiplist missing upstream") {
      lines.splice(1, 0, "⚠️ Failed to download skiplist.json from https://huggingface.co/ryandono/mxbai-edge-colbert-v0-17m-onnx-int8/resolve/main/skiplist.json: HTTP 404: Not Found");
    }
  }
  return { node: lines, rust: lines };
}

export function guidanceExpectation({ c, ctx, node, rust, fileDiffs, reference, candidate, bin, W }) {
  const help = c.argv.length === 2 && c.argv[1] === "--help" &&
    ((c.name === "setup help" && c.argv[0] === "setup") || (c.name === "repair help" && c.argv[0] === "repair"));
  if (!help && !(c.argv.length === 1 && c.argv[0] === "setup" && setupCases.has(c.name))) return null;

  const misses = [];
  const adapter = setupAdapters.has(c.name);
  const code = adapter || ["setup home read-only", "setup model missing upstream"].includes(c.name) ? 1 : 0;
  const stdout = expectedStdout(c, node.stdout, adapter, reference, candidate, bin);
  if (stdout === null) misses.push("reference stdout");
  else if (rust.stdout !== stdout) misses.push("native stdout outside the expected installation guidance");

  const diagnostics = setupDiagnostics(c, adapter, reference);
  for (const [side, run] of Object.entries({ node, rust })) {
    if (run.code !== code || run.signal !== null) misses.push(`${side} exit`);
    if (run.handoffs.length !== 0) misses.push(`${side} Node handoff`);
    if (!matchesLines(run.stderr, diagnostics[side]) &&
        !(side === "node" && diagnostics.nodeWithTick && matchesLines(run.stderr, diagnostics.nodeWithTick)))
      misses.push(`${side} stderr`);
  }

  if (adapter) misses.push(...setupAdapterMisses({ c, ctx, node, rust, fileDiffs, reference, candidate, bin, W }));
  else if (fileDiffs.length !== 0) misses.push("files or modes");

  return { reason: adapter ? "Installation guidance and adapter output" : "Installation guidance", misses };
}
