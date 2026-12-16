// Paired contracts for the installer changes in the native CLI. Expected
// assets come from the pinned reference and the repository's source templates.
import * as fs from "node:fs";
import * as path from "node:path";

const EMPTY_JSON = "SyntaxError: Unexpected end of JSON input";
const BAD_JSON = "Expected property name or '}' in JSON at position 2 (line 1 column 3)";
const CLAUDE_LIST = "claude plugin marketplace list --json";
const PLUGIN_LIST = "claude plugin list --json";
const CODEX_LIST = "codex mcp list --json";
const CODEX_ADD = "codex mcp add gmax -- gmax mcp";
const CODEX_READY = "✅ gmax MCP registration ready (existing options preserved)";
const CODEX_FAILED = `❌ Error installing Codex plugin: ${EMPTY_JSON}`;
const ADD_ALL = "gmax plugin add — detecting clients...\n\n";
const CLAUDE_DONE = [
  "✅ Successfully refreshed the gmax plugin for Claude Code", "", "Next steps:",
  "1. Restart Claude Code if it's running",
  "2. In a repo gmax has not indexed, your agent asks once whether to index it (`gmax add`); a no is remembered (`gmax decline`)",
  "3. The plugin starts the gmax MCP server (core tools, semantic_search first) and its hooks point the agent at it",
  "", "To update the plugin after upgrading gmax:", "  gmax install-claude-code",
];
const TROUBLESHOOTING = ["", "Troubleshooting:",
  "- Ensure you have Claude Code version 2.0.36 or higher installed",
  "- Try running: claude plugin marketplace list"];
const SKILL = "plugins/grepmax/skills/grepmax/SKILL.md";
const CODEX_AGENTS = "home/.codex/AGENTS.md";
const OC = "home/.config/opencode";
const TOOL = `${OC}/tool/gmax.ts`;
const PLUGIN = `${OC}/plugins/gmax.ts`;
const LEGACY = `${OC}/plugin/gmax.ts`;
const CONFIG = `${OC}/opencode.json`;
const DROID = "home/.factory";
const lines = entries => entries.length ? `${entries.join("\n")}\n` : "";
const opencodeTemplate = name => fs.readFileSync(new URL(`../../../src/cli/admin/opencode-${name}.txt`, import.meta.url), "utf8");
const source = (root, name) => fs.readFileSync(path.join(root, "src", "commands", `${name}.ts`), "utf8");
const asset = (root, name) => fs.readFileSync(path.join(root, name), "utf8");
const mode = defaultMode => (defaultMode & ~process.umask()).toString(8);
const regular = body => `[${mode(0o666)}] ${body}`;
const directory = () => `<dir ${mode(0o777)}>`;
const absent = "<absent>";

// Read a static template from the pinned installer without evaluating its code.
function pinnedTemplate(sourceText, declaration, gmaxBin) {
  const start = sourceText.indexOf(declaration);
  const match = start < 0 ? null : /^`((?:\\[\s\S]|[^`\\])*)`/.exec(sourceText.slice(start + declaration.length));
  if (!match) throw new Error(`Pinned installer template missing after ${declaration}`);
  return match[1].replace(/\$\{gmaxBin\}|\\[`$]/g, token =>
    token === "${gmaxBin}" ? gmaxBin : token.slice(1));
}

export function nativeOpenCodeEntry(root, stub) {
  const releases = path.dirname(root);
  if (!releases.endsWith("/lib/gmax/releases")) return stub;
  const entry = path.resolve(releases, "../../..", "bin/gmax");
  try {
    return fs.realpathSync(entry) === path.join(root, "bin/gmaxd") ? entry : stub;
  } catch (e) {
    if (["ENOENT", "ENOTDIR", "EACCES", "ELOOP"].includes(e.code)) return stub;
    throw e;
  }
}

function checkFile(pair, misses, file, nodeValue, rustValue = nodeValue) {
  pair.checked.add(file);
  for (const [side, run, expected] of [["node", pair.node, nodeValue], ["rust", pair.rust, rustValue]]) {
    if ((run.files[file] ?? absent) !== expected) misses.push(`${side} ${file} contents or mode`);
  }
}

function checkOtherFiles(pair, misses) {
  for (const { file } of pair.fileDiffs) {
    if (!pair.checked.has(file)) misses.push(`unexpected file delta ${file}`);
  }
}

const opencodeConfigs = {
  "install-opencode fresh": absent,
  "install-opencode legacy and stale mcp": JSON.stringify({ $schema: "s", mcp: { other: { type: "local" } }, z: 1 }, null, 2),
  "install-opencode mcp without gmax": '{"mcp":{"gmax":false}}',
  "install-opencode bad config": "{",
  "install-opencode empty config": "",
  "install-opencode null config": "null",
  "plugin add opencode": absent,
};
const legacyOpenCodeCase = "install-opencode legacy and stale mcp";

function checkOpenCode(pair, misses) {
  const { c, reference, candidate, node, rust, stub } = pair;
  const legacy = c.name === legacyOpenCodeCase;
  const nativeEntry = nativeOpenCodeEntry(candidate.root, stub);
  const referenceSource = source(reference.root, "opencode");
  const common = opencodeTemplate("common").replace("@GMAX_BIN@", () => JSON.stringify(nativeEntry));
  for (const [file, kind, signature] of [
    [TOOL, "tool", "function buildShimContent(gmaxBin: string)"],
    [PLUGIN, "plugin", "function buildPluginContent(gmaxBin: string)"],
  ]) {
    const start = referenceSource.indexOf(signature);
    const pinned = pinnedTemplate(start < 0 ? "" : referenceSource.slice(start), "return ", stub);
    const native = `${common}\n${opencodeTemplate(kind)}`;
    checkFile(pair, misses, file, regular(pinned), regular(native));
  }
  // Keep the V2 host contract checked independently of the exact asset bytes.
  for (const snippet of [
    '["hook", "opencode-skill"]', '["hook", "opencode-" + action]',
    "async setup(ctx: any)", "const cwd = ctx.location.directory;", "await ctx.tool.transform(",
    'name: "gmax", description', "search(argv, cwd, context.signal)",
    'await lease("start", cwd, id)', 'return () => lease("stop", cwd, id)',
  ]) {
    if (!rust.files[PLUGIN]?.includes(snippet)) misses.push(`rust OpenCode V2 contract missing ${snippet}`);
  }
  for (const dir of ["home/.config/", `${OC}/`, `${OC}/tool/`, `${OC}/plugins/`]) {
    checkFile(pair, misses, dir, directory());
  }
  checkFile(pair, misses, `${OC}/plugin/`, legacy ? directory() : absent);
  checkFile(pair, misses, LEGACY, absent);
  const config = opencodeConfigs[c.name] ?? absent;
  checkFile(pair, misses, CONFIG, config === absent ? absent : regular(config));
  for (const [side, run] of [["node", node], ["rust", rust]]) {
    for (const file of Object.keys(run.files)) {
      if (file.startsWith(`${OC}/`) && !pair.checked.has(file)) misses.push(`${side} unexpected OpenCode file ${file}`);
    }
  }
}

function opencodeOutput(entry, legacy) {
  return lines([
    ...(legacy ? [`Deleted legacy plugin at <W>/${LEGACY}`] : []),
    `   Resolved gmax binary: ${entry}`,
    `✅ Created tool shim at <W>/${TOOL}`, `✅ Created plugin at <W>/${PLUGIN}`,
    ...(legacy ? [`✅ Removed stale MCP registration from <W>/${CONFIG}`] : []),
  ]);
}

const invalidList = "Error: Unexpected Claude marketplace list response; configuration preserved";
const claudeCases = {
  "install-claude-code fresh": { action: "fresh" },
  "install-claude-code user update": { action: "user" },
  "install-claude-code project update": { action: "project" },
  "install-claude-code project missing": { action: "list", error: "Error: Missing gmax installation project; configuration preserved" },
  "install-claude-code no scope": { action: "list", error: "Error: Unknown gmax installation scope; configuration preserved" },
  "install-claude-code managed only": { action: "managed" },
  "install-claude-code empty output": { action: "invalid", error: EMPTY_JSON, defaultStub: true },
  "install-claude-code bad shape": { action: "invalid", error: invalidList },
  "install-claude-code empty name": { action: "invalid", error: invalidList },
  "install-claude-code bad json": { action: "invalid", error: `SyntaxError: ${BAD_JSON}` },
  "install-claude-code add fails": { action: "add-fails" },
  "plugin add claude fails": { action: "invalid", error: EMPTY_JSON, defaultStub: true },
  "plugin install-claude-code no claude": { action: "missing" },
  "plugin add all default stubs": { action: "invalid", error: EMPTY_JSON, defaultStub: true, all: true, codex: "failed", droid: "present" },
  "plugin add all": { action: "add", all: true, codex: "ready", droid: "installed" },
  "plugin add all droid fails": { action: "add", all: true, codex: "ready", droid: "malformed" },
  "plugin add all claude fails": { action: "invalid", error: EMPTY_JSON, all: true, codex: "ready", droid: "missing" },
};

// Node adds frames to Claude's structured diagnostics; compare the complete
// message and data around them, allowing only frames from this call chain.
function claudeDiagnostic(stderr, expected, reference) {
  const body = stderr.split("\n");
  const start = expected.split("\n").findIndex((line, i) => i > 1 && (line === "" || line.startsWith("  ")));
  if (!body[start]?.startsWith("    at ")) return null;
  const file = `${reference.root}/dist/commands/claude-code.js`;
  let end = start;
  while (body[end]?.startsWith("    at ")) {
    const frame = body[end].slice(7).replace(/ \{$/, "");
    const referenceFrame = frame.indexOf(file);
    if (referenceFrame >= 0) {
      if (!/^(?:|(?:parseList|fulfilled) \()$/.test(frame.slice(0, referenceFrame)) ||
          !/^:\d+:\d+\)?$/.test(frame.slice(referenceFrame + file.length))) return null;
    } else if (!/^(?:(?:JSON\.parse|Generator\.next) \(<anonymous>\)|[\w.<>]+ \(node:(?:internal\/(?:errors|child_process|process\/task_queues)|child_process|events|net):\d+:\d+\))$/.test(frame)) {
      return null;
    }
    end++;
  }
  const hasProps = body[end]?.startsWith("  ");
  if (body[end - 1].endsWith(" {") !== hasProps || body.slice(start, end - 1).some(line => line.endsWith(" {"))) return null;
  return [...body.slice(0, start), ...body.slice(end)].join("\n");
}

function claudeResult(spec, root, W) {
  const { action } = spec;
  const out = [`Installing plugin from ${root}`];
  const calls = [];
  const call = (command, cwd = "neutral") => calls.push(spec.defaultStub ? command : `${command} [${W}/${cwd}]`);
  const add = `claude plugin marketplace add ${root}`;
  let error = spec.error;
  let stderr = "";
  if (action !== "missing") call(CLAUDE_LIST);
  if (!["missing", "invalid"].includes(action)) call(PLUGIN_LIST);
  switch (action) {
    case "missing":
      error = lines([
        "Error: spawn claude ENOENT", "  errno: -2,", "  code: 'ENOENT',", "  syscall: 'spawn claude',", "  path: 'claude',",
        "  spawnargs: [ 'plugin', 'marketplace', 'list', '--json' ],", `  cmd: '${CLAUDE_LIST}',`, "  stdout: '',", "  stderr: ''", "}",
      ]).trimEnd();
      break;
    case "add-fails":
      call(add);
      error = lines([`Error: Command failed: ${add}`, "boom", "  code: 3,", "  killed: false,", "  signal: null,",
        `  cmd: ${quoteInspect(add)},`, "  stdout: 'partial\\n',", "  stderr: 'boom'", "}"]).trimEnd();
      break;
    case "fresh":
    case "add":
      call(add);
      call("claude plugin install grepmax@grepmax --scope user");
      if (action === "fresh") { out.push("added"); stderr = "note\n"; }
      out.push("✔ Marketplace registered (local)", ...CLAUDE_DONE);
      break;
    case "user":
    case "project":
      call("claude plugin marketplace update grepmax");
      call("claude plugin update grepmax@grepmax --scope user");
      if (action === "project") call("claude plugin update grepmax@grepmax --scope project", "repo");
      if (action === "user") out.push("refreshed");
      out.push("✔ Marketplace refreshed (existing source preserved)");
      if (action === "user") out.push("done");
      out.push(...CLAUDE_DONE);
      break;
    case "managed":
      out.push("gmax is managed by your administrator; installation preserved.");
      break;
  }
  if (error) stderr = lines(["❌ Error installing plugin:", error, ...TROUBLESHOOTING]);
  return { stdout: lines(out), stderr, calls, error: Boolean(error), code: error ? 1 : 0 };
}

function quoteInspect(value) {
  // Paths in diagnostics are printed by Node's util.inspect and Rust's js_quote.
  const quote = ["'", '"', "`"].find(q => !value.includes(q)) ?? "'";
  const escaped = value.replace(/[\\\n\r\t]/g, ch => ({ "\\": "\\\\", "\n": "\\n", "\r": "\\r", "\t": "\\t" })[ch]);
  return `${quote}${escaped.replaceAll(quote, `\\${quote}`)}${quote}`;
}

function checkRun(misses, side, run, expected, reference) {
  if (run.code !== expected.code || run.signal) misses.push(`${side} exit`);
  if (run.handoffs.length) misses.push(`${side} Node handoff`);
  if (run.stdout !== expected.stdout) misses.push(`${side} stdout`);
  const stderr = reference ? claudeDiagnostic(run.stderr, expected.stderr, reference) : run.stderr;
  if (stderr !== expected.stderr) misses.push(`${side} stderr`);
}

function codexOutput() {
  return lines([CODEX_READY, `✅ gmax skill instructions written to <W>/${CODEX_AGENTS}`]);
}

function codexSkill(skill, prefix = "") {
  return `${prefix}<!-- gmax:start -->\n${skill.trim()}\n<!-- gmax:end -->`;
}

const nativeSkill = () => fs.readFileSync(new URL(`../../../../../${SKILL}`, import.meta.url), "utf8");

function checkDroid(pair, misses, state) {
  const { reference, stub, W } = pair;
  checkFile(pair, misses, `${DROID}/`, state === "missing" ? absent : directory());
  const installed = state === "installed";
  const hooks = `${DROID}/hooks/gmax`;
  for (const dir of [`${DROID}/hooks/`, `${hooks}/`]) {
    checkFile(pair, misses, dir, installed ? directory() : absent, absent);
  }
  const droid = installed ? source(reference.root, "droid") : null;
  for (const [name, binding] of [["gmax_start.js", "startScript"], ["gmax_stop.js", "stopScript"]]) {
    const script = installed ? regular(pinnedTemplate(droid, `const ${binding} = `, stub).trim()) : absent;
    checkFile(pair, misses, `${hooks}/${name}`, script, absent);
  }
  for (const dir of [`${DROID}/skills/`, `${DROID}/skills/gmax/`]) {
    checkFile(pair, misses, dir, installed ? directory() : absent);
  }
  checkFile(pair, misses, `${DROID}/skills/gmax/SKILL.md`,
    installed ? regular(asset(reference.root, SKILL).trim()) : absent,
    installed ? regular(nativeSkill().trim()) : absent);
  const flags = { enableHooks: true, allowBackgroundProcesses: true };
  const entry = command => ({ type: "command", command, timeout: 10 });
  const settingsHooks = (start, stop) => ({
    SessionStart: [{ matcher: "startup|resume", hooks: [entry(start)] }],
    SessionEnd: [{ hooks: [entry(stop)] }],
  });
  const json = body => regular(JSON.stringify(body, null, 2));
  const unchanged = state === "malformed" ? regular("{ nope") : absent;
  checkFile(pair, misses, `${DROID}/settings.json`, installed ? json({ ...flags,
    hooks: settingsHooks(`node "${W}/${hooks}/gmax_start.js"`, `node "${W}/${hooks}/gmax_stop.js"`),
  }) : unchanged, installed ? json({ hooks: settingsHooks("gmax hook droid-start", "gmax hook droid-stop"),
    ...flags,
  }) : unchanged);
}

function combinedResult(pair, spec, result, entry) {
  result.stdout = ADD_ALL + result.stdout + opencodeOutput(entry, false);
  const record = command => spec.defaultStub ? command : `${command} [${pair.W}/neutral]`;
  result.calls.push(record(CODEX_LIST));
  if (spec.codex === "failed") {
    result.stderr += lines([CODEX_FAILED]);
    return;
  }
  result.calls.push(record(CODEX_ADD));
  result.stdout += codexOutput();
  if (spec.droid === "installed") result.stdout += "✅ gmax installed for Factory Droid (Hooks + Skill)\n";
  if (spec.droid === "missing") result.stdout += "  skip  Factory Droid — not found\n";
  if (spec.droid === "malformed") {
    result.stderr += `  FAIL  Factory Droid — Refusing to touch <W>/${DROID}/settings.json: it contains invalid JSON (${BAD_JSON}). Fix or remove the file, then re-run.\n`;
  }
  result.stdout += `\n${spec.droid === "installed" ? 4 : 3} plugin(s) installed.\n`;
}

function adapterPair(args) {
  return { ...args, stub: path.join(path.dirname(args.bin), "stubs", "gmax"), checked: new Set() };
}

export function adapterExpectation(args) {
  const { c, node, rust, reference, candidate, W } = args;
  const claude = Object.hasOwn(claudeCases, c.name) ? claudeCases[c.name] : null;
  const opencode = Object.hasOwn(opencodeConfigs, c.name);
  const alias = c.name === "install-codex registered via grepmax";
  if (!claude && !opencode && !alias) return null;

  const pair = adapterPair(args);
  const misses = [];
  let reason;
  if (opencode || claude?.all) checkOpenCode(pair, misses);
  if (claude) {
    reason = claude.all ? "Bundled Claude marketplace and native OpenCode and Droid adapters" : "Bundled Claude marketplace source and native diagnostics";
    const expectedNode = claudeResult(claude, reference.root, W);
    const expectedRust = claudeResult(claude, candidate.root, W);
    if (claude.all) {
      combinedResult(pair, claude, expectedNode, pair.stub);
      combinedResult(pair, claude, expectedRust, nativeOpenCodeEntry(candidate.root, pair.stub));
      checkDroid(pair, misses, claude.droid);
      const codex = claude.codex === "ready";
      checkFile(pair, misses, "home/.codex/", codex ? directory() : absent);
      checkFile(pair, misses, CODEX_AGENTS, codex ? regular(codexSkill(asset(reference.root, SKILL))) : absent,
        codex ? regular(codexSkill(nativeSkill())) : absent);
    }
    const log = expected => expected.calls.length ? regular(lines(expected.calls)) : absent;
    checkFile(pair, misses, "stub-calls.log", log(expectedNode), log(expectedRust));
    checkRun(misses, "node", node, expectedNode, expectedNode.error ? reference : undefined);
    checkRun(misses, "rust", rust, expectedRust);
  } else if (opencode) {
    reason = "Native OpenCode V1 shim and V2 plugin";
    const legacy = c.name === legacyOpenCodeCase;
    checkRun(misses, "node", node, { code: 0, stdout: opencodeOutput(pair.stub, legacy), stderr: "" });
    checkRun(misses, "rust", rust, { code: 0, stdout: opencodeOutput(nativeOpenCodeEntry(candidate.root, pair.stub), legacy), stderr: "" });
    checkFile(pair, misses, "stub-calls.log", absent);
  } else {
    reason = "Codex preserves the installed grepmax MCP command alias";
    checkRun(misses, "node", node, { code: 1, stdout: "",
      stderr: "❌ Error installing Codex plugin: Error: Existing gmax MCP launch differs; review it before replacing\n" });
    checkRun(misses, "rust", rust, { code: 0, stdout: codexOutput(), stderr: "" });
    checkFile(pair, misses, "home/.codex/", directory());
    checkFile(pair, misses, CODEX_AGENTS, regular("notes\n"), regular(codexSkill(nativeSkill(), "notes\n\n")));
    checkFile(pair, misses, "stub-calls.log", regular(`${CODEX_LIST} [${W}/neutral]\n`));
  }
  checkOtherFiles(pair, misses);
  return { reason, misses };
}

const setupCases = new Set(["setup second read yes", "setup second read enter", "setup standard gpu stored"]);

export function setupAdapterMisses(args) {
  if (!setupCases.has(args.c.name)) return [];
  const pair = adapterPair(args);
  const misses = [];
  checkOpenCode(pair, misses);
  checkFile(pair, misses, "stub-calls.log", regular(lines([CLAUDE_LIST, CODEX_LIST])));
  checkFile(pair, misses, "home/.codex/", absent);
  checkOtherFiles(pair, misses);
  return misses;
}
