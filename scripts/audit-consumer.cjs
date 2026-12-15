// Audit and exercise the actual tarball without repository overrides or peers.
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");
const root = path.resolve(__dirname, "..");
const temp = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-packed-consumer-"));
// npm 12 exports the parent lifecycle script policy as CLI-like env config.
// It is invalid for this separate consumer project; all our installs explicitly
// ignore scripts, so do not inherit that parent allowance.
const npmEnv = { ...process.env };
for (const key of Object.keys(npmEnv)) {
  if (/^npm_config_(allow_scripts|strict_allow_scripts|dangerously_allow_all_scripts)$/i.test(key)) delete npmEnv[key];
}
function npm(args, cwd = temp, acceptFailure = false) {
  const r = spawnSync(process.platform === "win32" ? "npm.cmd" : "npm", args, {
    cwd, env: npmEnv, encoding: "utf8", timeout: 180_000,
  });
  if (r.error || (r.status !== 0 && !acceptFailure)) {
    throw new Error(`npm ${args.join(" ")} failed: ${r.error ?? r.stderr ?? r.stdout}`);
  }
  return r;
}
try {
  const packOutput = JSON.parse(npm(["pack", "--ignore-scripts", "--json", "--pack-destination", temp], root).stdout);
  const packed = (Array.isArray(packOutput) ? packOutput : Object.values(packOutput))[0];
  if (!packed?.filename) throw new Error("npm pack returned no tarball metadata");
  const python = packed.files.filter(f => f.path.startsWith("lance-maintenance/")).map(f => f.path);
  if (python.length) throw new Error(`Packed package ships the Python maintenance scripts the native binary replaced: ${python.join(", ")}`);
  const paths = new Set(packed.files.map(f => f.path));
  for (const file of ["dist/launcher.js", "scripts/postinstall.js", "plugins/grepmax/hooks.json", "DOCUMENT-SEARCH.md"]) {
    if (!paths.has(file)) throw new Error(`Packed package missing: ${file}`);
  }
  const node = [...paths].filter(file => file === "dist/bin.js" || file === "dist/index.js" || file.startsWith("dist/lib/"));
  if (node.length) throw new Error(`Packed package still ships Node's CLI: ${node.slice(0, 3).join(", ")}`);
  fs.writeFileSync(path.join(temp, "package.json"), JSON.stringify({ name: "gmax-consumer-check", version: "1.0.0", private: true }));
  npm(["install", path.join(temp, packed.filename), "--package-lock-only", "--ignore-scripts", "--no-audit", "--no-fund", "--prefer-online"]);
  const auditResult = npm(["audit", "--omit=dev", "--json"], temp, true);
  const audit = JSON.parse(auditResult.stdout);
  if (audit.error || auditResult.status !== 0) {
    console.error(JSON.stringify(audit, null, 2));
    throw new Error("Packed consumer audit failed");
  }
  const lock = JSON.parse(fs.readFileSync(path.join(temp, "package-lock.json"), "utf8"));
  if (Object.keys(lock.packages).some((p) => p.endsWith("node_modules/@lancedb/lancedb"))) {
    throw new Error("Consumer resolved the SDK provider dependency manifest");
  }
  console.log("Packed consumer audit: no vulnerabilities");
  npm(["ci", "--ignore-scripts", "--omit=dev", "--no-audit", "--no-fund"]);
  const packageRoot = path.join(temp, "node_modules/grepmax");
  const launcher = path.join(packageRoot, "dist/launcher.js");
  const version = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8")).version;
  // GMAX_PLATFORM_TARBALL is this host's packed grepmax-<platform> package
  // (scripts/pack-platforms.mjs); without it the launcher can only refuse.
  const platformTarball = process.env.GMAX_PLATFORM_TARBALL;
  if (!platformTarball) {
    const refused = spawnSync(process.execPath, [launcher, "--version"], { cwd: temp, encoding: "utf8", timeout: 10_000 });
    if (refused.status !== 1 || !/^gmax: grepmax-\S+ is not installed; install it with: npm install -g grepmax-\S+@/.test(refused.stderr)) {
      throw new Error(`Launcher with no platform package: exit ${refused.status}, ${refused.stderr}`);
    }
    console.log("Packed launcher with no platform package: refuses with the install line (native checks need GMAX_PLATFORM_TARBALL)");
  } else {
    npm(["install", path.resolve(platformTarball), "--no-save", "--ignore-scripts", "--no-audit", "--no-fund"]);
    const ran = spawnSync(process.execPath, [launcher, "--version"], { cwd: temp, encoding: "utf8", timeout: 30_000 });
    if (ran.status !== 0 || ran.stdout.trim() !== version) throw new Error(`Packed native --version: exit ${ran.status}, ${ran.stdout}${ran.stderr}`);
    console.log(`Packed native binary: --version ${version}`);
    const documentSmoke = spawnSync(process.execPath, [path.join(root, "scripts/audit-document-search.cjs"), packageRoot], { cwd: temp, encoding: "utf8", timeout: 30_000 });
    if (documentSmoke.error || documentSmoke.status !== 0) throw new Error(`Packaged document contract failed: ${documentSmoke.error ?? documentSmoke.stderr}`);
    process.stdout.write(documentSmoke.stdout);
  }
} finally {
  fs.rmSync(temp, { recursive: true, force: true });
}
