import * as path from "node:path";
import { Command } from "commander";
import { readGlobalConfig, writeGlobalConfig } from "../lib/index/index-config";
import { gracefulExit } from "../lib/utils/exit";

/**
 * GMAX_LLM_URL set in this process: its config, checked here rather than in
 * the daemon. `null` when unset; "failed" once a bad setting is reported.
 */
async function remoteConfig(failure: string) {
  const { llmUrlSet } = await import("../lib/llm/remote");
  if (!llmUrlSet()) return null;
  const { getLlmConfig } = await import("../lib/llm/config");
  try {
    return getLlmConfig();
  } catch (err) {
    console.error(failure, err instanceof Error ? err.message : String(err));
    process.exitCode = 1;
    return "failed" as const;
  }
}

async function showStatus() {
  const config = readGlobalConfig();
  const enabled = config.llmEnabled === true;

  const local = await remoteConfig("Failed to get LLM status:");
  if (local === "failed") return;
  const { probeRemote, remoteStatusLine } = await import("../lib/llm/remote");
  if (local?.remote) {
    let answering: boolean;
    try {
      answering = await probeRemote(local.remote);
    } catch (err) {
      console.error(
        "Failed to get LLM status:",
        err instanceof Error ? err.message : String(err),
      );
      process.exitCode = 1;
      return;
    }
    console.log(remoteStatusLine(enabled, local.remote.host, answering));
    console.log(`  Model: ${local.model}`);
    return;
  }

  const { isDaemonRunning, sendDaemonCommand } = await import(
    "../lib/utils/daemon-client"
  );
  if (!(await isDaemonRunning())) {
    console.log(
      `LLM: ${enabled ? "enabled" : "disabled"} · server not running (daemon not started)`,
    );
    return;
  }
  const resp = await sendDaemonCommand({ cmd: "llm-status" });
  if (!resp.ok) {
    console.error("Failed to get LLM status:", resp.error);
    process.exitCode = 1;
    return;
  }
  if (resp.remote) {
    console.log(
      remoteStatusLine(enabled, String(resp.host), Boolean(resp.running)),
    );
    console.log(`  Model: ${resp.model}`);
  } else if (resp.running) {
    const model = path.basename(String(resp.model));
    const uptime = Number(resp.uptime) || 0;
    const mins = Math.floor(uptime / 60);
    const secs = uptime % 60;
    console.log(
      `LLM: enabled · running (PID: ${resp.pid}, port: ${resp.port})`,
    );
    console.log(`  Model: ${model}`);
    console.log(`  Uptime: ${mins}m ${secs}s`);
  } else {
    console.log(
      `LLM: ${enabled ? "enabled" : "disabled"} · server not running`,
    );
  }
}

function remoteStopLine(host: string): string {
  return `LLM server is remote (${host}); nothing local to stop`;
}

export const llm = new Command("llm")
  .description("Manage the local LLM server (llama-server)")
  .action(async () => {
    try {
      await showStatus();
    } finally {
      await gracefulExit();
    }
  });

llm
  .command("start")
  .description("Start the LLM server")
  .action(async () => {
    try {
      const local = await remoteConfig("Failed:");
      if (local === "failed") return;
      if (local?.remote) {
        const { remoteReady } = await import("../lib/llm/remote");
        const ready = await remoteReady(local);
        if (!ready.ok) {
          console.error(`Failed: ${ready.error}`);
          process.exitCode = 1;
          return;
        }
        console.log(
          `LLM server is remote (${local.remote.host}) and answering (model: ${local.model})`,
        );
        return;
      }
      const { ensureDaemonRunning, sendDaemonCommand } = await import(
        "../lib/utils/daemon-client"
      );
      if (!(await ensureDaemonRunning())) {
        const { autostartDisabledUndo, daemonRequiredRefusal } = await import(
          "../lib/utils/autostart"
        );
        const undo = autostartDisabledUndo();
        console.error(
          daemonRequiredRefusal("The LLM server") ??
            (undo
              ? `Daemon autostart is disabled and the LLM server needs the daemon. Re-enable with: ${undo}`
              : "Failed to start daemon"),
        );
        process.exitCode = 1;
        return;
      }
      console.log("Starting LLM server...");
      const resp = await sendDaemonCommand(
        { cmd: "llm-start" },
        { timeoutMs: 90_000 },
      );
      if (!resp.ok) {
        console.error(`Failed: ${resp.error}`);
        process.exitCode = 1;
        return;
      }
      if (resp.remote) {
        console.log(
          `LLM server is remote (${resp.host}) and answering (model: ${resp.model})`,
        );
        return;
      }
      const model = path.basename(String(resp.model));
      console.log(
        `LLM server ready (PID: ${resp.pid}, port: ${resp.port}, model: ${model})`,
      );
    } finally {
      await gracefulExit();
    }
  });

llm
  .command("stop")
  .description("Stop the LLM server")
  .action(async () => {
    try {
      const local = await remoteConfig("Failed:");
      if (local === "failed") return;
      if (local?.remote) {
        console.log(remoteStopLine(local.remote.host));
        return;
      }
      const { isDaemonRunning, sendDaemonCommand } = await import(
        "../lib/utils/daemon-client"
      );
      if (!(await isDaemonRunning())) {
        console.log("Daemon not running");
        return;
      }
      const resp = await sendDaemonCommand({ cmd: "llm-stop" });
      if (!resp.ok) {
        console.error(`Failed: ${resp.error}`);
        process.exitCode = 1;
        return;
      }
      console.log(
        resp.remote ? remoteStopLine(String(resp.host)) : "LLM server stopped",
      );
    } finally {
      await gracefulExit();
    }
  });

llm
  .command("status")
  .description("Show LLM server status")
  .action(async () => {
    try {
      await showStatus();
    } finally {
      await gracefulExit();
    }
  });

llm
  .command("on")
  .description("Enable LLM features (allows server to start)")
  .action(async () => {
    try {
      const config = readGlobalConfig();
      config.llmEnabled = true;
      writeGlobalConfig(config);
      console.log("LLM enabled. Use `gmax llm start` to start the server.");
    } finally {
      await gracefulExit();
    }
  });

llm
  .command("off")
  .description("Disable LLM features and stop the server if running")
  .action(async () => {
    try {
      // Stop server if running
      const { isDaemonRunning, sendDaemonCommand } = await import(
        "../lib/utils/daemon-client"
      );
      const { llmUrlSet } = await import("../lib/llm/remote");
      if (!llmUrlSet() && (await isDaemonRunning())) {
        const status = await sendDaemonCommand({ cmd: "llm-status" });
        if (status.ok && status.running && !status.remote) {
          await sendDaemonCommand({ cmd: "llm-stop" });
          console.log("LLM server stopped.");
        }
      }
      const config = readGlobalConfig();
      config.llmEnabled = false;
      writeGlobalConfig(config);
      console.log("LLM disabled. Server will not auto-start.");
    } finally {
      await gracefulExit();
    }
  });
