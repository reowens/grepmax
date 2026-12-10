// The R6-2f cases: writes <out>/cases.jsonl (function cases for `gmaxd
// generation --cases` and `node-generation.ts cases`) and <out>/homes/<name>/
// (gmax homes for `gmaxd generation --home` and `node-generation.ts home`).
// usage: node cases.mjs <out dir>
import * as fs from "node:fs";
import * as path from "node:path";

const out = process.argv[2];
if (!out) {
  process.stderr.write("usage: cases.mjs <out dir>\n");
  process.exit(2);
}
const here = path.dirname(new URL(import.meta.url).pathname);
const contractText = fs.readFileSync(path.join(here, "../../../../mlx-embed-server/gemma-contract.json"), "utf8");

const PROFILE = "dense=model_quantized.onnx;sep256;colbert=1-per-call";
const OLD_PROFILE = "dense=model_quantized.onnx;colbert=1-per-call";
const COLBERT = "ryandono/mxbai-edge-colbert-v0-17m-onnx-int8";
const small = {
  tier: "small",
  vectorDim: 384,
  onnxModel: "onnx-community/granite-embedding-small-english-r2-ONNX",
  mlxModel: "ibm-granite/granite-embedding-small-english-r2",
  colbertModel: COLBERT,
  onnxProfile: PROFILE,
};
const standard = {
  tier: "standard",
  vectorDim: 768,
  onnxModel: "onnx-community/granite-embedding-english-r2-ONNX",
  mlxModel: "ibm-granite/granite-embedding-english-r2",
  colbertModel: COLBERT,
  onnxProfile: PROFILE,
};
const gemma = {
  tier: "gemma2",
  vectorDim: 768,
  onnxModel: "disabled:embeddinggemma-2-mlx-only",
  mlxModel: "mlx-community/embeddinggemma-2-bf16",
  colbertModel: COLBERT,
};
const without = (o, k) => Object.fromEntries(Object.entries(o).filter(([key]) => key !== k));

// A contract with 1 model file's hash changed, and 1 with another revision.
const contract = JSON.parse(contractText);
const fileChanged = JSON.stringify(
  { ...contract, files: { ...contract.files, "model.safetensors": "0".repeat(64) } },
  null,
  2,
);
const revisionChanged = JSON.stringify({ ...contract, revision: "f".repeat(40) });

const lines = [];
const add = (c) => lines.push(JSON.stringify(c));
const raw = (text) => lines.push(text);

// computeEmbeddingFingerprint
add({ name: "fp default small", fingerprint: small });
add({ name: "fp profile changed", fingerprint: { ...small, onnxProfile: "dense=model_quantized.onnx;sep256;colbert=batched" } });
add({ name: "fp profile before sep256", fingerprint: { ...small, onnxProfile: OLD_PROFILE } });
add({ name: "fp no profile", fingerprint: without(small, "onnxProfile") });
add({ name: "fp standard", fingerprint: standard });
add({ name: "fp other onnx model", fingerprint: { ...small, onnxModel: "onnx-community/other-ONNX" } });
add({ name: "fp other colbert model", fingerprint: { ...small, colbertModel: "someone/colbert" } });
add({ name: "fp gemma2 shipped contract", fingerprint: gemma });
add({ name: "fp gemma2 contract file hash changed", contract: fileChanged, fingerprint: gemma });
add({ name: "fp gemma2 contract revision changed", contract: revisionChanged, fingerprint: gemma });
add({ name: "fp gemma2 with profile", fingerprint: { ...gemma, onnxProfile: PROFILE } });
add({ name: "fp small, contract changed (no effect)", contract: fileChanged, fingerprint: small });
add({ name: "fp unicode model id", fingerprint: { ...small, mlxModel: "ü/模型\u007f\u001f\"\\" } });
add({ name: "err dim 0", fingerprint: { ...small, vectorDim: 0 } });
add({ name: "err dim fraction", fingerprint: { ...small, vectorDim: 384.5 } });
add({ name: "err tier empty", fingerprint: { ...small, tier: "" } });
add({ name: "err onnx whitespace", fingerprint: { ...small, onnxModel: " onnx" } });
add({ name: "err onnx BOM", fingerprint: { ...small, onnxModel: "﻿onnx" } });
add({ name: "ok onnx NEL (not JS whitespace)", fingerprint: { ...small, onnxModel: "onnx\u0085" } });
add({ name: "err profile empty", fingerprint: { ...small, onnxProfile: "" } });
add({ name: "err gemma model on small", fingerprint: { ...small, mlxModel: gemma.mlxModel } });
add({ name: "err gemma2 wrong dim", fingerprint: { ...gemma, vectorDim: 384 } });
add({ name: "err gemma2 wrong mlx", fingerprint: { ...gemma, mlxModel: "other/mlx" } });
raw(JSON.stringify({ name: "fp dim written 384.0", fingerprint: small }).replace('"vectorDim":384', '"vectorDim":384.0'));

// resolveEmbeddingGeneration
add({ name: "resolve small", resolve: { modelTier: "small" } });
add({ name: "resolve standard", resolve: { modelTier: "standard" } });
add({ name: "resolve gemma2", resolve: { modelTier: "gemma2" } });
add({ name: "resolve small 384", resolve: { modelTier: "small", vectorDim: 384, embedMode: "cpu" } });
raw('{"name":"resolve small 3.84e2","resolve":{"modelTier":"small","vectorDim":3.84e2}}');
add({ name: "resolve mlx override", resolve: { modelTier: "small", mlxModel: "me/my-mlx" } });
add({ name: "resolve mlx null", resolve: { modelTier: "small", mlxModel: null } });
add({ name: "resolve tier array", resolve: { modelTier: ["small"] } });
add({ name: "err resolve dim contradiction", resolve: { modelTier: "small", vectorDim: 768 } });
add({ name: "err resolve dim null", resolve: { modelTier: "small", vectorDim: null } });
add({ name: "err resolve dim string", resolve: { modelTier: "small", vectorDim: "384" } });
add({ name: "err resolve dim fraction", resolve: { modelTier: "standard", vectorDim: 384.25 } });
add({ name: "err resolve unknown tier", resolve: { modelTier: "large" } });
add({ name: "err resolve no tier", resolve: {} });
add({ name: "err resolve tier number", resolve: { modelTier: 1 } });
add({ name: "err resolve tier null", resolve: { modelTier: null } });
add({ name: "err resolve mlx number", resolve: { modelTier: "small", mlxModel: 5 } });
add({ name: "err resolve mlx empty", resolve: { modelTier: "small", mlxModel: "" } });
add({ name: "err resolve mlx padded", resolve: { modelTier: "small", mlxModel: " a/b " } });
add({ name: "err resolve gemma mlx on small", resolve: { modelTier: "small", mlxModel: gemma.mlxModel } });
add({ name: "err resolve gemma2 other mlx", resolve: { modelTier: "gemma2", mlxModel: "other/mlx" } });

// embeddingGenerationMark
const fp = "3d8b95d90d95246f40018889cc2978a72a355633b333b09fcb812a5121810e17";
add({ name: "mark default chunker", mark: { fingerprint: fp } });
add({ name: "mark chunker 6", mark: { fingerprint: fp, chunkerVersion: 6 } });
add({ name: "mark chunker 8", mark: { fingerprint: fp, chunkerVersion: 8 } });
add({ name: "mark chunker 7.5", mark: { fingerprint: fp, chunkerVersion: 7.5 } });
add({ name: "mark chunker 1e21", mark: { fingerprint: fp, chunkerVersion: 1e21 } });

// isOnnxFallbackCompatible
add({ name: "fallback small", onnxFallback: small });
add({ name: "fallback standard", onnxFallback: standard });
add({ name: "fallback gemma2", onnxFallback: gemma });
add({ name: "fallback mlx override", onnxFallback: { ...small, mlxModel: "me/mlx" } });
add({ name: "fallback old profile", onnxFallback: { ...small, onnxProfile: OLD_PROFILE } });
add({ name: "fallback no profile", onnxFallback: without(small, "onnxProfile") });
add({ name: "fallback unknown tier", onnxFallback: { ...small, tier: "large" } });
add({ name: "fallback wrong dim", onnxFallback: { ...small, vectorDim: 768 } });

// canMigrateInPlace
add({ name: "migrate same", canMigrate: [small, small] });
add({ name: "migrate profile only", canMigrate: [{ ...small, onnxProfile: OLD_PROFILE }, small] });
add({ name: "migrate no profile", canMigrate: [without(small, "onnxProfile"), small] });
add({ name: "migrate tier", canMigrate: [standard, small] });
add({ name: "migrate mlx", canMigrate: [{ ...small, mlxModel: "me/mlx" }, small] });
add({ name: "migrate colbert", canMigrate: [{ ...small, colbertModel: "x/y" }, small] });

// compareEmbeddingGeneration over registry entries
const SMALL_FP = fp;
const entry = (extra) => ({
  root: "/r/p",
  name: "p",
  vectorDim: 384,
  modelTier: "small",
  embedMode: "cpu",
  lastIndexed: "2026-12-09T00:00:00.000Z",
  status: "indexed",
  ...extra,
});
const stamped = (identity, fingerprint, extra = {}) =>
  entry({
    vectorDim: identity.vectorDim,
    modelTier: identity.tier,
    embedModel: identity.onnxModel,
    mlxModel: identity.mlxModel,
    colbertModel: identity.colbertModel,
    ...(identity.onnxProfile === undefined ? {} : { onnxProfile: identity.onnxProfile }),
    embeddingFingerprint: fingerprint,
    ...extra,
  });
// Fingerprints the entries need, from Node, so the cases file is self-contained.
const { createHash } = await import("node:crypto");
const fpOf = (i, digest) => {
  const c = ["gmax-embedding-generation-v1", i.tier, i.vectorDim, i.onnxModel, i.mlxModel, i.colbertModel];
  if (i.onnxProfile !== undefined) c.push(i.onnxProfile);
  if (i.tier === "gemma2") c.push(digest);
  return createHash("sha256").update(JSON.stringify(c)).digest("hex");
};
const gemmaDigest = createHash("sha256").update(JSON.stringify(contract)).digest("hex");
const oldSmall = { ...small, onnxProfile: OLD_PROFILE };
const noProfile = without(small, "onnxProfile");
const mlxSmall = { ...small, mlxModel: "me/my-mlx" };
const cases = [
  ["current", stamped(small, SMALL_FP, { chunkerVersion: 7 }), { modelTier: "small" }],
  ["current, no chunker stamp", stamped(small, SMALL_FP), { modelTier: "small" }],
  ["legacy", entry({}), { modelTier: "small" }],
  ["legacy with models", entry({ embedModel: small.onnxModel, colbertModel: COLBERT }), { modelTier: "small" }],
  ["migrating, profile", stamped(oldSmall, fpOf(oldSmall), { chunkerVersion: 6 }), { modelTier: "small" }],
  ["migrating, no profile", stamped(noProfile, fpOf(noProfile), { chunkerVersion: 7 }), { modelTier: "small" }],
  ["migrating, chunker 6", stamped(small, SMALL_FP, { chunkerVersion: 6 }), { modelTier: "small" }],
  ["migrating, legacy chunker 5", entry({ chunkerVersion: 5 }), { modelTier: "small" }],
  ["stale, tier", stamped(standard, fpOf(standard)), { modelTier: "small" }],
  ["stale, legacy standard", entry({ modelTier: "standard", vectorDim: 768 }), { modelTier: "small" }],
  ["stale, mlx override", stamped(mlxSmall, fpOf(mlxSmall)), { modelTier: "small" }],
  ["current, mlx override", stamped(mlxSmall, fpOf(mlxSmall)), { modelTier: "small", mlxModel: "me/my-mlx" }],
  ["gemma2 profile only", stamped({ ...gemma, onnxProfile: PROFILE }, fpOf({ ...gemma, onnxProfile: PROFILE }, gemmaDigest)), { modelTier: "gemma2" }],
  ["gemma2 current", stamped(gemma, fpOf(gemma, gemmaDigest), { chunkerVersion: 7 }), { modelTier: "gemma2" }],
];
for (const [name, persisted, configured] of cases) {
  add({ name: `compare ${name}`, compare: { persisted, configured } });
}
add({ name: "compare chunker param 8", compare: { persisted: stamped(small, SMALL_FP, { chunkerVersion: 7 }), configured: { modelTier: "small" }, chunkerVersion: 8 } });
add({ name: "compare chunker param 6", compare: { persisted: stamped(small, SMALL_FP, { chunkerVersion: 7 }), configured: { modelTier: "small" }, chunkerVersion: 6 } });
add({ name: "compare gemma2, contract changed", contract: fileChanged, compare: { persisted: stamped(gemma, fpOf(gemma, gemmaDigest)), configured: { modelTier: "gemma2" } } });

// isProjectEntry
const good = stamped(small, SMALL_FP, { chunkerVersion: 7 });
add({ name: "entry good", entry: good });
add({ name: "entry legacy", entry: entry({}) });
add({ name: "entry null field", entry: { ...good, rebuildId: null } });
add({ name: "entry null status", entry: { ...good, status: null } });
add({ name: "entry bad status", entry: { ...good, status: "done" } });
add({ name: "entry empty name", entry: { ...good, name: "" } });
add({ name: "entry dim 0", entry: { ...good, vectorDim: 0 } });
add({ name: "entry chunker 7.5", entry: { ...good, chunkerVersion: 7.5 } });
add({ name: "entry chunker -1", entry: { ...good, chunkerVersion: -1 } });
add({ name: "entry chunkCount -1", entry: { ...good, chunkCount: -1 } });
add({ name: "entry fingerprint upper", entry: { ...good, embeddingFingerprint: SMALL_FP.toUpperCase() } });
add({ name: "entry fingerprint wrong", entry: { ...good, embeddingFingerprint: "0".repeat(64) } });
add({ name: "entry fingerprint no models", entry: without(good, "colbertModel") });
add({ name: "entry padded embedModel", entry: { ...good, embedModel: `${small.onnxModel} ` } });
add({ name: "entry legacy wrong embedModel", entry: entry({ embedModel: "x/y" }) });
add({ name: "entry legacy unknown tier", entry: entry({ modelTier: "large" }) });
add({ name: "entry not object", entry: [good] });

// migrationTarget
add({ name: "target migrating", migrationTarget: { project: stamped(small, SMALL_FP, { chunkerVersion: 6 }), configured: { modelTier: "small" } } });
add({ name: "target current", migrationTarget: { project: good, configured: { modelTier: "small" } } });
add({ name: "target stale", migrationTarget: { project: stamped(standard, fpOf(standard)), configured: { modelTier: "small" } } });
add({ name: "target pending", migrationTarget: { project: { ...stamped(small, SMALL_FP, { chunkerVersion: 6 }), status: "pending" }, configured: { modelTier: "small" } } });
add({ name: "target no status", migrationTarget: { project: without(stamped(small, SMALL_FP, { chunkerVersion: 6 }), "status"), configured: { modelTier: "small" } } });
add({ name: "target no project", migrationTarget: { project: null, configured: { modelTier: "small" } } });

fs.mkdirSync(out, { recursive: true });
fs.writeFileSync(path.join(out, "cases.jsonl"), `${lines.join("\n")}\n`);

// Homes: config.json and projects.json as the files gmax reads.
const homes = path.join(out, "homes");
fs.rmSync(homes, { recursive: true, force: true });
const home = (name, files) => {
  const dir = path.join(homes, name);
  fs.mkdirSync(dir, { recursive: true });
  for (const [file, text] of Object.entries(files)) fs.writeFileSync(path.join(dir, file), text);
};
const registry = [
  { ...good, root: "/r/current", name: "current" },
  { ...stamped(small, SMALL_FP, { chunkerVersion: 6 }), root: "/r/chunker6", name: "chunker6" },
  { ...stamped(oldSmall, fpOf(oldSmall)), root: "/r/old-profile", name: "old-profile" },
  { ...stamped(standard, fpOf(standard)), root: "/r/standard", name: "standard" },
  { ...entry({}), root: "/r/legacy", name: "legacy" },
  { ...stamped(small, SMALL_FP, { chunkerVersion: 6 }), root: "/r/pending", name: "pending", status: "pending" },
  { ...without(entry({}), "status"), root: "/r/nostatus", name: "nostatus" },
];
const projects = `${JSON.stringify(registry, null, 2)}\n`;
home("no-config", {});
home("small", { "config.json": JSON.stringify({ modelTier: "small", vectorDim: 384, embedMode: "cpu" }) });
home("standard", { "config.json": JSON.stringify({ modelTier: "standard", vectorDim: 768, embedMode: "cpu" }) });
home("gemma2", { "config.json": JSON.stringify({ modelTier: "gemma2", vectorDim: 768, embedMode: "gpu" }) });
home("mlx-override", { "config.json": JSON.stringify({ modelTier: "small", mlxModel: "me/my-mlx" }) });
home("bad-json", { "config.json": "{" });
home("json-null", { "config.json": "null" });
home("json-number", { "config.json": "42" });
home("json-string", { "config.json": '"small"' });
home("json-array", { "config.json": "[]" });
home("bom", { "config.json": `﻿${JSON.stringify({ modelTier: "standard" })}` });
home("unknown-tier", { "config.json": JSON.stringify({ modelTier: "large" }) });
home("contradiction", { "config.json": JSON.stringify({ modelTier: "standard", vectorDim: 384 }) });
home("registry-small", { "config.json": JSON.stringify({ modelTier: "small" }), "projects.json": projects });
home("registry-standard", { "config.json": JSON.stringify({ modelTier: "standard" }), "projects.json": projects });
home("registry-none-config", { "projects.json": projects });
home("registry-bad-config", { "config.json": JSON.stringify({ modelTier: "large" }), "projects.json": projects });
home("registry-bad-json", { "projects.json": "[{" });
home("registry-object", { "projects.json": "{}" });
home("registry-invalid-entry", { "projects.json": JSON.stringify([good, { ...good, name: "" }]) });
process.stdout.write(`${lines.length} cases, ${fs.readdirSync(homes).length} homes\n`);
