// Node's side of the review check: what daemon.ts's reviewCommit runs,
// `LlmServer.ensure()` then `reviewCommit`, against whatever GMAX_LLM_*
// names (the stub server). Prints the result as 1 JSON line.
// usage: tsx node-review.ts <project root> [commit ref]
import { LlmServer } from "../../../../src/lib/llm/server";
import { reviewCommit } from "../../../../src/lib/llm/review";

const [projectRoot, commitRef = "HEAD"] = process.argv.slice(2);
if (!projectRoot) {
  console.error("usage: node-review.ts <project root> [commit ref]");
  process.exit(2);
}
async function main() {
  await new LlmServer().ensure();
  const result = await reviewCommit({ commitRef, projectRoot });
  console.log(JSON.stringify(result));
  // The worker pool the context tools started keeps the process alive.
  process.exit(0);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
