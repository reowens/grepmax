// The search probe for edits.mjs --probe against `gmaxd serve --watch`: after
// the catch-up and after each step it sends 1 search over the command's
// --socket, with a limit and a per-file cap at or above the store's row
// count, and checks that the step's files are present or absent. Where a
// step changed a file, some candidate row of it (the diagnostics' trace) must
// carry the hash of its bytes on disk (an anchor and every rewritten chunk
// do; a kept row keeps its old hash), and where the new text is in a chunk
// search returns, a returned row must hold it. Search's dedup drops chunks
// that overlap a kept one (the burst's trailing comments), so the vector
// stage count, every row the search saw, is recorded too.
// Returns { rows, seen, paths, missing, unexpected, staleText, staleHash, pass }.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import * as net from "node:net";
import * as path from "node:path";

const LIMIT = 1000;
const FIXTURE_FILES = ["README.md", "docs/guide.md", "py/stats.py", "src/app.ts", "src/format.ts", "src/math.ts", "swift/Greeter.swift", "tests/math.test.ts"];

// For each probe point: paths that must be present, paths that must be
// absent, paths whose current bytes must be indexed, and text a returned row
// of a path must contain.
const EXPECT = {
  "catch-up": { present: FIXTURE_FILES, absent: [] },
  create: { present: ["src/created.ts"], absent: [], fresh: ["src/created.ts"], text: { "src/created.ts": "export const created = 1;" } },
  modify: { present: ["src/math.ts"], absent: [], fresh: ["src/math.ts"], text: { "src/math.ts": "export const modified = 2;" } },
  rename: { present: ["src/formatted.ts"], absent: ["src/format.ts"], fresh: ["src/formatted.ts"] },
  delete: { present: [], absent: ["py/stats.py"] },
  burst: { present: ["src/app.ts"], absent: [], fresh: ["src/app.ts"] },
  "new-folder": { present: ["lib/a.ts", "lib/b.ts", "lib/deep/c.ts"], absent: [], fresh: ["lib/a.ts", "lib/b.ts", "lib/deep/c.ts"] },
  ignored: { present: [], absent: ["src/schema.generated.ts"] },
  gitignore: { present: [], absent: ["docs/guide.md"] },
  "mid-read": { present: ["tests/math.test.ts"], absent: [], fresh: ["tests/math.test.ts"], text: { "tests/math.test.ts": "// during the read" } },
};

function request(socket, body) {
  return new Promise((resolve, reject) => {
    const conn = net.createConnection(socket);
    let data = "";
    conn.setEncoding("utf8");
    conn.on("connect", () => conn.write(`${JSON.stringify(body)}\n`));
    conn.on("data", (d) => (data += d));
    conn.on("end", () => {
      try {
        resolve(JSON.parse(data));
      } catch (err) {
        reject(new Error(`unreadable answer: ${data.slice(0, 200)}`));
      }
    });
    conn.on("error", reject);
  });
}

export default async function probe({ after, root, args }) {
  const i = args.indexOf("--socket");
  if (i < 0) throw new Error("the command has no --socket");
  const answer = await request(args[i + 1], {
    cmd: "search",
    query: "export const function",
    projectRoot: root,
    limit: LIMIT,
    maxPerFile: LIMIT,
    diagnostics: true,
  });
  if (!answer.ok) throw new Error(`search failed: ${JSON.stringify(answer).slice(0, 300)}`);
  const texts = new Map();
  for (const item of answer.data) {
    const rel = path.relative(root, item.metadata?.path ?? item.path);
    if (!texts.has(rel)) texts.set(rel, []);
    texts.get(rel).push(String(item.text ?? ""));
  }
  const expect = EXPECT[after] ?? { present: [], absent: [] };
  const missing = expect.present.filter((p) => !texts.has(p));
  const unexpected = expect.absent.filter((p) => texts.has(p));
  const staleText = Object.entries(expect.text ?? {})
    .filter(([p, t]) => texts.has(p) && !texts.get(p).some((x) => x.includes(t)))
    .map(([p]) => p);
  const candidates = answer.diagnostics?.trace?.candidates ?? [];
  const staleHash = (expect.fresh ?? []).filter((p) => {
    const want = createHash("sha256").update(readFileSync(path.join(root, p))).digest("hex");
    return !candidates.some((c) => path.relative(root, c.path) === p && c.hash === want);
  });
  const seen = answer.diagnostics?.stages?.vector ?? null;
  return {
    rows: answer.data.length,
    seen,
    traced: candidates.length,
    truncated: answer.diagnostics?.trace?.truncated ?? null,
    paths: [...texts.keys()].sort(),
    missing,
    unexpected,
    staleText,
    staleHash,
    pass:
      seen !== null &&
      seen < LIMIT &&
      missing.length === 0 &&
      unexpected.length === 0 &&
      staleText.length === 0 &&
      staleHash.length === 0,
  };
}
