import * as os from "node:os";
import { Command } from "commander";
import {
  defaultWorkerThreads,
  MODEL_TIERS,
  PATHS,
  parseWorkerThreads,
  resolveWorkerThreads,
} from "../config";
import {
  embeddingFingerprintLabel,
  formatLegacyEmbeddingNotice,
  projectEmbeddingStatus,
} from "../lib/index/embedding-status";
import {
  readGlobalConfig,
  writeGlobalConfig,
  writeSetupConfig,
} from "../lib/index/index-config";
import { gracefulExit } from "../lib/utils/exit";
import { getProject } from "../lib/utils/project-registry";
import { ensureProjectPaths, findProjectRoot } from "../lib/utils/project-root";
import { assertGemma2Profile } from "../lib/workers/embeddings/gemma2";

export const config = new Command("config")
  .description("View or update gmax configuration")
  .option("--embed-mode <mode>", "Set embedding mode: cpu or gpu")
  .option(
    "--model-tier <tier>",
    "Set model tier: small (384d), standard (768d), or isolated Mac gemma2 (768d)",
  )
  .option(
    "--query-log <on|off>",
    "Enable/disable query logging to ~/.gmax/logs/queries.jsonl",
  )
  .option(
    "--worker-threads <n|auto>",
    "Set the number of embedding worker processes, or auto for the default",
  )
  .option(
    "--house-rules <on|off>",
    "Use the stricter agent session text (never index or start services without separate authorization)",
  )
  .addHelpText(
    "after",
    `
Examples:
  gmax config                          Show current configuration
  gmax config --embed-mode cpu         Switch to CPU embeddings
  gmax config --model-tier standard    Switch to standard model (768d)
  gmax config --query-log on           Enable query logging
  gmax config --worker-threads 2       Run at most 2 worker processes
  gmax config --worker-threads auto    Back to the computed default
  gmax config --house-rules on         Stricter agent session text
`,
  )
  .action(async (_opts, cmd) => {
    const options: {
      embedMode?: string;
      modelTier?: string;
      queryLog?: string;
      workerThreads?: string;
      houseRules?: string;
    } = cmd.optsWithGlobals();

    const globalConfig = readGlobalConfig();
    const paths = ensureProjectPaths(process.cwd());
    const project = getProject(findProjectRoot(process.cwd()) ?? process.cwd());

    const hasUpdates =
      options.embedMode !== undefined ||
      options.modelTier !== undefined ||
      options.queryLog !== undefined ||
      options.workerThreads !== undefined ||
      options.houseRules !== undefined;

    if (!hasUpdates) {
      // Show current config
      const tier = MODEL_TIERS[globalConfig.modelTier] ?? MODEL_TIERS.small;
      console.log(`gmax configuration (${PATHS.globalRoot}/config.json)\n`);
      console.log(
        `  Model tier:  ${globalConfig.modelTier} (${tier.vectorDim}d, ${tier.params})`,
      );
      console.log(`  Embed mode:  ${globalConfig.embedMode}`);
      console.log(
        `  Embed model: ${globalConfig.embedMode === "gpu" ? tier.mlxModel : tier.onnxModel}`,
      );
      const identity = projectEmbeddingStatus(project, globalConfig);
      console.log(
        `  Configured:  ${identity.configured.tier} ${identity.configured.vectorDim}d [${embeddingFingerprintLabel(identity.configured.fingerprint)}]`,
      );
      if (identity.built) {
        const builtLabel =
          identity.state === "legacy" ? "Built (inferred):" : "Built:";
        console.log(
          `  ${builtLabel.padEnd(18)} ${identity.built.tier} ${identity.built.vectorDim}d [${embeddingFingerprintLabel(identity.built.fingerprint)}] (${identity.state})`,
        );
        if (identity.state === "legacy") {
          const notice = formatLegacyEmbeddingNotice(1);
          if (notice) console.log(`  ${notice}`);
        }
      }
      console.log(`  Query log:   ${globalConfig.queryLog ? "on" : "off"}`);
      const threads = resolveWorkerThreads({
        env: process.env.GMAX_WORKER_THREADS,
        configValue: globalConfig.workerThreads,
      });
      console.log(`  Worker threads: ${threads.value} (${threads.source})`);
      console.log(`  House rules: ${globalConfig.houseRules ? "on" : "off"}`);
      if (project?.lastIndexed) {
        console.log(`  Last indexed: ${project.lastIndexed}`);
      }
      console.log(
        `\nTo change: gmax config --embed-mode <cpu|gpu> --model-tier <small|standard|gemma2> --query-log <on|off> --worker-threads <n|auto>`,
      );
      await gracefulExit();
      return;
    }

    if (options.houseRules !== undefined) {
      if (!["on", "off"].includes(options.houseRules)) {
        console.error(
          `Invalid house-rules value: ${options.houseRules} (use on or off)`,
        );
        await gracefulExit(1);
        return;
      }
      const enabled = options.houseRules === "on";
      writeGlobalConfig({ ...globalConfig, houseRules: enabled });
      globalConfig.houseRules = enabled;
      console.log(
        `House rules ${enabled ? "on" : "off"}. New agent sessions pick it up.`,
      );
      if (
        options.queryLog === undefined &&
        options.workerThreads === undefined &&
        !options.embedMode &&
        !options.modelTier
      ) {
        await gracefulExit();
        return;
      }
    }

    // Validate inputs
    if (options.embedMode && !["cpu", "gpu"].includes(options.embedMode)) {
      console.error(
        `Invalid embed mode: ${options.embedMode} (use cpu or gpu)`,
      );
      await gracefulExit(1);
      return;
    }
    if (options.modelTier && !MODEL_TIERS[options.modelTier]) {
      console.error(
        `Invalid model tier: ${options.modelTier} (use ${Object.keys(MODEL_TIERS).join(" or ")})`,
      );
      await gracefulExit(1);
      return;
    }

    try {
      assertGemma2Profile({
        modelTier: options.modelTier ?? globalConfig.modelTier,
        embedMode: options.embedMode ?? globalConfig.embedMode,
      });
    } catch (error) {
      console.error((error as Error).message);
      await gracefulExit(1);
      return;
    }

    if (options.workerThreads !== undefined) {
      const cores = os.cpus().length || 1;
      const raw = options.workerThreads.trim().toLowerCase();
      const value = raw === "auto" ? undefined : parseWorkerThreads(raw, cores);
      if (value === null) {
        console.error(
          `Invalid worker threads: ${options.workerThreads} (use a whole number from 1 to ${cores}, or auto)`,
        );
        await gracefulExit(1);
        return;
      }
      writeGlobalConfig({ ...globalConfig, workerThreads: value });
      globalConfig.workerThreads = value;
      const effective = resolveWorkerThreads({
        env: process.env.GMAX_WORKER_THREADS,
        configValue: value,
        cores,
      });
      console.log(
        value === undefined
          ? `Worker threads set to auto (${defaultWorkerThreads()} on this machine).`
          : `Worker threads set to ${value}.`,
      );
      if (effective.source === "env") {
        console.log(
          `GMAX_WORKER_THREADS=${process.env.GMAX_WORKER_THREADS} is set in this shell and overrides it here.`,
        );
      }
      console.log(
        (options.modelTier ?? globalConfig.modelTier) === "gemma2"
          ? "Takes effect on the next in-process Gemma command."
          : "Takes effect when the gmax daemon restarts: gmax watch stop, then gmax watch --daemon -b.",
      );
      if (
        options.queryLog === undefined &&
        !options.embedMode &&
        !options.modelTier
      ) {
        await gracefulExit();
        return;
      }
    }

    // Handle query-log toggle (independent of model/embed changes)
    if (options.queryLog !== undefined) {
      if (!["on", "off"].includes(options.queryLog)) {
        console.error(
          `Invalid query-log value: ${options.queryLog} (use on or off)`,
        );
        await gracefulExit(1);
        return;
      }
      const enabled = options.queryLog === "on";
      writeGlobalConfig({ ...globalConfig, queryLog: enabled });
      console.log(
        `Query logging ${enabled ? "enabled" : "disabled"}. Logs at ~/.gmax/logs/queries.jsonl`,
      );
      // If only query-log was changed, skip model updates
      if (!options.embedMode && !options.modelTier) {
        await gracefulExit();
        return;
      }
      // Reload config after queryLog write
      Object.assign(globalConfig, readGlobalConfig());
    }

    const newTier = options.modelTier ?? globalConfig.modelTier;
    const newMode =
      (options.embedMode as "cpu" | "gpu") ?? globalConfig.embedMode;
    const tier = MODEL_TIERS[newTier] ?? MODEL_TIERS.small;

    const tierChanged = newTier !== globalConfig.modelTier;

    writeGlobalConfig({
      modelTier: newTier,
      vectorDim: tier.vectorDim,
      embedMode: newMode,
      mlxModel: newMode === "gpu" ? tier.mlxModel : undefined,
      queryLog: globalConfig.queryLog,
      workerThreads: globalConfig.workerThreads,
    });

    writeSetupConfig(paths.configPath, {
      embedMode: newMode,
      mlxModel: newMode === "gpu" ? tier.mlxModel : undefined,
      modelTier: newTier,
    });

    console.log(
      `Updated: embed-mode=${newMode}, model-tier=${newTier} (${tier.vectorDim}d)`,
    );

    if (tierChanged && (newTier !== "gemma2" || project?.lastIndexed)) {
      console.log(
        `Model tier changed (${globalConfig.vectorDim}d → ${tier.vectorDim}d). Existing indexes are preserved and search is blocked until you run 'gmax repair --rebuild'.`,
      );
    }

    if (newTier === "gemma2")
      console.log(
        "Gemma profile runs in-process. Start its separate embedding service, then run gmax add . to build the separate index.",
      );

    await gracefulExit();
  });
