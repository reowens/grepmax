#!/usr/bin/env node
// R6-4c acceptance: each read command through Node's CLI (dist/bin.js, built
// from the pinned checkout) and through the Rust binary called as `gmax`, compared
// byte for byte on stdout, stderr and the exit code.
//
//   node crates/gmaxd/check/cli/read/read.mjs --reference <checkout> --payload <platform-root> --rust <gmaxd> --out <dir> [--commands a,b] [--only <substring>] [--live <project root>]
//
// Scratch phases (a copy of /tmp/gmax-ipc-contract, as differ.mjs makes it):
//   down    no daemon, autostart off so nothing starts one
//   autostart  no daemon, autostart on: in-process search starts one through
//           launchWatcher, which the harness stops after each side
//   up      the Rust daemon (`gmaxd serve`) on the scratch home
//   bypass  the daemon up and GMAX_NO_DAEMON=1
//   mlx:<mode>  no daemon, GMAX_NO_DAEMON=1 and embedMode gpu against the
//           MLX sidecar stub (check/cli/mlx-stub.mjs) in that mode; the
//           requests each side sent the stub are compared too
// `--live <project root>` adds read-only cases against the live daemon on the
// real home for that registered project; it refuses to run unless the
// daemon answers ready, so no case can fall back to opening the live store.
// Node runs each live case twice: a case where Node differs from itself is
// reported as unstable rather than compared.
import { spawn, spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as net from "node:net";
import * as path from "node:path";

import { comparison, copyStore, nodeIsolationFlag, requireReferenceLoaded, settleFixture, stopDaemon } from "../inputs.mjs";
const { args, OUT, FIXTURE, RUST, ORT_LIB, VERSION, NODE_ENTRY, sideEnv, plan, finish } =
  comparison("read", import.meta.url);
const GMAX = path.resolve(new URL("../../../../..", import.meta.url).pathname);
const LIVE_ROOT = args.live ? path.resolve(args.live) : "";
const REAL_HOME = process.env.HOME;

const home = path.join(OUT, "home");
const data = path.join(OUT, "data");
const neutral = path.join(OUT, "neutral");
const bin = path.join(OUT, "bin");
for (const d of [home, path.join(home, ".gmax"), neutral, bin]) fs.mkdirSync(d, { recursive: true });
copyStore(data);
for (const f of ["daemon.sock", "daemon.pid", "daemon.lock", "LOCK"]) fs.rmSync(path.join(data, f), { force: true });
// Node's ensureSetup creates and downloads these on its first run; linked,
// neither side prints that one-time setup.
for (const d of ["models", "grammars"]) fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", d), path.join(home, ".gmax", d));
fs.symlinkSync(RUST, path.join(bin, "gmax"));
const repo = path.join(FIXTURE, "repo");
// Record any attempted GMAX_NODE handoff. All native read cases reject one.
const nodeCalls = path.join(OUT, "node-calls.log");
fs.writeFileSync(
  path.join(bin, "node-logged"),
  `#!/bin/sh\nprintf '%s\\n' "$*" >> '${nodeCalls.replaceAll("'", "'\\''")}'\nexec '${process.execPath.replaceAll("'", "'\\''")}' "$@"\n`,
  { mode: 0o755 },
);

const baseEnv = { PATH: "/usr/bin:/bin", LANG: "C.UTF-8", TZ: "UTC" };
const env = {
  ...baseEnv,
  HOME: home,
  GMAX_HOME: data,
  GMAX_EMBED_MODE: "cpu",
  GMAX_WORKER_THREADS: "1",
  GMAX_LLM_MODEL: path.join(OUT, "no-model.gguf"),
  GMAX_LLM_BINARY: path.join(OUT, "no-llama-server"),
  GMAX_LLM_PORT: "9",
  GMAX_BOUNDED_FIRST_DELAY_MS: "3600000",

};

// `log` reads git history, and the fixture repo has none. A scratch history
// over the fixture's file names, dated years back so `%ar` holds still; a
// case with `env: gitEnv` points git at it, the fixture repo as work tree.
const gitWork = path.join(OUT, "git-history");
const gitEnv = { GIT_DIR: path.join(gitWork, ".git") };
{
  const git = (argv, extra = {}) => {
    const r = spawnSync("git", ["-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main", ...argv], {
      cwd: gitWork,
      env: { ...baseEnv, HOME: home, GIT_CONFIG_NOSYSTEM: "1", ...extra },
      encoding: "utf8",
    });
    if (r.status !== 0) throw new Error(`git ${argv.join(" ")}: ${r.stderr}`);
  };
  const write = (rel, text) => {
    fs.mkdirSync(path.dirname(path.join(gitWork, rel)), { recursive: true });
    fs.writeFileSync(path.join(gitWork, rel), text);
  };
  const commit = (date, name, subject) => {
    const who = { GIT_AUTHOR_NAME: name, GIT_AUTHOR_EMAIL: "a@example.com", GIT_COMMITTER_NAME: name, GIT_COMMITTER_EMAIL: "a@example.com" };
    git(["add", "-A"]);
    git(["commit", "-q", "-m", subject], { ...who, GIT_AUTHOR_DATE: date, GIT_COMMITTER_DATE: date });
  };
  fs.mkdirSync(gitWork, { recursive: true });
  git(["init", "-q"]);
  write("src/old-math.ts", "export function add(a, b) {\n  return a + b;\n}\n");
  write("README.md", "# repo\n");
  commit("2019-03-01T10:00:00Z", "Ada Lovelace", "Add math helpers");
  write("src/format.ts", "export function formatResult() {}\n");
  write("src/app.ts", "export function runApp() {}\n");
  commit("2019-06-01T10:00:00Z", "Ada Lovelace", "Add format and app");
  git(["tag", "v1"]);
  fs.rmSync(path.join(gitWork, "src/old-math.ts"));
  write("src/math.ts", "export function add(a, b) {\n  return a + b;\n}\nexport function multiply() {}\n");
  commit("2020-01-15T10:00:00Z", "Bö Tester", "Rename\tmath module");
  fs.writeFileSync(path.join(gitWork, "src/logo.png"), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0, 0, 0, 1, 0, 2]));
  write("tests/math.test.ts", "test('add', () => {});\n");
  commit("2021-05-01T10:00:00Z", "Bö Tester", "Add logo and tests");
  write("src/math.ts", "export function add(a, b) {\n  return a + b;\n}\nexport function multiply() {}\nexport class Calculator {}\n");
  write("src/format.ts", "export function formatResult(label) {}\n");
  write("src/app.ts", "export function runApp() {}\nexport function computeTotal() {}\n");
  commit("2022-02-02T10:00:00Z", "Ada Lovelace", "Grow Calculator");
  write("docs/guide.md", "# Guide\n");
  commit("2023-08-08T10:00:00Z", "Carol", "Docs");
}

// --- Cases ------------------------------------------------------------------

const commands = args.commands === undefined ? null : new Set(args.commands.split(","));
// Each entry: argv after `gmax`. Run from the fixture repo unless `cwd` says.
const searchCases = [
  ["search", "add two numbers"],
  ["add two numbers"],
  ["search", "add two numbers", "--agent"],
  ["search", "multiply", "-m", "3", "--agent"],
  ["search", "calculator total", "--scores"],
  ["search", "calculator total", "--compact"],
  ["search", "calculator total", "--compact", "--plain"],
  ["search", "format result", "-c"],
  ["search", "format result", "--per-file", "1"],
  ["search", "format result", "--per-file", "0"],
  ["search", "format result", "--per-file", "x"],
  ["search", "computeTotal", "--symbol"],
  ["search", "computeTotal", "--symbol", "--agent"],
  ["search", "multiply", "--imports"],
  ["search", "multiply", "--imports", "--agent"],
  ["search", "multiply", "--explain", "--plain"],
  ["search", "multiply", "--explain", "--agent"],
  ["search", "multiply", "--context-for-llm"],
  ["search", "multiply", "--context-for-llm", "--budget", "40"],
  ["search", "math", "--skeleton"],
  ["search", "math", "--min-score", "0.9"],
  ["search", "math", "--min-score", "2"],
  ["search", "math", "--min-score", "2", "--agent"],
  ["search", "math", "--name", "^add$"],
  ["search", "math", "--name", "("],
  ["search", "math", "--lang", "py"],
  ["search", "math", "--role", "DEFINITION", "--agent"],
  ["search", "math", "--file", "math.ts", "--agent"],
  ["search", "math", "src"],
  ["search", "math", "src", "--agent"],
  ["search", "math", "--in", "src", "--in", "tests", "--agent"],
  ["search", "math", "--in", "src,tests", "--exclude", "tests", "--agent"],
  ["search", "math", "src", "--in", "tests"],
  ["search", "math", "--in", "../outside"],
  ["search", "math", "--seed-file", "src/math.ts", "--agent"],
  ["search", "math", "--seed-symbol", "add,multiply", "--agent"],
  ["search", "history guide", "--history", "--agent"],
  ["search", "math", "--all-projects", "--agent"],
  ["search", "math", "--all-projects"],
  ["search", "math", "--projects", "repo,scratch", "--plain"],
  ["search", "math", "--projects", "nope"],
  ["search", "math", "--all-projects", "--exclude-projects", "scratch,nope", "--agent"],
  ["search", "math", "--all-projects", "--skeleton"],
  ["search", "math", "--all-projects", "--root", "repo"],
  ["search", "math", "--root", "nope"],
  ["search", "zzqx unmatched words", "--agent"],
  ["search", "math", "-C", "2", "--agent"],
  ["search", "math", "--projects", "repo,nope", "--agent"],
  { cwd: "repo", argv: ["search", "math", "-m", "x", "--agent"], noNode: true },
  { cwd: "repo", argv: ["search", "math", "-m", "x"], noNode: true },
  // --dry-run skips the daemon: an indexed project is searched, one with no
  // rows (scratch) gets a dry-run sync, which writes nothing.
  { cwd: "repo", argv: ["search", "math", "--dry-run", "--agent"], noNode: true },
  { cwd: "repo", argv: ["search", "math", "--sync", "--dry-run", "--agent"], noNode: true },
  { cwd: "repo", argv: ["search", "math", "--root", "scratch", "--dry-run"], noNode: true },
  ["search", "math", "-m", "1"],
  ["search", "math", "--min-score", "abc", "--agent"],
  ["search", "math", "--name", "(?<=a)dd", "--agent"],
  // Name patterns fancy-regex cannot say, run on js_regex's backtracking matcher.
  ...["(?<=a+)dd", "^(?:(a)|d)+\\1$", "(?<=\\1(d))d", "(?-i:a)(d)\\1", "a{2147483647}"].map((p) => ({
    cwd: "repo",
    argv: ["search", "math", "--name", p, "--agent"],
    noNode: true,
  })),
  ["search", "computeTotal", "--symbol", "--plain"],
  ["search", "multiply", "--imports", "--plain"],
  ["search", "multiply", "--context-for-llm", "--budget", "0"],
  ["search", "math", "--exclude", "tests"],
  ["search", "math", "--skeleton", "-m", "1"],
  ["search", "math", "--per-file", "2", "--agent"],
  { cwd: "neutral", argv: ["search", "math"] },
  { cwd: "neutral", argv: ["search", "math", "--root", repo, "--compact"] },
];
const peekCases = [
  ["peek", "add"], ["peek", "add", "--agent"], ["peek", "multiply"], ["peek", "multiply", "--agent"],
  ["peek", "Calculator"], ["peek", "Calculator", "--agent"], ["peek", "computeTotal", "-d", "2"],
  ["peek", "add", "-d", "3", "--agent"], ["peek", "add", "--no-tests"], ["peek", "add", "--no-tests", "--agent"],
  ["peek", "nope"], ["peek", "nope", "--agent"], ["peek", "add", "--in", "src", "--agent"],
  ["peek", "add", "--exclude", "tests", "--agent"], ["peek", "add", "--in", "../x"],
  ["peek", "add", "--root", "scratch"], ["peek", "add", "--root", "nope"],
  ["peek", "formatResult", "-d", "x", "--agent"],
  { cwd: "neutral", argv: ["peek", "add"] },
  { cwd: "neutral", argv: ["peek", "add", "--root", repo, "--agent"] },
];
const traceCases = [
  ["trace", "add"], ["trace", "add", "--agent"], ["trace", "multiply", "-d", "2"], ["trace", "multiply", "-d", "3", "--agent"],
  ["trace", "computeTotal"], ["trace", "computeTotal", "--agent"], ["trace", "nope"], ["trace", "nope", "--agent"],
  ["trace", "add", "--in", "src", "--agent"], ["trace", "add", "--exclude", "tests"], ["trace", "add", "--root", "nope"],
  ["trace", "Calculator", "--agent"], ["trace", "runApp"],
  ["trace", "add", "--inbound"], ["trace", "add", "--inbound", "--agent"], ["trace", "add", "--inbound", "--no-snippets"],
  ["trace", "add", "--inbound", "--no-snippets", "--agent"], ["trace", "multiply", "--inbound", "-d", "2"],
  ["trace", "multiply", "--inbound", "-d", "3", "--agent"], ["trace", "add", "--inbound", "--limit", "1"],
  ["trace", "add", "--inbound", "--limit", "1", "--agent"], ["trace", "add", "--inbound", "--limit", "x", "--agent"],
  ["trace", "add", "--inbound", "--limit", "0"], ["trace", "add", "--inbound", "--limit", "99", "--agent"],
  ["trace", "nope", "--inbound"], ["trace", "nope", "--inbound", "--agent"], ["trace", "Calculator", "--inbound"],
  ["trace", "add", "--raw", "--agent"], ["trace", "multiply", "-d", "3", "--raw", "--agent"], ["trace", "add", "--raw"],
  ["trace", "add", "-d", "x"], ["trace", "add", "-d", "x", "--agent"], ["trace", "add", "-d", "0", "--agent"],
  ["trace", "add", "-d", "9", "--agent"], ["trace", "add", "--in", "../x"], ["trace", "add", "--in", "../x", "--agent"],
  ["trace", "add", "--root", "scratch", "--agent"], ["trace", "formatResult", "--agent"], ["trace", "formatResult"],
  { cwd: "neutral", argv: ["trace", "add", "--root", repo, "--agent"] },
  { cwd: "neutral", argv: ["trace", "add", "--root", repo, "--inbound"] },
  ["trace", "add", "--in", "src", "--in", "tests", "--agent"], ["trace", "add", "--in", "src", "--exclude", "tests", "--inbound"],
];
const impactCases = [
  ["impact", "add"], ["impact", "add", "--agent"], ["impact", "multiply", "-d", "2"], ["impact", "multiply", "-d", "2", "--agent"],
  ["impact", "src/math.ts"], ["impact", "src/math.ts", "--agent"], ["impact", "nope"], ["impact", "nope", "--agent"],
  ["impact", "add", "--in", "src"], ["impact", "add", "--exclude", "tests", "--agent"], ["impact", "add", "--root", "nope"],
  ["impact", "formatResult"], ["impact", "Calculator", "--agent"],
  ["impact", "add", "--no-tests"], ["impact", "add", "--no-tests", "--agent"], ["impact", "src/math.ts", "--no-tests"],
  ["impact", "src/math.ts", "--no-tests", "--agent"], ["impact", "add", "--rollup"], ["impact", "add", "--rollup", "--agent"],
  ["impact", "add", "--rollup", "--no-tests", "--agent"], ["impact", "src/math.ts", "--flat"], ["impact", "src/math.ts", "--rollup", "--agent"],
  ["impact", "src/math.ts", "--rollup", "--flat", "--agent"], ["impact", "src/math.ts", "--top", "1"], ["impact", "src/math.ts", "--top", "x"],
  ["impact", "src/math.ts", "--top", "0", "--agent", "--rollup"], ["impact", "src/math.ts", "--top", "500"], ["impact", "./src/../src/math.ts"],
  ["impact", "/tmp/gmax-ipc-contract/repo/src/math.ts", "--agent"], ["impact", "src/nope.ts"], ["impact", "src/nope.ts", "--agent"],
  ["impact", "add", "-d", "x"], ["impact", "add", "-d", "0", "--agent"], ["impact", "add", "-d", "9", "--agent"],
  ["impact", "add", "--in", "../x"], ["impact", "add", "--root", "scratch", "--agent"], ["impact", "computeTotal", "-d", "3"],
  ["impact", "multiply", "--in", "tests", "--agent"], ["impact", "README.md"],
  { cwd: "neutral", argv: ["impact", "add", "--root", repo, "--agent"] },
  { cwd: "neutral", argv: ["impact", "src/math.ts", "--root", repo] },
  ["impact", "add", "--in", "src", "--in", "tests", "--agent"], ["impact", "add", "--in", "src", "--exclude", "tests"],
  ["impact", "src/math.ts", "--in", "tests"], ["impact", "add", "--in", "src", "--rollup", "--agent"],
];
const deadCases = [
  ["dead", "add"], ["dead", "add", "--agent"], ["dead", "multiply"], ["dead", "multiply", "--agent"],
  ["dead", "computeTotal"], ["dead", "computeTotal", "--agent"], ["dead", "formatResult"], ["dead", "formatResult", "--agent"],
  ["dead", "runApp"], ["dead", "runApp", "--agent"], ["dead", "Calculator", "--agent"],
  ["dead", "nope"], ["dead", "nope", "--agent"], ["dead", "add", "--in", "src", "--agent"], ["dead", "add", "--in", "tests"],
  ["dead", "add", "--exclude", "tests", "--agent"], ["dead", "add", "--in", "../x"], ["dead", "add", "--root", "scratch"],
  ["dead", "add", "--root", "nope"], ["dead"],
  { cwd: "neutral", argv: ["dead", "add"] },
  { cwd: "neutral", argv: ["dead", "add", "--root", repo, "--agent"] },
];
const auditCases = [
  ["audit"], ["audit", "--agent"], ["audit", "--top", "2"], ["audit", "--top", "2", "--agent"], ["audit", "--top", "0", "--agent"],
  ["audit", "--top", "x", "--agent"], ["audit", "--top", "-3", "--agent"], ["audit", "--top", "1000", "--agent"],
  ["audit", "--in", "src"], ["audit", "--in", "src", "--agent"], ["audit", "--exclude", "tests", "--agent"],
  ["audit", "--in", "nothing-here"], ["audit", "--in", "nothing-here", "--agent"], ["audit", "--in", "../x"],
  ["audit", "--root", "scratch"], ["audit", "--root", "scratch", "--agent"], ["audit", "--root", "nope"],
  { cwd: "neutral", argv: ["audit"] },
  { cwd: "neutral", argv: ["audit", "--root", repo, "--agent"] },
];
const extractCases = [
  ["extract", "add"], ["extract", "add", "--agent"], ["extract", "Calculator"], ["extract", "Calculator", "--agent"],
  ["extract", "multiply", "--imports"], ["extract", "multiply", "--imports", "--agent"], ["extract", "runApp", "--imports"],
  ["extract", "runApp", "--imports", "--agent"], ["extract", "add", "--no-tests"], ["extract", "add", "--no-tests", "--agent"],
  ["extract", "mean"], ["extract", "mean", "--agent", "--imports"], ["extract", "greet"], ["extract", "greet", "--agent"],
  ["extract", "nope"], ["extract", "nope", "--agent"], ["extract", "add", "--in", "src", "--agent"],
  ["extract", "add", "--in", "tests"], ["extract", "add", "--in", "tests", "--agent"], ["extract", "add", "--exclude", "src", "--agent"],
  ["extract", "add", "--exclude", "tests"], ["extract", "add", "--in", "src", "--in", "py"], ["extract", "add", "--in", "../x"],
  ["extract", "add", "--in", "../x", "--agent"], ["extract", "add", "--root", "scratch"], ["extract", "add", "--root", "nope"],
  ["extract", "formatResult", "--agent"], ["extract", "unusedHelper"],
  { cwd: "neutral", argv: ["extract", "add"] },
  { cwd: "neutral", argv: ["extract", "add", "--root", repo, "--agent"] },
];
const similarCases = [
  ["similar", "add"], ["similar", "add", "--agent"], ["similar", "multiply", "-m", "2"], ["similar", "multiply", "-m", "2", "--agent"],
  ["similar", "add", "-m", "x"], ["similar", "nope", "-m", "x"], ["similar", "add", "-m", "0", "--agent"], ["similar", "add", "-m", "99", "--agent"],
  ["similar", "add", "--threshold", "0.5", "--agent"], ["similar", "add", "--threshold", "x", "--agent"], ["similar", "add", "--threshold", "2"],
  ["similar", "src/math.ts"], ["similar", "src/math.ts", "--agent"], ["similar", "math.ts"], ["similar", "math.ts", "--agent"],
  ["similar", "../outside.ts"], ["similar", "nope"], ["similar", "nope", "--agent"],
  ["similar", "add", "--in", "src", "--agent"], ["similar", "add", "--exclude", "tests", "--agent"], ["similar", "add", "--in", "../x"],
  ["similar", "add", "--root", "scratch"], ["similar", "add", "--root", "nope"], ["similar", "Calculator"],
  { cwd: "neutral", argv: ["similar", "add"] },
  { cwd: "neutral", argv: ["similar", "add", "--root", repo, "--agent"] },
];
const surprisesCases = [
  ["surprises"], ["surprises", "--agent"], ["surprises", "--experimental"], ["surprises", "--experimental", "--agent"],
  ["surprises", "--experimental", "--top", "1"], ["surprises", "--experimental", "--top", "x", "--agent"],
  ["surprises", "--experimental", "--sample", "3", "--agent"], ["surprises", "--experimental", "--neighbors", "2", "--agent"],
  ["surprises", "--experimental", "--dir-depth", "1", "--agent"], ["surprises", "--experimental", "--min-sim", "0.2", "--agent"],
  ["surprises", "--experimental", "--min-sim", "-1", "--agent"], ["surprises", "--experimental", "--min-sim", "0.87", "--agent"],
  ["surprises", "--experimental", "--max-rows", "5", "--agent"],
  ["surprises", "--experimental", "--include-tests", "--include-generated", "--include-eval"],
  ["surprises", "--experimental", "--include-tests", "--agent"],
  ["surprises", "--experimental", "--in", "src", "--agent"], ["surprises", "--experimental", "--exclude", "tests", "--agent"],
  ["surprises", "--experimental", "--in", "../x"], ["surprises", "--experimental", "--root", "scratch"],
  ["surprises", "--experimental", "--root", "nope"],
  { cwd: "neutral", argv: ["surprises", "--experimental"] },
  { cwd: "neutral", argv: ["surprises", "--experimental", "--root", repo, "--agent"] },
];
const skeletonCases = [
  ["skeleton", "src/math.ts"], ["skeleton", "src/math.ts", "--agent"], ["skeleton", "src/math.ts", "--json"],
  ["skeleton", "src/math.ts", "--no-summary"], ["skeleton", "py/stats.py"], ["skeleton", "swift/Greeter.swift", "--json"],
  ["skeleton", "README.md"], ["skeleton", "docs/guide.md", "--json"], ["skeleton", "docs/guide.md", "--agent"],
  ["skeleton", "src/nope.ts"], ["skeleton", "../x.ts"], ["skeleton", "src"], ["skeleton", "."],
  ["skeleton", "Calculator"], ["skeleton", "add", "--agent"], ["skeleton", "add", "--json"], ["skeleton", "greet"],
  ["skeleton", "nope"], ["skeleton", "nope", "--json"],
  ["skeleton", "src/math.ts,src/app.ts"], ["skeleton", "src/math.ts, nope.ts", "--json"], ["skeleton", "src/math.ts,../x.ts"],
  ["skeleton", "README.md,py/stats.py", "--agent"],
  ["skeleton", "math helpers"], ["skeleton", "math helpers", "--agent"], ["skeleton", "math helpers", "-l", "1", "--json"],
  ["skeleton", "math helpers", "-l", "x"], ["skeleton", "format a result", "-l", "20", "--agent"],
  { cwd: "neutral", argv: ["skeleton", "src/math.ts"] },
  { cwd: "neutral", argv: ["skeleton", `${repo}/src/math.ts`] },
  { cwd: "neutral", argv: ["skeleton", "add"] },
];
const symbolsCases = [
  ["symbols"], ["symbols", "--agent"], ["symbols", "add"], ["symbols", "add", "--agent"], ["symbols", "Calc", "-l", "1"],
  ["symbols", "-l", "2"], ["symbols", "-l", "2", "--agent"], ["symbols", "-l", "x", "--agent"], ["symbols", "-l", "0"],
  ["symbols", "-l", "-4", "--agent"], ["symbols", "-p", "src"], ["symbols", "-p", "src", "--agent"], ["symbols", "-p", "src/"],
  ["symbols", "-p", "py", "--agent"], ["symbols", "-p", "../x"], ["symbols", "-p", "../x", "--agent"], ["symbols", "-p", "/tmp"],
  ["symbols", "nope"], ["symbols", "nope", "--agent"], ["symbols", "--root", "nope"], ["symbols", "--root", "scratch"],
  { cwd: "neutral", argv: ["symbols"] },
  { cwd: "neutral", argv: ["symbols", "--root", repo, "--agent"] },
  { cwd: "neutral", argv: ["symbols", "add", "--root", repo, "-p", "src"] },
];
const withGit = (argv, cwd = "repo") => ({ cwd, argv, env: gitEnv });
const logCases = [
  ...[
    ["log", "src/math.ts"], ["log", "src/math.ts", "--agent"], ["log", "src/math.ts", "--no-follow"], ["log", "src/math.ts", "--no-follow", "--agent"],
    ["log", "src"], ["log", "src", "--agent"], ["log", "."], ["log", "./src/../src/format.ts", "--agent"], ["log", `${repo}/src/app.ts`],
    ["log", "README.md", "-l", "1"], ["log", "src", "-l", "2", "--agent"], ["log", "src", "-l", "x"], ["log", "src", "-l", "0", "--agent"],
    ["log", "src", "-l", "-3"], ["log", "src", "-l", "999", "--agent"], ["log", "src", "-l", ""],
    ["log", "src", "--since", "2021-01-01"], ["log", "src", "--since", "2021-01-01", "--agent"], ["log", "src", "--since", "2 weeks ago"],
    ["log", "src", "--since", "2 weeks ago", "--agent"], ["log", "src", "--since", ""], ["log", "src", "--author", "Ada"],
    ["log", "src", "--author", "Bö", "--agent"], ["log", "src", "--author", "nobody"], ["log", "src", "--from", "v1"],
    ["log", "src", "--from", "v1", "--agent"], ["log", "src", "--from", "nope"], ["log", "src", "--from", "nope", "--agent"],
    ["log", "src", "--from", "v1", "--author", "Ada", "--since", "2020-01-01", "-l", "1"],
    ["log", "add"], ["log", "add", "--agent"], ["log", "Calculator", "-l", "1"], ["log", "formatResult", "--agent"],
    ["log", "multiply", "--from", "v1", "--agent"], ["log", "add", "--since", "2 weeks ago"], ["log", "add", "--since", "2 weeks ago", "--agent"],
    ["log", "add", "--in", "src"], ["log", "add", "--in", "py", "--agent"], ["log", "add", "--in", "py"], ["log", "add", "--exclude", "src"],
    ["log", "add", "--in", "src", "--in", "tests", "--agent"], ["log", "add", "--in", "../x"], ["log", "src", "--in", "../x", "--agent"],
    ["log", "nope"], ["log", "nope", "--agent"], ["log", "src/nope.ts"], ["log", "add", "--root", "nope"], ["log", "src/math.ts", "--root", "scratch"],
    ["log", "add", "--root", "scratch", "--agent"],
    ["log", "src", "--limit", "2", "--agent"], ["log", "src", "--limit=2"], ["log", "src", "--since=2021-01-01", "--author=Ada"],
  ].map((argv) => withGit(argv)),
  withGit(["log", "src/math.ts", "--root", repo], "neutral"), withGit(["log", "add", "--root", repo, "--agent"], "neutral"),
  withGit(["log", "src/math.ts"], "neutral"),
  // No history: git refuses on stderr and log finds no commits.
  ["log", "./src/math.ts"], ["log", "./src/math.ts", "--agent"], ["log", "multiply"], ["log", "multiply", "--agent"],
];
const testCases = [
  ["test", "add"], ["test", "add", "--agent"], ["test", "multiply", "-d", "2"], ["test", "multiply", "-d", "3", "--agent"],
  ["test", "src/math.ts"], ["test", "src/math.ts", "--agent"], ["test", "src/format.ts"], ["test", "nope"], ["test", "nope", "--agent"],
  ["test", "src/nope.ts"], ["test", "README.md"], ["test", "README.md", "--agent"], ["test", "runApp"], ["test", "runApp", "--agent"],
  ["test", "formatResult"], ["test", "Calculator", "--agent"], ["test", "computeTotal", "-d", "3"], ["test", "add", "-d", "x"],
  ["test", "add", "-d", "x", "--agent"], ["test", "add", "-d", "0", "--agent"], ["test", "add", "-d", "9", "--agent"], ["test", "add", "-d", ""],
  ["test", "add", "--in", "src"], ["test", "add", "--in", "tests", "--agent"], ["test", "add", "--in", "src", "--in", "tests"],
  ["test", "add", "--exclude", "tests"], ["test", "add", "--exclude", "tests", "--agent"], ["test", "add", "--in", "../x"],
  ["test", "add", "--in", "../x", "--agent"], ["test", "add", "--root", "nope"], ["test", "add", "--root", "scratch", "--agent"],
  ["test", "./src/../src/math.ts"], ["test", "/tmp/gmax-ipc-contract/repo/src/math.ts", "--agent"], ["test", "mean"], ["test", "greet", "--agent"],
  { cwd: "neutral", argv: ["test", "add", "--root", repo, "--agent"] },
  ["test", "multiply", "--depth", "2"], ["test", "multiply", "--depth=3", "--agent"], ["test"], ["test", "a", "b"], ["test", "add", "--bogus"],
  ["test", "add", "-d"], ["test", "--help"], ["log"], ["log", "a", "b"], ["log", "src", "--bogus"], ["log", "src", "-l"], ["log", "--help"],
  { cwd: "neutral", argv: ["test", "src/math.ts", "--root", repo] },
  { cwd: "neutral", argv: ["test", "add"] },
];
const relatedCases = [
  ["related", "src/math.ts"], ["related", "src/math.ts", "--agent"], ["related", "src/app.ts"], ["related", "src/app.ts", "--agent"],
  ["related", "src/format.ts", "--agent"], ["related", "tests/math.test.ts"], ["related", "tests/math.test.ts", "--agent"],
  ["related", "py/stats.py"], ["related", "py/stats.py", "--agent"], ["related", "swift/Greeter.swift"],
  ["related", "swift/Greeter.swift", "--agent"], ["related", "README.md"], ["related", "README.md", "--agent"],
  ["related", "docs/guide.md"], ["related", "docs/guide.md", "--agent"],
  ["related", "src/nope.ts"], ["related", "src/nope.ts", "--agent"], ["related", "../x.ts"], ["related", "../x.ts", "--agent"],
  ["related", "src/math.ts", "-l", "1"], ["related", "src/math.ts", "-l", "1", "--agent"], ["related", "src/math.ts", "-l", "0"],
  ["related", "src/math.ts", "-l", "99", "--agent"], ["related", "src/math.ts", "-l", "x"], ["related", "src/math.ts", "-l", "x", "--agent"],
  ["related", "py/stats.py", "-l", "x", "--agent"], ["related", "docs/guide.md", "-l", "1", "--agent"],
  ["related", "src/math.ts", "--in", "src", "--agent"], ["related", "src/math.ts", "--in", "tests"], ["related", "src/math.ts", "--exclude", "tests", "--agent"],
  ["related", "src/math.ts", "--in", "src,tests", "--exclude", "tests"], ["related", "src/math.ts", "--in", "../outside"],
  ["related", "src/app.ts", "--in", "py", "--agent"], ["related", "src/math.ts", "--root", "nope"], ["related", "src/math.ts", "--root", "scratch"],
  ["related"], ["related", "src/math.ts", "--bogus"],
  { cwd: "neutral", argv: ["related", "src/math.ts"] },
  { cwd: "neutral", argv: ["related", "src/math.ts", "--root", repo, "--agent"] },
  { cwd: "neutral", argv: ["related", `${repo}/src/app.ts`, "--root", repo] },
];
const contextCases = [
  ["context", "add two numbers"], ["context", "add two numbers", "--agent"], ["context", "calculator total"],
  ["context", "format result", "--agent"], ["context", "greet someone"], ["context", "mean of values"],
  ["context", "calculator total", "--budget", "40"], ["context", "calculator total", "--budget", "200"],
  ["context", "calculator total", "--budget", "0"], ["context", "calculator total", "--budget", "1"],
  ["context", "calculator total", "--budget", "-5"], ["context", "calculator total", "--budget", "x"],
  ["context", "multiply", "-m", "1"], ["context", "multiply", "-m", "x"], ["context", "multiply", "-m", "0", "--agent"],
  ["context", "multiply", "--max-results", "2"], ["context", "zzqx unmatched words"],
  // A limit too long to be finite: parseInt gives Infinity, which the daemon
  // gets as null and the store refuses in-process.
  ["context", "multiply", "-m", "9".repeat(400)],
  ["context", "math", "--root", "scratch"], ["context", "math", "--root", "nope"],
  ["context", "."], ["context", "src"], ["context", "tests", "--agent"], ["context", "src/math.ts"], ["context", "src/math.ts", "--agent"],
  ["context", "src/app.ts", "--budget", "50"], ["context", "src/math.ts", "--budget", "1"], ["context", "src/math.ts", "--budget", "-5"],
  ["context", "src", "--budget", "10"], ["context", "README.md"], ["context", "docs/guide.md"], ["context", "py/stats.py"],
  ["context", "swift/Greeter.swift"], ["context", "src/nope.ts"], ["context", ".."], ["context", "/tmp"], ["context", "../repo/src"],
  ["context"], ["context", "math", "--bogus"],
  { cwd: "neutral", argv: ["context", "src/math.ts"] },
  { cwd: "neutral", argv: ["context", "src/math.ts", "--root", repo] },
  { cwd: "neutral", argv: ["context", `${repo}/src`, "--root", repo] },
  { cwd: "neutral", argv: ["context", "add two numbers", "--root", repo] },
];
// Cases that write the store or the registry (a sync, first-run indexing).
// Each side starts from its own copy of the fixture data at the same path
// (`fresh`; "no-table" also removes the table), and the copy is restored
// after, in the down and bypass phases with no daemon running; `up` cases
// also run against the daemon.
const freshCases = [
  { argv: ["search", "math", "--root", "scratch", "--agent"], up: true },
  { argv: ["search", "math", "--root", "scratch"] },
  { argv: ["search", "math", "--sync", "--agent"] },
  { argv: ["search", "math", "--sync", "--exclude-projects", "scratch", "--agent"] },
  { argv: ["search", "math", "--agent"], fresh: "no-table" },
  { argv: ["search", "math", "--dry-run", "--agent"], fresh: "no-table" },
  { argv: ["skeleton", "src/math.ts", "--sync"], up: true },
  { argv: ["skeleton", "math helpers", "--sync", "--agent"], up: true },
  { cwd: "neutral", argv: ["skeleton", "src/math.ts", "--sync"] },
  { argv: ["skeleton", "math helpers", "--agent"], fresh: "no-table" },
  { argv: ["context", "add two numbers", "--agent"], fresh: "no-table" },
  { argv: ["context", "multiply", "-m", "9".repeat(400)], fresh: "no-table" },
].map((c) => ({ cwd: "repo", fresh: "copy", noNode: true, ...c }));
const ALL = { search: searchCases, peek: peekCases, trace: traceCases, impact: impactCases, dead: deadCases, audit: auditCases, similar: similarCases, surprises: surprisesCases, extract: extractCases, skeleton: skeletonCases, symbols: symbolsCases, log: logCases, test: testCases, related: relatedCases, context: contextCases };
if (commands && [...commands].some(command => !Object.hasOwn(ALL, command)))
  throw new Error("Unknown --commands selection");
const scratchCases = Object.entries(ALL).flatMap(([command, cases]) =>
  cases.map(c => ({ command, ...(Array.isArray(c) ? { cwd: "repo", argv: c } : c) })));
// The no-daemon search with autostart on. Each run may start a daemon or a
// per-project watcher, so the set is kept small.
const autostartCases = [
  ["search", "add two numbers"],
  ["search", "add two numbers", "--agent"],
  ["search", "multiply", "-m", "3", "--agent"],
  ["search", "calculator total", "--compact"],
].map((argv) => ({ cwd: "repo", argv }));

// Read-only cases on the live daemon. Kept to the daemon-answered paths.
const liveCases = [
  ["search", "where does the api load env config", "--root", LIVE_ROOT, "--agent"],
  ["search", "where does the api load env config", "--root", LIVE_ROOT, "--plain"],
  ["search", "graphql permission check", "--root", LIVE_ROOT, "--compact", "-m", "8"],
  ["search", "graphql permission check", "--root", LIVE_ROOT, "--agent", "--in", "packages/api"],
  ["search", "graphql permission check", "--root", LIVE_ROOT, "--agent", "--explain", "-m", "4"],
  ["search", "createDb opens a dev database", "--root", LIVE_ROOT, "--symbol", "--agent"],
  ["search", "createDb opens a dev database", "--root", LIVE_ROOT, "--context-for-llm", "--budget", "600"],
  ["search", "createDb opens a dev database", "--root", LIVE_ROOT, "--skeleton", "-m", "2"],
  ["peek", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["peek", "createDb", "--root", LIVE_ROOT],
  ["trace", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["trace", "createDb", "--root", LIVE_ROOT],
  ["trace", "createDb", "--root", LIVE_ROOT, "--inbound", "--agent"],
  ["trace", "createDb", "--root", LIVE_ROOT, "--inbound"],
  ["trace", "createDb", "--root", LIVE_ROOT, "--raw", "--agent", "-d", "2"],
  ["impact", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["impact", "createDb", "--root", LIVE_ROOT],
  ["impact", "createDb", "--root", LIVE_ROOT, "--rollup", "--agent"],
  ["impact", "packages/api/src/lib/config/acs.ts", "--root", LIVE_ROOT],
  ["impact", "createDb", "--root", LIVE_ROOT, "--no-tests"],
  ["dead", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["dead", "createDb", "--root", LIVE_ROOT],
  ["audit", "--root", LIVE_ROOT, "--agent", "--in", "packages/api/src/lib"],
  ["audit", "--root", LIVE_ROOT, "--in", "packages/api/src/lib", "--top", "5"],
  ["similar", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["similar", "createDb", "--root", LIVE_ROOT, "-m", "8"],
  ["surprises", "--experimental", "--root", LIVE_ROOT, "--agent", "--in", "packages", "--sample", "40", "--max-rows", "5000"],
  ["surprises", "--experimental", "--root", LIVE_ROOT, "--in", "packages", "--sample", "40", "--max-rows", "5000", "--top", "3"],
  ["extract", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["extract", "createDb", "--root", LIVE_ROOT],
  ["extract", "createDb", "--root", LIVE_ROOT, "--imports", "--no-tests"],
  ["extract", "createDb", "--root", LIVE_ROOT, "--agent", "--imports", "--in", "packages/api"],
  ["symbols", "--root", LIVE_ROOT, "--agent", "-l", "30"],
  ["symbols", "createDb", "--root", LIVE_ROOT],
  ["symbols", "--root", LIVE_ROOT, "-p", "packages/api/src/lib", "-l", "10"],
  ["symbols", "Db", "--root", LIVE_ROOT, "-p", "packages/db", "--agent"],
];

// The in-process query and sync paths with embedMode gpu, per stub mode
// (`down` is a port nothing listens on). `slow` waits out the client's 10 s
// deadline, so it gets 1 case.
const mlxModes = ["up", "down", "error500", "error409", "bad-vectors", "wrong-model"];
const mlxQueries = [
  ["search", "add two numbers", "--agent"],
  ["search", "calculator total", "--compact"],
  ["context", "add two numbers", "--agent"],
  ["skeleton", "math helpers", "--agent"],
];
const mlxCases = [
  ...mlxModes.flatMap((mode) => mlxQueries.map((argv) => ({ cwd: "repo", argv, mlx: mode }))),
  { cwd: "repo", argv: ["search", "add two numbers", "--agent"], mlx: "slow" },
  ...["up", "down", "error500", "error409", "bad-vectors"].map((mode) => ({ cwd: "repo", argv: ["search", "math", "--agent"], mlx: mode, fresh: "no-table" })),
  { cwd: "repo", argv: ["search", "math", "--root", "scratch", "--agent"], mlx: "up", fresh: "copy" },
  { cwd: "repo", argv: ["search", "math", "--sync", "--agent"], mlx: "down", fresh: "copy" },
].map((c) => ({ noNode: true, ...c }));
// The in-process query and sync paths on the standard and gemma2 tiers. The
// tier home's models folder links the fixture's models and, under the
// standard tier's dense model id, the small model's folder (`fake`), so both
// sides run the standard path on the same weights with no download; `none`
// has no standard model. MLX cases use a stub answering the tier's model.
const tierQueries = [
  ["search", "add two numbers", "--agent"],
  ["context", "add two numbers", "--agent"],
  ["skeleton", "math helpers", "--agent"],
];
const tierSyncs = [
  ["search", "math", "--sync", "--agent"],
  ["skeleton", "math helpers", "--sync", "--agent"],
];
const tierCases = [
  ...tierQueries.map((argv) => ({ cwd: "repo", argv, tier: "standard", mode: "cpu", models: "fake" })),
  { cwd: "repo", argv: ["search", "math", "--agent"], tier: "standard", mode: "cpu", models: "fake", fresh: "no-table" },
  ...tierQueries.map((argv) => ({ cwd: "repo", argv, tier: "standard", mode: "cpu", models: "none" })),
  ...["up", "down"].flatMap((m) => tierQueries.map((argv) => ({ cwd: "repo", argv, tier: "standard", mode: "gpu", models: "fake", mlx: m }))),
  ...["up", "down"].flatMap((m) => tierQueries.map((argv) => ({ cwd: "repo", argv, tier: "gemma2", mode: "gpu", models: "fake", mlx: m }))),
  ...tierQueries.map((argv) => ({ cwd: "repo", argv, tier: "gemma2", mode: "cpu", models: "fake" })),
  // The in-process sync on the standard tier, which no longer hands off.
  // The fixture's projects are stamped small, so both sides refuse them
  // as stale before syncing; the admin cases "add index standard
  // bypassed" and "index standard bypassed" reach the sync itself.
  ...tierSyncs.map((argv) => ({ cwd: "repo", argv, tier: "standard", mode: "cpu", models: "fake", fresh: "copy" })),
  ...tierSyncs.map((argv) => ({ cwd: "repo", argv, tier: "standard", mode: "cpu", models: "fake", fresh: "no-table" })),
  ...["up", "down"].map((m) => ({ cwd: "repo", argv: tierSyncs[0], tier: "standard", mode: "gpu", models: "fake", mlx: m, fresh: "no-table" })),
  // A sync on the gemma2 tier no longer refuses. The fixture's projects
  // are stamped small, so both sides refuse them as stale before
  // syncing; the admin cases "... gemma2 tier no daemon" reach the sync.
  ...tierSyncs.map((argv) => ({ cwd: "repo", argv, tier: "gemma2", mode: "gpu", models: "fake", mlx: "up", fresh: "no-table" })),
  { cwd: "repo", argv: tierSyncs[0], tier: "gemma2", mode: "cpu", models: "fake", fresh: "no-table" },
].map((c) => ({ noNode: true, uncaught: c.tier === "gemma2", ...c }));
// `context` and `skeleton` topics on a custom embedding generation (the
// small tier with another MLX model, so ONNX fallback is off): on cpu, and
// on gpu with the sidecar answering that model or down.
const CUSTOM_MLX = { model: "custom-org/custom-embed", dim: 384 };
const customCases = ["cpu", "up", "down"].flatMap((mode) =>
  [["context", "add two numbers", "--agent"], ["skeleton", "math helpers", "--agent"], ["search", "add two numbers", "--agent"]]
    .map((argv) => ({ cwd: "repo", argv, custom: mode, noNode: true })),
).concat(
  // A generation that does not resolve: building the pool throws.
  [["context", "add two numbers", "--agent"], ["skeleton", "math helpers", "--agent"]]
    .map((argv) => ({ cwd: "repo", argv, custom: "invalid", noNode: true })),
);
const tierLabel = (c) => `tier:${c.tier}/${c.mode}/${c.models}${c.mlx ? `/mlx-${c.mlx}` : ""}${c.fresh ? `/${c.fresh}` : ""}`;
function tierHome(models) {
  const h = path.join(OUT, `home-${models}`);
  if (fs.existsSync(h)) return h;
  const src = path.join(FIXTURE, "home", ".gmax", "models");
  const m = path.join(h, ".gmax", "models");
  fs.mkdirSync(path.join(m, "onnx-community"), { recursive: true });
  fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", "grammars"), path.join(h, ".gmax", "grammars"));
  fs.symlinkSync(path.join(src, "ryandono"), path.join(m, "ryandono"));
  const small = path.join(src, "onnx-community", "granite-embedding-small-english-r2-ONNX");
  fs.symlinkSync(small, path.join(m, "onnx-community", "granite-embedding-small-english-r2-ONNX"));
  if (models === "fake") fs.symlinkSync(small, path.join(m, "onnx-community", "granite-embedding-english-r2-ONNX"));
  return h;
}
const TIER_MLX = {
  standard: { model: "ibm-granite/granite-embedding-english-r2", dim: 768 },
  gemma2: { model: "mlx-community/embeddinggemma-2-bf16", dim: 768 },
};
const mlxDir = path.join(OUT, "mlx");
const mlxModeFile = path.join(mlxDir, "mode");
const mlxLog = path.join(mlxDir, "requests.log");
function startMlxStub(extra = []) {
  fs.mkdirSync(mlxDir, { recursive: true });
  const ready = path.join(mlxDir, "port");
  fs.rmSync(ready, { force: true });
  const child = spawn(process.execPath, [path.join(GMAX, "crates/gmaxd/check/cli/mlx-stub.mjs"), "--ready", ready, "--mode-file", mlxModeFile, "--log", mlxLog, ...extra], { stdio: "ignore" });
  for (const deadline = Date.now() + 10_000; !fs.existsSync(ready) && Date.now() < deadline; ) spawnSync("sleep", ["0.05"]);
  if (!fs.existsSync(ready)) {
    child.kill("SIGKILL");
    throw new Error("MLX stub failed to start");
  }
  return { child, port: fs.readFileSync(ready, "utf8").trim() };
}
const mlxConfig = path.join(data, "config.json");

// --- Running ----------------------------------------------------------------

// A fresh copy of the fixture's data for a case that writes it.
function resetData(variant) {
  fs.rmSync(data, { recursive: true, force: true });
  copyStore(data);
  for (const f of ["daemon.sock", "daemon.pid", "daemon.lock", "LOCK"]) fs.rmSync(path.join(data, f), { force: true });
  if (variant === "no-table") fs.rmSync(path.join(data, "lancedb", "chunks.lance"), { recursive: true, force: true });
}

function run(binary, c, runEnv) {
  const command = binary === "node" ? process.execPath : path.join(bin, "gmax");
  const argv = binary === "node" ? [nodeIsolationFlag, NODE_ENTRY, ...c.argv] : c.argv;
  const cwd = c.cwd === "repo" ? repo : c.cwd === "neutral" ? neutral : c.cwd;
  const caseEnv = { ...runEnv, ...sideEnv(binary), ...(c.env ?? {}), ...(binary === "rust" ? { GMAX_NODE: path.join(bin, "node-logged") } : {}) };
  fs.rmSync(nodeCalls, { force: true });
  if (c.mlx) fs.writeFileSync(mlxLog, "");
  const r = spawnSync(command, argv, { cwd, env: caseEnv, encoding: "utf8", timeout: 120_000 });
  if (r.error) throw r.error;
  if (binary === "node") requireReferenceLoaded(r.stderr, c.argv.join(" "));
  const ranNode = fs.existsSync(nodeCalls);
  const requests = c.mlx ? fs.readFileSync(mlxLog, "utf8") : "";
  return { stdout: r.stdout ?? "", stderr: maskStderr(r.stderr ?? ""), code: r.status, signal: r.signal, ranNode, requests };
}

/// Worker pids, timings and log timestamps, which change on every run.
function maskStderr(text) {
  return text
    .replace(/PID:\d+/g, "PID:<pid>")
    .replace(/waited \d+ms, encoded \d+ms/g, "waited <ms>, encoded <ms>")
    .replace(/ ms=\d+ batch=/g, " ms=<ms> batch=")
    .replace(/^\[\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z /gm, "[<ts> ")
    .replace(/"at":\d+(\.\d+)?/g, '"at":<now>')
    .replace(/\b\d+(\.\d+)?(ms|s)\b/g, (m) => (/^\d+(\.\d+)?(ms|s)$/.test(m) ? "<time>" : m));
}

function ping(socket) {
  return new Promise((resolve) => {
    const s = net.createConnection({ path: socket });
    let buf = "";
    const done = (v) => {
      s.destroy();
      resolve(v);
    };
    s.setTimeout(2000, () => done(null));
    s.on("connect", () => s.write('{"cmd":"ping"}\n'));
    s.on("data", (d) => {
      buf += d;
      const nl = buf.indexOf("\n");
      if (nl >= 0) { try { done(JSON.parse(buf.slice(0, nl))); } catch { done(null); } }
    });
    s.on("error", () => done(null));
  });
}

async function startDaemon() {
  const log = fs.openSync(path.join(OUT, "daemon.log"), "a");
  const child = spawn(
    RUST,
    [
      "serve", "--store", path.join(data, "lancedb"), "--socket", path.join(data, "daemon.sock"),
      "--models", path.join(home, ".gmax", "models"), "--ort-lib", ORT_LIB,
      "--meta", path.join(data, "cache", "meta.lmdb"), "--control", "1", "--daemon-version", VERSION,
    ],
    { argv0: "gmaxd", cwd: OUT, env: { ...env, ...sideEnv("rust") }, stdio: ["ignore", log, log] },
  );
  fs.closeSync(log);
  let failure;
  child.once("error", error => { failure = error; });
  const deadline = Date.now() + 60_000;
  while (!failure && child.exitCode === null && child.signalCode === null && Date.now() < deadline) {
    const r = await ping(path.join(data, "daemon.sock"));
    if (r?.ok && r.ready !== false) {
      try {
        await settleFixture(child, data, ["repo"]);
        return child;
      } catch (error) {
        await stopDaemon(child);
        throw error;
      }
    }
    await new Promise((res) => setTimeout(res, 250));
  }
  await stopDaemon(child);
  throw failure ?? new Error(`daemon did not become ready; see ${path.join(OUT, "daemon.log")}`);
}



const results = [];
const observations = new Map();
let side, queue;
function label(phase, c) {
  return `[${phase}] (${c.cwd === "repo" ? "repo" : c.cwd === "neutral" ? "neutral" : "live"}) gmax ${c.argv.join(" ")}`;
}
function compare(phase, c, runEnv, opts = {}) {
  const name = label(phase, c);
  const row = queue.get(name)?.shift();
  if (!row) throw new Error("Unplanned read case: " + name);
  if (!row.selected) return;
  function observe(which) {
    opts.before?.();
    try { return run(which, c, runEnv); }
    finally { opts.after?.(); }
  }
  if (side === "node") {
    const node = observe(side);
    observations.set(row.id, node);
    if (opts.twice) {
      const again = observe(side);
      if (again.stdout !== node.stdout || again.stderr !== node.stderr || again.code !== node.code || again.signal !== node.signal) {
        row.status = "unstable";
        results.push({ id: row.id, label: name, same: null, node, again });
        console.log(`UNSTABLE  ${name}  (Node differs from itself)`);
      }
    }
    return;
  }
  const node = observations.get(row.id);
  observations.delete(row.id);
  if (row.status === "unstable") return;
  if (!node) throw new Error("Missing reference observation for " + row.id);
  const rust = observe(side);
  // A worker that throws at start leaves Node's stack: each Rust line must be one of Node's.
  const stderrSame = c.uncaught ? rust.stderr.split("\n").filter(Boolean).every((line) => node.stderr.split("\n").includes(line)) : node.stderr === rust.stderr;
  const same = node.stdout === rust.stdout && stderrSame && node.code === rust.code && !node.signal && !rust.signal && node.requests === rust.requests && !rust.ranNode;
  row.status = same ? "equal" : "failed";
  const result = { id: row.id, label: name, same, node, rust };
  fs.appendFileSync(path.join(OUT, "observations.ndjson"), JSON.stringify(result) + "\n");
  results.push(result);
  const tag = rust.ranNode ? " (rust ran node)" : "";
  console.log(`${same ? "same" : "DIFF"}${tag}  ${name}${same ? "" : `  (exit node=${node.code} rust=${rust.code})`}`);
}

// Stops every daemon or watcher a run started on the scratch home (found by
// its GMAX_HOME), then clears the socket and pid file it left.
function stopSpawned() {
  const mark = `\0GMAX_HOME=${data}\0`;
  const owned = pid => {
    try {
      return `\0${fs.readFileSync(`/proc/${pid}/environ`, "utf8")}`.includes(mark);
    } catch {
      return false;
    }
  };
  const pids = [];
  for (const d of fs.readdirSync("/proc")) {
    if (!/^\d+$/.test(d) || Number(d) === process.pid) continue;
    if (owned(d)) pids.push(Number(d));
  }
  for (const pid of pids) {
    try {
      if (owned(pid)) process.kill(pid, "SIGTERM");
    } catch {}
  }
  const deadline = Date.now() + 20_000;
  while (pids.some(owned) && Date.now() < deadline) spawnSync("sleep", ["0.1"]);
  for (const pid of pids) {
    try {
      if (owned(pid)) process.kill(pid, "SIGKILL");
    } catch {}
  }
  const killDeadline = Date.now() + 5000;
  while (pids.some(owned) && Date.now() < killDeadline) spawnSync("sleep", ["0.1"]);
  if (pids.some(owned)) throw new Error("Scratch processes did not exit");
  fs.rmSync(path.join(data, "daemon.sock"), { force: true });
  fs.rmSync(path.join(data, "daemon.pid"), { force: true });
}

const planned = new Map();
function register(phase, c) {
  const name = label(phase, c);
  if (!planned.has(name)) planned.set(name, []);
  // The original --commands search group includes all tier and MLX probes.
  const command = c.command ?? (/^(mlx:|tier:)/.test(phase) ? "search" : c.argv[0]);
  const selected = (!commands || commands.has(command)) && (!args.only || name.includes(args.only));
  planned.get(name).push(plan(name, { command, argv: c.argv, fresh: c.fresh, uncaught: c.uncaught }, selected));
}
for (const phase of ["down", "up", "bypass"]) {
  if (phase !== "bypass") for (const c of scratchCases) register(phase, c);
  for (const c of freshCases) if (phase !== "up" || c.up) register(phase, c);
}
for (const c of scratchCases) register("bypass", c);
for (const c of mlxCases) register(`mlx:${c.mlx}`, c);
for (const c of tierCases) register(tierLabel(c), c);
for (const c of customCases) register(`custom:${c.custom}`, c);
for (const c of autostartCases) register("autostart", c);
if (args.live) for (const argv of liveCases) register("live", { cwd: neutral, argv });
const socket = path.join(data, "daemon.sock");
// Repeat the entire schedule with a fresh store at identical paths.
// Keep the same read-only project and Git history for both clients.
for (side of ["node", "rust"]) {
  queue = new Map([...planned].map(([key, rows]) => [key, [...rows]]));
  if (side === "rust") {
    resetData("copy");
    for (const dir of [home, neutral, ...new Set(tierCases.map(c => path.join(OUT, "home-" + c.models)))])
      fs.rmSync(dir, { recursive: true, force: true });
    fs.mkdirSync(neutral);
    fs.mkdirSync(path.join(home, ".gmax"), { recursive: true });
    for (const d of ["models", "grammars"])
      fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", d), path.join(home, ".gmax", d));
  }
  let daemon = null;
  try {
    for (const c of scratchCases) compare("down", c, { ...env, GMAX_NO_AUTOSTART: "1" });
    if (fs.existsSync(socket) || fs.existsSync(path.join(data, "daemon.pid"))) {
      throw new Error("a daemon started during the down phase");
    }
    for (const [phase, phaseEnv] of [["down", { ...env, GMAX_NO_AUTOSTART: "1" }], ["bypass", { ...env, GMAX_NO_DAEMON: "1" }]]) {
      for (const c of freshCases) compare(phase, c, phaseEnv, { before: () => resetData(c.fresh), after: () => resetData("copy") });
    }
    if (mlxCases.some(c => planned.get(label(`mlx:${c.mlx}`, c)).some(row => row.selected))) {
      const stub = startMlxStub();
      try {
        for (const c of mlxCases) {
          const caseEnv = { ...env, GMAX_NO_DAEMON: "1", MLX_EMBED_PORT: c.mlx === "down" ? "1" : stub.port };
          const before = () => {
            if (c.fresh) resetData(c.fresh);
            fs.writeFileSync(mlxConfig, '{"modelTier":"small","vectorDim":384,"embedMode":"gpu"}\n');
            fs.writeFileSync(mlxModeFile, c.mlx);
          };
          const after = () => (c.fresh ? resetData("copy") : fs.rmSync(mlxConfig, { force: true }));
          compare(`mlx:${c.mlx}`, c, caseEnv, { before, after });
        }
      } finally {
        await stopDaemon(stub.child);
        fs.rmSync(mlxConfig, { force: true });
      }
    }
    if (tierCases.some(c => planned.get(label(tierLabel(c), c)).some(row => row.selected))) {
      for (const tier of Object.keys(TIER_MLX)) {
        const stub = startMlxStub(["--model", TIER_MLX[tier].model, "--dim", String(TIER_MLX[tier].dim)]);
        try {
          for (const c of tierCases.filter((t) => t.tier === tier)) {
            const caseEnv = { ...env, HOME: tierHome(c.models), GMAX_NO_DAEMON: "1", MLX_EMBED_PORT: c.mlx === "up" ? stub.port : "1" };
            const before = () => {
              if (c.fresh) resetData(c.fresh);
              fs.writeFileSync(mlxConfig, `${JSON.stringify({ modelTier: tier, vectorDim: 768, embedMode: c.mode })}\n`);
              fs.writeFileSync(mlxModeFile, c.mlx ?? "up");
            };
            const after = () => (c.fresh ? resetData("copy") : fs.rmSync(mlxConfig, { force: true }));
            compare(tierLabel(c), { ...c, mlx: c.mlx ? c.mlx : undefined }, caseEnv, { before, after });
          }
        } finally {
          await stopDaemon(stub.child);
          fs.rmSync(mlxConfig, { force: true });
        }
      }
    }
    if (customCases.some(c => planned.get(label(`custom:${c.custom}`, c)).some(row => row.selected))) {
      const stub = startMlxStub(["--model", CUSTOM_MLX.model, "--dim", String(CUSTOM_MLX.dim)]);
      try {
        for (const c of customCases) {
          const caseEnv = { ...env, GMAX_NO_DAEMON: "1", MLX_EMBED_PORT: c.custom === "up" ? stub.port : "1" };
          const embedMode = c.custom === "cpu" ? "cpu" : "gpu";
          const before = () => {
            const config = c.custom === "invalid" ? { modelTier: "small", vectorDim: 768 } : { modelTier: "small", vectorDim: 384, mlxModel: CUSTOM_MLX.model, embedMode };
            fs.writeFileSync(mlxConfig, `${JSON.stringify(config)}\n`);
            fs.writeFileSync(mlxModeFile, "up");
          };
          const after = () => fs.rmSync(mlxConfig, { force: true });
          compare(`custom:${c.custom}`, { ...c, mlx: c.custom === "up" || c.custom === "down" ? c.custom : undefined }, caseEnv, { before, after });
        }
      } finally {
        await stopDaemon(stub.child);
        fs.rmSync(mlxConfig, { force: true });
      }
    }
    try {
      for (const c of autostartCases) compare("autostart", c, env, { after: stopSpawned });
    } finally {
      stopSpawned();
    }
    if ([...queue.values()].flat().some(r => r.selected && /^\[(up|bypass)\]/.test(r.label))) daemon = await startDaemon();
    for (const c of scratchCases) compare("up", c, env);
    for (const c of freshCases.filter((f) => f.up)) compare("up", c, env);
    for (const c of scratchCases) compare("bypass", c, { ...env, GMAX_NO_DAEMON: "1" });
  } finally {
    await stopDaemon(daemon);
    stopSpawned();
  }

  if (args.live && liveCases.some(argv => planned.get(label("live", { cwd: neutral, argv })).some(row => row.selected))) {
    const liveSocket = path.join(REAL_HOME, ".gmax", "daemon.sock");
    const r = await ping(liveSocket);
    if (!r?.ok || r.ready === false) {
      console.error(`live daemon not ready at ${liveSocket}; live cases skipped`);
      process.exitCode = 1;
    } else {
      const liveEnv = { ...baseEnv, HOME: REAL_HOME, GMAX_NO_AUTOSTART: "1" };
      for (const argv of liveCases) compare("live", { cwd: neutral, argv }, liveEnv, { twice: true });
    }
  }

}
fs.writeFileSync(path.join(OUT, "results.json"), `${JSON.stringify(results, null, 1)}\n`);
const unstable = results.filter((r) => r.same === null).length;
const diff = results.filter((r) => r.same === false).length;
const handedOff = results.filter((r) => r.rust?.ranNode).length;
console.log(`\n${results.length - diff - unstable} of ${results.length} cases byte-equal, ${diff} differ, ${unstable} unstable; Rust ran Node in ${handedOff}; results in ${path.join(OUT, "results.json")}`);
finish();
process.exit(process.exitCode || (diff ? 1 : 0));
