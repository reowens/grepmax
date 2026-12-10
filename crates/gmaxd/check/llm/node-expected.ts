// Node's answers for the review's pure steps on fixed inputs, written as
// JSON for gmaxd's unit tests (src/daemon/commands/llm/tests.rs). review.ts
// keeps its prompt builders and parser private, so a copy with an export
// line and absolute imports is written to $TMPDIR and loaded from there.
//
//   node --import tsx crates/gmaxd/check/llm/node-expected.ts > crates/gmaxd/check/llm/node-expected.json
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";
import { detectLanguages, extractSymbols } from "../../../../src/lib/llm/diff";
import { computeRiskTable, formatRiskTable } from "../../../../src/lib/review/risk";

const LIB = path.resolve(__dirname, "../../../../src/lib");

async function privateReview() {
  const src = fs
    .readFileSync(path.join(LIB, "llm", "review.ts"), "utf8")
    .replaceAll('from "../', `from "${LIB}/`)
    .replaceAll('from "./', `from "${LIB}/llm/`)
    .replaceAll('from "openai"', `from "${require.resolve("openai", { paths: [LIB] })}"`);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-review-"));
  const file = path.join(dir, "review-private.ts");
  fs.writeFileSync(
    file,
    `${src}\nexport { buildSystemPrompt, buildUserPrompt, parseFindings, stripThinkTags };\n`,
  );
  return import(pathToFileURL(file).href);
}

const contents = [
  "",
  '{"findings": [], "summary": "Clean commit — no runtime risks identified."}',
  '<think>reasoning {"findings": 1}</think>\n```json\n{"findings":[{"file":"a.ts","line":"42","severity":"error","category":"security","symbol":"f","message":"m","evidence":["x",1,null,[1,2],{"a":1},true],"suggestion":"s"}],"summary":"S"}\n```',
  'Here you go: {"findings":[{"file":"b.py","message":"msg","line":3.5}]} trailing',
  '{"findings":[{"file":"","message":"no file"},{"file":"x","message":"ok","line":"abc","severity":"warning","category":"","symbol":0,"suggestion":null}],"summary":0}',
  '{"findings":[{"file":"only","message":""}],"summary":"none valid"}',
  '{"findings":[[1],"str",5,null,{"file":7,"message":true,"line":true,"evidence":"no"}],"summary":["a","b"]}',
  '{"findings": "nope"}',
  "not json at all",
  '<thinking>a</thinking><think>b</think>   {"findings":[{"file":"f","message":"m","line":"0x1A"}],"summary":{"k":1}}',
  '```json\n{"findings":[{"file":"f","message":"m","line":"  12  "}],"summary":"fenced"}\n```   ',
  '{"findings":[{"file":"f","message":"m","line":1e400}]}',
  '{"findings":[{"file":"f","message":"m","line":-0,"severity":"ERROR"}],"summary":"dup","summary":"last"}',
  '{} {"findings":[]}',
  '<think>unclosed {"findings":[]}',
];

const diffs = [
  "@@ -1,3 +1,4 @@ export function add(a: number, b: number) {\n+export class Calculator {\n+  def run_it(x):\n+func swiftThing() {}\n+++ b/file\n x",
  "@@ -10 +10 @@\n+const x = 1\n@@ -20,2 +20,2 @@ public static func\n@@@ -1 +1 @@@ combined x\n+  myfunction  helper_name(",
  "@@ -1 +1 @@ class A\n+function a() {}\n+function bb() {}\n+function cc() {}\n+function dd() {}\n+function ee() {}\n+function ff() {}\n+function gg() {}\n+function hh() {}\n+function ii() {}\n+function jj() {}\n+function kk() {}",
];

const fileSets = [
  ["src/a.ts", "x.tsx", "y.JS", "lib.rs", "m.kt", "n.kts", "s.swift", "p.py", "g.go", "README.md"],
  ["a.ts.bak", "b.jsx", "c.ts"],
  [],
];

const riskInputs = [
  { symbol: "beta", file: "src/b.ts", line: 4, callerCount: 3, hasTests: false, churn: 7 },
  { symbol: "alpha", file: "src/a.ts", line: 1, callerCount: 3, hasTests: false, churn: 7 },
  { symbol: "gamma", file: "(unindexed)", line: 0, callerCount: 0, hasTests: true, churn: 0 },
  { symbol: "delta", file: "d.py", line: 12, callerCount: 10, hasTests: true, churn: 1 },
  { symbol: "eps", file: "e.go", line: 2, callerCount: 0, hasTests: false, churn: 2 },
];

async function main() {
  const review = await privateReview();
  const languageSets = [[], ["typescript"], ["swift", "kotlin", "python"], ["kotlin", "typescript", "swift"]];
  const info = { hash: "h", short: "abc1234", message: "fix: a | b", author: "A", date: "D" };
  const userCases = [
    { diff: "diff --git a b\n+x", symbols: [], context: "", risk: "" },
    {
      diff: "d",
      symbols: ["add", "multiply"],
      context: "### Callers & Dependents\npeek\n",
      risk: formatRiskTable(computeRiskTable(riskInputs), { agent: false }),
    },
  ];
  const out = {
    systemPrompts: languageSets.map((langs) => ({ langs, prompt: review.buildSystemPrompt(langs) })),
    userPrompts: userCases.map((c) => ({
      ...c,
      info,
      prompt: review.buildUserPrompt(info, c.diff, c.symbols, c.context, c.risk),
    })),
    parse: contents.map((content) => {
      try {
        return { content, result: review.parseFindings(content) };
      } catch (e) {
        return { content, error: (e as Error).message };
      }
    }),
    symbols: diffs.map((diff) => ({ diff, symbols: extractSymbols(diff) })),
    languages: fileSets.map((files) => ({ files, languages: detectLanguages(files) })),
    risk: {
      inputs: riskInputs,
      rows: computeRiskTable(riskInputs),
      human: formatRiskTable(computeRiskTable(riskInputs), { agent: false }),
      agent: formatRiskTable(computeRiskTable(riskInputs), { agent: true }),
      empty: [formatRiskTable([], { agent: false }), formatRiskTable([], { agent: true })],
    },
  };
  process.stdout.write(`${JSON.stringify(out, null, 2)}\n`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
