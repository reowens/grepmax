import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
// Node's answers for the recovery budget's sampler and ledger on a canned
// macOS host, the oracle for src/cli/admin/budget/tests.rs. Regenerate with
//   node_modules/.bin/tsx crates/gmaxd/check/cli/admin/budget-golden.mts > "$NEW_DIR/budget-golden.json"
import { reference } from "../../../../../scripts/reference.cjs";
const SRC = path.join(reference().root, "src");
const { sampleHostResources } = await import(SRC + "/lib/utils/host-resource.ts");
const { ResourceBudget } = await import(SRC + "/lib/utils/resource-budget.ts");
const { sanitizeStopDiagnostics } = await import(SRC + "/lib/utils/pressure-diagnostics.ts");
const zprint = "zone name size\ndata.kalloc.1024            1024          0K          0K          0           0        1000     0K      0   \n";
const ps = [
  "  501   100     1   100 Mon Dec  7 10:00:00 2026     /usr/local/bin/gmax",
  "  501   200   100   200 Mon Dec  7 10:00:01 2026     /usr/bin/python3",
  "  501   300     1   300 Mon Dec  7 10:00:02 2026     gmax-daemon",
  "  501   400     1   400 Mon Dec  7 10:00:03 2026     /bin/zsh",
  "    0   500   100   500 Mon Dec  7 10:00:04 2026     gmax-worker",
  "  501   600   100   600 Mon Dec  7 10:00:05 2026     ps",
].join("\n") + "\n";
const footprint = "gmax [100]: 64-bit    Footprint: 120 MB\npython3 [200]: 64-bit Footprint: 512 KB\ngmax-daemon [300]: 64-bit Footprint: 1.5 GB\n";
const canned = (extra = {}) => (cmd, args) => {
  const key = cmd === "sysctl" ? args[1] : cmd;
  const table = { zprint, ps, footprint, "vm.swapusage": "total = 2048.00M  used = 1.25G  free = 798.00M  (encrypted)", "kern.memorystatus_vm_pressure_level": "1\n", ...extra };
  const v = table[key];
  if (v === undefined) throw new Error("no " + key);
  return v;
};
let t = 0;
const base = (extra) => ({ platform: "darwin", pid: 100, uid: 501, now: () => 5000, monotonic: () => (t += 1), freeBytes: () => 3 * 1048576, processAlive: () => false, run: canned(extra) });
const out = {};
out.full = sampleHostResources([], base({}));
out.linux = sampleHostResources([], { ...base({}), platform: "linux" });
out.noFootprint = sampleHostResources([], base({ footprint: "gmax [100]: Footprint: 1 MB\n" }));
out.warn = sampleHostResources([], { ...base({ "kern.memorystatus_vm_pressure_level": "2" }), freeBytes: () => { throw new Error("x"); } });
out.badPs = sampleHostResources([999], base({ ps: "garbage" }));
// Budget: check and reserve on a scratch ledger.
const root = fs.mkdtempSync(path.join(os.tmpdir(), "gold-budget-"));
const sampleFor = (o) => (extra = []) => sampleHostResources(extra, { ...base({}), ...o });
const budget = (o = {}) => new ResourceBudget({ root, platform: "darwin", pid: 100, now: () => 5000, policy: () => "strict", requireClientRegistration: false, allowMemoryWarning: () => false, quarantine: () => null, latch: (r, d) => { out.latched = r; out.latchedDiagnostics = d ? sanitizeStopDiagnostics(d) : null; }, signal: () => { const e = new Error("x"); e.code = "ESRCH"; throw e; }, sampleMaxAgeMs: 10000, sample: sampleFor({}), ...o });
const msg = (f) => { try { return f(); } catch (e) { return "ERR " + e.message; } };
out.check = msg(() => budget().check());
const res = budget().reserve(512, "prune-helper");
out.ledger = fs.readdirSync(root).filter((n) => n.endsWith(".json")).map((n) => JSON.parse(fs.readFileSync(path.join(root, n), "utf8"))).map((r) => ({ ...r, nonce: "<n>" }));
out.overBudget = msg(() => budget().reserve(6000, "prune-helper"));
res.release();
out.afterRelease = fs.readdirSync(root).filter((n) => n.endsWith(".json")).length;
out.critical = msg(() => budget({ sample: sampleFor({ run: canned({ "kern.memorystatus_vm_pressure_level": "4" }) }) }).check());
out.quarantined = msg(() => budget({ quarantine: () => "host safety stop: x" }).check());
out.stale = msg(() => budget({ now: () => 99999 }).check());
fs.writeFileSync(path.join(root, "dead.json"), JSON.stringify({ version: 1, pid: 777, start: "s", nonce: "dead", mb: 64, kind: "k" }));
out.reaped = msg(() => budget().check()) && fs.existsSync(path.join(root, "dead.json"));
fs.writeFileSync(path.join(root, "bad.json"), "{}");
out.badRecord = msg(() => budget().check());
fs.rmSync(path.join(root, "bad.json"));
fs.writeFileSync(path.join(root, "x.json.tmp"), "");
out.tmp = msg(() => budget().check());
fs.rmSync(path.join(root, "x.json.tmp"));
// A process group: the reservation on its leader and the child's footprint count once.
const groupPs = ps + "  501   210   200   200 Mon Dec  7 10:00:06 2026     /usr/bin/python3\n";
const groupFootprint = footprint + "python3 [210]: 64-bit Footprint: 900 MB\n";
fs.writeFileSync(path.join(root, "group.json"), JSON.stringify({ version: 1, pid: 200, start: "Mon Dec 7 10:00:01 2026", nonce: "group", mb: 1024, kind: "embedding", groupPid: 200 }));
out.group = msg(() => budget({ sample: sampleFor({ run: canned({ ps: groupPs, footprint: groupFootprint }) }) }).reserve(6000, "prune-helper"));
fs.rmSync(root, { recursive: true, force: true });
console.log(JSON.stringify(out, null, 1));
