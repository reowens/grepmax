#!/usr/bin/env node
// A stand-in for llama-server, so a review runs end to end with no model:
// GET /v1/models names the configured model, POST /v1/chat/completions
// answers fixed findings. Every request is appended to the log as 1 JSON
// line (method, path, headers, body as text) when it arrives. With
// STUB_CHAT_DELAY_MS set, a chat answer waits that long after its line.
// usage: node stub-server.mjs <port> <model id> <request log>
import * as fs from "node:fs";
import * as http from "node:http";

const [port, modelId, logPath] = process.argv.slice(2);
if (!port || !modelId || !logPath) {
  console.error("usage: stub-server.mjs <port> <model id> <request log>");
  process.exit(2);
}

const CHAT_DELAY_MS = Number(process.env.STUB_CHAT_DELAY_MS || 0);

const FINDINGS = {
  findings: [
    {
      file: "src/math.ts",
      line: 3,
      severity: "error",
      category: "breaking_change",
      symbol: "add",
      message: "add now takes 3 arguments; callers pass 2.",
      evidence: ["src/use.ts:4 calls add(1, 2)"],
      suggestion: "Give c a default of 0.",
    },
    { file: "src/use.ts", message: "total may be NaN.", line: "7", evidence: [1, "x"] },
    { message: "dropped: no file" },
  ],
  summary: "1 breaking change.",
};

const server = http.createServer((req, res) => {
  const chunks = [];
  req.on("data", (c) => chunks.push(c));
  req.on("end", () => {
    const body = Buffer.concat(chunks).toString("utf8");
    fs.appendFileSync(
      logPath,
      `${JSON.stringify({ method: req.method, path: req.url, headers: req.headers, body })}\n`,
    );
    res.setHeader("Content-Type", "application/json");
    if (req.method === "GET" && req.url === "/v1/models") {
      res.end(JSON.stringify({ object: "list", data: [{ id: modelId, object: "model" }] }));
      return;
    }
    if (req.method === "POST" && req.url === "/v1/chat/completions") {
      const content = `<think>reasoning</think>\n\`\`\`json\n${JSON.stringify(FINDINGS)}\n\`\`\``;
      const answer = JSON.stringify({
        id: "stub",
        object: "chat.completion",
        created: 0,
        model: modelId,
        choices: [{ index: 0, finish_reason: "stop", message: { role: "assistant", content } }],
      });
      setTimeout(() => res.end(answer), CHAT_DELAY_MS);
      return;
    }
    res.statusCode = 404;
    res.end(JSON.stringify({ error: { message: "not found" } }));
  });
});
server.listen(Number(port), "127.0.0.1", () => console.log(`stub listening on ${port}`));
