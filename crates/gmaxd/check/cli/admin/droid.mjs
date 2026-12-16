import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const installed = "✅ gmax installed for Factory Droid (Hooks + Skill)\n";
const removed = "✅ gmax removed from Factory Droid\n";
const removedHooks = "✅ Removed gmax hooks from settings.json\n";
const installReason = "Write native start and stop hooks, preserving unrelated commands";
const malformedReason = "Reject malformed settings before writing any hooks or skills";
const uninstallReason = "Preserve custom hook files and commands on uninstall";

const installReasons = new Map([
  ["fresh", installReason],
  ["merges", installReason],
  ["again", installReason],
  ["mixed migration", installReason],
  ["empty file", installReason],
  ["null", malformedReason],
  ["array", malformedReason],
  ["number", malformedReason],
  ["entry without hooks", "Preserve unrelated hook entries"],
  ["event not array", malformedReason],
  ["hooks string", malformedReason],
  ["hooks falsy", installReason],
]);
const uninstallReasons = new Map([
  ["installed", uninstallReason],
  ["mixed removal", uninstallReason],
  ["only gmax", uninstallReason],
  ["invalid json", uninstallReason],
  ["hooks array", "Leave malformed settings untouched on uninstall"],
]);

const command = (command, timeout = 10) => ({ type: "command", command, timeout });
const start = (...hooks) => ({ matcher: "startup|resume", hooks });
const end = (...hooks) => ({ hooks });

function installSettings(hooksDir) {
  const legacyStart = command(`node "${path.join(hooksDir, "gmax_start.js")}"`);
  const legacyStop = command(`node "${path.join(hooksDir, "gmax_stop.js")}"`);
  const nativeStart = command("gmax hook droid-start");
  const nativeStop = command("gmax hook droid-stop");
  const echo = command("echo hi", 5);
  const user = { matcher: "startup", hooks: [echo] };
  const other = [end({ type: "command", command: `echo "${path.join(hooksDir, "custom.js")}"` })];
  const enabled = { enableHooks: true, allowBackgroundProcesses: true };
  const hooks = (first, last) => ({ SessionStart: [start(first)], SessionEnd: [end(last)] });

  const defaults = [
    { ...enabled, hooks: hooks(legacyStart, legacyStop) },
    { hooks: hooks(nativeStart, nativeStop), ...enabled },
  ];
  const merges = (first, last) => ({
    hooks: { SessionStart: [user, start(first)], Other: [], SessionEnd: [end(last)] },
    model: "x",
    ...enabled,
  });
  const again = (first, last) => ({
    enableHooks: true,
    hooks: { SessionStart: [user, start(first)], SessionEnd: [end(last)] },
    n: 1.5,
    allowBackgroundProcesses: true,
  });
  return {
    fresh: defaults,
    "empty file": defaults,
    merges: [merges(legacyStart, legacyStop), merges(nativeStart, nativeStop)],
    again: [again(legacyStart, legacyStop), again(nativeStart, nativeStop)],
    "mixed migration": [
      { hooks: {
        SessionStart: [start(legacyStart, echo, nativeStart)],
        SessionEnd: [end(nativeStop), end(legacyStop)],
        Other: other,
      }, ...enabled },
      { hooks: {
        SessionStart: [start(nativeStart, echo)],
        SessionEnd: [end(nativeStop)],
        Other: other,
      }, ...enabled },
    ],
    "entry without hooks": [
      { hooks: { SessionStart: [{ x: 1 }] } },
      { hooks: { SessionStart: [{ x: 1 }, start(nativeStart)], SessionEnd: [end(nativeStop)] }, ...enabled },
    ],
    "hooks falsy": [
      { hooks: hooks(legacyStart, legacyStop), a: null, ...enabled },
      { hooks: hooks(nativeStart, nativeStop), a: null, ...enabled },
    ],
  };
}

function uninstallSettings(hooksDir) {
  const legacyStop = command(`node "${path.join(hooksDir, "gmax_stop.js")}"`);
  const nativeStop = command("gmax hook droid-stop");
  const echo = command("echo hi", 5);
  const user = { matcher: "startup", hooks: [echo] };
  const other = [end({ type: "command", command: `echo "${path.join(hooksDir, "custom.js")}"` })];
  const retained = { enableHooks: true, hooks: { SessionStart: [user] }, other: true };
  return {
    installed: [retained, retained],
    "mixed removal": [
      { hooks: { SessionEnd: [end(nativeStop)] } },
      { hooks: { SessionStart: [start(echo)], Other: other } },
    ],
    "only gmax": [{ z: 1 }, { z: 1 }],
    "invalid json": ["{ nope", "{ nope"],
    "hooks array": [
      { hooks: [null, [user]] },
      { hooks: [[end(legacyStop)], [user]] },
    ],
  };
}

const objectError = "Expected a Droid settings object";
const hooksError = "Expected a Droid hooks object";
const installFailures = {
  null: { settings: "null", rust: objectError, node: "Cannot set properties of null (setting 'enableHooks')", line: 207, column: 30 },
  number: { settings: "5", rust: objectError, node: "Cannot create property 'enableHooks' on number '5'", line: 207, column: 30 },
  "event not array": { settings: { hooks: { SessionStart: {} } }, rust: "Expected an array for SessionStart",
    node: "current.some is not a function", line: 128, column: 26 },
  "hooks string": { settings: { hooks: "str" }, rust: hooksError,
    node: "Cannot create property 'SessionStart' on string 'str'", line: 132, column: 23 },
};
const opaqueEntryFailure = {
  node: "Cannot read properties of undefined (reading '0')", line: 128, column: 45,
};

// The pinned command emits an uncaught TypeError. Check its full stream using
// the bound reference paths and runtime version, including the throw location.
function referenceError(reference, W, { node, line, column }) {
  const file = path.join(path.dirname(reference.entry), "commands", "droid.js");
  const commander = pathToFileURL(fs.realpathSync(path.join(reference.root, "node_modules/commander/lib/command.js"))).href;
  const source = fs.readFileSync(file, "utf8").split("\n")[line - 1];
  const frames = [];
  if (column === 45) frames.push(`${file}:128:45`, "Array.some (<anonymous>)");
  if (line !== 207) frames.push(`mergeHooks (${file}:${line}:${column === 45 ? 26 : column})`);
  frames.push(
    `Command.<anonymous> (${file}:${line === 207 ? "207:30" : "209:26"})`,
    "Generator.next (<anonymous>)",
    `${file}:8:71`,
    "new Promise (<anonymous>)",
    `__awaiter (${file}:4:12)`,
    `Command.installPlugin (${file}:138:12)`,
    `Command.listener [as _actionHandler] (${commander}:569:17)`,
    `${commander}:1616:14`,
    `Command._chainOrCall (${commander}:1500:12)`,
    `Command._parseCommand (${commander}:1615:27)`,
  );
  return [
    `${file}:${line}`, source, `${" ".repeat(column - 1)}^`, "",
    `TypeError: ${node}`, ...frames.slice(0, 10).map(frame => `    at ${frame}`),
    "", `Node.js ${reference.node}`, "",
  ].join("\n").replaceAll(W, "<W>");
}

function referenceScripts(reference, bin) {
  const source = fs.readFileSync(path.join(reference.root, "src/commands/droid.ts"), "utf8");
  function template(name) {
    const start = `  const ${name} = \`\n`;
    const opening = source.indexOf(start);
    const end = source.indexOf("\n`.trim();", opening + start.length);
    if (opening === -1 || end === -1) throw new Error(`Pinned Droid source is missing ${name}`);
    return source.slice(opening + start.length, end).trim();
  }
  const gmax = path.join(path.dirname(bin), "stubs", "gmax");
  return [
    template("startScript").replace("${gmaxBin}", () => gmax),
    template("stopScript"),
  ];
}

function settingsText(value) {
  return typeof value === "string" ? value : JSON.stringify(value, null, 2);
}

function expectTree(ctx, { settings, skill, scripts, customStart, hooksParent, skillsParent }) {
  const mask = process.umask();
  const dir = `<dir ${(0o777 & ~mask).toString(8)}>`;
  const file = body => `[${(0o666 & ~mask).toString(8)}] ${body}`;
  const factory = "home/.factory/";
  const tree = {
    "data/": dir,
    "home/": dir,
    "home/.gmax/": dir,
    "home/.gmax/grammars": `-> ${path.join(ctx.FIXTURE, "home", ".gmax", "grammars")}`,
    "home/.gmax/models": `-> ${path.join(ctx.FIXTURE, "home", ".gmax", "models")}`,
    "neutral/": dir,
    [factory]: dir,
    [factory + "settings.json"]: file(settingsText(settings)),
  };
  if (hooksParent || scripts || customStart) tree[factory + "hooks/"] = dir;
  if (scripts || customStart) {
    tree[factory + "hooks/gmax/"] = dir;
    tree[factory + "hooks/gmax/gmax_start.js"] = file(scripts ? scripts[0] : "old");
  }
  if (scripts) tree[factory + "hooks/gmax/gmax_stop.js"] = file(scripts[1]);
  if (skillsParent || skill !== undefined) tree[factory + "skills/"] = dir;
  if (skill !== undefined) {
    tree[factory + "skills/gmax/"] = dir;
    tree[factory + "skills/gmax/SKILL.md"] = file(skill);
  }
  return tree;
}

function installOutcomes(name, { ctx, reference, bin, W, hooksDir }) {
  // Both packages supply the same tracked skill for this reconciliation.
  const skill = fs.readFileSync(path.join(reference.root, "plugins/grepmax/skills/grepmax/SKILL.md"), "utf8").trim();
  const scripts = referenceScripts(reference, bin);
  const failure = Object.hasOwn(installFailures, name) ? installFailures[name] : undefined;
  const array = name === "array";
  const opaqueEntry = name === "entry without hooks";
  const [nodeSettings, rustSettings] = failure ? [failure.settings, failure.settings]
    : array ? [[1, 2], "[1, 2]"] : installSettings(hooksDir)[name];
  const nodeError = opaqueEntry ? opaqueEntryFailure : failure;
  const rustError = array ? objectError : failure?.rust;
  return [
    { code: nodeError ? 1 : 0, stdout: nodeError ? "" : installed,
      stderr: nodeError ? referenceError(reference, W, nodeError) : "",
      files: expectTree(ctx, { settings: nodeSettings, skill, scripts }) },
    { code: rustError ? 1 : 0, stdout: rustError ? "" : installed,
      stderr: rustError ? `Error: ${rustError}\n` : "",
      files: expectTree(ctx, {
        settings: rustSettings,
        skill: rustError ? undefined : skill,
        customStart: name === "again" || name === "mixed migration",
      }) },
  ];
}

function uninstallOutcomes(name, { ctx, hooksDir }) {
  const [nodeSettings, rustSettings] = uninstallSettings(hooksDir)[name];
  const malformed = name === "hooks array";
  const invalid = name === "invalid json";
  const invalidWarning = "⚠️  Skipped settings cleanup: Refusing to touch <W>/home/.factory/settings.json: "
    + "it contains invalid JSON (Expected property name or '}' in JSON at position 2 (line 1 column 3)). "
    + "Fix or remove the file, then re-run.\n";
  return [
    { code: 0, stdout: invalid ? removed : removedHooks + removed, stderr: invalid ? invalidWarning : "",
      files: expectTree(ctx, { settings: nodeSettings, hooksParent: !malformed, skillsParent: !malformed }) },
    { code: 0, stdout: invalid || malformed ? removed : removedHooks + removed,
      stderr: malformed ? `⚠️  Skipped settings cleanup: ${hooksError}\n` : invalid ? invalidWarning : "",
      files: expectTree(ctx, { settings: rustSettings, customStart: !malformed, skillsParent: !malformed }) },
  ];
}

function checkOutcome(side, result, expected, misses) {
  for (const key of ["code", "stdout", "stderr"]) {
    if (result[key] !== expected[key]) misses.push(`${side} ${key}`);
  }
  if (result.signal !== null) misses.push(`${side} signal`);
  if (result.handoffs.length) misses.push(`${side} Node handoff`);
  for (const file of new Set([...Object.keys(expected.files), ...Object.keys(result.files)])) {
    if (result.files[file] !== expected.files[file]) misses.push(`${side} ${file}`);
  }
}

export function droidExpectation({ c, ctx, node, rust, reference, bin, W }) {
  const [command] = c.argv;
  if (c.argv.length !== 1 || (command !== "install-droid" && command !== "uninstall-droid")) return null;
  const prefix = command + " ";
  if (!c.name.startsWith(prefix)) return null;
  const name = c.name.slice(prefix.length);
  const install = command === "install-droid";
  const reason = (install ? installReasons : uninstallReasons).get(name);
  if (!reason) return null;

  const misses = [];
  try {
    const hooksDir = path.join(ctx.home, ".factory", "hooks", "gmax");
    const outcomes = install ? installOutcomes : uninstallOutcomes;
    const [expectedNode, expectedRust] = outcomes(name, { ctx, reference, bin, W, hooksDir });
    checkOutcome("node", node, expectedNode, misses);
    checkOutcome("rust", rust, expectedRust, misses);
  } catch (error) {
    misses.push(`Droid expectation: ${error.message}`);
  }
  return { reason, misses };
}
