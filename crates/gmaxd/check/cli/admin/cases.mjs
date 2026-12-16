// The cases R6-4d's differ.mjs runs. Each case: a name, argv (`<W>` is the
// scratch tree), a cwd relative to the tree (default `neutral`), a setup
// that seeds the tree, env overrides (undefined removes a variable), and the
// Node hand-offs the Rust side is expected to make.
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import { seedGrammars, seedModels } from "./downloads.mjs";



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

function addCases(ctx) {
  const entry = (root, name, extra = {}) => ({ root, name, vectorDim: 384, modelTier: "small", embedMode: "cpu", lastIndexed: "", chunkCount: 0, status: "pending", ...extra });
  const children = () => {
    fs.mkdirSync(path.join(ctx.W, "outer", "a"), { recursive: true });
    fs.mkdirSync(path.join(ctx.W, "outer", "b"), { recursive: true });
    write(path.join(ctx.W, "outer", "a", "x.ts"), "export const x = 1;\n");
    registered(ctx, [entry(`${ctx.W}/outer/a`, "a", { chunkCount: 7 }), entry(`${ctx.W}/outer/b`, "b")]);
  };
  const stubGmaxd = () => {
    write(path.join(ctx.W, "stub-gmaxd"), `#!/bin/sh\nprintf '%s\\n' "$*" >> '${ctx.W}/gmaxd-argv.log'\n`);
    fs.chmodSync(path.join(ctx.W, "stub-gmaxd"), 0o755);
    write(path.join(ctx.data, "config.json"), json({ modelTier: "small", vectorDim: 384, embedMode: "cpu", gmaxd: path.join(ctx.W, "stub-gmaxd") }));
  };
  const worktree = () => {
    fs.mkdirSync(path.join(ctx.W, "wt"), { recursive: true });
    write(path.join(ctx.W, "wt", ".git"), "gitdir: /src/main/.git/worktrees/wt\n");
  };
  return [
    { name: "add marked ancestor", refusal: "Ordinary indexing refused by private root policy.", argv: ["add", "--no-index"], cwd: "repo/src", setup: () => { gitRepo(ctx); write(path.join(ctx.W, "repo", ".gmax-private"), ""); } },
    { name: "add force preserves registration", refusal: "Cannot absorb a project registered without indexing. Index or remove it explicitly first.", argv: ["add", "<W>/outer", "--force", "--no-index"], setup: () => { children(); registered(ctx, [entry(`${ctx.W}/outer/a`, "a", { status: "registered" })]); } },
    { name: "add no-index", argv: ["add", "--no-index"], cwd: "repo/src", setup: () => gitRepo(ctx) },
    { name: "add path no-index", argv: ["add", "../repo", "--no-index"], setup: () => gitRepo(ctx) },
    { name: "add already", argv: ["add"], cwd: "repo", setup: () => { const root = gitRepo(ctx); registered(ctx, [entry(root, "repo", { chunkCount: 12345 })]); } },
    { name: "add already no count", argv: ["add"], cwd: "repo", setup: () => { const root = gitRepo(ctx); registered(ctx, [{ root, name: "repo" }]); } },
    { name: "add covered", argv: ["add", "<W>/outer/a/deep", "--no-index"], setup: () => { fs.mkdirSync(path.join(ctx.W, "outer", "a", "deep"), { recursive: true }); registered(ctx, [entry(`${ctx.W}/outer/a`, "a")]); } },
    { name: "add absorb refused", argv: ["add", "<W>/outer"], setup: children },
    // The daemon it starts is Node's on both sides: a stub gmaxd stands in,
    // as Node's indexes the absorbed children while racing its own index
    // maintenance, which leaves a log that differs from run to run.
    { name: "add absorb no daemon", argv: ["add", "<W>/outer", "--force", "--no-index"], setup: () => { children(); stubGmaxd(); } },
    { name: "add absorb daemon up", argv: ["add", "<W>/outer", "--force", "--no-index"], setup: children, daemon: true },
    { name: "add absorb quarantined", argv: ["add", "<W>/outer", "--force", "--no-index"], setup: children, env: { GMAX_NO_AUTOSTART: "1" } },
    { name: "add home blocked", argv: ["add", "<W>/home"] },
    { name: "add worktree", argv: ["add", "<W>/wt"], setup: worktree },
    { name: "add broken registry", argv: ["add", "--no-index"], cwd: "repo", setup: () => { gitRepo(ctx); write(path.join(ctx.data, "projects.json"), "[{"); } },
    { name: "add missing dir", argv: ["add", "<W>/nope", "--no-index"] },
    { name: "add index daemon up", argv: ["add"], cwd: "repo", setup: () => gitRepo(ctx), daemon: true },
    { name: "add index quarantined", argv: ["add"], cwd: "repo", setup: () => gitRepo(ctx), env: { GMAX_NO_AUTOSTART: "1" } },
    { name: "add index bypassed", argv: ["add"], cwd: "repo", setup: () => gitRepo(ctx), env: { GMAX_NO_DAEMON: "1" } },
    { name: "add index autostart marker", argv: ["add"], cwd: "repo", setup: () => { gitRepo(ctx); write(path.join(ctx.data, "autostart-disabled"), ""); } },
    { name: "add index secondary store", argv: ["add"], cwd: "repo", setup: () => gitRepo(ctx), env: { GMAX_SECONDARY_STORE: "1", GMAX_NO_AUTOSTART: "1" } },
    // The gemma2 profile and tier index in-process with no daemon. Off the
    // profile (any Linux host) the pool's worker throws at start, so each
    // file fails with the pool's respawn lines; past 10 respawns the rest
    // fail with the limit. Node's worker prints a stack and a respawned
    // worker can exit idle before the CLI does, so its stderr is compared as
    // a superset (`uncaught`).
    { name: "add index gemma2 no daemon", argv: ["add"], cwd: "repo", setup: () => gitRepo(ctx), env: { GMAX_GEMMA_PROFILE: "1" }, uncaught: true },
    { name: "add index gemma2 tier no daemon", argv: ["add"], cwd: "repo", setup: () => { gitRepo(ctx); write(path.join(ctx.data, "config.json"), json({ modelTier: "gemma2", vectorDim: 768, embedMode: "gpu" })); }, env: { GMAX_NO_DAEMON: "1", MLX_EMBED_PORT: "1" }, gemmaRefusal: true },
    { name: "add index gemma2 respawn limit", argv: ["add"], cwd: "repo", setup: () => { const root = gitRepo(ctx); for (let i = 0; i < 12; i++) write(path.join(root, "src", `f${i}.ts`), `export const f${i} = ${i};\n`); }, env: { GMAX_GEMMA_PROFILE: "1" }, uncaught: true },
    // The standard tier indexes in-process on its own model: the table at
    // 768 and the stamp at the standard generation.
    { name: "add index standard bypassed", argv: ["add"], cwd: "repo", setup: () => { gitRepo(ctx); write(path.join(ctx.data, "config.json"), json({ modelTier: "standard", vectorDim: 768, embedMode: "cpu" })); }, env: { GMAX_NO_DAEMON: "1" } },
    // A custom MLX model (a stock tier with another `mlxModel`) embeds on
    // the sidecar alone: in `cpu` mode it answers nothing and the worker
    // refuses the ONNX fallback, so each file fails, then the query.
    { name: "add index custom mlx bypassed", argv: ["add"], cwd: "repo", setup: () => { gitRepo(ctx); write(path.join(ctx.data, "config.json"), json({ modelTier: "small", vectorDim: 384, embedMode: "cpu", mlxModel: "me/my-mlx" })); }, env: { GMAX_NO_DAEMON: "1" } },
    { name: "search custom mlx bypassed", argv: ["search", "add", "--agent"], cwd: "repo", setup: () => { gitRepo(ctx); write(path.join(ctx.data, "config.json"), json({ modelTier: "small", vectorDim: 384, embedMode: "cpu", mlxModel: "me/my-mlx" })); }, env: { GMAX_NO_DAEMON: "1" } },
  ];
}

// The installers (plugin, install-*, uninstall-*). A case's own stubs sit
// ahead of the harness's on PATH and log to the same stub-calls.log; each
// answers by its argv from `answers` ({ "<args>": [stdout, exit, stderr] }).
function stubbed(ctx, stubs) {
  const dir = path.join(ctx.W, "xstubs");
  return {
    env: { PATH: `${dir}:${path.join(path.dirname(ctx.W), "stubs")}:${path.dirname(process.execPath)}:/usr/bin:/bin` },
    setup: () => {
      for (const [name, answers] of Object.entries(stubs)) {
        const arms = Object.entries(answers)
          .map(([argv, [out, exit = 0, err = ""]]) => `  ${argv.endsWith("*") ? `${JSON.stringify(argv.slice(0, -1))}*` : JSON.stringify(argv)}) printf '%s' '${out.replaceAll("'", "'\\''")}'; printf '%s' '${err}' >&2; exit ${exit} ;;`)
          .join("\n");
        write(path.join(dir, name), `#!/bin/sh\nprintf '%s %s [%s]\\n' '${name}' "$*" "$PWD" >> '${ctx.W}/stub-calls.log'\ncase "$*" in\n${arms}\nesac\nexit 0\n`);
        fs.chmodSync(path.join(dir, name), 0o755);
      }
    },
  };
}

function installClaudeCases(ctx) {
  const lists = (markets, plugins, more = {}) => stubbed(ctx, {
    claude: { "plugin marketplace list --json": [JSON.stringify(markets)], "plugin list --json": [JSON.stringify(plugins)], ...more },
  });
  const gm = (scope, extra = {}) => ({ id: "grepmax@grepmax", scope, ...extra });
  const withRepo = (s) => ({ ...s, setup: () => { s.setup(); gitRepo(ctx); } });
  const list = [
    ["fresh", lists([{ name: "other" }], [{ id: "x@y", scope: "user" }], { "plugin marketplace add *": ["added\n", 0, "note\n"] })],
    ["user update", lists([{ name: "grepmax" }], [gm("user")], { "plugin marketplace update grepmax": ["refreshed\n"], "plugin update grepmax@grepmax --scope user": ["done\n"] })],
    ["project update", withRepo(lists([{ name: "grepmax" }], [gm("user"), gm("project", { projectPath: `${ctx.W}/repo` }), gm("managed")]))],
    ["project missing" + UNCAUGHT, lists([], [gm("local", { projectPath: `${ctx.W}/gone` })])],
    ["no scope" + UNCAUGHT, lists([], [{ id: "grepmax@grepmax" }])],
    ["managed only", lists([], [gm("managed")])],
    ["empty output" + UNCAUGHT, {}],
    ["bad shape" + UNCAUGHT, lists({ name: "grepmax" }, [])],
    ["empty name" + UNCAUGHT, lists([{ name: "" }], [])],
    ["bad json" + UNCAUGHT, stubbed(ctx, { claude: { "plugin marketplace list --json": ["[{"] } })],
    ["add fails" + UNCAUGHT, lists([], [], { "plugin marketplace add *": ["partial\n", 3, "boom"] })],
  ];
  return list.map(([name, s]) => ({ uncaught: name.endsWith(UNCAUGHT), name: `install-claude-code ${name.replace(UNCAUGHT, "")}`, argv: ["install-claude-code"], ...s }));
}

function installCodexCases(ctx) {
  const S = "<!-- gmax:start -->", E = "<!-- gmax:end -->";
  const gmaxServer = (transport) => [{ name: "other" }, { name: "gmax", transport }];
  const inv = (servers, agents, more = {}) => {
    const s = stubbed(ctx, { codex: { "mcp list --json": [JSON.stringify(servers)], ...more } });
    return { ...s, setup: () => { s.setup(); if (agents !== undefined) write(path.join(ctx.home, ".codex", "AGENTS.md"), agents); } };
  };
  const ok = { type: "stdio", command: "/opt/bin/gmax", args: ["mcp"] };
  const list = [
    ["empty output", {}],
    ["fresh", inv([], undefined)],
    ["registered, appends", inv(gmaxServer(ok), "notes\n")],
    ["registered via grepmax", inv(gmaxServer({ ...ok, command: "/opt/bin/grepmax" }), "notes\n")],
    ["appends no newline", inv([], "notes")],
    ["appends blank line", inv([], "notes\n\n")],
    ["replaces blocks", inv([], `top\n${S}\nold\n${E}\nmid ${S} open\n${S}two${E}\ntail ${E}\n`)],
    ["launch differs", inv(gmaxServer({ ...ok, args: ["serve"] }), "x")],
    ["no transport", inv(gmaxServer(undefined), "x")],
    ["bad inventory", inv([{ name: 1 }], "x")],
    ["list fails", stubbed(ctx, { codex: { "mcp list --json": ["", 2, "nope"] } })],
    ["add fails", inv([], "x", { "mcp add gmax -- gmax mcp": ["", 1, "denied"] })],
    ["CODEX_HOME relative", { ...inv([], undefined), env: { ...inv([]).env, CODEX_HOME: "cx" } }],
    ["agents is a dir", { ...inv([]), setup: () => { inv([]).setup(); fs.mkdirSync(path.join(ctx.home, ".codex", "AGENTS.md"), { recursive: true }); } }],
    ["codex home is a file", { ...inv([]), setup: () => { inv([]).setup(); write(path.join(ctx.home, ".codex"), "f"); } }],
  ];
  return list.map(([name, s]) => ({ name: `install-codex ${name}`, argv: ["install-codex"], ...s }));
}

function droidCases(ctx) {
  const factory = path.join(ctx.home, ".factory");
  const hooksDir = path.join(factory, "hooks", "gmax");
  const gmaxEntry = (file, matcher) => ({ ...(matcher ? { matcher } : {}), hooks: [{ type: "command", command: `node "${path.join(hooksDir, file)}"`, timeout: 10 }] });
  const userEntry = { matcher: "startup", hooks: [{ type: "command", command: "echo hi", timeout: 5 }] };
  const settings = (body) => () => write(path.join(factory, "settings.json"), typeof body === "string" ? body : JSON.stringify(body, null, 2));
  const installed = (body) => () => {
    settings(body)();
    write(path.join(hooksDir, "gmax_start.js"), "old");
    write(path.join(factory, "skills", "gmax", "SKILL.md"), "old skill");
  };
  const mine = { SessionStart: [userEntry, gmaxEntry("gmax_start.js", "startup|resume")], SessionEnd: [gmaxEntry("gmax_stop.js")] };
  const mixed = {
    SessionStart: [{ matcher: "startup|resume", hooks: [
      ...mine.SessionStart[1].hooks, ...userEntry.hooks,
      { type: "command", command: "gmax hook droid-start", timeout: 10 },
    ] }],
    SessionEnd: [{ hooks: [{ type: "command", command: "gmax hook droid-stop", timeout: 10 }] }],
    Other: [{ hooks: [{ type: "command", command: `echo "${hooksDir}/custom.js"` }] }],
  };
  const install = [
    ["no factory" + UNCAUGHT, null],
    ["fresh", () => fs.mkdirSync(factory, { recursive: true })],
    ["merges", settings(`// user settings\n{\n  "hooks": { "SessionStart": [${JSON.stringify(userEntry)}], "Other": [] },\n  "model": "x",\n   // note\n  "enableHooks": false\n}`)],
    ["again", installed({ enableHooks: true, hooks: mine, n: 1.5 })],
    ["mixed migration", installed({ hooks: mixed })],
    ["empty file", settings(" \n")],
    ["invalid json" + UNCAUGHT, settings("{ nope")],
    ["crlf comment" + UNCAUGHT, settings("// c\r\n{}")],
    ["null" + UNCAUGHT, settings("null")],
    ["array" + UNCAUGHT, settings("[1, 2]")],
    ["number" + UNCAUGHT, settings("5")],
    ["entry without hooks", settings({ hooks: { SessionStart: [{ x: 1 }] } })],
    ["event not array" + UNCAUGHT, settings({ hooks: { SessionStart: {} } })],
    ["hooks string" + UNCAUGHT, settings({ hooks: "str" })],
    ["hooks falsy", settings({ hooks: 0, a: null })],
  ];
  const uninstall = [
    ["no factory" + UNCAUGHT, null],
    ["installed", installed({ enableHooks: true, hooks: mine, other: true })],
    ["mixed removal", installed({ hooks: mixed })],
    ["only gmax", installed({ hooks: { SessionStart: [gmaxEntry("gmax_start.js", "startup|resume")] }, z: 1 })],
    ["no settings", () => fs.mkdirSync(hooksDir, { recursive: true })],
    ["invalid json", installed("{ nope")],
    ["null", settings("null")],
    ["entries not array", settings({ hooks: { SessionStart: 3 } })],
    ["entry hooks string", settings({ hooks: { SessionStart: [{ hooks: "x" }] } })],
    ["command number", settings({ hooks: { SessionStart: [{ hooks: [{ command: 4 }] }] } })],
    ["null entry", settings({ hooks: { SessionStart: [null] } })],
    ["hooks number", settings({ hooks: 5, k: [] })],
    ["hooks array", settings({ hooks: [[gmaxEntry("gmax_stop.js")], [userEntry]] })],
  ];
  const mk = (cmd) => ([name, setup]) => ({ uncaught: name.endsWith(UNCAUGHT), name: `${cmd} ${name.replace(UNCAUGHT, "")}`, argv: [cmd], setup: setup ?? undefined });
  return [...install.map(mk("install-droid")), ...uninstall.map(mk("uninstall-droid"))];
}

function opencodeCases(ctx) {
  const oc = path.join(ctx.home, ".config", "opencode");
  const config = (body) => () => write(path.join(oc, "opencode.json"), typeof body === "string" ? body : JSON.stringify(body));
  const all = (body) => () => {
    for (const f of ["tool/gmax.ts", "plugins/gmax.ts", "plugin/gmax.ts"]) write(path.join(oc, f), "x");
    if (body !== undefined) config(body)();
  };
  const install = [
    ["fresh", null],
    ["legacy and stale mcp", all({ $schema: "s", mcp: { other: { type: "local" }, gmax: { type: "local" } }, z: 1 })],
    ["mcp without gmax", config({ mcp: { gmax: false } })],
    ["bad config", config("{")],
    ["empty config", config("")],
    ["null config", config("null")],
    ["config dir is a file" + UNCAUGHT, () => write(oc, "f")],
  ];
  const uninstall = [
    ["nothing", null],
    ["all", all({ mcp: { gmax: { type: "local" }, b: 1 } })],
    ["bad config" + UNCAUGHT, all("{")],
    ["null config" + UNCAUGHT, config("null")],
    ["array config", config("[1]")],
  ];
  const mk = (cmd) => ([name, setup]) => ({ uncaught: name.endsWith(UNCAUGHT), name: `${cmd} ${name.replace(UNCAUGHT, "")}`, argv: [cmd], setup: setup ?? undefined });
  return [...install.map(mk("install-opencode")), ...uninstall.map(mk("uninstall-opencode"))];
}

function pluginCases(ctx) {
  const factory = path.join(ctx.home, ".factory");
  const noStubs = { PATH: `${path.dirname(process.execPath)}:/usr/bin:/bin` };
  const okStubs = stubbed(ctx, {
    claude: { "plugin marketplace list --json": ["[]"], "plugin list --json": ["[]"] },
    codex: { "mcp list --json": ["[]"] },
  });
  const everything = () => {
    fs.mkdirSync(path.join(ctx.home, ".claude", "plugins", "cache", "grepmax", "grepmax"), { recursive: true });
    write(path.join(ctx.home, ".config", "opencode", "tool", "gmax.ts"), "x");
    write(path.join(ctx.home, ".codex", "AGENTS.md"), "<!-- gmax:start -->\ngmax\n<!-- gmax:end -->");
    write(path.join(factory, "skills", "gmax", "SKILL.md"), "x");
  };
  const both = (...fns) => () => fns.forEach((f) => f?.());
  const mkFactory = () => fs.mkdirSync(factory, { recursive: true });
  const badDroid = () => write(path.join(factory, "settings.json"), "{ nope");
  const list = [
    ["status", ["plugin"]],
    ["status installed", ["plugin"], everything],
    ["status no clients", ["plugin"], null, noStubs],
    ["add unknown", ["plugin", "add", "zed"]],
    ["add droid not found", ["plugin", "add", "droid"]],
    ["add opencode", ["plugin", "add", "opencode"]],
    ["update codex", ["plugin", "update", "codex"], okStubs.setup, okStubs.env],
    ["add droid bad settings" + UNCAUGHT, ["plugin", "add", "droid"], both(mkFactory, badDroid)],
    ["add all default stubs" + UNCAUGHT, ["plugin", "add"], mkFactory],
    ["add all", ["plugin", "add", "all"], both(okStubs.setup, mkFactory), okStubs.env],
    ["add all droid fails", ["plugin", "add"], both(okStubs.setup, mkFactory, badDroid), okStubs.env],
    ["add all no clients", ["plugin", "add"], null, noStubs],
    ["add empty arg", ["plugin", "add", ""], null, noStubs],
    ["remove none", ["plugin", "remove"]],
    ["remove all", ["plugin", "remove", "all"], everything],
    ["remove droid missing", ["plugin", "remove", "droid"]],
    ["remove unknown", ["plugin", "remove", "zed"]],
    ["remove claude config dir", ["plugin", "remove", "claude"], () => fs.mkdirSync(path.join(ctx.W, "neutral", "cc", "plugins", "cache", "grepmax", "x"), { recursive: true }), { CLAUDE_CONFIG_DIR: "cc" }],
    ["remove codex", ["plugin", "remove", "codex"], everything],
    ["add claude fails" + UNCAUGHT, ["plugin", "add", "claude"]],
    ["add all claude fails" + UNCAUGHT, ["plugin", "add"], stubbed(ctx, { claude: {}, codex: { "mcp list --json": ["[]"] } }).setup, stubbed(ctx, {}).env],
    ["remove codex fails, no markers", ["plugin", "remove", "codex"], both(stubbed(ctx, { codex: { "mcp remove gmax": ["", 1, "x"] } }).setup, () => write(path.join(ctx.home, ".codex", "AGENTS.md"), "uses gmax\n")), stubbed(ctx, {}).env],
    ["bogus subcommand", ["plugin", "bogus"]],
    ["add extra arg", ["plugin", "add", "a", "b"]],
    ["install-claude-code no claude" + UNCAUGHT, ["install-claude-code"], null, noStubs],
    ["install-codex no codex", ["install-codex"], null, noStubs],
  ];
  return list.map(([name, argv, setup, env]) => ({ uncaught: name.endsWith(UNCAUGHT), name: `plugin ${name.replace(UNCAUGHT, "")}`, argv, setup: setup ?? undefined, env }));
}

function installerCases(ctx) {
  return [...installClaudeCases(ctx), ...installCodexCases(ctx), ...droidCases(ctx), ...opencodeCases(ctx), ...pluginCases(ctx)];
}

// --- doctor ------------------------------------------------------------------

function doctorCases(ctx) {
  const reg = path.join(ctx.data, "projects.json");
  const store = () => {
    for (const d of ["lancedb", "cache"]) fs.cpSync(path.join(ctx.FIXTURE, "data", d), path.join(ctx.data, d), { recursive: true });
    fs.copyFileSync(path.join(ctx.FIXTURE, "data", "projects.json"), reg);
  };
  const entries = () => JSON.parse(fs.readFileSync(reg, "utf8"));
  const addEntry = (extra) => () => {
    store();
    const list = entries();
    list.push({ ...list[0], ...extra });
    write(reg, json(list));
  };
  const old = (file) => {
    const t = new Date(Date.now() - 2 * 3600_000);
    fs.utimesSync(file, t, t);
  };
  const both = (...fns) => () => fns.forEach((f) => f());
  const lock = (body) => () => write(path.join(ctx.data, "LOCK"), body);
  const settings = (rel, v) => () => write(path.join(ctx.W, rel), typeof v === "string" ? v : json(v));
  const temp = () => {
    const f = path.join(ctx.data, "lancedb", "chunks.lance", "data", ".tmp-abandoned");
    write(f, "x".repeat(4096));
    old(f);
  };
  const bloat = () => write(path.join(ctx.data, "lancedb", "chunks.lance", "orphan.bin"), "o".repeat(1024 * 1024));
  const safety = () => write(path.join(ctx.home, ".gmax", "safety-stop.json"), json({ schemaVersion: 1, at: 1, reason: "test stop" }));
  const sandboxOn = { sandbox: { enabled: true } };
  const list = [
    ["empty home", [], undefined],
    ["fixture store", [], store],
    ["fixture store, daemon up", [], store, { daemon: true }],
    ["no projects", [], both(store, () => write(reg, "[]\n"))],
    ["stale lock", [], both(store, lock("999999999\n2026-12-01T10:00:00.000Z"))],
    ["stale lock, fix", ["--fix"], both(store, lock("999999999\n2026-12-01T10:00:00.000Z"))],
    ["bad lock", [], both(store, lock("not a pid"))],
    ["live lock", [], both(store, lock("1"))],
    ["abandoned temp", [], both(store, temp)],
    ["abandoned temp, fix", ["--fix"], both(store, temp)],
    ["nothing to fix", ["--fix"], store],
    ["orphaned project", [], addEntry({ root: path.join(ctx.W, "gone"), name: "gone" })],
    ["orphaned project, fix", ["--fix"], addEntry({ root: path.join(ctx.W, "gone"), name: "gone" })],
    ["invalid registry", [], addEntry({ root: path.join(ctx.W, "gone"), name: "" })],
    ["offline project", [], addEntry({ root: "/mnt/gmax-absent-volume/proj", name: "offline" })],
    ["stale chunker", [], addEntry({ root: path.join(ctx.FIXTURE, "repo", "src"), name: "old", chunkerVersion: 3 })],
    ["stale chunker, fix, no daemon", ["--fix"], addEntry({ root: path.join(ctx.FIXTURE, "repo", "src"), name: "old", chunkerVersion: 1 }), { env: { GMAX_NO_DAEMON: "1" } }],
    ["stale embedding", [], addEntry({ root: path.join(ctx.FIXTURE, "repo", "src"), name: "big", modelTier: "standard", vectorDim: 768, embeddingFingerprint: undefined })],
    ["legacy embedding", [], addEntry({ root: path.join(ctx.FIXTURE, "repo", "src"), name: "legacy", embeddingFingerprint: undefined })],
    ["unknown tier", [], both(store, () => write(path.join(ctx.data, "config.json"), json({ modelTier: "huge", vectorDim: 384 })))],
    ["schema width mismatch", [], both(store, () => write(path.join(ctx.data, "config.json"), json({ modelTier: "standard", vectorDim: 768, embedMode: "cpu" })))],
    ["gpu mode", [], both(store, () => write(path.join(ctx.data, "config.json"), json({ modelTier: "small", vectorDim: 384, embedMode: "gpu" })))],
    ["startup blocked", [], store, { env: { GMAX_NO_AUTOSTART: "1" } }],
    ["fix refused", ["--fix"], both(store, safety)],
    ["bloated, fix, no daemon", ["--fix"], both(store, bloat), { agentToo: true }],
    ["bloated, fix, daemon up", ["--fix"], both(store, bloat), { daemon: true }],
    ["bloated", [], both(store, bloat)],
    ["sandbox blocked", [], both(store, settings("home/.claude/settings.json", sandboxOn))],
    ["sandbox allowed", [], both(store, settings("home/.claude/settings.json", { sandbox: { enabled: true, network: { allowAllUnixSockets: true }, filesystem: { allowWrite: [`${ctx.data}/**`] } } }))],
    ["sandbox socket list", [], both(store, settings("home/.claude/settings.json", { sandbox: { network: { allowUnixSockets: ["$HOME/../data/daemon.sock"] }, filesystem: { allowWrite: ["~/../data"] } } }))],
    ["sandbox disabled", [], both(store, settings("home/.claude/settings.json", { sandbox: { enabled: false } }))],
    ["sandbox none", [], both(store, settings("home/.claude/settings.json", { model: "x" }))],
    ["sandbox unparseable", [], both(store, settings("home/.claude/settings.json", "{nope"))],
    ["sandbox unparseable + project", [], both(store, settings("home/.claude/settings.local.json", "{nope"), settings("neutral/.claude/settings.json", { sandbox: { filesystem: { allowWrite: ["../data"] } } }))],
  ];
  const out = [];
  for (const [name, args, setup, { agentToo, ...extra } = {}] of list) {
    out.push({ name: `doctor ${name}`, argv: ["doctor", ...args], setup, ...extra });
    if (!args.includes("--fix") || name.includes("refused") || agentToo) out.push({ name: `doctor ${name} (agent)`, argv: ["doctor", ...args, "--agent"], setup, ...extra });
  }
  return out;
}

function indexCases(ctx) {
  const repo = (extra = {}) => () => {
    const root = gitRepo(ctx);
    write(path.join(root, ".gmax.json"), json({ version: 1, addedAt: "2026-12-01T10:00:00.000Z" }));
    registered(ctx, [{ root, name: "repo", vectorDim: 384, modelTier: "small", embedMode: "cpu", lastIndexed: "", chunkCount: 0, status: "pending", ...extra }]);
  };
  return [
    { name: "index unregistered", argv: ["index"], cwd: "repo", setup: () => gitRepo(ctx) },
    { name: "index broken registry", argv: ["index"], cwd: "repo", setup: () => { gitRepo(ctx); write(path.join(ctx.data, "projects.json"), "[{"); } },
    { name: "index daemon up", argv: ["index"], cwd: "repo/src", setup: repo(), daemon: true },
    { name: "index path daemon up", argv: ["index", "--path", "../repo"], setup: repo({ chunkerVersion: 3 }), daemon: true },
    { name: "index dry run", argv: ["index", "--dry-run"], cwd: "repo", setup: repo(), daemon: true },
    { name: "index reset verbose", argv: ["index", "--reset", "-v"], cwd: "repo", setup: repo(), daemon: true },
    { name: "index quarantined", argv: ["index"], cwd: "repo", setup: repo(), env: { GMAX_NO_AUTOSTART: "1" } },
    { name: "index bypassed", argv: ["index", "--dry-run"], cwd: "repo", setup: repo(), env: { GMAX_NO_DAEMON: "1" } },
    { name: "index autostart marker reset", argv: ["index", "--reset"], cwd: "repo", setup: () => { repo()(); write(path.join(ctx.data, "autostart-disabled"), ""); } },
    { name: "index secondary store", argv: ["index"], cwd: "repo", setup: repo(), env: { GMAX_SECONDARY_STORE: "1", GMAX_NO_AUTOSTART: "1" } },
    { name: "index standard bypassed", argv: ["index"], cwd: "repo", setup: () => { repo({ vectorDim: 768, modelTier: "standard" })(); write(path.join(ctx.data, "config.json"), json({ modelTier: "standard", vectorDim: 768, embedMode: "cpu" })); }, env: { GMAX_NO_DAEMON: "1" } },
    // The gemma2 tier in-process, its worker refusing at start off the profile.
    { name: "index gemma2 tier no daemon", argv: ["index"], cwd: "repo", setup: () => { repo({ vectorDim: 768, modelTier: "gemma2", embedMode: "gpu" })(); write(path.join(ctx.data, "config.json"), json({ modelTier: "gemma2", vectorDim: 768, embedMode: "gpu" })); }, env: { GMAX_NO_DAEMON: "1", MLX_EMBED_PORT: "1" }, gemmaRefusal: true },
    // The same sync from search and skeleton, then (search) the query's
    // embedding failing on the next respawn.
    ...[["search", "alpha", "--sync", "--agent"], ["skeleton", "src/a.ts", "--sync"]].map((argv) => ({ name: `${argv[0]} --sync gemma2 tier no daemon`, argv, cwd: "repo", setup: () => { repo({ vectorDim: 768, modelTier: "gemma2", embedMode: "gpu" })(); write(path.join(ctx.data, "config.json"), json({ modelTier: "gemma2", vectorDim: 768, embedMode: "gpu" })); }, env: { GMAX_NO_DAEMON: "1", MLX_EMBED_PORT: "1" }, gemmaRefusal: true })),
  ];
}

function watchCases(ctx) {
  const stub = path.join(ctx.W, "stub-gmaxd");
  const gmaxd = (value) => () => {
    write(stub, `#!/bin/sh\nprintf '%s\\n' "$*" >> '${ctx.W}/gmaxd-argv.log'\n`);
    fs.chmodSync(stub, 0o755);
    write(path.join(ctx.data, "config.json"), json({ modelTier: "small", vectorDim: 384, embedMode: "cpu", gmaxd: value }));
  };
  const rustKey = () => write(path.join(ctx.data, "config.json"), json({ modelTier: "small", vectorDim: 384, embedMode: "cpu", gmaxd: ctx.RUST }));
  // The key names the binary as a package installs it, `gmax`, whose
  // basename alone would pick the CLI.
  const gmaxNamedKey = () => {
    const named = path.join(ctx.W, "pkg", "gmax");
    fs.mkdirSync(path.dirname(named), { recursive: true });
    fs.rmSync(named, { force: true });
    fs.symlinkSync(ctx.RUST, named);
    write(path.join(ctx.data, "config.json"), json({ modelTier: "small", vectorDim: 384, embedMode: "cpu", gmaxd: named }));
  };
  // A live PID in daemon.pid with no socket: this harness's own process.
  const busy = () => write(path.join(ctx.data, "daemon.pid"), String(process.pid));
  const unit = () => write(path.join(ctx.home, ".config", "systemd", "user", "gmax.service"), "[Service]\nExecStart=gmax watch --daemon\n");
  // A scripted daemon that answers 1 `status` with `answer`, then exits.
  const statusDaemon = (answer) => () => {
    const sock = path.join(ctx.data, "daemon.sock");
    const script = `require("node:net").createServer((c) => {
  c.on("error", () => {});
  c.once("data", () => c.end(${JSON.stringify(JSON.stringify(answer))} + "\\n", () => process.exit(0)));
}).listen(${JSON.stringify(sock)});
setTimeout(() => process.exit(0), 9000);`;
    spawn(process.execPath, ["-e", script], { detached: true, stdio: "ignore" }).unref();
    for (let i = 0; i < 100 && !fs.existsSync(sock); i++) spawnSync("sleep", ["0.1"]);
  };
  // A scripted daemon that answers each connection with the next of
  // `answers` and logs every line it receives to <W>/daemon-lines.log, then
  // exits after the last.
  const scriptedDaemon = (...answers) => () => {
    const sock = path.join(ctx.data, "daemon.sock");
    const log = path.join(ctx.W, "daemon-lines.log");
    const script = `const fs = require("node:fs");
const answers = ${JSON.stringify(answers.map((a) => JSON.stringify(a)))};
let n = 0;
require("node:net").createServer((c) => {
  c.on("error", () => {});
  c.once("data", (d) => {
    fs.appendFileSync(${JSON.stringify(log)}, String(d));
    const last = n === answers.length - 1;
    c.end(answers[Math.min(n++, answers.length - 1)] + "\\n", () => last && process.exit(0));
  });
}).listen(${JSON.stringify(sock)});
setTimeout(() => process.exit(0), 9000);`;
    spawn(process.execPath, ["-e", script], { detached: true, stdio: "ignore" }).unref();
    for (let i = 0; i < 100 && !fs.existsSync(sock); i++) spawnSync("sleep", ["0.1"]);
  };
  const repoRegistered = () => {
    const root = gitRepo(ctx);
    registered(ctx, [{ root, name: "repo", vectorDim: 384, modelTier: "small", embedMode: "cpu", status: "indexed", chunkCount: 3, lastIndexed: "2026-12-01T10:00:00.000Z" }]);
  };
  const both = (...fns) => () => fns.forEach((f) => f());
  // A per-project watcher's entry at `root`, written by Node's watcher store
  // under this harness's pid, with `heartbeat`'s nested `indexState` when
  // `state` is given (after a pause: lmdb-js commits the first put later).
  const projectWatcher = (root, state) => () => {
    const store = path.join(ctx.reference.root, "dist", "lib", "utils", "watcher-store.js");
    const script = `const ws = require(${JSON.stringify(store)});
ws.registerWatcher({ pid: ${process.pid}, projectRoot: ${JSON.stringify(root.replaceAll("<W>", ctx.W))}, startTime: Date.now() - 125000, status: "watching" });
${state ? `setTimeout(() => ws.heartbeat(${process.pid}, ${JSON.stringify(state)}), 300);` : ""}`;
    spawnSync(process.execPath, ["-e", script], { env: { ...process.env, GMAX_HOME: ctx.data }, stdio: "ignore" });
  };
  // That entry with its last 4 bytes cut, which Node's read throws on.
  // A per-project watcher entry holding msgpackr's extension values, packed
  // with inline records as lmdb-js writes them. `fields` is the source of a
  // JS object (it may use Date, Set, RegExp, Error and typed arrays); each
  // `[marker, hex]` in `splices` puts raw bytes where the string `marker`
  // was packed, for values msgpackr does not pack itself (a BigInt, type 0).
  const extWatcher = (root, fields, splices = []) => () => {
    const script = `const lmdb = require.resolve("lmdb", { paths: [${JSON.stringify(ctx.reference.root)}] });
const { open } = require(lmdb);
const { Packr } = require(require.resolve("msgpackr", { paths: [require("path").dirname(lmdb)] }));
const now = Date.now();
let bytes = Buffer.from(new Packr({ useRecords: true, moreTypes: true }).pack({ pid: ${process.pid}, projectRoot: ${JSON.stringify(root.replaceAll("<W>", ctx.W))}, ...(${fields}) }));
for (const [marker, hex] of ${JSON.stringify(splices)}) {
  const m = Buffer.concat([Buffer.from([0xa0 + marker.length]), Buffer.from(marker)]);
  const at = bytes.indexOf(m);
  bytes = Buffer.concat([bytes.subarray(0, at), Buffer.from(hex, "hex"), bytes.subarray(at + m.length)]);
}
const db = open({ path: ${JSON.stringify(path.join(ctx.data, "cache", "watchers.lmdb"))}, compression: true, encoding: "binary" });
db.putSync(${JSON.stringify(root.replaceAll("<W>", ctx.W))}, bytes);`;
    fs.mkdirSync(path.join(ctx.data, "cache"), { recursive: true });
    spawnSync(process.execPath, ["-e", script], { stdio: "ignore" });
  };
  const extRecovery = `{ gapCount: new Set([1, 2]), coveredGapCount: /a\\/b/gi, outstandingGapCount: new TypeError("bad"), terminalErrorCount: new Int16Array([1, -2]), reconciliationNeeded: new Date(1796887186784), lastScan: { id: "UNDEF", outcome: new Float64Array([0.5]) }, exclusions: { attached: new Date(NaN), literalCount: "BIGI", filterCount: new Uint8Array(0), fingerprint: new RangeError() } }`;
  const cutWatcher = (root) => () => {
    projectWatcher(root, { indexing: false, pendingFiles: 0 })();
    const script = `const { open } = require(require.resolve("lmdb", { paths: [${JSON.stringify(ctx.reference.root)}] }));
const db = open({ path: ${JSON.stringify(path.join(ctx.data, "cache", "watchers.lmdb"))}, compression: true, encoding: "binary" });
for (const { key, value } of db.getRange()) db.putSync(key, value.subarray(0, value.length - 4));`;
    spawnSync(process.execPath, ["-e", script], { stdio: "ignore" });
  };
  const recovery = { gapCount: 2, coveredGapCount: 1, outstandingGapCount: 1, terminalErrorCount: 0, reconciliationNeeded: true, lastScan: { id: "s1", outcome: "complete" }, exclusions: { attached: false, literalCount: 3, filterCount: 4, fingerprint: "ab" } };
  const richStatus = {
    ok: true, pid: 4242, mlx: { state: "running", model: "m", pid: 9, error: "e" },
    projects: [
      { root: "/r/a", status: "watching", indexState: { failedFiles: 2, degraded: true, watcherMode: "degraded", watcherReason: "too many files", lastReconciledAt: 1796887186784, catchupMs: 12, overflowCount: 3,
        queue: { live: 1, catchup: 2, cleanup: 0, activeFiles: 1, oldestLiveEditAgeMs: 1500 }, watcherRecovery: recovery } },
      { root: "/r/b", status: "watching", indexState: { watcherMode: "polling", catchupRunning: true, lastReconciledAt: "2026-12-01T10:00:00.000Z", queue: { live: 0, catchup: 0, cleanup: 0, activeFiles: 0, oldestLiveEditAgeMs: null }, watcherRecovery: { gapCount: 0 } } },
      { root: "/r/c", status: "pending" },
    ],
  };
  // `gmax watch --daemon -b` through the key, then its socket.
  const detachedDaemon = () => {
    const env = { PATH: "/usr/bin:/bin", HOME: ctx.home, GMAX_HOME: ctx.data, GMAX_PACKAGE_ROOT: ctx.candidate.root, GMAX_EMBED_MODE: "cpu", GMAX_WORKER_THREADS: "1" };
    spawnSync(ctx.RUST, ["gmax", "watch", "--daemon", "-b"], { argv0: "gmaxd", env, stdio: "ignore" });
    for (let i = 0; i < 300 && !fs.existsSync(path.join(ctx.data, "daemon.sock")); i++) spawnSync("sleep", ["0.1"]);
  };
  // What a read-only daemon answers: its service, a paused search, the 3
  // reads a paused daemon serves, and one it refuses.
  const repoRoot = "<W>/repo";
  const readOnlyAsks = [
    [{ cmd: "status" }, "service"],
    [{ cmd: "search", query: "add", projectRoot: repoRoot }],
    [{ cmd: "search", query: "add", projectRoot: "/nowhere" }],
    [{ cmd: "rows.skeleton", projectRoot: repoRoot, path: `${repoRoot}/src/a.ts` }],
    [{ cmd: "graph.resolve", projectRoot: repoRoot, target: "add" }],
    [{ cmd: "rows.locate", projectRoot: repoRoot, select: ["path"], matches: [{ kind: "definedSymbol", symbol: "add" }] }],
    [{ cmd: "rows.project", projectRoot: repoRoot }],
  ];
  const unitStarts = stubbed(ctx, {
    systemctl: { "--user --no-ask-password start --job-mode=fail gmax.service": [""], "--user show --property=MainPID --value gmax.service": ["4242\n"] },
  });
  return [
    { name: "watch read-only alone", argv: ["watch", "--read-only"] },
    { name: "watch bypassed", argv: ["watch", "--daemon"], env: { GMAX_NO_DAEMON: "1" } },
    { name: "watch quarantined", argv: ["watch", "--daemon"], env: { GMAX_NO_AUTOSTART: "1" } },
    { name: "watch secondary", argv: ["watch", "-d"], env: { GMAX_SECONDARY_STORE: "1" } },
    { name: "watch daemon path", argv: ["watch", "--daemon", "--path", "x"] },
    { name: "watch daemon bg path", argv: ["watch", "--daemon", "-b", "-p", "x"] },
    { name: "watch gmaxd relative", argv: ["watch", "--daemon"], setup: gmaxd("bin/gmaxd") },
    { name: "watch gmaxd not executable", argv: ["watch", "--daemon"], setup: () => { gmaxd(stub)(); fs.chmodSync(stub, 0o644); } },
    { name: "watch gmaxd read-only", argv: ["watch", "--daemon", "--read-only"], setup: gmaxd(stub) },
    { name: "watch gmaxd exec", argv: ["watch", "--daemon"], setup: gmaxd(stub) },
    // Node leaves: with no key the Rust side runs gmaxd itself where Node runs
    // its own daemon, so a keyless foreground case compares what a client sees
    // (ready, ping version, the PID being the command's, the exit on SIGTERM,
    // daemon.pid and the socket removed); with the key both run gmaxd.
    { name: "watch daemon foreground, no key", argv: ["watch", "--daemon"], foreground: true },
    { name: "watch daemon foreground, rust key", argv: ["watch", "--daemon"], setup: rustKey, foreground: true },
    { name: "watch daemon foreground, key named gmax", argv: ["watch", "--daemon"], setup: gmaxNamedKey, foreground: true, expect: '"ready":true' },
    { name: "watch daemon bg, no key", argv: ["watch", "--daemon", "-b"], daemonFiles: true },
    { name: "watch daemon bg, rust key", argv: ["watch", "--daemon", "-b"], setup: rustKey, daemonFiles: true },
    { name: "watch daemon bg, same version", argv: ["watch", "--daemon", "-b"], daemon: true },
    { name: "watch daemon bg, read-only same version", argv: ["watch", "--daemon", "-b", "--read-only"], daemon: true },
    { name: "watch daemon bg, other version, start only", argv: ["watch", "--daemon", "-b"], daemon: true, daemonVersion: "0.0.1", env: { GMAX_DAEMON_START_ONLY: "1" } },
    { name: "watch daemon bg, other version", argv: ["watch", "--daemon", "-b"], setup: rustKey, daemon: true, daemonVersion: "0.0.1", daemonFiles: true },
    { name: "watch daemon bg, busy", argv: ["watch", "--daemon", "-b"], setup: busy },
    { name: "watch daemon bg, busy, start only", argv: ["watch", "--daemon", "-b"], setup: busy, env: { GMAX_DAEMON_START_ONLY: "1" } },
    { name: "watch daemon bg, busy read-only", argv: ["watch", "--daemon", "-b", "--read-only"], setup: busy },
    { name: "watch daemon bg, unit fails", argv: ["watch", "--daemon", "-b"], setup: unit, unsetGmaxHome: true },
    { name: "watch daemon bg, unit starts", argv: ["watch", "--daemon", "-b"], ...unitStarts, setup: () => { unit(); unitStarts.setup(); }, unsetGmaxHome: true },
    { name: "watch daemon bg, unit read-only", argv: ["watch", "--daemon", "-b", "--read-only"], setup: unit, unsetGmaxHome: true },
    // With no key the read-only daemon is gmaxd's on the Rust side. The
    // detached child starts after the bg case reads its log, so these
    // foreground cases drive it, ahead of the bg case, whose detached Node
    // daemon is still starting when the next case runs: a fresh home has no store, one with an empty
    // `lancedb` has no table, and each read answers why as Node's does.
    { name: "watch daemon foreground, read-only no key", argv: ["watch", "--daemon", "--read-only"], setup: repoRegistered, foreground: true, ask: readOnlyAsks },
    { name: "watch daemon foreground, read-only quarantined", argv: ["watch", "--daemon", "--read-only"], setup: repoRegistered, env: { GMAX_NO_AUTOSTART: "1" }, foreground: true, ask: readOnlyAsks },
    { name: "watch daemon foreground, read-only no table", argv: ["watch", "--daemon", "--read-only"], setup: () => (repoRegistered(), fs.mkdirSync(path.join(ctx.data, "lancedb"))), foreground: true, ask: readOnlyAsks },
    { name: "watch daemon bg, read-only no key", argv: ["watch", "--daemon", "-b", "--read-only"], daemonFiles: true },
    { name: "watch status, no daemon", argv: ["watch", "status"] },
    { name: "watch status, per-project watcher", argv: ["watch", "status"], setup: projectWatcher("<W>/repo") },
    { name: "watch status, per-project watcher recovery", argv: ["watch", "status"],
      setup: projectWatcher("<W>/repo", { indexing: false, pendingFiles: 0, watcherMode: "native", queue: { live: 1, catchup: 2, cleanup: 0, activeFiles: 1, oldestLiveEditAgeMs: 1500 }, watcherRecovery: recovery }) },
    { name: "watch status, per-project watcher no recovery", argv: ["watch", "status"], setup: projectWatcher("<W>/repo", { indexing: true, pendingFiles: 3 }) },
    { name: "watch status, per-project watcher cut short", uncaught: true, argv: ["watch", "status"], setup: cutWatcher("<W>/repo") },
    // Entries holding msgpackr's extension values, read and printed as Node's
    // template strings print them (TZ fixed for a Date's own string).
    { name: "watch status, watcher Date fields", argv: ["watch", "status"], env: { TZ: "UTC" },
      setup: extWatcher("<W>/repo", `{ startTime: new Date(now - 125000), status: "watching", lastHeartbeat: new Date(now), indexState: { indexing: false, queue: { live: new Date(0), catchup: 0, cleanup: 0, activeFiles: 1, oldestLiveEditAgeMs: new Date(1500) }, watcherRecovery: { gapCount: 0 } }, indexStateAt: new Date(1796887186784) }`) },
    { name: "watch status, watcher extension values", argv: ["watch", "status"], env: { TZ: "UTC" },
      setup: extWatcher("<W>/repo", `{ startTime: now - 125000, status: "watching", lastHeartbeat: now, indexState: { watcherRecovery: ${extRecovery} }, indexStateAt: now }`, [["UNDEF", "d40000"], ["BIGI", "c709420000000000000001ff"]]) },
    { name: "watch status, watcher BigInt start", uncaught: true, argv: ["watch", "status"], env: { TZ: "UTC" },
      setup: extWatcher("<W>/repo", `{ startTime: "BIGI", status: "watching" }`, [["BIGI", "d4427f"]]) },
    { name: "watch status, watcher BigInt heartbeat", uncaught: true, argv: ["watch", "status"], env: { TZ: "UTC" },
      setup: extWatcher("<W>/repo", `{ startTime: now, status: "watching", lastHeartbeat: "BIGI" }`, [["BIGI", "d4427f"]]) },
    { name: "watch status, watcher invalid sample", uncaught: true, argv: ["watch", "status"], env: { TZ: "UTC" },
      setup: extWatcher("<W>/repo", `{ startTime: now, status: "watching", indexState: { watcherRecovery: { gapCount: 1 } }, indexStateAt: new Date(NaN) }`) },
    { name: "watch project, not registered", argv: ["watch"], cwd: "repo", setup: () => gitRepo(ctx) },
    { name: "watch project path, not registered", argv: ["watch", "-p", "<W>/repo", "--no-idle-timeout"], setup: () => gitRepo(ctx) },
    { name: "watch project, running", argv: ["watch"], cwd: "repo/src", setup: both(repoRegistered, projectWatcher("<W>/repo")) },
    { name: "watch project, covered", argv: ["watch", "--path", "<W>/repo/src"], setup: both(repoRegistered, projectWatcher("<W>/repo")) },
    { name: "watch project, running elsewhere", argv: ["watch"], cwd: "repo", setup: both(() => gitRepo(ctx), projectWatcher("<W>/other")) },
    // The detached child must see this empty registry before the next case registers the repo.
    { name: "watch project bg, not registered", argv: ["watch", "-b"], cwd: "repo", setup: () => gitRepo(ctx), noFiles: true, waitForProjectWatcher: true },
    // The per-project watcher in the foreground: its initial sync, the entry
    // Node's `watch status` reads, a reindex, and the stop on SIGTERM.
    { name: "watch project foreground, reindex", argv: ["watch", "--no-idle-timeout"], cwd: "repo", setup: repoRegistered, foreground: true, ready: "File watcher active", touch: "<W>/repo/src/a.ts" },
    { name: "watch project foreground path", argv: ["watch", "-p", "<W>/repo"], setup: repoRegistered, foreground: true, ready: "File watcher active" },
    // Register the configured generation. Make the first file only
    // after startup so the offline sidecar exercises the retry queue.
    {
      name: "watch project foreground, custom mlx model", argv: ["watch", "--no-idle-timeout"], cwd: "repo",
      env: { MLX_EMBED_PORT: "1" },
      setup() {
        const identity = { modelTier: "small", vectorDim: 384, embedMode: "cpu", mlxModel: "me/my-mlx" };
        const root = path.join(ctx.W, "repo");
        for (const dir of [".git", "src"]) fs.mkdirSync(path.join(root, dir), { recursive: true });
        registered(ctx, [{ root, name: "repo", ...identity, status: "indexed", chunkCount: 0, lastIndexed: "2026-12-01T10:00:00.000Z" }]);
        write(path.join(ctx.data, "config.json"), json(identity));
      },
      foreground: true, ready: "File watcher active", touch: "<W>/repo/src/a.ts", defer: true,
    },
    { name: "watch status, daemon up", argv: ["watch", "status"], daemon: true },
    { name: "watch status, scripted projects", argv: ["watch", "status"], setup: statusDaemon(richStatus) },
    { name: "watch status, scripted empty", argv: ["watch", "status"], setup: statusDaemon({ ok: true, pid: 7, projects: [] }) },
    { name: "watch stop, no daemon", argv: ["watch", "stop"] },
    { name: "watch stop all, no daemon", argv: ["watch", "stop", "--all"] },
    { name: "watch stop, daemon up", argv: ["watch", "stop"], daemon: true },
    { name: "watch stop all, daemon up", argv: ["watch", "stop", "--all"], daemon: true },
    { name: "watch pin, not registered", argv: ["watch", "pin"], cwd: "repo", setup: () => gitRepo(ctx) },
    { name: "watch pin, broken registry", uncaught: true, argv: ["watch", "pin"], cwd: "repo", setup: () => { gitRepo(ctx); write(path.join(ctx.data, "projects.json"), "[{"); } },
    { name: "watch pin, no daemon", argv: ["watch", "pin"], cwd: "repo", setup: repoRegistered },
    { name: "watch pin, bypassed", argv: ["watch", "pin"], cwd: "repo", setup: repoRegistered, env: { GMAX_NO_DAEMON: "1" } },
    { name: "watch pin, pinned", argv: ["watch", "pin"], cwd: "repo/src", setup: both(repoRegistered, scriptedDaemon({ ok: true, pid: 7, pinned: true })) },
    { name: "watch pin, dir", argv: ["watch", "pin", "<W>/repo/src/deep"], setup: both(repoRegistered, scriptedDaemon({ ok: true, pid: 7, pinned: true })) },
    { name: "watch pin, daemon without pins", argv: ["watch", "pin"], cwd: "repo", setup: both(repoRegistered, scriptedDaemon({ ok: true, pid: 7 }, { ok: true })) },
    { name: "watch pin, refused", argv: ["watch", "pin"], cwd: "repo", setup: both(repoRegistered, scriptedDaemon({ ok: false, error: "gmax is paused" })) },
    { name: "watch pin, refused with no error", argv: ["watch", "pin"], cwd: "repo", setup: both(repoRegistered, scriptedDaemon({ ok: false })) },
    { name: "watch unpin, not registered", argv: ["watch", "unpin", "<W>/elsewhere"], setup: repoRegistered },
    { name: "watch unpin, no daemon", argv: ["watch", "unpin"], cwd: "repo", setup: repoRegistered },
    { name: "watch unpin, unpinned", argv: ["watch", "unpin", "<W>/repo"], setup: both(repoRegistered, scriptedDaemon({ ok: true })) },
    { name: "watch unpin, refused", argv: ["watch", "unpin"], cwd: "repo", setup: both(repoRegistered, scriptedDaemon({ ok: false, error: "busy" })) },
    { name: "watch unpin, daemon up", argv: ["watch", "unpin"], cwd: "repo", setup: repoRegistered, daemon: true },
    { name: "watch restart, bypassed", argv: ["watch", "restart"], env: { GMAX_NO_DAEMON: "1" } },
    { name: "watch restart json, bypassed", argv: ["watch", "restart", "--json"], env: { GMAX_NO_DAEMON: "1" } },
    { name: "watch restart, quarantined", argv: ["watch", "restart"], env: { GMAX_NO_AUTOSTART: "1" } },
    { name: "watch restart, secondary", argv: ["watch", "restart"], env: { GMAX_SECONDARY_STORE: "1" } },
    { name: "watch restart, read-only home", argv: ["watch", "restart", "--json"], setup: () => fs.chmodSync(ctx.data, 0o555) },
    // Both sides start gmaxd through the key, so what differs is only when
    // each snapshot catches the new daemon.
    { name: "watch restart, no daemon", argv: ["watch", "restart"], setup: rustKey, daemonFiles: true },
    // The daemon to replace is started detached in setup: the harness's own
    // daemon is its child, a zombie that never stops existing while the
    // command runs.
    { name: "watch restart, daemon up", argv: ["watch", "restart"], setup: () => { rustKey(); detachedDaemon(); }, daemonFiles: true },
    { name: "add index daemon fails", argv: ["add"], cwd: "repo", setup: () => { gitRepo(ctx); gmaxd(stub)(); } },
  ];
}

function tornStoreCases(ctx) {
  const table = path.join(ctx.data, "lancedb", "chunks.lance");
  const store = () => {
    for (const d of ["lancedb", "cache"]) fs.cpSync(path.join(ctx.FIXTURE, "data", d), path.join(ctx.data, d), { recursive: true });
    fs.copyFileSync(path.join(ctx.FIXTURE, "data", "projects.json"), path.join(ctx.data, "projects.json"));
  };
  const manifest = (v) => path.join(table, "_versions", `${18446744073709551615n - BigInt(v)}.manifest`);
  const txn = (v) => path.join(table, "_transactions", fs.readdirSync(path.join(table, "_transactions")).find((n) => n.startsWith(`${v}-`)));
  const empty = (f) => fs.truncateSync(f, 0);
  const tornTail = () => {
    store();
    empty(manifest(8));
    empty(txn(7));
  };
  const list = [
    ["healthy", [], store],
    ["healthy, fix", ["--fix"], store],
    ["no store", [], undefined],
    ["torn tail", [], tornTail],
    ["torn tail, fix", ["--fix"], tornTail],
    ["torn tail, old txn empty", [], () => (tornTail(), empty(txn(2)))],
    ["unparseable manifest", [], () => (store(), fs.writeFileSync(manifest(8), "x".repeat(40)))],
    ["all manifests empty", [], () => {
      store();
      for (let v = 1; v <= 8; v++) empty(manifest(v));
    }],
    ["data file short", [], () => {
      store();
      const dir = path.join(table, "data");
      fs.truncateSync(path.join(dir, fs.readdirSync(dir).sort()[0]), 10);
    }],
    ["fix refused", ["--fix"], () => (tornTail(), write(path.join(ctx.home, ".gmax", "safety-stop.json"), json({ schemaVersion: 1, at: 1, reason: "test stop" })))],
  ];
  const out = [];
  for (const [name, args, setup] of list) {
    out.push({ name: `doctor --torn-store ${name}`, argv: ["doctor", "--torn-store", ...args], setup });
    out.push({ name: `doctor --torn-store ${name} (agent)`, argv: ["doctor", "--torn-store", ...args, "--agent"], setup });
  }
  return out;
}

// compact, fts-refresh, recover, summarize and investigate (R6-4d). The store
// copies sit under a `lancedb` directory, which the snapshot skips, so their
// receipts and data are not compared; refusals leave them untouched.
function storeMaintenanceCases(ctx) {
  const store = (home = ctx.data) => () => {
    for (const d of ["lancedb", "cache"]) fs.cpSync(path.join(ctx.FIXTURE, "data", d), path.join(home, d), { recursive: true });
    if (home === ctx.data) fs.copyFileSync(path.join(ctx.FIXTURE, "data", "projects.json"), path.join(ctx.data, "projects.json"));
  };
  const both = (...fns) => () => fns.forEach((f) => f());
  const lancedb = path.join(ctx.data, "lancedb");
  const T = "<W>/data/lancedb/chunks.lance";
  const receipt = (name, body) => () => write(path.join(lancedb, name), typeof body === "string" ? body : `${JSON.stringify(body)}\n`);
  const fts = (body) => receipt(".gmax-fts-refresh.json", body);
  const prune = (body) => receipt(".gmax-prune-state.json", body);
  const marker = (home = ctx.data) => () => write(path.join(home, "autostart-disabled"), "");
  const attempt = "0f8e4a52-1c3d-4b6e-9a7f-2d5c8b1e3f60";
  const ftsRunning = { schemaVersion: 1, storeIdentity: lancedb, attemptId: attempt, expectedVersion: 8, startedAt: 1, outcome: "running" };
  const pruneRunning = { schemaVersion: 1, storeIdentity: lancedb, attemptId: "a1", version: 8, cutoffMs: 1, startedAt: 1, outcome: "running" };
  const noAutostart = { env: { GMAX_NO_AUTOSTART: "1" } };
  // A shared store lease held by `gmaxd lease` for 15 s, as a reader would.
  const holdShared = () => {
    const env = { PATH: "/usr/bin:/bin", HOME: ctx.home, GMAX_HOME: ctx.data };
    spawn(ctx.RUST, ["lease", "--store", lancedb, "--mode", "shared", "--hold-ms", "15000"], { detached: true, stdio: "ignore", env }).unref();
    const readers = path.join(`${lancedb}.lease`, "readers");
    for (let i = 0; i < 100 && !(fs.existsSync(readers) && fs.readdirSync(readers).length > 0); i++) spawnSync("sleep", ["0.1"]);
  };
  const alt = path.join(ctx.W, "alt");
  // A table written through Node's LanceDB package (on a copy of the
  // fixture's store when `fromFixture`), built once a run and copied to
  // <W>/data/lancedb for each side, so both compact the same files.
  const lanceTable = (body, fromFixture = false) => () => {
    const key = createHash("sha256").update(`${fromFixture}\n${body}`).digest("hex").slice(0, 12);
    const built = path.join(path.dirname(ctx.W), "lance-setup", key);
    if (!fs.existsSync(built)) {
      const tmp = `${built}.tmp`;
      fs.rmSync(tmp, { recursive: true, force: true });
      if (fromFixture) fs.cpSync(path.join(ctx.FIXTURE, "data", "lancedb"), tmp, { recursive: true });
      const pkg = path.join(ctx.reference.root, "node_modules", "@lancedb", "lancedb");
      const script = `const lancedb = require(${JSON.stringify(pkg)});\n(async () => {\nconst db = await lancedb.connect(${JSON.stringify(tmp)});\n${body}\n})().catch((e) => { console.error(e); process.exit(1); });`;
      const r = spawnSync(process.execPath, ["-e", script], { encoding: "utf8" });
      if (r.status !== 0) throw new Error(`lance setup failed: ${r.stderr}`);
      fs.renameSync(tmp, built);
    }
    fs.rmSync(lancedb, { recursive: true, force: true });
    fs.cpSync(built, lancedb, { recursive: true });
  };
  const rows = '[{ id: "a", content: "alpha beta" }, { id: "b", content: "gamma delta" }]';
  const list = [
    ["compact help", ["compact", "--help"]],
    ["compact no store argument", ["compact"]],
    ["compact without --once", ["compact", "<W>/data/lancedb"], store()],
    ["compact missing store", ["compact", "<W>/nowhere", "--once"]],
    ["compact store without table", ["compact", "<W>/neutral", "--once"]],
    ["compact relative store", ["compact", "../data/lancedb", "--once", "--target-mib", "0"], store()],
    ["compact target too big", ["compact", "<W>/data/lancedb", "--once", "--target-mib", "64"], store()],
    ["compact target not a number", ["compact", "<W>/data/lancedb", "--once", "--target-mib", "abc"], store()],
    ["compact target fraction", ["compact", "<W>/data/lancedb", "--once", "--target-mib", "0.0000001"], store()],
    ["compact quarantined", ["compact", "<W>/data/lancedb", "--once"], store(), noAutostart],
    ["compact host safety stop", ["compact", "<W>/data/lancedb", "--once"], both(store(), () => write(path.join(ctx.home, ".gmax", "safety-stop.json"), json({ schemaVersion: 1, at: 1, reason: "test stop" })))],
    ["compact runs", ["compact", "<W>/data/lancedb", "--once"], store()],
    ["compact runs relative", ["compact", "../data/lancedb", "--once"], store()],
    // The fixture's 32 rows are 274,435 bytes to Node (8,576.09 a row), so 3
    // rows fit in 0.024537 MiB (11 fragments) and not in 0.024536 (16).
    ["compact 3 rows a fragment", ["compact", "<W>/data/lancedb", "--once", "--target-mib", "0.024537"], store()],
    ["compact 2 rows a fragment", ["compact", "<W>/data/lancedb", "--once", "--target-mib", "0.024536"], store()],
    ["compact one row a fragment", ["compact", "<W>/data/lancedb", "--once", "--target-mib", "0.000001"], store()],
    // 100 small fragments: both bindings' Lance warns once on stderr.
    ["compact small fragments warning", ["compact", "<W>/data/lancedb", "--once", "--target-mib", "0.5"], both(store(), lanceTable('const t = await db.openTable("chunks"); const rows = await t.query().toArrow(); for (let i = 0; i < 99; i++) await t.add(rows);', true))],
    ["compact lease held", ["compact", "<W>/data/lancedb", "--once"], both(store(), holdShared)],
    ["compact unknown index", ["compact", "<W>/data/lancedb", "--once"], both(store(), lanceTable('await (await db.openTable("chunks")).createIndex("hash", { config: lancedb.Index.btree(), name: "hash_idx" });', true))],
    ["compact no live rows", ["compact", "<W>/data/lancedb", "--once"], lanceTable(`const t = await db.createTable("chunks", ${rows}); await t.delete("true");`)],
    // No path column: the rewrite is made, path_idx fails and the source
    // version is restored as head.
    ["compact restores after a failed index", ["compact", "<W>/data/lancedb", "--once"], lanceTable(`await db.createTable("chunks", ${rows});`)],

    ["fts-refresh help", ["fts-refresh", "--help"]],
    ["fts-refresh no table", ["fts-refresh"]],
    ["fts-refresh status", ["fts-refresh", "--table", T], store()],
    ["fts-refresh status relative", ["fts-refresh", "--table", "../data/lancedb/chunks.lance"], store()],
    ["fts-refresh missing table", ["fts-refresh", "--table", "<W>/nowhere/chunks.lance"]],
    ["fts-refresh not chunks.lance", ["fts-refresh", "--table", "<W>/data/lancedb"], store()],
    ["fts-refresh receipt bad json", ["fts-refresh", "--table", T], both(store(), fts("{nope"))],
    ["fts-refresh receipt oversized", ["fts-refresh", "--table", T], both(store(), fts("x".repeat(20000)))],
    ["fts-refresh receipt invalid", ["fts-refresh", "--table", T], both(store(), fts({ schemaVersion: 2 }))],
    ["fts-refresh receipt running", ["fts-refresh", "--table", T], both(store(), fts(ftsRunning))],
    ["fts-refresh receipt moved", ["fts-refresh", "--table", T], both(store(), fts({ ...ftsRunning, storeIdentity: "/elsewhere", outcome: "uncertain" }))],
    ["fts-refresh check without version", ["fts-refresh", "--table", T, "--check"], store()],
    ["fts-refresh check fractional version", ["fts-refresh", "--table", T, "--check", "--expected-version", "1.5"], store()],
    ["fts-refresh check and run", ["fts-refresh", "--table", T, "--check", "--run", "--expected-version", "8"], store()],
    ["fts-refresh check quarantined", ["fts-refresh", "--table", T, "--check", "--expected-version", "8"], store(), noAutostart],
    ["fts-refresh check store home quarantined", ["fts-refresh", "--table", "<W>/alt/lancedb/chunks.lance", "--check", "--expected-version", "8"], both(store(alt), () => write(path.join(alt, "safety-stop.json"), "{}"))],
    ["fts-refresh check lease held", ["fts-refresh", "--table", T, "--check", "--expected-version", "8"], both(store(), holdShared)],
    ["fts-refresh check", ["fts-refresh", "--table", T, "--check", "--expected-version", "8"], store(), { cleanupRuntime: true }],
    ["fts-refresh run stale version", ["fts-refresh", "--table", T, "--run", "--expected-version", "3"], store(), { cleanupRuntime: true }],

    ["recover help", ["recover", "--help"]],
    ["recover status", ["recover", "--table", T], store()],
    ["recover status json", ["recover", "--table", T, "--json"], store()],
    ["recover status version before table", ["recover", "--version", "3", "--table", T], store()],
    ["recover status receipt running", ["recover", "--table", T], both(store(), prune(pruneRunning))],
    ["recover receipt bad json", ["recover", "--table", T], both(store(), prune("{nope"))],
    ["recover receipt oversized", ["recover", "--table", T], both(store(), prune("x".repeat(20000)))],
    ["recover receipt invalid", ["recover", "--table", T], both(store(), prune({ schemaVersion: 1 }))],
    ["recover cutoff shape", ["recover", "--table", T, "--cutoff", "yesterday"], store()],
    ["recover cutoff calendar", ["recover", "--table", T, "--cutoff", "2026-02-30T00:00:00Z"], store()],
    ["recover cutoff missing table", ["recover", "--table", "<W>/nowhere.lance", "--cutoff", "nope"]],
    ["recover missing table", ["recover", "--table", "<W>/nowhere.lance"]],
    ["recover not a lance table", ["recover", "--table", "<W>/data"], store()],
    ["recover prune without version", ["recover", "--table", T, "--prune", "--cutoff", "2026-01-01T00:00:00Z"], store()],
    ["recover prune future cutoff", ["recover", "--table", T, "--prune", "--version", "8", "--cutoff", "2999-01-01T00:00:00Z"], store()],
    ["recover prune uncertain", ["recover", "--table", T, "--prune", "--version", "8", "--cutoff", "2026-01-01T00:00:00Z"], both(store(), prune(pruneRunning))],
    ["recover check without marker", ["recover", "--table", T, "--check"], store()],
    ["recover check", ["recover", "--table", T, "--check"], both(store(), marker())],
    ["recover check json", ["recover", "--table", T, "--check", "--json"], both(store(), marker())],
    ["recover prune", ["recover", "--table", T, "--prune", "--version", "8", "--cutoff", "2026-01-01T00:00:00Z"], both(store(), marker())],
    ["recover prune acknowledged", ["recover", "--table", T, "--prune", "--version", "8", "--cutoff", "2026-01-01T00:00:00Z", "--acknowledge-uncertain", "a1"], both(store(), prune(pruneRunning), marker())],

    ["summarize help", ["summarize", "--help"]],
    ["summarize no daemon", ["summarize"], () => gitRepo(ctx), { cwd: "repo" }],
    ["summarize no daemon path", ["summarize", "-p", "src"], () => gitRepo(ctx), { cwd: "repo" }],
    ["summarize daemon up", ["summarize"], both(store(), () => gitRepo(ctx)), { cwd: "repo", daemon: true }],
    ["summarize daemon up path", ["summarize", "--path", "src"], both(store(), () => gitRepo(ctx)), { cwd: "repo", daemon: true }],

    ["investigate help", ["investigate", "--help"]],
    ["investigate no question", ["investigate"]],
    ["investigate root not added", ["investigate", "what is this?", "--root", "nope"]],
    ["investigate bypassed", ["investigate", "what is this?"], undefined, { env: { GMAX_NO_DAEMON: "1" } }],
    ["investigate quarantined", ["investigate", "what is this?"], undefined, noAutostart],
    ["investigate llm off", ["investigate", "what is this?", "-v"], store(), { daemon: true }],
    ["investigate llm binary missing", ["investigate", "what is this?"], both(store(), () => write(path.join(ctx.data, "config.json"), json({ modelTier: "small", vectorDim: 384, embedMode: "cpu", llmEnabled: true }))), { daemon: true }],
  ];
  return list.map(([name, argv, setup, extra]) => ({ name, argv, setup, ...(extra ?? {}) }));
}

// setup is a clack wizard on piped stdin. Node takes stdin in 64 KiB reads
// and drops keys left in a read once a prompt closes, so the second prompt
// is reached only by keys after the first 65,536 bytes.
function setupCases(ctx) {
  const cfg = (v) => () => write(path.join(ctx.data, "config.json"), typeof v === "string" ? v : json(v));
  const second = (keys) => `${"x".repeat(65535)}\r${keys}`;
  // The swift grammar is bundled with Node's package, so installing it is offline.
  const noSwift = () => {
    const dir = path.join(ctx.home, ".gmax", "grammars");
    const src = fs.readlinkSync(dir);
    fs.unlinkSync(dir);
    fs.mkdirSync(dir);
    for (const f of fs.readdirSync(src)) if (f !== "tree-sitter-swift.wasm") fs.symlinkSync(path.join(src, f), path.join(dir, f));
  };
  const list = [
    ["help", ["setup", "--help"]],
    ["stdin closed", "", null],
    ["enter", "\r", null],
    ["down enter", "\x1b[B\r", null],
    ["vim keys", "jkj\r", null],
    ["wrap up", "\x1b[A\x1b[A\r", null],
    ["newline does not submit", "\n", null],
    ["y at select", "y\r", null],
    ["ctrl-c", "\x03", null],
    ["escape", "\x1b", null],
    ["escape then down", "\x1b[B\x1b", null],
    ["ctrl-d", "\x04", null],
    ["ctrl-d then enter", "\x04\r", null],
    ["text ctrl-d", "ab\x04", null],
    ["second read no", second("n"), null],
    ["second read yes" + UNCAUGHT, second("y"), null],
    ["second read enter" + UNCAUGHT, second("\r"), null],
    ["second read toggle enter", second("\x1b[C\r"), null],
    ["second read escape", second("\x1b"), null],
    ["second read ctrl-c", second("\x03"), null],
    ["standard gpu stored" + UNCAUGHT, second("\rn"), cfg({ modelTier: "standard", vectorDim: 768, embedMode: "gpu" })],
    ["tier changed", "\x1b[B\r", cfg({ modelTier: "small", vectorDim: 384, embedMode: "cpu", indexedAt: "2026-12-01T10:00:00.000Z", queryLog: true })],
    ["tier changed no dim", "\x1b[B\r", cfg({ modelTier: "small", embedMode: "cpu", indexedAt: "x" })],
    ["mode changed", "\r", cfg({ modelTier: "small", vectorDim: 384, indexedAt: "x", mlxModel: "m" })],
    ["mode null", "\r", cfg({ modelTier: "small", vectorDim: 384, indexedAt: "x", embedMode: null })],
    ["gemma2 stored", "\r", cfg({ modelTier: "gemma2", vectorDim: 768, embedMode: "gpu" })],
    ["unknown tier", "\r", cfg({ modelTier: "huge", embedMode: "tpu" })],
    ["bad json", "\r", cfg("{nope")],
    ["array config", "\r", cfg("[1,2]")],
    ["TERM linux", "\x1b[B\r", null, { TERM: "linux" }],
    ["accessible", "\x1b[B\r", null, { ACCESSIBLE: "1" }],
    ["force color", "\r", null, { FORCE_COLOR: "1" }, undefined, { stripSgr: true }],
    ["grammar missing", "\r", noSwift, {}],
    ["home missing", "\r", null, { GMAX_HOME: path.join(ctx.W, "fresh-home") }],
    ["home read-only" + UNCAUGHT, "\r", () => fs.chmodSync(ctx.data, 0o555)],
  ];
  return [
    ...list.map(([name, input, setup, env, handoffs, extra]) => {
      const argv = Array.isArray(input) ? input : ["setup"];
      return { uncaught: name.endsWith(UNCAUGHT), name: `setup ${name.replace(UNCAUGHT, "")}`, argv, stdin: Array.isArray(input) ? "" : input, setup: setup ?? undefined, env, handoffs, ...extra };
    }),
    { name: "setup daemon up", argv: ["setup"], stdin: "\r", daemon: true },
  ];
}

// --- first-run downloads ----------------------------------------------------

// Models and grammars downloaded from the loopback stub (downloads.mjs):
// what each side prints, and every file it wrote. A setup case that
// downloads a model sends keys through to the outro, since Node's setup
// waits out its download worker's 5-minute timer when a prompt ends on
// end of input.
function firstRunCases(ctx) {
  const second = (keys) => `${"x".repeat(65535)}\r${keys}`;
  const DENSE = "onnx-community/granite-embedding-small-english-r2-ONNX";
  const COLBERT = "ryandono/mxbai-edge-colbert-v0-17m-onnx-int8";
  const hf = (id, file) => `huggingface.co/${id}/resolve/main/${file}`;
  const PYTHON = "github.com/tree-sitter/tree-sitter-python/releases/download/v0.25.0/tree-sitter-python.wasm";
  const GO = "github.com/tree-sitter/tree-sitter-go/releases/download/v0.25.0/tree-sitter-go.wasm";
  const none = () => {};
  const models = (skip) => () => seedModels(ctx, skip);
  const grammars = (skip) => () => seedGrammars(ctx, skip);
  const both = (...fns) => () => fns.forEach((f) => f());
  const repo = () => gitRepo(ctx);
  const registeredRepo = () => {
    const root = gitRepo(ctx);
    write(path.join(root, ".gmax.json"), json({ version: 1, addedAt: "2026-12-01T10:00:00.000Z" }));
    registered(ctx, [{ root, name: "repo", vectorDim: 384, modelTier: "small", embedMode: "cpu", lastIndexed: "", chunkCount: 0, status: "pending" }]);
  };
  const noAutostart = { GMAX_NO_AUTOSTART: "1" };
  const noDenseConfig = (t) => t.drop(hf(DENSE, "config.json"));
  return [
    { name: "setup downloads models", argv: ["setup"], stdin: second("n"), setup: grammars(), downloads: none },
    { name: "setup downloads one model's onnx files", argv: ["setup"], stdin: second("n"), setup: both(models([`${DENSE}/onnx`]), grammars()), downloads: none },
    { name: "setup downloads grammars", argv: ["setup"], stdin: "\r", setup: models(), downloads: none },
    { name: "setup updates a stale grammar", argv: ["setup"], stdin: "\r", setup: both(models(), grammars(["go"]), () => write(path.join(ctx.home, ".gmax", "grammars", "tree-sitter-go.wasm"), "old")), downloads: none },
    { name: "setup grammar fails", argv: ["setup"], stdin: "\r", setup: models(), downloads: (t) => (t.status(PYTHON, 503), t.put(GO, "garbage")), uncaught: true },
    { name: "setup model missing upstream", argv: ["setup"], stdin: second("n"), setup: grammars(), downloads: noDenseConfig, uncaught: true },
    { name: "setup skiplist", argv: ["setup"], stdin: second("n"), setup: both(models([`${COLBERT}/skiplist.json`]), grammars()), downloads: none },
    { name: "setup skiplist missing upstream", argv: ["setup"], stdin: second("n"), setup: both(models([`${COLBERT}/skiplist.json`]), grammars()), downloads: (t) => t.drop(hf(COLBERT, "skiplist.json")) },
    { name: "setup worker skiplist missing upstream", argv: ["setup"], stdin: second("n"), setup: grammars(), downloads: (t) => t.drop(hf(COLBERT, "skiplist.json")) },
    { name: "add downloads, no daemon", argv: ["add"], cwd: "repo", setup: repo, env: noAutostart, downloads: none },
    { name: "add model missing upstream", argv: ["add"], cwd: "repo", setup: repo, env: noAutostart, downloads: noDenseConfig, uncaught: true },
    { name: "add no-index downloads nothing", argv: ["add", "--no-index"], cwd: "repo", setup: repo, downloads: none },
    { name: "index downloads, no daemon", argv: ["index"], cwd: "repo", setup: registeredRepo, env: noAutostart, downloads: none },
    { name: "index unregistered downloads models only", argv: ["index"], cwd: "repo", setup: repo, env: noAutostart, downloads: none },
    { name: "skeleton downloads models", argv: ["skeleton", "src/a.ts"], cwd: "repo", setup: repo, downloads: none },
    { name: "skeleton model missing upstream", argv: ["skeleton", "src/a.ts"], cwd: "repo", setup: repo, downloads: noDenseConfig, uncaught: true },
    { name: "search downloads models, no daemon", argv: ["search", "add", "--agent"], cwd: "repo", setup: registeredRepo, env: noAutostart, downloads: none },
    { name: "search first run with models, no daemon", argv: ["search", "add", "--agent"], cwd: "repo", setup: both(registeredRepo, models(), grammars()), env: noAutostart, downloads: none },
    { name: "search model missing upstream", argv: ["search", "add", "--agent"], cwd: "repo", setup: registeredRepo, env: noAutostart, downloads: noDenseConfig, uncaught: true },
  ];
}

// --- repair ------------------------------------------------------------------

// The status probe reads the table's width; `--fts` and `--rebuild` only ask
// a daemon. Store copies sit under `lancedb`, which the snapshot lists but
// does not open, so a rebuild's result shows in its output lines.
function repairCases(ctx) {
  const reg = path.join(ctx.data, "projects.json");
  const table = path.join(ctx.data, "lancedb", "chunks.lance");
  const store = () => {
    for (const d of ["lancedb", "cache"]) fs.cpSync(path.join(ctx.FIXTURE, "data", d), path.join(ctx.data, d), { recursive: true });
    fs.copyFileSync(path.join(ctx.FIXTURE, "data", "projects.json"), reg);
  };
  const both = (...fns) => () => fns.forEach((f) => f());
  const cfg = (v) => () => write(path.join(ctx.data, "config.json"), typeof v === "string" ? v : json(v));
  const manifests = () => fs.readdirSync(path.join(table, "_versions")).sort().map((n) => path.join(table, "_versions", n));
  const entry = (root, name, status) => ({ root, name, vectorDim: 384, modelTier: "small", embedMode: "cpu", lastIndexed: "", chunkCount: 0, status });
  // A rebuild indexes every registered root, so it gets a repo inside the tree.
  const scratchRepo = () => () => {
    store();
    registered(ctx, [entry(gitRepo(ctx), "repo", "indexed")]);
  };
  const safety = () => write(path.join(ctx.home, ".gmax", "safety-stop.json"), json({ schemaVersion: 1, at: 1, reason: "test stop" }));
  const marker = () => write(path.join(ctx.data, "autostart-disabled"), "");
  const noAutostart = { env: { GMAX_NO_AUTOSTART: "1" } };
  // An exclusive store lease held past the 10 s a shared acquire waits. The
  // holder outlives its run, so the next setup kills it before it can
  // release into a fresh tree.
  let holder = null;
  const stopHolder = () => {
    if (!holder) return;
    try {
      process.kill(holder, "SIGKILL");
    } catch {}
    for (let i = 0; i < 50 && fs.existsSync(`/proc/${holder}`); i++) spawnSync("sleep", ["0.05"]);
    holder = null;
  };
  const holdExclusive = () => {
    const lancedb = path.join(ctx.data, "lancedb");
    const env = { PATH: "/usr/bin:/bin", HOME: ctx.home, GMAX_HOME: ctx.data };
    const child = spawn(ctx.RUST, ["lease", "--store", lancedb, "--mode", "exclusive", "--hold-ms", "11500"], { detached: true, stdio: "ignore", env });
    child.unref();
    holder = child.pid;
    const owner = path.join(`${lancedb}.lease`, "exclusive-intent", "owner.json");
    for (let i = 0; i < 100 && !fs.existsSync(owner); i++) spawnSync("sleep", ["0.1"]);
  };
  const indices = path.join(table, "_indices");
  // A scripted daemon on the socket: pings answer with `caps`, any other
  // command with its lines from `replies`. It exits after `requests`
  // requests (the ready ping, the capability ping, then the command)
  // without unlinking the socket, so both sides leave the same file.
  const fakeDaemon = (caps, replies = {}, requests = 3) => () => {
    store();
    const sock = path.join(ctx.data, "daemon.sock");
    const script = `const net = require("node:net");
let left = ${requests};
const replies = ${JSON.stringify(replies)};
net.createServer((c) => {
  let buf = "";
  c.on("error", () => {});
  c.on("data", (d) => {
    buf += d;
    const nl = buf.indexOf("\\n");
    if (nl < 0) return;
    const cmd = JSON.parse(buf.slice(0, nl)).cmd;
    const lines = cmd === "ping" ? [{ ok: true, ready: true, capabilities: ${JSON.stringify(caps)} }] : replies[cmd] ?? [{ ok: false, error: "unknown command" }];
    c.end(lines.map((l) => JSON.stringify(l) + "\\n").join(""), () => { if (--left === 0) process.exit(0); });
  });
}).listen(${JSON.stringify(sock)});
setTimeout(() => process.exit(0), 9000);`;
    spawn(process.execPath, ["-e", script], { detached: true, stdio: "ignore" }).unref();
    for (let i = 0; i < 100 && !fs.existsSync(sock); i++) spawnSync("sleep", ["0.1"]);
  };
  const fts = (...lines) => fakeDaemon({ ftsBuild: 1 }, { "fts-build": lines });
  const rebuild = (...lines) => fakeDaemon({ exclusiveGenerationRebuild: 1 }, { "repair-v2": lines });
  const list = [
    ["fixture store", [], store],
    ["empty home", [], undefined],
    ["store dir without table", [], () => fs.mkdirSync(path.join(ctx.data, "lancedb"), { recursive: true })],
    ["empty table dir", [], () => fs.mkdirSync(table, { recursive: true })],
    ["width mismatch", [], both(store, cfg({ modelTier: "standard", vectorDim: 768, embedMode: "cpu" }))],
    ["mismatch counts indexed and pending", [], both(store, cfg({ modelTier: "standard", vectorDim: 768 }), () => registered(ctx, [entry(path.join(ctx.W, "a"), "a", "indexed"), entry(path.join(ctx.W, "b"), "b", "pending"), entry(path.join(ctx.W, "c"), "c", "error"), { ...entry(path.join(ctx.W, "d"), "d"), status: undefined }]))],
    ["mismatch, empty home", [], cfg({ vectorDim: 768 })],
    ["config without width", [], both(store, cfg({ modelTier: "small" }))],
    ["config width as string", [], both(store, cfg({ modelTier: "small", vectorDim: "384" }))],
    ["config width fraction", [], both(store, cfg({ vectorDim: 384.5 }))],
    ["config bad json", [], both(store, cfg("{nope"))],
    ["config array", [], both(store, cfg("[1,2]"))],
    ["gemma2 profile", [], both(store, cfg({ modelTier: "gemma2", vectorDim: 768, embedMode: "gpu" }))],
    ["broken registry", [], both(store, () => write(reg, "[{"))],
    ["registry not an array", [], both(store, () => write(reg, "{}\n"))],
    ["invalid registry entry", [], both(store, () => registered(ctx, [{ root: "", name: "x" }]))],
    ["registry is a directory", [], both(store, () => (fs.rmSync(reg), fs.mkdirSync(reg)))],
    ["latest manifest empty", [], () => (store(), fs.truncateSync(manifests()[0], 0))],
    ["latest manifest unparseable", [], () => (store(), fs.writeFileSync(manifests()[0], "x".repeat(40)))],
    ["all manifests empty", [], () => (store(), manifests().forEach((f) => fs.truncateSync(f, 0)))],
    ["no manifests", [], () => (store(), fs.rmSync(path.join(table, "_versions"), { recursive: true }))],
    ["data files missing", [], () => (store(), fs.rmSync(path.join(table, "data"), { recursive: true }))],
    ["quarantined, store present", [], store, noAutostart],
    ["quarantined, no store", [], undefined, noAutostart],
    ["marker, no store", [], marker],
    ["safety stop, no store", [], safety],
    ["safety stop, store present", [], both(store, safety)],
    ["disk critical, no store", [], undefined, { env: { GMAX_DISK_CRITICAL_GB: "1000000000" } }],
    ["disk critical, store present", [], store, { env: { GMAX_DISK_CRITICAL_GB: "1000000000" } }],
    ["read-only home, no store", [], () => fs.chmodSync(ctx.data, 0o555)],
    ["read-only lease readers", [], () => {
      store();
      const readers = path.join(ctx.data, "lancedb.lease", "readers");
      fs.mkdirSync(readers, { recursive: true });
      fs.chmodSync(readers, 0o555);
    }],
    ["daemon up", [], store, { daemon: true }],
    ["help", ["--help"], undefined],
    ["unknown option", ["--bogus"], undefined],
    ["fts with rebuild", ["--fts", "--rebuild"], store],
    ["rebuild with fts", ["--rebuild", "--fts"], store, noAutostart],
    ["fts quarantined", ["--fts"], store, noAutostart],
    ["fts marker", ["--fts"], both(store, marker)],
    ["rebuild safety stop", ["--rebuild"], both(store, safety)],
    ["rebuild quarantined", ["--rebuild"], store, noAutostart],
    ["fts bypassed", ["--fts"], store, { env: { GMAX_NO_DAEMON: "1" } }],
    ["rebuild bypassed", ["--rebuild"], store, { env: { GMAX_NO_DAEMON: "1" } }],
    ["fts gemma2 profile", ["--fts"], store, { env: { GMAX_GEMMA_PROFILE: "1" } }],
    ["rebuild gemma2 config", ["--rebuild"], both(store, cfg({ modelTier: "gemma2", vectorDim: 768 }))],
    ["fts gemma2, bypassed", ["--fts"], store, { env: { GMAX_GEMMA_PROFILE: "1", GMAX_NO_DAEMON: "1" } }],
    ["fts daemon up", ["--fts"], store, { daemon: true }],
    ["fts daemon up, empty home", ["--fts"], undefined, { daemon: true }],
    // An absent root stays pending, where a real one may finish indexing before either side asks.
    ["fts daemon up, pending project", ["--fts"], both(store, () => registered(ctx, [entry("/mnt/gmax-absent-volume/proj", "offline", "pending")])), { daemon: true }],
    // Node starts its own daemon and the Rust side gmaxd, so their logs differ.
    ["fts no daemon", ["--fts"], store, { daemonFiles: true }],
    ["fts daemon up, indexes missing", ["--fts"], () => (store(), fs.rmSync(indices, { recursive: true })), { daemon: true }],
    ["fts daemon up, index files truncated", ["--fts"], () => {
      store();
      for (const f of fs.readdirSync(indices, { recursive: true })) {
        const p = path.join(indices, f);
        if (fs.statSync(p).isFile()) fs.truncateSync(p, 0);
      }
    }, { daemon: true }],
    ["rebuild daemon up", ["--rebuild"], scratchRepo(), { daemon: true }],
    ["rebuild daemon up, standard config", ["--rebuild"], both(scratchRepo(), cfg({ modelTier: "standard", vectorDim: 768, embedMode: "cpu" })), { daemon: true }],
    ["exclusive lease held", [], both(store, holdExclusive)],
    ["fts daemon without the capability", ["--fts"], fakeDaemon({ exclusiveGenerationRebuild: 1 }, {}, 2)],
    ["fts capability as a string", ["--fts"], fakeDaemon({ ftsBuild: "1" }, {}, 2)],
    ["fts capabilities not an object", ["--fts"], fakeDaemon(1, {}, 2)],
    ["rebuild daemon without the capability", ["--rebuild"], fakeDaemon({ ftsBuild: 1 }, {}, 2)],
    ["fts built", ["--fts"], fts({ ok: true, status: "built", elapsedMs: 1234 })],
    ["fts built, no time", ["--fts"], fts({ ok: true })],
    ["fts refused", ["--fts"], fts({ ok: false, error: "daemon is paused" })],
    ["fts refused, no error", ["--fts"], fts({ ok: false, error: null })],
    ["rebuild progress and warning", ["--rebuild"], rebuild(
      { type: "progress", phase: "lease" },
      { type: "heartbeat" },
      { type: "progress", phase: "index", project: "repo", processed: 1, total: 2, message: "indexing" },
      { type: "progress", phase: 7, project: 3, processed: "1", total: 2 },
      { type: "progress", message: "no phase" },
      { type: "done", ok: true, completed: 2, total: 2, warning: "watchers restarted late" },
    )],
    ["rebuild done, no counts", ["--rebuild"], rebuild({ type: "done", ok: true, completed: null })],
    ["rebuild refused with blockers", ["--rebuild"], rebuild({ type: "done", ok: false, error: "store busy", blockers: [{ role: "gmax", pid: 12 }, { pid: 3 }, 5, "x"] })],
    ["rebuild refused, null blocker", ["--rebuild"], rebuild({ type: "done", ok: false, blockers: [null] })],
    ["rebuild refused, no blockers", ["--rebuild"], rebuild({ type: "done", ok: false, error: "nothing registered" })],
    ["rebuild error line", ["--rebuild"], rebuild({ ok: false, error: "protocol mismatch" })],
    ["rebuild closed before done", ["--rebuild"], rebuild({ type: "progress", phase: "lease" })],
  ];
  return list.map(([name, args, setup, extra]) => ({ name: `repair ${name}`, argv: ["repair", ...args], setup: () => (stopHolder(), setup?.()), ...(extra ?? {}) }));
}

// llm, review and investigate (R6-4d). Every case is named `LR: ...` so `--only "LR:"`
// runs just these. A throw inside an `llm` action is swallowed by its
// `finally` (gracefulExit), so a failed config write exits 0 silently. No case lets a command start a daemon: a daemon-down run
// of `llm start` or `review` is always quarantined or bypassed. The real
// daemon is the harness's scratch `gmaxd serve`, whose `llm-start` fails
// (LLM off, or GMAX_LLM_BINARY missing); every ok answer from the LLM side
// comes from a scripted daemon, and the model behind it is differ.mjs's
// stub (a case's `llm`), whose requests are compared in <W>/llm.log.
function llmReviewCases(ctx) {
  const store = () => {
    for (const d of ["lancedb", "cache"]) fs.cpSync(path.join(ctx.FIXTURE, "data", d), path.join(ctx.data, d), { recursive: true });
    fs.copyFileSync(path.join(ctx.FIXTURE, "data", "projects.json"), path.join(ctx.data, "projects.json"));
  };
  const both = (...fns) => () => fns.forEach((f) => f?.());
  const cfg = (v) => () => write(path.join(ctx.data, "config.json"), typeof v === "string" ? v : json(v));
  const llmOn = cfg({ modelTier: "small", vectorDim: 384, embedMode: "cpu", llmEnabled: true });
  const marker = () => write(path.join(ctx.data, "autostart-disabled"), "");
  const safety = () => write(path.join(ctx.home, ".gmax", "safety-stop.json"), json({ schemaVersion: 1, at: 1, reason: "test stop" }));
  const noAutostart = { GMAX_NO_AUTOSTART: "1" };
  const bypassed = { GMAX_NO_DAEMON: "1" };
  // A scripted daemon on the socket: pings answer ready, a command in
  // `replies` its line, any other `unknown command`. It stays up for 6 s,
  // as the two sides ping a different number of times, and never unlinks
  // the socket, so both sides leave the same file.
  const scripted = (replies) => () => {
    const sock = path.join(ctx.data, "daemon.sock");
    const script = `const net = require("node:net");
const replies = ${JSON.stringify(replies)};
net.createServer((c) => {
  let buf = "";
  c.on("error", () => {});
  c.on("data", (d) => {
    buf += d;
    const nl = buf.indexOf("\\n");
    if (nl < 0) return;
    const cmd = JSON.parse(buf.slice(0, nl)).cmd;
    const line = cmd === "ping" ? { ok: true, ready: true } : replies[cmd] ?? { ok: false, error: "unknown command" };
    c.end(JSON.stringify(line) + "\\n");
  });
}).listen(${JSON.stringify(sock)});
setTimeout(() => process.exit(0), 6000);`;
    spawn(process.execPath, ["-e", script], { detached: true, stdio: "ignore" }).unref();
    for (let i = 0; i < 100 && !fs.existsSync(sock); i++) spawnSync("sleep", ["0.1"]);
  };
  const running = { ok: true, running: true, pid: 4242, port: 8080, model: "/models/qwen/qwen2.5-coder-7b.gguf", uptime: 125.5 };

  // Repos with real history, built with a fixed identity and clock.
  const git = (cwd, ...args) => {
    const env = { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@example.com", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@example.com", GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" };
    const r = spawnSync("git", ["-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false", ...args], { cwd, env, encoding: "utf8" });
    if (r.status !== 0) throw new Error(`git ${args.join(" ")}: ${r.stderr}`);
  };
  const realRepo = (rel = "repo") => {
    const root = path.join(ctx.W, rel);
    fs.mkdirSync(root, { recursive: true });
    git(root, "init", "-q", "--template=");
    fs.mkdirSync(path.join(root, ".git", "hooks"), { recursive: true });
    return root;
  };
  // Two commits in <W>/repo: the second adds `scale` and changes `alpha`.
  const history = () => {
    const root = realRepo();
    write(path.join(root, "src", "a.ts"), "export function alpha(n: number): number {\n  return n + 1;\n}\n\nexport function beta(n: number): number {\n  return alpha(n) * 2;\n}\n");
    git(root, "add", "-A");
    git(root, "commit", "-q", "-m", "first");
    write(path.join(root, "src", "a.ts"), "export function alpha(n: number): number {\n  return n + 2;\n}\n\nexport function beta(n: number): number {\n  return alpha(n) * 2;\n}\n\nexport function scale(n: number): number {\n  return beta(n) * 3;\n}\n");
    git(root, "add", "-A");
    git(root, "commit", "-q", "-m", "second");
    // The index holds the setup's file times; nothing here reads it.
    fs.rmSync(path.join(root, ".git", "index"));
  };
  // History for the shared fixture repo, kept in <W>/.cache/g (which the
  // snapshot skips) and read through GIT_DIR, so the fixture is never
  // written: HEAD adds `add`, `multiply` and `runApp` back.
  const gitDir = path.join(ctx.W, ".cache", "g");
  const fixtureRepo = path.join(ctx.FIXTURE, "repo");
  const fixtureHistory = () => {
    store();
    const wt = path.join(ctx.W, ".cache", "wt");
    fs.cpSync(fixtureRepo, wt, { recursive: true });
    const gd = ["--git-dir", gitDir, "--work-tree", wt];
    git(ctx.W, "init", "-q", "--template=", "--separate-git-dir", gitDir, wt);
    fs.rmSync(path.join(wt, ".git"), { force: true });
    const math = fs.readFileSync(path.join(wt, "src", "math.ts"), "utf8");
    const app = fs.readFileSync(path.join(wt, "src", "app.ts"), "utf8");
    write(path.join(wt, "src", "math.ts"), math.slice(math.indexOf("export class Calculator")));
    write(path.join(wt, "src", "app.ts"), app.slice(0, app.indexOf("export function runApp")));
    git(ctx.W, ...gd, "add", "-A");
    git(ctx.W, ...gd, "commit", "-q", "-m", "first");
    write(path.join(wt, "src", "math.ts"), math);
    write(path.join(wt, "src", "app.ts"), app);
    git(ctx.W, ...gd, "add", "-A");
    git(ctx.W, ...gd, "commit", "-q", "-m", "second");
  };
  const viaGitDir = { GIT_DIR: gitDir, GIT_WORK_TREE: fixtureRepo };
  // The foreground review and investigate: a daemon whose llm-start
  // answers, and (with a case's `llm`) differ.mjs's stub model. `noNode`
  // makes any hand-off fail, so a same result is Rust's own answer.
  const llmUp = scripted({ "llm-start": { ok: true, running: true, pid: 1, port: 9, model: "stub-model.gguf" } });
  const noNode = { GMAX_NODE: "/bin/false" };
  // No models (Node's investigate calls no ensureSetup), or another tier,
  // whose worker fails to load the standard model or refuses gemma2 at start.
  const noModels = () => {
    fs.rmSync(path.join(ctx.home, ".gmax", "models"), { force: true });
    fs.mkdirSync(path.join(ctx.home, ".gmax", "models"));
  };
  const tierConfig = (tier) => () => {
    const file = path.join(ctx.data, "config.json");
    const old = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : {};
    write(file, json({ ...old, modelTier: tier, vectorDim: 768, embedMode: "cpu" }));
  };
  // The review report under <W>/rc, which the snapshot reads, in place of
  // the fixture's cache (the store's meta, which nothing here reads).
  const reportCache = () => {
    fs.rmSync(path.join(ctx.data, "cache"), { recursive: true, force: true });
    fs.mkdirSync(path.join(ctx.W, "rc"), { recursive: true });
    fs.symlinkSync(path.join(ctx.W, "rc"), path.join(ctx.data, "cache"));
  };
  const ask = (question, ...more) => ["investigate", question, "--root", fixtureRepo, ...more];

  // Reports live in <W>/rc through a `cache` symlink, as the snapshot skips
  // a directory named `cache`; the name is sha256 of the project root.
  const reportFor = (root, body) => () => {
    fs.mkdirSync(path.join(ctx.W, "rc"), { recursive: true });
    fs.symlinkSync(path.join(ctx.W, "rc"), path.join(ctx.data, "cache"));
    if (body === undefined) return;
    const file = path.join(ctx.W, "rc", `review-${createHash("sha256").update(root).digest("hex").slice(0, 16)}.json`);
    if (body === "<dir>") fs.mkdirSync(file);
    else write(file, typeof body === "string" ? body : json(body));
  };
  const repoReport = (body) => both(() => gitRepo(ctx), reportFor(path.join(ctx.W, "repo"), body));
  const finding = (over) => ({ file: "src/a.ts", line: 3, severity: "error", category: "security", symbol: "alpha", message: "unchecked input", evidence: ["src/a.ts:2 return n + 1"], suggestion: "validate n", ...over });
  const review = (over) => ({ commit: "abc1234", message: "fix alpha", timestamp: "2026-12-01T10:00:00.000Z", duration_seconds: 12.5, findings: [], summary: "", clean: true, ...over });
  const fullReport = {
    session_start: "2026-12-01T09:00:00.000Z",
    reviews: [
      review({}),
      review({ commit: "def5678", message: "add beta — ünïcode", duration_seconds: 3, clean: false, findings: [finding({}), finding({ file: "src/deep/b.py", line: 7, severity: "warning", category: "logic_error", evidence: [], suggestion: "" }), finding({ severity: "info", evidence: ["one", 2, null, ["x", "y"]], suggestion: 0, line: "9" })] }),
    ],
    summary: { commits_reviewed: 2, total_findings: 3, errors: 1, warnings: 2 },
    "10": "integer key", extra: { nested: [1, 2.5, -0, 1e21] },
  };
  const hook = (body, mode = 0o644) => () => {
    realRepo();
    const file = path.join(ctx.W, "repo", ".git", "hooks", "post-commit");
    if (body === "<dir>") fs.mkdirSync(file);
    else fs.writeFileSync(file, body, { mode });
    fs.chmodSync(file, mode);
  };

  const list = [
    // llm
    ["llm help", ["llm", "--help"]],
    ["llm start help", ["llm", "start", "--help"]],
    ["llm unknown subcommand", ["llm", "bogus"]],
    ["llm start extra argument", ["llm", "start", "x"]],
    ["llm off unknown option", ["llm", "off", "--bogus"]],
    ["llm bare, daemon down", ["llm"]],
    ["llm bare, daemon down, enabled", ["llm"], llmOn],
    ["llm status, daemon down", ["llm", "status"]],
    ["llm status, daemon down, bad config", ["llm", "status"], cfg("{nope")],
    ["llm status, daemon down, enabled as string", ["llm", "status"], cfg({ llmEnabled: "true" })],
    ["llm status, daemon up", ["llm", "status"], store, { daemon: true }],
    ["llm status, daemon up, enabled", ["llm", "status"], both(store, llmOn), { daemon: true }],
    ["llm status, running", ["llm", "status"], scripted({ "llm-status": running })],
    ["llm bare, running", ["llm"], scripted({ "llm-status": running })],
    ["llm status, running, odd fields", ["llm", "status"], scripted({ "llm-status": { ok: true, running: 1, uptime: "90", port: null } })],
    ["llm status, running, bad uptime", ["llm", "status"], scripted({ "llm-status": { ok: true, running: true, pid: "p", model: "m/", uptime: "soon" } })],
    ["llm status, not running", ["llm", "status"], both(llmOn, scripted({ "llm-status": { ok: true, running: false } }))],
    ["llm status, refused", ["llm", "status"], scripted({ "llm-status": { ok: false, error: "daemon busy" } })],
    ["llm status, refused without error", ["llm", "status"], scripted({ "llm-status": { ok: false } })],

    ["llm start, bypassed", ["llm", "start"], undefined, { env: bypassed }],
    ["llm start, autostart env", ["llm", "start"], undefined, { env: noAutostart }],
    ["llm start, autostart marker", ["llm", "start"], marker],
    ["llm start, safety stop", ["llm", "start"], safety],
    ["llm start, gemma profile env", ["llm", "start"], undefined, { env: { GMAX_GEMMA_PROFILE: "1" } }],
    ["llm start, gemma2 config", ["llm", "start"], cfg({ modelTier: "gemma2", vectorDim: 768 })],
    ["llm start, daemon up, llm off", ["llm", "start"], store, { daemon: true }],
    ["llm start, daemon up, binary missing", ["llm", "start"], both(store, llmOn), { daemon: true }],
    ["llm start, ready", ["llm", "start"], scripted({ "llm-start": { ok: true, pid: 77, port: 8081, model: "/m/model.gguf" } })],
    ["llm start, ready without fields", ["llm", "start"], scripted({ "llm-start": { ok: true } })],
    ["llm start, refused", ["llm", "start"], scripted({ "llm-start": { ok: false, error: "LLM is disabled. Run `gmax llm on` to enable." } })],

    ["llm stop, daemon down", ["llm", "stop"]],
    ["llm stop, daemon up", ["llm", "stop"], store, { daemon: true }],
    ["llm stop, stopped", ["llm", "stop"], scripted({ "llm-stop": { ok: true } })],
    ["llm stop, refused", ["llm", "stop"], scripted({ "llm-stop": { ok: false, error: "operation refused" } })],

    ["llm on, no config", ["llm", "on"]],
    ["llm on, existing config", ["llm", "on"], cfg({ modelTier: "standard", vectorDim: 768, embedMode: "gpu", queryLog: true, "2": "x", workerThreads: 2 })],
    ["llm on, already off", ["llm", "on"], cfg({ modelTier: "small", vectorDim: 384, llmEnabled: false })],
    ["llm on, bad config", ["llm", "on"], cfg("{nope")],
    ["llm on, no embedMode", ["llm", "on"], cfg({ modelTier: "small", vectorDim: 384 })],
    ["llm on, read-only home", ["llm", "on"], () => fs.chmodSync(ctx.data, 0o555)],
    ["llm on, read-only config", ["llm", "on"], () => (cfg({ modelTier: "small", vectorDim: 384 })(), fs.chmodSync(path.join(ctx.data, "config.json"), 0o444))],
    ["llm off, daemon down", ["llm", "off"], llmOn],
    ["llm off, no config", ["llm", "off"]],
    ["llm off, daemon up", ["llm", "off"], both(store, llmOn), { daemon: true }],
    ["llm off, running", ["llm", "off"], both(llmOn, scripted({ "llm-status": running, "llm-stop": { ok: true } }))],
    ["llm off, running, stop refused", ["llm", "off"], both(llmOn, scripted({ "llm-status": running, "llm-stop": { ok: false, error: "no" } }))],
    ["llm off, status refused", ["llm", "off"], both(llmOn, scripted({ "llm-status": { ok: false, error: "busy" } }))],
    ["llm off, read-only home", ["llm", "off"], () => fs.chmodSync(ctx.data, 0o555)],
    ["llm off, read-only config", ["llm", "off"], () => (llmOn(), fs.chmodSync(path.join(ctx.data, "config.json"), 0o444))],

    // review
    ["review help", ["review", "--help"]],
    ["review report help", ["review", "report", "--help"]],
    ["review install help", ["review", "install", "--help"]],
    ["review unknown option", ["review", "--bogus"]],
    ["review commit without value", ["review", "--commit"]],
    ["review unknown subcommand", ["review", "bogus"]],
    ["review install extra argument", ["review", "install", "a", "b"]],
    ["review root not added", ["review", "--root", "nope"]],
    ["review root not added, registry", ["review", "--root", "nope"], store],
    ["review bypassed", ["review"], undefined, { env: bypassed }],
    ["review autostart env", ["review", "-v"], undefined, { env: noAutostart }],
    ["review autostart marker", ["review"], marker],
    ["review daemon up, llm off", ["review"], store, { daemon: true }],
    ["review daemon up, binary missing", ["review", "--commit", "abc"], both(store, llmOn), { daemon: true }],
    ["review llm-start refused", ["review"], scripted({ "llm-start": { ok: false, error: "spawn failed" } })],
    ["review llm-start refused without error", ["review"], scripted({ "llm-start": { ok: false } })],
    ["review foreground, no diff", ["review"], scripted({ "llm-start": { ok: true, pid: 1, port: 9, model: "none" } })],
    ["review foreground verbose, no diff", ["review", "-v"], scripted({ "llm-start": { ok: true, pid: 1, port: 9, model: "none" } })],
    ["review foreground, findings", ["review", "--root", fixtureRepo], both(fixtureHistory, reportCache, llmUp), { env: viaGitDir, llm: "findings" }],
    ["review foreground verbose, findings", ["review", "--root", fixtureRepo, "-v"], both(fixtureHistory, reportCache, llmUp), { env: viaGitDir, llm: "findings" }],
    ["review foreground verbose, findings, no Node", ["review", "--root", fixtureRepo, "-v"], both(fixtureHistory, reportCache, llmUp), { env: { ...viaGitDir, ...noNode }, llm: "findings" }],
    ["review foreground verbose, clean", ["review", "--root", fixtureRepo, "-v"], both(fixtureHistory, reportCache, llmUp), { env: viaGitDir, llm: "clean" }],
    ["review foreground verbose, prose", ["review", "--root", fixtureRepo, "-v"], both(fixtureHistory, reportCache, llmUp), { env: viaGitDir, llm: "prose" }],
    ["review foreground verbose, model fails", ["review", "--root", fixtureRepo, "-v"], both(fixtureHistory, reportCache, llmUp), { env: viaGitDir, llm: "fail" }],
    ["review foreground verbose, model down", ["review", "--root", fixtureRepo, "-v"], both(fixtureHistory, reportCache, llmUp), { env: viaGitDir }],
    ["review foreground verbose, quarantined pool", ["review", "--root", fixtureRepo, "-v"], both(fixtureHistory, reportCache, llmUp), { env: { ...viaGitDir, ...noAutostart }, llm: "findings" }],
    ["review foreground verbose, history, empty home", ["review", "-v"], both(history, llmUp), { cwd: "repo", llm: "clean" }],
    ["review background bypassed", ["review", "--background"], undefined, { env: bypassed }],
    ["review background autostart env", ["review", "--background"], undefined, { env: noAutostart }],
    ["review background queued", ["review", "--background"], scripted({ review: { ok: true } })],
    ["review background queued, commit and root", ["review", "--background", "--commit", "abc1234", "--root", "<W>/repo"], both(() => gitRepo(ctx), scripted({ review: { ok: true } }))],
    ["review background refused", ["review", "--background"], scripted({ review: { ok: false, error: "review busy" } })],
    ["review background refused without error", ["review", "--background"], scripted({})],
    ["review background wins over foreground", ["review", "--background", "-v"], scripted({ review: { ok: true }, "llm-start": { ok: false, error: "not asked" } })],

    // investigate
    ["investigate, answers", ask("how is the total computed?"), both(store, llmUp), { llm: "findings" }],
    ["investigate, answers, no Node", ask("how is the total computed?"), both(store, llmUp), { llm: "findings", env: noNode }],
    ["investigate, models missing, no Node", ask("how is the total computed?"), both(store, llmUp, noModels), { llm: "findings", env: noNode }],
    ["investigate, standard tier, model missing, no Node", ask("how is the total computed?"), both(store, llmUp, tierConfig("standard")), { llm: "findings", env: noNode }],
    ["investigate, gemma2 tier starts no daemon, no Node", ask("how is the total computed?"), both(store, llmUp, tierConfig("gemma2")), { llm: "findings", env: noNode }],
    ["investigate verbose, answers", ask("how is the total computed?", "-v"), both(store, llmUp), { llm: "findings" }],
    ["investigate verbose, answers, no Node", ask("how is the total computed?", "-v"), both(store, llmUp), { llm: "findings", env: noNode }],
    ["investigate verbose, one round", ask("how is the total computed?", "-v", "--rounds", "1"), both(store, llmUp), { llm: "findings" }],
    ["investigate verbose, rounds not a number", ask("how is the total computed?", "-v", "--rounds", "abc"), both(store, llmUp), { llm: "findings" }],
    ["investigate verbose, rounds over the cap", ask("loop until done", "-v", "--rounds", "25x"), both(store, llmUp), { llm: "findings" }],
    ["investigate verbose, search limit", ask("loop over searches", "-v", "--rounds", "5"), both(store, llmUp), { llm: "findings" }],
    ["investigate verbose, argument shapes", ask("odd argument shapes", "-v"), both(store, llmUp), { llm: "findings" }],
    ["investigate, raw tool-call markup", ask("leak the markup"), both(store, llmUp), { llm: "findings" }],
    ["investigate, no choices", ask("empty reply"), both(store, llmUp), { llm: "findings" }],
    ["investigate, blank answer", ask("blank reply", "-v"), both(store, llmUp), { llm: "findings" }],
    ["investigate, model down", ask("how is the total computed?"), both(store, llmUp)],
    ["investigate, quarantined pool", ask("how is the total computed?"), both(store, llmUp), { llm: "findings", env: noAutostart }],
    ["investigate, empty home", ["investigate", "how is the total computed?"], llmUp, { llm: "findings" }],
    ["investigate, llm-start refused", ask("why?"), scripted({ "llm-start": { ok: false, error: "LLM is disabled. Run `gmax llm on` to enable." } })],
    ["investigate bypassed", ask("why?"), undefined, { env: bypassed }],
    ["investigate, root not added", ["investigate", "why?", "--root", "nope"]],
    ["investigate, gpu embedding hands off", ask("how is the total computed?"), both(store, cfg({ modelTier: "small", vectorDim: 384, embedMode: "gpu" }), llmUp), { llm: "findings", handoffs: ["investigate"] }],

    ["review risk, not a git repo", ["review", "--risk"]],
    ["review risk agent, not a git repo", ["review", "--risk", "--agent"]],
    ["review risk, empty .git", ["review", "--risk"], () => gitRepo(ctx), { cwd: "repo" }],
    ["review risk, bad ref", ["review", "--risk", "--commit", "nope"], history, { cwd: "repo" }],
    ["review risk, history, empty home", ["review", "--risk"], history, { cwd: "repo" }],
    ["review risk agent, history, empty home", ["review", "--risk", "--agent"], history, { cwd: "repo/src" }],
    ["review risk, history, empty home, quarantined", ["review", "--risk"], history, { cwd: "repo", env: noAutostart }],
    ["review risk, history, empty home, standard tier", ["review", "--risk"], both(history, cfg({ modelTier: "standard", vectorDim: 768, embedMode: "cpu" })), { cwd: "repo" }],
    ["review risk, history, table exists", ["review", "--risk"], both(history, () => fs.cpSync(path.join(ctx.FIXTURE, "data", "lancedb"), path.join(ctx.data, "lancedb"), { recursive: true })), { cwd: "repo" }],
    ["review risk, first commit", ["review", "--risk", "--commit", "HEAD~1"], history, { cwd: "repo" }],
    ["review risk, history, fixture store", ["review", "--risk", "--root", fixtureRepo], fixtureHistory, { env: viaGitDir }],
    ["review risk agent, history, fixture store", ["review", "--risk", "--agent", "--root", fixtureRepo], fixtureHistory, { env: viaGitDir }],
    ["review risk wins over background", ["review", "--risk", "--background"], undefined, { env: bypassed }],
    ["review risk, root not added", ["review", "--risk", "--root", "nope"]],

    ["review report, none", ["review", "report"], repoReport(undefined), { cwd: "repo" }],
    ["review report, existing", ["review", "report"], repoReport(fullReport), { cwd: "repo" }],
    ["review report, existing, json", ["review", "report", "--json"], repoReport(fullReport), { cwd: "repo/src/deep" }],
    ["review report, existing, root", ["review", "report", "--root", "<W>/repo"], repoReport(fullReport)],
    ["review report, other root", ["review", "report", "--root", "<W>/neutral"], repoReport(fullReport)],
    ["review report, empty", ["review", "report"], repoReport({ session_start: "x", reviews: [], summary: {} }), { cwd: "repo" }],
    ["review report, empty, json", ["review", "report", "--json"], repoReport({ reviews: [] }), { cwd: "repo" }],
    ["review report, bad json", ["review", "report"], repoReport("{nope"), { cwd: "repo" }],
    ["review report, null", ["review", "report"], repoReport("null"), { cwd: "repo" }],
    ["review report, zero", ["review", "report"], repoReport("0"), { cwd: "repo" }],
    ["review report, a directory", ["review", "report"], repoReport("<dir>"), { cwd: "repo" }],
    ["review report, no reviews", ["review", "report"], repoReport({}), { cwd: "repo" }],
    ["review report, array", ["review", "report", "--json"], repoReport("[1]"), { cwd: "repo" }],
    ["review report, reviews null", ["review", "report"], repoReport({ reviews: null }), { cwd: "repo" }],
    ["review report, no summary", ["review", "report"], repoReport({ reviews: [review({})] }), { cwd: "repo" }],
    ["review report, no summary, json", ["review", "report", "--json"], repoReport({ reviews: [review({})] }), { cwd: "repo" }],
    ["review report, summary a number", ["review", "report"], repoReport({ reviews: [review({})], summary: 5 }), { cwd: "repo" }],
    ["review report, reviews an object", ["review", "report"], repoReport({ reviews: { a: 1 }, summary: {} }), { cwd: "repo" }],
    ["review report, reviews a string", ["review", "report"], repoReport({ reviews: "ab", summary: {} }), { cwd: "repo" }],
    ["review report, review null", ["review", "report"], repoReport({ reviews: [null], summary: {} }), { cwd: "repo" }],
    ["review report, findings missing", ["review", "report"], repoReport({ reviews: [{ commit: "c" }], summary: {} }), { cwd: "repo" }],
    ["review report, findings an object", ["review", "report"], repoReport({ reviews: [{ commit: "c", findings: { length: 2 } }], summary: {} }), { cwd: "repo" }],
    ["review report, evidence missing", ["review", "report"], repoReport({ reviews: [review({ findings: [finding({ evidence: undefined })] })], summary: {} }), { cwd: "repo" }],
    ["review report, finding null", ["review", "report"], repoReport({ reviews: [review({ findings: [null] })], summary: {} }), { cwd: "repo" }],
    ["review report, root not added", ["review", "report", "--root", "nope"]],

    ["review clear, existing", ["review", "clear"], repoReport(fullReport), { cwd: "repo" }],
    ["review clear, none", ["review", "clear"], repoReport(undefined), { cwd: "repo" }],
    ["review clear, other root keeps it", ["review", "clear", "--root", "<W>/neutral"], repoReport(fullReport)],
    ["review clear, a directory", ["review", "clear"], repoReport("<dir>"), { cwd: "repo" }],
    ["review clear, root not added", ["review", "clear", "--root", "nope"]],

    ["review install, fresh", ["review", "install", "<W>/repo"], () => realRepo()],
    ["review install, relative", ["review", "install", "../repo"], () => realRepo()],
    ["review install, from the repo", ["review", "install"], () => fs.mkdirSync(path.join(realRepo(), "sub")), { cwd: "repo/sub" }],
    ["review install, not a git repo", ["review", "install"]],
    ["review install, empty dir argument", ["review", "install", ""]],
    ["review install, missing dir", ["review", "install", "<W>/nowhere"]],
    ["review install, no hooks dir", ["review", "install", "<W>/repo"], () => gitRepo(ctx)],
    ["review install, over a hook", ["review", "install", "<W>/repo"], hook("#!/bin/sh\necho mine\n")],
    ["review install, over an executable hook", ["review", "install", "<W>/repo"], hook("#!/bin/sh\necho mine\n", 0o700)],
    ["review install, over its own hook", ["review", "install", "<W>/repo"], hook("#!/usr/bin/env bash\n\"gmax\" review --commit HEAD --background || true\n")],
    ["review install, over a backup", ["review", "install", "<W>/repo"], both(hook("old\n"), () => write(path.join(ctx.W, "repo", ".git", "hooks", "post-commit.gmax-backup"), "older\n"))],
    ["review install, hook is a directory", ["review", "install", "<W>/repo"], hook("<dir>", 0o755)],
    ["review install, hooks read-only", ["review", "install", "<W>/repo"], () => (realRepo(), fs.chmodSync(path.join(ctx.W, "repo", ".git", "hooks"), 0o555))],
    ["review install, hooks read-only over a hook", ["review", "install", "<W>/repo"], both(hook("mine\n"), () => fs.chmodSync(path.join(ctx.W, "repo", ".git", "hooks"), 0o555))],
    ["review install, no gmax on PATH", ["review", "install", "<W>/repo"], () => realRepo(), { env: { PATH: "/usr/bin:/bin" } }],
  ];
  return list.map(([name, argv, setup, extra]) => {
    const e = extra ?? {};
    return { uncaught: name.endsWith(UNCAUGHT), name: `LR: ${name.replace(UNCAUGHT, "")}`, argv, setup, ...e, env: e.env };
  });
}

// Keep these assertions separate from the original paired cases. In
// particular a changed plugin file must remain visible in the paired diff.
function nativeContracts(ctx) {
  const root = ctx.candidate.root;
  const guidance = root.split("/").slice(-4, -1).join("/") === "lib/gmax/releases"
    ? "Direct installation. Use the original installer with the same prefix to update or roll back."
    : fs.existsSync(path.join(root, "package.json")) ||
      (path.basename(root) === "native" && fs.existsSync(path.join(root, "../package.json")))
      ? "npm installation. Update grepmax in the original project or global prefix."
      : "Standalone payload. Keep bin/gmaxd, gmax-assets.json and the matching runtime files together.";
  const hook = command => ({ type: "command", command, timeout: 10 });
  const droid = {
    enableHooks: true, allowBackgroundProcesses: true,
    hooks: {
      SessionStart: [{ matcher: "startup|resume", hooks: [hook("gmax hook droid-start")] }],
      SessionEnd: [{ hooks: [hook("gmax hook droid-stop")] }],
    },
  };
  return [
    { name: "native Cargo version", argv: ["--version"],
      contract: { stdout: ctx.VERSION + "\n", stderr: "" } },
    { name: "native installation guidance", argv: ["doctor"],
      contract: { lines: [`System: linux x64 | gmax: ${ctx.VERSION}`, guidance,
        `Native assets: ${root} | ONNX Runtime: bundled`] } },
    { name: "native Droid hooks", argv: ["install-droid"],
      setup: () => fs.mkdirSync(path.join(ctx.home, ".factory"), { recursive: true }),
      contract: { settings: droid, absent: [".factory/hooks/gmax/gmax_start.js", ".factory/hooks/gmax/gmax_stop.js"] } },
    { name: "OpenCode V2 plugin lifecycle", argv: ["install-opencode"],
      contract: { plugin: ['["hook", "opencode-skill"]', '["hook", "opencode-" + action]',
        "async setup(ctx: any)", "await ctx.tool.transform(", 'name: "gmax", description',
        "search(argv, cwd, context.signal)", 'await lease("start", cwd, id)', 'return () => lease("stop", cwd, id)'] } },
  ];
}

export function cases(ctx) {
  return [...configCases(ctx), ...declineCases(ctx), ...removeCases(ctx), ...addCases(ctx), ...indexCases(ctx), ...watchCases(ctx), ...installerCases(ctx), ...doctorCases(ctx), ...tornStoreCases(ctx), ...storeMaintenanceCases(ctx), ...repairCases(ctx), ...setupCases(ctx), ...firstRunCases(ctx), ...llmReviewCases(ctx), ...nativeContracts(ctx)];
}
