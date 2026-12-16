import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { Command } from "commander";

// --- Config Utils ---

type HookCommand = { type: "command"; command: string; timeout: number };
type HookEntry = { matcher?: string | null; hooks: HookCommand[] };
type HooksConfig = Record<string, HookEntry[]>;
type Settings = {
  hooks?: HooksConfig;
  enableHooks?: boolean;
  allowBackgroundProcesses?: boolean;
} & Record<string, unknown>;

function resolveDroidRoot(): string {
  const root = path.join(os.homedir(), ".factory");
  if (!fs.existsSync(root)) {
    throw new Error(
      `Factory Droid directory not found at ${root}. Run Factory Droid once to initialize.`,
    );
  }
  return root;
}

function getPackageRoot(): string {
  return path.resolve(__dirname, "../..");
}

function loadSkill(): string {
  const skillPath = path.join(
    getPackageRoot(),
    "plugins",
    "grepmax",
    "skills",
    "grepmax",
    "SKILL.md",
  );
  try {
    return fs.readFileSync(skillPath, "utf-8");
  } catch {
    return [
      "---",
      "name: gmax",
      "description: Semantic code search.",
      "---",
      "",
      'Use `gmax "query" --agent` for semantic search.',
    ].join("\n");
  }
}

function writeFileIfChanged(filePath: string, content: string): void {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  const already = fs.existsSync(filePath)
    ? fs.readFileSync(filePath, "utf-8")
    : undefined;
  if (already !== content) fs.writeFileSync(filePath, content);
}

function parseJsonWithComments(content: string): Record<string, unknown> {
  const stripped = content
    .split("\n")
    .map((line) => line.replace(/^\s*\/\/.*$/, ""))
    .join("\n");
  // An empty / whitespace-only file is a legitimate "no settings yet" -> {}.
  // Anything else that fails to parse is a real, user-owned file we must NOT
  // silently coerce to {} (that would clobber it on the next save) — let the
  // caller decide.
  if (stripped.trim() === "") return {};
  return JSON.parse(stripped);
}

function loadSettings(settingsPath: string): Settings {
  if (!fs.existsSync(settingsPath)) return {};
  const raw = fs.readFileSync(settingsPath, "utf-8");
  try {
    return parseJsonWithComments(raw) as Settings;
  } catch (err) {
    throw new Error(
      `Refusing to touch ${settingsPath}: it contains invalid JSON ` +
        `(${(err as Error).message}). Fix or remove the file, then re-run.`,
    );
  }
}

const events = [
  ["SessionStart", "gmax_start.js", "gmax hook droid-start"],
  ["SessionEnd", "gmax_stop.js", "gmax hook droid-stop"],
] as const;

// Mirror native ownership rules for the TypeScript comparison harness.
function reconcile(settings: Settings, dir: string, install: boolean): boolean {
  if (!settings || typeof settings !== "object" || Array.isArray(settings))
    throw new Error("Expected a Droid settings object");
  if (!settings.hooks) {
    if (!install) return false;
    settings.hooks = {};
  }
  const eventsByName = settings.hooks;
  if (typeof eventsByName !== "object" || Array.isArray(eventsByName))
    throw new Error("Expected a Droid hooks object");
  let changed = false;
  for (const [event, script, command] of events) {
    if (!install && !(event in eventsByName)) continue;
    const entries = event in eventsByName ? eventsByName[event] : [];
    if (!Array.isArray(entries)) throw new Error(`Expected an array for ${event}`);
    const legacy = `node "${path.join(dir, script)}"`;
    let found = false;
    let removed = false;
    const kept = entries.filter((entry) => {
      if (!Array.isArray(entry?.hooks) || !entry.hooks.length) return true;
      if (event === "SessionStart" ? entry.matcher !== "startup|resume" : entry.matcher != null)
        return true;
      entry.hooks = entry.hooks.filter((hook) => {
        if (hook?.type !== undefined && hook.type !== "command") return true;
        if (hook?.command !== legacy && hook?.command !== command) return true;
        if (!install || found) {
          removed = true;
          return false;
        }
        found = true;
        if (hook.command !== command) {
          hook.command = command;
          changed = true;
        }
        return true;
      });
      return entry.hooks.length > 0;
    });
    if (removed) changed = true;
    if (install && !found) {
      kept.push({
        ...(event === "SessionStart" ? { matcher: "startup|resume" } : {}),
        hooks: [{ type: "command", command, timeout: 10 }],
      });
      changed = true;
    }
    if (removed && !kept.length) delete eventsByName[event];
    else eventsByName[event] = kept;
  }
  if (changed && !Object.keys(eventsByName).length) delete settings.hooks;
  return changed;
}

function removeEmpty(dir: string): void {
  try { fs.rmdirSync(dir); } catch { /* Keep unrelated files. */ }
}

function retireScripts(dir: string, settings: Settings): void {
  if (!fs.lstatSync(dir, { throwIfNoEntry: false })?.isDirectory()) return;
  for (const [, script] of events) {
    if (JSON.stringify(settings).includes(script)) continue;
    const file = path.join(dir, script);
    const stat = fs.lstatSync(file, { throwIfNoEntry: false });
    if (!stat?.isFile() || stat.size >= 65536) continue;
    let text = fs.readFileSync(file, "utf8");
    const start = script === "gmax_start.js";
    if (start) text = text.replace(/^const BIN = ".*";$/m, 'const BIN = "@GMAX_BIN@";');
    const expected = start
      ? "bb9d2dff7a4690437dc90758e3042eb53bafc042c16f8c72c6be95d5657c9e3c"
      : "07f2d88380fd97482556b84c336b822edf2ddccbd00962084c8b2b8c729071d9";
    if (createHash("sha256").update(text).digest("hex") === expected)
      fs.unlinkSync(file);
  }
  removeEmpty(dir);
}

function saveSettings(
  settingsPath: string,
  settings: Record<string, unknown>,
): void {
  fs.mkdirSync(path.dirname(settingsPath), { recursive: true });
  fs.writeFileSync(settingsPath, JSON.stringify(settings, null, 2));
}

async function installPlugin() {
  const root = resolveDroidRoot();
  const settingsPath = path.join(root, "settings.json");

  const settings = loadSettings(settingsPath);
  const hooksDir = path.join(root, "hooks", "gmax");
  const skillsDir = path.join(root, "skills", "gmax");
  reconcile(settings, hooksDir, true);
  settings.enableHooks = true;
  settings.allowBackgroundProcesses = true;
  writeFileIfChanged(path.join(skillsDir, "SKILL.md"), loadSkill().trim());
  saveSettings(settingsPath, settings);
  retireScripts(hooksDir, settings);

  console.log("✅ gmax installed for Factory Droid (Hooks + Skill)");
}

async function uninstallPlugin() {
  const root = resolveDroidRoot();
  const hooksDir = path.join(root, "hooks", "gmax");
  const skillsDir = path.join(root, "skills", "gmax");
  const settingsPath = path.join(root, "settings.json");

  if (fs.lstatSync(skillsDir, { throwIfNoEntry: false })?.isDirectory()) {
    fs.rmSync(path.join(skillsDir, "SKILL.md"), { force: true });
    removeEmpty(skillsDir);
  }
  try {
    const settings = loadSettings(settingsPath);
    if (reconcile(settings, hooksDir, false)) {
      saveSettings(settingsPath, settings);
      console.log("✅ Removed gmax hooks from settings.json");
    }
    retireScripts(hooksDir, settings);
  } catch (err) {
    console.warn(`⚠️  Skipped settings cleanup: ${(err as Error).message}`);
  }

  console.log("✅ gmax removed from Factory Droid");
}

export const installDroid = new Command("install-droid")
  .description("Install gmax for Factory Droid")
  .action(installPlugin);

export const uninstallDroid = new Command("uninstall-droid")
  .description("Uninstall gmax from Factory Droid")
  .action(uninstallPlugin);
