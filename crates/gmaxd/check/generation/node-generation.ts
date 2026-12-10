// Node's side of the R6-2f check: gmax's own embedding-generation.ts,
// embedding-status.ts, readGlobalConfig and the project registry, answering
// what `gmaxd generation` answers, in the same shape.
//
//   tsx node-generation.ts home <dir>        1 JSON line for a gmax home
//   tsx node-generation.ts cases <jsonl>     1 answer line per case line
//
// A case's `contract` text stands in for mlx-embed-server/gemma-contract.json:
// the parsed object is placed in require.cache under the contract's path and
// gmax's modules are loaded fresh, so gemma2.ts digests it as it would the file.
// Run with HOME and GMAX_HOME set to scratch folders.
import * as fs from "node:fs";
import Module from "node:module";
import * as os from "node:os";
import * as path from "node:path";

if (!process.env.HOME || !process.env.GMAX_HOME) {
  process.stderr.write("node-generation: set HOME and GMAX_HOME to scratch folders\n");
  process.exit(2);
}
if (path.resolve(process.env.HOME) === os.userInfo().homedir) {
  process.stderr.write("node-generation: HOME is the live one\n");
  process.exit(2);
}

const gmax = path.resolve(__dirname, "../../../..");
const contractPath = path.join(gmax, "mlx-embed-server/gemma-contract.json");

type Mods = {
  gen: typeof import("../../../../src/lib/index/embedding-generation");
  status: typeof import("../../../../src/lib/index/embedding-status");
  registry: typeof import("../../../../src/lib/utils/project-registry");
  config: typeof import("../../../../src/lib/index/index-config");
  CHUNKER_VERSION: number;
};

function load(contract?: string): Mods {
  for (const key of Object.keys(require.cache)) {
    if (key.startsWith(path.join(gmax, "src")) || key === contractPath) delete require.cache[key];
  }
  if (contract !== undefined) {
    const m = new Module(contractPath);
    m.filename = contractPath;
    m.loaded = true;
    m.exports = JSON.parse(contract);
    require.cache[contractPath] = m;
  }
  return {
    gen: require(path.join(gmax, "src/lib/index/embedding-generation")),
    status: require(path.join(gmax, "src/lib/index/embedding-status")),
    registry: require(path.join(gmax, "src/lib/utils/project-registry")),
    config: require(path.join(gmax, "src/lib/index/index-config")),
    CHUNKER_VERSION: require(path.join(gmax, "src/config")).CONFIG.CHUNKER_VERSION,
  };
}

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function homeStatus(m: Mods, home: string) {
  const config = m.config.readGlobalConfig(home);
  const out: Record<string, unknown> = { home };
  let configured: ReturnType<Mods["gen"]["resolveEmbeddingGeneration"]> | null = null;
  try {
    configured = m.gen.resolveEmbeddingGeneration(config);
    out.configured = configured;
    out.mark = m.gen.embeddingGenerationMark(configured);
  } catch (err) {
    out.error = message(err);
  }
  try {
    out.projects = m.registry.listProjects(home).map((p) => {
      const row: Record<string, unknown> = { root: p.root, name: p.name };
      try {
        const s = m.status.projectEmbeddingStatus(p, config);
        row.state = s.state;
        row.built = s.built?.fingerprint ?? null;
      } catch (err) {
        row.error = message(err);
      }
      row.target = m.status.migrationTarget(p, configured);
      return row;
    });
  } catch (err) {
    out.registryError = message(err);
  }
  return out;
}

// isProjectEntry is not exported; registerProject is the only path to it, so
// an entry is checked by loading a 1-entry registry from a scratch home.
function isEntry(m: Mods, value: unknown): boolean {
  const dir = fs.mkdtempSync(path.join(process.env.GMAX_HOME as string, "entry-"));
  try {
    fs.writeFileSync(path.join(dir, "projects.json"), JSON.stringify([value]));
    m.registry.listProjects(dir);
    return true;
  } catch {
    return false;
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function answer(defaults: Mods, c: Record<string, any>): unknown {
  const m = c.contract === undefined ? defaults : load(c.contract);
  if ("fingerprint" in c) return m.gen.computeEmbeddingFingerprint(c.fingerprint);
  if ("resolve" in c) return m.gen.resolveEmbeddingGeneration(c.resolve);
  if ("mark" in c) {
    return c.mark.chunkerVersion === undefined
      ? m.gen.embeddingGenerationMark(c.mark)
      : m.gen.embeddingGenerationMark(c.mark, c.mark.chunkerVersion);
  }
  if ("onnxFallback" in c) return m.gen.isOnnxFallbackCompatible(c.onnxFallback);
  if ("canMigrate" in c) return m.gen.canMigrateInPlace(c.canMigrate[0], c.canMigrate[1]);
  if ("compare" in c) {
    if (!isEntry(m, c.compare.persisted)) throw new Error("case: invalid persisted entry");
    const configured = m.gen.resolveEmbeddingGeneration(c.compare.configured);
    const r =
      c.compare.chunkerVersion === undefined
        ? m.gen.compareEmbeddingGeneration(c.compare.persisted, configured)
        : m.gen.compareEmbeddingGeneration(c.compare.persisted, configured, c.compare.chunkerVersion);
    return { built: r.built, state: r.state };
  }
  if ("entry" in c) return isEntry(m, c.entry);
  if ("migrationTarget" in c) {
    const p = c.migrationTarget.project ?? undefined;
    if (p !== undefined && !isEntry(m, p)) throw new Error("case: invalid project entry");
    const configured = m.gen.resolveEmbeddingGeneration(c.migrationTarget.configured);
    return m.status.migrationTarget(p, configured);
  }
  throw new Error("case: no known function");
}

const [mode, arg] = process.argv.slice(2);
const defaults = load();
if (defaults.CHUNKER_VERSION !== 7) throw new Error(`CHUNKER_VERSION is ${defaults.CHUNKER_VERSION}`);
if (mode === "home" && arg) {
  process.stdout.write(`${JSON.stringify(homeStatus(defaults, path.resolve(arg)))}\n`);
} else if (mode === "cases" && arg) {
  for (const line of fs.readFileSync(arg, "utf8").split("\n")) {
    if (!line.trim()) continue;
    let out: unknown;
    try {
      out = { ok: answer(defaults, JSON.parse(line)) };
    } catch (err) {
      out = { error: message(err) };
    }
    process.stdout.write(`${JSON.stringify(out)}\n`);
  }
} else {
  process.stderr.write("usage: node-generation.ts home <dir> | cases <jsonl>\n");
  process.exit(2);
}
