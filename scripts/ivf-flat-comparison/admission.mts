import { createHash } from "node:crypto";
import * as fs from "node:fs";
import { createRequire } from "node:module";
import { homedir } from "node:os";
import * as path from "node:path";
import type { EmbeddingGenerationConfig } from "../../src/lib/index/embedding-generation";
import type { WorkerPool } from "../../src/lib/workers/pool";

export const TABLE = "chunks";
export const GIB = 1024 ** 3;
const SDK_VERSION = "0.41.0";

const PROJECTS = ["gmax", "platform"] as const;
type Project = typeof PROJECTS[number];
type Roots = Record<Project, string>;
type Coverage = { name: string; indexedRows: number; unindexedRows: number };
export type Snapshot = {
  schemaVersion: 1;
  sourceStore: string;
  copyMethod: "independent-files" | "reflink";
  sourceVersion: number;
  sourceManifestSha256: string;
  rowCount: number;
  roots: Roots;
  rootFingerprints: Record<Project, string>;
  generation: EmbeddingGenerationConfig;
  gmaxVersion: string;
  searcherSha256: string;
  sdkVersion: string;
  nativePackage: string;
  nativeVersion: string;
  indexes: { path: Coverage; content: Coverage };
  vectorsSha256: string;
  skiplistSha256: string | null;
};
export type Question = {
  id: string;
  project: Project;
  text: string;
  expectedPath: string;
  support: { lines: [number, number]; excerpt: string };
};
type QuestionManifest = {
  schemaVersion: 1;
  seed: number;
  roots: Roots;
  sourceRevisions: Record<Project, string>;
  questions: Question[];
};
type Encoding = Awaited<ReturnType<WorkerPool["encodeQuery"]>>;
type FrozenBundle = {
  schemaVersion: 1;
  sourceVersion: number;
  sourceManifestSha256: string;
  questionManifestSha256: string;
  embeddingFingerprint: string;
  queries: (Encoding & { id: string; text: string })[];
};

export function need(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

export function emit(event: string, data: object): void {
  console.log(JSON.stringify({ event, ...data }));
}

function sha(bytes: Buffer): string {
  return createHash("sha256").update(bytes).digest("hex");
}

function isDigest(value: unknown): value is string {
  return typeof value === "string" && /^[a-f0-9]{64}$/.test(value);
}

function isNatural(value: number): boolean {
  return Number.isSafeInteger(value) && value >= 0;
}

function readRegular(file: string, maxBytes: number): Buffer {
  const handle = fs.openSync(file, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW);
  try {
    const before = fs.fstatSync(handle);
    need(before.isFile() && before.size <= maxBytes, `Invalid input file: ${file}`);
    const bytes = fs.readFileSync(handle);
    const after = fs.fstatSync(handle);
    need(bytes.length === before.size && before.mtimeMs === after.mtimeMs &&
      before.ctimeMs === after.ctimeMs, `Input changed while read: ${file}`);
    return bytes;
  } finally {
    fs.closeSync(handle);
  }
}

function json<T>(file: string, maxBytes: number): { value: T; digest: string } {
  const bytes = readRegular(file, maxBytes);
  return { value: JSON.parse(bytes.toString("utf8")) as T, digest: sha(bytes) };
}

function within(parent: string, child: string): boolean {
  const relative = path.relative(parent, child);
  return relative === "" || (!path.isAbsolute(relative) &&
    relative !== ".." && !relative.startsWith("../"));
}

function canonicalExisting(directory: string): boolean {
  return path.isAbsolute(directory) && fs.realpathSync(directory) === directory;
}

export function requireGuard(): void {
  need(process.platform === "linux" && process.env.GMAX_NO_AUTOSTART === "1",
    "This comparison requires the guarded Linux operation with --no-autostart");
  const group = fs.readFileSync("/proc/self/cgroup", "utf8").trim();
  const guard = path.resolve(import.meta.dirname, "../guard-local-operation.py");
  const guardArgv = fs.readFileSync(`/proc/${process.ppid}/cmdline`, "utf8").split("\0");
  need(/^0::\/(?:[^\n/]+\/)*gmax-operation-[a-f0-9]{32}$/.test(group) &&
    guardArgv.includes(guard) && guardArgv.includes("--no-autostart"),
    "Launch Node directly beneath this checkout's guard-local-operation.py");
  const groupPath = `/sys/fs/cgroup${group.slice(3)}`;
  need(fs.readFileSync(path.join(groupPath, "memory.swap.max"), "utf8").trim() === "0" &&
    fs.readFileSync(path.join(groupPath, "cgroup.procs"), "utf8").trim() === String(process.pid),
    "Expected one adapter process in the owned no-swap cgroup");
}

function productionHomes(sourceStore: string): string[] {
  const home = path.join(homedir(), ".gmax");
  const homes = [home, sourceStore];
  if (process.env.GMAX_HOME) homes.push(path.resolve(process.env.GMAX_HOME));

  let routes: { stores?: { home?: unknown }[] } | undefined;
  try {
    routes = json<typeof routes>(path.join(home, "stores.json"), 1024 * 1024).value;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  if (routes !== undefined) {
    need(Array.isArray(routes?.stores), "Cannot verify configured store homes");
    for (const route of routes.stores) {
      need(typeof route?.home === "string" && path.isAbsolute(route.home),
        "Cannot verify a configured store home");
      homes.push(path.resolve(route.home));
    }
  }
  return homes;
}

function assertNoNestedMount(runDirectory: string): void {
  const mounts = fs.readFileSync("/proc/self/mountinfo", "utf8").trim().split("\n");
  for (const line of mounts) {
    const mount = line.split(" ")[4];
    need(mount?.startsWith("/"), "Mount isolation cannot be verified");
    const decoded = mount.replace(/\\([0-7]{3})/g, (_, octal: string) =>
      String.fromCharCode(Number.parseInt(octal, 8)));
    need(!within(runDirectory, decoded), `Mounted snapshot path refused: ${decoded}`);
  }
}

export function allocatedTree(directory: string, device: number): number {
  let bytes = 0;
  const pending = [directory];
  for (let index = 0; index < pending.length; index++) {
    for (const name of fs.readdirSync(pending[index])) {
      const child = path.join(pending[index], name);
      const entry = fs.lstatSync(child);
      need(entry.dev === device && (entry.isDirectory() || (entry.isFile() && entry.nlink === 1)),
        `Snapshot must have independent local files: ${child}`);
      need(isNatural(entry.blocks), `Unavailable allocated bytes: ${child}`);
      bytes += entry.blocks * 512;
      if (entry.isDirectory()) pending.push(child);
    }
  }
  need(isNatural(bytes), "Invalid allocated bytes");
  return bytes;
}

export function admitPaths(store: string, sourceStore: string, roots: Roots) {
  const runDirectory = path.dirname(store);
  need(path.basename(store) === "lancedb" && canonicalExisting(store),
    "Supply a canonical absolute <private-directory>/lancedb copy");
  for (const home of productionHomes(sourceStore)) {
    const aliases = [home];
    try {
      aliases.push(fs.realpathSync(home));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    for (const alias of aliases) {
      need(!within(alias, runDirectory) && !within(runDirectory, alias),
        "Disposable copy overlaps a production home or source store");
    }
  }
  for (const root of Object.values(roots)) {
    need(!within(root, runDirectory) && !within(runDirectory, root),
      "Place the disposable copy outside both source repositories");
  }
  const owner = process.getuid?.();
  const parent = fs.lstatSync(runDirectory);
  const root = fs.lstatSync(store);
  const tableDirectory = path.join(store, `${TABLE}.lance`);
  const table = fs.lstatSync(tableDirectory);
  need(parent.isDirectory() && parent.uid === owner && (parent.mode & 0o777) === 0o700 &&
    root.isDirectory() && root.uid === owner && root.dev === parent.dev &&
    table.isDirectory() && table.uid === owner && table.dev === root.dev &&
    fs.readdirSync(store).join() === `${TABLE}.lance`,
    "Expected a private owned workspace and one local chunks.lance table");
  fs.accessSync(store, fs.constants.W_OK);
  assertNoNestedMount(runDirectory);
  const allocatedBytes = allocatedTree(store, root.dev);
  const assertIdentity = () => {
    for (const [directory, before] of [[runDirectory, parent], [store, root], [tableDirectory, table]] as const) {
      const current = fs.lstatSync(directory);
      need(current.isDirectory() && current.dev === before.dev && current.ino === before.ino &&
        current.uid === before.uid && current.mode === before.mode,
        `Disposable directory identity changed: ${directory}`);
    }
  };
  return { runDirectory, tableDirectory, device: root.dev, allocatedBytes, assertIdentity };
}

export function validateSourceManifest(tableDirectory: string, snapshot: Snapshot): void {
  // Lance's v1 filenames use the version. V2 uses the inverted u64 version.
  const version = BigInt(snapshot.sourceVersion);
  const reversed = ((1n << 64n) - 1n - version).toString().padStart(20, "0");
  const directory = path.join(tableDirectory, "_versions");
  const matches = [`${version}.manifest`, `${reversed}.manifest`]
    .filter((name) => fs.existsSync(path.join(directory, name)));
  need(matches.length === 1, "Could not uniquely locate the supplied source version's manifest");
  need(sha(readRegular(path.join(directory, matches[0]), 64 * 1024 ** 2)) ===
    snapshot.sourceManifestSha256, "Disposable copy does not match the source manifest digest");
}

export function readInputs(receiptFile: string, manifestFile: string, vectorsFile: string) {
  const { value: snapshot, digest: receiptSha256 } = json<Snapshot>(receiptFile, 64 * 1024);
  need(snapshot?.schemaVersion === 1 &&
    typeof snapshot.sourceStore === "string" && path.isAbsolute(snapshot.sourceStore) &&
    path.resolve(snapshot.sourceStore) === snapshot.sourceStore &&
    ["independent-files", "reflink"].includes(snapshot.copyMethod) &&
    isNatural(snapshot.sourceVersion) && snapshot.sourceVersion > 0 &&
    isNatural(snapshot.rowCount) && snapshot.rowCount >= 500 &&
    isDigest(snapshot.sourceManifestSha256) && isDigest(snapshot.vectorsSha256) &&
    isDigest(snapshot.searcherSha256) &&
    (snapshot.skiplistSha256 === null || isDigest(snapshot.skiplistSha256)),
    "Invalid or incomplete snapshot receipt");
  for (const project of PROJECTS) {
    need(isDigest(snapshot.rootFingerprints?.[project]) &&
      snapshot.rootFingerprints[project] === snapshot.generation?.fingerprint,
      `Snapshot root or embedding fingerprint mismatch for ${project}`);
  }
  for (const index of [snapshot.indexes?.path, snapshot.indexes?.content]) {
    need(index?.name && isNatural(index.indexedRows) && isNatural(index.unindexedRows) &&
      index.indexedRows > 0 && index.indexedRows + index.unindexedRows === snapshot.rowCount,
      "Invalid snapshot scalar or content index coverage");
  }
  const { value: manifest, digest: questionManifestSha256 } =
    json<QuestionManifest>(manifestFile, 64 * 1024);
  need(manifest?.schemaVersion === 1 && Array.isArray(manifest.questions) &&
    manifest.questions.length === 20 && isNatural(manifest.seed) &&
    manifest.seed > 0 && manifest.seed <= 0xffffffff, "Invalid question manifest");
  const texts = new Set<string>();
  let platformDocs = 0;
  for (const project of PROJECTS) {
    const root = manifest.roots?.[project];
    need(typeof root === "string" && path.isAbsolute(root) &&
      path.resolve(root) + "/" === root && !/[\\\0\r\n]/.test(root) &&
      snapshot.roots?.[project] === root, `Snapshot root prefix mismatch for ${project}`);
    const revision = manifest.sourceRevisions?.[project];
    need(typeof revision === "string" && /^[a-f0-9]{40}$/.test(revision),
      `Missing committed label revision for ${project}`);
    const questions = manifest.questions.filter((question) => question?.project === project);
    need(questions.length === 10, `Expected ten questions for ${project}`);
    for (const [index, question] of questions.entries()) {
      const file = question.expectedPath;
      const lines = question.support?.lines;
      need(question.id === `${project}-${String(index + 1).padStart(2, "0")}` &&
        typeof question.text === "string" && question.text.trim() === question.text &&
        question.text.length > 0 && !texts.has(question.text) &&
        typeof file === "string" && !path.isAbsolute(file) && path.normalize(file) === file &&
        !file.startsWith("../") && !file.includes("\\") && !/[\0\r\n]/.test(file) &&
        Array.isArray(lines) && lines.length === 2 && isNatural(lines[0]) &&
        lines[0] > 0 && isNatural(lines[1]) && lines[1] >= lines[0] &&
        typeof question.support.excerpt === "string" && question.support.excerpt.trim().length > 0,
        `Invalid question or source span for ${project} question ${index + 1}`);
      if (project === "gmax") {
        need(file.startsWith("src/lib/") && file.endsWith(".ts"), "Gmax label is outside src/lib/ TypeScript");
      } else {
        const plan = file.startsWith("docs/plans/") && file.endsWith(".md");
        need(plan || (file.startsWith("packages/") && file.endsWith(".ts")),
          "Platform label must be plan Markdown or package TypeScript");
        if (plan) platformDocs++;
      }
      texts.add(question.text);
    }
  }
  need(platformDocs === 5, "Expected five platform plans questions");
  const { gmax, platform } = manifest.roots;
  need(!within(gmax, platform) && !within(platform, gmax), "Project scopes overlap");
  const { value: bundle, digest: vectorsSha256 } = json<FrozenBundle>(vectorsFile, 16 * 1024 ** 2);
  need(vectorsSha256 === snapshot.vectorsSha256 && bundle?.schemaVersion === 1 &&
    bundle.sourceVersion === snapshot.sourceVersion &&
    bundle.sourceManifestSha256 === snapshot.sourceManifestSha256 &&
    bundle.questionManifestSha256 === questionManifestSha256 &&
    bundle.embeddingFingerprint === snapshot.generation.fingerprint &&
    Array.isArray(bundle.queries) && bundle.queries.length === 20,
    "Frozen input is from a different snapshot, manifest or embedding generation");
  return { snapshot, manifest, bundle, receiptSha256, questionManifestSha256 };
}

export function readEncodings(bundle: FrozenBundle, manifest: QuestionManifest,
  vectorDim: number, colbertDim: number): Map<string, Encoding> {
  const encodings = new Map<string, Encoding>();
  const validVector = (array: unknown, dim: number): array is number[] =>
    Array.isArray(array) && array.length === dim &&
    array.every((value) => typeof value === "number" && Number.isFinite(Math.fround(value)));
  for (const question of manifest.questions) {
    const matches = bundle.queries.filter((entry) => entry?.id === question.id);
    const entry = matches[0];
    need(matches.length === 1 && entry.text === question.text && entry.colbertDim === colbertDim &&
      validVector(entry.dense, vectorDim) && entry.dense.some((value) => Math.fround(value) !== 0) &&
      validVector(entry.pooled_colbert_48d, colbertDim) &&
      Array.isArray(entry.colbert) && entry.colbert.length > 0 && entry.colbert.length <= 512 &&
      entry.colbert.every((token) => validVector(token, colbertDim)) &&
      entry.colbert.some((token) => token.some((value) => Math.fround(value) !== 0)),
      `Missing or invalid frozen embedding features for ${question.id}`);
    encodings.set(question.id, {
      dense: entry.dense, colbert: entry.colbert, colbertDim,
      pooled_colbert_48d: entry.pooled_colbert_48d,
    });
  }
  return encodings;
}

export function verifySkiplist(model: string, expected: string | null): void {
  need(/^[\w.-]+\/[\w.-]+$/.test(model) && !model.split("/").some((part) => part === "." || part === ".."),
    "Unexpected ColBERT model ID");
  const project = process.env.GMAX_PROJECT_ROOT ?? process.cwd();
  const local = path.resolve(project, "models", model, "skiplist.json");
  const shared = path.join(homedir(), ".gmax", "models", model, "skiplist.json");
  const file = fs.existsSync(local) ? local : shared;
  let digest = null;
  if (fs.existsSync(file)) {
    const bytes = readRegular(file, 1024 * 1024);
    const ids: unknown = JSON.parse(bytes.toString("utf8"));
    need(Array.isArray(ids) && ids.every((id) => Number.isSafeInteger(id) && id >= 0),
      "Malformed ColBERT skip list");
    digest = sha(bytes);
  }
  need(digest === expected, "ColBERT skip list differs from the frozen ranking environment");
}

export function installedRuntime(packageRoot: string, snapshot: Snapshot) {
  need(canonicalExisting(packageRoot), "Supply the canonical frozen Gmax reference root");
  need(packageRoot === process.env.GMAX_TS_REFERENCE, "Select the frozen TypeScript runtime explicitly with GMAX_TS_REFERENCE");
  const source = path.join(packageRoot, "package.json");
  const runtimeRequire = createRequire(source);
  const pkg = json<{ name: string; version: string; optionalDependencies: Record<string, string> }>(
    source, 1024 * 1024).value;
  need(pkg.name === "grepmax" && pkg.version === snapshot.gmaxVersion,
    "Installed Gmax version does not match the receipt");
  const searcherFile = path.join(packageRoot, "dist/lib/search/searcher.js");
  const sdkPath = path.join(packageRoot, "dist/vendor/lancedb");
  const sdk = json<{ package: string; version: string; entrySha256: string }>(
    path.join(sdkPath, "provenance.json"), 64 * 1024).value;
  need(sha(readRegular(searcherFile, 1024 * 1024)) === snapshot.searcherSha256 &&
    sdk.package === "@lancedb/lancedb" && sdk.version === SDK_VERSION &&
    sha(readRegular(path.join(sdkPath, "index.js"), 1024 * 1024)) === sdk.entrySha256 &&
    sdk.version === snapshot.sdkVersion && /^@lancedb\/lancedb-linux-[a-z0-9-]+$/.test(snapshot.nativePackage) &&
    snapshot.sdkVersion === snapshot.nativeVersion &&
    pkg.optionalDependencies?.[snapshot.nativePackage] === snapshot.nativeVersion,
    "Installed searcher or Lance SDK identity does not match the receipt");
  need(!process.env.NAPI_RS_NATIVE_LIBRARY_PATH, "Refusing a native binding override");
  const nativeFile = fs.realpathSync(runtimeRequire.resolve(snapshot.nativePackage));
  const native = json<{ version: string }>(path.join(path.dirname(nativeFile), "package.json"),
    1024 * 1024).value;
  need(native.version === snapshot.nativeVersion, "Native Lance package version mismatch");
  const load = <T>(name: string): T => runtimeRequire(path.join(packageRoot, "dist", name)) as T;
  process.env.NAPI_RS_ENFORCE_VERSION_CHECK = "1";
  const lance = load<typeof import("../../src/lib/store/lance-sdk")>("lib/store/lance-sdk.js");
  need(Object.keys(runtimeRequire.cache).some((entry) => entry.endsWith(".node") &&
    fs.realpathSync(entry) === nativeFile), "Installed SDK loaded an unexpected native binding");
  return { load, lance };
}
