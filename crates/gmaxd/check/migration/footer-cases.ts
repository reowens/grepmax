// footer-cases.ts: Node's agent footer (formatIndexStateFooter) for index states around a migration, written to
// footer-node.json, which crates/gmaxd/src/daemon/migration/tests.rs compares with gmaxd's footer.
// Run from the gmax root: node_modules/.bin/tsx crates/gmaxd/check/migration/footer-cases.ts
import { writeFileSync } from "node:fs";
import { formatIndexStateFooter } from "../../../../src/lib/output/index-state-footer";

const base = { indexing: true, pendingFiles: 200, verifying: false, failedFiles: 0, degraded: false, watcherMode: "native", catchupRunning: false, overflowCount: 0 };
const mig = (filesDone: number, filesLeft: number, filesFailed = 0) => ({ migration: { filesDone, filesLeft, filesFailed } });
const cases: Record<string, unknown> = {
  "before the first count": { ...base, catchupRunning: true },
  "first count, catch-up running": { ...base, catchupRunning: true, ...mig(0, 200) },
  "files left": { ...base, pendingFiles: 150, ...mig(50, 150) },
  "files left, 2 failed": { ...base, pendingFiles: 148, ...mig(50, 148, 2) },
  "catch-up running, 0 left": { ...base, pendingFiles: 0, catchupRunning: true, ...mig(200, 0) },
  "0 left, a batch running": { ...base, pendingFiles: 3, ...mig(200, 0) },
  "0 left, idle": { ...base, indexing: false, pendingFiles: 0, ...mig(200, 0) },
  "files left, 1 file failed terminally": { ...base, failedFiles: 1, ...mig(50, 150) },
  "files left, degraded": { ...base, degraded: true, ...mig(50, 150) },
  "files left, verifying": { ...base, verifying: true, ...mig(50, 150) },
  "files left, polling": { ...base, watcherMode: "polling", ...mig(50, 150) },
  "files left, not indexing": { ...base, indexing: false, ...mig(50, 150) },
};
const out = Object.entries(cases).map(([name, state]) => ({ name, state, footer: formatIndexStateFooter(state as never, { agent: true }) }));
writeFileSync(new URL("./footer-node.json", import.meta.url), `${JSON.stringify(out, null, 1)}\n`);
console.log(`${out.length} cases`);
