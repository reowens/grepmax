// Node's side of the R6-3a2 registry check: 1 operation through gmax's own
// project-registry.ts, answered as `gmaxd registry --op` answers it.
//
//   GMAX_HOME=<home> tsx node-registry.ts '<op json>'
//
// GMAX_HOME must be a scratch folder: PATHS.globalRoot (the registry's home)
// is read from it when the module loads.
import * as os from "node:os";
import * as path from "node:path";

const home = process.env.GMAX_HOME;
if (!home || path.resolve(home) === path.join(os.userInfo().homedir, ".gmax")) {
  process.stderr.write("node-registry: set GMAX_HOME to a scratch folder\n");
  process.exit(2);
}

const registry = require("../../../../src/lib/utils/project-registry") as typeof import("../../../../src/lib/utils/project-registry");
const generation = require("../../../../src/lib/index/embedding-generation") as typeof import("../../../../src/lib/index/embedding-generation");

function apply(op: Record<string, unknown>): unknown {
  switch (op.op) {
    case "register":
      registry.registerProject(op.entry as never);
      return { ok: true };
    case "stamp": {
      const stamp: Record<string, unknown> = {
        root: op.root,
        generation: generation.resolveEmbeddingGeneration({ modelTier: "small" }),
        embedMode: op.embedMode ?? "cpu",
        chunkCount: op.chunkCount ?? 0,
        chunkerVersion: op.chunkerVersion ?? 0,
      };
      for (const k of ["name", "indexedAt", "expectedFingerprint", "expectedRebuildId"]) {
        if (k in op) stamp[k] = op[k];
      }
      return { ok: true, entry: registry.stampProjectFullSync(stamp as never) };
    }
    case "remove":
      registry.removeProject(op.root as string);
      return { ok: true };
    case "list":
      return { ok: true, entries: registry.listProjects() };
    default:
      throw new Error(`unknown op ${JSON.stringify(op.op)}`);
  }
}

let answer: unknown;
try {
  answer = apply(JSON.parse(process.argv[2] ?? "null"));
} catch (err) {
  const e = err as Error & { code?: string };
  answer = e.code === "PROJECT_REGISTRY_CONFLICT" ? { ok: false, error: e.message, code: e.code } : { ok: false, error: e.message };
}
process.stdout.write(`${JSON.stringify(answer)}\n`);
