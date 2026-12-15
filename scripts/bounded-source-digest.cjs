const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");

// Frame each relative name and payload length. Artifacts are reusable only
// against this exact native source and locked dependency resolution.
function frame(root, files) {
  const digest = crypto.createHash("sha256");
  for (const relative of [...files].sort()) {
    const data = fs.readFileSync(path.join(root, relative));
    digest.update(`${Buffer.byteLength(relative)}:${relative}:${data.length}:`);
    digest.update(data);
  }
  return digest.digest("hex");
}

function walk(root, directory, keep, files) {
  for (const entry of fs.readdirSync(path.join(root, directory), {withFileTypes: true})) {
    const relative = `${directory}/${entry.name}`;
    if (entry.isSymbolicLink()) throw new Error("Native source symlink refused");
    if (entry.isDirectory()) walk(root, relative, keep, files);
    else if (entry.isFile() && keep(entry.name)) files.push(relative);
  }
  return files;
}

function nativeSourceDigest(root) {
  return frame(root, walk(root, "src", name => name.endsWith(".rs"), ["Cargo.toml", "Cargo.lock"]));
}

// The gmaxd binary also embeds files beside its Rust source: the command
// table and MCP catalog, the vendored lmdb-js and grammar crates, its link
// flags, and from the repo root the package version, the gemma2 contract
// and the Swift grammar. Names are framed relative to the repo root.
const GMAXD = "crates/gmaxd";
const GMAXD_FILES = [`${GMAXD}/Cargo.toml`, `${GMAXD}/Cargo.lock`, `${GMAXD}/.cargo/config.toml`,
  "package.json", "mlx-embed-server/gemma-contract.json", "grammars/tree-sitter-swift.wasm"];
function gmaxdSourceDigest(repo) {
  const files = [...GMAXD_FILES];
  walk(repo, `${GMAXD}/src`, name => name.endsWith(".rs") || name.endsWith(".json") || name.endsWith(".txt"), files);
  for (const folder of ["lmdb-js", "grammars"]) walk(repo, `${GMAXD}/${folder}`, () => true, files);
  return frame(repo, files);
}

module.exports = { nativeSourceDigest, gmaxdSourceDigest };
if (require.main === module) {
  const [first, second] = process.argv.slice(2);
  process.stdout.write(`${first === "--gmaxd" ? gmaxdSourceDigest(path.resolve(second)) : nativeSourceDigest(path.resolve(first))}\n`);
}
