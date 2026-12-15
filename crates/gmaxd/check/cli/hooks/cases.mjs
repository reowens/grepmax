// The recorded hook inputs: Claude Code's payload for each event, wired as
// plugins/grepmax/hooks.json wires them, plus empty, malformed and odd ones.
// Each case names the hook, its stdin, the process cwd, the scratch home's
// state and the fake daemon's behavior (hooks.mjs DAEMONS, or "absent" for no
// socket and "stale" for a socket path no one listens on).
import * as path from "node:path";

const SESSION = "5f0c2a7e-91d4-4b9e-a1c3-2d6f8e0b7a41";
const TRANSCRIPT = "/home/user/.claude/projects/-repo/5f0c2a7e.jsonl";

export function CASES(ctx) {
  const { L } = ctx;
  const PROJECTS = [
    { root: L.REPO, name: "repo", status: "indexed", chunkCount: 1234, lastIndexed: "2026-12-01T10:00:00.000Z" },
    { root: L.NESTED, name: "pkg", status: "pending" },
    { root: L.QUOTED, name: "quoted", status: "indexed", chunkCount: 7 },
  ];
  const cases = [];
  const add = (c) => cases.push({ gmaxHome: "primary", daemon: "ok", cwd: L.PLAIN, projects: PROJECTS, ...c });
  const base = (event, cwd, extra = {}) => ({ session_id: SESSION, transcript_path: TRANSCRIPT, cwd, hook_event_name: event, ...extra });
  const start = (cwd, extra) => base("SessionStart", cwd, { source: "startup", ...extra });
  const end = (cwd, extra) => base("SessionEnd", cwd, { reason: "prompt_input_exit", ...extra });
  const cwdChanged = (oldCwd, newCwd, extra) => base("CwdChanged", newCwd, { old_cwd: oldCwd, new_cwd: newCwd, ...extra });
  const subagent = (cwd, type, extra) => base("SubagentStart", cwd, { agent_id: "agent-a1b2c3", agent_type: type, ...extra });
  const prompt = (cwd, extra) => base("UserPromptSubmit", cwd, { permission_mode: "default", prompt: "where is the lease renewed?", ...extra });
  const postBash = (cwd, extra) =>
    base("PostToolUse", cwd, {
      permission_mode: "default",
      tool_name: "Bash",
      tool_input: { command: "ls", description: "List files" },
      tool_response: { stdout: "a\nb\n", stderr: "", interrupted: false, isImage: false },
      tool_use_id: "toolu_01ABC",
      ...extra,
    });
  const grep = (cwd, toolInput, extra) =>
    base("PreToolUse", cwd, { permission_mode: "default", tool_name: "Grep", tool_input: toolInput, tool_use_id: "toolu_01GREP", ...extra });
  const bash = (cwd, command, extra) =>
    base("PreToolUse", cwd, {
      permission_mode: "default",
      tool_name: "Bash",
      tool_input: { command, description: "Search" },
      tool_use_id: "toolu_01BASH",
      ...extra,
    });
  const leaseFile = (root, session = SESSION) => path.join(ctx.leaseDir(), `${ctx.leaseKey(session, root)}.json`);
  const lockDir = (root, session = SESSION) => path.join(ctx.leaseDir(), `${ctx.leaseKey(session, root)}.lock`);
  const marker = (name) => path.join(L.TMP, `gmax-search-hint-${name}`);
  const SESSION_MARK = SESSION.replace(/\W/g, "");

  // --- Inputs every stdin-reading hook gets -----------------------------------
  const GENERIC = [
    ["empty stdin", ""],
    ["/dev/null stdin", { devnull: true }],
    ["malformed JSON", "{"],
    ["JSON array", "[]"],
    ["JSON number", "42"],
    ["JSON string", '"text"'],
    ["whitespace only", " \n\t "],
    ["invalid UTF-8", Buffer.from([0x7b, 0x22, 0x63, 0x77, 0x64, 0x22, 0x3a, 0x22, 0xff, 0xfe, 0x22, 0x7d])],
    ["BOM then JSON", `﻿${JSON.stringify({ cwd: L.REPO, session_id: SESSION })}`],
  ];
  for (const hook of ["start", "stop", "cwd-changed", "subagent-start", "activity", "pre-grep"]) {
    for (const [label, input] of GENERIC) add({ name: `${hook}: ${label}`, hook, input, cwd: L.REPO });
    add({ name: `${hook}: JSON null (uncaught)`, hook, input: "null", cwd: L.REPO, crash: true });
  }
  // readHookInput parses what arrived by its 1 s timeout; pre-grep's reader
  // gives up with {}.
  for (const hook of ["start", "activity", "pre-grep", "subagent-start"]) {
    const payload =
      hook === "pre-grep" ? grep(L.REPO, { pattern: "where is the lease renewed" }) : hook === "start" ? start(L.REPO) : hook === "activity" ? prompt(L.REPO) : subagent(L.REPO, "general-purpose");
    add({ name: `${hook}: stdin held open 1.3 s after a full payload`, hook, input: { hold: 1300, text: JSON.stringify(payload) }, cwd: L.PLAIN });
  }
  add({ name: "start: stdin held open with a partial payload", hook: "start", input: { hold: 1300, text: '{"cwd":' }, cwd: L.REPO });

  // repo-status.js and watch-lease.js are modules: run directly they do nothing.
  for (const hook of ["repo-status", "watch-lease"]) {
    add({ name: `${hook}: run directly`, hook, input: start(L.REPO), cwd: L.REPO });
    add({ name: `${hook}: run directly, stdin held open`, hook, input: { hold: 1500, text: "{}" }, cwd: L.REPO });
  }

  // --- SessionStart -------------------------------------------------------------
  add({ name: "start: indexed repo, daemon up, lease taken", hook: "start", input: start(L.REPO) });
  add({ name: "start: subdirectory of an indexed repo", hook: "start", input: start(L.SUB) });
  add({ name: "start: nested pending project", hook: "start", input: start(L.NESTED) });
  add({ name: "start: quoted unicode root", hook: "start", input: start(L.QUOTED) });
  add({ name: "start: unregistered repo asks once", hook: "start", input: start(L.OTHER) });
  add({ name: "start: plain directory", hook: "start", input: start(L.PLAIN) });
  for (const entrypoint of ["sdk-cli", "sdk-ts", "sdk-py", "cli", "claude-vscode", ""])
    add({ name: `start: unregistered repo, entrypoint '${entrypoint}'`, hook: "start", input: start(L.OTHER), env: { CLAUDE_CODE_ENTRYPOINT: entrypoint } });
  add({
    name: "start: declined repo, no person at the session",
    hook: "start",
    input: start(L.OTHER),
    env: { CLAUDE_CODE_ENTRYPOINT: "sdk-cli" },
    setup: (x) => x.write(path.join(L.GDIR, "declined.json"), { roots: [L.OTHER] }),
  });
  add({ name: "start: indexed repo, no person at the session", hook: "start", input: start(L.REPO), env: { CLAUDE_CODE_ENTRYPOINT: "sdk-cli" } });
  add({
    name: "start: declined repo",
    hook: "start",
    input: start(L.OTHER),
    setup: (x) => x.write(path.join(L.GDIR, "declined.json"), { roots: [L.OTHER] }),
  });
  add({ name: "start: houseRules", hook: "start", input: start(L.REPO), setup: (x) => x.write(path.join(L.GDIR, "config.json"), { houseRules: true }) });
  add({
    name: "start: houseRules, unregistered",
    hook: "start",
    input: start(L.OTHER),
    setup: (x) => x.write(path.join(L.GDIR, "config.json"), { houseRules: true }),
  });
  add({
    name: "start: houseRules, daemon offline",
    hook: "start",
    input: start(L.REPO),
    daemon: "absent",
    setup: (x) => {
      x.write(path.join(L.GDIR, "config.json"), { houseRules: true });
      x.write(path.join(L.GDIR, "autostart-disabled"), "");
    },
  });
  add({ name: "start: daemon absent starts the shim", hook: "start", input: start(L.REPO), daemon: "absent" });
  add({ name: "start: stale socket starts the shim", hook: "start", input: start(L.REPO), daemon: "stale" });
  add({
    name: "start: autostart-disabled marker",
    hook: "start",
    input: start(L.REPO),
    daemon: "absent",
    setup: (x) => x.write(path.join(L.GDIR, "autostart-disabled"), ""),
  });
  add({
    name: "start: safety-stop marker, daemon up",
    hook: "start",
    input: start(L.REPO),
    setup: (x) => x.write(path.join(L.GDIR, "safety-stop.json"), "{}"),
  });
  add({ name: "start: GMAX_NO_AUTOSTART=1", hook: "start", input: start(L.REPO), daemon: "absent", env: { GMAX_NO_AUTOSTART: "1" } });
  add({ name: "start: GMAX_NO_AUTOSTART=true is not 1", hook: "start", input: start(L.REPO), daemon: "absent", env: { GMAX_NO_AUTOSTART: "true" } });
  add({ name: "start: GMAX_NO_DAEMON=1", hook: "start", input: start(L.REPO), env: { GMAX_NO_DAEMON: "1" } });
  add({ name: "start: GMAX_GEMMA_PROFILE=1", hook: "start", input: start(L.REPO), env: { GMAX_GEMMA_PROFILE: "1" } });
  add({
    name: "start: GMAX_HOME elsewhere with a gemma2 config",
    hook: "start",
    input: start(L.REPO),
    gmaxHome: "elsewhere",
    setup: (x) => {
      x.write(path.join(L.ALT, "config.json"), { modelTier: "gemma2" });
      x.write(path.join(L.ALT, "projects.json"), PROJECTS);
    },
  });
  add({
    name: "start: GMAX_HOME elsewhere, registry only in the primary home",
    hook: "start",
    input: start(L.REPO),
    gmaxHome: "elsewhere",
    setup: (x) => x.write(path.join(L.ALT, "config.json"), "not json"),
  });
  add({
    name: "start: GMAX_HOME unset, stores.json routes the repo to a secondary store",
    hook: "start",
    input: start(L.REPO),
    gmaxHome: "unset",
    setup: (x) => {
      x.write(path.join(L.GDIR, "stores.json"), { stores: [{ prefix: L.REPO, home: L.ALT }] });
      x.write(path.join(L.ALT, "projects.json"), [{ root: L.REPO, status: "indexed", chunkCount: 55 }]);
    },
  });
  add({
    name: "start: GMAX_HOME unset, secondary store missing",
    hook: "start",
    input: start(L.REPO),
    gmaxHome: "unset",
    setup: (x) => x.write(path.join(L.GDIR, "stores.json"), { stores: [{ prefix: L.W, home: path.join(L.OUT, "nostore") }] }),
  });
  add({ name: "start: GMAX_HOME unset, primary home", hook: "start", input: start(L.REPO), gmaxHome: "unset" });
  add({ name: "start: GMAX_HOME unset, invalid stores.json", hook: "start", input: start(L.REPO), gmaxHome: "unset", setup: (x) => x.write(path.join(L.GDIR, "stores.json"), { stores: [{ prefix: "rel", home: "/x" }] }) });
  add({ name: "start: no session id", hook: "start", input: start(L.REPO, { session_id: undefined }) });
  add({ name: "start: empty session id", hook: "start", input: start(L.REPO, { session_id: "" }), daemon: "absent" });
  add({ name: "start: numeric session id is truthy but not a holder", hook: "start", input: start(L.REPO, { session_id: 5 }) });
  add({ name: "start: session id with quotes and unicode", hook: "start", input: start(L.REPO, { session_id: 'a"b\\cé \u0001' }) });
  add({ name: "start: no cwd uses the process cwd", hook: "start", input: start(undefined), cwd: L.SUB });
  add({ name: "start: empty cwd uses the process cwd", hook: "start", input: start(""), cwd: L.REPO });
  add({ name: "start: relative cwd", hook: "start", input: start("sub"), cwd: L.REPO });
  add({ name: "start: relative missing cwd", hook: "start", input: start("nope/deeper"), cwd: L.REPO });
  add({ name: "start: absolute missing cwd inside the repo", hook: "start", input: start(path.join(L.REPO, "gone")) });
  add({ name: "start: cwd with dot segments", hook: "start", input: start(`${L.SUB}/../pkg/./`) });
  add({ name: "start: cwd is a file", hook: "start", input: start(path.join(L.REPO, ".git", "..", "f.txt")), setup: (x) => x.write(path.join(L.REPO, "f.txt"), "") });
  add({ name: "start: numeric cwd (uncaught)", hook: "start", input: start(7), crash: true });
  add({ name: "start: boolean cwd (uncaught)", hook: "start", input: start(true), crash: true });
  add({ name: "start: object cwd (uncaught)", hook: "start", input: start({ a: 1 }), crash: true });
  add({ name: "start: array cwd (uncaught)", hook: "start", input: start(["x"]), crash: true });
  add({ name: "start: zero cwd is falsy", hook: "start", input: start(0), cwd: L.REPO });
  for (const mode of ["nolease", "leasefalse", "leasestring", "okstring", "init", "watchinit", "watchfail", "slowwatch", "slowping", "paused", "notready", "legacy", "migrating", "migcount", "garbage", "split", "numreply", "close", "silent"])
    add({ name: `start: daemon ${mode}`, hook: "start", input: start(L.REPO), daemon: mode, linesAsSet: mode === "watchinit" });
  add({ name: "start: daemon replies null (uncaught)", hook: "start", input: start(L.REPO), daemon: "nullreply", crash: true });
  add({ name: "start: registry missing", hook: "start", input: start(L.REPO), projects: null });
  add({ name: "start: registry malformed", hook: "start", input: start(L.REPO), projects: "[{" });
  add({ name: "start: registry not an array", hook: "start", input: start(L.REPO), projects: { root: L.REPO } });
  add({ name: "start: registry entry with a bad status", hook: "start", input: start(L.REPO), projects: [...PROJECTS, { root: "/x", status: "weird" }] });
  add({ name: "start: registry relative root (lease taken, status unreadable)", hook: "start", input: start(L.REPO), cwd: L.W, projects: [{ root: "repo", status: "indexed", chunkCount: 3 }] });
  add({ name: "start: chunkCount 0 gives no hint", hook: "start", input: start(L.REPO), projects: [{ root: L.REPO, status: "indexed", chunkCount: 0 }] });
  add({ name: "start: chunkCount fractional", hook: "start", input: start(L.REPO), projects: [{ root: L.REPO, status: "indexed", chunkCount: 12.5 }] });
  add({ name: "start: legacy entry without status", hook: "start", input: start(L.REPO), projects: [{ root: L.REPO }] });
  add({ name: "start: error status", hook: "start", input: start(L.REPO), projects: [{ root: L.REPO, status: "error", chunkCount: 9 }] });
  add({ name: "start: .gmax is a file", hook: "start", input: start(L.REPO), projects: null, gmaxDir: false, daemon: "absent", setup: (x) => x.write(L.GDIR, "") });
  add({
    name: "start: lease dir is a file",
    hook: "start",
    input: start(L.REPO),
    setup: (x) => x.write(x.leaseDir(), ""),
  });
  add({
    name: "start: lock held by a dead process is reclaimed",
    hook: "start",
    input: start(L.REPO),
    setup: (x) => x.write(path.join(lockDir(L.REPO), "99999999"), ""),
  });
  add({
    name: "start: abandoned empty lock is reclaimed",
    hook: "start",
    input: start(L.REPO),
    setup: (x) => {
      x.mkdir(lockDir(L.REPO));
      x.age(lockDir(L.REPO), 60_000);
    },
  });
  add({
    name: "start: lock held by a live process times out after 5 s",
    hook: "start",
    input: start(L.REPO),
    setup: (x) => x.write(path.join(lockDir(L.REPO), String(process.pid)), ""),
  });
  add({
    name: "start: existing fresh state is renewed (start does not throttle)",
    hook: "start",
    input: start(L.REPO),
    after: (x) => x.write(leaseFile(L.REPO), { daemon: x.identity(), renewedAt: Date.now() - 1000 }),
  });

  // --- SessionEnd -------------------------------------------------------------
  add({
    name: "stop: releases the lease",
    hook: "stop",
    input: end(L.REPO),
    setup: (x) => x.write(leaseFile(L.REPO), { daemon: "1:2:3", renewedAt: 1 }),
  });
  add({ name: "stop: subdirectory", hook: "stop", input: end(L.SUB) });
  add({ name: "stop: nested project", hook: "stop", input: end(L.NESTED) });
  add({
    name: "stop: daemon absent retries for 1 s",
    hook: "stop",
    input: end(L.REPO),
    daemon: "absent",
    setup: (x) => x.write(leaseFile(L.REPO), { daemon: "1:2:3", renewedAt: 1 }),
  });
  add({ name: "stop: stale socket", hook: "stop", input: end(L.REPO), daemon: "stale" });
  for (const mode of ["nolease", "leasefalse", "unwatchfail", "garbage", "close", "silent", "slowping", "split"]) add({ name: `stop: daemon ${mode}`, hook: "stop", input: end(L.REPO), daemon: mode });
  add({ name: "stop: daemon initializing keeps retrying", hook: "stop", input: end(L.REPO), daemon: "init", linesAsSet: true });
  add({ name: "stop: daemon replies null (uncaught)", hook: "stop", input: end(L.REPO), daemon: "nullreply", crash: true });
  add({
    name: "stop: no session id leaves the state",
    hook: "stop",
    input: end(L.REPO, { session_id: undefined }),
    setup: (x) => x.write(leaseFile(L.REPO), { daemon: "1:2:3", renewedAt: 1 }),
  });
  add({ name: "stop: unregistered cwd", hook: "stop", input: end(L.OTHER) });
  add({ name: "stop: autostart disabled still releases", hook: "stop", input: end(L.REPO), setup: (x) => x.write(path.join(L.GDIR, "autostart-disabled"), "") });
  add({ name: "stop: no cwd uses the process cwd", hook: "stop", input: end(undefined), cwd: L.REPO });
  add({ name: "stop: numeric cwd", hook: "stop", input: end(3), cwd: L.REPO });
  add({ name: "stop: relative cwd", hook: "stop", input: end("repo/sub"), cwd: L.W });
  add({ name: "stop: lease dir is a file", hook: "stop", input: end(L.REPO), setup: (x) => x.write(x.leaseDir(), "") });

  // --- CwdChanged ---------------------------------------------------------------
  add({ name: "cwd-changed: repo to unregistered", hook: "cwd-changed", input: cwdChanged(L.REPO, L.OTHER) });
  add({ name: "cwd-changed: repo to unregistered, no person at the session", hook: "cwd-changed", input: cwdChanged(L.REPO, L.OTHER), env: { CLAUDE_CODE_ENTRYPOINT: "sdk-cli" } });
  add({ name: "cwd-changed: unregistered to repo", hook: "cwd-changed", input: cwdChanged(L.OTHER, L.REPO) });
  add({ name: "cwd-changed: within one repo", hook: "cwd-changed", input: cwdChanged(L.SUB, L.REPO) });
  add({ name: "cwd-changed: repo to nested project", hook: "cwd-changed", input: cwdChanged(L.REPO, L.NESTED) });
  add({ name: "cwd-changed: nested project to quoted root", hook: "cwd-changed", input: cwdChanged(L.NESTED, L.QUOTED) });
  add({ name: "cwd-changed: no old cwd", hook: "cwd-changed", input: cwdChanged(undefined, L.REPO) });
  add({ name: "cwd-changed: no new cwd falls back to cwd", hook: "cwd-changed", input: base("CwdChanged", L.SUB, { old_cwd: L.OTHER }) });
  add({ name: "cwd-changed: daemon absent", hook: "cwd-changed", input: cwdChanged(L.REPO, L.NESTED), daemon: "absent" });
  add({ name: "cwd-changed: daemon nolease", hook: "cwd-changed", input: cwdChanged(L.REPO, L.NESTED), daemon: "nolease" });
  add({ name: "cwd-changed: daemon paused", hook: "cwd-changed", input: cwdChanged(L.OTHER, L.REPO), daemon: "paused" });
  add({ name: "cwd-changed: houseRules", hook: "cwd-changed", input: cwdChanged(L.OTHER, L.REPO), setup: (x) => x.write(path.join(L.GDIR, "config.json"), { houseRules: true }) });
  add({ name: "cwd-changed: numeric old cwd", hook: "cwd-changed", input: cwdChanged(9, L.REPO) });
  add({ name: "cwd-changed: numeric new cwd releases then throws (uncaught)", hook: "cwd-changed", input: cwdChanged(L.REPO, 9), crash: true });
  add({ name: "cwd-changed: no session id", hook: "cwd-changed", input: cwdChanged(L.REPO, L.NESTED, { session_id: undefined }) });
  add({ name: "cwd-changed: daemon replies null (uncaught)", hook: "cwd-changed", input: cwdChanged(L.REPO, L.NESTED), daemon: "nullreply", crash: true });

  // --- SubagentStart ------------------------------------------------------------
  add({ name: "subagent-start: general-purpose in an indexed repo", hook: "subagent-start", input: subagent(L.REPO, "general-purpose") });
  add({ name: "subagent-start: unregistered repo", hook: "subagent-start", input: subagent(L.OTHER, "Explore") });
  add({ name: "subagent-start: declined repo keeps the subagent text", hook: "subagent-start", input: subagent(L.OTHER, "Explore"), setup: (x) => x.write(path.join(L.GDIR, "declined.json"), { roots: [L.OTHER] }) });
  add({ name: "subagent-start: semantic-explore is skipped", hook: "subagent-start", input: subagent(L.REPO, "grepmax:semantic-explore") });
  add({ name: "subagent-start: statusline-setup is skipped", hook: "subagent-start", input: subagent(L.REPO, "statusline-setup") });
  add({ name: "subagent-start: a type containing a skipped one", hook: "subagent-start", input: subagent(L.REPO, "x:statusline-setup-2") });
  add({ name: "subagent-start: array type with a skipped one", hook: "subagent-start", input: subagent(L.REPO, ["statusline-setup"]) });
  add({ name: "subagent-start: array type without", hook: "subagent-start", input: subagent(L.REPO, ["statusline"]) });
  add({ name: "subagent-start: zero type is falsy", hook: "subagent-start", input: subagent(L.REPO, 0) });
  add({ name: "subagent-start: numeric type (uncaught)", hook: "subagent-start", input: subagent(L.REPO, 5), crash: true });
  add({ name: "subagent-start: object type (uncaught)", hook: "subagent-start", input: subagent(L.REPO, {}), crash: true });
  add({ name: "subagent-start: numeric cwd (uncaught)", hook: "subagent-start", input: subagent(12, "general-purpose"), crash: true });
  add({ name: "subagent-start: no agent type", hook: "subagent-start", input: subagent(L.REPO, undefined) });
  add({ name: "subagent-start: daemon absent", hook: "subagent-start", input: subagent(L.REPO, "general-purpose"), daemon: "absent" });
  add({ name: "subagent-start: daemon migrating", hook: "subagent-start", input: subagent(L.REPO, "general-purpose"), daemon: "migrating" });
  add({ name: "subagent-start: houseRules", hook: "subagent-start", input: subagent(L.REPO, "general-purpose"), setup: (x) => x.write(path.join(L.GDIR, "config.json"), { houseRules: true }) });
  add({ name: "subagent-start: no cwd", hook: "subagent-start", input: subagent(undefined, "general-purpose"), cwd: L.NESTED });

  // --- UserPromptSubmit / PostToolUse(Bash): activity -------------------------------
  add({ name: "activity: prompt takes the lease", hook: "activity", input: prompt(L.REPO) });
  add({ name: "activity: PostToolUse Bash takes the lease", hook: "activity", input: postBash(L.SUB) });
  add({ name: "canary: activity, daemon absent, starts the shim", hook: "activity", input: prompt(L.REPO), daemon: "absent" });
  add({
    name: "activity: fresh state skips the daemon",
    hook: "activity",
    input: prompt(L.REPO),
    after: (x) => x.write(leaseFile(L.REPO), { daemon: x.identity(), renewedAt: Date.now() - 1000 }),
  });
  add({
    name: "activity: state older than the renew interval",
    hook: "activity",
    input: prompt(L.REPO),
    after: (x) => x.write(leaseFile(L.REPO), { daemon: x.identity(), renewedAt: Date.now() - 2 * 3600_000 }),
  });
  add({
    name: "activity: state from another daemon",
    hook: "activity",
    input: prompt(L.REPO),
    after: (x) => x.write(leaseFile(L.REPO), { daemon: "1:2:3", renewedAt: Date.now() - 1000 }),
  });
  add({
    name: "activity: state from the future",
    hook: "activity",
    input: prompt(L.REPO),
    after: (x) => x.write(leaseFile(L.REPO), { daemon: x.identity(), renewedAt: Date.now() + 600_000 }),
  });
  add({
    name: "activity: state with a string time",
    hook: "activity",
    input: prompt(L.REPO),
    after: (x) => x.write(leaseFile(L.REPO), { daemon: x.identity(), renewedAt: String(Date.now()) }),
  });
  add({ name: "activity: state malformed", hook: "activity", input: prompt(L.REPO), after: (x) => x.write(leaseFile(L.REPO), "{") });
  add({ name: "activity: state null", hook: "activity", input: prompt(L.REPO), after: (x) => x.write(leaseFile(L.REPO), "null") });
  add({
    name: "activity: daemon absent forgets the state",
    hook: "activity",
    input: prompt(L.REPO),
    daemon: "absent",
    setup: (x) => x.write(leaseFile(L.REPO), { daemon: "1:2:3", renewedAt: Date.now() }),
  });
  add({ name: "activity: autostart disabled", hook: "activity", input: prompt(L.REPO), daemon: "absent", setup: (x) => x.write(path.join(L.GDIR, "autostart-disabled"), "") });
  add({ name: "activity: autostart-disabled is a directory", hook: "activity", input: prompt(L.REPO), setup: (x) => x.write(path.join(L.GDIR, "autostart-disabled", "x"), "") });
  add({ name: "activity: unregistered", hook: "activity", input: prompt(L.OTHER) });
  add({ name: "activity: no session", hook: "activity", input: prompt(L.REPO, { session_id: undefined }) });
  add({ name: "activity: session id with quotes and unicode", hook: "activity", input: prompt(L.REPO, { session_id: 'a"b\\cé \u0001' }) });
  add({ name: "activity: quoted unicode root", hook: "activity", input: prompt(L.QUOTED) });
  add({ name: "activity: GMAX_HOME elsewhere still leases from the primary registry", hook: "activity", input: prompt(L.REPO), gmaxHome: "elsewhere" });
  add({ name: "activity: daemon slowwatch", hook: "activity", input: prompt(L.REPO), daemon: "slowwatch" });
  add({ name: "activity: daemon nolease", hook: "activity", input: prompt(L.REPO), daemon: "nolease" });
  add({ name: "activity: daemon init", hook: "activity", input: prompt(L.REPO), daemon: "init" });
  add({ name: "activity: daemon close", hook: "activity", input: prompt(L.REPO), daemon: "close" });
  add({
    name: "activity: lock path is a file, waits out the 5 s deadline",
    hook: "activity",
    input: prompt(L.REPO),
    setup: (x) => x.write(lockDir(L.REPO), ""),
  });
  add({
    name: "activity: lock with 2 owners is left alone",
    hook: "activity",
    input: prompt(L.REPO),
    setup: (x) => {
      x.write(path.join(lockDir(L.REPO), "99999998"), "");
      x.write(path.join(lockDir(L.REPO), "99999999"), "");
    },
  });
  add({
    name: "activity: lock with a non-numeric owner is left alone",
    hook: "activity",
    input: prompt(L.REPO),
    setup: (x) => x.write(path.join(lockDir(L.REPO), "owner"), ""),
  });
  add({
    name: "activity: lock owned by an out-of-range pid is left alone",
    hook: "activity",
    input: prompt(L.REPO),
    setup: (x) => x.write(path.join(lockDir(L.REPO), "99999999999"), ""),
  });

  // --- PreToolUse(Grep|Bash): pre-grep ----------------------------------------
  const G = (name, toolInput, extra = {}) => add({ name: `pre-grep grep: ${name}`, hook: "pre-grep", input: grep("cwd" in extra ? extra.cwd : L.REPO, toolInput, extra.payload), ...extra.opts });
  G("three plain words", { pattern: "session lease renewed", path: "src", output_mode: "content" });
  G("question", { pattern: "where is the session lease renewed" });
  G("two words", { pattern: "lease renewed" });
  G("camelCase", { pattern: "getUserById lookup here" });
  G("Pascal words without camel", { pattern: "Some Pascal Case" });
  G("snake_case", { pattern: "snake_case thing here" });
  G("code keyword", { pattern: "import the module now" });
  G("all caps", { pattern: "ALL CAPS HERE" });
  G("dot", { pattern: "file.ts has stuff" });
  G("quote", { pattern: "it's a string" });
  G("slash", { pattern: "a/b path words" });
  G("regex special", { pattern: "foo (bar) baz" });
  G("guessed alternation", { pattern: "(?i)keep.?alive|heartbeat|ping" });
  G("parenthesized alternation with an identifier", { pattern: "(keep.?alive|NoOp|heartbeat|ping)" });
  G("single letters", { pattern: "a|b|c" });
  G("fuzz", { pattern: "re-?login|dry\\s?run|retry" });
  G("fuzz star", { pattern: "keep\\s*alive|heart\\sbeat|pi-?ng" });
  G("keywords only", { pattern: "class|function|const|foo" });
  G("two alternatives", { pattern: "foo|bar" });
  G("empty alternatives", { pattern: "|||" });
  G("capitalized alternative", { pattern: "Foo|bar|baz|qux" });
  G("(?i) then parens", { pattern: "(?i)(foo|bar|baz)" });
  G("newline inside parens", { pattern: "(a|b\nc|d)" });
  G("NBSP", { pattern: "where is the lease" });
  G("BOM inside", { pattern: "where﻿is the lease" });
  G("NEL inside", { pattern: "where\u0085is the lease" });
  G("line separator trimmed", { pattern: " lease renew now " });
  G("tab", { pattern: "where is the\tlease" });
  G("leading and trailing spaces", { pattern: "  leading and trailing spaces  " });
  G("only spaces", { pattern: "     " });
  G("more than 8 words", { pattern: "many many words here and there and everywhere also more" });
  G("digits give no query words", { pattern: "1 2 3" });
  G("hyphenated words", { pattern: "const-thing sub-agent start" });
  G("unicode words", { pattern: "où est la file" });
  G("number pattern", { pattern: 42 });
  G("null pattern", { pattern: null });
  G("no pattern", {});
  G("tool_input null", null);
  G("tool_input string", "where is the lease");
  G("docs path", { pattern: "where is the lease", path: "docs/plans" });
  G("plans path", { pattern: "where is the lease", path: `${L.REPO}/plans` });
  G("md glob", { pattern: "where is the lease", glob: "*.md" });
  G("mdx glob", { pattern: "where is the lease", glob: "**/*.mdx" });
  G("negated md glob", { pattern: "where is the lease", glob: "!*.md" });
  G("md type", { pattern: "where is the lease", type: "md" });
  G("markdown type", { pattern: "where is the lease", type: "markdown" });
  G("ts type", { pattern: "where is the lease", type: "ts" });
  G("unregistered repo", { pattern: "where is the lease" }, { cwd: L.OTHER });
  G("pending project", { pattern: "where is the lease" }, { cwd: L.NESTED });
  G("quoted root", { pattern: "where is the lease" }, { cwd: L.QUOTED });
  G("houseRules", { pattern: "where is the lease" }, { opts: { setup: (x) => x.write(path.join(L.GDIR, "config.json"), { houseRules: true }) } });
  G("chunkCount 0", { pattern: "where is the lease" }, { opts: { projects: [{ root: L.REPO, status: "indexed", chunkCount: 0 }] } });
  G("numeric cwd with a conceptual pattern (uncaught)", { pattern: "where is the lease" }, { cwd: 4, opts: { crash: true } });
  G("numeric cwd, plain pattern", { pattern: "lease" }, { cwd: 4 });
  G("no cwd", { pattern: "where is the lease" }, { cwd: undefined, opts: { cwd: L.SUB } });
  G("relative cwd", { pattern: "where is the lease" }, { cwd: "repo", opts: { cwd: L.W } });
  G("no tool_name reads as Grep", { pattern: "where is the lease" }, { payload: { tool_name: undefined } });
  G("GMAX_HOME unset, routed store", { pattern: "where is the lease" }, {
    opts: {
      gmaxHome: "unset",
      setup: (x) => {
        x.write(path.join(L.GDIR, "stores.json"), { stores: [{ prefix: L.REPO, home: L.ALT }] });
        x.write(path.join(L.ALT, "projects.json"), [{ root: L.REPO, status: "indexed", chunkCount: 5 }]);
      },
    },
  });

  const B = (name, command, extra = {}) => add({ name: `pre-grep bash: ${name}`, hook: "pre-grep", input: bash("cwd" in extra ? extra.cwd : L.REPO, command, extra.payload), ...extra.opts });
  B("rg phrase", 'rg "session lease renewed"');
  B("rg with flags and a dir", 'rg -n "where is the lease" src');
  B("rg docs dir", 'rg "where is the lease" docs');
  B("rg docs and src", 'rg "where is the lease" docs src');
  B("rg file with an extension", 'rg "where is the lease" src/foo.ts');
  B("rg outside the cwd", 'rg "where is the lease" /etc');
  B("rg absolute inside the cwd", `rg "where is the lease" ${L.REPO}/src`);
  B("rg home path", 'rg "where is the lease" ~/x');
  B("rg -F", 'rg -F "where is the lease"');
  B("rg --fixed-strings", 'rg --fixed-strings "where is the lease"');
  B("rg --files", "rg --files");
  B("rg --type-list", "rg --type-list where is the lease");
  B("grep without -r", 'grep "where is the lease" README');
  B("grep -rn dot", 'grep -rn "where is the lease" .');
  B("grep -R -e", 'grep -R -e "where is the lease" src');
  B("grep --recursive", 'grep --recursive "where is the lease"');
  B("rg two -e", 'rg -e "where is the lease" -e other');
  B("rg --regexp=", 'rg --regexp="where is the lease"');
  B("rg --regexp value", 'rg --regexp "where is the lease"');
  B("rg dangling --regexp", "rg --regexp");
  B("rg dangling -e", "rg -e");
  B("rg -e then --regexp", 'rg -e "where is the lease" --regexp src');
  B("rg md glob", "rg -g '*.md' \"where is the lease\"");
  B("rg attached md glob", "rg -g'*.md' \"where is the lease\"");
  B("rg --glob= md", 'rg --glob=*.md "where is the lease"');
  B("rg -tmd", 'rg -tmd "where is the lease"');
  B("rg -t md", 'rg -t md "where is the lease"');
  B("rg --type md", 'rg --type md "where is the lease"');
  B("rg --include md", 'grep -r --include "*.md" "where is the lease"');
  B("rg md and ts globs", "rg -g '*.md' -g '*.ts' \"where is the lease\"");
  B("rg ts glob", "rg -g '*.ts' \"where is the lease\"");
  B("rg dangling -g", 'rg "where is the lease" -g');
  B("rg -C 3", 'rg -C 3 "where is the lease"');
  B("rg -A3", 'rg -A3 "where is the lease"');
  B("rg --max-count=", 'rg --max-count=3 "where is the lease"');
  B("later pipeline stage", 'cat x | rg "where is the lease"');
  B("first pipeline stage", 'rg "where is the lease" | head');
  B("after &&", 'cd src && rg "where is the lease"');
  B("after ||", 'false || rg "where is the lease"');
  B("after ;", 'echo hi; rg "where is the lease"');
  B("after &", 'sleep 1 & rg "where is the lease"');
  B("in parens", '(rg "where is the lease")');
  B("after a newline", 'ls\nrg "where is the lease"');
  B("env assignment", 'FOO=1 BAR=2 rg "where is the lease"');
  B("only assignments", "FOO=1 BAR=2");
  B("absolute rg", '/usr/bin/rg "where is the lease"');
  B("egrep alternation", 'egrep -r "keep.?alive|heartbeat|ping" .');
  B("grep escaped bars", 'grep -r "keep.?alive\\|heartbeat\\|ping" src');
  B("unquoted escaped spaces", "rg where\\ is\\ the\\ lease");
  B("trailing backslash", 'rg "where is the lease" \\');
  B("heredoc", 'rg "where is the lease" <<EOF\nx\nEOF');
  B("rg --", 'rg -- "where is the lease"');
  B("bare rg", "rg");
  B("logs dir", 'rg "where is the lease" logs/');
  B("tmp dir", 'rg "where is the lease" tmp');
  B("dollar path", 'rg "where is the lease" "$HOME"');
  B("json file", 'rg "where is the lease" out.json');
  B("-i", "rg -i 'where is the lease'");
  B("-ie", 'rg -ie "where is the lease"');
  B("-rFe", 'grep -rFe "where is the lease" .');
  B("README", 'rg -n "where is the lease" README');
  B("two searches, second conceptual", 'rg foo && rg "other words here now"');
  B("single quotes inside double", "rg \"where is 'the' lease\"");
  B("unterminated quote", 'rg "where is the lease');
  B("carriage return separates", 'rg\r"where is the lease"');
  B("pipe-and", 'rg "where is the lease" |& cat');
  B("not a search", "ls -la src");
  B("rg with a short pattern", "rg lease");
  B("command not a string", 17);
  B("unregistered repo", 'rg "where is the lease"', { cwd: L.OTHER });
  B("houseRules", 'rg "where is the lease"', { opts: { setup: (x) => x.write(path.join(L.GDIR, "config.json"), { houseRules: true }) } });
  B("fresh marker suppresses the hint", 'rg "where is the lease"', {
    opts: {
      setup: (x) => {
        x.write(marker(SESSION_MARK), "");
        x.age(marker(SESSION_MARK), 5 * 60_000);
      },
    },
  });
  B("old marker shows it again", 'rg "where is the lease"', {
    opts: {
      setup: (x) => {
        x.write(marker(SESSION_MARK), "old");
        x.age(marker(SESSION_MARK), 40 * 60_000);
      },
    },
  });
  B("marker from the future suppresses", 'rg "where is the lease"', {
    opts: {
      setup: (x) => {
        x.write(marker(SESSION_MARK), "");
        x.age(marker(SESSION_MARK), -60 * 60_000);
      },
    },
  });
  B("marker path is a directory", 'rg "where is the lease"', {
    opts: {
      setup: (x) => {
        x.write(path.join(marker(SESSION_MARK), "x"), "");
        x.age(marker(SESSION_MARK), 40 * 60_000);
      },
    },
  });
  B("session id punctuation", 'rg "where is the lease"', { payload: { session_id: "ab-c/d.e fé" } });
  B("no session id", 'rg "where is the lease"', { payload: { session_id: undefined } });
  B("null session id", 'rg "where is the lease"', { payload: { session_id: null } });
  B("numeric session id", 'rg "where is the lease"', { payload: { session_id: 12.5 } });
  B("array session id", 'rg "where is the lease"', { payload: { session_id: ["a", null, ["b", "c"]] } });
  B("object session id", 'rg "where is the lease"', { payload: { session_id: { a: 1 } } });
  B("boolean session id", 'rg "where is the lease"', { payload: { session_id: false } });
  B("TMPDIR with a trailing slash", 'rg "where is the lease"', { opts: { env: { TMPDIR: `${L.TMP}/` } } });
  B("TMPDIR unset uses TMP", 'rg "where is the lease"', { opts: { env: { TMPDIR: undefined, TMP: L.TMP } } });
  B("TMPDIR empty uses TEMP", 'rg "where is the lease"', { opts: { env: { TMPDIR: "", TEMP: `${L.TMP}` } } });
  B("numeric cwd in a path check", `rg "where is the lease" ${L.REPO}/x`, { cwd: 4 });
  B("numeric cwd, conceptual (uncaught)", 'rg "where is the lease"', { cwd: 4, opts: { crash: true } });
  return cases;
}

export function CHAINS(ctx) {
  const { L } = ctx;
  const c = {
    name: "chain",
    hook: "activity",
    input: { session_id: SESSION, cwd: L.REPO, hook_event_name: "UserPromptSubmit", prompt: "hi" },
    cwd: L.PLAIN,
    gmaxHome: "primary",
    daemon: "ok",
    projects: [{ root: L.REPO, status: "indexed", chunkCount: 3 }],
  };
  return [
    { case: c, first: "node", second: "rust" },
    { case: c, first: "rust", second: "node" },
  ];
}

export const TIMING = [
  ["start", "start: indexed repo, daemon up, lease taken"],
  ["stop", "stop: releases the lease"],
  ["cwd-changed", "cwd-changed: repo to nested project"],
  ["subagent-start", "subagent-start: general-purpose in an indexed repo"],
  ["pre-grep", "pre-grep grep: question"],
  ["pre-grep (bash)", "pre-grep bash: rg phrase"],
  ["activity", "activity: prompt takes the lease"],
  ["activity (throttled)", "activity: fresh state skips the daemon"],
  ["repo-status", "repo-status: run directly"],
  ["watch-lease", "watch-lease: run directly"],
];
