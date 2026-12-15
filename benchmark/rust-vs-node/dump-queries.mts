// Dumps the 116 eval queries (src/eval.ts against the gmax repo, the express
// and lodash sets of src/eval-oss.ts) to queries.json:
//   node --import tsx benchmark/rust-vs-node/dump-queries.mts
import * as fs from "node:fs";
const m = await import(new URL("../../src/eval.ts", import.meta.url).href);
const src = fs.readFileSync(new URL("../../src/eval-oss.ts", import.meta.url), "utf8");
const arr = (name: string) => {
  const i = src.indexOf(`const ${name}: OssCase[] = [`);
  const j = src.indexOf("\n];", i);
  return new Function("return " + src.slice(src.indexOf("[", i), j) + "\n]")();
};
const out = {
  gmax: m.cases.map((c: any) => c.query),
  express: arr("EXPRESS_CASES").map((c: any) => c.query),
  lodash: arr("LODASH_CASES").map((c: any) => c.query),
};
console.log(Object.entries(out).map(([k, v]) => `${k}=${v.length}`).join(" "));
fs.writeFileSync(new URL("./queries.json", import.meta.url), JSON.stringify(out, null, 1));
