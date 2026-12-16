// First-run download cases for differ.mjs. A case with `downloads` runs
// with home/.gmax/models and grammars as real folders (never the shared
// fixture's, which other runs read), seeded by its own setup, and with
// ../download-stub.mjs standing in for huggingface.co and github.com: both
// sides get GMAX_DOWNLOAD_ORIGIN, and Node's CLI download-preload.mjs.
//
// `downloads` is a function given helpers for the stub's tree, a copy of a
// template built once per run from the fixture's models and the grammars
// at their release URLs (status(rel, code) answers a status, drop(rel)
// makes it a 404, put(rel, body) serves other bytes). What each side
// downloaded is compared as a listing of the two folders, each file by
// mode and sha256.
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import { createRequire } from "node:module";
import * as path from "node:path";

const STUB = new URL("../download-stub.mjs", import.meta.url).pathname;
export const PRELOAD = new URL("../download-preload.mjs", import.meta.url).pathname;
const MODELS = ["onnx-community/granite-embedding-small-english-r2-ONNX", "ryandono/mxbai-edge-colbert-v0-17m-onnx-int8"];

/// The stub's tree for every case, built once.
export function template(out, gmax, fixture) {
  const root = path.join(out, "dl-template");
  if (fs.existsSync(root)) return root;
  const building = fs.mkdtempSync(path.join(out, "dl-template-"));
  try {
    for (const id of MODELS) {
      const dir = path.join(building, "huggingface.co", id, "resolve");
      fs.mkdirSync(dir, { recursive: true });
      fs.cpSync(path.join(fixture, "home", ".gmax", "models", id), path.join(dir, "main"),
        { recursive: true, mode: fs.constants.COPYFILE_FICLONE });
    }
    const { LANGUAGES } = createRequire(import.meta.url)(path.join(gmax, "dist", "lib", "core", "languages.js"));
    for (const { grammar } of LANGUAGES) {
      if (!grammar?.url) continue;
      const dest = path.join(building, grammar.url.slice("https://".length));
      fs.mkdirSync(path.dirname(dest), { recursive: true });
      fs.copyFileSync(path.join(fixture, "home", ".gmax", "grammars", `tree-sitter-${grammar.name}.wasm`), dest);
    }
    fs.renameSync(building, root);
  } finally {
    fs.rmSync(building, { recursive: true, force: true });
  }
  return root;
}

/// A case's copy of the template, changed by its `downloads` function.
function caseRoot(out, tmpl, mutate) {
  const root = path.join(out, "dl-case");
  fs.rmSync(root, { recursive: true, force: true });
  const copy = spawnSync("cp", ["-al", tmpl, root], { encoding: "utf8" });
  if (copy.error || copy.status !== 0) throw copy.error ?? new Error(`Cannot prepare download fixture: ${copy.stderr}`);
  const at = (rel) => path.join(root, rel);
  mutate({
    drop: (rel) => fs.rmSync(at(rel), { force: true }),
    status: (rel, code) => (fs.rmSync(at(rel), { force: true }), fs.writeFileSync(`${at(rel)}.status`, String(code))),
    put: (rel, body) => (fs.rmSync(at(rel), { force: true }), fs.writeFileSync(at(rel), body)),
  });
  return root;
}

/// Starts the stub for one side; sets the env and returns its pid.
export function startStub(out, tmpl, c, env, log) {
  const root = caseRoot(out, tmpl, c.downloads);
  const portFile = path.join(out, "dl-port");
  fs.rmSync(portFile, { force: true });
  const child = spawn(process.execPath, [STUB, "--root", root, "--log", log, "--port-file", portFile, "--ttl", "150000"], { detached: true, stdio: "ignore" });
  child.unref();
  for (let i = 0; i < 100 && !fs.existsSync(portFile); i++) spawnSync("sleep", ["0.1"]);
  if (!fs.existsSync(portFile)) {
    child.kill("SIGKILL");
    throw new Error("Download stub did not report its port");
  }
  env.GMAX_DOWNLOAD_ORIGIN = `http://127.0.0.1:${fs.readFileSync(portFile, "utf8")}`;
  env.NODE_OPTIONS = `--import ${PRELOAD}`;
  return child.pid;
}

/// home/.gmax/models and grammars as empty folders of the case's own.
export function realDirs(ctx) {
  for (const name of ["models", "grammars"]) {
    const p = path.join(ctx.home, ".gmax", name);
    fs.rmSync(p, { recursive: true, force: true });
    fs.mkdirSync(p);
  }
}

/// Copy the models so case writes and scratch cleanup cannot change the fixture.
export function seedModels(ctx, skip = []) {
  const from = path.join(ctx.FIXTURE, "home", ".gmax", "models");
  const to = path.join(ctx.home, ".gmax", "models");
  fs.cpSync(from, to, { recursive: true, mode: fs.constants.COPYFILE_FICLONE });
  for (const rel of skip) fs.rmSync(path.join(to, rel), { recursive: true, force: true });
}

/// Links the fixture's grammars in, but for the names in `skip`.
export function seedGrammars(ctx, skip = []) {
  const from = path.join(ctx.FIXTURE, "home", ".gmax", "grammars");
  for (const f of fs.readdirSync(from)) {
    if (!skip.some((s) => f === `tree-sitter-${s}.wasm`)) fs.symlinkSync(path.join(from, f), path.join(ctx.home, ".gmax", "grammars", f));
  }
}

/// The two folders as `dl/<path>`: `[mode] sha256` per file written.
export function listDownloads(ctx) {
  const files = {};
  const base = path.join(ctx.home, ".gmax");
  const walk = (dir) => {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, e.name);
      const key = `dl/${path.relative(base, p).replace(/\.\d+\.tmp$/, ".<pid>.tmp").replace(/\.tmp\.\d+\.[0-9a-z]+$/, ".tmp.<pid>.<rand>")}`;
      if (e.isSymbolicLink()) files[key] = "<fixture link>";
      else if (e.isDirectory()) walk(p);
      else files[key] = `[${(fs.statSync(p).mode & 0o777).toString(8)}] ${createHash("sha256").update(fs.readFileSync(p)).digest("hex").slice(0, 16)}`;
    }
  };
  for (const name of ["models", "grammars"]) if (fs.existsSync(path.join(base, name))) walk(path.join(base, name));
  return files;
}
