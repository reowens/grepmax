// Shared by platform assembly, the release draft and the npm launcher.
// The expected digest comes from the wrapper, never from the payload itself.
const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");

const MANIFEST = "gmax-assets.json";
const EXECUTABLE = "bin/gmaxd";
const SHA256 = /^[a-f0-9]{64}$/;

function hashFile(file) {
  const hash = crypto.createHash("sha256");
  const fd = fs.openSync(file, "r");
  try {
    const buf = Buffer.allocUnsafe(1024 * 1024);
    for (let n; (n = fs.readSync(fd, buf)) > 0;) hash.update(buf.subarray(0, n));
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest("hex");
}

function regularFile(root, relative) {
  if (typeof relative !== "string" || /[\\:\x00-\x1f]/.test(relative)) throw new Error("Unsafe asset path");
  const parts = relative.split("/");
  let file = root;
  for (const part of parts) {
    if (!part || part === "." || part === "..") throw new Error(`Unsafe asset path: ${relative}`);
    file = path.join(file, part);
    if (fs.lstatSync(file).isSymbolicLink()) throw new Error(`Linked asset: ${file}`);
  }
  if (!fs.lstatSync(file).isFile()) throw new Error(`Expected regular file: ${file}`);
  return file;
}

function comparePaths(a, b) {
  return Buffer.compare(Buffer.from(a.path), Buffer.from(b.path));
}

function readAssets(dir, manifest, key) {
  const entry = manifest.binaries[key];
  if (manifest.schemaVersion !== 1 || !entry || !SHA256.test(entry.assetsSha256) ||
      typeof entry.target !== "string" || !entry.target || typeof manifest.version !== "string")
    throw new Error(`Incomplete wrapper metadata for ${key}`);
  const file = regularFile(dir, MANIFEST);
  if (fs.statSync(file).size > 1024 * 1024) throw new Error(`Oversized ${file}`);
  const bytes = fs.readFileSync(file);
  if (crypto.createHash("sha256").update(bytes).digest("hex") !== entry.assetsSha256)
    throw new Error(`${file} does not match the platform manifest`);
  const data = JSON.parse(bytes);
  if (data.schemaVersion !== 1 || data.version !== manifest.version || data.platform !== key ||
      data.target !== entry.target || data.executable !== EXECUTABLE || entry.file !== EXECUTABLE ||
      !SHA256.test(data.sourceSha256) || data.sourceSha256 !== manifest.sourceSha256 || !Array.isArray(data.files))
    throw new Error(`Invalid asset identity for ${key}`);

  const files = new Map();
  let previous;
  for (const record of data.files) {
    if (typeof record.path !== "string" || record.path === MANIFEST || record.path === "package.json" ||
        (previous && comparePaths(previous, record) >= 0) || !Number.isSafeInteger(record.size) ||
        record.size < 0 || !SHA256.test(record.sha256) || typeof record.executable !== "boolean")
      throw new Error(`Invalid asset record for ${key}: ${record.path}`);
    files.set(record.path, record);
    previous = record;
  }
  const binary = files.get(EXECUTABLE);
  if (!binary?.executable || binary.size !== entry.size || binary.sha256 !== entry.sha256)
    throw new Error(`Mismatched executable in ${file}`);
  const roots = { grammars: "grammars", plugins: "plugins", marketplace: ".claude-plugin", notices: "notices" };
  if (key === "darwin-arm64") roots.mlx = "mlx-embed-server";
  for (const [role, root] of Object.entries(roots)) {
    if (data.assets?.[role] !== root || !data.files.some(f => f.path.startsWith(root + "/")))
      throw new Error(`Missing ${role} in ${file}`);
  }
  if (!files.has("LICENSE") || !files.has("notices/NOTICE") || !files.has("plugins/grepmax/hooks.json") ||
      !files.has(".claude-plugin/marketplace.json") || !files.has("grammars/tree-sitter-swift.wasm"))
    throw new Error(`Incomplete shared assets in ${file}`);
  const ort = data.onnx;
  if (key.endsWith("-musl")) {
    if (ort?.kind !== "system" || ort.soname !== "libonnxruntime.so.1" || ort.minimumVersion !== "1.30")
      throw new Error(`Invalid system ONNX policy for ${key}`);
  } else {
    const lib = key === "darwin-arm64" ? "lib/libonnxruntime.1.dylib" : "lib/libonnxruntime.so.1";
    if (ort?.kind !== "bundled" || ort.path !== lib || !files.has(lib) || !ort.version ||
        !["pins.json", "LICENSE", "ThirdPartyNotices.txt"].every(name => files.has("notices/onnxruntime/" + name)))
      throw new Error(`Missing bundled ONNX Runtime for ${key}`);
  }
  const helper = data.maintenance;
  if (helper?.kind === "qualified") {
    const platform = key === "linux-x64-gnu" ? "linux-x64" : "darwin-arm64";
    const needed = ["manifest.json", "acceptance.json", "THIRD-PARTY-NOTICES.txt", `gmax-bounded-maintenance-${platform}`];
    if (!["darwin-arm64", "linux-x64-gnu"].includes(key) || helper.directory !== "dist/vendor/maintenance" ||
        needed.some(name => !files.has(helper.directory + "/" + name)) ||
        !files.get(helper.directory + "/gmax-bounded-maintenance-" + platform)?.executable)
      throw new Error(`Invalid maintenance payload for ${key}`);
  } else if (helper?.kind !== "unavailable" || !helper.reason) {
    throw new Error(`Missing maintenance policy for ${key}`);
  }
  return data;
}

function verifyAssets(dir, manifest, key, verify = hashFile) {
  const data = readAssets(dir, manifest, key);
  for (const record of data.files) {
    const file = regularFile(dir, record.path);
    const stat = fs.statSync(file);
    if (stat.size !== record.size || Boolean(stat.mode & 0o111) !== record.executable ||
        verify(file, record, stat) !== record.sha256) throw new Error(`Native asset mismatch: ${file}`);
  }
  return data;
}

module.exports = { MANIFEST, EXECUTABLE, hashFile, regularFile, comparePaths, readAssets, verifyAssets };
