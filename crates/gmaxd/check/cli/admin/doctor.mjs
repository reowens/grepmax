import { installationExpectation } from "../inputs.mjs";

// Only the human-readable cases whose report reaches the system footer.
const readCases = new Set([
  "empty home",
  "fixture store",
  "fixture store, daemon up",
  "no projects",
  "stale lock",
  "bad lock",
  "live lock",
  "abandoned temp",
  "orphaned project",
  "invalid registry",
  "offline project",
  "stale chunker",
  "stale embedding",
  "legacy embedding",
  "unknown tier",
  "schema width mismatch",
  "gpu mode",
  "startup blocked",
  "bloated",
  "sandbox blocked",
  "sandbox allowed",
  "sandbox socket list",
  "sandbox disabled",
  "sandbox none",
  "sandbox unparseable",
  "sandbox unparseable + project",
]);

const fixCases = new Set([
  "stale lock, fix",
  "abandoned temp, fix",
  "nothing to fix",
  "orphaned project, fix",
  "stale chunker, fix, no daemon",
  "bloated, fix, no daemon",
  "bloated, fix, daemon up",
]);

export function doctorExpectation({ c, node, rust, fileDiffs, reference, candidate }) {
  if (!c.name.startsWith("doctor ") || c.argv[0] !== "doctor") return null;
  const name = c.name.slice("doctor ".length);
  const read = c.argv.length === 1 && readCases.has(name);
  const fix = c.argv.length === 2 && c.argv[1] === "--fix" && fixCases.has(name);
  if (!read && !fix) return null;

  const misses = [];
  const system = `\nSystem: ${process.platform} ${process.arch}`;
  const legacy = `${system} | Node: ${reference.node}\n`;
  // The comparison inputs require a verified Linux x64 GNU payload with bundled ONNX Runtime.
  const native = [
    `${system} | gmax: ${candidate.version}`,
    installationExpectation(candidate.root).guidance,
    `Native assets: ${candidate.root} | ONNX Runtime: bundled`,
    "",
  ].join("\n");

  if (!node.stdout.endsWith(legacy)) misses.push("reference doctor footer");
  if (!rust.stdout.endsWith(native)) misses.push("native doctor footer");
  if (misses.length === 0 && node.stdout.slice(0, -legacy.length) !== rust.stdout.slice(0, -native.length))
    misses.push("doctor report before system footer");

  const code = name === "startup blocked" ? 2 : name === "bloated, fix, no daemon" ? 1 : 0;
  if (node.code !== code || rust.code !== code) misses.push(`expected doctor exit ${code}`);
  if (node.stderr !== rust.stderr) misses.push("doctor stderr");
  if (fileDiffs.length) misses.push("doctor files or modes");
  return { reason: "Native doctor installation inventory", misses };
}
