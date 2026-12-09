// Node's side of the store lease cross check: gmax's own StoreLease, with the
// same arguments and JSON lines as `gmaxd lease`.
//
// usage: HOME=<scratch> GMAX_HOME=<scratch> tsx node-lease.mts --store <dir>
//          --mode shared|exclusive [--timeout-ms n] [--poll-ms n] [--hold-ms n]
//          [--role r] [--then upgrade|downgrade] [--then-hold-ms n]
import * as os from "node:os";
import * as path from "node:path";

if (!process.env.HOME || !process.env.GMAX_HOME) {
  process.stderr.write("node-lease: set HOME and GMAX_HOME to scratch folders\n");
  process.exit(2);
}
if (path.resolve(process.env.GMAX_HOME) === path.join(os.userInfo().homedir, ".gmax")) {
  process.stderr.write("node-lease: GMAX_HOME is the live ~/.gmax\n");
  process.exit(2);
}

const arg = (k: string): string | undefined => {
  const i = process.argv.indexOf(`--${k}`);
  return i < 0 ? undefined : process.argv[i + 1];
};
const num = (k: string, d: number) => (arg(k) === undefined ? d : Number(arg(k)));
const emit = (v: unknown) => process.stdout.write(`${JSON.stringify(v)}\n`);
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

const { StoreLease, StoreLeaseTimeoutError } = await import(
  "../../../../src/lib/store/store-lease"
);

const store = arg("store");
const mode = arg("mode");
if (!store || (mode !== "shared" && mode !== "exclusive")) {
  process.stderr.write("usage: node-lease.mts --store <dir> --mode shared|exclusive\n");
  process.exit(2);
}
const timeoutMs = num("timeout-ms", 10_000);
const pollMs = num("poll-ms", 50);
const role = arg("role") ?? "node-lease";

function acquired(event: string, lease: any, started: number) {
  return {
    event,
    mode: lease.mode,
    pid: lease.owner.pid,
    processStart: lease.owner.processStart,
    nonce: lease.owner.nonce,
    role: lease.owner.role,
    waitedMs: Date.now() - started,
  };
}

function refused(error: any, started: number): never {
  const out: Record<string, unknown> = {
    event: "refused",
    error: error?.message ?? String(error),
  };
  if (error instanceof StoreLeaseTimeoutError) out.blockers = error.blockers;
  if (error?.name === "AbortError") out.aborted = true;
  out.waitedMs = Date.now() - started;
  emit(out);
  process.exit(3);
}

let started = Date.now();
let lease: any;
try {
  lease =
    mode === "shared"
      ? await StoreLease.acquireShared({ storeDir: store, timeoutMs, pollMs, role })
      : await StoreLease.acquireExclusive({ storeDir: store, timeoutMs, pollMs, role });
} catch (error) {
  refused(error, started);
}
emit(acquired("acquired", lease, started));
await sleep(num("hold-ms", 0));
const then = arg("then");
if (then) {
  started = Date.now();
  try {
    lease =
      then === "upgrade"
        ? await lease.upgrade({ timeoutMs, pollMs })
        : await lease.downgrade({ timeoutMs, pollMs });
  } catch (error) {
    await lease.release().catch(() => {});
    refused(error, started);
  }
  emit(acquired(then === "upgrade" ? "upgraded" : "downgraded", lease, started));
  await sleep(num("then-hold-ms", 0));
}
await lease.release();
emit({ event: "released" });
