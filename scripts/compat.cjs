// The disposable overlay is only for white-box tests. Never use it as the oracle.
const { execFileSync, spawn } = require("node:child_process");
const { once } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { pin } = require("../crates/gmaxd/check/cli/inputs.mjs");
const root = path.resolve(__dirname, "..");

const skip = new Set([".env", ".env.local", "node_modules"]);
function copy(source, dest) {
  fs.cpSync(source, dest, { recursive: true, filter: file =>
    !skip.has(path.basename(file)) && !fs.lstatSync(file).isSymbolicLink() });
}

// Resolve a changed path in the same order as the initial copy. Removing a
// compatibility edit must reveal the shared or pinned version underneath.
function refresh(layers, dest, relative) {
  if (!relative || path.isAbsolute(relative)) return;
  let to = dest;
  for (const part of relative.split(path.sep)) {
    if (!part || part === "." || part === ".." || skip.has(part)) return;
    to = path.join(to, part);
    if (fs.lstatSync(to, { throwIfNoEntry: false })?.isSymbolicLink()) return;
    layers = layers.map(dir => path.join(dir, part)).filter(file => {
      const stat = fs.lstatSync(file, { throwIfNoEntry: false });
      return stat && !stat.isSymbolicLink();
    });
  }
  const latest = layers.at(-1);
  if (latest && fs.lstatSync(latest).isFile() &&
      !fs.lstatSync(to, { throwIfNoEntry: false })?.isDirectory()) return copy(latest, to);
  fs.rmSync(to, { recursive: true, force: true });
  for (const source of layers) copy(source, to);
}

function mount(dest, sources, watchers, baseline) {
  const layers = baseline ? [baseline, ...sources] : sources;
  for (const dir of layers) copy(dir, dest);
  if (!watchers) return;
  for (const source of sources) {
    watchers.push(fs.watch(source, { recursive: true }, (_, relative) => {
      try { refresh(layers, dest, relative); }
      catch (error) { if (error.code !== "ENOENT") throw error; }
    }));
  }
}

async function run(tool, ...args) {
  if (!["vitest", "tsc"].includes(tool)) throw new Error("Expected vitest or tsc");
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-compat-"));
  const workspace = path.join(dir, "workspace");
  const baseline = path.join(dir, "src");
  const watchers = [];
  try {
    const archive = path.join(dir, "legacy.tar");
    const source = process.env.GMAX_TS_REFERENCE ? require("./reference.cjs").corpus() : root;
    execFileSync("git", ["--no-replace-objects", "-C", source, "archive", "-o", archive, pin, "src"]);
    execFileSync("tar", ["-xf", archive, "-C", dir]);
    fs.unlinkSync(archive);
    fs.mkdirSync(workspace);
    const watch = tool === "vitest" && args.includes("--watch") ? watchers : undefined;
    mount(path.join(workspace, "src"), [path.join(root, "src"), path.join(root, "compat/src")], watch, baseline);
    mount(path.join(workspace, "tests"), [path.join(root, "tests")], watch);
    for (const file of ["package.json", "tsconfig.json", "tsconfig.tests.json", "vitest.config.mts"])
      fs.copyFileSync(path.join(root, file), path.join(workspace, file));
    for (const name of ["node_modules", "scripts", "crates", "plugins", "grammars", "licenses",
      ".claude-plugin", "lance-maintenance", "mlx-embed-server", "private", "README.md", "DOCUMENT-SEARCH.md"]) {
      const source = path.join(root, name);
      if (fs.existsSync(source)) fs.symlinkSync(source, path.join(workspace, name));
    }
    const child = spawn(path.join(root, "node_modules/.bin", tool), args, {
      cwd: workspace, stdio: "inherit", env: { ...process.env, GMAX_BIN: path.resolve(root, process.env.GMAX_BIN || "dist/gmax") },
    });
    for (const signal of ["SIGINT", "SIGTERM"]) process.once(signal, () => child.kill(signal));
    const [code] = await once(child, "close");
    process.exitCode = code ?? 1;
  } finally {
    for (const watcher of watchers) watcher.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

module.exports = { mount, refresh };
if (require.main === module)
  run(...process.argv.slice(2)).catch(error => { console.error(error.message); process.exitCode = 1; });
