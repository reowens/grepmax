// The R6-2g scratch repo: Markdown plans with status lines in frontmatter
// and boxes in their bodies, in several states and shapes, plus a code file
// and a text file with frontmatter.
//   node repo.mjs create <dir>   writes the repo
//   node repo.mjs change <dir>   changes it as a later session would: 2
//                                statuses flipped, 1 plan ignored, 1 deleted
import * as fs from "node:fs";
import * as path from "node:path";

const boxes = "## Work\n\n- [x] Done item\n- [ ] Open item\n- [~] **Partway 2026-12-09:** stopped at the parser\n- [!] blocked: external: vendor\n- [-] closed, nothing owed\n";
const body = (title) => `# ${title}\n\n${boxes}\n${"Plan text that explains the work in plain words.\n".repeat(12)}`;
const plan = (status, title) => `---\ntitle: ${title}\nstatus: ${status}\nowner: platform\n---\n${body(title)}`;

const files = {
  "docs/plans/a-active.md": plan("active", "Active plan"),
  "docs/plans/b-archived.md": plan("archived", "Archived plan"),
  "docs/plans/c-deprecated.md": `---\ntitle: Deprecated\nstatus: "deprecated" # replaced\n---\n${body("Deprecated plan")}`,
  "docs/plans/d-outdated.mdx": `﻿---\r\n'status': 'outdated'\r\ntitle: Outdated\r\n---\r\n${body("Outdated plan").replace(/\n/g, "\r\n")}`,
  "docs/plans/e-nofront.md": `# No frontmatter\n\nstatus: archived\n\n${boxes}`,
  "docs/plans/f-open.md": `---\nstatus: archived\ntitle: never closed\n${body("Open block")}`,
  "docs/plans/g-dup.md": `---\nstatus: archived\nstatus: active\n---\n${body("Two keys")}`,
  "docs/plans/h-big.md": `---\ntitle: ${"x".repeat(4500)}\nstatus: deprecated\n---\n${body("Big header")}`,
  "docs/plans/i-boundary.md": (() => {
    const opening = "---\nstatus: archived\n#";
    return `${opening}${"x".repeat(4092 - opening.length)}\n---x\n${body("Boundary")}`;
  })(),
  "docs/plans/j-paused.md": plan("paused", "Paused plan"),
  "docs/plans/k-later-archived.md": plan("active", "Later archived"),
  "docs/plans/l-later-active.md": plan("archived", "Later active"),
  "docs/plans/m-later-ignored.md": plan("outdated", "Later ignored"),
  "docs/plans/n-later-deleted.md": plan("deprecated", "Later deleted"),
  "docs/plans/o-u2028.md": `---\ntitle: a status: archived\n---\n${body("Line separator")}`,
  "docs/plans/p-kept-indexed.md": plan("archived", "Kept indexed"),
  "docs/plans/archived/q-old.md": plan("archived", "In an archive folder"),
  "docs/README.md": `# Docs\n\n${boxes}`,
  "src/code.ts": "export function add(a: number, b: number): number {\n  return a + b;\n}\n\nexport const status = 'archived';\n",
  "notes.txt": "---\nstatus: archived\n---\nPlain text with frontmatter.\n",
};

const [cmd, dir] = process.argv.slice(2);
if (cmd === "create") {
  for (const [rel, text] of Object.entries(files)) {
    const p = path.join(dir, rel);
    fs.mkdirSync(path.dirname(p), { recursive: true });
    fs.writeFileSync(p, text);
  }
  console.log(`${Object.keys(files).length} files`);
} else if (cmd === "change") {
  const w = (rel, text) => fs.writeFileSync(path.join(dir, rel), text);
  w("docs/plans/k-later-archived.md", plan("archived", "Later archived"));
  w("docs/plans/l-later-active.md", plan("active", "Later active"));
  w(".gitignore", "docs/plans/m-later-ignored.md\n");
  fs.rmSync(path.join(dir, "docs/plans/n-later-deleted.md"));
  console.log("changed 2 statuses, ignored 1 plan, deleted 1");
} else {
  console.error("usage: node repo.mjs create|change <dir>");
  process.exit(2);
}
