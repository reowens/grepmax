import { type ChildProcess, execSync, spawn } from "node:child_process";
import * as fs from "node:fs";
import * as http from "node:http";
import * as path from "node:path";
import { PATHS } from "../../config";
import { readGlobalConfig } from "../index/index-config";
import { openRotatedLog } from "../utils/log-rotate";
import { terminateProcessGroup } from "../utils/process";
import { resourceBudget } from "../utils/resource-budget";
import { getLlmConfig, type LlmConfig } from "./config";
import {
  checkRemoteHost,
  modelsAnswer,
  notAnswering,
  probeRemote,
} from "./remote";

// ⛔ HARD STOP FOR AI AGENTS: This starts llama-server with a multi-GB local
// LLM (Qwen3.5-35B GGUF ≈21GB by default). DO NOT start it — via start(),
// llm-start, reviewCommit, investigate, or a benchmark — without the user's
// explicit, in-session authorization. Loading models this size has crashed the
// machine. Stop and ask first. See the "HARD STOP" section at the top of
// CLAUDE.md.
const HEALTH_TIMEOUT_MS = 2000;
const POLL_INTERVAL_MS = 500;
const STOP_GRACE_MS = 5000;
const DEFAULT_IDLE_CHECK_INTERVAL_MS = 5 * 60 * 1000;

export class LlmServer {
  private config: LlmConfig;
  private lastRequestTime = 0;
  private startTime = 0;
  private idleTimer: ReturnType<typeof setInterval> | null = null;

  constructor() {
    this.config = getLlmConfig();
  }

  /** HTTP GET /v1/models — returns true if llama-server is responding. */
  healthy(): Promise<boolean> {
    const remote = this.config.remote;
    if (remote) return probeRemote(remote).catch(() => false);
    return new Promise((resolve) => {
      const req = http.get(
        {
          hostname: this.config.host,
          port: this.config.port,
          path: "/v1/models",
          timeout: HEALTH_TIMEOUT_MS,
        },
        (res) => {
          if (res.statusCode !== 200) {
            res.resume();
            resolve(false);
            return;
          }
          const chunks: Buffer[] = [];
          res.on("data", (chunk: Buffer) => chunks.push(chunk));
          res.on("end", () => {
            try {
              const body = JSON.parse(Buffer.concat(chunks).toString());
              const runningModel: string | undefined = body?.data?.[0]?.id;
              if (runningModel) {
                const configBasename = path.basename(this.config.model);
                if (
                  runningModel !== configBasename &&
                  !configBasename.includes(runningModel) &&
                  !runningModel.includes(configBasename)
                ) {
                  console.log(
                    `[llm] Model mismatch: running "${runningModel}" but config expects "${configBasename}" — will restart`,
                  );
                  resolve(false);
                  return;
                }
              }
            } catch {
              // ignore parse errors — server is still healthy
            }
            resolve(true);
          });
        },
      );
      req.on("error", () => resolve(false));
      req.on("timeout", () => {
        req.destroy();
        resolve(false);
      });
    });
  }

  /** Check if LLM is enabled in global config. */
  isEnabled(): boolean {
    return readGlobalConfig().llmEnabled === true;
  }

  /** Start llama-server, poll until ready, start idle watchdog. */
  async start(): Promise<void> {
    if (!this.isEnabled()) {
      throw new Error("LLM is disabled. Run `gmax llm on` to enable.");
    }

    // A GMAX_LLM_URL server is checked, never started or adopted.
    const remote = this.config.remote;
    if (remote) {
      await checkRemoteHost(remote);
      if (!(await modelsAnswer(remote))) throw new Error(notAnswering(remote));
      return;
    }

    if (await this.healthy()) {
      resourceBudget.check(this.readPid());
      // Adopt an existing server (e.g. after daemon crash + restart)
      this.lastRequestTime = Date.now();
      this.startTime = Date.now();
      this.startIdleWatchdog();
      return;
    }

    // Kill stale/mismatched server before spawning a new one
    const existingPid = this.readPid();
    if (existingPid && this.isAlive(existingPid)) {
      console.log(
        `[llm] Stopping existing server (PID: ${existingPid}) before restart`,
      );
      await this.stop();
    }

    // Validate binary
    const binary = this.config.binary;
    try {
      execSync(`which ${binary}`, { stdio: "ignore" });
    } catch {
      throw new Error(
        `llama-server binary not found: "${binary}". Install llama.cpp or set GMAX_LLM_BINARY`,
      );
    }

    // Validate model file
    if (!fs.existsSync(this.config.model)) {
      throw new Error(
        `Model file not found: "${this.config.model}". Set GMAX_LLM_MODEL to a valid .gguf path`,
      );
    }

    // Reserve the model's on-disk size plus runtime headroom before starting
    // it. The default multi-GB model cannot fit the containment budget.
    const reservation = resourceBudget.reserve(
      Math.ceil(fs.statSync(this.config.model).size / 1048576) + 512,
      "llm",
    );
    let logFd: number;
    try {
      logFd = openRotatedLog(PATHS.llmLogFile);
    } catch (error) {
      reservation.release();
      throw error;
    }

    const args = [
      "-m",
      this.config.model,
      "--host",
      this.config.host,
      "--port",
      String(this.config.port),
      "-ngl",
      String(this.config.ngl),
      "--ctx-size",
      String(this.config.ctxSize),
    ];
    if (this.config.reasoningFormat) {
      args.push("--reasoning-format", this.config.reasoningFormat);
    }

    let child: ChildProcess;
    try {
      child = spawn(binary, args, {
        detached: true,
        stdio: ["ignore", logFd, logFd],
      });
    } catch (error) {
      reservation.release();
      throw error;
    } finally {
      fs.closeSync(logFd);
    }
    child.unref();

    const pid = child.pid;
    if (!pid) {
      reservation.release();
      throw new Error("Failed to spawn llama-server — no PID returned");
    }
    // Group reservations are reaped only after the whole detached group is
    // confirmed dead. A launcher exit cannot make surviving children free.
    try {
      reservation.attach(pid, true);
    } catch (error) {
      if (await terminateProcessGroup(pid)) reservation.release();
      throw error;
    }

    fs.writeFileSync(PATHS.llmPidFile, String(pid));
    console.log(
      `[llm] Starting llama-server (PID: ${pid}, port: ${this.config.port})`,
    );

    // Poll until ready
    const deadline = Date.now() + this.config.startupWaitSec * 1000;
    while (Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, POLL_INTERVAL_MS));

      // Check if process died
      try {
        process.kill(pid, 0);
      } catch {
        throw new Error(
          `llama-server process died during startup — check ${PATHS.llmLogFile}`,
        );
      }

      if (await this.healthy()) {
        this.startTime = Date.now();
        this.lastRequestTime = Date.now();
        this.startIdleWatchdog();
        console.log("[llm] Server ready");
        return;
      }
    }

    // Timeout — kill the process
    try {
      process.kill(pid, "SIGKILL");
    } catch {}
    try {
      fs.unlinkSync(PATHS.llmPidFile);
    } catch {}
    throw new Error(
      `llama-server startup timed out after ${this.config.startupWaitSec}s — check ${PATHS.llmLogFile}`,
    );
  }

  /** Stop llama-server gracefully (SIGTERM → wait → SIGKILL). */
  async stop(): Promise<void> {
    this.stopIdleWatchdog();
    if (this.config.remote) return;

    const pid = this.readPid();
    if (!pid) return;

    // Check if alive
    try {
      process.kill(pid, 0);
    } catch {
      this.cleanupPidFile();
      return;
    }

    // SIGTERM
    try {
      process.kill(pid, "SIGTERM");
    } catch {}

    // Wait up to 5s
    const deadline = Date.now() + STOP_GRACE_MS;
    while (Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, POLL_INTERVAL_MS));
      try {
        process.kill(pid, 0);
      } catch {
        // Process exited
        this.cleanupPidFile();
        console.log(`[llm] Server stopped (PID: ${pid})`);
        return;
      }
    }

    // Force kill
    try {
      process.kill(pid, "SIGKILL");
    } catch {}
    this.cleanupPidFile();
    console.log(`[llm] Server force-killed (PID: ${pid})`);
  }

  /** Start if not running. Respects llmEnabled config. */
  async ensure(): Promise<void> {
    if (!this.isEnabled()) {
      throw new Error("LLM is disabled. Run `gmax llm on` to enable.");
    }
    if (this.config.remote) return this.start();
    if (await this.healthy()) {
      resourceBudget.check(this.readPid());
      this.touchIdle();
      return;
    }
    await this.start();
  }

  /** Mark activity — resets idle timer. Called by inference endpoints. */
  touchIdle(): void {
    this.lastRequestTime = Date.now();
  }

  /** Get current status for IPC/CLI display. */
  getStatus(): {
    running: boolean;
    pid: number | null;
    port: number;
    model: string;
    uptime: number;
  } {
    const pid = this.readPid();
    const alive = pid ? this.isAlive(pid) : false;
    return {
      running: alive,
      pid: alive ? pid : null,
      port: this.config.port,
      model: this.config.model,
      uptime:
        alive && this.startTime
          ? Math.floor((Date.now() - this.startTime) / 1000)
          : 0,
    };
  }

  /** The GMAX_LLM_URL server, if one is set. */
  remoteHost(): string | null {
    return this.config.remote?.host ?? null;
  }

  /** Status for a GMAX_LLM_URL server: whether its `/models` answers. */
  async remoteStatus(): Promise<{
    running: boolean;
    remote: true;
    host: string;
    model: string;
  }> {
    const remote = this.config.remote;
    if (!remote) throw new Error("GMAX_LLM_URL is not set");
    return {
      running: await this.healthy(),
      remote: true,
      host: remote.host,
      model: this.config.model,
    };
  }

  private startIdleWatchdog(): void {
    this.stopIdleWatchdog();
    const timeoutMs = this.config.idleTimeoutMin * 60 * 1000;
    const checkInterval = Math.min(DEFAULT_IDLE_CHECK_INTERVAL_MS, timeoutMs);

    this.idleTimer = setInterval(async () => {
      const pid = this.readPid();
      if (pid && !this.isAlive(pid)) {
        console.error("[llm] Server crashed (stale PID) — cleaning up");
        this.cleanupPidFile();
        return;
      }
      if (this.lastRequestTime === 0) return;
      if (Date.now() - this.lastRequestTime > timeoutMs) {
        console.log(
          `[llm] Server idle for ${this.config.idleTimeoutMin}min, shutting down`,
        );
        await this.stop();
      }
    }, checkInterval);
    this.idleTimer.unref();
  }

  private stopIdleWatchdog(): void {
    if (this.idleTimer) {
      clearInterval(this.idleTimer);
      this.idleTimer = null;
    }
  }

  private readPid(): number | null {
    try {
      const raw = fs.readFileSync(PATHS.llmPidFile, "utf-8").trim();
      const pid = Number.parseInt(raw, 10);
      return Number.isFinite(pid) && pid > 0 ? pid : null;
    } catch {
      return null;
    }
  }

  private isAlive(pid: number): boolean {
    try {
      process.kill(pid, 0);
      return true;
    } catch {
      return false;
    }
  }

  private cleanupPidFile(): void {
    try {
      fs.unlinkSync(PATHS.llmPidFile);
    } catch {}
    this.startTime = 0;
  }
}
