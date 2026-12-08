#!/usr/bin/env node
// Fingerprints of the WASM grammars gmax loads (~/.gmax/grammars), read with
// gmax's own web-tree-sitter: ABI version, node kinds and field names.
// usage: node grammar-info.cjs <gmax-install-root> <name>...
const crypto = require("node:crypto");
const os = require("node:os");
const path = require("node:path");

async function main() {
  const [gmaxRoot, ...names] = process.argv.slice(2);
  const TS = require(
    require.resolve("web-tree-sitter", { paths: [path.join(gmaxRoot, "dist")] }),
  );
  await TS.Parser.init();
  for (const name of names) {
    const lang = await TS.Language.load(
      path.join(os.homedir(), ".gmax", "grammars", `tree-sitter-${name}.wasm`),
    );
    const kinds = [];
    for (let i = 0; i < lang.nodeTypeCount; i++)
      kinds.push(`${lang.nodeTypeForId(i)}:${lang.nodeTypeIsNamed(i) ? 1 : 0}`);
    const fields = [];
    for (let i = 1; i <= lang.fieldCount; i++) fields.push(lang.fieldNameForId(i));
    const digest = crypto
      .createHash("sha256")
      .update(`${kinds.join("\n")}\n--\n${fields.join("\n")}`)
      .digest("hex")
      .slice(0, 16);
    console.log(
      `${name} abi=${lang.abiVersion ?? lang.version} kinds=${lang.nodeTypeCount} fields=${lang.fieldCount} states=${lang.stateCount} digest=${digest}`,
    );
  }
}
main().catch((e) => {
  console.error(e);
  process.exit(1);
});
