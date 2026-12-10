#!/usr/bin/env node
// Compares Node's and gmaxd's sides of the review check: the requests each
// sent the stub (method and path in order, then each chat body byte for
// byte; headers are listed, since the openai client adds its own), and the
// report each wrote, byte for byte once its clock fields are blanked.
// usage: node compare.mjs <node requests> <rust requests> <node report> <rust report>
import * as fs from "node:fs";

const [nodeReq, rustReq, nodeReport, rustReport] = process.argv.slice(2);
const lines = (p) =>
  fs.readFileSync(p, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l));
let failures = 0;
const check = (label, ok, detail = "") => {
  console.log(`${ok ? "PASS" : "FAIL"} ${label}${detail ? `: ${detail}` : ""}`);
  if (!ok) failures++;
};

const a = lines(nodeReq);
const b = lines(rustReq);
const seq = (rs) => rs.map((r) => `${r.method} ${r.path}`).join(", ");
check("request sequence", seq(a) === seq(b), `node [${seq(a)}] rust [${seq(b)}]`);
const chats = (rs) => rs.filter((r) => r.path === "/v1/chat/completions");
const [ca, cb] = [chats(a), chats(b)];
for (let i = 0; i < Math.max(ca.length, cb.length); i++) {
  const x = ca[i]?.body ?? "";
  const y = cb[i]?.body ?? "";
  let at = -1;
  for (let j = 0; j < Math.max(x.length, y.length); j++)
    if (x[j] !== y[j]) {
      at = j;
      break;
    }
  check(
    `chat body ${i + 1} byte-equal (${x.length} and ${y.length} chars)`,
    at < 0,
    at < 0 ? "" : `first difference at ${at}: node ${JSON.stringify(x.slice(at - 40, at + 80))} rust ${JSON.stringify(y.slice(at - 40, at + 80))}`,
  );
}
for (const [i, r] of a.entries()) {
  const other = b[i]?.headers ?? {};
  const keys = [...new Set([...Object.keys(r.headers), ...Object.keys(other)])].sort();
  const diff = keys.filter((k) => r.headers[k] !== other[k]);
  console.log(
    `headers ${i + 1} ${r.method} ${r.path}: ${diff.length ? diff.map((k) => `${k} node=${JSON.stringify(r.headers[k])} rust=${JSON.stringify(other[k])}`).join("; ") : "equal"}`,
  );
}

const blank = (p) =>
  fs
    .readFileSync(p, "utf8")
    .replace(/"(session_start|timestamp)": "[^"]*"/g, '"$1": "<time>"')
    .replace(/"duration_seconds": [0-9.]+/g, '"duration_seconds": "<n>"');
const [ra, rb] = [blank(nodeReport), blank(rustReport)];
check("report byte-equal (clock fields blanked)", ra === rb);
if (ra !== rb) {
  const la = ra.split("\n");
  const lb = rb.split("\n");
  for (let i = 0; i < Math.max(la.length, lb.length); i++)
    if (la[i] !== lb[i]) console.log(`  line ${i + 1}: node ${JSON.stringify(la[i])} rust ${JSON.stringify(lb[i])}`);
}
process.exit(failures ? 1 : 0);
