#!/usr/bin/env node
// Writes 1 platform's result folder for assemble-gmaxd.mjs from a gmaxd
// built from <source> (a `git archive` of the release commit, so every
// platform carries the same source digest):
//
//   <out>/<platform>/gmaxd[.exe]          the binary
//   <out>/<platform>/acceptance.json      its proof: SHA-256, source digest,
//                                         target, profile and the checks run
//   <out>/<platform>/THIRD-PARTY-NOTICES.txt
//                                         the licenses of every crate linked
//                                         for that target, from `cargo metadata`
//
// The checks come from --checks, a JSON file the platform's run wrote:
//   {"version": {"printed": "<gmax --version>"},
//    "smoke": {"pass": true, "host": "...", "steps": [...]},
//    "harnesses": {"<name>": {"cases": n, "equal": n, "stderrOnly": n}}}
// (harnesses on linux-x64-gnu only; stderrOnly counts cases whose stdout, exit
// and files are equal and only stderr differs)
// Paths in the outputs are relative; nothing names the build host's folders.
//
//   node scripts/stage-gmaxd.cjs --platform <key> --binary <file> --target <triple>
//     --source <repo export> --checks <file> --out <dir>
const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const { spawnSync } = require("node:child_process");
const { gmaxdSourceDigest } = require("./bounded-source-digest.cjs");
const { PLATFORMS, targetKind } = require("./gmaxd-acceptance.cjs");

const LICENSE_FILE = /^(license|licence|copying|notice|copyright|unlicense)/i;
// The maintenance helper's reviewed upstream license texts, for crates that
// publish none (Lance's workspace crates) and for the Rust standard library.
const SUPPLEMENTS = "lance-maintenance/native/license-supplements";

function sha256(file) {
  const hash = crypto.createHash("sha256");
  const fd = fs.openSync(file, "r");
  try {
    const buf = Buffer.allocUnsafe(1 << 22);
    for (let n; (n = fs.readSync(fd, buf, 0, buf.length, null)) > 0;) hash.update(buf.subarray(0, n));
  } finally { fs.closeSync(fd); }
  return hash.digest("hex");
}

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
  for (let i = 0; i < argv.length; i += 2) {
    const name = argv[i]?.replace(/^--/, "");
    if (!["platform", "binary", "target", "source", "checks", "out"].includes(name) || argv[i + 1] === undefined) {
      throw new Error("usage: stage-gmaxd.cjs --platform <key> --binary <file> --target <triple> --source <repo export> --checks <file> --out <dir>");
    }
    opts[name] = argv[i + 1];
  }
  for (const name of ["platform", "binary", "target", "source", "checks", "out"]) if (!opts[name]) throw new Error(`--${name} is required`);
  return opts;
}

function stage({ platform, binary, target, source, checks, out }) {
  const spec = PLATFORMS[platform];
  if (!spec) throw new Error(`unknown platform ${platform}`);
  if (!targetKind(platform, target)) throw new Error(`${target} cannot stand for ${platform}`);
  const repo = path.resolve(source);
  const triple = target.replace(/\.\d+\.\d+$/, "");
  const crate = path.join(repo, "crates/gmaxd");
  const meta = spawnSync("cargo", ["metadata", "--format-version", "1", "--locked", "--filter-platform", triple],
    { cwd: crate, encoding: "utf8", maxBuffer: 256 * 1024 ** 2 });
  if (meta.status !== 0) throw new Error(`cargo metadata failed: ${(meta.stderr || "").trim().split("\n").pop()}`);
  const metadata = JSON.parse(meta.stdout);
  const native = metadata.packages.find(pkg => pkg.id === metadata.resolve.root);
  const results = JSON.parse(fs.readFileSync(checks, "utf8"));
  if (native?.name !== "gmaxd" || results.version?.printed !== native.version) {
    throw new Error(`Expected gmaxd ${native?.version} from Cargo, got ${results.version?.printed} from --version`);
  }
  const notice = notices(metadata, triple, repo);
  const dir = path.join(out, platform);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  const copy = path.join(dir, spec.file);
  fs.copyFileSync(binary, copy);
  fs.chmodSync(copy, 0o755);
  fs.writeFileSync(path.join(dir, "THIRD-PARTY-NOTICES.txt"), notice.text);
  const proof = {
    schemaVersion: 1,
    platform,
    target,
    buildProfile: "release",
    binarySha256: sha256(copy),
    size: fs.statSync(copy).size,
    sourceSha256: gmaxdSourceDigest(repo),
    notices: { crates: notice.count, withoutLicenseFile: notice.missing },
    checks: results,
  };
  fs.writeFileSync(path.join(dir, "acceptance.json"), `${JSON.stringify(proof, null, 2)}\n`);
  return { dir, proof };
}

module.exports = { notices, stage };
if (require.main === module) {
  try {
    const { dir, proof } = stage(parseArgs(process.argv.slice(2)));
    console.log(`${proof.platform}: ${proof.target}, ${proof.size} bytes, sha256 ${proof.binarySha256}, source ${proof.sourceSha256}, ` +
      `notices for ${proof.notices.crates} crates (${proof.notices.withoutLicenseFile.length} with no license file) -> ${dir}`);
  } catch (err) {
    console.error(`stage-gmaxd: ${err.message}`);
    process.exit(1);
  }
}
