import * as path from "node:path";
import { Command } from "commander";
import { recordDeclined } from "../lib/utils/repo-status";

export const decline = new Command("decline")
  .description(
    "Record that a project should not be indexed, so agent sessions stop offering to",
  )
  .argument("[dir]", "Project directory (defaults to current directory)")
  .addHelpText(
    "after",
    `
Writes the repo root to declined.json in the gmax home. Nothing is indexed or
removed. A later \`gmax add\` in the same repo indexes it and clears the entry.
`,
  )
  .action((dir?: string) => {
    try {
      const { root } = recordDeclined(dir ? path.resolve(dir) : process.cwd());
      console.log(
        `gmax will not offer to index ${root}. Run \`gmax add\` there to index it later.`,
      );
    } catch (error) {
      console.error(
        `gmax: could not record the choice: ${error instanceof Error ? error.message : String(error)}`,
      );
      process.exitCode = 1;
    }
  });
