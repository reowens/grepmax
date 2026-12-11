// A scripted stand-in for llama-server's OpenAI API, for the MCP replay's
// model tools. No model runs: it listens on loopback, `GET /v1/models` names
// the configured model (the `.gguf` file name, as `LlmServer.healthy` and
// `server.rs` compare it), and `POST /v1/chat/completions` answers from the
// script below, chosen by the request. Every request is appended to `log`
// as one line: method, path and body (headers differ by client and are not
// recorded).
//
//   node crates/gmaxd/check/cli/mcp/llm-stub.mjs [--log <file>]   (prints the port)
//
// Investigate turns are chosen by words in the question: `hold` waits HOLD_MS
// before answering (a cancel lands meanwhile), `leak` answers raw tool-call
// markup, `loop` calls `search` every round, `empty` answers no choices,
// `fail` answers 500, `blank` answers empty content, `shapes` calls every
// tool with arguments that are not an object; anything else calls every
// tool once, then answers. A review answers by `stub.review`:
// "findings" or "clean" after HOLD_MS (so its rounded duration is the same
// on both sides, and a cancel lands meanwhile), "prose" or "fail" at once.
import * as fs from "node:fs";
import * as http from "node:http";

export const STUB_MODEL = "stub-model.gguf";
export const HOLD_MS = 3000;

const completion = (message, finish = "stop") => ({
  choices: [{ finish_reason: finish, index: 0, message }],
  created: 0,
  model: STUB_MODEL,
  system_fingerprint: "b0-stub",
  object: "chat.completion",
  usage: { completion_tokens: 1, prompt_tokens: 1, total_tokens: 2 },
  id: "chatcmpl-stub",
});
// llama-server's message with `--reasoning-format deepseek`: the thoughts in
// `reasoning_content`, the tool calls parsed into `tool_calls`.
const assistant = (content, reasoning, calls) => ({
  role: "assistant",
  content,
  ...(reasoning !== undefined && { reasoning_content: reasoning }),
  ...(calls && { tool_calls: calls }),
});
const fn = (id, name, args) => ({ type: "function", function: { name, arguments: typeof args === "string" ? args : JSON.stringify(args) }, id });

function investigateTurn(body) {
  const question = String(body.messages?.find((m) => m.role === "user")?.content ?? "");
  const round = body.messages.filter((m) => m.role === "assistant").length;
  const final = !body.tools;
  if (/\bfail\b/.test(question)) return { status: 500, json: { error: { code: 500, message: "stub failure", type: "server_error" } } };
  if (/\bempty\b/.test(question)) return { json: { ...completion(null), choices: [] } };
  if (/\bblank\b/.test(question)) return { json: completion(assistant("", "nothing to say")) };
  if (/\bleak\b/.test(question)) {
    return { json: completion(assistant("<tool_call>\n<function=peek>\n<parameter=symbol>add</parameter>\n</function>\n</tool_call>", "I will peek.")) };
  }
  if (/\bshapes\b/.test(question) && round === 0 && !final) {
    const shapes = ["null", "[1]", '"s"', "5", "true", '["q"]'];
    const calls = ["search", "trace", "peek", "impact", "related", "nosuch"].flatMap((name) => shapes.map((a, i) => fn(`call_${name}_${i}`, name, a)));
    calls.push({ type: "function", function: { name: "peek" }, id: "call_bare" });
    return { json: completion(assistant(null, "Odd arguments.", calls), "tool_calls") };
  }
  if (/\bloop\b/.test(question) && !final) {
    return { json: completion(assistant(null, `round ${round}`, [fn(`call_${round}`, "search", { query: "add two numbers", max_count: 2 })]), "tool_calls") };
  }
  if (round === 0 && !final) {
    const calls = [
      fn("call_a", "search", { query: "compute the total of a list of values", max_count: 3 }),
      fn("call_b", "search", { query: "format a result", lang: "ts", file: "format" }),
      fn("call_c", "peek", { symbol: "computeTotal" }),
      fn("call_d", "trace", { symbol: "add", depth: 2 }),
      fn("call_e", "trace", { symbol: "nope" }),
      fn("call_f", "impact", { target: "src/math.ts" }),
      fn("call_g", "related", { file: "src/app.ts" }),
      fn("call_h", "peek", "{not json"),
      fn("call_i", "nosuch", {}),
      fn("call_j", "search", {}),
      { type: "custom", custom: { name: "x", input: "" }, id: "call_k" },
    ];
    return { json: completion(assistant("<think>Looking around first.</think>", "The question names a total.", calls), "tool_calls"), hold: /\bhold\b/.test(question) };
  }
  return {
    json: completion(assistant("<think>Enough evidence.</think>\n\ncomputeTotal in src/math.ts:3 sums the values with add.", "Answering now.")),
    hold: /\bhold\b/.test(question) && round > 0,
  };
}

function reviewTurn(stub) {
  const findings = {
    findings: [
      {
        file: "src/app.ts", line: 1, severity: "error", category: "logic_error", symbol: "runApp",
        message: "runApp does nothing", evidence: ["export function runApp() {}"], suggestion: "Call computeTotal",
      },
      { file: "src/app.ts", line: 1, severity: "warning", category: "missing_error_handling", symbol: "runApp", message: "No errors handled", evidence: [], suggestion: "" },
    ],
    summary: "1 error, 1 warning",
  };
  switch (stub.review) {
    case "clean":
      return { json: completion(assistant('{"findings": [], "summary": "Looks fine."}', "Nothing wrong.")), hold: true };
    case "prose":
      return { json: completion(assistant("I could not decide.", "")) };
    case "fail":
      return { status: 400, json: { error: { code: 400, message: "context too long", type: "invalid_request_error" } } };
    default:
      return {
        json: completion(assistant(`<think>Checking runApp.</think>\n\`\`\`json\n${JSON.stringify(findings, null, 2)}\n\`\`\``, "Checking.")),
        hold: true,
      };
  }
}

export function startLlmStub({ log } = {}) {
  const sockets = new Set();
  const stub = { review: "findings", port: 0, close: null };
  const server = http.createServer((req, res) => {
    let body = "";
    req.setEncoding("utf8");
    req.on("data", (d) => (body += d));
    req.on("end", () => {
      if (log) fs.appendFileSync(log, `${req.method} ${req.url} ${body}\n`);
      const send = ({ status = 200, json, hold }) => {
        const write = () => {
          if (res.destroyed) return;
          const text = JSON.stringify(json);
          res.writeHead(status, { "Content-Type": "application/json; charset=utf-8", "Content-Length": Buffer.byteLength(text) });
          res.end(text);
        };
        if (hold) setTimeout(write, HOLD_MS);
        else write();
      };
      if (req.method === "GET" && req.url === "/v1/models") {
        return send({ json: { models: [{ name: STUB_MODEL, model: STUB_MODEL }], object: "list", data: [{ id: STUB_MODEL, object: "model", created: 0, owned_by: "llamacpp" }] } });
      }
      if (req.method === "POST" && req.url === "/v1/chat/completions") {
        let parsed = {};
        try {
          parsed = JSON.parse(body);
        } catch {}
        const system = String(parsed.messages?.[0]?.content ?? "");
        return send(system.startsWith("You are a code investigation agent") ? investigateTurn(parsed) : reviewTurn(stub));
      }
      send({ status: 404, json: { error: { code: 404, message: "File Not Found", type: "not_found_error" } } });
    });
  });
  server.on("connection", (s) => {
    sockets.add(s);
    s.on("close", () => sockets.delete(s));
  });
  return new Promise((resolve) =>
    server.listen(0, "127.0.0.1", () => {
      stub.port = server.address().port;
      stub.close = () => new Promise((r) => (sockets.forEach((s) => s.destroy()), server.close(r)));
      resolve(stub);
    }),
  );
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const at = process.argv.indexOf("--log");
  const stub = await startLlmStub({ log: at > 0 ? process.argv[at + 1] : undefined });
  console.log(stub.port);
}
