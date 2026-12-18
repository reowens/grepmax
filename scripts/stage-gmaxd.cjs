#!/usr/bin/env node
// Writes 1 platform's folder for assemble-gmaxd.mjs:
//
//   <out>/<platform>/gmaxd                the binary
//   <out>/<platform>/THIRD-PARTY-NOTICES.txt
//                                         the licenses of every crate linked
//                                         for that target, from `cargo metadata`
//
// Paths in the outputs are relative; nothing names the build host's folders.
//
//   node scripts/stage-gmaxd.cjs --platform <key> --binary <file> --source <repo> --out <dir>
const fs = require("node:fs");
const path = require("node:path");
const { spawnSync } = require("node:child_process");
const { PLATFORMS } = require("./gmaxd-acceptance.cjs");

const LICENSE_FILE = /^(license|licence|copying|notice|copyright|unlicense)/i;
// The maintenance helper's reviewed upstream license texts, for crates that
// publish none (Lance's workspace crates) and for the Rust standard library.
const SUPPLEMENTS = "lance-maintenance/native/license-supplements";

// Every crate the binary links for this target: the resolve graph from
// gmaxd, without dev-dependencies. Build-only dependencies are kept, as the
// maintenance helper's notices keep them.
function notices(metadata, target, repo = path.resolve(__dirname, "..")) {
  const nodes = new Map(metadata.resolve.nodes.map(node => [node.id, node]));
  const reached = new Set();
  const pending = [metadata.resolve.root];
  while (pending.length) {
    const id = pending.pop();
    if (reached.has(id)) continue;
    reached.add(id);
    for (const dep of nodes.get(id).deps) {
      if (dep.dep_kinds.some(kind => kind.kind !== "dev")) pending.push(dep.pkg);
    }
  }
  const packages = metadata.packages.filter(pkg => reached.has(pkg.id) && pkg.source !== null)
    .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
  const supplements = path.join(repo, SUPPLEMENTS);
  const sources = JSON.parse(fs.readFileSync(path.join(supplements, "sources.json"), "utf8"));
  const supplement = name => (sources[name] ?? []).map(entry => {
    const file = path.join(supplements, entry.file);
    if (path.dirname(file) !== supplements || !fs.lstatSync(file).isFile()) throw new Error("unsafe license supplement");
    return `\n--- ${entry.source} ---\n${entry.attribution ? `${entry.attribution}\n` : ""}${fs.readFileSync(file, "utf8")}`;
  });
  const sections = [`gmax native binary (gmaxd) third-party notices for ${target}\n` +
    "The exact locked crates linked for this target; build-only crates are included.\n",
  ...supplement("rust-standard-library@1.98.0").map(text => text.replace(/^\n--- /, "\n--- Rust standard library 1.98.0: "))];
  const missing = [];
  // Cargo reports lmdb-js-sys as a local path dependency, so the registry
  // crate loop below cannot see the C sources and dictionary it embeds.
  const lmdb = metadata.packages.find(pkg => reached.has(pkg.id) && pkg.name === "lmdb-js-sys");
  if (lmdb) {
    const vendor = path.join(path.dirname(lmdb.manifest_path), "vendor", `lmdb-js-${lmdb.version}`);
    for (const name of [
      "NOTICES.txt",
      "LICENSE",
      "dependencies/lmdb/libraries/liblmdb/COPYRIGHT",
      "dependencies/lmdb/libraries/liblmdb/LICENSE",
      "dependencies/lz4/LICENSE",
      "dependencies/lz4/lib/LICENSE",
    ]) {
      const file = path.join(vendor, name);
      if (!fs.lstatSync(file).isFile()) throw new Error(`Invalid lmdb-js notice: ${name}`);
      sections.push(`\n--- lmdb-js ${lmdb.version} / ${name} ---\n${fs.readFileSync(file, "utf8")}`);
    }
  }
  for (const pkg of packages) {
    const dir = path.dirname(pkg.manifest_path);
    const files = fs.readdirSync(dir, { withFileTypes: true })
      .filter(entry => entry.isFile() && LICENSE_FILE.test(entry.name)).map(entry => entry.name).sort();
    if (pkg.license_file && !files.includes(pkg.license_file)) files.push(pkg.license_file);
    sections.push(`\n${"=".repeat(72)}\n${pkg.name}@${pkg.version}\nDeclared license: ${pkg.license}\n` +
      `Repository: ${pkg.repository}\nAuthors: ${(pkg.authors ?? []).join("; ")}\n`);
    const extra = supplement(`${pkg.name}@${pkg.version}`);
    if (!files.length && !extra.length) missing.push(`${pkg.name}@${pkg.version} (${pkg.license})`);
    for (const name of files) {
      const file = path.join(dir, name);
      const stat = fs.lstatSync(file);
      if (!stat.isFile() || stat.size > 1024 ** 2) throw new Error(`unsafe license file in ${pkg.name}@${pkg.version}: ${name}`);
      sections.push(`\n--- ${name} ---\n${fs.readFileSync(file, "utf8")}`);
    }
    sections.push(...extra);
    if (!files.length && !extra.length) sections.push(`\nNo license file is published in this crate; its declared license is ${pkg.license}.\n`);
    if (pkg.license === "MPL-2.0" || /\bMPL-2\.0\b/.test(pkg.license ?? "")) {
      sections.push(`\nUnmodified source for this covered dependency: https://crates.io/api/v1/crates/${pkg.name}/${pkg.version}/download\n`);
    }
  }
  return { text: sections.join("\n"), count: packages.length, missing };
}

function parseArgs(argv) {
  const opts = {};
  const names = ["platform", "binary", "source", "out"];
  const usage = "usage: stage-gmaxd.cjs --platform <key> --binary <file> --source <repo> --out <dir>";
  for (let i = 0; i < argv.length; i += 2) {
    const name = argv[i]?.replace(/^--/, "");
    if (!names.includes(name) || argv[i + 1] === undefined) throw new Error(usage);
    opts[name] = argv[i + 1];
  }
  for (const name of names) if (!opts[name]) throw new Error(`--${name} is required`);
  return opts;
}

function stage({ platform, binary, source, out }) {
  const spec = PLATFORMS[platform];
  if (!spec) throw new Error(`unknown platform ${platform}`);
  const repo = path.resolve(source);
  const meta = spawnSync("cargo", ["metadata", "--format-version", "1", "--locked", "--filter-platform", spec.target],
    { cwd: path.join(repo, "crates/gmaxd"), encoding: "utf8", maxBuffer: 256 * 1024 ** 2 });
  if (meta.status !== 0) throw new Error(`cargo metadata failed: ${(meta.stderr || meta.error?.message || "").trim().split("\n").pop()}`);
  const notice = notices(JSON.parse(meta.stdout), spec.target, repo);
  if (notice.missing.length) throw new Error(`crates with no license text: ${notice.missing.join(", ")}`);
  const dir = path.join(out, platform);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  const copy = path.join(dir, spec.file);
  fs.copyFileSync(binary, copy);
  fs.chmodSync(copy, 0o755);
  fs.writeFileSync(path.join(dir, "THIRD-PARTY-NOTICES.txt"), notice.text);
  return { dir, crates: notice.count };
}

module.exports = { notices, stage };
if (require.main === module) {
  try {
    const { dir, crates } = stage(parseArgs(process.argv.slice(2)));
    console.log(`notices for ${crates} crates -> ${dir}`);
  } catch (err) {
    console.error(`stage-gmaxd: ${err.message}`);
    process.exit(1);
  }
}
