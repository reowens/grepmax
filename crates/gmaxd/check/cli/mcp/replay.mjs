#!/usr/bin/env node
// The MCP server's acceptance harness: one fixed JSON-RPC session per case,
// sent to Node's server (dist/bin.js mcp) and to the Rust one (gmaxd called
// as gmax, GMAX_RUST_MCP=1), comparing every stdout line byte for byte.
//
//   node crates/gmaxd/check/cli/mcp/replay.mjs --rust <gmaxd> --out <dir> [--live] [--only <label text>]
//     [--symbol <name>] [--target <path>] [--query <text>]   (the tools session's arguments)
//
// Default: a scratch home copied from the IPC fixture (/tmp/gmax-ipc-contract),
// the daemon down (GMAX_NO_AUTOSTART=1, so no session starts one) and then the
// Rust daemon up, as check/cli/differ.mjs runs it. --live: read-only tool
// calls against the real home and its running daemon; nothing is written.
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as net from "node:net";
import * as path from "node:path";

const args = Object.fromEntries(
  process.argv.slice(2).reduce((acc, a, i, all) => {
    if (a.startsWith("--")) acc.push([a.slice(2), all[i + 1]?.startsWith("--") ? true : (all[i + 1] ?? true)]);
    return acc;
  }, []),
);
const GMAX = path.resolve(new URL("../../../../..", import.meta.url).pathname);
const RUST = path.resolve(String(args.rust ?? ""));
const OUT = path.resolve(String(args.out ?? ""));
const LIVE = args.live === true;
const FIXTURE = "/tmp/gmax-ipc-contract";
const ORT_LIB = `${process.env.HOME}/.local/lib/node_modules/grepmax/node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1`;
if (!fs.existsSync(RUST) || !args.out) {
  console.error("usage: replay.mjs --rust <gmaxd> --out <dir> [--live]");
  process.exit(2);
}
const NODE_ENTRY = path.join(GMAX, "dist", "bin.js");
const VERSION = JSON.parse(fs.readFileSync(path.join(GMAX, "package.json"), "utf8")).version;

fs.rmSync(OUT, { recursive: true, force: true });
const bin = path.join(OUT, "bin");
fs.mkdirSync(bin, { recursive: true });
fs.symlinkSync(RUST, path.join(bin, "gmax"));
const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(GMAX_|VITEST|NODE_ENV|COLUMNS)/.test(k)));
env.GMAX_NODE_ENTRY = NODE_ENTRY;
let home, data, repo;
if (LIVE) {
  repo = GMAX;
} else {
  home = path.join(OUT, "home");
  data = path.join(OUT, "data");
  fs.mkdirSync(path.join(home, ".gmax"), { recursive: true });
  fs.cpSync(path.join(FIXTURE, "data"), data, { recursive: true });
  for (const f of ["daemon.sock", "daemon.pid", "daemon.lock", "LOCK"]) fs.rmSync(path.join(data, f), { force: true });
  fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", "models"), path.join(home, ".gmax", "models"));
  repo = path.join(FIXTURE, "repo");
  Object.assign(env, { HOME: home, GMAX_HOME: data, GMAX_EMBED_MODE: "cpu", GMAX_WORKER_THREADS: "1", GMAX_BOUNDED_FIRST_DELAY_MS: "3600000" });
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
// --only <text>: replay just the sessions whose label contains it.
if (args.only) sessions.splice(0, sessions.length, ...sessions.filter((s) => s.label.includes(String(args.only))));

// --- Running ----------------------------------------------------------------

const NORMALIZE = [[/"(at|since|ts|ms)":\d+(\.\d+)?/g, '"$1":<n>']];
const normalize = (s) => NORMALIZE.reduce((t, [re, to]) => t.replace(re, to), s);

async function runSession(which, s) {
  const runEnv = { ...env, ...s.env, ...(which === "rust" ? { GMAX_RUST_MCP: "1" } : {}) };
  const child = which === "node"
    ? spawn(process.execPath, [NODE_ENTRY, "mcp"], { cwd: s.cwd, env: runEnv })
    : spawn(path.join(bin, "gmax"), ["mcp"], { cwd: s.cwd, env: runEnv });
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
  const exited = new Promise((r) => child.once("exit", (code) => r(code)));
  const steps = [];
  let id = 0;
  for (const step of s.steps) {
    const start = lines.length;
    let wantId;
    if (step.raw) child.stdin.write(`${step.raw}\n`);
    else if (step.notify) child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method: step.notify })}\n`);
    else {
      wantId = ++id;
      const m = { jsonrpc: "2.0", id: wantId, method: step.method };
      if ("params" in step) m.params = step.params;
      child.stdin.write(`${JSON.stringify(m)}\n`);
    }
    const deadline = Date.now() + (wantId ? 60_000 : 500);
    while (Date.now() < deadline) {
      if (wantId && lines.slice(start).some((l) => l.includes(`"id":${wantId}`))) break;
      if (child.exitCode !== null) break;
      await new Promise((r) => setTimeout(r, 20));
    }
    steps.push(lines.slice(start).map(normalize));
  }
  child.stdin.end();
  const code = await Promise.race([exited, new Promise((r) => setTimeout(() => (child.kill("SIGTERM"), r("killed")), 5000))]);
  return { steps, stderr: normalize(stderr), code };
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
      if (b.includes("\n")) done(JSON.parse(b.slice(0, b.indexOf("\n"))));
    });
    s.on("error", () => done(null));
  });
}

async function startDaemon() {
  const log = fs.openSync(path.join(OUT, "daemon.log"), "a");
  const child = spawn(RUST, ["serve", "--store", path.join(data, "lancedb"), "--socket", path.join(data, "daemon.sock"),
    "--models", path.join(home, ".gmax", "models"), "--ort-lib", ORT_LIB, "--meta", path.join(data, "cache", "meta.lmdb"),
    "--control", "1", "--daemon-version", VERSION], { cwd: OUT, env, stdio: ["ignore", log, log] });
  for (const deadline = Date.now() + 60_000; Date.now() < deadline; await new Promise((r) => setTimeout(r, 250))) {
    const r = await ping(path.join(data, "daemon.sock"));
    if (r?.ok && r.ready !== false) return child;
  }
  child.kill("SIGTERM");
  throw new Error("daemon did not become ready");
}

const results = [];
let messages = 0;
let same = 0;
let daemon = null;
try {
  for (const s of sessions) {
    if (s.state === "up" && !daemon) daemon = await startDaemon();
    const node = await runSession("node", s);
    const rust = await runSession("rust", s);
    s.steps.forEach((step, i) => {
      const a = JSON.stringify(node.steps[i]);
      const b = JSON.stringify(rust.steps[i]);
      messages++;
      if (a === b) same++;
      else {
        const what = step.raw ?? step.notify ?? `${step.method} ${JSON.stringify(step.params?.name ?? "")}`;
        console.log(`DIFF  ${s.label} step ${i} ${what}`);
        results.push({ label: s.label, step: i, sent: step, node: node.steps[i], rust: rust.steps[i] });
      }
    });
    const stderrSame = node.stderr === rust.stderr;
    const codeSame = node.code === rust.code;
    if (!stderrSame || !codeSame) {
      console.log(`DIFF  ${s.label} ${stderrSame ? "" : "stderr "}${codeSame ? "" : `exit node=${node.code} rust=${rust.code}`}`);
      results.push({ label: s.label, stderr: { node: node.stderr, rust: rust.stderr }, code: { node: node.code, rust: rust.code } });
    }
  }
} finally {
  if (daemon) {
    const exited = new Promise((r) => daemon.once("exit", r));
    daemon.kill("SIGTERM");
    await Promise.race([exited, new Promise((r) => setTimeout(r, 20_000))]);
  }
}
fs.writeFileSync(path.join(OUT, "results.json"), `${JSON.stringify(results, null, 1)}\n`);
console.log(`\n${same} of ${messages} replayed messages byte-equal over ${sessions.length} sessions; differences in ${path.join(OUT, "results.json")}`);
process.exit(same === messages ? 0 : 1);
