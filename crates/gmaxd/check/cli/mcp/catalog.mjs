#!/usr/bin/env node
// Dumps the MCP tool catalog from Node's server (dist/bin.js, built from this
// checkout) into crates/gmaxd/src/cli/mcp/catalog.json, the way table.json is
// dumped for the CLI. Regenerate it whenever a tool, description or schema
// in src/commands/mcp.ts or src/lib/mcp/document-search.ts changes:
//
//   node crates/gmaxd/check/cli/mcp/catalog.mjs
//
// The full profile's tools/list is taken in an empty scratch home, so the
// only per-launch text, repo_status's "Launch repo index state: ..." tail,
// is cut off; Rust appends it at startup. The document-search bridge's
// tools/list is stored as `documents`.
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

const GMAX = path.resolve(new URL("../../../../..", import.meta.url).pathname);
const OUT = path.join(GMAX, "crates/gmaxd/src/cli/mcp/catalog.json");
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-mcp-catalog-"));

function toolsList(args) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^GMAX_/.test(k)));
  Object.assign(env, { HOME: scratch, GMAX_HOME: path.join(scratch, ".gmax"), GMAX_NO_AUTOSTART: "1" });
  const child = spawn(process.execPath, [path.join(GMAX, "dist/bin.js"), ...args], { cwd: scratch, env });
  return new Promise((resolve, reject) => {
    let out = "";
    let err = "";
    child.stdout.on("data", (d) => {
      out += d;
      for (const line of out.split("\n")) {
        if (!line.trim()) continue;
        let m;
        try {
          m = JSON.parse(line);
        } catch {
          continue;
        }
        if (m.id === 2) {
          child.kill("SIGTERM");
          resolve(m.result.tools);
        }
      }
    });
    child.stderr.on("data", (d) => (err += d));
    child.on("exit", () => reject(new Error(`no tools/list: ${err}`)));
    const send = (m) => child.stdin.write(`${JSON.stringify(m)}\n`);
    send({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "catalog", version: "0" } } });
    send({ jsonrpc: "2.0", method: "notifications/initialized" });
    send({ jsonrpc: "2.0", id: 2, method: "tools/list", params: {} });
  });
}

const full = await toolsList(["mcp"]);
const status = full.find((t) => t.name === "repo_status");
const cut = status.description.indexOf(" Launch repo index state: ");
if (cut < 0) throw new Error("repo_status description changed shape");
status.description = status.description.slice(0, cut);
const documents = await toolsList(["mcp", "--existing-index-only"]);
fs.writeFileSync(OUT, `${JSON.stringify({ full, documents }, null, 1)}\n`);
fs.rmSync(scratch, { recursive: true, force: true });
console.log(`wrote ${OUT}: ${full.length} tools, ${documents.length} document tools`);
