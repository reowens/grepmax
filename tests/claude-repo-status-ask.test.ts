import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import {
  afterAll,
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from "vitest";

const home = vi.hoisted(() => {
  const nodeFs = require("node:fs") as typeof import("node:fs");
  const nodeOs = require("node:os") as typeof import("node:os");
  const nodePath = require("node:path") as typeof import("node:path");
  return nodeFs.realpathSync(
    nodeFs.mkdtempSync(nodePath.join(nodeOs.tmpdir(), "gmax-ask-home-")),
  );
});

vi.mock("../src/config", async () => {
  const actual =
    await vi.importActual<typeof import("../src/config")>("../src/config");
  return { ...actual, PATHS: { ...actual.PATHS, globalRoot: home } };
});

import { registerProject } from "../src/lib/utils/project-registry";
import {
  formatRepoContext,
  noPersonAt,
  readRepoStatus,
  recordDeclined,
} from "../src/lib/utils/repo-status";

let repo: string;

beforeEach(() => {
  vi.stubEnv("GMAX_HOME", home);
  repo = fs.realpathSync(
    fs.mkdtempSync(path.join(os.tmpdir(), "gmax-ask-repo-")),
  );
  fs.mkdirSync(path.join(repo, ".git"));
  fs.mkdirSync(path.join(repo, "src"));
});

afterEach(() => {
  vi.unstubAllEnvs();
  fs.rmSync(repo, { recursive: true, force: true });
  for (const file of ["projects.json", "declined.json", "config.json"])
    fs.rmSync(path.join(home, file), { force: true });
});

afterAll(() => fs.rmSync(home, { recursive: true, force: true }));

function contextFor(dir: string) {
  return formatRepoContext(readRepoStatus(dir));
}

describe("asking before indexing an unindexed repo", () => {
  it("withholds metadata and search hints for a protected home", () => {
    const store = path.join(repo, "protected");
    fs.mkdirSync(store);
    fs.writeFileSync(path.join(store, ".gmax-protected-store"), "");
    fs.writeFileSync(
      path.join(store, "projects.json"),
      JSON.stringify([{ root: repo, status: "indexed", chunkCount: 7 }]),
    );
    vi.stubEnv("GMAX_HOME", store);
    expect(readRepoStatus(repo)).toMatchObject({
      indexState: "store_unavailable",
      storeHome: null,
      matchedRoot: null,
      cliHint: null,
    });
    if (process.platform === "win32") return;
    vi.stubEnv("GMAX_HOME", home);
    fs.symlinkSync(path.join(store, "projects.json"), path.join(home, "projects.json"));
    expect(readRepoStatus(repo)).toMatchObject({
      indexState: "store_unavailable",
      matchedRoot: null,
      cliHint: null,
    });
  });

  it("asks once, naming gmax add for a yes and gmax decline for a no", () => {
    const status = readRepoStatus(path.join(repo, "src"));
    expect(status).toMatchObject({
      indexState: "not_registered",
      declined: false,
      houseRules: false,
    });
    const text = formatRepoContext(status);
    expect(text).toContain("gmax searches code by meaning");
    expect(text).toContain("Ask the person once whether to index this repo");
    expect(text).toContain(`run gmax add '${repo}'`);
    expect(text).toContain(`run gmax decline '${repo}'`);
    expect(text).toContain("Do not index without a yes");
    expect(text).not.toContain("requires separate authorization");
    expect(text).not.toContain("does not register an MCP server");
  });

  it("tells a subagent not to index instead of asking", () => {
    const text = formatRepoContext(readRepoStatus(repo), { subagent: true });
    expect(text).not.toContain("Ask the person");
    expect(text).toContain("Do not run gmax add");
  });

  it("tells a session with no person at it not to index instead of asking", () => {
    const text = formatRepoContext(readRepoStatus(repo), {
      session: true,
      noPerson: true,
    });
    expect(text).not.toContain("Ask the person");
    expect(text).not.toContain("gmax decline");
    expect(text).toContain(
      "gmax (search code by meaning) has not indexed this repo. Use Grep and rg here. Do not run gmax add: whether to index is the person's choice, and no person is at this session to ask.",
    );
    expect(
      formatRepoContext(readRepoStatus(repo), { session: true }),
    ).toContain("Ask the person once whether to index this repo");
  });

  it("keeps the declined line for a session with no person at it", () => {
    recordDeclined(repo);
    const status = readRepoStatus(repo);
    expect(formatRepoContext(status, { session: true, noPerson: true })).toBe(
      formatRepoContext(status, { session: true }),
    );
  });

  it("reads entrypoint sdk-cli as no person at the session", () => {
    expect(noPersonAt({ CLAUDE_CODE_ENTRYPOINT: "sdk-cli" })).toBe(true);
  });

  it.each([
    undefined,
    "",
    "sdk-ts",
    "sdk-py",
    "cli",
    "claude-vscode",
    "claude-desktop",
    "local-agent",
    "remote",
    "mcp",
    "SDK-CLI",
  ])("reads entrypoint %s as a person who may be there", (entrypoint) => {
    expect(noPersonAt({ CLAUDE_CODE_ENTRYPOINT: entrypoint })).toBe(false);
  });

  it("stops asking once a no is recorded, in every subdirectory", () => {
    expect(recordDeclined(path.join(repo, "src"))).toEqual({
      root: repo,
      home,
    });
    // Recording twice keeps one entry.
    recordDeclined(repo);
    expect(
      JSON.parse(fs.readFileSync(path.join(home, "declined.json"), "utf8")),
    ).toEqual({ roots: [repo] });
    for (const dir of [repo, path.join(repo, "src")]) {
      expect(readRepoStatus(dir).declined).toBe(true);
      const text = contextFor(dir);
      expect(text).not.toContain("Ask the person");
      expect(text).not.toContain("gmax add");
      expect(text).toContain("the person chose not to index it");
    }
  });

  it("registering the project, as gmax add does, clears the no", () => {
    recordDeclined(repo);
    registerProject({
      root: repo,
      name: path.basename(repo),
      vectorDim: 384,
      modelTier: "small",
      embedMode: "cpu",
      lastIndexed: "",
      chunkCount: 0,
      status: "pending",
    });
    expect(
      JSON.parse(fs.readFileSync(path.join(home, "declined.json"), "utf8")),
    ).toEqual({ roots: [] });
    const status = readRepoStatus(repo);
    expect(status.indexState).toBe("pending");
    expect(status.declined).toBe(false);
  });

  it("restores the stricter lines when houseRules is on", () => {
    fs.writeFileSync(
      path.join(home, "config.json"),
      JSON.stringify({ houseRules: true }),
    );
    const status = readRepoStatus(repo);
    expect(status.houseRules).toBe(true);
    const text = formatRepoContext(status);
    expect(text).toContain(
      "Gmax is not set up for this repo. Other registered projects do not cover it; do not silently search another project. Adding/indexing requires separate authorization.",
    );
    expect(text).toContain(
      "This hook/CLI hint does not register an MCP server.",
    );
    expect(text).not.toContain("Ask the person");
  });

  it("gives an indexed repo the search line with the tool and CLI forms", () => {
    fs.writeFileSync(
      path.join(home, "projects.json"),
      JSON.stringify([{ root: repo, status: "indexed", chunkCount: 7 }]),
    );
    const text = contextFor(path.join(repo, "src"));
    expect(text).toContain("Registry reports indexed (7 cached chunks)");
    expect(text).toContain(
      `search it first with the gmax semantic_search tool if it is in your tool list, otherwise run gmax "<question in plain words>" --root '${repo}' --agent.`,
    );
    expect(text).toContain("Use Grep for exact names");
    expect(text).not.toContain("Ask the person");
    expect(text).not.toContain("MCP attachment is client-owned");
  });
});

describe("plugin manifests", () => {
  it("start the gmax MCP server with the core tools and describe indexing truthfully", () => {
    const plugin = JSON.parse(
      fs.readFileSync("plugins/grepmax/.claude-plugin/plugin.json", "utf8"),
    );
    expect(plugin.mcpServers).toEqual({
      gmax: {
        command: "gmax",
        args: ["mcp"],
        env: { GMAX_MCP_TOOL_PROFILE: "core" },
      },
    });
    const marketplace = JSON.parse(
      fs.readFileSync(".claude-plugin/marketplace.json", "utf8"),
    );
    for (const description of [
      plugin.description,
      marketplace.plugins[0].description,
    ]) {
      expect(description).toContain("indexes a project when you ask");
      expect(description).not.toMatch(/automatically/i);
    }
  });
});
