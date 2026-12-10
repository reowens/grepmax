// Node's answers for the R6-2g parser check: for every .md and .mdx file
// under each folder given (read only), markdownDocStatus on the whole file,
// markdownDocStatus on the head readMarkdownDocStatus reads first (whole
// lines of the first 4,096 bytes, "undefined" for Node's undefined), and
// readMarkdownDocStatus itself ({"error": message} when it throws). 1 JSON line per file, sorted by path; the
// Rust side is the ignored test in src/markdown/status/tests.rs.
//
// usage: tsx node-status.ts <out.jsonl> <dir>...
import * as fs from "node:fs";
import * as path from "node:path";
import { markdownDocStatus, readMarkdownDocStatus } from "../../../../src/lib/index/markdown-status";

function walk(dir: string, out: string[]) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full, out);
    else if (entry.isFile() && /\.mdx?$/i.test(entry.name)) out.push(full);
  }
}

async function main() {
  const [outFile, ...dirs] = process.argv.slice(2);
  if (!outFile || dirs.length === 0) {
    process.stderr.write("usage: node-status.ts <out.jsonl> <dir>...\n");
    process.exit(2);
  }
  const lines: string[] = [];
  const counts: Record<string, number> = {};
  for (const dirArg of dirs) {
    const root = path.resolve(dirArg);
    const files: string[] = [];
    walk(root, files);
    files.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    for (const file of files) {
      const buffer = fs.readFileSync(file);
      const full = markdownDocStatus(buffer.toString("utf8"));
      const complete = buffer.length <= 4096;
      const head = complete ? buffer : buffer.subarray(0, 4096);
      const cut = complete ? head : head.subarray(0, head.lastIndexOf(10) + 1);
      const partial = markdownDocStatus(cut.toString("utf8"), complete);
      // A file over gmax's size limit throws; its message is the answer.
      const read = await readMarkdownDocStatus(file, root).catch((e: Error) => ({ error: e.message }));
      const key = typeof read === "object" && read !== null ? "error" : String(read);
      counts[key] = (counts[key] ?? 0) + 1;
      lines.push(JSON.stringify({ path: file, root, full, head: partial === undefined ? "undefined" : partial, read }));
    }
  }
  fs.writeFileSync(outFile, lines.length ? `${lines.join("\n")}\n` : "");
  process.stdout.write(`${JSON.stringify({ files: lines.length, read: counts })}\n`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
