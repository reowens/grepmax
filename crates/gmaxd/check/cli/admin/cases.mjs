// The cases R6-4d's differ.mjs runs. Each case: a name, argv (`<W>` is the
// scratch tree), a cwd relative to the tree (default `neutral`), a setup
// that seeds the tree, env overrides (undefined removes a variable), and the
// Node hand-offs the Rust side is expected to make.
import * as fs from "node:fs";
import * as path from "node:path";

const write = (file, body) => {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, body);
};
const json = (v) => `${JSON.stringify(v, null, 2)}\n`;

function gitRepo(ctx, rel = "repo") {
  const root = path.join(ctx.W, rel);
  fs.mkdirSync(path.join(root, ".git"), { recursive: true });
  fs.mkdirSync(path.join(root, "src", "deep"), { recursive: true });
  write(path.join(root, "src", "a.ts"), "export function alpha(n: number): number {\n  return n + 1;\n}\n");
  write(path.join(root, "src", "deep", "b.py"), "def beta(x):\n    return x * 2\n");
  write(path.join(root, "README.md"), "# fixture\n\nA small repo.\n");
  return root;
}

// Node leaves these errors uncaught and prints its stack; stdout, the exit
// code and the `Error:` line are compared, as in ../differ.mjs.
const UNCAUGHT = " (uncaught)";

function configCases(ctx) {
  const cfg = (v) => () => write(path.join(ctx.data, "config.json"), typeof v === "string" ? v : json(v));
  const both = (...fns) => () => fns.forEach((f) => f());
  const fixtureRegistry = () => fs.copyFileSync(path.join(ctx.FIXTURE, "data", "projects.json"), path.join(ctx.data, "projects.json"));
  const repoRegistered = (extra) => () => {
    const root = gitRepo(ctx);
    write(path.join(ctx.data, "projects.json"), json([{ root, name: "repo", vectorDim: 384, modelTier: "small", embedMode: "cpu", status: "indexed", chunkCount: 3, lastIndexed: "2026-12-01T10:00:00.000Z", ...extra }]));
  };
  const noEnvThreads = { GMAX_WORKER_THREADS: undefined };
  const list = [
    ["show, no file", ["config"]],
    ["show, no embedMode", ["config"], cfg({ modelTier: "small", vectorDim: 384 })],
    ["show, standard gpu", ["config"], cfg({ modelTier: "standard", vectorDim: 768, embedMode: "gpu", queryLog: true, houseRules: true, workerThreads: 2 })],
    ["show, unknown tier" + UNCAUGHT, ["config"], cfg({ modelTier: "huge", vectorDim: 1, embedMode: "cpu" })],
    ["show, bad json", ["config"], cfg("{nope")],
    ["show, array" + UNCAUGHT, ["config"], cfg("[1,2]")],
    ["show, env threads unset", ["config"], cfg({ modelTier: "small", vectorDim: 384, workerThreads: 3 }), noEnvThreads],
    ["show, bad stored threads", ["config"], cfg({ modelTier: "small", vectorDim: 384, workerThreads: 0 }), noEnvThreads],
    ["show, fixture registry", ["config"], fixtureRegistry, {}, "fixture"],
    ["show, registered repo unbuilt", ["config"], repoRegistered({ status: "pending" }), {}, "repo"],
    ["show, registered repo legacy", ["config"], repoRegistered({ vectorDim: 384, modelTier: "small" }), {}, "repo/src"],
    ["show, registered repo stale", ["config"], repoRegistered({ vectorDim: 768, modelTier: "standard" }), {}, "repo"],
    ["embed gpu", ["config", "--embed-mode", "gpu"], cfg({ modelTier: "small", vectorDim: 384, embedMode: "cpu", gmaxd: "/x/gmaxd", extra: [1] })],
    ["embed cpu no file", ["config", "--embed-mode", "cpu"]],
    ["embed bogus", ["config", "--embed-mode", "tpu"]],
    ["tier standard", ["config", "--model-tier", "standard"], cfg({ modelTier: "small", vectorDim: 384, embedMode: "cpu", queryLog: true, workerThreads: 2 })],
    ["tier standard registered", ["config", "--model-tier", "standard", "--embed-mode", "gpu"], repoRegistered({}), {}, "repo"],
    ["tier same", ["config", "--model-tier", "small"], cfg({ modelTier: "small", vectorDim: 384, embedMode: "gpu", mlxModel: "m" })],
    ["tier nope", ["config", "--model-tier", "nope"]],
    ["tier gemma2", ["config", "--model-tier", "gemma2"]],
    ["gemma env", ["config", "--embed-mode", "cpu"], null, { GMAX_GEMMA_PROFILE: "1" }],
    ["query-log on", ["config", "--query-log", "on"], cfg({ modelTier: "small", vectorDim: 384 })],
    ["query-log off with embed", ["config", "--query-log", "off", "--embed-mode", "cpu"], cfg({ modelTier: "small", vectorDim: 384, queryLog: true, llmEnabled: true })],
    ["query-log maybe", ["config", "--query-log", "maybe"]],
    ["threads 1", ["config", "--worker-threads", "1"], cfg({ embedMode: "cpu", modelTier: "small", vectorDim: 384 })],
    ["threads auto", ["config", "--worker-threads", "AUTO"], cfg({ modelTier: "small", vectorDim: 384, workerThreads: 2 })],
    ["threads auto no env", ["config", "--worker-threads", "auto"], null, noEnvThreads],
    ["threads 1 no env", ["config", "--worker-threads", " 1 "], null, noEnvThreads],
    ["threads 0", ["config", "--worker-threads", "0"]],
    ["threads huge", ["config", "--worker-threads", "100000"]],
    ["threads word", ["config", "--worker-threads", "two"]],
    ["threads with query-log", ["config", "--worker-threads", "1", "--query-log", "on"]],
    ["threads with tier", ["config", "--worker-threads", "1", "--model-tier", "standard"]],
    ["house on", ["config", "--house-rules", "on"], cfg({ modelTier: "small", vectorDim: 384, embedMode: "cpu" })],
    ["house off no file", ["config", "--house-rules", "off"]],
    ["house bad", ["config", "--house-rules", "yes"]],
    ["house with query-log", ["config", "--house-rules", "on", "--query-log", "on"]],
    ["house with threads and embed", ["config", "--house-rules", "off", "--worker-threads", "1", "--embed-mode", "gpu"]],
    ["house with bad embed", ["config", "--house-rules", "on", "--embed-mode", "x"]],
    ["empty values", ["config", "--embed-mode", "", "--model-tier", ""]],
    ["all", ["config", "--embed-mode", "gpu", "--model-tier", "standard", "--query-log", "on", "--house-rules", "on", "--worker-threads", "1"], both(cfg({ modelTier: "small", vectorDim: 384, embedMode: "cpu", queryLog: false }))],
  ];
  return list.map(([name, argv, setup, env, cwd]) => ({ uncaught: name.endsWith(UNCAUGHT), name: `config ${name.replace(UNCAUGHT, "")}`, argv, setup: setup ?? undefined, env, cwd: cwd === "fixture" ? undefined : cwd, cwdAbs: cwd === "fixture" }));
}

function declineCases(ctx) {
  const declined = (roots) => () => {
    gitRepo(ctx);
    write(path.join(ctx.data, "declined.json"), json({ roots }));
  };
  return [
    { name: "decline repo", argv: ["decline"], cwd: "repo", setup: () => gitRepo(ctx) },
    { name: "decline subdir", argv: ["decline"], cwd: "repo/src/deep", setup: () => gitRepo(ctx) },
    { name: "decline arg", argv: ["decline", "<W>/repo/src"], setup: () => gitRepo(ctx) },
    { name: "decline relative arg", argv: ["decline", "../repo"], setup: () => gitRepo(ctx) },
    { name: "decline no git", argv: ["decline"], cwd: "neutral" },
    { name: "decline missing dir", argv: ["decline", "<W>/nowhere"] },
    { name: "decline again", argv: ["decline"], cwd: "repo", setup: declined([`${ctx.W}/repo`]) },
    { name: "decline appends", argv: ["decline"], cwd: "repo", setup: declined(["/elsewhere", "relative", 3]) },
    { name: "decline bad file", argv: ["decline"], cwd: "repo", setup: () => { gitRepo(ctx); write(path.join(ctx.data, "declined.json"), "{"); } },
    { name: "decline unwritable", argv: ["decline"], cwd: "repo", setup: () => { gitRepo(ctx); fs.chmodSync(ctx.data, 0o500); } },
    { name: "decline default home", argv: ["decline"], cwd: "repo", setup: () => gitRepo(ctx), unsetGmaxHome: true },
    { name: "decline extra arg", argv: ["decline", "a", "b"] },
  ];
}

function registered(ctx, entries) {
  write(path.join(ctx.data, "projects.json"), json(entries));
}

function removeCases(ctx) {
  const repo = () => {
    const root = gitRepo(ctx);
    write(path.join(root, ".gmax.json"), json({ version: 1, addedAt: "2026-12-01T10:00:00.000Z" }));
    registered(ctx, [
      { root, name: "repo", status: "indexed", chunkCount: 12345, lastIndexed: "2026-12-01T10:00:00.000Z", vectorDim: 384, modelTier: "small", embedMode: "cpu" },
      { root: `${root}2`, name: "repo2", status: "pending", chunkCount: 0, lastIndexed: "", vectorDim: 384, modelTier: "small", embedMode: "cpu" },
    ]);
  };
  return [
    { name: "remove unregistered", argv: ["remove", "--force"] },
    { name: "remove unknown name", argv: ["remove", "nope", "--force"], setup: repo },
    { name: "remove force", argv: ["remove", "--force"], cwd: "repo/src", setup: repo },
    { name: "remove by name", argv: ["remove", "repo2", "-f"], setup: repo },
    { name: "remove by path", argv: ["remove", "<W>/repo"], setup: repo, stdin: "y\n" },
    { name: "remove answer Y", argv: ["remove"], cwd: "repo", setup: repo, stdin: "Y\n" },
    { name: "remove answer no", argv: ["remove"], cwd: "repo", setup: repo, stdin: "no\n" },
    { name: "remove stdin closed", argv: ["remove"], cwd: "repo", setup: repo },
    { name: "remove quarantined", argv: ["remove", "--force"], cwd: "repo", setup: repo, env: { GMAX_NO_AUTOSTART: "1" } },
    { name: "remove broken registry", argv: ["remove", "--force"], cwd: "repo", setup: () => { gitRepo(ctx); write(path.join(ctx.data, "projects.json"), "[{"); } },
    { name: "remove daemon up", argv: ["remove", "--force"], cwd: "repo", setup: repo, daemon: true },
  ];
}

export function cases(ctx) {
  return [...configCases(ctx), ...declineCases(ctx), ...removeCases(ctx)];
}
