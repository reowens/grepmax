#!/usr/bin/env node
process.title = "gmax";

import { PATHS } from "./config";
import { explicitCommand } from "./lib/utils/cli-command";
import { findLegacyProjectIndex } from "./lib/utils/legacy-index";
import { program } from "./cli-program";

// Detect legacy per-project .gmax/ directory
const legacyProjectData = findLegacyProjectIndex(
  process.cwd(),
  PATHS.globalRoot,
);
if (legacyProjectData) {
  console.log(`⚠️  Legacy per-project index detected at ${legacyProjectData}`);
  console.log("   gmax now uses a centralized index at ~/.gmax/lancedb/.");
  console.log("   Run 'gmax index' to re-index into the centralized store.");
}

// Recovery owns --version as a required table-version value. Keep the root
// package-version flag from consuming it; other commands retain global options.
if (explicitCommand(process.argv.slice(2)) === "recover")
  program.enablePositionalOptions();

program.parse();
