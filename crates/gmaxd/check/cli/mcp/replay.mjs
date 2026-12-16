#!/usr/bin/env node
// The MCP server's acceptance harness: one fixed JSON-RPC session per case,
// sent to Node's server (dist/bin.js mcp) and to the Rust one (gmaxd called
// as gmax), comparing every stdout line byte for byte.
//
//   node crates/gmaxd/check/cli/mcp/replay.mjs --reference <checkout> --payload <platform-root> --rust <gmaxd> --out <dir> [--live] [--only <label text>]
//     [--symbol <name>] [--target <path>] [--query <text>]   (the tools session's arguments)
//
// Default: a scratch home copied from the IPC fixture (/tmp/gmax-ipc-contract),
// the daemon down (GMAX_NO_AUTOSTART=1, so no session starts one) and then the
// Rust daemon up, as check/cli/differ.mjs runs it. --live: read-only tool
// calls against the real home and its running daemon; nothing is written.
import { spawn, spawnSync as spawnSyncTop } from "node:child_process";
import * as fs from "node:fs";
import * as net from "node:net";
import * as path from "node:path";
import { createHash } from "node:crypto";
import { STUB_MODEL, startLlmStub } from "./llm-stub.mjs";
import { serverInfoBatch } from "./server-info.mjs";

import { comparison, copyStore, installationExpectation, nodeIsolationFlag, requireReferenceLoaded, settleFixture, stopDaemon } from "../inputs.mjs";
const { args, OUT, FIXTURE, RUST, ORT_LIB, VERSION, NODE_ENTRY, reference, candidate, sideEnv, plan, finish } =
  comparison("replay", import.meta.url);
const GMAX = path.resolve(new URL("../../../../..", import.meta.url).pathname);
const LIVE = args.live === true;

const bin = path.join(OUT, "bin");
fs.mkdirSync(bin, { recursive: true });
fs.symlinkSync(RUST, path.join(bin, "gmax"));
const env = { PATH: `${path.dirname(process.execPath)}:/usr/bin:/bin`, LANG: process.env.LANG ?? "C.UTF-8",
  ...(LIVE ? { HOME: process.env.HOME, GMAX_NO_AUTOSTART: "1" } : {}) };

let home, data, repo;
if (LIVE) {
  repo = GMAX;
} else {
  home = path.join(OUT, "home");
  data = path.join(OUT, "data");
  fs.mkdirSync(path.join(home, ".gmax"), { recursive: true });
  copyStore(data);
  for (const f of ["daemon.sock", "daemon.pid", "daemon.lock", "LOCK"]) fs.rmSync(path.join(data, f), { force: true });
  fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", "models"), path.join(home, ".gmax", "models"));
  repo = path.join(FIXTURE, "repo");
  Object.assign(env, { HOME: home, GMAX_HOME: data, GMAX_EMBED_MODE: "cpu", GMAX_WORKER_THREADS: "1",
    GMAX_BOUNDED_FIRST_DELAY_MS: "3600000", GMAX_LLM_PORT: "9", GMAX_LLM_MODEL: `/nonexistent/${STUB_MODEL}`,
    GMAX_LLM_BINARY: "/nonexistent/llama-server" });
}
const neutral = path.join(OUT, "neutral");
fs.mkdirSync(neutral, { recursive: true });

// --- Sessions ---------------------------------------------------------------

const init = (v = "2025-06-18") => ({ method: "initialize", params: { protocolVersion: v, capabilities: {}, clientInfo: { name: "replay", version: "0" } } });
const call = (name, a, extra = {}) => ({ method: "tools/call", params: { name, arguments: a, ...extra } });
const protocol = [
  init(), { notify: "notifications/initialized" }, { method: "tools/list", params: {} }, { method: "ping" },
  { method: "nope" }, { method: "resources/list" }, { method: "logging/setLevel", params: { level: "debug" } },
  { method: "tools/list", params: { cursor: "abc" } }, { method: "tools/list", params: { cursor: 5 } },
  init("2024-11-05"), init("1999-01-01"), { method: "initialize", params: {} }, { method: "initialize" },
  { raw: "not json" }, { raw: '{"jsonrpc":"2.0","id":"s","method":"ping"}' },
  call("nosuch", {}), { method: "tools/call", params: {} }, { method: "tools/call" },
  { method: "tools/call", params: { name: "semantic_search", arguments: null } },
  { method: "tools/call", params: { name: "semantic_search", arguments: [1] } },
  call("semantic_search", {}), call("semantic_search", { query: 5 }),
  call("semantic_search", { query: "x", limit: "3", detail: 4 }),
  call("get_neighbors", { symbol: 1, direction: "up", max_hops: "2" }),
  call("subgraph_for_files", { files: [1, "a"] }), call("subgraph_for_files", { files: "a" }),
  call("surprising_connections", {}), call("list_projects", { root: 5 }), call("repo_status", { cwd: 7 }),
  call("repo_status", {}), call("repo_status", { cwd: neutral }), call("repo_status", {}, { _meta: { progressToken: 7 } }),
];
const reads = [
  init(), { notify: "notifications/initialized" },
  call("repo_status", {}), call("list_projects", {}), call("semantic_search", { query: "where is the greeting built" }),
  call("trace_calls", { symbol: "greet" }), call("extract_symbol", { symbol: "greet" }),
  call("code_skeleton", { target: "src" }), call("list_symbols", {}), call("peek_symbol", { symbol: "greet" }),
  call("summarize_directory", {}),
];
// The ported read tools, with good and bad arguments (fixture names; --live
// passes its own through --symbol/--target/--query).
const sym = String(args.symbol ?? "computeTotal");
const target = String(args.target ?? "src");
const query = String(args.query ?? "compute the total of a list of values");
const progress = { _meta: { progressToken: "p" } };
const tools = [
  init(), { notify: "notifications/initialized" },
  call("list_projects", {}), call("list_projects", { root: "repo" }), call("list_projects", { root: "nosuch" }),
  call("list_projects", { root: "/tmp/gmax-ipc-contract/scratch" }), call("list_projects", {}, progress),
  call("code_skeleton", { target }), call("code_skeleton", { target: "src/app.ts" }), call("code_skeleton", { target: "src/app.ts,src/nope.ts" }),
  call("code_skeleton", { target: "src/app.ts", format: "json" }), call("code_skeleton", { target: "src,py", format: "json" }),
  call("code_skeleton", { target: "" }), call("code_skeleton", { target: "../etc/passwd" }), call("code_skeleton", { target: "nope.ts" }),
  call("code_skeleton", { target: "README.md" }), call("code_skeleton", { target: "src", limit: 1 }), call("code_skeleton", { target: "docs" }),
  call("code_skeleton", { target: "src/app.ts", root: "scratch" }), call("code_skeleton", { target: "src/app.ts" }, progress),
  call("extract_symbol", { symbol: sym }), call("extract_symbol", { symbol: "nope" }), call("extract_symbol", { symbol: "" }),
  call("extract_symbol", { symbol: "formatResult", include_imports: true }), call("extract_symbol", { symbol: "Calculator", root: "scratch" }),
  call("extract_symbol", { symbol: sym, root: "/nope" }), call("extract_symbol", { symbol: "greet" }), call("extract_symbol", { symbol: sym }, progress),
  call("trace_calls", { symbol: sym }), call("trace_calls", { symbol: "formatResult", depth: 2 }), call("trace_calls", { symbol: "nope" }),
  call("trace_calls", { symbol: "multiply", depth: 0 }), call("trace_calls", { symbol: "computeTotal", depth: 9 }), call("trace_calls", { symbol: "" }),
  call("trace_calls", { symbol: "Calculator", depth: -1 }), call("trace_calls", { symbol: sym }, progress),
  call("semantic_search", { query }), call("semantic_search", { query: "" }), call("semantic_search", { query, detail: "code", limit: 2 }),
  call("semantic_search", { query, scope: "all" }), call("semantic_search", { query, projects: "scratch" }), call("semantic_search", { query }, progress),
];
// The graph tools: get_neighbors, find_paths, subgraph_for_files, peek_symbol,
// list_symbols, dead, audit and impact_analysis, with good and bad arguments.
const graph = [
  init(), { notify: "notifications/initialized" },
  call("get_neighbors", { symbol: sym }), call("get_neighbors", { symbol: "add", direction: "callers" }),
  call("get_neighbors", { symbol: "computeTotal", max_hops: 9 }), call("get_neighbors", { symbol: "multiply", max_hops: 2.5 }),
  call("get_neighbors", { symbol: "nope" }), call("get_neighbors", { symbol: "" }), call("get_neighbors", { symbol: "Calculator", root: "scratch" }),
  call("get_neighbors", { symbol: sym, root: "/nope" }), call("get_neighbors", { symbol: sym }, progress),
  call("find_paths", { from: "runApp", to: "add" }), call("find_paths", { from: "add", to: "runApp", direction: "callers" }),
  call("find_paths", { from: "runApp", to: "multiply" }), call("find_paths", { from: "runApp", to: "add", max_hops: 1 }),
  call("find_paths", { from: "nope", to: "add" }), call("find_paths", { from: "", to: "add" }), call("find_paths", { from: "runApp" }),
  call("find_paths", { from: "runApp", to: "add", root: "scratch" }), call("find_paths", { from: "runApp", to: "add" }, progress),
  call("subgraph_for_files", { files: ["src/app.ts"] }), call("subgraph_for_files", { files: ["src/app.ts", "src/math.ts", ""] }),
  call("subgraph_for_files", { files: [""] }), call("subgraph_for_files", { files: [] }), call("subgraph_for_files", { files: ["../etc/passwd"] }),
  call("subgraph_for_files", { files: ["nope.ts"] }), call("subgraph_for_files", { files: ["README.md"] }),
  call("subgraph_for_files", { files: ["util.ts"], root: "scratch" }), call("subgraph_for_files", { files: ["src/app.ts"] }, progress),
  call("peek_symbol", { symbol: sym }), call("peek_symbol", { symbol: "Calculator", depth: 2 }), call("peek_symbol", { symbol: "add", depth: 0 }),
  call("peek_symbol", { symbol: "multiply", depth: 9 }), call("peek_symbol", { symbol: "nope" }), call("peek_symbol", { symbol: "" }),
  call("peek_symbol", { symbol: "Calculator", root: "scratch" }), call("peek_symbol", { symbol: sym }, progress),
  call("list_symbols", {}), call("list_symbols", { pattern: "comp" }), call("list_symbols", { limit: 2 }), call("list_symbols", { path: "src" }),
  call("list_symbols", { path: "../x" }), call("list_symbols", { pattern: "nope" }), call("list_symbols", { root: "scratch" }),
  call("list_symbols", {}, progress),
  call("dead", { symbol: "unusedHelper" }), call("dead", { symbol: "add" }), call("dead", { symbol: "nope" }), call("dead", { symbol: "" }),
  call("dead", { symbol: "describe" }), call("dead", { symbol: "welcome" }), call("dead", { symbol: "Summary" }),
  call("dead", { symbol: "Calculator", root: "scratch" }), call("dead", { symbol: "unusedHelper" }, progress),
  call("audit", {}), call("audit", { top: 2 }), call("audit", { top: 0 }), call("audit", { root: "scratch" }), call("audit", {}, progress),
  call("impact_analysis", { target: "add" }), call("impact_analysis", { target: "src/math.ts" }), call("impact_analysis", { target: "add", depth: 3 }),
  call("impact_analysis", { target: "add", rollup: true }), call("impact_analysis", { target: "src/math.ts", rollup: true, top: 1 }),
  call("impact_analysis", { target: "nope" }), call("impact_analysis", { target: "" }), call("impact_analysis", { target: "../etc/passwd" }),
  call("impact_analysis", { target: "Calculator", root: "scratch" }), call("impact_analysis", { target: "add" }, progress),
];
const sessions = [];
const edges = LIVE ? [["live", {}]] : [["down", { GMAX_NO_AUTOSTART: "1" }], ["up", {}]];
for (const [state, extra] of edges) {
  for (const cwd of [repo, neutral]) {
    const profiles = [[undefined, protocol], ["core", [init(), { method: "tools/list", params: {} }]], ["full", reads], ["full", tools], ["full", graph]];
    for (const [profile, steps] of LIVE ? [[undefined, reads], ["full", tools]] : profiles) {
      const e = { ...extra, ...(profile ? { GMAX_MCP_TOOL_PROFILE: profile } : {}) };
      const what = steps === tools ? " tools" : steps === graph ? " graph" : "";
      sessions.push({ label: `[${state}] (${cwd === repo ? "repo" : "neutral"}) profile=${profile ?? "unset"}${what}`, state, cwd, env: e, steps });
    }
  }
}
if (!LIVE) sessions.push({ label: "[down] (repo) profile=bad", state: "down", cwd: repo, env: { GMAX_MCP_TOOL_PROFILE: "x" }, steps: [init()] });
// summarize_directory, summarize_project and build_context, with good and bad
// arguments; the [down] sessions go before the first [up] one.
const summaries = [
  init(), { notify: "notifications/initialized" },
  call("summarize_directory", {}), call("summarize_directory", { path: "src" }), call("summarize_directory", { path: "../etc" }),
  call("summarize_directory", { path: "/etc" }), call("summarize_directory", { path: "nope", limit: 3 }),
  call("summarize_directory", { root: "scratch" }), call("summarize_directory", { root: "nosuch" }), call("summarize_directory", {}, progress),
  call("summarize_project", {}), call("summarize_project", { root: "repo" }), call("summarize_project", { root: "scratch" }),
  call("summarize_project", { root: "nosuch" }), call("summarize_project", { root: path.join(FIXTURE, "repo") }),
  call("summarize_project", { root: neutral }), call("summarize_project", {}, progress),
  call("build_context", { topic: query }), call("build_context", { topic: "" }), call("build_context", {}), call("build_context", { topic: 5 }),
  call("build_context", { topic: "multiply two numbers", budget: 600 }), call("build_context", { topic: query, budget: 100 }),
  call("build_context", { topic: query, budget: 0, limit: 1 }), call("build_context", { topic: query, limit: 99 }),
  call("build_context", { topic: query, limit: 2.5, budget: 700.5 }), call("build_context", { topic: "src/math.ts" }),
  call("build_context", { topic: "Calculator", root: "scratch" }), call("build_context", { topic: query, root: "nosuch" }),
  call("build_context", { topic: query }, progress),
];
if (!LIVE) {
  const mine = edges.flatMap(([state, extra]) => [repo, neutral].map((cwd) => ({
    label: `[${state}] (${cwd === repo ? "repo" : "neutral"}) profile=full summaries`, state, cwd,
    env: { ...extra, GMAX_MCP_TOOL_PROFILE: "full" }, steps: summaries,
  })));
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0, ...mine.filter((s) => s.state === "down"));
  sessions.push(...mine.filter((s) => s.state === "up"));
}
// related_files, find_tests, find_similar and surprising_connections, with
// good and bad arguments; the [down] sessions go before the first [up] one.
const files = [
  init(), { notify: "notifications/initialized" },
  call("find_tests", { target: "add" }), call("find_tests", { target: "src/math.ts" }), call("find_tests", { target: "multiply", depth: 3 }),
  call("find_tests", { target: "add", depth: 0 }), call("find_tests", { target: "runApp", depth: 2.5 }), call("find_tests", { target: "nope" }),
  call("find_tests", { target: "" }), call("find_tests", { target: "../etc/passwd" }), call("find_tests", { target: "Calculator", root: "scratch" }),
  call("find_tests", { target: "add", root: "nosuch" }), call("find_tests", { target: "add" }, progress),
  call("related_files", { file: "src/math.ts" }), call("related_files", { file: "src/app.ts", limit: 1 }),
  call("related_files", { file: "tests/math.test.ts", limit: 99 }), call("related_files", { file: "README.md" }),
  call("related_files", { file: "nope.ts" }), call("related_files", { file: "" }), call("related_files", { file: "../etc/passwd" }),
  call("related_files", { file: path.join(FIXTURE, "repo", "src", "format.ts") }), call("related_files", { file: "util.ts", root: "scratch" }),
  call("related_files", { file: "src/math.ts" }, progress),
  call("find_similar", { target: "add" }), call("find_similar", { target: "src/math.ts" }), call("find_similar", { target: "computeTotal", limit: 2 }),
  call("find_similar", { target: "multiply", limit: 2.5, threshold: 0.5 }), call("find_similar", { target: "add", limit: 99, threshold: -1 }),
  call("find_similar", { target: "nope" }), call("find_similar", { target: "nope.ts" }), call("find_similar", { target: "x.y" }),
  call("find_similar", { target: "a b.c" }), call("find_similar", { target: "" }), call("find_similar", { target: "../etc/passwd" }),
  call("find_similar", { target: "Calculator", root: "scratch" }), call("find_similar", { target: "add" }, progress),
  call("surprising_connections", { experimental: false }), call("surprising_connections", { experimental: true }),
  call("surprising_connections", { experimental: true, top: 1, sample: 5, neighbors: 3, dir_depth: 1, min_similarity: 0.1, max_rows: 100 }),
  call("surprising_connections", { experimental: true, in: "src", exclude: "tests", include_tests: true, include_eval: true, include_generated: true }),
  call("surprising_connections", { experimental: true, top: 0, min_similarity: -1, dir_depth: 99 }),
  call("surprising_connections", { experimental: true, root: "scratch" }), call("surprising_connections", { experimental: true, root: "nosuch" }),
  call("surprising_connections", { experimental: true }, progress),
];
if (!LIVE) {
  const mine = edges.flatMap(([state, extra]) => [repo, neutral].map((cwd) => ({
    label: `[${state}] (${cwd === repo ? "repo" : "neutral"}) profile=full files`, state, cwd,
    env: { ...extra, GMAX_MCP_TOOL_PROFILE: "full" }, steps: files,
  })));
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0, ...mine.filter((s) => s.state === "down"));
  sessions.push(...mine.filter((s) => s.state === "up"));
}
// recent_changes and diff_changes. diff_changes reads git, and the fixture
// repo has none: a scratch history over the fixture's file names, one file
// staged, that the sessions point at with GIT_DIR (the fixture as work tree).
const gitWork = path.join(OUT, "mcp-git");
const gitEnv = { GIT_DIR: path.join(gitWork, ".git") };
if (!LIVE) {
  const { spawnSync } = await import("node:child_process");
  const git = (argv, extra = {}) => {
    const r = spawnSync("git", ["-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main", ...argv], {
      cwd: gitWork, env: { ...env, GIT_CONFIG_NOSYSTEM: "1", ...extra }, encoding: "utf8",
    });
    if (r.status !== 0) throw new Error(`git ${argv.join(" ")}: ${r.stderr}`);
  };
  const write = (rel, text) => {
    fs.mkdirSync(path.dirname(path.join(gitWork, rel)), { recursive: true });
    fs.writeFileSync(path.join(gitWork, rel), text);
  };
  const commit = (date, subject) => {
    const who = { GIT_AUTHOR_NAME: "A", GIT_AUTHOR_EMAIL: "a@example.com", GIT_COMMITTER_NAME: "A", GIT_COMMITTER_EMAIL: "a@example.com" };
    git(["add", "-A"]);
    git(["commit", "-q", "-m", subject], { ...who, GIT_AUTHOR_DATE: date, GIT_COMMITTER_DATE: date });
  };
  fs.mkdirSync(gitWork, { recursive: true });
  git(["init", "-q"]);
  write("README.md", "# repo\n");
  write("src/math.ts", "export function add(a, b) {\n  return a + b;\n}\n");
  write("src/gone.ts", "export const gone = 1;\n");
  commit("2019-03-01T10:00:00Z", "Add math");
  git(["tag", "v1"]);
  write("src/app.ts", "export function runApp() {}\n");
  write("tests/math.test.ts", fs.readFileSync(path.join(repo, "tests", "math.test.ts"), "utf8"));
  commit("2019-06-01T10:00:00Z", "Add app and tests");
  write("src/format.ts", "export function formatResult() {}\n");
  git(["add", "src/format.ts"]);
}
const history = [
  init(), { notify: "notifications/initialized" },
  call("recent_changes", {}), call("recent_changes", { limit: 2 }), call("recent_changes", { limit: 0 }), call("recent_changes", { limit: 99 }),
  call("recent_changes", { root: "repo" }), call("recent_changes", { root: "scratch", limit: 1 }), call("recent_changes", { root: "nosuch" }),
  call("recent_changes", {}, progress),
  call("diff_changes", {}), call("diff_changes", { ref: "v1" }), call("diff_changes", { ref: "HEAD~1", limit: 1 }), call("diff_changes", { ref: "" }),
  call("diff_changes", { ref: "nosuchref" }), call("diff_changes", { root: "repo" }), call("diff_changes", { root: "scratch" }),
  call("diff_changes", { root: "nosuch" }), call("diff_changes", { query: "" }),
  call("diff_changes", { query: "add two numbers" }), call("diff_changes", { query: "add two numbers", role: "definition", limit: 1 }),
  call("diff_changes", { query: "add two numbers", role: "orchestration" }), call("diff_changes", { query: "add two numbers", ref: "v1", limit: 2.5 }),
  call("diff_changes", {}, progress),
];
const noGit = [init(), { notify: "notifications/initialized" }, call("diff_changes", {}), call("diff_changes", { ref: "v1" }), call("diff_changes", { root: "repo" })];
if (!LIVE) {
  const mine = edges.flatMap(([state, extra]) => [repo, neutral].flatMap((cwd) => {
    const where = cwd === repo ? "repo" : "neutral";
    const e = { ...extra, GMAX_MCP_TOOL_PROFILE: "full" };
    return [
      { label: `[${state}] (${where}) profile=full history`, state, cwd, env: { ...e, ...gitEnv }, steps: history },
      { label: `[${state}] (${where}) profile=full history no-git`, state, cwd, env: e, steps: noGit },
    ];
  }));
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0, ...mine.filter((s) => s.state === "down"));
  sessions.push(...mine.filter((s) => s.state === "up"));
}
// build_context and diff_changes's query search in-process: GMAX_NO_DAEMON
// with the daemon up, so the host is not quarantined, the query is embedded
// in the server's process, and the running daemon holds the home.
const inProcess = [
  init(), { notify: "notifications/initialized" },
  call("build_context", { topic: query }), call("build_context", { topic: "multiply two numbers", budget: 600 }),
  call("build_context", { topic: query, budget: 0, limit: 1 }), call("build_context", { topic: query, limit: 2.5, budget: 700.5 }),
  call("build_context", { topic: "Calculator", root: "scratch" }), call("build_context", { topic: query }, progress),
  call("diff_changes", { query: "add two numbers" }), call("diff_changes", { query: "add two numbers", role: "definition", limit: 1 }),
  call("diff_changes", { query: "add two numbers", ref: "v1", limit: 2.5 }), call("diff_changes", { query: "add two numbers" }, progress),
];
if (!LIVE) {
  for (const cwd of [repo, neutral]) {
    sessions.push({
      label: `[bypass] (${cwd === repo ? "repo" : "neutral"}) profile=full in-process search`, state: "up", cwd,
      env: { GMAX_MCP_TOOL_PROFILE: "full", GMAX_NO_DAEMON: "1", ...gitEnv }, steps: inProcess,
    });
  }
}
// The same in-process searches with embedMode gpu against the MLX sidecar
// stub (check/cli/mlx-stub.mjs), per stub mode; `down` is a port nothing
// listens on. The requests each side sent the stub are compared too.
const mlxDir = path.join(OUT, "mlx");
const mlxModeFile = path.join(mlxDir, "mode");
const mlxLog = path.join(mlxDir, "requests.log");
let mlxStub = null;
function mlxPort() {
  if (!mlxStub) {
    fs.mkdirSync(mlxDir, { recursive: true });
    const ready = path.join(mlxDir, "port");
    const child = spawn(process.execPath, [path.join(GMAX, "crates/gmaxd/check/cli/mlx-stub.mjs"), "--ready", ready, "--mode-file", mlxModeFile, "--log", mlxLog], { stdio: "ignore" });
    for (const deadline = Date.now() + 10_000; !fs.existsSync(ready) && Date.now() < deadline; ) spawnSyncTop("sleep", ["0.05"]);
    if (!fs.existsSync(ready)) {
      child.kill("SIGKILL");
      throw new Error("MLX stub failed to start");
    }
    mlxStub = { child, port: fs.readFileSync(ready, "utf8").trim() };
  }
  return mlxStub.port;
}
if (!LIVE) {
  for (const mode of ["up", "down", "error500", "error409"]) {
    const config = path.join(data, "config.json");
    sessions.push({
      label: `[bypass] (repo) profile=full in-process search mlx=${mode}`, state: "up", cwd: repo, mlx: mode,
      env: { GMAX_MCP_TOOL_PROFILE: "full", GMAX_NO_DAEMON: "1", ...gitEnv },
      before: (s) => {
        s.env.MLX_EMBED_PORT = mode === "down" ? "1" : mlxPort();
        fs.mkdirSync(mlxDir, { recursive: true });
        fs.writeFileSync(config, '{"modelTier":"small","vectorDim":384,"embedMode":"gpu"}\n');
        fs.writeFileSync(mlxModeFile, mode);
        fs.writeFileSync(mlxLog, "");
      },
      after: () => fs.rmSync(config, { force: true }),
      steps: inProcess.slice(0, 4).concat([call("diff_changes", { query: "add two numbers" }), call("semantic_search", { query: "add two numbers" })]),
    });
  }
}
// A secondary store (`~/.gmax/stores.json` maps the repo to a home of its
// own) on the standard tier while the global config is small: with no
// daemon, local search embeds on a pool built for the store's tier and makes
// the store's missing table at its width (768). Needs the standard tier's
// model in the fixture's models folder; without it both sides report the
// pool's failed embedding.
if (!LIVE) {
  const storeHome = path.join(OUT, "standard-store");
  const stores = path.join(home, ".gmax", "stores.json");
  sessions.push({
    label: "[bypass] (repo) profile=full secondary store on another tier", state: "up", cwd: repo,
    env: { GMAX_MCP_TOOL_PROFILE: "full", GMAX_NO_DAEMON: "1", ...gitEnv },
    before: () => {
      fs.rmSync(storeHome, { recursive: true, force: true });
      fs.mkdirSync(storeHome, { recursive: true });
      fs.writeFileSync(path.join(storeHome, "config.json"), '{"modelTier":"standard","vectorDim":768,"embedMode":"cpu"}\n');
      fs.writeFileSync(stores, `${JSON.stringify({ stores: [{ prefix: repo, home: storeHome }] })}\n`);
    },
    after: () => {
      fs.rmSync(stores, { force: true });
      fs.rmSync(storeHome, { recursive: true, force: true });
    },
    steps: [init(), { notify: "notifications/initialized" }, call("semantic_search", { query: "add two numbers" }), call("build_context", { topic: query }), call("diff_changes", { query: "add two numbers" })],
  });
}
// index_status, text and structuredContent, per selected root.
const status = [
  init(), { notify: "notifications/initialized" },
  call("index_status", {}), call("index_status", { root: "repo" }), call("index_status", { root: "scratch" }),
  call("index_status", { root: "nosuch" }), call("index_status", { root: path.join(FIXTURE, "repo", "src") }), call("index_status", {}, progress),
];
if (!LIVE) {
  const mine = edges.flatMap(([state, extra]) => [repo, neutral].map((cwd) => ({
    label: `[${state}] (${cwd === repo ? "repo" : "neutral"}) profile=full index-status`, state, cwd,
    env: { ...extra, GMAX_MCP_TOOL_PROFILE: "full" }, steps: status,
  })));
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0, ...mine.filter((s) => s.state === "down"));
  sessions.push(...mine.filter((s) => s.state === "up"));
}
// gmax mcp --existing-index-only, the document-search bridge: its catalog,
// argument errors, path checks and the daemon's answers, from the repo, a
// folder of it, a folder outside every project and with a secondary store.
// The oversized line is last: it closes the transport.
const R = path.join(FIXTURE, "repo");
const status_ = (paths) => call("document_search_status", { paths });
const search_ = (query, prefixes) => call("semantic_search", { query, prefixes });
const bridge = [
  init(), { notify: "notifications/initialized" }, { method: "tools/list", params: {} }, { method: "ping" },
  { raw: '{"jsonrpc":"2.0","x":1}' }, call("nosuch", {}), call("repo_status", {}),
  { method: "tools/call", params: { name: "semantic_search" } }, call("document_search_status", {}), status_("x"),
  status_(Array.from({ length: 2001 }, () => "/x.md")), status_([1]), search_("", []), search_(5, "x"), search_("q".repeat(501), ["/"]),
  search_("guide", Array.from({ length: 33 }, () => R)),
  status_([`${R}/README.md`, `${R}/docs/guide.md`, `${R}/docs/missing.md`, `${R}/README.md`]), status_([]), status_([`${R}/docs/guide.md`]),
  status_(["README.md"]), status_([""]), status_([`${R}/src/app.ts`]), status_([`${R}/docs`]), status_(["/etc/passwd"]),
  status_([`${R}/docs/nope.ts`]), status_([`${R}/nope/deeper/x.md`]), status_(["/nope/x.md"]), status_([`${R}/README.md\u0000`]),
  search_("guide", [R]), search_("guide", [`${R}/docs`]), search_("guide", [`${R}/README.md`]), search_("compute the total", [`${R}/src`]),
  search_("guide", ["docs"]), search_("guide", ["/etc"]), search_("guide", [`${R}/nope`]),
  { raw: `{"jsonrpc":"2.0","id":99,"method":"ping","params":{"pad":"${"a".repeat(1100000)}"}}` },
];
if (!LIVE) {
  const where = [[repo, "repo", {}], [path.join(repo, "docs"), "docs", {}], [neutral, "neutral", {}], [repo, "repo secondary", { GMAX_SECONDARY_STORE: "1" }]];
  const mine = edges.flatMap(([state, extra]) => where.map(([cwd, name, e]) => ({
    label: `[${state}] (${name}) bridge`, state, cwd, env: { ...extra, ...e }, args: ["--existing-index-only"], steps: bridge,
  })));
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0, ...mine.filter((s) => s.state === "down"));
  sessions.push(...mine.filter((s) => s.state === "up"));
}
// The 2026-07-28 era (serveStdio's opening exchange) and cancellation. The
// first message decides a connection's era, so a rule that needs a fresh
// connection has its own session. `sentinel` is a request both eras answer
// at once, sent after a step whose effect is no output, so a late line lands
// in a step of its own.
const E26 = { "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {} };
const PV = "io.modelcontextprotocol/protocolVersion";
const CAPS = "io.modelcontextprotocol/clientCapabilities";
const m26 = (method, params = {}, meta = {}) => ({ method, params: { ...params, _meta: { ...E26, ...meta } } });
const call26 = (name, a, meta = {}) => m26("tools/call", { name, arguments: a }, meta);
const discover = m26("server/discover");
const listen = (id, notifications, meta = {}) => ({ ...m26("subscriptions/listen", notifications === undefined ? {} : { notifications }, meta), id });
const sentinel = { method: "gmax/sentinel" };
// Before the era is decided a sentinel must not decide it: an invalid envelope.
const unpinned = m26("gmax/sentinel", {}, { [PV]: 5 });
const response = { raw: '{"jsonrpc":"2.0","result":{},"id":99}' };
const era = {
  "discover then initialize": [
    discover, discover, init(), { notify: "notifications/initialized" }, { method: "tools/list", params: {} }, discover,
    listen("l", { toolsListChanged: true }), m26("tools/list"), { method: "ping" },
  ],
  modern: [
    discover, m26("tools/list"), m26("tools/list", { cursor: 5 }), m26("tools/list", { cursor: "abc" }), m26("ping"), { method: "ping" },
    m26("nope"), { method: "nope" }, { method: "resources/list", params: {} }, m26("logging/setLevel", { level: "debug" }),
    init(), { method: "initialize", params: {} }, { method: "initialize" }, m26("initialize", init().params),
    m26("initialize", init().params, { [PV]: "2027-01-01" }), m26("initialize", init().params, { [CAPS]: undefined }),
    { method: "tools/list", params: {} }, { method: "tools/list" }, { method: "tools/call", params: { name: "repo_status", arguments: {} } },
    m26("tools/list", {}, { [CAPS]: undefined }), m26("tools/list", {}, { [PV]: "2027-01-01" }), m26("tools/list", {}, { [PV]: 5 }),
    m26("tools/list", {}, { [CAPS]: "x", "io.modelcontextprotocol/clientInfo": { name: 1 }, "io.modelcontextprotocol/logLevel": "loud" }),
    m26("tools/list", {}, { "io.modelcontextprotocol/clientInfo": { name: "c", version: "1" }, "io.modelcontextprotocol/logLevel": "debug", progressToken: "p" }),
    m26("tools/call", {}), call26("nosuch", {}), call26("repo_status", { cwd: 7 }), call26("repo_status", {}),
    call26("list_projects", {}, { progressToken: "p" }), call26("code_skeleton", { target: "src/app.ts" }, { progressToken: 3 }),
    call26("semantic_search", {}), discover, response, { notify: "notifications/initialized" }, sentinel,
  ],
  "first message errors": [
    m26("tools/list", {}, { [PV]: 5 }), m26("tools/list", {}, { [CAPS]: undefined }), m26("tools/list", {}, { [CAPS]: 5 }),
    { notify: "notifications/cancelled", params: { requestId: 1, _meta: { ...E26, [PV]: 5 } } }, unpinned,
    { notify: "notifications/initialized", params: { _meta: { ...E26, [PV]: "2027-01-01" } } }, unpinned,
    m26("tools/list", {}, { [PV]: "2027-01-01" }), m26("tools/list", {}, { [PV]: "2025-06-18" }), response, unpinned,
    init(), { method: "tools/list", params: {} }, discover, listen("l", { toolsListChanged: true }),
  ],
  "enveloped initialize first": [m26("initialize", init().params), m26("tools/list"), discover],
  "initialize naming 2027 first": [m26("initialize", init().params, { [PV]: "2027-01-01" }), discover, m26("initialize", init().params, { [PV]: "2027-01-01" })],
  "notification first": [{ notify: "notifications/initialized" }, m26("tools/list"), discover, init()],
  listen: [
    listen("a", { toolsListChanged: true, promptsListChanged: true, resourceSubscriptions: ["x"], extra: 1 }),
    { ...listen("b"), nowait: true }, { method: "subscriptions/listen", id: "c", params: { notifications: {} } },
    { ...listen("d", {}), nowait: true }, { ...listen("e", { toolsListChanged: "yes" }), nowait: true },
    { ...listen("f", { toolsListChanged: true }, { [PV]: "2027-01-01" }), nowait: true },
    { ...listen("g", {}, { [CAPS]: undefined }), nowait: true },
    { cancel: "a" }, sentinel, { cancel: "zzz" }, sentinel, { cancel: "d", params: { _meta: E26 } }, sentinel,
    listen("d", { toolsListChanged: true }), { ...listen("d", { resourcesListChanged: true }), nowait: true }, sentinel,
  ],
  "cancel unknown id": [
    init(), { notify: "notifications/initialized" }, { cancel: 999 }, sentinel, { cancel: "x", params: { reason: "r" } }, sentinel,
    { notify: "notifications/cancelled", params: {} }, sentinel, { notify: "notifications/cancelled" }, sentinel, { method: "ping" },
  ],
  "modern cancel unknown id": [discover, m26("tools/list"), { cancel: 999 }, sentinel, { cancel: "x", params: { _meta: E26 } }, sentinel, m26("tools/list")],
  "progress token": [
    { method: "tools/list", params: { _meta: { progressToken: 1.5 } }, nowait: true }, sentinel, init(),
    { ...call("repo_status", {}, { _meta: { progressToken: 1.5 } }), nowait: true }, call("repo_status", {}, { _meta: { progressToken: "p" } }), sentinel,
  ],
};
if (!LIVE) {
  const at = sessions.findIndex((s) => s.state === "up");
  sessions.splice(at, 0, ...Object.entries(era).map(([name, steps]) => ({
    label: `[down] (repo) profile=full era ${name}`, state: "down", cwd: repo, env: { GMAX_NO_AUTOSTART: "1", GMAX_MCP_TOOL_PROFILE: "full" }, steps,
  })));
}
// The 2026-07-28 envelope's nested checks (clientCapabilities, clientInfo and
// its icons) at each place that reports them, and the transport's drop of a
// progress token that is neither a string nor a safe integer, as a request
// and a notification, before the era is decided and in each era. A dropped
// message only shows on stderr.
const INFO = "io.modelcontextprotocol/clientInfo";
const nested = [
  { [CAPS]: { roots: { listChanged: 1 } } },
  { [CAPS]: { experimental: { a: 1, b: { c: [] } }, extensions: { x: [] }, tasks: 5 } },
  { [CAPS]: { elicitation: [] } },
  { [CAPS]: { elicitation: { form: { applyDefaults: "y" }, url: 3 }, sampling: { context: [], tools: null } } },
  { [INFO]: { name: "c", version: "1", icons: [{ src: 1, sizes: [2], theme: "x" }, 5] } },
  { [INFO]: { name: "c", icons: 5, websiteUrl: null }, "io.modelcontextprotocol/logLevel": "loud", [CAPS]: { roots: [] } },
];
const nestedOk = [{ [CAPS]: { elicitation: {}, tasks: 5, extensions: {} } }, { [INFO]: { name: "c", version: "1", icons: [{ src: "a", theme: "dark" }] } }];
// JSON.stringify writes integer-like keys first; zod walks a record's keys the same way whatever order they arrive in.
const keyOrder = (id) => ({
  raw: `{"jsonrpc":"2.0","id":"${id}","method":"tools/list","params":{"_meta":{"${PV}":"2026-07-28","${CAPS}":{"experimental":{"b":1,"0":[],"__proto__":2}}}}}`,
});
const tokens = [1.5, -9007199254740992, 9007199254740992, 1e21, true, null, {}, []];
const dropped = (meta) => tokens.flatMap((progressToken) => [
  { method: "tools/list", params: { _meta: { ...meta, progressToken } }, nowait: true },
  { notify: "notifications/cancelled", params: { requestId: 1, _meta: { ...meta, progressToken } } },
]);
const envelope = {
  "envelope first message": [
    ...nested.map((bad) => m26("tools/list", {}, bad)), keyOrder("k"),
    { notify: "notifications/initialized", params: { _meta: { ...E26, ...nested[4] } } }, unpinned,
    listen("l", { toolsListChanged: true }, nested[3]), m26("tools/list", {}, nestedOk[0]), m26("tools/list", {}, nestedOk[1]),
  ],
  "envelope modern": [
    discover, m26("tools/list"), ...nested.map((bad) => m26("tools/list", {}, bad)), keyOrder("k"), call26("repo_status", {}, nested[4]),
    listen("l", { toolsListChanged: true }, nested[1]), m26("initialize", init().params, nested[0]), m26("initialize", init().params, nested[4]),
    m26("tools/list", {}, nestedOk[0]), m26("tools/list", {}, nestedOk[1]),
  ],
  "enveloped initialize with bad capabilities first": [m26("initialize", init().params, nested[2]), m26("tools/list"), discover],
  "enveloped initialize with bad icons first": [m26("initialize", init().params, nested[4]), { notify: "notifications/initialized" }, discover],
  "progress token shapes before the era": [...dropped({}), ...dropped(E26), sentinel],
  "progress token shapes legacy": [init(), { notify: "notifications/initialized" }, ...dropped({}), sentinel],
  "progress token shapes modern": [discover, m26("tools/list"), ...dropped(E26), sentinel],
};
if (!LIVE) {
  const at = sessions.findIndex((s) => s.state === "up");
  sessions.splice(at, 0, ...Object.entries(envelope).map(([name, steps]) => ({
    label: `[down] (repo) profile=full era ${name}`, state: "down", cwd: repo, env: { GMAX_NO_AUTOSTART: "1", GMAX_MCP_TOOL_PROFILE: "full" }, steps,
  })));
}
// The transport's JSONRPCMessageSchema check: a line that fails it is dropped
// with zod's issues on stderr, whatever the era. A number past f64's range is
// JSON.parse's Infinity. The dropped lines go as one chunk; each valid
// response and each answered oddity (an integral float id, Infinity where no
// check reads it) is a step of its own.
const malformed = [
  "5", '"x"', "null", "[]", "1e400", "{}", '{"id":1,"method":"ping"}', '{"jsonrpc":"1.0","id":1,"method":"ping"}',
  ...["1.5", "null", "true", "{}", "1e400", "-1e400", "9007199254740992", "-1e21"].map((id) => `{"jsonrpc":"2.0","id":${id},"method":"ping"}`),
  '{"jsonrpc":"2.0","id":1,"method":"ping","x":1}', '{"jsonrpc":"2.0","method":"ping","z":1,"10":1,"2":1,"__proto__":1,"a\\"b":1}',
  '{"jsonrpc":"2.0","id":1,"method":5}', '{"jsonrpc":"2.0","method":1e400}', '{"jsonrpc":"2.0","id":"m"}',
  ...["5", "null", "[]", '"s"', "1e400"].map((p) => `{"jsonrpc":"2.0","id":1,"method":"ping","params":${p}}`),
  ...["5", "null", "[]", "1e400", '{"io.modelcontextprotocol/related-task":5}', '{"io.modelcontextprotocol/related-task":{"taskId":5}}',
    '{"io.modelcontextprotocol/related-task":{}}', '{"io.modelcontextprotocol/related-task":1e400,"progressToken":-1e400}',
    '{"progressToken":1e400}', '{"progressToken":1.5,"io.modelcontextprotocol/related-task":null}']
    .flatMap((m) => [`{"jsonrpc":"2.0","id":1,"method":"ping","params":{"_meta":${m}}}`, `{"jsonrpc":"2.0","method":"ping","params":{"_meta":${m}}}`]),
  '{"jsonrpc":"2.0","id":1.5,"method":"ping","params":{"_meta":{"progressToken":1.5}}}', '{"jsonrpc":"2.0","method":5,"params":{"_meta":{"progressToken":true}}}',
  '{"jsonrpc":"2.0","id":1,"result":5}', '{"jsonrpc":"2.0","id":1,"result":{"_meta":5}}', '{"jsonrpc":"2.0","id":1,"result":1e400}',
  '{"jsonrpc":"2.0","id":1,"result":{},"x":1}', '{"jsonrpc":"2.0","result":{}}', '{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":1,"message":"m"}}',
  '{"jsonrpc":"2.0","error":{"code":1.5,"message":"m"}}', '{"jsonrpc":"2.0","id":1,"error":{"code":1e21,"message":5}}',
  '{"jsonrpc":"2.0","error":{"code":1e400}}', '{"jsonrpc":"2.0","id":null,"error":{"code":-1e400,"message":"m"}}', '{"jsonrpc":"2.0","error":5}',
];
const dropAll = { raw: malformed.join("\n") };
const responses = [
  { raw: '{"jsonrpc":"2.0","error":{"code":1,"message":"m","data":1e400}}' },
  { raw: '{"jsonrpc":"2.0","id":7.0,"result":{"_meta":{"io.modelcontextprotocol/serverInfo":5},"a":-1e400}}' },
];
const meta26 = JSON.stringify(E26);
const oddities = (method, meta) => ["-0.0", "1e2", "3.0", "-9007199254740991.0"].map((id) => ({ raw: `{"jsonrpc":"2.0","id":${id},"method":"${method}"${meta ? `,"params":{"_meta":${meta}}` : ""}}` }))
  .concat({ raw: `{"jsonrpc":"2.0","id":"inf","method":"${method}","params":{"x":[1e400,-1e400],"_meta":{${meta ? `${meta.slice(1, -1)},` : ""}"y":1e999,"io.modelcontextprotocol/related-task":{"taskId":"t","z":1e400}}}}` });
const transport = {
  "malformed before the era": [dropAll, unpinned, ...responses, unpinned, discover, dropAll, ...responses, unpinned, init(), { method: "ping" }],
  "malformed legacy": [init(), { notify: "notifications/initialized" }, dropAll, sentinel, ...responses, sentinel, ...oddities("ping"), ...oddities("nope"), sentinel],
  "malformed modern": [discover, m26("tools/list"), dropAll, sentinel, ...responses, sentinel, ...oddities("nope", meta26), ...oddities("ping"), sentinel],
};
if (!LIVE) {
  const at = sessions.findIndex((s) => s.state === "up");
  sessions.splice(at, 0, ...Object.entries(transport).map(([name, steps]) => ({
    label: `[down] (repo) profile=full era ${name}`, state: "down", cwd: repo, env: { GMAX_NO_AUTOSTART: "1", GMAX_MCP_TOOL_PROFILE: "full" }, steps,
  })));
}
// A tool call running while other messages arrive: a fake daemon (its home a
// copy of the fixture's, OUT/f for the socket path's length limit) answers
// ping and watch at once and holds every other command FAKE_HOLD_MS before answering
// "daemon not ready", which the tool reads through its own store instead.
const FAKE_HOLD_MS = 1500;
const fakeHome = path.join(OUT, "f");
const held = (a) => ({ ...a, id: "t", nowait: true });
const fake = {
  "cancelled mid-tool": [
    init(), { notify: "notifications/initialized" }, held(call("extract_symbol", { symbol: sym }, progress)), { method: "ping" }, { cancel: "t" },
    sentinel, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
  "ping during a tool call": [
    init(), { notify: "notifications/initialized" }, held(call("extract_symbol", { symbol: sym }, progress)), { method: "ping" },
    { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
  "modern cancelled mid-tool": [
    discover, held(call26("extract_symbol", { symbol: sym }, { progressToken: "p" })), m26("tools/list"), { cancel: "t" },
    sentinel, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
  "modern listen during a tool call": [
    discover, held(call26("extract_symbol", { symbol: sym }, { progressToken: "p" })), listen("l", { toolsListChanged: true }),
    { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
};
if (!LIVE) {
  copyStore(fakeHome);
  for (const f of ["daemon.sock", "daemon.pid", "daemon.lock", "LOCK"]) fs.rmSync(path.join(fakeHome, f), { force: true });
  const at = sessions.findIndex((s) => s.state === "up");
  sessions.splice(at, 0, ...Object.entries(fake).map(([name, steps]) => ({
    label: `[fake] (repo) profile=full ${name}`, state: "down", cwd: repo, fake: true,
    env: { GMAX_NO_AUTOSTART: "1", GMAX_MCP_TOOL_PROFILE: "full", GMAX_HOME: fakeHome }, steps,
  })));
}
// A cancelled call's query log entry and the daemon work it leaves: the fake
// home turns queryLog on (Node's default config otherwise), and after each
// step each side's new query log lines and the commands the fake daemon
// received are compared, `ts`, `ms` and pids masked, the commands in sorted
// order (the watch lease is sent from the background). `together` writes its
// messages in one chunk, so a cancel lands before its call's handler starts.
const FAKE_DAEMON_LOG = path.join(OUT, "fake-daemon.log");
const LLM_STUB_LOG = path.join(OUT, "llm-stub.log");
const sideLogs = (s) => (s.fake ? [path.join(fakeHome, "logs", "queries.jsonl"), FAKE_DAEMON_LOG, ...(s.fake === "llm" ? [LLM_STUB_LOG] : [])] : []);
const LOG_MASK = [[/"ts":"[^"]*"/g, '"ts":"<ts>"'], [/"pid":\d+/g, '"pid":<n>'], [/mcp:\d+/g, "mcp:<n>"]];
function logReader(files) {
  const size = (f) => (fs.existsSync(f) ? fs.statSync(f).size : 0);
  const at = files.map(size);
  return () => files.map((f, i) => {
    const text = fs.existsSync(f) ? fs.readFileSync(f).subarray(at[i]).toString() : "";
    at[i] += Buffer.byteLength(text);
    return text.split("\n").filter(Boolean);
  });
}
const normalizeLogLine = (line) => normalize(LOG_MASK.reduce((text, [re, to]) => text.replace(re, to), line));
const normalizeLogs = (logs) => logs.map((files) => files.map((lines, i) => {
  const normalized = lines.map(normalizeLogLine);
  return i === 0 ? normalized : normalized.sort();
}));
function compareLogs(s, node, rust) {
  const watch = s.watchDuringEmbed ? compareEmbedWatch(s, node, rust) : undefined;
  node.logs.forEach((log, i) => {
    const other = rust.logs[i];
    const model = s.steps === modelEdges && i === 6;
    if (!model && !log.flat().length && !other.flat().length) return;
    messages++;
    if (model) {
      const expected = expectedStoreRefusal(log[2]);
      if (expected && JSON.stringify([log[0], log[1], expected]) === JSON.stringify(other)) {
        recordIntended(s, "Redact the unreadable store diagnostic in model tool results", {
          step: i, log: { node: node.raw.logs[i], rust: rust.raw.logs[i] },
          review: { step: 8, node: node.raw.steps[8], rust: rust.raw.steps[8] },
        });
        return;
      }
    } else {
      if (JSON.stringify(log) === JSON.stringify(other)) return void same++;
      if (watch?.includes(i)) return;
    }
    console.log(`DIFF  ${s.label} ${i < s.steps.length ? `step ${i}` : "after-eof"} query log / daemon commands`);
    results.push({ label: s.label, step: i, log: { node: log, rust: other } });
  });
}
const repoLink = path.join(OUT, "repo-link");
const together = (...msgs) => ({ raw: msgs.map((m) => JSON.stringify({ jsonrpc: "2.0", ...m })).join("\n") });
const cancelled = (id, reason) => ({ method: "notifications/cancelled", params: { requestId: id, ...(reason && { reason }) } });
const cancels = {
  "cancel with a reason during the daemon wait": [
    init(), { notify: "notifications/initialized" }, held(call("index_status", {}, progress)), { cancel: "t", params: { reason: "stopped" } },
    sentinel, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
  "cancel during a graph read": [
    init(), { notify: "notifications/initialized" }, held(call("trace_calls", { symbol: sym, root: "repo" }, progress)), { cancel: "t" },
    sentinel, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
  "cancel during a symbol read": [
    init(), { notify: "notifications/initialized" }, held(call("list_symbols", {}, progress)), { cancel: "t", params: { reason: "r" } },
    sentinel, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
  "cancel after the result": [
    init(), { notify: "notifications/initialized" }, { ...call("list_projects", {}), id: "t" }, { cancel: "t" }, sentinel,
    { ...call("extract_symbol", { symbol: sym }, progress), id: "u" }, { cancel: "u" }, sentinel,
  ],
  "cancel on a tool with no daemon work": [
    init(), { notify: "notifications/initialized" }, together({ id: "t", ...call("list_projects", {}, progress) }, cancelled("t")), sentinel,
    together({ id: "u", ...call("summarize_directory", { root: "repo" }) }, cancelled("u", "gone")), sentinel,
    together({ id: "v", ...call("repo_status", {}) }, cancelled("v")), sentinel, call("list_projects", {}),
  ],
  "modern cancel during the daemon wait": [
    discover, held(call26("extract_symbol", { symbol: sym }, { progressToken: "p" })), { cancel: "t", params: { reason: "r", _meta: E26 } },
    sentinel, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
  // A cancelled call logs the root it was given (a link to the repo), or the
  // cwd's project when it stops before reading `root`; a finished one logs
  // the selected project's root.
  "cancel and the logged project": [
    init(), { notify: "notifications/initialized" }, held(call("extract_symbol", { symbol: sym, root: repoLink }, progress)), { cancel: "t" },
    sentinel, { wait: FAKE_HOLD_MS + 1000 }, together({ id: "u", ...call("list_symbols", { root: "scratch" }) }, cancelled("u")), sentinel,
    call("list_projects", { root: repoLink }),
  ],
  "cancel with a reason that is not a string": [
    init(), { notify: "notifications/initialized" }, held(call("extract_symbol", { symbol: sym }, progress)), { cancel: "t", params: { reason: 5 } },
    sentinel, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
};
if (!LIVE) {
  fs.symlinkSync(path.join(FIXTURE, "repo"), repoLink);
  fs.writeFileSync(path.join(fakeHome, "config.json"), `${JSON.stringify({ modelTier: "small", vectorDim: 384, embedMode: "cpu", queryLog: true })}\n`);
  const at = sessions.findIndex((s) => s.state === "up");
  sessions.splice(at, 0, ...Object.entries(cancels).map(([name, steps]) => ({
    label: `[fake] (repo) profile=full ${name}`, state: "down", cwd: repo, fake: true,
    env: { GMAX_NO_AUTOSTART: "1", GMAX_MCP_TOOL_PROFILE: "full", GMAX_HOME: fakeHome }, steps,
  })));
}
// Overlapping calls (`Protocol._onrequest` starts every handler at once):
// a later call answers before an earlier one still waiting on the fake
// daemon, a cancel reaches the second of two running calls, and requests
// are answered while calls run. A local read with no daemon (GMAX_NO_DAEMON,
// or a secondary store) is held at its store lease by an exclusive intent
// with no owner, which neither side clears, and cancelled while it waits.
// The bridge's fake daemon passes its ping and holds `documents.*`.
const BRIDGE_PING = { ok: true, ready: true, capabilities: { watchLeases: true, existingIndexOnlySearch: 1 }, resourceGeneration: 1 };
const INTENT = path.join(`${path.join(fakeHome, "lancedb")}.lease`, "exclusive-intent");
const hold = { act: () => fs.mkdirSync(INTENT, { recursive: true }), wait: 0 };
const release = { act: () => fs.rmSync(INTENT, { recursive: true, force: true }), wait: FAKE_HOLD_MS };
const tok = (progressToken) => ({ _meta: { progressToken } });
const run = (id, a, wait) => ({ ...a, id, nowait: true, ...(wait && { wait }) });
const opened = [init(), { notify: "notifications/initialized" }];
const concurrent = {
  "a later call answers first": [
    ...opened, run("a", call("extract_symbol", { symbol: sym }, tok("pa"))), run("b", call("list_projects", {}, tok("pb"))),
    { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
  "3 calls answer out of order": [
    ...opened, run("a", call("index_status", {}), 250), run("b", call("extract_symbol", { symbol: sym }, tok("pb")), 250),
    run("c", call("list_projects", {}, tok("pc"))), { wait: 1300 }, { wait: 1500 }, { wait: 2000 }, sentinel,
  ],
  "cancel the second of 2 running calls": [
    ...opened, run("a", call("extract_symbol", { symbol: sym }, tok("pa")), 200), run("b", call("list_symbols", {}, tok("pb")), 300),
    { cancel: "b", params: { reason: "second" } }, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
  "cancel the first of 2 running calls": [
    ...opened, run("a", call("extract_symbol", { symbol: sym }, tok("pa")), 200), run("b", call("list_symbols", {}, tok("pb")), 300),
    { cancel: "a", params: { reason: "first" } }, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
  "ping and tools/list during 2 running calls": [
    ...opened, run("a", call("extract_symbol", { symbol: sym }, tok("pa"))), run("b", call("list_symbols", {}, tok("pb"))),
    { method: "ping" }, { method: "tools/list", params: {} }, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  ],
};
const localReads = [
  ...opened, hold, run("t", call("summarize_project", {}, progress)), { cancel: "t" }, release, sentinel,
  hold, run("u", call("index_status", {}, progress)), { cancel: "u", params: { reason: "r" } }, release, sentinel,
  call("list_projects", {}),
];
const bridgeCancels = [
  ...opened, together({ id: "t", ...call("document_search_status", { paths: [`${R}/README.md`] }) }, cancelled("t")), sentinel,
  run("u", call("semantic_search", { query: "guide", prefixes: [`${R}/docs`] })), { cancel: "u" }, { wait: FAKE_HOLD_MS }, sentinel,
  run("v", call("semantic_search", { query: "guide", prefixes: [`${R}/docs`] })), call("document_search_status", { paths: ["README.md"] }),
  { wait: FAKE_HOLD_MS + 1000 }, sentinel,
];
const bridgeCancels26 = [
  discover, run("u", call26("document_search_status", { paths: [`${R}/README.md`] })), { cancel: "u", params: { _meta: E26 } },
  { wait: FAKE_HOLD_MS }, sentinel,
];
if (!LIVE) {
  const env = { GMAX_NO_AUTOSTART: "1", GMAX_MCP_TOOL_PROFILE: "full", GMAX_HOME: fakeHome };
  const bridge = { cwd: repo, args: ["--existing-index-only"], fake: "bridge", env: { GMAX_NO_AUTOSTART: "1", GMAX_HOME: fakeHome } };
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0,
    ...Object.entries(concurrent).map(([name, steps]) => ({ label: `[fake] (repo) profile=full concurrent ${name}`, state: "down", cwd: repo, fake: true, env, steps })),
    { label: "[fake] (repo) profile=full concurrent no-daemon local reads cancelled", state: "down", cwd: repo, fake: true, env: { ...env, GMAX_NO_DAEMON: "1" }, steps: localReads },
    { label: "[fake] (repo) profile=full concurrent secondary local reads cancelled", state: "down", cwd: repo, fake: true, env: { ...env, GMAX_SECONDARY_STORE: "1" }, steps: localReads },
    { label: "[fake] (repo) bridge concurrent cancels", state: "down", ...bridge, steps: bridgeCancels },
    { label: "[fake] (repo) bridge concurrent modern cancel", state: "down", ...bridge, steps: bridgeCancels26 },
  );
}
function startFakeDaemon(mode) {
  const sock = path.join(fakeHome, "daemon.sock");
  const log = path.join(OUT, "fake-daemon.log");
  const sockets = new Set();
  const server = net.createServer((s) => {
    sockets.add(s);
    s.on("close", () => sockets.delete(s));
    s.on("error", () => {});
    let buf = "";
    s.on("data", (d) => {
      buf += d;
      let nl;
      while ((nl = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, nl);
        buf = buf.slice(nl + 1);
        fs.appendFileSync(log, `${line}\n`);
        let msg = {};
        try {
          msg = JSON.parse(line) ?? {};
        } catch {}
        if (msg.cmd === "ping") s.write(`${JSON.stringify(mode === "bridge" ? BRIDGE_PING : { ok: true, ready: true, capabilities: { watchLeases: true } })}\n`);
        else if (msg.cmd === "watch") s.write(`${JSON.stringify({ ok: true })}\n`);
        else if (msg.cmd === "llm-start" && mode === "llm") s.write(`${JSON.stringify({ ok: true, running: false, pid: null })}\n`);
        else setTimeout(() => !s.destroyed && s.write(`${JSON.stringify({ ok: false, error: "daemon not ready" })}\n`), FAKE_HOLD_MS);
      }
    });
  });
  const close = () => new Promise((r) => (sockets.forEach((s) => s.destroy()), server.close(r)));
  return new Promise((resolve) => server.listen(sock, () => resolve({ close })));
}
// The bridge in the 2026-07-28 era: its identity on discover and each tool.
const bridge26 = [
  discover, m26("tools/list"), call26("document_search_status", { paths: [`${R}/README.md`, `${R}/docs/missing.md`] }),
  call26("semantic_search", { query: "guide", prefixes: [`${R}/docs`] }), call26("semantic_search", { query: "" }),
  call26("document_search_status", { paths: ["README.md"] }), call26("repo_status", {}), init(),
];
if (!LIVE) {
  const mine = edges.map(([state, extra]) => ({
    label: `[${state}] (repo) bridge modern`, state, cwd: repo, env: extra, args: ["--existing-index-only"], steps: bridge26,
  }));
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0, ...mine.filter((s) => s.state === "down"));
  sessions.push(...mine.filter((s) => s.state === "up"));
}
// How a connection ends: SIGTERM and SIGINT with 0, 1 and 2 open listens in
// both eras (the main server writes each listen's graceful-close result and
// exits 0; the bridge sets no handler and dies by the signal), a signal
// during a tool call, and stdin past the read buffer's limit with no newline
// (the transport closes at the chunk that passes it; the process exits once
// stdin ends or its paused stream fills). `signal` sends one to the server's
// own pid, after a step that shows the server is up; `stream` writes that
// many bytes with no newline. Sizes stay at
// least 64 KiB from a boundary, since the chunking is the OS's.
const MAIN_LIMIT = 10 * 1024 * 1024;
const BRIDGE_LIMIT = 1024 * 1024;
const kill = (signal) => ({ signal, wait: 3000 });
const stream = (bytes, wait = 3000) => ({ stream: bytes, wait });
const endings = {};
for (const sig of ["SIGTERM", "SIGINT"]) {
  Object.assign(endings, {
    [`${sig} before the era is decided`]: [unpinned, kill(sig)],
    [`${sig} legacy`]: [init(), { notify: "notifications/initialized" }, { method: "ping" }, kill(sig)],
    [`${sig} modern no listen`]: [discover, m26("tools/list"), kill(sig)],
    [`${sig} modern 1 listen`]: [discover, listen("a", { toolsListChanged: true }), kill(sig)],
    [`${sig} modern 2 listens`]: [
      discover, listen("a", { toolsListChanged: true }), listen(7, {}), { ...listen("b", {}), nowait: true }, { cancel: "b", params: { _meta: E26 } },
      sentinel, { ...listen("a", {}), nowait: true }, sentinel, kill(sig),
    ],
    [`${sig} listen first`]: [listen("z", { toolsListChanged: true }), listen("y", {}), kill(sig)],
  });
}
const overflows = (limit) => ({
  "oversized line alone": [stream(limit + 500_000)],
  "oversized line after messages": [init(), { notify: "notifications/initialized" }, { method: "ping" }, { method: "tools/list", params: {} }, stream(limit + 500_000)],
  "modern oversized line with a listen open": [discover, listen("a", { toolsListChanged: true }), stream(limit + 500_000)],
  "oversized by 1 byte, then a signal": [init(), stream(limit + 1, 1000), kill("SIGTERM")],
  "modern oversized by 1 byte with a listen, then a signal": [discover, listen("a", {}), stream(limit + 1, 1000), kill("SIGINT")],
  "oversized by 1 byte, then stdin ends": [init(), { method: "ping" }, stream(limit + 1, 1000)],
});
if (!LIVE) {
  const mine = [
    ...Object.entries(endings).flatMap(([name, steps]) => [
      { label: `[down] (repo) profile=full ending ${name}`, env: { GMAX_MCP_TOOL_PROFILE: "full" }, steps },
      { label: `[down] (repo) bridge ending ${name}`, env: {}, args: ["--existing-index-only"], steps },
    ]),
    ...Object.entries(overflows(MAIN_LIMIT)).map(([name, steps]) => ({ label: `[down] (repo) profile=full ending ${name}`, env: { GMAX_MCP_TOOL_PROFILE: "full" }, steps })),
    ...Object.entries(overflows(BRIDGE_LIMIT)).map(([name, steps]) => ({ label: `[down] (repo) bridge ending ${name}`, env: {}, args: ["--existing-index-only"], steps })),
  ].map((s) => ({ ...s, state: "down", cwd: repo, env: { GMAX_NO_AUTOSTART: "1", ...s.env } }));
  const busy = {
    "SIGTERM during a tool call": [init(), { notify: "notifications/initialized" }, held(call("extract_symbol", { symbol: sym }, progress)), kill("SIGTERM")],
    "modern SIGINT during a tool call with a listen": [
      discover, listen("l", { toolsListChanged: true }), held(call26("extract_symbol", { symbol: sym }, { progressToken: "p" })), kill("SIGINT"),
    ],
    "oversized line during a tool call": [
      init(), { notify: "notifications/initialized" }, held(call("extract_symbol", { symbol: sym }, progress)), stream(MAIN_LIMIT + 1, FAKE_HOLD_MS + 1000),
    ],
  };
  mine.push(...Object.entries(busy).map(([name, steps]) => ({
    label: `[fake] (repo) profile=full ending ${name}`, state: "down", cwd: repo, fake: true,
    env: { GMAX_NO_AUTOSTART: "1", GMAX_MCP_TOOL_PROFILE: "full", GMAX_HOME: fakeHome }, steps,
  })));
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0, ...mine);
}
// The review tools: investigate, review_commit, review_report and
// review_risk. The model is llm-stub.mjs (nothing runs a model; the binary
// and model named are paths that do not exist): with no daemon and with the
// real one (the LLM off) the model tools refuse, and with the fake daemon
// answering llm-start the stub's scripted turns are compared as the
// requests each side sent it. Each side starts from the same review report.
let llmStub;
const reportFile = (home) => path.join(home, "cache", `review-${createHash("sha256").update(path.join(FIXTURE, "repo")).digest("hex").slice(0, 16)}.json`);
const finding = (severity, message, evidence, suggestion) => ({ file: "src/math.ts", line: 2, severity, category: "logic_error", symbol: "add", message, evidence, suggestion });
const REPORT = {
  session_start: "2020-01-01T00:00:00.000Z",
  reviews: [
    { commit: "abc1234", message: "Add math", timestamp: "2020-01-01T00:00:01.000Z", duration_seconds: 3, findings: [finding("error", "add ignores b", ["return a;"], "Return a + b"), finding("warning", "No type check", [], "")], summary: "2 findings", clean: false },
    { commit: "def5678", message: "Tidy | up", timestamp: "2020-01-01T00:00:02.000Z", duration_seconds: 0, findings: [], summary: "", clean: true },
  ],
  summary: { commits_reviewed: 2, total_findings: 2, errors: 1, warnings: 1 },
};
const setReport = (home, report) => ({
  act: () => {
    fs.rmSync(reportFile(home), { force: true });
    if (report !== undefined) fs.mkdirSync(path.dirname(reportFile(home)), { recursive: true }), fs.writeFileSync(reportFile(home), typeof report === "string" ? report : JSON.stringify(report, null, 2));
  },
  wait: 0,
});
const stubMode = (review) => ({ act: () => (llmStub.review = review), wait: 0 });
const refusals = (home) => [
  init(), { notify: "notifications/initialized" }, setReport(home),
  call("review_report", {}), call("investigate", { question: "where is the total computed" }), call("investigate", {}),
  call("investigate", { question: "" }), call("review_commit", {}), call("review_commit", { commit: "HEAD~1" }),
  call("review_risk", {}), call("review_risk", { commit: "HEAD~1" }), call("review_risk", { commit: "nosuchref" }),
  call("review_risk", {}, progress), call("review_report", {}, progress), call("investigate", { question: "x" }, progress),
  setReport(home, REPORT), call("review_report", {}), call("review_report", { json: true }), call("review_report", { json: 1, root: "repo" }),
  setReport(home, { reviews: [] }), call("review_report", {}), setReport(home, { reviews: [{}] }), call("review_report", {}),
  setReport(home, "not json"), call("review_report", {}), setReport(home, { summary: {} }), call("review_report", {}),
  call("review_report", { root: "scratch" }), call("review_risk", { root: "nosuch" }),
];
const fakeLlm = [
  init(), { notify: "notifications/initialized" }, setReport(fakeHome), stubMode("findings"),
  call("investigate", { question: "where is the total computed" }, progress), call("investigate", { question: "leak the markup" }),
  call("investigate", { question: "empty choices" }), call("investigate", { question: "blank answer" }),
  call("investigate", { question: "loop on search", max_rounds: 5 }), call("investigate", { question: "loop again", max_rounds: 1.5 }),
  call("investigate", { question: "fail please" }), call("review_commit", {}, progress), call("review_commit", { commit: "HEAD" }),
  call("review_commit", { commit: "HEAD~1" }), call("review_commit", { commit: "nosuchref" }), call("review_report", {}),
  stubMode("clean"), call("review_commit", {}), stubMode("prose"), call("review_commit", {}), stubMode("fail"), call("review_commit", {}),
  stubMode("findings"), call("review_risk", {}, progress), call("review_risk", { commit: "HEAD~1" }),
  held(call("review_commit", {}, progress)), { cancel: "t", params: { reason: "stopped" } }, sentinel, { wait: 4000 }, sentinel,
  held(call("investigate", { question: "hold on" }, progress)), { cancel: "t" }, sentinel, { wait: 4000 }, sentinel, call("review_report", {}),
];
// GMAX_LLM_URL set in the MCP's environment: the model tools check the
// stub themselves (with `llmEnabled` on, as `gmax llm on` leaves it) and
// send no llm-start.
const fakeConfig = path.join(fakeHome, "config.json");
let savedConfig = null;
const fakeLlmUrl = [
  { act: () => ((savedConfig = fs.readFileSync(fakeConfig, "utf8")), fs.writeFileSync(fakeConfig, JSON.stringify({ ...JSON.parse(savedConfig), llmEnabled: true }))), wait: 0 },
  init(), { notify: "notifications/initialized" }, setReport(fakeHome), stubMode("findings"),
  call("investigate", { question: "where is the total computed" }), call("review_commit", {}), stubMode("clean"), call("review_commit", {}),
  { act: () => fs.writeFileSync(fakeConfig, savedConfig), wait: 0 },
];
const fakeLlm26 = [
  discover, setReport(fakeHome, REPORT), call26("review_report", {}), call26("review_risk", {}, { progressToken: "p" }),
  call26("investigate", { question: "where is the total computed" }), stubMode("clean"), call26("review_commit", {}),
];
if (!LIVE) {
  const label = (state, where, what) => `[${state}] (${where}) profile=full review tools${what}`;
  const mine = edges.flatMap(([state, extra]) => [repo, neutral].map((cwd) => ({
    label: label(state, cwd === repo ? "repo" : "neutral", ""), state, cwd,
    env: { ...extra, GMAX_MCP_TOOL_PROFILE: "full", ...gitEnv }, steps: refusals(data),
  })));
  // No GMAX_NO_AUTOSTART here, so the host is not quarantined and both sides
  // embed `search` in-process (the fake daemon answers ping, so none starts).
  const fakeEnv = { GMAX_MCP_TOOL_PROFILE: "full", GMAX_HOME: fakeHome, ...gitEnv };
  mine.push(
    { label: label("fake", "repo", " model"), state: "down", cwd: repo, fake: "llm", env: fakeEnv, steps: fakeLlm },
    { label: label("fake", "repo", " model modern"), state: "down", cwd: repo, fake: "llm", env: fakeEnv, steps: fakeLlm26 },
    { label: label("fake", "repo", " model url"), state: "down", cwd: repo, fake: "llm", steps: fakeLlmUrl,
      env: { ...fakeEnv, GMAX_LLM_MODEL: STUB_MODEL }, remoteLlm: true },
    { label: "[down] (repo) profile=core review tools", state: "down", cwd: repo, env: { GMAX_NO_AUTOSTART: "1", GMAX_MCP_TOOL_PROFILE: "core" },
      steps: [init(), call("review_report", {}), call("investigate", { question: "x" }), call("review_risk", {})] },
  );
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0, ...mine.filter((s) => s.state === "down"));
  sessions.push(...mine.filter((s) => s.state === "up"));
}
// Edges: JSON.parse's Infinity where a later check reads it, lone surrogate
// escapes and nesting past serde's limit, the order of a chunk's answers, a
// signal or an overflow while a bridge call waits on the daemon, and the
// model tools' odd tool-call arguments and a store that will not open.
// `rawq` writes a request as JSON.stringify would, with each "<inf>" or
// "<-inf>" string as a number past f64's range.
const rawq = (id, method, params, extra = {}) => ({
  raw: JSON.stringify({ jsonrpc: "2.0", ...(id !== undefined && { id }), method, ...(params !== undefined && { params }), ...extra })
    .replaceAll('"<inf>"', "1e400").replaceAll('"<-inf>"', "-1e400"),
});
const env26 = (meta = {}) => ({ _meta: { ...E26, ...meta } });
const infinity = {
  "infinity legacy": [
    rawq(1, "initialize", { protocolVersion: "<inf>", capabilities: {}, clientInfo: { name: "r", version: "<-inf>" } }),
    rawq(2, "initialize", { protocolVersion: "2025-06-18", capabilities: "<inf>", clientInfo: { name: "<inf>", version: "0" } }),
    init(), { notify: "notifications/initialized" },
    rawq(3, "tools/list", { cursor: "<inf>" }), rawq(4, "tools/call", { name: "<inf>", arguments: {} }),
    rawq(5, "tools/call", { name: "extract_symbol", arguments: "<inf>" }), rawq(6, "tools/call", { name: "extract_symbol", arguments: { symbol: "<inf>" } }),
    rawq(7, "tools/call", { name: "trace_calls", arguments: { symbol: "x", depth: "<inf>" } }),
    rawq(8, "tools/call", { name: "subgraph_for_files", arguments: { files: ["<inf>", "a", "<-inf>"] } }),
    rawq(9, "tools/call", { name: "audit", arguments: { top: "<-inf>" } }), rawq(10, "tools/call", { name: "repo_status", arguments: { cwd: "<inf>" } }),
    rawq(11, "tools/call", { name: "list_projects", arguments: { root: "repo", extra: "<inf>" } }),
    rawq(12, "tools/call", { name: "code_skeleton", arguments: { target: "src/app.ts", format: "<inf>" } }),
    rawq(undefined, "notifications/cancelled", { requestId: "<inf>" }), sentinel,
    rawq(undefined, "notifications/cancelled", { requestId: 1, reason: "<inf>" }), sentinel,
  ],
  "infinity modern": [
    discover, m26("tools/list"),
    rawq(1, "tools/list", env26({ [PV]: "<inf>" })), rawq(2, "tools/list", env26({ [INFO]: { name: "<inf>", version: "1" } })),
    rawq(3, "tools/list", env26({ [CAPS]: { roots: { listChanged: "<-inf>" }, experimental: { a: "<inf>" } } })),
    rawq(4, "tools/list", env26({ "io.modelcontextprotocol/logLevel": "<inf>" })), rawq(5, "tools/list", env26({ [CAPS]: "<inf>" })),
    rawq(6, "subscriptions/listen", { notifications: { toolsListChanged: "<inf>" }, ...env26() }),
    rawq(7, "subscriptions/listen", { notifications: { toolsListChanged: true, resourceSubscriptions: ["<inf>"] }, ...env26() }),
    rawq(8, "subscriptions/listen", { notifications: { toolsListChanged: true }, ...env26({ [PV]: "<inf>" }) }),
    rawq(9, "tools/call", { name: "extract_symbol", arguments: { symbol: "<-inf>" }, ...env26() }),
    rawq(10, "initialize", { ...init().params, protocolVersion: "<inf>" }), rawq(11, "nope", env26({ [PV]: "<inf>" })), sentinel,
  ],
  "infinity first message": [
    rawq(1, "tools/list", env26({ [PV]: "<inf>" })), rawq(undefined, "notifications/initialized", env26({ [INFO]: "<inf>" })), unpinned,
    rawq(2, "subscriptions/listen", { notifications: { toolsListChanged: true }, ...env26({ [CAPS]: { roots: "<inf>" } }) }),
    rawq(3, "initialize", { protocolVersion: "<inf>", capabilities: {}, clientInfo: { name: "r", version: "0" } }), { method: "ping" },
  ],
};
// Lone surrogates: in ids, methods, tool names, arguments, keys a zod issue
// names, the 2026 envelope and an unsupported version (whose report goes to
// stderr as text). Nesting: past serde's 128 levels in params, in a message
// that fails the schema, in a tool's arguments and in the envelope's JSON
// records; a deep line that is not JSON is skipped.
const S1 = "\ud800";
const S2 = "a\udc00b";
const nest = (n, inner = "") => `${"[".repeat(n)}${inner}${"]".repeat(n)}`;
const nestObj = (n) => `${'{"a":'.repeat(n)}1${"}".repeat(n)}`;
const deepq = (id, method, paramsText, extra = "") => ({ raw: `{"jsonrpc":"2.0"${id === undefined ? "" : `,"id":${JSON.stringify(id)}`},"method":"${method}"${extra},"params":${paramsText}}` });
// Each request is sent without waiting for its answer, which the base
// binary never gives; a tool call waits a while instead.
const nw = (step, wait = 500) => ({ ...step, nowait: true, wait });
const surrogates = {
  "surrogates legacy": [
    init(), { notify: "notifications/initialized" },
    nw({ method: "ping", id: S1 }), nw({ method: "ping", id: S2 }), nw({ method: "ping", id: "􏿿" }), nw({ method: `pi${S1}ng`, id: 1 }),
    nw({ method: "ping", id: 2, params: { x: S1, [S2]: [S1] } }), nw(call(`no${S1}`, {})), nw({ ...call("extract_symbol", { symbol: S1 }), id: 3 }, 2000),
    nw(call("trace_calls", { symbol: `x${S2}` }), 2000), nw(call("code_skeleton", { target: `src/${S1}.ts` }), 2000), nw(call("list_projects", { root: S1 }), 2000),
    nw(call("extract_symbol", { symbol: "\udc00".repeat(3), root: "repo" }), 2000), nw(call("subgraph_for_files", { files: [S1] }), 2000),
    nw({ method: "initialize", id: 4, params: { protocolVersion: "\udfff", capabilities: {}, clientInfo: { name: S1, version: "0" } } }),
    nw({ method: "initialize", id: 5, params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: 1, version: S1 }, [`x${S1}`]: 1 } }),
    { raw: `{"jsonrpc":"2.0","id":"\\ud800","method":"ping","x\\udc00":1}` }, sentinel,
    { raw: `{"jsonrpc":"2.0","id":6,"method":"ping","params":{"_meta":{"progressToken":"\\udbff"}}}` },
    { cancel: S1 }, sentinel, { cancel: 7, params: { reason: S1 } }, sentinel,
  ],
  "surrogates modern": [
    discover, m26("tools/list"), nw({ ...m26("tools/list", {}, { [PV]: S1 }), id: S1 }), nw(m26("tools/list", {}, { [INFO]: { name: S1, version: S2 } })),
    nw(m26("tools/list", {}, { [CAPS]: { experimental: { [S1]: 1 } } })), nw(listen(S2, { toolsListChanged: true, resourceSubscriptions: [S1] })),
    nw({ ...m26(`x${S1}`), id: 1 }), nw(call26(`no${S1}`, {})), nw(m26("initialize", { ...init().params, protocolVersion: S1 })), sentinel,
  ],
  "surrogates first message": [
    nw({ ...m26("tools/list", {}, { [PV]: S2 }), id: 1 }), { notify: "notifications/initialized", params: { _meta: { ...E26, [PV]: S1 } } }, unpinned,
    nw({ ...m26("tools/list", {}, { [PV]: "2026-07-28", [INFO]: { name: "c", version: "1", icons: [{ src: S1 }] } }), id: 2 }),
  ],
  nesting: [
    init(), { notify: "notifications/initialized" },
    deepq(1, "ping", `{"x":${nest(126)}}`), deepq(2, "ping", `{"x":${nest(127)}}`), deepq(3, "ping", `{"x":${nest(128)}}`),
    deepq(4, "ping", `{"x":${nest(5000)}}`), deepq(5, "ping", `{"x":${nestObj(3000)},"y":"${S1}","z":1e400}`),
    deepq(6, "ping", `{"x":${nest(200_000)}}`), deepq(7, "ping", `{"x":${nest(300, '"a\\u0000"')}}`),
    deepq(8, "ping", `{"x":${nest(300, "1,")}}`), sentinel, deepq(9, "ping", `{"x":${nest(300, "01")}}`), sentinel,
    deepq(10, "ping", `{"x":${nest(300, '"\\x"')}}`), sentinel, { raw: `${nest(500)}` }, sentinel,
    deepq(11, "ping", `{"x":${nest(300)}}`, `,"y":${nest(300)}`), sentinel, deepq(undefined, "ping", `{"x":${nest(300)}}`, ',"id":1.5'), sentinel,
    deepq(12, "tools/call", `{"name":"extract_symbol","arguments":{"symbol":${nest(300)},"x":${nest(300)}}}`),
    deepq(13, "tools/call", `{"name":"subgraph_for_files","arguments":{"files":[${nest(300)}]}}`),
    deepq(14, "tools/list", `{"cursor":${nestObj(400)}}`), deepq(15, "initialize", `{"protocolVersion":"2025-06-18","capabilities":${nestObj(300)},"clientInfo":{"name":"c","version":"0"}}`),
  ],
  "nesting modern": [
    discover, m26("tools/list"),
    deepq(1, "tools/list", `{"_meta":{"${PV}":"2026-07-28","${CAPS}":{"experimental":{"a":{"b":${nest(300)}}}}}}`),
    deepq(2, "tools/list", `{"_meta":{"${PV}":"2026-07-28","${CAPS}":{"experimental":{"a":{"b":${nestObj(1000)}}}}}}`),
    deepq(3, "tools/list", `{"_meta":{"${PV}":"2026-07-28","${CAPS}":{"experimental":{"a":${nest(300)}}}}}`),
    deepq(4, "subscriptions/listen", `{"notifications":{"toolsListChanged":true,"x":${nest(400)}},"_meta":${JSON.stringify(E26)}}`),
  ],
};
// The answers to one chunk's messages, compared as a set: Node's order comes
// from its event loop (`Protocol._onrequest` answers a missing method at once
// and a handler's result after its microtasks, while serveStdio's pump
// delivers one message per turn), and JSON-RPC clients match answers by id.
const legacyChunk = [
  { id: 1, method: "ping" }, { id: 2, method: "nope" }, { id: 3, method: "tools/list", params: {} }, { id: 4, ...init() },
  { id: 5, ...call("nosuch", {}) }, { id: 6, ...call("extract_symbol", { symbol: 5 }) }, { id: 7, method: "tools/call", params: {} },
  { id: 8, method: "ping" }, { id: 9, method: "resources/list" }, { id: 10, method: "tools/list", params: { cursor: 5 } },
  { id: 12, method: "ping" }, { id: 13, method: "initialize", params: {} }, { id: 14, method: "ping" }, { id: 15, method: "nope" },
  { id: 16, method: "nope" }, { id: 17, method: "logging/setLevel", params: { level: "debug" } },
];
const order = {
  "order legacy": [init(), { notify: "notifications/initialized" }, { ...together(...legacyChunk), unordered: true }, sentinel],
  "order opening": [{ ...together({ id: 0, ...init() }, ...legacyChunk), unordered: true }, sentinel],
};
if (!LIVE) {
  const env = { GMAX_NO_AUTOSTART: "1", GMAX_MCP_TOOL_PROFILE: "full" };
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0,
    ...Object.entries({ ...infinity, ...surrogates, ...order }).map(([name, steps]) => ({ label: `[down] (repo) profile=full edge ${name}`, state: "down", cwd: repo, env, steps })),
    {
      label: "[down] (repo) bridge edge infinity", state: "down", cwd: repo, env: { GMAX_NO_AUTOSTART: "1" }, args: ["--existing-index-only"],
      steps: [
        init(), { notify: "notifications/initialized" }, rawq(1, "tools/call", { name: "document_search_status", arguments: { paths: ["<inf>"] } }),
        rawq(2, "tools/call", { name: "semantic_search", arguments: { query: "<inf>", prefixes: [R] } }),
        rawq(3, "tools/call", { name: "semantic_search", arguments: { query: "q", prefixes: "<-inf>" } }),
      ],
    },
    {
      label: "[fake] (repo) profile=full edge infinity cancel reason", state: "down", cwd: repo, fake: true,
      env: { GMAX_NO_AUTOSTART: "1", GMAX_MCP_TOOL_PROFILE: "full", GMAX_HOME: fakeHome },
      steps: [
        init(), { notify: "notifications/initialized" }, held(call("extract_symbol", { symbol: sym }, progress)),
        rawq(undefined, "notifications/cancelled", { requestId: "t", reason: "<inf>" }), sentinel, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
      ],
    },
    {
      label: "[fake] (repo) profile=full edge surrogates daemon commands", state: "down", cwd: repo, fake: true,
      env: { GMAX_NO_AUTOSTART: "1", GMAX_MCP_TOOL_PROFILE: "full", GMAX_HOME: fakeHome },
      steps: [
        init(), { notify: "notifications/initialized" }, nw(call("extract_symbol", { symbol: S1 }, progress), FAKE_HOLD_MS + 2000),
        nw(call("list_symbols", { pattern: S2 }), FAKE_HOLD_MS + 2000),
      ],
    },
  );
}
// A bridge call waiting on the fake daemon when a signal comes (the bridge
// sets no handler), when stdin passes the read buffer or ends.
const bridgeBusy = {
  "SIGTERM during a call": [init(), { notify: "notifications/initialized" }, run("u", call("semantic_search", { query: "guide", prefixes: [`${R}/docs`] })), kill("SIGTERM")],
  "SIGINT during a call modern": [discover, run("u", call26("document_search_status", { paths: [`${R}/README.md`] })), kill("SIGINT")],
  "oversized line during a call": [
    init(), { notify: "notifications/initialized" }, run("u", call("semantic_search", { query: "guide", prefixes: [`${R}/docs`] })),
    stream(BRIDGE_LIMIT + 1, FAKE_HOLD_MS + 1000),
  ],
  "modern oversized line during a call": [discover, run("u", call26("document_search_status", { paths: [`${R}/README.md`] })), stream(BRIDGE_LIMIT + 1, FAKE_HOLD_MS + 1000)],
  "stdin ends during a call": [init(), { notify: "notifications/initialized" }, run("u", call("document_search_status", { paths: [`${R}/README.md`] }))],
};
// The model tools with odd tool-call arguments, then each model tool on a
// store that will not open (the fake home's store made unreadable, then its
// mode put back).
const STORE = path.join(fakeHome, "lancedb");
let storeMode;
const breakStore = { act: () => { storeMode ??= fs.statSync(STORE).mode & 0o7777; fs.chmodSync(STORE, 0); }, wait: 0 };
const mendStore = { act: () => storeMode !== undefined && fs.chmodSync(STORE, storeMode), wait: 0 };
const modelEdges = [
  init(), { notify: "notifications/initialized" }, setReport(fakeHome), stubMode("findings"),
  call("investigate", { question: "odd shapes please" }), breakStore, call("investigate", { question: "where is the total computed" }),
  call("investigate", { question: "odd shapes again" }), call("review_commit", {}), call("review_risk", {}), mendStore,
];
if (!LIVE) {
  const bridge = { cwd: repo, args: ["--existing-index-only"], fake: "bridge", env: { GMAX_NO_AUTOSTART: "1", GMAX_HOME: fakeHome } };
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0,
    ...Object.entries(bridgeBusy).map(([name, steps]) => ({ label: `[fake] (repo) bridge edge ${name}`, state: "down", ...bridge, steps })),
    {
      label: "[fake] (repo) profile=full edge model tools", state: "down", cwd: repo, fake: "llm",
      env: { GMAX_MCP_TOOL_PROFILE: "full", GMAX_HOME: fakeHome, ...gitEnv }, steps: modelEdges,
    },
  );
}
// semantic_search: filters, limits, scopes and projects, views, empty
// results and bad arguments, through the daemon, with none, in this process
// (GMAX_NO_DAEMON with the daemon up) and against the fake daemon, whose
// held `search` is cancelled or answers "daemon not ready" (the fallback
// then embeds in-process: no GMAX_NO_AUTOSTART, so the host is not
// quarantined). The fake daemon's sessions compare each command it received.
const ss = (a, extra) => call("semantic_search", { query, ...a }, extra);
const semanticCalls = [
  ss({ file: "math.ts" }), ss({ language: "py" }), ss({ role: "DEFINITION", limit: 5 }), ss({ path: "src" }), ss({ path: "src,tests" }),
  ss({ exclude: "tests" }), ss({ path: "../x" }), ss({ path: "/etc" }), ss({ file: "nosuch.ts" }), ss({ language: "zz", detail: "code" }),
  ss({ limit: 1 }), ss({ limit: 0 }), ss({ limit: 2.5 }), ss({ limit: 99 }), ss({ limit: -3 }),
  ss({ detail: "full", limit: 2 }), ss({ detail: "code", context_lines: 2 }), ss({ detail: "code", context_lines: 2.5, limit: 2 }),
  ss({ detail: "code", context_lines: 25, limit: 1 }), ss({ detail: "nope" }), ss({ mode: "symbol" }),
  call("semantic_search", { query: "computeTotal", mode: "symbol", detail: "code" }), call("semantic_search", { query: "add", mode: "symbol" }),
  ss({ min_score: 0.5 }), ss({ min_score: 2 }), ss({ min_score: 2, detail: "code" }), ss({ max_per_file: 1, limit: 8 }),
  ss({ max_per_file: 1.5, limit: 8, detail: "code" }), ss({ name_pattern: "^comp", limit: 8 }), ss({ name_pattern: "(", limit: 2 }), ss({ name_pattern: "a{", limit: 2 }),
  ss({ name_pattern: "total$", detail: "code", limit: 8 }), ss({ include_imports: true, limit: 4 }),
  ss({ include_imports: true, detail: "code", limit: 4 }),
  ss({ scope: "all", limit: 6 }), ss({ scope: "all", exclude_projects: "scratch" }), ss({ projects: "repo,scratch", detail: "code" }),
  ss({ projects: "nosuch" }), ss({ exclude_projects: "nosuch" }), ss({ projects: "  " }), ss({ scope: "all", root: "repo" }),
  ss({ scope: "all", path: "src" }), ss({ projects: "scratch", exclude: "x" }), ss({ scope: "project" }), ss({ scope: "all", mode: "symbol" }),
  ss({ root: "scratch" }), ss({ root: "repo", detail: "full", limit: 1 }), ss({ root: "nosuch" }),
  ss({ seed_files: "src/math.ts" }), ss({ seed_symbols: " add, multiply ,", limit: 4 }), ss({ seed_files: " , " }), ss({ history: true }),
  ss({ limit: "3" }), call("semantic_search", { query: 5 }), ss({ detail: 4 }), ss({ include_imports: "yes" }), ss({ context_lines: "2" }),
  ss({ history: 1 }), ss({ file: "math.ts" }, progress), ss({ scope: "all" }, progress),
];
const semantic = [init(), { notify: "notifications/initialized" }, ...semanticCalls];
const semanticScopes = [
  init(), { notify: "notifications/initialized" }, ss({}), ss({ scope: "all", limit: 6 }), ss({ projects: "repo,scratch", detail: "code" }),
  ss({ exclude_projects: "scratch", mode: "symbol" }), ss({ projects: "nosuch" }), ss({ scope: "all", root: "repo" }), ss({ root: "scratch" }),
  ss({ root: "nosuch" }), ss({ scope: "all" }, progress),
];
// The cancel lands `wait` ms after the call: 100 ms is inside the first
// call's cold embed on both sides (the model loads), 2000 ms is at the lease.
const semanticHeld = (wait) => [
  ...opened, hold, run("t", ss({}, progress), wait), { cancel: "t" }, release, sentinel,
  hold, run("u", ss({ scope: "all" }, progress), wait), { cancel: "u", params: { reason: "r" } }, release, sentinel, ss({ limit: 1 }),
];
// A store with no table, no daemon: the search embeds the query, its first
// lookup creates the table, and it searches the new, empty one, for
// semantic_search, build_context and diff_changes. The first step moves the
// table aside, each later drop removes the one just created, and the last
// step puts the original back.
const TABLE = path.join(fakeHome, "lancedb", "chunks.lance");
const ASIDE = path.join(fakeHome, "chunks.lance.aside");
const dropTable = { act: () => (fs.existsSync(ASIDE) ? fs.rmSync(TABLE, { recursive: true, force: true }) : fs.renameSync(TABLE, ASIDE)), wait: 0 };
const restoreTable = { act: () => (fs.rmSync(TABLE, { recursive: true, force: true }), fs.renameSync(ASIDE, TABLE)), wait: 0 };
const semanticNoTable = [
  dropTable, ...opened, ss({}, progress), ss({ scope: "all", limit: 2 }), dropTable, call("build_context", { topic: query }, progress),
  dropTable, call("diff_changes", { query: "add two numbers" }, progress), restoreTable,
];
const semantic26 = [
  discover, call26("semantic_search", { query, limit: 2 }), call26("semantic_search", { query, scope: "all" }, { progressToken: "p" }),
  call26("semantic_search", { query: "" }),
];
const fakeSemantic = [
  init(), { notify: "notifications/initialized" },
  held(call("semantic_search", { query }, progress)), { cancel: "t", params: { reason: "stopped" } }, sentinel, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  held(call("semantic_search", { query, scope: "all" }, progress)), { cancel: "t" }, sentinel, { wait: FAKE_HOLD_MS + 1000 }, sentinel,
  together({ id: "u", ...call("semantic_search", { query }) }, cancelled("u", "early")), sentinel,
  ss({ file: "math.ts", seed_files: "src/math.ts", history: true, limit: 2 }, progress), ss({ projects: "repo,scratch", language: "ts" }),
  ss({ path: "src", exclude: "src/format.ts", seed_symbols: "add" }), ss({ mode: "symbol", detail: "code", limit: 1 }),
];
if (!LIVE) {
  const mine = edges.flatMap(([state, extra]) => [repo, neutral].flatMap((cwd) => {
    const where = cwd === repo ? "repo" : "neutral";
    const e = { ...extra, GMAX_MCP_TOOL_PROFILE: "full" };
    return [
      { label: `[${state}] (${where}) profile=full semantic`, state, cwd, env: e, steps: cwd === repo ? semantic : semanticScopes },
      { label: `[${state}] (${where}) profile=full semantic modern`, state, cwd, env: e, steps: semantic26 },
    ];
  }));
  mine.push(...[repo, neutral].map((cwd) => ({
    label: `[bypass] (${cwd === repo ? "repo" : "neutral"}) profile=full semantic in-process`, state: "up", cwd,
    env: { GMAX_MCP_TOOL_PROFILE: "full", GMAX_NO_DAEMON: "1" }, steps: semantic,
  })));
  mine.push(
    ...edges.flatMap(([state, extra]) => [["core", "core"], [undefined, "unset"]].map(([profile, name]) => ({
      label: `[${state}] (repo) profile=${name} semantic`, state, cwd: repo, env: { ...extra, ...(profile && { GMAX_MCP_TOOL_PROFILE: profile }) },
      steps: [init(), ss({ limit: 2 }), ss({ scope: "all", detail: "full", limit: 1 }), ss({ root: "scratch" })],
    }))),
    { label: "[up] (repo) profile=full semantic secondary", state: "up", cwd: repo, env: { GMAX_MCP_TOOL_PROFILE: "full", GMAX_SECONDARY_STORE: "1" }, steps: semanticScopes },
    ...[[100, "during the embed"], [2000, "at the lease"]].map(([wait, when]) => ({
      label: `[fake] (repo) profile=full semantic no-daemon local read cancelled ${when}`, state: "down", cwd: repo, fake: true,
      env: { GMAX_MCP_TOOL_PROFILE: "full", GMAX_HOME: fakeHome, GMAX_NO_DAEMON: "1" }, steps: semanticHeld(wait),
      watchDuringEmbed: wait === 100,
    })),
    { label: "[fake] (repo) profile=full semantic no-daemon missing table", state: "down", cwd: repo, fake: true,
      env: { GMAX_MCP_TOOL_PROFILE: "full", GMAX_HOME: fakeHome, GMAX_NO_DAEMON: "1", ...gitEnv }, steps: semanticNoTable },
  );
  mine.push({
    label: "[fake] (repo) profile=full semantic cancels and fallback", state: "down", cwd: repo, fake: true,
    env: { GMAX_MCP_TOOL_PROFILE: "full", GMAX_HOME: fakeHome }, steps: fakeSemantic,
  });
  sessions.splice(sessions.findIndex((s) => s.state === "up"), 0, ...mine.filter((s) => s.state === "down"));
  sessions.push(...mine.filter((s) => s.state === "up"));
}
// --only <text>: replay just the sessions whose label contains it.
for (const s of sessions) {
  const steps = s.steps.map(({ act, ...step }) => act ? { ...step, fixtureAction: true } : step);
  s.row = plan(s.label, { argv: ["mcp", ...(s.args ?? [])], state: s.state, fake: s.fake, steps });
}
sessions.splice(0, sessions.length, ...sessions.filter(s => s.row.selected));

// --- Running ----------------------------------------------------------------

// LanceDB's IO errors name a lance-io source file, under the registry of
// whichever machine built the binding: Node's prebuilt one or this crate.
const NORMALIZE = [
  [/(Last indexed: |Last compaction: skipped at |"lastIndexed":")\d{4}-\d\d-\d\dT[\d:.]+Z/g, "$1<time>"],
  [/"(at|since|ts|ms|lastReconciledAt|catchupMs)":\d+(\.\d+)?/g, '"$1":<n>'],
  // Each scratch watcher performs its own scan. Keep its ID, counts,
  // outcome and recovery state, and leave unrelated timestamps intact.
  [/("(?:lastScan|lastCompleteScan)":\{[^{}]*?"startedAt":)\d+/g, "$1<n>"],
  [/("(?:lastScan|lastCompleteScan)":\{[^{}]*?"finishedAt":)\d+/g, "$1<n>"],
  [/(file: \\+")[^"\\]*\/registry\/src\/index\.crates\.io-[0-9a-f]+\/(lance-io-)/g, "$1<registry>/$2"],
];
const normalize = (s) => NORMALIZE.reduce((t, [re, to]) => t.replace(re, to), s);

function checksInstallationGuidance(s, step) {
  if (LIVE) return false;
  const { name, arguments: a } = step.params ?? {};
  if (name === "repo_status" && (s.steps === protocol || s.steps === reads)) {
    return (a.cwd ?? s.cwd) === neutral;
  }
  return s.steps === status && name === "index_status" && s.cwd === neutral && a.root === undefined;
}

function expectedInstallationGuidance(lines) {
  const before = "(if the gmax command is missing, install it first with npm install -g grepmax)";
  const after = `(if the gmax command is missing, ${installationExpectation(candidate.root).pathHint})`;
  const matching = lines.filter(line => line.startsWith('{"result":{"content":[{"type":"text","text":"Gmax current repo: ') && line.includes(before));
  if (matching.length !== 1 || matching[0].split(before).length !== 2) return;
  return lines.map(line => line === matching[0] ? line.replace(before, after) : line);
}

// The pinned SDK reports the fixture's permission error in detail. Rust's
// ordinary store policy must send only its public refusal for the seven
// tools that reach this store. Keep all other bytes of every request.
function expectedStoreRefusal(requests) {
  const manifest = JSON.stringify(path.join(STORE, "__manifest", "_versions"));
  const original = "(error: Invalid input, Failed to connect to namespace: IO { source: Generic { store: \"LocalFileSystem\", " +
    `source: UnableToWalkDir { source: Error { depth: 0, inner: Io { path: Some(${manifest}), ` +
    'err: Os { code: 13, kind: PermissionDenied, message: "Permission denied" } } } } }, ' +
    'location: Location { file: "<registry>/lance-io-15.0.0/src/object_store.rs", line: 2235, column: 42 }, backtrace: MaybeBacktrace })';
  const refusal = "(error: Protected or unavailable Gmax store. Ordinary access refused.)";
  const toolMessage = (id, content) => JSON.stringify({ role: "tool", tool_call_id: `call_${id}`, content });
  const first = toolMessage("a", original);
  const matching = requests.filter(line => line.startsWith("POST /v1/chat/completions ") && line.includes(first));
  if (matching.length !== 1) return;
  let expected = matching[0];
  for (const id of "abcdefg") {
    const before = toolMessage(id, original);
    if (expected.split(before).length !== 2) return;
    expected = expected.replace(before, toolMessage(id, refusal));
  }
  return requests.map(line => line === matching[0] ? expected : line);
}

function compareEmbedWatch(s, node, rust) {
  // The background lease launched by the first search may be observed
  // during the 100 ms embed window or while the following cancel settles.
  const steps = [3, 4];
  const lease = run => JSON.stringify({ cmd: "watch", root: s.cwd, holder: `mcp:${run.pid}`, pid: run.pid, ttlMs: 900000 });
  const received = run => steps.flatMap(step => run.raw.logs[step][1].flatMap(line => {
    try {
      const command = JSON.parse(line);
      return command?.cmd === "watch" && command.root === s.cwd ? [{ step, line }] : [];
    } catch {
      return [];
    }
  }));
  const a = received(node);
  const b = received(rust);
  const evidence = { steps, log: { node: steps.map(i => node.raw.logs[i]), rust: steps.map(i => rust.raw.logs[i]) } };
  if (a.length !== 1 || b.length !== 1 || a[0].line !== lease(node) || b[0].line !== lease(rust)) {
    console.log(`DIFF  ${s.label} expected one watch lease during steps 3 and 4`);
    results.push({ label: s.label, watchLease: { node: a, rust: b }, ...evidence });
    return;
  }
  if (a[0].step !== b[0].step) {
    const withoutLease = (run, match, step) => {
      const [query, commands] = run.logs[step];
      return step === match.step ? [query, commands.filter(line => line !== normalizeLogLine(match.line))] : run.logs[step];
    };
    if (steps.some(step => JSON.stringify(withoutLease(node, a[0], step)) !== JSON.stringify(withoutLease(rust, b[0], step)))) return;
    recordIntended(s, "One background watch lease may arrive on either side of the cancellation boundary", evidence);
    return steps;
  }
}

function maskReviewDuration(lines) {
  // This step returns a JSON report as text. Only its top-level duration,
  // the last field before the report closes, varies with wall time.
  const duration = /(\\n  \\"duration\\": )(?:0|[1-9]\d*)(?:\.\d+)?(\\n}"\}\]\},"jsonrpc":)/;
  return lines.map(line => line.startsWith('{"result":{"content":[{"type":"text","text":"{\\n  \\"commit\\": ')
    ? line.replace(duration, "$1<duration>$2") : line);
}

function maskWorkerStderr(stderr) {
  return stderr
    .replace(/^(\[pool\] spawn PID:)[1-9]\d*( \(\d+\/\d+\))$/gm, "$1<pid>$2")
    .replace(/^\[pool\] encodeQuery waited \d+ms, encoded \d+ms$/gm, "[pool] encodeQuery waited <ms>, encoded <ms>");
}

async function runSession(which, s) {
  const runEnv = { ...env, ...s.env, ...sideEnv(which),
    ...(s.remoteLlm && { GMAX_LLM_URL: `http://127.0.0.1:${llmStub.port}/v1` }) };
  const child = which === "node"
    ? spawn(process.execPath, [nodeIsolationFlag, NODE_ENTRY, "mcp", ...(s.args ?? [])], { cwd: s.cwd, env: runEnv })
    : spawn(path.join(bin, "gmax"), ["mcp", ...(s.args ?? [])], { cwd: s.cwd, env: runEnv });
  let buf = "";
  let stderr = "";
  const lines = [];
  child.stdout.on("data", (d) => {
    buf += d;
    let nl;
    while ((nl = buf.indexOf("\n")) >= 0) {
      lines.push(buf.slice(0, nl));
      buf = buf.slice(nl + 1);
    }
  });
  child.stderr.on("data", (d) => (stderr += d));
  child.stdin.on("error", () => {});
  let closed = false;
  let spawnError;
  child.once("error", error => { spawnError = error; });
  child.once("close", () => (closed = true));
  const exited = new Promise((r) => child.once("close", (code, signal) => r(code ?? signal)));
  const steps = [];
  const logs = [];
  const unanswered = [];
  let timeout;
  try {
    const readLogs = logReader(sideLogs(s));
    let id = 0;
    for (const [index, step] of s.steps.entries()) {
      if (spawnError) throw spawnError;
      const start = lines.length;
      step.act?.();
      let wantId;
      if (step.raw) child.stdin.write(`${step.raw}\n`);
      else if (step.notify) child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method: step.notify, ...("params" in step && { params: step.params }) })}\n`);
      else if ("cancel" in step) {
        const params = { requestId: step.cancel, ...step.params };
        child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method: "notifications/cancelled", params })}\n`);
      } else if (step.method) {
        const rid = "id" in step ? step.id : ++id;
        if (!step.nowait) wantId = rid;
        const m = { jsonrpc: "2.0", id: rid, method: step.method };
        if ("params" in step) m.params = step.params;
        child.stdin.write(`${JSON.stringify(m)}\n`);
      } else if (step.signal) child.kill(step.signal);
      else if ("stream" in step) {
        // The wait starts once the server has read it all or stopped reading.
        await Promise.race([new Promise((r) => child.stdin.write("x".repeat(step.stream), r)), new Promise((r) => setTimeout(r, 10_000))]);
      }
      // A request waits for its reply; anything else (a notification, a cancel,
      // a request sent with nowait, a wait step) records what arrives meanwhile.
      const deadline = Date.now() + (wantId !== undefined ? 60_000 : (step.wait ?? 500));
      const answered = line => {
        try {
          const message = JSON.parse(line);
          return message?.id === wantId ||
            (step.method === "subscriptions/listen" &&
             message?.params?._meta?.["io.modelcontextprotocol/subscriptionId"] === wantId);
        } catch {
          return false;
        }
      };
      while (Date.now() < deadline) {
        if (wantId !== undefined && lines.slice(start).some(answered)) break;
        if (closed || spawnError) break;
        await new Promise((r) => setTimeout(r, 20));
      }
      const expectedEarlyExit = closed && s.env?.GMAX_MCP_TOOL_PROFILE === "x";
      if (!expectedEarlyExit && wantId !== undefined && !lines.slice(start).some(answered)) unanswered.push(index);
      steps.push(lines.slice(start));
      logs.push(readLogs());
    }
    const end = lines.length;
    child.stdin.end();
    const code = await Promise.race([exited, new Promise(resolve => {
      timeout = setTimeout(() => resolve("killed"), 5000);
    })]);
    if (code === "killed") await stopDaemon(child);
    if (spawnError) throw spawnError;
    if (which === "node") requireReferenceLoaded(stderr, s.label);
    logs.push(readLogs());
    // Validate the wire before replacing numeric fields with placeholders.
    const stray = [...lines, ...(buf ? [buf] : [])].filter(line => {
      try { JSON.parse(line); return false; } catch { return true; }
    });
    const version = which === "node" ? reference.version : candidate.version;
    const identities = [];
    const replies = (batch, step) => {
      try {
        const checked = serverInfoBatch(batch, version);
        if (checked.fields.length) identities.push({ step, fields: checked.fields });
        return checked.lines.map(normalize);
      } catch (error) {
        identities.push({ step, error: error.message, batch });
        return batch.map(normalize);
      }
    };
    return { steps: steps.map(replies), identities, logs: normalizeLogs(logs), unanswered, stray,
      stderr: normalize(stderr), code, pid: child.pid, raw: { steps, logs, stderr },
      tail: replies([...lines.slice(end), ...(buf ? [buf] : [])], "tail") };
  } finally {
    clearTimeout(timeout);
    await stopDaemon(child);
  }
}

function ping(socket) {
  return new Promise((resolve) => {
    const s = net.createConnection({ path: socket });
    let b = "";
    const done = (v) => (s.destroy(), resolve(v));
    s.setTimeout(2000, () => done(null));
    s.on("connect", () => s.write('{"cmd":"ping"}\n'));
    s.on("data", (d) => {
      b += d;
      if (b.includes("\n")) {
        try { done(JSON.parse(b.slice(0, b.indexOf("\n")))); } catch { done(null); }
      }
    });
    s.on("error", () => done(null));
  });
}

async function startDaemon() {
  const log = fs.openSync(path.join(OUT, "daemon.log"), "a");
  const child = spawn(RUST, ["serve", "--store", path.join(data, "lancedb"), "--socket", path.join(data, "daemon.sock"),
    "--models", path.join(home, ".gmax", "models"), "--ort-lib", ORT_LIB, "--meta", path.join(data, "cache", "meta.lmdb"),
    "--control", "1", "--daemon-version", VERSION], { argv0: "gmaxd", cwd: OUT, env: { ...env, ...sideEnv("rust") }, stdio: ["ignore", log, log] });
  fs.closeSync(log);
  let failure;
  child.once("error", error => { failure = error; });
  for (const deadline = Date.now() + 60_000;
    !failure && child.exitCode === null && child.signalCode === null && Date.now() < deadline;
    await new Promise((r) => setTimeout(r, 250))) {
    const r = await ping(path.join(data, "daemon.sock"));
    if (r?.ok && r.ready !== false) {
      try {
        await settleFixture(child, data, ["repo", "scratch"]);
        return child;
      } catch (error) {
        await stopDaemon(child);
        throw error;
      }
    }
  }
  await stopDaemon(child);
  throw failure ?? new Error("daemon did not become ready");
}

const results = [];
const intended = [];
function recordIntended(s, reason, evidence) {
  intended.push({ id: s.row.id, label: s.label, reason, ...evidence });
}
let messages = 0;
let same = 0;
let daemon = null;
let strayStdout = 0;
// Compare at identical paths without exposing changes to the other side.
const fakeSeed = LIVE ? null : fs.readFileSync(fakeConfig);
const observations = new Map();
try {
  if (!sessions.length) finish();
  if (LIVE) {
    if (!env.HOME || !path.isAbsolute(env.HOME)) throw new Error("--live requires an absolute HOME");
    const live = await ping(path.join(env.HOME, ".gmax", "daemon.sock"));
    if (!live?.ok || live.ready === false) throw new Error("Live daemon is unavailable");
  } else if (sessions.some(s => s.fake === "llm")) {
    llmStub = await startLlmStub({ log: LLM_STUB_LOG });
    env.GMAX_LLM_PORT = String(llmStub.port);
  }
  for (const side of ["node", "rust"]) {
    if (side === "rust" && !LIVE) {
      for (const dir of [data, home, fakeHome, neutral]) fs.rmSync(dir, { recursive: true, force: true });
      fs.mkdirSync(neutral);
      fs.mkdirSync(path.join(home, ".gmax"), { recursive: true });
      fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", "models"), path.join(home, ".gmax", "models"));
      copyStore(data);
      copyStore(fakeHome);
      fs.writeFileSync(fakeConfig, fakeSeed);
      if (llmStub) llmStub.review = "findings";
    }
    for (const s of sessions) {
      if (s.state === "up" && !daemon) daemon = await startDaemon();
      const first = results.length;
      const firstIntended = intended.length;
      const fakeDaemon = s.fake ? await startFakeDaemon(s.fake) : null;
      let observed;
      try {
        s.before?.(s);
        observed = await runSession(side, s);
        if (s.mlx) observed.requests = fs.readFileSync(mlxLog, "utf8");
      } finally {
        try { s.after?.(s); } finally { await fakeDaemon?.close(); }
      }
      if (side === "node") {
        observations.set(s.row.id, observed);
        continue;
      }
      const node = observations.get(s.row.id);
      observations.delete(s.row.id);
      const rust = observed;
      // stdout is the JSON-RPC stream: a log line there breaks the client on
      // both sides alike, so it is checked on its own, not against Node.
      for (const [side, run] of [["node", node], ["rust", rust]]) {
        if (run.identities.length) {
          (s.row.serverInfo ??= {})[side] = run.identities;
          for (const identity of run.identities.filter(item => item.error)) {
            console.log(`DIFF  ${s.label} ${side} step ${identity.step} ${identity.error}`);
            results.push({ label: s.label, side, serverInfoError: identity });
          }
        }
        const { stray } = run;
        if (stray.length) {
          strayStdout++;
          console.log(`BAD   ${s.label} ${side} stdout line not JSON-RPC: ${stray[0]}`);
          results.push({ label: s.label, side, strayStdout: stray });
        }
      }
      if (s.mlx && rust.requests !== node.requests) {
        console.log(`DIFF  ${s.label} mlx requests`);
        results.push({ label: s.label, requests: { node: node.requests, rust: rust.requests } });
      }
      const unanswered = new Set([...node.unanswered, ...rust.unanswered]);
      s.steps.forEach((step, i) => {
        const answers = (got) => (step.unordered && Array.isArray(got) ? [...got].sort() : got);
        const guidance = checksInstallationGuidance(s, step);
        const mask = s.steps === modelEdges && i === 8 ? maskReviewDuration : (lines => lines);
        const a = JSON.stringify(answers(mask(node.steps[i])));
        const b = JSON.stringify(answers(mask(rust.steps[i])));
        messages++;
        if (!unanswered.has(i) && guidance && JSON.stringify(expectedInstallationGuidance(node.steps[i])) === b) {
          recordIntended(s, "Installation-specific recovery guidance", { step: i, sent: step, node: node.raw.steps[i], rust: rust.raw.steps[i] });
        } else if (!unanswered.has(i) && !guidance && a === b) {
          same++;
        } else {
          const what = step.raw ?? step.notify ?? step.signal ?? ("stream" in step ? `stream ${step.stream}` : null) ?? ("cancel" in step ? `cancel ${JSON.stringify(step.cancel)}` : step.wait ? `wait ${step.wait}` : `${step.method} ${JSON.stringify(step.params?.name ?? "")}`);
          console.log(`DIFF  ${s.label} step ${i} ${what}`);
          results.push({ label: s.label, step: i, sent: step, node: node.steps[i], rust: rust.steps[i],
            ...(unanswered.has(i) && { missingReply: { node: node.unanswered.includes(i), rust: rust.unanswered.includes(i) } }) });
        }
      });
      compareLogs(s, node, rust);
      const workerTiming = s.watchDuringEmbed || s.steps === modelEdges;
      const stderrSame = node.stderr === rust.stderr ||
        (workerTiming && maskWorkerStderr(node.stderr) === maskWorkerStderr(rust.stderr));
      const codeSame = node.code !== "killed" && node.code === rust.code;
      const tailSame = JSON.stringify(node.tail) === JSON.stringify(rust.tail);
      if (!stderrSame || !codeSame || !tailSame) {
        console.log(`DIFF  ${s.label} ${stderrSame ? "" : "stderr "}${tailSame ? "" : "after-eof "}${codeSame ? "" : `exit node=${node.code} rust=${rust.code}`}`);
        results.push({ label: s.label, stderr: { node: node.stderr, rust: rust.stderr }, code: { node: node.code, rust: rust.code }, tail: { node: node.tail, rust: rust.tail } });
      }
      if (first !== results.length) s.row.status = "failed";
      else if (firstIntended !== intended.length) {
        s.row.status = "intended";
        for (const finding of intended.slice(firstIntended)) console.log(`intended  ${s.label} (${finding.reason})`);
      } else s.row.status = "equal";
      if (workerTiming && stderrSame && node.stderr !== rust.stderr) {
        s.row.normalizedStderr = { node: node.raw.stderr, rust: rust.raw.stderr };
      }
      for (const difference of results.slice(first)) difference.id = s.row.id;
    }
    await stopDaemon(daemon);
    daemon = null;
  }
} finally {
  await stopDaemon(mlxStub?.child);
  await llmStub?.close();
  await stopDaemon(daemon);
}
fs.writeFileSync(path.join(OUT, "results.json"), `${JSON.stringify(results, null, 1)}\n`);
fs.writeFileSync(path.join(OUT, "intended.json"), `${JSON.stringify(intended, null, 1)}\n`);
console.log(`\n${same} of ${messages} replayed messages match after normalization over ${sessions.length} sessions; ` +
  `${sessions.filter(s => s.row.status === "intended").length} sessions with validated intended differences; unexpected differences in ${path.join(OUT, "results.json")}`);
finish();
process.exit(!strayStdout && !results.length ? 0 : 1);
