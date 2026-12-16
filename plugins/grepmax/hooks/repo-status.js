// Shared by packaged hooks, the lightweight CLI path and the MCP adapter.
// Built-ins only: discovery must never open a store, take a watch lease or start
// a daemon/model. Registry counts are cached evidence, not a freshness check.
const fs = require("node:fs");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");

const { assertOrdinaryStore, ordinaryStore, readRoutes, REFUSAL } = require("./store-policy");
const PRIMARY_HOME = path.join(os.homedir(), ".gmax");
const MAX_METADATA_BYTES = 1024 * 1024;

function readJson(file) {
  assertOrdinaryStore(file);
  const fd = fs.openSync(file, "r");
  try {
    const stat = fs.fstatSync(fd);
    if (!stat.isFile() || stat.size > MAX_METADATA_BYTES)
      throw new Error("metadata unavailable");
    const buffer = Buffer.alloc(MAX_METADATA_BYTES + 1);
    const size = fs.readSync(fd, buffer, 0, buffer.length, 0);
    if (size > MAX_METADATA_BYTES) throw new Error("metadata too large");
    return JSON.parse(buffer.toString("utf8", 0, size));
  } finally {
    fs.closeSync(fd);
  }
}

function canonical(dir) {
  try {
    return fs.realpathSync(dir);
  } catch {
    return path.resolve(dir);
  }
}

function within(root, dir) {
  const rel = path.relative(root, dir);
  return (
    rel === "" ||
    (rel !== ".." && !rel.startsWith(`..${path.sep}`) && !path.isAbsolute(rel))
  );
}

function repoRootFor(dir) {
  for (let current = dir; ; current = path.dirname(current)) {
    if (fs.existsSync(path.join(current, ".git"))) return current;
    if (current === path.dirname(current)) return dir;
  }
}

function selectedHome(cwd) {
  if (process.env.GMAX_HOME) return path.resolve(process.env.GMAX_HOME);
  const routes = readRoutes(path.join(PRIMARY_HOME, "stores.json"));
  const matches = routes.filter((entry) =>
    within(canonical(entry.prefix), cwd),
  );
  matches.sort(
    (a, b) => canonical(b.prefix).length - canonical(a.prefix).length,
  );
  return matches.length ? matches[0].home : PRIMARY_HOME;
}

// Machine-wide settings live in the primary home (or GMAX_HOME when set).
function settingsHome() {
  return process.env.GMAX_HOME
    ? path.resolve(process.env.GMAX_HOME)
    : PRIMARY_HOME;
}

// `houseRules: true` in config.json restores the stricter session text some
// machines want: no indexing without separate authorization, no service starts
// during discovery, no MCP claims. Off by default.
function readHouseRules() {
  if (!ordinaryStore(settingsHome())) return false;
  try {
    return (
      readJson(path.join(settingsHome(), "config.json")).houseRules === true
    );
  } catch {
    return false;
  }
}

// Repos the person said not to index, kept next to projects.json so later
// sessions stop asking. `gmax add` clears an entry.
const DECLINED_FILE = "declined.json";

function readDeclined(home) {
  try {
    const data = readJson(path.join(home, DECLINED_FILE));
    return Array.isArray(data?.roots)
      ? data.roots.filter(
          (root) => typeof root === "string" && path.isAbsolute(root),
        )
      : [];
  } catch {
    return [];
  }
}

function writeDeclined(home, roots) {
  fs.mkdirSync(home, { recursive: true });
  const file = path.join(home, DECLINED_FILE);
  const tmp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, `${JSON.stringify({ roots }, null, 2)}\n`);
  fs.renameSync(tmp, file);
}

function isDeclined(home, cwd) {
  return readDeclined(home).some((root) => within(canonical(root), cwd));
}

function recordDeclined(dir = process.cwd()) {
  const root = repoRootFor(canonical(dir));
  const home = selectedHome(root);
  assertOrdinaryStore(home);
  const roots = readDeclined(home);
  if (!roots.includes(root)) writeDeclined(home, [...roots, root]);
  return { root, home };
}

function clearDeclined(dir, home = selectedHome(canonical(dir))) {
  const root = canonical(dir);
  assertOrdinaryStore(home);
  const roots = readDeclined(home);
  const kept = roots.filter((entry) => !within(root, canonical(entry)));
  if (kept.length !== roots.length) writeDeclined(home, kept);
  return roots.length - kept.length;
}

function readRepoStatus(dir = process.cwd()) {
  const cwd = canonical(dir);
  const result = {
    schemaVersion: 1,
    cwd,
    repoRoot: repoRootFor(cwd),
    matchedRoot: null,
    indexState: "unknown",
    source: "registry",
    cachedChunks: null,
    storeHome: null,
    daemon: { state: "unobserved" },
    mcp: "client_catalog_required",
    cliHint: null,
    declined: false,
    houseRules: readHouseRules(),
  };
  try {
    if (!fs.statSync(cwd).isDirectory()) return result;
    const home = selectedHome(cwd);
    if (!ordinaryStore(home)) {
      result.indexState = "store_unavailable";
      return result;
    }
    result.storeHome = home;
    // A missing secondary store is not evidence that its repo is unregistered.
    if (home !== PRIMARY_HOME && !fs.existsSync(home)) {
      result.indexState = "store_unavailable";
      return result;
    }
    let projects;
    try {
      projects = readJson(path.join(home, "projects.json"));
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
      result.indexState = "not_registered";
      result.declined = isDeclined(home, cwd);
      return result;
    }
    if (
      !Array.isArray(projects) ||
      projects.some(
        (entry) =>
          !entry ||
          typeof entry.root !== "string" ||
          !path.isAbsolute(entry.root) ||
          (entry.status !== undefined &&
            !["indexed", "registered", "pending", "error"].includes(entry.status)) ||
          (entry.chunkCount !== undefined &&
            (!Number.isFinite(entry.chunkCount) || entry.chunkCount < 0)),
      )
    )
      throw new Error("invalid registry");
    const matches = projects.filter((entry) =>
      within(canonical(entry.root), cwd),
    );
    matches.sort((a, b) => canonical(b.root).length - canonical(a.root).length);
    const project = matches[0];
    if (!project) {
      result.indexState = "not_registered";
      result.declined = isDeclined(home, cwd);
      return result;
    }
    result.matchedRoot = project.root;
    result.indexState = project.status ?? "legacy_unknown";
    result.cachedChunks = project.chunkCount ?? null;
    if (result.indexState === "indexed" && result.cachedChunks !== 0)
      result.cliHint = `gmax "<concept>" --root '${project.root.replace(/'/g, "'\\''")}' --agent`;
    return result;
  } catch (error) {
    result.indexState = error?.message === REFUSAL
      ? "store_unavailable"
      : "metadata_unavailable";
    return result;
  }
}

function probeDaemon(home, root) {
  return new Promise((resolve) => {
    const socket = net.connect(path.join(home, "daemon.sock"));
    let settled = false;
    let buffer = "";
    let migration;
    const finish = (state) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      socket.destroy();
      resolve(migration ? { state, migration } : { state });
    };
    const timer = setTimeout(() => finish("unavailable"), 400);
    socket.on("connect", () => socket.write('{"cmd":"ping"}\n'));
    socket.on("data", (chunk) => {
      buffer += chunk;
      if (buffer.length > 16384) return finish("unavailable");
      const newline = buffer.indexOf("\n");
      if (newline < 0) return;
      try {
        const response = JSON.parse(buffer.slice(0, newline));
        const migrating = Array.isArray(response.embeddingMigrations)
          ? response.embeddingMigrations.find((entry) => entry?.root === root)
          : undefined;
        if (migrating)
          migration = {
            filesDone: migrating.filesDone ?? null,
            filesLeft: migrating.filesLeft ?? null,
          };
        finish(
          !response.ok
            ? "unavailable"
            : response.ready === false
              ? "initializing"
              : response.service?.mode === "paused"
                ? "paused"
                : response.ready === true
                  ? "ready"
                  : "legacy_unknown",
        );
      } catch {
        finish("unavailable");
      }
    });
    socket.on("error", (error) =>
      finish(
        ["ENOENT", "ECONNREFUSED"].includes(error.code)
          ? "offline"
          : ["EACCES", "EPERM"].includes(error.code)
            ? "denied"
            : "unavailable",
      ),
    );
    socket.on("end", () => finish("unavailable"));
  });
}

async function getRepoStatus(dir = process.cwd()) {
  const status = readRepoStatus(dir);
  if (
    status.matchedRoot &&
    status.storeHome === PRIMARY_HOME &&
    !process.env.GMAX_SECONDARY_STORE
  ) {
    try {
      const probe = await probeDaemon(status.storeHome, status.matchedRoot);
      status.daemon = { state: probe.state };
      if (probe.migration) status.embeddingMigration = probe.migration;
    } catch {
      status.daemon = { state: "unavailable" };
    }
  }
  // Secondary stores deliberately have no resident daemon.
  return status;
}

function statusLine(status) {
  return `Gmax current repo: ${JSON.stringify(status.repoRoot)}; index=${status.indexState}; matchedRoot=${JSON.stringify(status.matchedRoot)}; daemon=${status.daemon.state}.`;
}

function formatHouseContext(status, options) {
  const lines = [statusLine(status)];
  if (status.indexState === "not_registered")
    lines.push(
      "Gmax is not set up for this repo. Other registered projects do not cover it; do not silently search another project. Adding/indexing requires separate authorization.",
    );
  else if (status.indexState === "registered")
    lines.push("Registered without indexing. Do not run gmax index without explicit permission.");
  else if (status.indexState === "indexed")
    lines.push(
      `Registry reports indexed${status.cachedChunks === null ? "" : ` (${status.cachedChunks} cached chunks)`}.`,
    );
  else
    lines.push(
      "Current-repo search readiness is unverified. Pending, error, offline and legacy/unknown metadata do not mean the repo is not set up.",
    );
  lines.push(
    "MCP attachment is client-owned: use a Gmax tool only if it is advertised in your actual tool catalog. This hook/CLI hint does not register an MCP server.",
  );
  if (status.embeddingMigration) lines.push(migrationLine(status));
  if (
    status.daemon.state === "offline" ||
    status.daemon.state === "paused" ||
    status.daemon.state === "initializing"
  )
    lines.push(
      "Daemon state does not establish query readiness. Do not start services or load models as part of discovery/status.",
    );
  if (status.cliHint && !options.session)
    lines.push(
      `This repo has a semantic index: for questions about where or how something happens when you do not know the exact name, run ${status.cliHint.replace("<concept>", "<question in plain words>")} first, then Read the file:line pointers it returns. Use Grep for exact names and rg for literal text/files. See the grepmax skill or gmax help-agent for result notation.`,
    );
  return lines.join("\n");
}

function migrationLine(status) {
  const { filesDone, filesLeft } = status.embeddingMigration;
  const counts =
    filesDone === null || filesLeft === null
      ? "counting files"
      : `${filesDone} files done, ${filesLeft} left`;
  return `Index is migrating to a new embedding generation (${counts}); search answers from old and new rows and may be incomplete until it finishes.`;
}

function shellQuote(value) {
  return `'${String(value).replace(/'/g, "'\\''")}'`;
}

// The hooks and the MCP server instructions split the text so each agent
// reads it once: the hooks carry this status, and the instructions (which
// main sessions and subagents both get) carry the semantic-index advice.
// `session` (SessionStart, CwdChanged) leaves that advice out. `subagent`
// is the status line alone, plus, for a repo with no index, the line telling
// it not to index: only the main session can put that question to the person.
// `noPerson` is a session with no person at it (see noPersonAt): it gets the
// same not-to-index line in place of the question.
function formatRepoContext(status, options = {}) {
  if (options.subagent) {
    const line =
      status.indexState !== "not_registered"
        ? null
        : status.houseRules
          ? "Gmax is not set up for this repo. Other registered projects do not cover it; do not silently search another project. Adding/indexing requires separate authorization."
          : "gmax (search code by meaning) has not indexed this repo. Use Grep and rg here. Do not run gmax add: whether to index is the person's choice, asked in the main session.";
    return line ? `${statusLine(status)}\n${line}` : statusLine(status);
  }
  if (status.houseRules) return formatHouseContext(status, options);
  const lines = [statusLine(status)];
  const root = shellQuote(status.repoRoot);
  if (status.indexState === "not_registered") {
    if (status.declined)
      lines.push(
        "gmax (search code by meaning) has not indexed this repo, and the person chose not to index it. Use Grep and rg. Do not offer to index it again unless they ask.",
      );
    else if (options.noPerson)
      lines.push(
        "gmax (search code by meaning) has not indexed this repo. Use Grep and rg here. Do not run gmax add: whether to index is the person's choice, and no person is at this session to ask.",
      );
    else
      lines.push(
        `gmax has not indexed this repo. gmax searches code by meaning, which answers "where is X" or "how does Y happen" questions when you do not know the names to grep for. Ask the person once whether to index this repo with gmax (it runs locally; the first index of a large repo can take a while). If they say yes, run gmax add ${root} (if the gmax command is missing, restore the gmax command to PATH). If they say no, run gmax decline ${root} so later sessions do not ask again. Do not index without a yes; until then use Grep and rg.`,
      );
  } else if (status.indexState === "registered")
    lines.push("Registered without indexing. Do not run gmax index without explicit permission.");
  else if (status.indexState === "indexed")
    lines.push(
      `Registry reports indexed${status.cachedChunks === null ? "" : ` (${status.cachedChunks} cached chunks)`}. Counts are cached and do not prove the index is current.`,
    );
  else
    lines.push(
      "Current-repo search readiness is unverified. Pending, error, offline and legacy/unknown metadata do not mean the repo is not set up; if a search fails, use Grep.",
    );
  if (status.embeddingMigration) lines.push(migrationLine(status));
  if (
    status.daemon.state === "offline" ||
    status.daemon.state === "paused" ||
    status.daemon.state === "initializing"
  )
    lines.push(
      `Daemon state does not establish query readiness: the gmax daemon is ${status.daemon.state}, so a search may be slow or fail until it is running.`,
    );
  if (status.cliHint && !options.session)
    lines.push(
      `This repo has a semantic index: for questions about where or how something happens when you do not know the exact name, search it first with the gmax semantic_search tool if it is in your tool list, otherwise run ${status.cliHint.replace("<concept>", "<question in plain words>")}. Then Read the file:line pointers it returns. Use Grep for exact names and rg for literal text/files. See the grepmax skill or gmax help-agent for result notation.`,
    );
  return lines.join("\n");
}

async function runStatusCli(args) {
  let cwd = process.cwd();
  let json = false;
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--current" || arg === "--agent") continue;
    if (arg === "--json") {
      json = true;
      continue;
    }
    if (arg === "--cwd" && args[i + 1]) {
      cwd = args[++i];
      continue;
    }
    process.stderr.write(
      "Usage: gmax status --current [--cwd <directory>] [--json|--agent]\n",
    );
    process.exitCode = 2;
    return;
  }
  const status = await getRepoStatus(cwd);
  process.stdout.write(
    `${json ? JSON.stringify(status) : formatRepoContext(status)}\n`,
  );
}

// Claude Code names how a session was launched in CLAUDE_CODE_ENTRYPOINT,
// which its hooks inherit: `sdk-cli` is the CLI run with no terminal (-p or
// piped), so no person is there to answer. The Agent SDK's values (`sdk-ts`,
// `sdk-py`) keep the question, because an SDK app can have a person at it, and
// so does any other value, or none.
function noPersonAt(env = process.env) {
  return env.CLAUDE_CODE_ENTRYPOINT === "sdk-cli";
}

module.exports = {
  readRepoStatus,
  getRepoStatus,
  formatRepoContext,
  noPersonAt,
  runStatusCli,
  recordDeclined,
  clearDeclined,
};
