#!/usr/bin/env node
// A stand-in for mlx-embed-server (`mlx-embed-server/server.py`): GET /health
// and POST /embed with fixed vectors, so the MLX client's Node and Rust sides
// can be compared without Apple Silicon or a model.
//
//   node crates/gmaxd/check/cli/mlx-stub.mjs --ready <file> --mode-file <file> --log <file>
//
// Listens on 127.0.0.1 at a free port, written to `--ready` once listening.
// Each request reads `--mode-file` (default `up`) and appends
// `<method> <path> <body>` to `--log`, so a harness can compare the requests
// each side sent. Modes:
//   up           health answers the model, embed answers a vector per text
//   error500     embed answers 500 (the client falls back to the CPU)
//   error409     embed answers 409, as for a model that is not loaded (the client throws)
//   bad-vectors  embed answers vectors of the wrong size (the client throws)
//   slow         embed answers after 11 s, past the client's 10 s deadline
//   wrong-model  health answers another model (the client falls back)
import * as fs from "node:fs";
import * as http from "node:http";

const args = Object.fromEntries(
  process.argv.slice(2).reduce((acc, a, i, all) => {
    if (a.startsWith("--")) acc.push([a.slice(2), all[i + 1]]);
    return acc;
  }, []),
);
const MODEL = args.model ?? "ibm-granite/granite-embedding-small-english-r2";
const DIM = Number(args.dim ?? 384);

const mode = () => {
  try {
    return fs.readFileSync(args["mode-file"], "utf8").trim() || "up";
  } catch {
    return "up";
  }
};

/// A unit vector fixed by the text: the same text gets the same vector.
function vector(text, dim) {
  let h = 2166136261;
  for (const ch of text) h = Math.imul(h ^ ch.codePointAt(0), 16777619) >>> 0;
  const v = Array.from({ length: dim }, (_, i) => Math.sin(h * 0.001 + i * 0.37));
  const norm = Math.sqrt(v.reduce((s, x) => s + x * x, 0)) || 1;
  return v.map((x) => Math.fround(x / norm));
}

function send(res, status, body) {
  const text = JSON.stringify(body);
  res.writeHead(status, { "content-type": "application/json", "content-length": Buffer.byteLength(text) });
  res.end(text);
}

const server = http.createServer((req, res) => {
  const chunks = [];
  req.on("data", (c) => chunks.push(c));
  req.on("end", () => {
    const body = Buffer.concat(chunks).toString("utf8");
    const m = mode();
    if (args.log) fs.appendFileSync(args.log, `${req.method} ${req.url} ${body}\n`);
    if (req.method === "GET" && req.url === "/health") {
      return send(res, 200, { status: "ok", model: m === "wrong-model" ? "other/model" : MODEL });
    }
    if (req.method !== "POST" || req.url !== "/embed") return send(res, 404, { detail: "Not Found" });
    let texts;
    try {
      texts = JSON.parse(body).texts;
    } catch {
      return send(res, 422, { detail: "invalid body" });
    }
    if (m === "error500") return send(res, 500, { detail: "embedding failed" });
    if (m === "error409") return send(res, 409, { detail: `Requested model ${JSON.parse(body).expected_model} is not loaded` });
    const answer = () =>
      send(res, 200, {
        vectors: texts.map((t) => vector(t, m === "bad-vectors" ? DIM - 1 : DIM)),
        dim: m === "bad-vectors" ? DIM - 1 : DIM,
        model: MODEL,
      });
    if (m === "slow") setTimeout(answer, 11_000);
    else answer();
  });
});
server.listen(0, "127.0.0.1", () => {
  if (args.ready) fs.writeFileSync(args.ready, String(server.address().port));
  else console.log(server.address().port);
});
