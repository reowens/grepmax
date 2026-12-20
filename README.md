<div align="center">
  <h1>grepmax</h1>
  <p><em>Slash tokens. Save time. Semantic search for your coding agent.</em></p>

  <a href="https://www.npmjs.com/package/grepmax">
    <img src="https://img.shields.io/npm/v/grepmax.svg" alt="npm version" />
  </a>

  <a href="https://www.npmjs.com/package/grepmax">
    <img src="https://img.shields.io/npm/dm/grepmax.svg" alt="npm downloads" />
  </a>

  <a href="https://opensource.org/licenses/Apache-2.0">
    <img src="https://img.shields.io/badge/License-Apache%202.0-blue.svg" alt="License: Apache 2.0" />
  </a>

  <a href="https://deepwiki.com/reowens/grepmax">
    <img src="https://deepwiki.com/badge.svg" alt="Ask DeepWiki" />
  </a>
</div>

Search code by meaning, trace callers and find related tests from your terminal or coding agent. Gmax indexes your projects locally. The CLI, daemon, MCP server and hooks share one Rust binary.

[Install](#install) · [Upgrade from Node](#migrating-existing-services-and-agent-paths) · [CLI examples](#for-coding-agents) · [Performance](#node-against-rust)

- Ask “where do transactions get created?” to find relevant code even when the names differ.
- Follow a change with `trace`, `test` and `impact`. Use `--role` to narrow a search to orchestration, definitions or implementations.
- Use `--agent` for compact results with paths, line numbers and symbol hints. Use `extract` to read the full implementation.

## For coding agents

Start here if you are an agent reading this file.

```bash
gmax "where do we handle auth?" --agent   # search by meaning: 1 line per hit
gmax extract handleAuth                   # the full body of a symbol, with line numbers
gmax peek handleAuth                      # signature, callers and callees
gmax trace handleAuth -d 2                # the call graph, 2 hops
gmax skeleton src/lib/auth.ts             # a file's structure with bodies collapsed
gmax impact handleAuth                    # dependents and the tests they affect
gmax status --current --json              # is this repo indexed? (opens no index, starts nothing)
```

- **Use gmax for where and how questions** when you do not know the exact name. Use `rg` for an exact string and read a known file directly.
- **Pass `--agent`.** In a measured run the default view of the same query was about 4 times larger ([Tokens](#the-tokens-gmax-adds-to-a-session)). When stdout is not a terminal and no other view option is given, `search` prints the `--agent` view anyway.
- **Through MCP,** call `semantic_search`; its default answer is the same pointer text as `--agent`. Then read the `file:line` pointers it returns.
- **Index only when the person asks.** In a repo gmax has not indexed, ask once. A yes runs `gmax add`; a no runs `gmax decline`, and later sessions stop asking.
- **Do not start the local LLM** (`gmax llm start`, `investigate`, `review`) on your own: it can load a model of many GB. Search, `trace`, `impact` and `context` need no LLM.

## Install

These instructions cover the native release. The GitHub command requires the installer on `main` and a [published release](https://github.com/reowens/grepmax/releases/latest) with `release-SOURCE-ARTIFACT.json`. Earlier releases use a different layout.

**Upgrading an existing service or agent?** [Preview the migration](#migrating-existing-services-and-agent-paths) before replacing the old package. Otherwise choose one installation method.

### From GitHub without Node

Use a POSIX shell, `curl` and Python 3.9+ for setup. The installer selects the archive for this machine and installs both commands under `~/.local/bin`.

```sh
curl -fsSL https://raw.githubusercontent.com/reowens/grepmax/main/scripts/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
```

### From npm

Install one package with Node.js 22.12.0 or newer and `tar`. The package runs no install script. The first `gmax` command completes setup: it downloads this machine's archive from the GitHub release once. Keep Node and access to GitHub available until then.

```sh
npm install -g grepmax
```

### First search

Both methods provide `gmax` and `grepmax`. After setup, neither needs Node to run the CLI, daemon, MCP server or hooks.

```sh
gmax doctor                               # check the installation
cd my-repo
gmax add                                  # register and index this project
gmax "where do we handle auth?" --agent
gmax plugin add                           # optional, connect local agents
```

### How the native download works

Both installers need HTTPS access to GitHub Releases and its download hosts. Each detects your operating system, CPU and Linux C library, then downloads **one** archive. A Linux x64 machine with glibc, for example, gets `gmax-<version>-linux-x64-gnu.tar.gz`.

| Host | Archive suffix |
| --- | --- |
| macOS on Apple silicon | `darwin-arm64` |
| Linux x64 with glibc 2.28+ | `linux-x64-gnu` |
| Linux arm64 with glibc 2.28+ | `linux-arm64-gnu` |
| Linux x64 with musl | `linux-x64-musl` |

This release does not include an ARM64 musl build, including Alpine on ARM64.

Direct setup reads the expected archive size and SHA-256 from the GitHub release receipt. The npm package includes those values. Both installers verify the download, check the extracted files against the inventory and confirm the executable's version. Direct setup selects the verified release through `~/.local/lib/gmax/current`. npm keeps it under `grepmax/native/`.

For a read-only npm deployment, run `gmax doctor` while the package is writable and GitHub is reachable. This completes any deferred download before you lock down the installation.

Gmax uses ONNX on the CPU and can use MLX on Apple silicon. Models download the first time indexing or search needs them. `gmax status --current` never downloads a model.

**Alpine and other musl systems.** The musl binaries load the system's ONNX Runtime, so install it first:

```bash
apk add onnxruntime
```

The binary needs ONNX Runtime 1.30 or newer, which Alpine edge ships; Alpine 3.23's 1.23 is too old and is refused. The musl binary looks for `libonnxruntime.so.1` in `/usr/lib`, `/usr/local/lib` and `/lib`, and `add`, `index` and `search` name `apk add onnxruntime` when it is missing. On glibc Linux and macOS, the matching archive includes the native library in `lib/`.

**Moving an installation.** Keep `bin/gmaxd`, `gmax-assets.json` and the listed files together. The CLI and daemon follow symlinks to find that directory. An explicit `GMAX_PACKAGE_ROOT` must be an absolute path to a matching payload. The npm launcher requires that path to resolve to the installed `native/` directory. An invalid override stops startup. The daemon accepts `--ort-lib` independently of the maintenance helper. For that helper, `--bounded-helper` takes precedence over `GMAX_BOUNDED_HELPER_DIR`, followed by the manifest.

The native release supports Apple silicon and the four Linux targets above. Windows and Intel Macs are outside this release.

### Updates and installation repair

`gmax doctor` shows the installed runtime and how to update it. `gmax repair` works on index data. For missing application files, use the same installation method and location.

- **Direct** users can repeat the GitHub command to update. To choose a prefix or version, save the script with `curl -fsSL https://raw.githubusercontent.com/reowens/grepmax/main/scripts/install.sh -o install.sh`. Run `sh install.sh --prefix "$HOME/.local" --version X.Y.Z` with a published version. Use `sh install.sh --prefix "$HOME/.local" --rollback` to return to the previous local release under that prefix. Use a separate prefix if another installation owns either command.
- **npm** users can upgrade a global installation with `npm install -g grepmax@latest`. For a project dependency, run `npm install grepmax@latest` in that project. To restore a specific version, replace `latest` with that version.
- **Download failures** usually need access to the versioned GitHub release and a writable installation. If verification fails, keep the error and use the same installer to retry. Never substitute another platform's archive.

### Migrating existing services and agent paths

Run these helpers from a **source checkout**. Preview any custom paths before upgrading. A direct install leaves services alone.

**Managed npm services.** For a user `gmax.service` or `com.grepmax.gmax` LaunchAgent, use the absolute prefix that owns the old package or native links. This can differ from `npm prefix -g`. Preview the service, both command names and any `gmaxd` override.

```bash
prefix="$HOME/.local"   # replace with the prefix used by your service
node scripts/migrate-service.cjs --preview --prefix "$prefix"
```

Check the proposed executable and arguments. From the checkout matching the published version, stage the package, back up the old installation and switch the service.

```bash
bash scripts/postrelease.sh --install --migrate-service --prefix "$prefix"
```

The migration backs up the existing installation and replaces recognized paths while preserving service limits. A stopped service stays stopped. For a running service, the helper checks the new daemon’s version after restart and attempts to roll back a failed switch. To restore later, pass the printed backup directory to `node scripts/migrate-service.cjs --restore /absolute/path/to/backup`. Changes made since migration can block an automatic restore.

**Agent settings.** After upgrading, use `gmax plugin update` for managed integrations, including Droid. For settings you maintain yourself, name only the existing files you want to migrate. Examples include `~/.codex/config.toml`, `~/.codex/hooks.json` and `~/.config/opencode/opencode.json`. The Python 3.11+ helper prints a count for each file.

```bash
python3 scripts/migrate-client-paths.py ~/.claude/settings.json .mcp.json
```

Once the new `gmax` is available, choose a stable `--bin` path accessible to the client or omit it to use `gmax` on PATH.

```bash
python3 scripts/migrate-client-paths.py --bin "$HOME/.local/bin/gmax" --apply ~/.claude/settings.json .mcp.json
```

The helper saves a private `.gmax-backup-…` copy beside each changed file. It recognizes Gmax MCP registrations using `node …/dist/bin.js`, packaged JavaScript hooks and unmodified Droid scripts. It refuses duplicate hooks and a target that still resolves to the old Node entry. Check custom wrappers yourself and keep their arguments when switching to `gmax` or `gmax hook <name>`.

## What the Rust binary changes

- **Existing projects.** Gmax reuses the default `~/.gmax` store, project registry and socket. Switching runtimes alone does not require reindexing. Use matching CLI and daemon builds.
- **Commands and integrations.** The `gmax` and `grepmax` commands run the native CLI. OpenCode runs its TypeScript adapter inside the host.
- **Daemon paths.** `gmax watch --daemon` uses the installed executable by default. On Linux, a `gmaxd` override in `~/.gmax/config.json` must point to an absolute executable path that matches the installed binary. An old pin can prevent startup even if the version string matches.
- **Full-text indexing.** By default, the daemon checks every 10 minutes for at least 5,000 rows missing from the full-text index. It processes them in bounded batches while reads continue.
- **Agent output.** The [comparison suite](https://github.com/reowens/grepmax/blob/main/crates/gmaxd/check/cli/README.md) checks CLI output, MCP replies and hook behavior against a fixed TypeScript reference. It checks intentional differences separately, including installation guidance and privacy refusals.
- **Terminal output.** Interactive search uses plain text. Setup keeps its prompts without colors or spinners.

## Node against Rust

With the daemon running, `gmax search --agent` took **87% less time on Rust** in this comparison. That includes starting the CLI and printing the results. The gap was smaller for warm queries sent directly to the daemon.

| Median time | Node | Rust |
| --- | ---: | ---: |
| `gmax search --agent` with a running daemon | 288 ms | 37 ms |
| Warm search sent directly to the daemon | 32 ms | 26 ms |
| MCP server launch to initialization reply | 116 ms | 8 ms |
| Daemon launch to ready with an existing index | 310 ms | 356 ms |
| Daemon launch to first search result with that index | 722 ms | 404 ms |

Rust opens its embedding sessions during startup. It reported ready later and returned the first result sooner in all eight indexed launch pairs. Watched edits took slightly longer on Rust. In one 100-file burst, all edits became searchable in 8.22 seconds on Rust and 7.87 seconds on Node.

The [December 16, 2026 comparison](https://github.com/reowens/grepmax/tree/main/benchmark/rust-vs-node/2026-12-16-followup) used a native development build and a pinned TypeScript reference on one Linux x64 workstation with cached CPU models. The [full measurements](https://github.com/reowens/grepmax/blob/main/benchmark/rust-vs-node/2026-12-16-followup/results.md) cover five CLI searches, three MCP sessions and eight indexed launches per side, plus 116 paired queries. Timings exclude installation and model downloads.

## The tokens gmax adds to a session

Everything gmax puts in an agent's context costs tokens on every request: its tool list, its instructions, its hook text and its answers. These are the figures behind the current defaults, in bytes (about 4 bytes a token).

**Answers, measured on 1 query:** `search --agent` 562 B, the default view of the same query 2,160 B, `--compact` 369 B. Before the cut below, an MCP `semantic_search` answer ran about 1,397 B against about 790 B for a CLI `--agent` query.

**14 days of 1 developer's transcripts:**

- gmax was about 0.4% of Claude Code's input (98M of 23,200M tokens, mostly cache reads), and about 1.1% on the first day the plugin registered the MCP server. It was about 0.2% of Codex's input (20M of 9,419M).
- Each Claude Code session and subagent carried about 7.4 KB of gmax text on every request, and subagents were 75% of Claude Code's input.
- Of that text, 52% was the 3 tools marked always loaded (`semantic_search`, `list_projects`, `repo_status`) and 42% was the same guidance repeated in each transcript (the MCP instructions, the `SubagentStart` hook, the skill and agent listing). Search results stayed in context longest in Codex.
- Agents passed `--agent` on 98% of Claude Code runs and 96% of Codex runs.
- Claude Code sends no output schema to the model, so `trace_calls`'s output schema reaches the model only in Codex, if it loads that tool (inferred, not measured).

**The cut that followed:**

| What                                 | Before   | After                  |
| ------------------------------------ | -------- | ---------------------- |
| Tools always loaded                  | 3        | `semantic_search` only |
| `semantic_search` input schema       | 2,109 B  | about 1,329 B          |
| MCP instructions                     | 1,647 B  | 997 B                  |
| `SessionStart` hook text             | 694 B    | 235 B                  |
| `SubagentStart` hook text            | 694 B    | 129 B                  |
| `semantic-explore` agent description | 346 B    | 165 B                  |
| `trace_calls` output schema          | 21,551 B | about 12,700 B         |

`semantic_search` now answers with the `--agent` text alone, with no `structuredContent` copy, and a piped `search` with no view option prints the `--agent` view. Read from an installed build afterward: the `core` profile's 8 tools are 21,022 B and a `semantic_search` answer 437 B.

## Agent plugins

gmax wires itself into Claude Code, OpenCode, Codex and Factory Droid:

```bash
gmax plugin add               # every client found on this machine
gmax plugin add claude        # or 1 client: claude, opencode, codex, droid
gmax plugin                   # status
gmax plugin update            # refresh after an upgrade
gmax plugin remove [client]   # remove
```

Claude updates keep the existing marketplace source, installation scope and disabled preferences, and plugin cache operations honor `CLAUDE_CONFIG_DIR` (default `~/.claude`). Codex instructions follow `CODEX_HOME` (default `~/.codex`). A different launch configuration is reported, never overwritten. Reconnect running sessions to pick up an update.

### How it works per client

- **Claude Code:** the plugin starts `gmax mcp` with the `core` tool profile, so `semantic_search` is in the agent's tool list when `gmax` is on PATH. The [hooks](#hooks) report the current repo's setup and, in an indexed repo, tell the agent to use gmax for where and how questions. In a repo gmax has not indexed, the main session asks you once whether to index it. Nothing is indexed without your yes. See [House rules](#house-rules) for stricter wording.
- **OpenCode** runs the TypeScript adapter in its own host. The adapter asks the active native `gmax` for its skill, runs commands in the project directory and uses native watch leases. After changing installation paths, run `gmax plugin update opencode` and reload OpenCode. The [shared V1/V2 plugin format](https://opencode.ai/docs/build/plugins/migrate-v1#support-v1-and-v2-from-one-package) requires OpenCode 1.18.29 or newer on V1.
- **Codex:** an MCP server registration and `AGENTS.md` instructions.
- **Factory Droid** installs a skill and runs `gmax hook droid-start` and `gmax hook droid-stop` from PATH. In an indexed project, the hooks acquire and release a watch lease for the Droid session. Without a session ID they do nothing. After upgrading, `gmax plugin update droid` migrates the managed Node commands and preserves custom hooks.

### Current-repo status

```bash
gmax status --current --json
gmax status --current --cwd /path/to/repo --json
```

This reads the registry and may ping a running daemon. It opens no index, indexes nothing, starts no service and loads no model. The MCP `repo_status` tool gives the same answer, unregistered repos included. Counts are cached and do not prove the index is fresh.

| Signal                      | What it tells you                                                                  |
| --------------------------- | ---------------------------------------------------------------------------------- |
| `indexState`, `matchedRoot` | Whether this repo is registered and indexed, including pending, error and unknown. |
| `daemon.state`              | Whether the daemon is ready, separately from whether this repo is indexed.         |
| Client STDIO registration   | How the client is set up to launch gmax.                                           |
| The client's tool catalog   | Whether gmax's tools are attached to that agent session.                           |

`not_registered` applies to this repo even when another project is indexed. Status never adds a project or searches a different one.

## MCP server

`gmax mcp` is a STDIO server: the client starts it and talks over stdin and stdout. It has no HTTP, SSE or TCP listener, and the daemon socket is limited to your user account. It suits clients that support MCP but cannot run shell commands, as well as those that can.

Register command `gmax` with args `["mcp"]` on the host where the agent runs, with `gmax` on that environment's PATH. For Codex, `gmax plugin add codex` does it (or `codex mcp add gmax -- gmax mcp`). After registering or upgrading, reconnect and confirm `repo_status` and `semantic_search` in the client's own tool catalog; a hook or CLI line does not prove the tools are attached.

**Tool profiles,** chosen with `GMAX_MCP_TOOL_PROFILE` in the registration's environment:

- `core`, recommended and used by the Claude Code plugin: `semantic_search`, `repo_status`, `list_projects`, `list_symbols`, `extract_symbol`, `code_skeleton`, `trace_calls` and `impact_analysis`. Only `semantic_search` is always loaded.
- `full`, or unset: all 28 tools in the table below.

Any other value prints an error and exits 2 before the transport opens. The profile is read once per server.

The server answers clients on the 2025 handshake and on the 2026-07-28 protocol revision over the same entry. Listing tools starts no daemon, model or watcher; index-reading tools take watch leases when first used, and disconnecting releases them. Search-backed tools use the daemon when it runs. Cancelling a request closes that request's daemon connection; other requests and leases continue, and completed index writes are not undone.

`semantic_search` answers in text alone. `trace_calls`, `dead` and `index_status` also return `structuredContent` (`schemaVersion: 1`) alongside the text. Trace results carry evidence and coverage summaries, graph conclusions are marked `approximate: true`, and CLI `trace --agent` appends a `# evidence` comment line that parsers should skip. Traversals have work budgets (500 visited nodes for trace and neighbors, 1,000 for paths, a shared 15-second deadline); a limited or empty result does not prove absence.

| Tool                     | What it does                                                                                 |
| ------------------------ | -------------------------------------------------------------------------------------------- |
| `repo_status`            | The current repo's registration and index state, and an optional daemon ping; starts nothing. |
| `semantic_search`        | Search by meaning. Pointer mode matches CLI `--agent`; `detail=code/full` returns snippets.  |
| `code_skeleton`          | A file's structure with bodies collapsed.                                                    |
| `trace_calls`            | Importers, callers (several hops) and callees with file:line.                                |
| `extract_symbol`         | The complete body of a function or class by name.                                            |
| `peek_symbol`            | Signature, callers and callees.                                                              |
| `dead`                   | Unused-symbol check through the call graph: `DEAD`, `PUBLIC EXPORT` or `LIVE`.               |
| `audit`                  | God nodes, hub files, file dependency cycles and dead-code candidates.                       |
| `surprising_connections` | Experimental: similar file pairs with no direct static edge. Needs `experimental:true`.      |
| `get_neighbors`          | Symbols reachable from a node along call edges within N hops.                                |
| `find_paths`             | The shortest call-graph path between 2 symbols.                                              |
| `subgraph_for_files`     | The dependency subgraph for a set of files.                                                  |
| `list_symbols`           | Indexed symbols with role and export status.                                                 |
| `list_projects`          | Every indexed project (name, root, status, chunks), to pick a search scope.                  |
| `index_status`           | Index health for all projects; use `repo_status` for the current repo.                       |
| `summarize_project`      | Languages, structure, key symbols and entry points.                                          |
| `summarize_directory`    | Kept for compatibility; summaries are turned off and it generates none.                      |
| `related_files`          | Dependencies and dependents by shared symbols.                                               |
| `recent_changes`         | Recently modified indexed files.                                                             |
| `diff_changes`           | Search scoped to git changes.                                                                |
| `find_tests`             | Tests found through the reverse call graph.                                                  |
| `impact_analysis`        | Dependents and affected tests for a symbol or file.                                          |
| `find_similar`           | Vector similarity search.                                                                    |
| `build_context`          | A topic summary within a token budget.                                                       |
| `investigate`            | Codebase questions answered by a local LLM using gmax's tools.                               |
| `review_commit`          | Review a commit for bugs, security issues and breaking changes.                              |
| `review_report`          | The accumulated review findings for the project.                                             |
| `review_risk`            | Risk ranking of the symbols a commit touches (blast radius, tests, churn). No LLM.           |

`gmax mcp --existing-index-only` is a separate read-only server for Markdown document search over an index that already exists. It never starts a daemon, watches, loads a model or writes. See [the document-search contract](DOCUMENT-SEARCH.md).

## Hooks

The Claude Code plugin registers 7 hooks, served by the same binary:

| Event                             | What it does                                                             |
| --------------------------------- | ------------------------------------------------------------------------ |
| `SessionStart`                    | Takes a watch lease on the project and adds the current repo's status.   |
| `SessionEnd`                      | Releases the session's lease.                                            |
| `CwdChanged`                      | Moves the lease to the repo the session moved into and reports its status. |
| `SubagentStart`                   | Gives a subagent the status line.                                        |
| `PreToolUse` (Grep and Bash)      | Suggests gmax when a recursive grep looks like a where or how question. |
| `UserPromptSubmit`, `PostToolUse` | Renew the session's lease while it is active.                            |

See [Tokens](#the-tokens-gmax-adds-to-a-session) for the amount of text hooks add to a session.

## Commands

```bash
# Search and read
gmax "query" --agent                       # semantic search
gmax extract <symbol>                      # full body with line numbers
gmax peek <symbol>                         # signature, callers, callees
gmax trace <symbol> -d 2                   # call graph
gmax skeleton <file>                       # structure, bodies collapsed
gmax symbols [filter]                      # indexed symbols

# Analysis
gmax log <path|symbol>                     # git history
gmax test <symbol>                         # tests through the reverse call graph
gmax impact <symbol|file>                  # dependents and affected tests
gmax similar <symbol>                      # similar code
gmax audit --top 10                        # god nodes, hub files, cycles, dead candidates
gmax dead <symbol>                         # DEAD, PUBLIC EXPORT or LIVE
gmax context "auth system" --budget 4000   # topic summary within a token budget
gmax context src/lib/auth.ts --budget 4000 # file or path context
gmax surprises --experimental --agent      # similar but graph-disconnected file pairs

# Projects
gmax add [dir]                             # register and index
gmax index [--reset]                       # reindex
gmax remove [dir]                          # unregister
gmax decline                               # stop asking to index this repo
gmax project                               # languages, structure, key symbols
gmax related <file>                        # dependencies and dependents
gmax status [--json]                       # every project, the daemon, settings and workers

# Setup
gmax setup                                 # interactive: models, embedding mode, plugins
gmax config                                # view settings
gmax doctor [--fix] [--agent]              # health check
```

### Search options

```bash
gmax "query" [options]
```

| Flag                        | What it does                                                                          | Default |
| --------------------------- | ------------------------------------------------------------------------------------- | ------- |
| `--agent`                   | 1 line per hit; the default when stdout is not a terminal and no other view is given. | off     |
| `-m <n>`                    | Max results.                                                                          | `5`     |
| `--per-file <n>`            | Max matches per file.                                                                 | `3`     |
| `--role <role>`             | `ORCHESTRATION`, `DEFINITION` or `IMPLEMENTATION`.                                    |         |
| `--lang <ext>`              | Filter by extension (`ts`, `py`).                                                     |         |
| `--file <name>`             | Filter by file name.                                                                  |         |
| `--exclude <prefix>`        | Skip a path prefix.                                                                   |         |
| `--name <regex>`            | Filter by symbol name (JavaScript regex syntax).                                      |         |
| `--in <subpath>`            | Limit to a sub-path (repeatable).                                                     |         |
| `--seed-file <path>`        | Lift results in files you are working in (repeatable).                                |         |
| `--seed-symbol <name>`      | Prefer a symbol you are working with (repeatable).                                    |         |
| `--symbol`                  | Append the call graph.                                                                | off     |
| `--imports`                 | Prepend each result's file imports.                                                   | off     |
| `--skeleton`                | Show skeletons of the top files.                                                      | off     |
| `--context-for-llm`         | Full function bodies and imports per result.                                          | off     |
| `--budget <tokens>`         | Token cap for `--context-for-llm`.                                                    | `8000`  |
| `--compact`                 | Paths, line ranges, role and a preview.                                               | off     |
| `--plain`                   | Plain view, no colors.                                                                | off     |
| `--explain`, `--scores`     | Scoring breakdown, or scores.                                                         | off     |
| `-c, --content`, `-C <n>`   | Full chunk content, or N lines of context.                                            | off     |
| `-s, --sync`                | Sync local files to the store first.                                                  | off     |
| `--root <dir>`              | Search a different project.                                                           | cwd     |
| `--all-projects`            | Search every indexed project, grouped by project.                                     | off     |
| `--projects <list>`         | Only these projects (comma-separated).                                                |         |
| `--exclude-projects <list>` | With `--all-projects`, skip these.                                                    |         |
| `--min-score <n>`           | Minimum score relative to the top match, not an absolute confidence.                  | `0`     |

Search warnings (no full-text index, a failed rerank or query embedding) go to stderr, `--agent` included. See [search degradation and recovery](docs/search-degradation.md) and [CLI error guidance](docs/cli-error-guidance.md).

`gmax skeleton --agent` and MCP `code_skeleton` show at most 120 lines or 6,000 characters per file and say what they left out. Project overviews say when their breakdowns cover only the first 200,000 chunks.

`gmax surprises --experimental` finds file pairs that are similar in meaning but have no edge in the static graph. Use it for orientation and duplicate-logic sweeps, never as proof that 2 files are unrelated. On large repos, narrow it with `--in` and `--exclude`; generated code and fixtures are left out unless `--include-generated` asks for them, and `--include-tests` controls test files.

## Background daemon

1 daemon per gmax home watches your projects through native file events (FSEvents, inotify) and reindexes changed files. Every write to the store goes through it, so clients never fight over locks. Adding or indexing a project starts it; it stops after 4 hours idle (`GMAX_DAEMON_IDLE_TIMEOUT_MS`).

```bash
gmax watch --daemon -b        # start it
gmax watch status             # failed files, watcher state, the last full scan
gmax watch stop               # stop it
gmax watch restart            # stop, wait for the exit, start a fresh one (--json)
gmax watch pin [dir]          # keep a project watched with no session open
gmax watch unpin [dir]        # drop the pin
```

- **Only projects in use are watched.** Each agent session (its MCP server and hooks) holds a lease on its project, and `add` and `index` take a short one. When the last lease ends the project is unwatched, stays searchable, and the next session's catch-up scan picks up what changed. `GMAX_WATCH_ALL=1` watches every registered project; `gmax watch pin` keeps 1 watched across restarts, and `gmax status` marks it `pinned`.
- **Edits settle before indexing.** Repeated saves to a file share 1 pending entry, eligible 2 seconds after the last save or 10 seconds after the first during continuous editing. Unchanged content is skipped and unchanged chunks keep their embeddings. Live edits go ahead of background catch-up and cleanup.
- **Startup never kills by process name.** An upgrade asks the running daemon to exit over its socket and waits for it; a predecessor that will not exit blocks the new one.
- **Watching belongs to gmax.** A desktop monitor may read gmax's status and run its commands, but watching, indexing and search work with no such app running.
- **`gmax status`** explains the daemon's CPU capacity (affinity and the tightest Linux cgroup-v2 quota), worker counts and per-project queues; `--json` carries the same under `daemon.cpuConfiguration` and `projects[].health.queue`. For example:

```text
Daemon CPU capacity: 2 effective CPUs (affinity: 8; cgroup quota: 2 CPUs)
Configured workers: 4 (explicit: config); automatic default: 2
Background indexing allowance: 1 file across all projects
```

**Under systemd.** On Linux the daemon can run as a user unit with `ExecStart="<path to gmax>" watch --daemon`, so the unit's CPU and memory limits cover it. A daemon that is its unit's main process leaves restarts to the unit: `gmax watch restart` refuses and prints the `systemctl` command. Startup recognizes `gmax.service` in `$XDG_CONFIG_HOME/systemd/user` for the default home and starts it with `systemctl --user start` instead of a detached daemon.

**Read-only start.** `gmax watch --daemon --read-only -b` serves bounded reads (metadata, symbol and file lookups, stored skeletons and keyword search, at most 20 results) under an existing safety stop, with no model loaded and no indexing. Full service needs a deliberate restart after the host recovers.

## Running under the Claude Code sandbox

Claude Code's Bash sandbox (the default on macOS) allows writes only under the working directory,
the added directories and the session temp folder, and blocks every Unix socket not listed. A gmax
command run from a sandboxed shell inherits that, and gmax needs both kinds of access. A read
either asks the daemon over `~/.gmax/daemon.sock` or, with no daemon running, opens the store
itself, which takes a lease (a `mkdir` under `~/.gmax`).

2 settings keys cover it (`~/.claude/settings.json`, or the project's `.claude/settings.json`):

```json
"sandbox": {
  "network": { "allowUnixSockets": ["~/.gmax/daemon.sock"] },
  "filesystem": { "allowWrite": ["~/.gmax"] }
}
```

| Key                                | What it unlocks                                                                                                                     |
| ---------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| `sandbox.network.allowUnixSockets` | Every read through the daemon (search, `test`, `impact`, `trace`, `peek`, `status`). This is the one that matters day to day. |
| `sandbox.filesystem.allowWrite`    | The in-process path, used only when no daemon is running (autostart off, CI). With a daemon up, nothing needs it.            |

Without them gmax refuses rather than failing with a bare `EPERM`, exits `2`, and prints the key to add:

```
gmax: cannot reach the daemon socket from this sandbox. Add to Claude Code settings: "sandbox": {"network": {"allowUnixSockets": ["~/.gmax/daemon.sock"]}}
gmax: cannot open the store from this sandbox. Add to Claude Code settings: "sandbox": {"filesystem": {"allowWrite": ["~/.gmax"]}}
```

`gmax doctor` reports the same thing ahead of time as `WARN  Claude Code sandbox` whenever your
settings enable the sandbox without allowing the socket or the store folder. It never edits
Claude Code's settings, `--fix` included: they are not gmax's files to write.

On Linux the per-socket list does not exist; the only option is
`"network": { "allowAllUnixSockets": true }`. See
[`docs/known-limitations.md`](docs/known-limitations.md).

## Configuration

```json
// ~/.gmax/config.json
{
  "modelTier": "small",
  "vectorDim": 384,
  "embedMode": "gpu"
}
```

```bash
gmax config                        # view settings, configured against built
gmax config --embed-mode gpu       # MLX on Apple silicon; cpu elsewhere
gmax config --worker-threads 2     # cap indexing workers; auto is the default
gmax config --house-rules on       # stricter agent wording
```

`GMAX_HOME` moves the whole home away from `~/.gmax`. Automatic workers follow the process's CPU affinity and the tightest Linux cgroup-v2 quota, up to 4; restart the daemon after changing the count.

### Model tier

gmax embeds with IBM's Granite r2 code-embedding models:

| Tier              | Model                                | Dim | Params |
| ----------------- | ------------------------------------ | --- | ------ |
| `small` (default) | `granite-embedding-small-english-r2` | 384 | 47M    |
| `standard`        | `granite-embedding-english-r2`       | 768 | 149M   |

**Stay on `small`.** In a 97-case comparison on gmax's own repo, the 768d model scored about 10 points lower on Recall@10 (0.62 against 0.72; MRR 0.44 against 0.51), on both the MLX and ONNX paths, with and without ColBERT rerank. That is a historical comparison, not a benchmark of this release.

The tier is part of the index's embedding generation. Changing it changes the desired configuration only; the index stays on its built generation until a guarded whole-corpus rebuild:

```bash
gmax config --model-tier standard   # desired configuration only
gmax status                         # current, legacy, stale or unbuilt per project
gmax repair --rebuild               # rebuild the whole corpus through the daemon
gmax repair --fts                   # build a missing full-text index once
```

`legacy` means the index is compatible but its exact model fingerprint was inferred; `gmax index` in that project records it without re-embedding unchanged files. A per-project `gmax index --reset` cannot apply a model change: 1 query embedding cannot search rows from another embedding space, so search and sync on a stale generation fail before writing anything.

The experimental `gemma2` tier (EmbeddingGemma 2 through MLX on Apple silicon) has its own index and no CPU fallback; see [its setup and the way back to small](mlx-embed-server/gemma/README.md).

### Ignoring files

gmax respects `.gitignore` and `.gmaxignore`. Simple root `.gmaxignore` rules also filter native file events.

```gitignore
# .gmaxignore
docs/generated/
*.test.ts
fixtures/
```

Plain-text `.txt`, `.csv` and `.eml` files are skipped by default, so logs and
data dumps stay out of code projects. A project that keeps its content in
them, such as notes or records, turns them on with a re-include line in its
own `.gmaxignore`:

```gitignore
!*.txt
!*.csv
!*.eml
```

This only lifts the default for those file types. Folders gmax always skips
(`node_modules`, `fixtures`, `.git`) and files matching other defaults, such
as `secrets.*`, stay out. Files over 2 MB are skipped.

PDFs are opted in the same way, with `!*.pdf`, on Linux. gmax indexes the
text of each page, so a hit prints as `file.pdf:<page>`. A page with no
text layer, such as a scan, is read with OCR. The helpers run in a
Bubblewrap sandbox with no network and no writable directory. PDF indexing
needs `pdfinfo`, `pdftotext` and `pdftoppm` (package `poppler-utils`),
`tesseract` with English data (`tesseract-ocr`, `tesseract-ocr-eng`) and
`bwrap` (`bubblewrap`). If one is missing, indexing and `gmax doctor` print
one line naming the tool and its package. A PDF that needs a missing tool is
retried on the next scan, after the tool is installed. Encrypted PDFs, PDFs
over 128 pages and files over 16 MB are skipped.

### Registering without indexing

Use `gmax add --no-index` for a new project you want to index later. It records
the project name and path in the ordinary registry with status `registered`.
Run `gmax index` explicitly to begin. Older `pending` entries can still be
retried on startup. Use matching CLI and daemon versions because older
readers may reject the new status.

To keep a directory out of ordinary indexing, place an empty
`.gmax-private` file in it **before** adding it or a parent. The updated
indexers skip that subtree, including when an ignore rule would include it.
Keep the marker in place. Older writers can ignore it.

Neither option encrypts files, hides existing results or removes copies
already stored. Private vaults and agent permissions are still in development.

Ordinary Gmax refuses a store marked with `.gmax-protected-store`. This is
an exclusion marker only. It cannot protect data from older versions or
other programs. The existing `.gmax-store` directory name remains valid.
If you use secondary stores, keep `~/.gmax/stores.json` a regular file
with unique absolute prefixes and absolute homes. Invalid routes stop
selection to avoid writing to the wrong store.

### House rules

`gmax config --house-rules on` sets `"houseRules": true` in `config.json`. Session text then says that indexing needs separate permission, that discovery never starts services or loads models, and that other projects never stand in for the current one, and the hooks claim no MCP attachment. Off by default; `--house-rules off` turns it off.

### Declined projects

When you tell the agent not to index a repo, it runs `gmax decline`, which adds the repo root to `declined.json` in the gmax home. Later sessions in that repo stop asking. `gmax add` in that repo indexes it and removes the entry.

A Claude Code session with no person at it is told not to index instead of being asked to put the question: the hooks read `CLAUDE_CODE_ENTRYPOINT`, and `sdk-cli` (the CLI run with `-p` or no terminal) means no person. Any other value, the Agent SDK's included, or none, keeps the question.

### Host guard policy

On macOS, heavy work (stores, workers, model launches) first reserves room in a shared resource ledger, measured across every gmax process and its children. Under the default `strict` policy, a warning or unknown memory-pressure reading pauses heavy work while bounded reads keep answering; known critical pressure stops the daemon and persists a safety stop. `hostGuardPolicy: "critical-only"` in `config.json` (or `GMAX_HOST_GUARD_POLICY=critical-only`) keeps search and indexing running under warnings and stops only on critical pressure; restart the daemon after changing it. The 6 GiB budget is a scheduling threshold, not an OS memory cap; `GMAX_RESOURCE_BUDGET_MB` lowers it. A safety stop survives restarts and upgrades, and selecting a policy never clears it.

### Environment variables

| Variable                       | What it does                                                                                       | Default            |
| ------------------------------ | -------------------------------------------------------------------------------------------------- | ------------------ |
| `GMAX_HOME`                    | The gmax home.                                                                                     | `~/.gmax`          |
| `GMAX_MCP_TOOL_PROFILE`        | `core` or `full` tool catalog for `gmax mcp`.                                                      | `full`             |
| `GMAX_WORKER_THREADS`          | Indexing workers; overrides `gmax config --worker-threads`.                                        | automatic, up to 4 |
| `GMAX_WATCH_ALL`               | `1` watches every registered project, not only those with a lease.                                 | off                |
| `GMAX_DAEMON_IDLE_TIMEOUT_MS`  | Idle time before the daemon stops; `0` or less turns it off.                                       | 4 hours            |
| `GMAX_HOST_GUARD_POLICY`       | `strict` or `critical-only` (macOS).                                                               | `strict`           |
| `GMAX_RESOURCE_BUDGET_MB`      | macOS admission budget across clients, stores, workers and models; 256 to 6144 MiB.               | `6144`             |
| `GMAX_RERANK`                  | `1` forces ColBERT rerank; concentrated candidates can also turn it on ([why](docs/known-limitations.md)). | off        |
| `GMAX_CONCENTRATION_THRESHOLD` | Top-ten share in 1 file that turns ColBERT on; above `1` for a true rerank-off baseline.          | `0.7`              |
| `GMAX_ARCHIVE_PENALTY`         | Score factor for docs under an `archive` or `archived` folder; `1` turns it off, `--history` waives it. | `0.5`         |
| `GMAX_ANN`                     | `1` uses the experimental IVF_FLAT vector index; leave off unless you check recall on your corpus. | off                |
| `GMAX_DEBUG`                   | Debug logging.                                                                                     | off                |

The LLM variables are under [Local LLM](#local-llm-optional).

## Local LLM (optional)

gmax can use a local chat model for codebase questions (`investigate`) and commit review (`review`). It is off by default, and search never needs it.

> **Memory.** `gmax llm start`, `investigate` and `review` can load a GGUF model of 16 to 21 GB.
> On a machine short of memory that can stall the host. Start it on purpose, and tell coding
> agents not to run these on their own; the bundled skill already says so. Search, `trace`,
> `impact`, `context` and `--context-for-llm` use the index and local embeddings with no chat model.

```bash
gmax llm on | off                       # turn LLM features on or off (off also stops the server)
gmax llm start | status | stop          # the local llama-server
gmax investigate "how does authentication work?" [-v] [--root ~/project]
gmax review [--commit abc1234] [-v]     # review HEAD or a commit
gmax review report [--json] | clear     # accumulated findings
gmax review install [repo]              # post-commit hook that reviews in the background
```

`investigate` lets the model call gmax's tools (search, trace, peek, impact, related) to gather evidence before it answers. `review` sends the diff with its callers, dependents and related files and records structured findings. The post-commit hook sends 1 message to the daemon and returns at once, so it never blocks `git commit`.

**The local server.** Set `GMAX_LLM_MODEL` to a GGUF file on your machine before `gmax llm start`. The local server listens on loopback only.

**A server on another machine you own.** Set `GMAX_LLM_URL` to the base of an OpenAI-style `/v1` API (Ollama, llama-server and the like) and `GMAX_LLM_MODEL` to a model it lists, for example `GMAX_LLM_URL=http://studio.example.ts.net:11434/v1 GMAX_LLM_MODEL=gemma4:26b`. gmax then never starts, stops or adopts a local `llama-server`: `review` and `investigate` send their requests there, `gmax llm status` reports the server as remote and whether `/models` answers, `gmax llm start` checks it, and `gmax llm stop` has nothing local to stop. Set it where the command runs, and in the daemon's environment for background reviews.

**Private networks only.** The URL is `http://` or `https://` (Tailscale Serve, for one) on a private network: loopback, 10/8, 172.16/12, 192.168/16, the Tailscale range 100.64/10 or a `*.ts.net` name, IPv6 ULA (fc00::/7) or link-local (fe80::/10). Any other name is resolved, and every address it resolves to must be private; a public URL is refused. It takes no API key. A bad value turns chat off with its error and leaves search and indexing running. Embedding is not affected.

| Variable                | What it does                                               | Default              |
| ----------------------- | ---------------------------------------------------------- | -------------------- |
| `GMAX_LLM_URL`          | Base of a chat server on a private network.                | unset (local server) |
| `GMAX_LLM_MODEL`        | GGUF file path, or the model name with `GMAX_LLM_URL`.     | set it               |
| `GMAX_LLM_HOST`         | Loopback address (`localhost` maps to IPv4 loopback).      | `127.0.0.1`          |
| `GMAX_LLM_BINARY`       | The llama-server binary.                                   | `llama-server`       |
| `GMAX_LLM_PORT`         | Local server port.                                         | `8079`               |
| `GMAX_LLM_IDLE_TIMEOUT` | Minutes before the local server stops itself.              | `30`                 |

The old summarizer is gone: `gmax summarize` and MCP `summarize_directory` remain only as entries that generate nothing.

## Troubleshooting

```bash
gmax doctor                   # health check (exits 2 when startup is blocked)
gmax doctor --fix             # repairs; full-table maintenance stays off
gmax doctor --agent           # health output for an agent
gmax index                    # reindex; repairs cache and vector mismatches
gmax index --reset            # reindex from scratch
gmax watch restart            # restart the daemon
```

- **Paused heavy work** keeps metadata, symbol and file lookups, stored skeletons and keyword search answering (keyword-only scores, at most 20 results, no model loaded). Indexing, watchers, vector and graph scans and model launches wait. A missing full-text index returns an error; paused search never rebuilds one.
- **Safety stops and startup quarantine** show in `gmax doctor` and in `gmax status --json` as `daemon.startupBlockedReason`, and survive upgrades. `gmax watch --daemon --read-only -b` serves bounded reads meanwhile; known critical pressure stops even that.
- **Under systemd,** `gmax watch stop` stops the daemon; start it again through `systemctl`. A masked, failed or ambiguous `gmax.service` is reported instead of starting a detached daemon.
- **Logs** are in `~/.gmax/logs/daemon.log`, rotated at 5 MB to `daemon.log.prev`.

### Storage and recovery

- **Containment.** Full-table compaction and new full-text or ANN index builds are off, forced maintenance and `doctor --fix` included. Existing indexes stay readable. Do not force repair again and again, use future cutoffs or remove index fragments by hand.
- **Version cleanup.** The daemon prunes old table versions on its own, at most 128 per pass, keeping the current, tagged and 2-minute-recent versions; `gmax status --json` reports it under `daemon.versionCleanup`. `gmax doctor --fix` asks the daemon for the same prune-only pass and refuses under quarantine.
- **`gmax fts-refresh --table <lancedb>/chunks.lance`** (Linux) reads the full-text receipt; `--check --expected-version N` checks coverage, and `--run --expected-version N` appends 1 bounded batch after every store owner has closed. The daemon's own catch-up does the same on a schedule.
- **`gmax recover --table <lancedb>/chunks.lance --json`** reads the recovery receipt without starting a daemon. `--check` samples admission; `--prune --version <current> --cutoff <ISO time>` runs 1 offline prune. Production recovery needs macOS host measurements, a persistent `autostart-disabled` file in the store's home and every store owner closed, and it never clears quarantine, stops other owners or retries on its own.
- **An interrupted write** (`fts-refresh` or `recover`) is left `uncertain`. Inspect it, then pass `--acknowledge-uncertain <attempt-id>` before another attempt.

For a recovery window: check host pressure first; create the autostart marker and close the daemon gracefully; take a fresh version and tag inventory and choose a real-clock cutoff whose protected versions fit the 256-version bound; run 1 `recover --prune` and require a verified result; then clear only the marker you created, restart normal service and check search and watcher health. See `--help` for each command's limits.

### Known issues

[Known limitations](docs/known-limitations.md) covers what each case means and whether you need to act.

| You see                                                     | What it means                                                                                                                                                 |
| ----------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ANN: vector index not built`                               | Normal: exact search is the default.                                                                                                                          |
| `cannot reach the daemon socket from this sandbox` (exit 2) | The shell is sandboxed. Add the 2 keys in [Running under the Claude Code sandbox](#running-under-the-claude-code-sandbox); `gmax doctor` warns about the same gap. |
| A line naming `apk add onnxruntime`                         | The musl binary found no system ONNX Runtime; install it from Alpine edge.                                                                                    |
| `disabling auto-rebuild until an optimize succeeds`         | Recovery stays paused under containment. Keep the diagnostics and use the existing index rather than forcing an optimize.                                     |
| `Optimize panicked ... inverted/builder.rs`                 | A historical full-text merge defect, fixed in the shipped LanceDB runtime. If it recurs, keep the version and logs and report it.                             |
| `npm audit` reports advisories on install                   | Report the installed version and dependency path. Maintainers audit the Python embedding environment separately with `pnpm run audit:python`.                 |

## Architecture

The shared data lives in `~/.gmax/`; a configured secondary store keeps its own project indexes.

- `lancedb/`: the LanceDB vector store for every project
- `cache/meta.lmdb`: file metadata (hashes, mtimes)
- `cache/watchers.lmdb`: the watcher and daemon registry
- `daemon.sock`, `daemon.pid`: the daemon's socket and PID file
- `projects.json`, `watch-leases.json`, `declined.json`: registered projects, live leases, declined repos
- `config.json`: model tier, embedding mode and other settings
- `models/`, `hf/`, `grammars/`: ONNX models, the MLX model cache and Tree-sitter grammars
- `logs/`: daemon and server logs

**Pipeline:** walk (gitignore-aware), chunk (Tree-sitter), embed (384-dim Granite through ONNX or MLX), store (LanceDB and LMDB), search (vector and full-text with RRF fusion, ColBERT rerank when candidates concentrate in 1 file).

**Languages:**

- _Structure-aware_ (Tree-sitter chunks and call graph): TypeScript, JavaScript/JSX, Python, Go, Rust, Java, C#, C++, C, Ruby, PHP, Swift, Kotlin, Scala, Lua, Bash, JSON.
- _Text-indexed_ (search only, no call graph): Markdown, YAML, CSS, HTML, SQL, TOML, XML and other common formats.

## Contributing

See [CLAUDE.md](CLAUDE.md) for development setup, the Rust crate (`crates/gmaxd`), the harnesses that compare it with the TypeScript reference, and the release route. [AGENTS.md](AGENTS.md) holds the release rules. The sections below are for maintainers working in a source checkout.

See the [comparison and tooling guide](https://github.com/reowens/grepmax/blob/main/crates/gmaxd/check/cli/README.md) for the pinned TypeScript checkout, native candidate inputs, compatibility tests and developer commands. Shared developer tools remain in `src/`. Compatibility tests combine `compat/src/` with the historical sources in a temporary workspace. The npm wrapper ships no TypeScript application.

### Local worker commands

In the source checkout, select a user-owned roster machine explicitly:

```bash
pnpm worker:prepare --worker p3
pnpm worker:typecheck --worker p3
pnpm worker:test --worker p3 --test tests/agent-cheatsheet.test.ts
```

Add `--ref <full-commit>` to pin committed source; dirty files are not transferred.
`worker:package`, `worker:compatibility` and `worker:native-build` select their
fixed tasks through the same entry. Preparation creates dependencies only;
execution requires the task's prepared inputs. These commands do not chain
checks or fall back to another machine or a cloud builder.

The adjacent platform checkout supplies the roster, admission and transport.
[The local-worker plan](docs/plans/gmax-local-workers.md) records platform support,
cache preparation and accepted live tasks. Normal local commands and the release
workflow are unchanged; these source-only entries are invoked explicitly.
For automation, the direct equivalent `node scripts/local-worker.cjs run --task
typecheck --worker p3` uses the same worker path without package-manager startup
prechecks. The plan records the prior pnpm caller precheck/postinstall separately
from the selected native job.

### Guarded local operations

For an explicitly authorized Linux operation in a source checkout, use
`scripts/guard-local-operation.py` with new receipt/log paths and the approved
command after `--`. It verifies a fresh job cgroup with swapping disabled before
exec, retains CPU/RSS/deadline/host-memory and containment protections, and cleans
up only its cohort. Host swap allocation is diagnostic, not evidence that this
job spilled. Missing delegation or enforcement refuses work. The wrapper grants
no test, model, maintenance or deployment permission; see
[the operational procedure](CLAUDE.md#guarded-local-operational-commands).

Process sampling pins the proc directory and checks start time and owned-cgroup
membership. Under verified hard-cap/no-swap containment, an absent memory field
allows one immediate same-sample re-read within 50 ms. Only fresh complete metrics
or confirmed departure are accepted. Persistent absence, malformed values and
unreadable in-scope processes still stop the job; missing RSS is never zeroed.
The immutable first failure includes process/field details for metric errors,
separate from cleanup and final observations.

### Benchmarks

Two retrieval evaluation harnesses emit JSON via `:json` variants. Additional token and experimental-orientation harnesses are available as `bench:tokens` and `bench:surprises`.

Recall and token cases refer to files in the pinned TypeScript checkout. Set `GMAX_TS_REFERENCE` to its absolute path and use its matching index. Set `GMAX_BIN` to the native CLI or prepare `dist/gmax` in the candidate checkout. The Mac engine comparison also needs a clean, prebuilt reference.

```bash
pnpm bench:recall          # internal evaluation against the pinned source
pnpm bench:recall:json
pnpm bench:oss             # P1 definition-lookup across express, lodash, platform (sverklo-bench fixtures)
pnpm bench:oss:json
GMAX_EVAL_RERANK=1 pnpm bench:oss   # toggle ColBERT rerank
```

The OSS harness expects indexed express, lodash and platform fixtures at the paths defined in [src/eval-oss.ts](src/eval-oss.ts). The historical comparison in [known limitations](docs/known-limitations.md#colbert-rerank-is-opt-in-shape-sensitive-helps-monolithic-files-hurts-modular-repos) combines these with the internal fixture: four datasets / 131 cases. It is not a current release acceptance run.

Both retrieval harnesses request 20 results for diagnostics, but `mrrAt10` and Recall@10 credit only ranks 1–10. Later matches retain their actual ranks and count as found/hits, with zero reciprocal-rank credit. This cutoff correction shipped in v0.26.49; historical MRR figures recorded before the correction may include ranks 11–20 and require a new run or rescoring before comparison. Also set `GMAX_CONCENTRATION_THRESHOLD=2` for a true rerank-off comparison: `GMAX_EVAL_RERANK=0` alone does not disable automatic concentration gating. Freeze fixtures and record source, embedding/index identity and ranking configuration before drawing conclusions.

`pnpm bench:recall` also drives the model-tier comparison behind the 384d default; see [Model tier](#model-tier) for why the larger 768d model is _not_ the default.

#### Frozen multi-repository baseline

`bench:relevance` measures reviewed local fixtures through an already-ready daemon. It does not autostart a daemon or open a fallback search store. Keep private queries, source evidence and results under the ignored `docs/measurements/` directory. Review and freeze the fixture before seeing rankings; use a new fixture version when changing ground truth.

```bash
shasum -a 256 docs/measurements/relevance/fixture-v1.json
pnpm bench:relevance --fixture docs/measurements/relevance/fixture-v1.json \
  --sha256 <reviewed-fixture-digest> \
  --output docs/measurements/relevance/baseline-v1.json --repeats 2
```

The fixture schema is in [relevance-baseline.ts](src/lib/eval/relevance-baseline.ts). Its JSON contains `schemaVersion: 1`, `createdAt`, `purpose`, `corpora` and `cases`. Each corpus has an `id`, `root` (absolute or relative to the fixture) and `language`. Each case declares an `id`, `corpus`, `split` (`dev` or `heldout`), `origin` (`curated-source` or `observed-session`), `intent`, `query` and one or more `expected` targets. Targets require an exact relative `file`, definition `symbol`, one-based `startLine`/`endLine` and the SHA-256 of the source file.

A hit requires the exact file and either the definition symbol or overlap with the declared line range. The source runner also accepts target `match: "range"` to require range overlap without a symbol shortcut; omitted or `"symbol-or-range"` preserves legacy matching. Range overlap measures useful context discovery, not complete answer coverage. Choose answer-bearing ranges and reviewed alternatives: a declaration-only target can miss a useful function-body chunk. The October 4 baseline intentionally preserves its frozen declaration targets, so its 57.5% Recall@10 / 0.3275 MRR@10 describes target retrieval, not general answer quality. It covers 40 curated cases across TypeScript, JavaScript, Python and Swift; both repetitions produced identical ranks. These are not observed user-session misses or a ranking acceptance gate. Previously inspected cases must be treated as exposed development cases in successor measurements.

The report records source/index hashes, registry embedding identity, daemon snapshots, exclusions, per-case ranks, aggregate metrics and ordinary-session latency. A sibling `.samples.jsonl` checkpoints each completed request; the final JSON applies run-wide exclusions and is authoritative. Changed source/cache hashes, missing targets, unsettled indexes, search warnings and daemon replacement invalidate samples. The runner refuses to overwrite artifacts and exits 2 when any samples are excluded.

Requests use `rerank: false`, but the daemon's concentration gate can still enable reranking. Client environment settings cannot change an existing daemon's settings, and `scoreBreakdown.rerank` also holds the fallback base score when reranking is off.

v0.26.49 supports `--diagnostics`. This requires a ready daemon advertising `capabilities.searchDiagnostics: 1`; older daemons without that capability require an update. The evaluator refuses incompatible daemons before measuring and excludes responses missing requested diagnostics. Each sample records FTS availability/failure, effective settings and allowlisted daemon ranking environment, concentration-gate evaluation/activation and whether reranking was actually invoked.

The candidate trace contains pointers and stage ranks for at most the first 200 post-seed fusion candidates, plus full stage counts and an explicit truncation flag. Ranks cover vector/FTS, RRF, seeded fusion, stage-one selection, pooled filtering, selected rerank batch, final scoring, overlap deduplication and final display. Rerank-batch membership does not imply execution; use `gate.rerankInvoked`. Zero at a later stage means a traced candidate was removed; a target missing from a truncated trace may lie outside the reported head. Diagnostics add no database reads and preserve ranking/results. The frozen October 4 artifacts retain their original unknowns. Review ground truth and collect new diagnostic artifacts before tuning.

Each traced candidate also has an `outcome`: returned, stage-one/pooled cut, deduplicated, per-file limit or display limit. Display limit means the production loop filled its result window before examining that candidate; it does not assert that the candidate would pass the per-file cap.

#### Existing-index document retrieval evaluation

In a source checkout, [scripts/eval-documents.cjs](scripts/eval-documents.cjs) measures the released [document MCP contract](DOCUMENT-SEARCH.md) through an explicit installed entry point. Use the prepared npm `dist/gmax` or the direct installation's `bin/gmax`. The evaluation uses only Node built-ins and sequential `document_search_status` / `semantic_search` calls. It performs no model warmup, daemon startup, indexing, refusal retries or fallback to normal hybrid search.

```bash
node scripts/eval-documents.cjs \
  --fixture docs/measurements/documents/fixture-v1.json \
  --sha256 <reviewed-fixture-digest> \
  --root /absolute/already-indexed/project \
  --entry /absolute/installed/grepmax/dist/gmax \
  --output docs/measurements/documents/baseline-v1.json
```

Freeze the JSON fixture before retrieving results. It contains `schemaVersion: 1`, `purpose`, explicit project-relative `prefixes`, and 1–100 `cases`. Each case has a unique `id`, a `query` (maximum 500 characters), and one or more `expected` targets: `{file, startLine, endLine, sourceSha256}`. Files are contained relative Markdown paths; ranges are one-based and answer-bearing; hashes cover exact source bytes. Keep private fixtures and evidence in ignored `docs/measurements/`. Optional `--repeats 1-3` repeats the same frozen cases without retries or warmup.

The report separates the rank of the expected document among distinct returned documents from the rank of an overlapping expected section among chunk pointers. Document Recall@10 credits the fraction of declared target documents retrieved; MRR@10 credits only ranks 1–10. Section overlap indicates source-context discovery, not complete answer coverage. Only the first 50 returned candidates are available; document deduplication cannot recover targets outside that window. Reviewed targets are not exhaustive judgments of all useful documents, so these metrics describe the frozen targets, not general recall.

Source and indexed hashes must match the fixture before querying; generation and project/store identity must agree across coverage and retrieval. Returned source ranges require reread/hash verification; new artifacts retain both the indexed pointer digest and current-source digest so later reviews can check provenance. Refusals, changed targets and unverified expected pointers are excluded from relevance metrics and counted separately; `usableFraction` includes every planned sample. Background indexing and partial/degraded index context are recorded without excluding targets whose coverage and hashes remain current. No queries, source bodies or raw diagnostics are copied into result artifacts. Reads are bounded to 2 MiB per source; MCP frames to 1 MiB. The report and sibling `.samples.jsonl` checkpoint refuse overwrite and use owner-only permissions. Exit 0 means an evaluation with usable samples completed, not that a quality threshold passed; exit 2 means no usable samples; exit 1 means preflight or transport/contract failure. No consumer rollout is implied.

To investigate scope competition, [scripts/eval-document-scopes.cjs](scripts/eval-document-scopes.cjs) compares the original fixture prefixes against declared narrower directories without changing queries or targets:

```bash
node scripts/eval-document-scopes.cjs \
  --fixture docs/measurements/documents/fixture-v1.json --sha256 <digest> \
  --root /absolute/already-indexed/project \
  --entry /absolute/installed/grepmax/dist/gmax \
  --output docs/measurements/documents/paired-scope-v1.json \
  --narrow-prefix docs/services --narrow-prefix docs/modules
```

Declare and freeze the scope hypothesis before querying. Narrower prefixes must stay within the original scope and retain every target. Arm order alternates per case, with a one-second gap between pairs and no retries. Reports show each arm's standalone observations and separately compare only pairs where both arms are usable under the same resource generation, project and store. The live competing corpus can still change; this is a diagnostic comparison rather than an isolated causal test. Scopes chosen from known target families introduce a useful prior, so gains do not establish unscoped or held-out retrieval quality. Owner-only checkpoints, overwrite refusal and source/transport bounds are shared with the base evaluator. Exit 2 means no comparable pairs.

### Offline lexical candidate experiment

[scripts/eval-document-lexical.cjs](scripts/eval-document-lexical.cjs) tests lexical candidates and fixed document reciprocal-rank fusion against a prior paired scope report. It uses Node built-ins and filesystem Markdown only; it never contacts a daemon, opens a native store, loads a model or changes production retrieval.

Freeze an owner-only study plan before scoring, including the original fixture checksum, archived report checksum, canonical root, narrower relative prefixes, fixed algorithm parameters and resource limits. The selected scope must retain every target and match the archived narrow arm. Pass that plan's checksum explicitly:

```bash
NODE_OPTIONS=--max-old-space-size=384 node scripts/eval-document-lexical.cjs \
  --fixture docs/measurements/documents/fixture-v1.json \
  --plan docs/measurements/documents/lexical-plan.json --plan-sha256 <digest> \
  --archive docs/measurements/documents/paired-scope-v1.json \
  --snapshot docs/measurements/documents/new-private-snapshot \
  --output docs/measurements/documents/new-lexical-report.json
```

The prototype uses fixed 48-line windows with eight-line overlap, BM25 `k1=1.2` / `b=0.75`, 50 positive-score lexical candidates and equal-weight document RRF with constant 60. Targets are used for grading only. Stable path/line ties, no per-case overrides and no zero-score padding keep the experiment reproducible. Bounds are 512 files, 16 MiB total source, 2 MiB per file, 10,000 windows, one million token occurrences and 20,000 directory entries. Missing, aliased, changed or oversized source fails snapshot creation rather than silently dropping competing documents. A private snapshot preserves exact source bytes and a digest manifest; the report stores pointers, digests, IDs and scores without questions or source bodies. Existing output/snapshot paths are refused.

Lexical metrics cover cases whose frozen targets match the snapshot. Archive replay additionally requires original ready state/resource identity and every competitor pointer's indexed/current digest and range to match the snapshot; an invalid competitor excludes the entire case. Refused archive cases stay separate. Offline lexical availability does not exercise deployed busy/pressure admission. Archived dense candidates are not re-encoded over this snapshot, and narrower families chosen from known target locations introduce a prior. Report document gains/losses on the verified shared replay cohort; section overlap is diagnostic because window sizes and hybrid representatives differ from production chunks. A passing exploratory gate only supports proposing further matched qualification. No production integration or rollout follows automatically. Exit 0 means scoring completed with usable lexical cases, even when the gate fails; exit 2 means no usable lexical cases, and exit 1 means preflight or evaluation failure.

### Protected document fusion qualification

[scripts/eval-document-fusion.cjs](scripts/eval-document-fusion.cjs) qualifies a fixed candidate ordering in two modes: replay cached verified lexical/dense candidates, or collect one broader pass through the released existing-only MCP. It interleaves each arm's first three distinct documents (`lex1,dense1,lex2,dense2,lex3,dense3`), deduplicates while preserving the selected arm's pointer, then fills to 50 with the fixed RRF tail. This protects high-ranked lexical-only evidence; spending up to six slots can displace useful lower-ranked dense candidates. Expected targets never affect ranking.

```bash
NODE_OPTIONS=--max-old-space-size=384 node scripts/eval-document-fusion.cjs \
  --mode live --design <frozen-design.json> --design-sha256 <digest> \
  --fixture <frozen-fixture.json> --fixture-sha256 <digest> \
  --entry /absolute/path/to/installed/grepmax/dist/gmax --entry-sha256 <digest> \
  --snapshot <new-private-snapshot-directory> --output <new-private-report.json>
```

For `--mode replay`, replace the entry arguments with `--input <prior-lexical-report.json> --input-sha256 <digest>` and point `--snapshot` at its immutable snapshot. Replay uses saved lexical candidates without rescoring queries. Live mode snapshots the complete predefined scope and builds the bounded filesystem index before MCP initialization; it permits one case-order pass with one-second gaps, without retries, warmup, runtime startup or native fallback. The existing-only entry must expose the expected restricted capabilities. Coverage, generation, project/store identity and every indexed/current competitor digest and range must verify. Refusals remain separate from relevance. A final full source-byte/file-set fence invalidates comparisons if the corpus changed; checkpoints are provisional and the final JSON is authoritative.

The lexical CLI retains its one-million-token default. A frozen fusion design may explicitly allow 1,100,000 token occurrences; all other source/window limits and the 384 MiB Node heap setting remain unchanged. The heap setting is not an operating-system physical memory cap. Outputs and snapshots refuse overwrite and use private permissions; reports exclude question text and source bodies. The broader study requires at least 16 of 20 comparable cases, no dense top-ten target losses, and protected document recall at least as high as either arm on the same cohort. Other predefined positive cohort bounds are supported. Exit 0 means collection completed with some comparable cases, even if the gate fails; exit 2 means none, and exit 1 means interrupted/preflight failure.

The October 8 experiment recovered both original residuals: Redis rank 1, People rank 3, 15/15 replay document hits with no dense top-ten target loss. Its broader 393-file, 20-case pass produced only two comparable cases (15 busy and three pressure refusals; one busy case also lacked indexed coverage), below the frozen 16-case minimum. Broader qualification is **insufficient**. Questions were source-curated after the rule freeze and held out from parameter selection, not independently adjudicated real-user questions. Representative/window differences prevent like-for-like section accuracy claims. This evaluation does not change production retrieval or authorize integration, release or rollout.

## Attribution

grepmax is built upon the foundation of [mgrep](https://github.com/mixedbread-ai/mgrep) by MixedBread. See the [NOTICE](NOTICE) file for details.

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE).
