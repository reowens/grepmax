#!/usr/bin/env node
const path = require("node:path");
const fs = require("node:fs");
const root = path.resolve(__dirname, "..");
// Dependency installation in the development checkout must never fetch a
// released binary. Only the packed consumer has the release download table.
if (!fs.existsSync(path.join(root, "crates/gmaxd/Cargo.toml"))) {
  require("./native-download.cjs").install(root).catch(error => {
    console.error(`gmax: ${error.message}. Check GitHub access, tar and write access to grepmax, then reinstall grepmax.`);
    process.exitCode = 1;
  });
}
