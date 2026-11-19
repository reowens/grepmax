// Private experiment client. The operation owner supplies a loopback tunnel and
// guards the complete arm, including startup, transport, and child cleanup.
const fs = require("node:fs");
const path = require("node:path");
const { randomUUID, createHash } = require("node:crypto");
const { performance } = require("node:perf_hooks");
const {
  REMOTE_EMBEDDING_LIMITS, embeddingInputDigest, validatePreparedEmbeddingIdentity,
  validateRemoteEmbeddingRequest, validateRemoteEmbeddingResult,
} = require("../src/lib/workers/remote-embedding/protocol.ts");

function unitCpuUsec() {
  const relative = fs.readFileSync("/proc/self/cgroup", "utf8").trim().split("0::")[1];
  if (!relative || !/\/gmax-guard-[\da-f-]+\.service\/gmax-operation-[\da-f]+$/.test(relative)) {
    throw Error("Client requires an owned guarded operation");
  }
  // Includes the guard and SSH children, even when their processes have ended.
  const stat = fs.readFileSync(path.join("/sys/fs/cgroup", path.dirname(relative), "cpu.stat"), "utf8");
  const field = /^usage_usec (\d+)$/m.exec(stat);
  if (!field) throw Error("Unit CPU accounting unavailable");
  return Number(field[1]);
}

async function boundedJson(response, limit) {
  if (!response.ok) throw Error("Worker HTTP status " + response.status);
  const buffers = [];
  let length = 0;
  for await (const chunk of response.body) {
    length += chunk.byteLength;
    if (length > limit) throw Error("Worker response exceeds byte limit");
    buffers.push(Buffer.from(chunk));
  }
  return JSON.parse(Buffer.concat(buffers).toString("utf8"));
}

async function main() {
  const [mode, referenceDir, outputDir, port, tokenFile, startedMs] = process.argv.slice(2);
  const start = Number(startedMs), deadline = start + 175000;
  if (!["onnx", "mlx"].includes(mode) || !/^\d{1,5}$/.test(port) ||
      +port < 1 || +port > 65535 || !Number.isSafeInteger(start) ||
      start > Date.now() || deadline <= Date.now()) throw Error("Invalid arm parameters");
  const token = fs.readFileSync(tokenFile, "utf8").trim();
  if (!/^[a-f0-9]{64}$/i.test(token)) throw Error("Invalid session token");
  const info = JSON.parse(fs.readFileSync(path.join(referenceDir, "input.json"), "utf8"));
  const reference = JSON.parse(fs.readFileSync(path.join(referenceDir, "local.json"), "utf8"));
  const texts = info.selected.map(c => c.text);
  const savedDigest = createHash("sha256").update(JSON.stringify(texts)).digest("hex");
  if (texts.length !== 16 || reference.rows.length !== 16 || savedDigest !== reference.inputDigest ||
      savedDigest !== "9e6f1f5c4b0c457290d5038a4187cb4b25a6fbc277d74c8c1c1d832ad6656338") {
    throw Error("Saved 16-chunk reference differs");
  }
  const chunks = texts.map((text, index) => ({id: String(index), text}));
  const inputDigest = embeddingInputDigest(chunks);
  const epoch = randomUUID(), base = "http://127.0.0.1:" + port;
  const headers = {authorization: "Bearer " + token};
  const signal = () => AbortSignal.timeout(Math.max(1, deadline - Date.now()));
  const save = (name, data) => fs.writeFileSync(path.join(outputDir, name + ".json"),
    JSON.stringify(data), {mode: 0o600, flag: "wx"});
  unitCpuUsec();
  const health = await boundedJson(await fetch(base + "/health", {
    headers, redirect: "error", signal: signal(),
  }), 65536);
  if (health.status !== "ok" || health.backend !== mode || health.completedRequests !== 0 ||
      health.platform !== "darwin" || health.arch !== "arm64" ||
      health.denseDevice !== (mode === "mlx" ? "gpu" : "cpu") || health.colbertDevice !== "cpu" ||
      typeof health.instanceId !== "string" || !health.instanceId || !Number.isInteger(health.pid)) {
    throw Error("Unexpected fresh worker identity");
  }
  const identity = validatePreparedEmbeddingIdentity(health.identity);
  if (identity.generation.tier !== "small" || identity.generation.vectorDim !== 384 || identity.colbertDim !== 48) {
    throw Error("Worker model contract differs");
  }
  save("ready", {mode, health, startupToReadyMs: Date.now() - start, inputDigest, savedDigest});
  const times = [];
  for (const [index, phase] of ["first", "warm"].entries()) {
    const cpuStart = unitCpuUsec(), begin = performance.now();
    const request = validateRemoteEmbeddingRequest({
      protocolVersion: 1, jobId: randomUUID(), attemptId: randomUUID(), daemonEpoch: epoch,
      fileRevisionId: info.hash, identity, deadlineAt: deadline, chunks, inputDigest,
    });
    // Exclusive marker records actual submit intent. No retry after submission.
    save(phase + "-submit", {jobId:request.jobId, inputDigest, submittedAt:Date.now()});
    const response = await fetch(base + "/embed", { method: "POST", redirect: "error",
      signal: signal(), headers: {...headers,"content-type":"application/json"}, body: JSON.stringify(request) });
    const result = validateRemoteEmbeddingResult(await boundedJson(response, REMOTE_EMBEDDING_LIMITS.resultBytes), request);
    const serverMs = response.headers.get("x-gmax-server-ms");
    const metal = mode === "mlx" ? JSON.parse(response.headers.get("x-gmax-metal")) : null;
    if (mode === "mlx" && ["active","cache","peak"].some(k=>!Number.isSafeInteger(metal?.[k]) || metal[k]<0)) {
      throw Error("MLX allocation evidence unavailable");
    }
    if (response.headers.get("x-gmax-instance") !== health.instanceId ||
        response.headers.get("x-gmax-completed") !== String(index+1) ||
        !serverMs || !Number.isFinite(Number(serverMs)) || Number(serverMs)<0 || Date.now()>=deadline) {
      throw Error("Expired response or changed worker session");
    }
    const rows = result.vectors.map((v,i) => {
      if (Math.abs(Math.hypot(...v.dense)-1) > 0.005 || Math.abs(Math.hypot(...v.pooled)-1) > 0.005 ||
          v.tokenIds.length !== reference.rows[i].ids.length || v.tokenIds.some((id,k)=>id!==reference.rows[i].ids[k])) {
        throw Error("Vector norm or token identity differs at row " + i);
      }
      return {dense:v.dense, pooled:v.pooled, ids:v.tokenIds, packed:v.colbert, scale:v.scale};
    });
    const elapsedMs = performance.now() - begin, startupThroughResponseMs = Date.now() - start;
    const p3UnitCpuSec = (unitCpuUsec() - cpuStart)/1e6;
    times.push({phase,elapsedMs,p3UnitCpuSec,serverMs:Number(serverMs),metal,startupThroughResponseMs});
    save(phase, {inputDigest:savedDigest, rows, timing:times[index]});
    times[index].elapsedThroughOutputMs = performance.now() - begin;
    times[index].p3UnitCpuThroughOutputSec = (unitCpuUsec() - cpuStart)/1e6;
  }
  save("timings", {mode, instanceId:health.instanceId, pid:health.pid, times});
}
main().catch(e=>{console.error(e.message);process.exitCode=1;});
