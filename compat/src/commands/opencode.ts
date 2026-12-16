import { execSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { Command } from "commander";

const TOOL_PATH = path.join(
  os.homedir(),
  ".config",
  "opencode",
  "tool",
  "gmax.ts",
);
const PLUGIN_PATH = path.join(
  os.homedir(),
  ".config",
  "opencode",
  "plugins",
  "gmax.ts",
);
const LEGACY_PLUGIN_PATH = path.join(
  os.homedir(),
  ".config",
  "opencode",
  "plugin",
  "gmax.ts",
);
const CONFIG_PATH = path.join(
  os.homedir(),
  ".config",
  "opencode",
  "opencode.json",
);

function resolveGmaxBin(): string {
  try {
    return execSync("which gmax", { encoding: "utf-8" }).trim();
  } catch {
    const binDir = path.dirname(process.argv[1]);
    const candidate = path.join(binDir, "gmax");
    if (fs.existsSync(candidate)) return candidate;
    return "gmax";
  }
}

function adapter(bin: string, kind: "tool" | "plugin") {
  const template = (name: string) => fs.readFileSync(
    path.resolve(__dirname, "../../crates/gmaxd/src/cli/admin", `opencode-${name}.txt`),
    "utf8",
  );
  return template("common").replace("@GMAX_BIN@", () => JSON.stringify(bin)) +
    "\n" + template(kind);
}

async function install() {
  try {
    // 1. Delete legacy plugin
    if (fs.existsSync(LEGACY_PLUGIN_PATH)) {
      try {
        fs.unlinkSync(LEGACY_PLUGIN_PATH);
        console.log("Deleted legacy plugin at", LEGACY_PLUGIN_PATH);
      } catch {}
    }

    // 2. Resolve absolute path to gmax binary
    const gmaxBin = resolveGmaxBin();
    console.log(`   Resolved gmax binary: ${gmaxBin}`);

    // 3. Create the V1 tool shim
    fs.mkdirSync(path.dirname(TOOL_PATH), { recursive: true });
    fs.writeFileSync(TOOL_PATH, adapter(gmaxBin, "tool"));
    console.log("✅ Created tool shim at", TOOL_PATH);

    // 4. Create the session plugin and V2 tool
    fs.mkdirSync(path.dirname(PLUGIN_PATH), { recursive: true });
    fs.writeFileSync(PLUGIN_PATH, adapter(gmaxBin, "plugin"));
    console.log("✅ Created plugin at", PLUGIN_PATH);

    // 5. Clean up stale MCP registration if present
    if (fs.existsSync(CONFIG_PATH)) {
      try {
        const config = JSON.parse(
          fs.readFileSync(CONFIG_PATH, "utf-8") || "{}",
        );
        if (config.mcp?.gmax) {
          delete config.mcp.gmax;
          fs.writeFileSync(CONFIG_PATH, JSON.stringify(config, null, 2));
          console.log("✅ Removed stale MCP registration from", CONFIG_PATH);
        }
      } catch {}
    }
  } catch (err) {
    console.error("❌ Installation failed:", err);
  }
}

async function uninstall() {
  try {
    // 1. Remove tool shim
    if (fs.existsSync(TOOL_PATH)) {
      fs.unlinkSync(TOOL_PATH);
      console.log("✅ Removed tool shim.");
    }

    // 2. Remove plugin
    if (fs.existsSync(PLUGIN_PATH)) {
      fs.unlinkSync(PLUGIN_PATH);
      console.log("✅ Removed plugin.");
    }

    // 3. Clean up legacy paths
    if (fs.existsSync(LEGACY_PLUGIN_PATH)) {
      fs.unlinkSync(LEGACY_PLUGIN_PATH);
      console.log("✅ Cleaned up legacy plugin.");
    }

    // 4. Clean up MCP registration if present
    if (fs.existsSync(CONFIG_PATH)) {
      const config = JSON.parse(fs.readFileSync(CONFIG_PATH, "utf-8") || "{}");
      if (config.mcp?.gmax) {
        delete config.mcp.gmax;
        fs.writeFileSync(CONFIG_PATH, JSON.stringify(config, null, 2));
        console.log("✅ Removed MCP registration.");
      }
    }
  } catch (err) {
    console.error("❌ Uninstall failed:", err);
  }
}

export const installOpencode = new Command("install-opencode")
  .description("Install gmax as an OpenCode plugin (Daemon + Tool)")
  .action(install);

export const uninstallOpencode = new Command("uninstall-opencode")
  .description("Remove the gmax OpenCode plugin")
  .action(uninstall);
