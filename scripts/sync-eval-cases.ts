import * as fs from "node:fs";
import * as path from "node:path";

const newEvalPath = path.resolve(__dirname, "../src/eval.ts");
const casesPattern = /export const cases: EvalCase\[] = ([\s\S]*?)\nconst topK/;

function extractCases(content: string, label: string) {
  const match = content.match(casesPattern);
  if (!match) {
    throw new Error(`Could not find cases array in ${label}`);
  }
  return match[1].trim();
}

function main() {
  // Generate a fixture inside a disposable copy. Never edit the oracle.
  const destination = process.argv[2];
  if (!destination) throw new Error("Usage: sync-eval-cases.ts <new fixture file>");
  const root: string = require("./reference.cjs").corpus();
  const oldEvalPath = path.join(root, "src/eval.ts");
  const output = path.join(
    fs.realpathSync(path.dirname(destination)),
    path.basename(destination),
  );
  if (output.startsWith(root + path.sep))
    throw new Error("Write the fixture outside GMAX_TS_REFERENCE");
  const newEval = fs.readFileSync(newEvalPath, "utf-8");
  const oldEval = fs.readFileSync(oldEvalPath, "utf-8");

  const newCases = extractCases(newEval, newEvalPath);
  extractCases(oldEval, oldEvalPath);
  const updatedOld = oldEval.replace(
    casesPattern,
    () => `export const cases: EvalCase[] = ${newCases}\nconst topK`,
  );

  fs.writeFileSync(output, updatedOld, { flag: "wx" });
  console.log(`Synced eval cases from ${newEvalPath} -> ${output}`);
}

main();
