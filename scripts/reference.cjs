// Reference-side tools never resolve application modules from the candidate.
// Node >=22.12 can require synchronous ESM without an extra loader.
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL } = require("node:url");
const { referenceInputs, pinnedSource } = require("../crates/gmaxd/check/cli/inputs.mjs");
const { regularFile } = require("./gmax-assets.cjs");
let cached;
function configuredRoot() {
  const dir = process.env.GMAX_TS_REFERENCE;
  if (!dir || !path.isAbsolute(dir)) throw new Error("Set GMAX_TS_REFERENCE to the absolute pinned checkout");
  const root = fs.realpathSync(dir);
  const here = fs.realpathSync(path.resolve(__dirname, ".."));
  if (root === here || root.startsWith(here + path.sep) || here.startsWith(root + path.sep))
    throw new Error("Use a separate reference checkout");
  return root;
}

// Source-labelled evaluations need the corpus, without requiring a build.
function corpus() {
  const root = configuredRoot();
  pinnedSource(root);
  return root;
}

function reference() {
  const root = configuredRoot();
  if (cached?.root === root) return cached;
  cached = referenceInputs(root);
  return cached;
}

// Load the unchanged historical driver in this process, preserving its
// stdio, signal ownership, argv and scratch-home checks.
async function historical(relative) {
  const { root, entry } = reference();
  const file = regularFile(root, relative);
  pinnedSource(root)("ls-files", "--error-unmatch", "--", relative);
  process.env.GMAX_PACKAGE_ROOT = root;
  process.env.GMAX_NODE_ENTRY = entry;
  process.argv[1] = file;
  await import(pathToFileURL(file).href);
}
module.exports = { reference, historical, corpus };
