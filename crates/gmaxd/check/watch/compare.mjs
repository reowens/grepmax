// Records the scripted edits under a watcher command, and compares 2 recordings.
//
//   node compare.mjs record --out <recording.json> (--work <scratch dir> | --run <fixed dir>)
//                           [--home <dir>] [--probe <module>] -- <command> [args...]
//   node compare.mjs diff <a.json> <b.json>
//
// The command is the Node harness (tsx node-watch.ts) or `gmaxd watch`; it gets
// `--root <fresh copy>` appended. A diff groups each recording's batches by
// the step whose window they arrived in (catch-up before the first step), then
// by lane, and compares each file's ordered (action, reason) list there. Files
// may split across batches differently inside 1 step window, where both sides
// had the same time to batch them: that prints as a boundary note. A file whose
// list differs, a file in another step or lane, the same batches in another
// order, or a stdout line that is not a batch prints as a difference, and the
// diff exits 1.
import * as fs from "node:fs";
import { runEdits } from "./edits.mjs";

function windows(rec) {
  const marks = [{ name: "catch-up", t: 0 }, ...rec.steps.map((s) => ({ name: s.name, t: s.t }))];
  const out = new Map(marks.map((m) => [m.name, { live: [], background: [] }]));
  for (const { t, batch } of rec.batches) {
    let name = marks[0].name;
    for (const m of marks) if (t >= m.t) name = m.name;
    out.get(name)[batch.lane].push(batch);
  }
  return { order: marks.map((m) => m.name), groups: out };
}

function perFile(batches) {
  const files = new Map();
  for (const b of batches)
    for (const f of b.files) {
      if (!files.has(f.path)) files.set(f.path, []);
      files.get(f.path).push(`${f.action}${f.reason === null ? "" : `(${f.reason})`}`);
    }
  return files;
}

const shape = (batches) => batches.map((b) => `[${b.files.map((f) => f.path).join(" ")}]`).join(" ") || "none";

export function diff(a, b) {
  const wa = windows(a);
  const wb = windows(b);
  const lines = [];
  let differences = 0;
  for (const name of wa.order) {
    for (const lane of ["live", "background"]) {
      const ba = wa.groups.get(name)?.[lane] ?? [];
      const bb = wb.groups.get(name)?.[lane] ?? [];
      const fa = perFile(ba);
      const fb = perFile(bb);
      const paths = [...new Set([...fa.keys(), ...fb.keys()])].sort();
      let same = true;
      for (const p of paths) {
        const xa = (fa.get(p) ?? []).join(", ") || "absent";
        const xb = (fb.get(p) ?? []).join(", ") || "absent";
        if (xa !== xb) {
          same = false;
          differences++;
          lines.push(`DIFF ${name} ${lane} ${p}: ${xa} | ${xb}`);
        }
      }
      const sa = ba.map((x) => shape([x]));
      const sb = bb.map((x) => shape([x]));
      if (same && sa.join(" ") !== sb.join(" ")) {
        // The same batches in another order is a queue-order difference;
        // only a different split counts as a boundary.
        if ([...sa].sort().join(" ") === [...sb].sort().join(" ")) {
          differences++;
          lines.push(`DIFF ${name} ${lane} batch order: ${shape(ba)} | ${shape(bb)}`);
        } else lines.push(`boundary ${name} ${lane}: ${shape(ba)} | ${shape(bb)}`);
      }
    }
  }
  if (wa.order.join() !== wb.order.join()) {
    differences++;
    lines.push(`DIFF steps: ${wa.order.join(",")} | ${wb.order.join(",")}`);
  }
  for (const [label, rec] of [["a", a], ["b", b]]) {
    for (const u of rec.unreadable ?? []) {
      differences++;
      lines.push(`DIFF ${label} printed a line that is not a batch at ${u.t} ms: ${u.line}`);
    }
    if (rec.exit?.code !== 0) lines.push(`note: ${label} exited ${JSON.stringify(rec.exit)}`);
  }
  return { differences, lines };
}

const [verb, ...rest] = process.argv.slice(2);
if (verb === "record") {
  const dash = rest.indexOf("--");
  const opt = (name) => {
    const i = rest.indexOf(name);
    return i >= 0 && i < dash ? rest[i + 1] : undefined;
  };
  const out = opt("--out");
  const work = opt("--work");
  const run = opt("--run");
  if (dash < 0 || !out || !(work || run) || !rest[dash + 1]) {
    process.stderr.write(
      "usage: node compare.mjs record --out <recording.json> (--work <scratch dir> | --run <fixed dir>) [--home <dir>] [--probe <module>] -- <command> [args...]\n",
    );
    process.exit(2);
  }
  await runEdits({ command: rest[dash + 1], args: rest.slice(dash + 2), out, work, run, home: opt("--home"), probe: opt("--probe") });
  process.stderr.write(`recorded ${out}\n`);
} else if (verb === "diff" && rest.length === 2) {
  const [a, b] = rest.map((p) => JSON.parse(fs.readFileSync(p, "utf8")));
  const { differences, lines } = diff(a, b);
  process.stdout.write(`${rest[0]} | ${rest[1]}\n`);
  for (const line of lines) process.stdout.write(`${line}\n`);
  process.stdout.write(`${differences} difference(s)\n`);
  process.exit(differences > 0 ? 1 : 0);
} else {
  process.stderr.write("usage: node compare.mjs record|diff ...\n");
  process.exit(2);
}
