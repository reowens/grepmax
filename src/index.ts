#!/usr/bin/env node
process.title = "gmax";

import * as fs from "node:fs";
import * as path from "node:path";
import { program } from "commander";
import { add } from "./commands/add";
import { audit } from "./commands/audit";
import { installClaudeCode } from "./commands/claude-code";
import { installCodex } from "./commands/codex";
import { compact } from "./commands/compact";
import { config } from "./commands/config";
import { context } from "./commands/context";
import { dead } from "./commands/dead";
import { decline } from "./commands/decline";
import { diff } from "./commands/diff";
import { doctor } from "./commands/doctor";
import { installDroid, uninstallDroid } from "./commands/droid";
import { extract } from "./commands/extract";
import { ftsRefresh } from "./commands/fts-refresh";
import { helpAgent } from "./commands/help-agent";
import { impact } from "./commands/impact";
import { index } from "./commands/index";
import { investigateCmd } from "./commands/investigate";
import { list } from "./commands/list";
import { llm } from "./commands/llm";
import { log } from "./commands/log";
import { mcp } from "./commands/mcp";
import { installOpencode, uninstallOpencode } from "./commands/opencode";
import { peek } from "./commands/peek";
import { plugin } from "./commands/plugin";
import { project } from "./commands/project";
import { recent } from "./commands/recent";
import { recover } from "./commands/recover";
import { related } from "./commands/related";
import { remove } from "./commands/remove";
import { repair } from "./commands/repair";
import { review } from "./commands/review";
import { search } from "./commands/search";
import { serve } from "./commands/serve";
import { setup } from "./commands/setup";
import { similar } from "./commands/similar";
import { skeleton } from "./commands/skeleton";
import { status } from "./commands/status";
import { summarize } from "./commands/summarize";
import { surprises } from "./commands/surprises";
import { symbols } from "./commands/symbols";
import { testFind } from "./commands/test-find";
import { trace } from "./commands/trace";
import { watch } from "./commands/watch";
import { PATHS } from "./config";
import { explicitCommand } from "./lib/utils/cli-command";
import { findLegacyProjectIndex } from "./lib/utils/legacy-index";

program
  .name("gmax")
  .description("Semantic code search — finds code by meaning, not just strings")
  .version(
    JSON.parse(
      fs.readFileSync(path.join(__dirname, "../package.json"), {
        encoding: "utf-8",
      }),
    ).version,
  )
  .option(
    "--store <string>",
    "The store to use (auto-detected if not specified)",
    process.env.GMAX_STORE || undefined,
  );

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

// Wire global --store to per-command --root so cross-project queries work
program.hook("preAction", (_thisCommand, actionCommand) => {
  const globals = actionCommand.optsWithGlobals?.() ?? {};
  if (globals.store && !actionCommand.getOptionValue?.("root")) {
    try {
      actionCommand.setOptionValue("root", globals.store);
    } catch {
      // Command may not have --root; that's fine
    }
  }
});

// Core commands
program.addCommand(search, { isDefault: true });
program.addCommand(add);
program.addCommand(remove);
program.addCommand(decline);
program.addCommand(index);
program.addCommand(status);
program.addCommand(helpAgent);
program.addCommand(list);
program.addCommand(skeleton);
program.addCommand(symbols);
program.addCommand(trace);
program.addCommand(extract);
program.addCommand(peek);
program.addCommand(dead);
program.addCommand(audit);
program.addCommand(project);
program.addCommand(related);
program.addCommand(log);
program.addCommand(recent);
program.addCommand(diff);
program.addCommand(testFind);
program.addCommand(impact);
program.addCommand(similar);
program.addCommand(surprises);
program.addCommand(context);

// Services
program.addCommand(serve);
program.addCommand(watch);
program.addCommand(mcp);
program.addCommand(summarize);
program.addCommand(llm);
program.addCommand(investigateCmd);
program.addCommand(review);

// Setup & diagnostics
program.addCommand(setup);
program.addCommand(config);
program.addCommand(doctor);
program.addCommand(repair);
program.addCommand(recover);
program.addCommand(ftsRefresh);
program.addCommand(compact);

// Plugins
program.addCommand(plugin);

// Legacy plugin installers (hidden — use `gmax plugin` instead)
(installClaudeCode as any)._hidden = true;
program.addCommand(installClaudeCode);
(installCodex as any)._hidden = true;
program.addCommand(installCodex);
(installDroid as any)._hidden = true;
program.addCommand(installDroid);
(uninstallDroid as any)._hidden = true;
program.addCommand(uninstallDroid);
(installOpencode as any)._hidden = true;
program.addCommand(installOpencode);
(uninstallOpencode as any)._hidden = true;
program.addCommand(uninstallOpencode);

// Recovery owns --version as a required table-version value. Keep the root
// package-version flag from consuming it; other commands retain global options.
if (explicitCommand(process.argv.slice(2)) === "recover")
  program.enablePositionalOptions();

program.parse();
