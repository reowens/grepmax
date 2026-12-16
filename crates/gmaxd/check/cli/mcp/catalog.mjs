#!/usr/bin/env node
// Emit historical full and document schemas on stdout. The native catalog
// is maintained directly and is never overwritten by this exporter.
import { reference } from "../../../../../scripts/reference.cjs";
import { nodeIsolationFlag, stopDaemon } from "../inputs.mjs";
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

const { entry, root } = reference();
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-mcp-catalog-"));

async function toolsList(args) {
  const env = { PATH: "/usr/bin:/bin", GMAX_PACKAGE_ROOT: root, GMAX_NODE_ENTRY: entry,
    HOME: scratch, GMAX_HOME: path.join(scratch, ".gmax"), GMAX_NO_AUTOSTART: "1" };
  const child = spawn(process.execPath, [nodeIsolationFlag, entry, ...args], { cwd: scratch, env });
  let timer;
  try {
    return await new Promise((resolve, reject) => {
      let out = "", err = "";
      timer = setTimeout(() => reject(new Error("Timed out waiting for tools/list")), 30_000);
      child.once("error", reject);
      child.stdin.on("error", reject);
      child.stdout.setEncoding("utf8");
      child.stdout.on("data", chunk => {
        out += chunk;
        const lines = out.split("\n");
        out = lines.pop();
        for (const line of lines) {
          if (!line.trim()) continue;
          let m;
          try { m = JSON.parse(line); } catch (error) { return reject(error); }
          if (m?.id !== 2) continue;
          if (!Array.isArray(m.result?.tools)) return reject(new Error("Invalid tools/list response"));
          resolve(m.result.tools);
        }
      });
      child.stderr.on("data", d => (err += d));
      child.once("close", () => reject(new Error(`no tools/list: ${err}`)));
      const send = m => child.stdin.write(`${JSON.stringify(m)}\n`);
      send({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "catalog", version: "0" } } });
      send({ jsonrpc: "2.0", method: "notifications/initialized" });
      send({ jsonrpc: "2.0", id: 2, method: "tools/list", params: {} });
    });
  } finally {
    clearTimeout(timer);
    await stopDaemon(child);
  }
}

try {
  const full = await toolsList(["mcp"]);
  const documents = await toolsList(["mcp", "--existing-index-only"]);
  process.stdout.write(`${JSON.stringify({ full, documents }, null, 1)}\n`);
} finally {
  fs.rmSync(scratch, { recursive: true, force: true });
}
