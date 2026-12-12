// A loopback stand-in for the hosts gmax downloads from on first run
// (huggingface.co for the models and ColBERT's skiplist, github.com for the
// Tree-sitter grammars), so no harness case reaches the network. It serves
// `<root>/<host>/<path>` for `GET /<host>/<path>`: a missing file is a 404,
// and a sidecar `<file>.status` holding a number answers that status with
// no body. `Range: bytes=a-b` gets a 206, as the hub answers transformers.js'
// size probes. Each request is appended to `log` as `<method> /<host>/<path>
// <user-agent>`; the order is each client's own, so a harness never compares
// it between sides.
//
// The commands reach it through GMAX_DOWNLOAD_ORIGIN=http://127.0.0.1:<port>:
// gmaxd reads it in `cli::admin::download`, and Node's CLI through
// download-preload.mjs (NODE_OPTIONS=--import), which rewrites fetch.
//
//   node crates/gmaxd/check/cli/download-stub.mjs --root <dir> --log <file> --port-file <file> [--ttl <ms>]
import * as fs from "node:fs";
import * as http from "node:http";
import * as path from "node:path";

const args = Object.fromEntries(
  process.argv.slice(2).reduce((acc, a, i, all) => {
    if (a.startsWith("--")) acc.push([a.slice(2), all[i + 1]]);
    return acc;
  }, []),
);
const root = path.resolve(args.root);

const server = http.createServer((req, res) => {
  const url = decodeURIComponent((req.url ?? "/").split("?")[0]);
  if (args.log) fs.appendFileSync(args.log, `${req.method} ${url} ${req.headers["user-agent"] ?? "-"}\n`);
  const file = path.join(root, url);
  if (!file.startsWith(`${root}/`)) {
    res.writeHead(400).end();
    return;
  }
  if (fs.existsSync(`${file}.status`)) {
    res.writeHead(Number(fs.readFileSync(`${file}.status`, "utf8").trim()), { "content-length": 0 }).end();
    return;
  }
  let body;
  try {
    body = fs.readFileSync(file);
  } catch {
    res.writeHead(404, { "content-length": 9 }).end("Not Found");
    return;
  }
  const range = /^bytes=(\d+)-(\d*)$/.exec(req.headers.range ?? "");
  if (range) {
    const start = Number(range[1]);
    const end = Math.min(range[2] ? Number(range[2]) : body.length - 1, body.length - 1);
    const part = body.subarray(start, end + 1);
    res.writeHead(206, { "content-length": part.length, "content-range": `bytes ${start}-${end}/${body.length}` });
    res.end(req.method === "HEAD" ? undefined : part);
    return;
  }
  res.writeHead(200, { "content-length": body.length });
  res.end(req.method === "HEAD" ? undefined : body);
});
// Idle keep-alive sockets close at once, so a client's pool never holds its
// process open waiting on this server.
server.keepAliveTimeout = 1;
server.listen(0, "127.0.0.1", () => {
  const tmp = `${args["port-file"]}.t`;
  fs.writeFileSync(tmp, String(server.address().port));
  fs.renameSync(tmp, args["port-file"]);
});
setTimeout(() => process.exit(0), Number(args.ttl ?? 600_000)).unref();
process.on("SIGTERM", () => process.exit(0));
