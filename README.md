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

<a>
  <img alt="CodeRabbit Pull Request Reviews" src="https://img.shields.io/coderabbit/prs/github/reowens/grepmax">
</a>
</div>

Natural-language search that works like `grep`. Fast, local, and built for coding agents.

- **Semantic:** Finds concepts ("where do transactions get created?"), not just strings.
- **Call Graph Tracing:** Map dependencies with `trace`, find tests with `test`, measure blast radius with `impact`.
- **Role Detection:** Distinguishes `ORCHESTRATION` (high-level logic) from `DEFINITION` (types/classes).
- **Local & Private:** 100% local embeddings via ONNX (CPU) or MLX (Apple Silicon GPU).
- **Centralized Index:** One database at `~/.gmax/` — index once, search from anywhere.
- **Agent-Ready:** `--agent` returns one line per hit — path:line, score, symbol — instead of code snippets.

**0.26.110:** Choose a compact eight-tool MCP catalog with
`GMAX_MCP_TOOL_PROFILE=core`; unset/full keeps the existing 28 tools. Review
failures and cancellation are reported accurately, and selected write operations
close their local Lance table handles after work settles. No index rebuild is
needed; memory or relevance gains have not been measured.

**0.26.109:** Current-repo discovery/status and clearer agent setup, with
LanceDB SDK/native packages **0.40.0** (embedded Lance **13**) and Python
maintenance **13.0.0**. See the [release notes](https://github.com/reowens/grepmax/releases/tag/v0.26.109)
for compatibility and validation scope.

**CPU search in 0.26.100:** ColBERT reranking batches token dot products and
reuses decoding buffers. Search fetches selected payloads by row ID within one
snapshot. Existing indexes need no rebuild. A bounded warm P3 comparison on 96
synthetic documents measured reranked search at 44.05 → 27.48 ms median with
identical results; workload and host conditions determine the gain.

**CPU search in 0.26.101:** Search materializes Arrow candidate rows directly.
A paired warm P3 fixture with 3,072 rows (32 copies of 96 encoded documents)
measured default median latency at 36.77 → 26.87 ms and median CPU time
24.3% lower; reranked median CPU was 22.8% lower. Complete responses matched
exactly. Default p95 rose from 44.39 to 56.74 ms in that shared-host sample;
these results establish no production tail-latency or relevance guarantee.

**CPU search and FTS catch-up in 0.26.102:** Ranking materializes bounded content
prefixes, then restores full bodies for final results on the same snapshot.
A paired warm P3 fixture with 3,072 synthetic rows measured default p95
52.28 → 32.44 ms and median CPU 3.3% lower, with exact full-response parity
across 240 queries per arm. These shared-host results are not a production
latency or relevance guarantee. An explicit Linux-only `fts-refresh` command
can catch up an existing full-text index under exclusive ownership and input,
resource and interruption guards; it does not compact data or prune versions.
Models, dependencies and full-table containment are unchanged.

**Bounded FTS catch-up in 0.26.103:** Each explicit `fts-refresh --run`
processes one batch of whole pending fragments within the existing 100,000
physical-row and 64 MiB live-content limits. Physical rows include deletions.
The command copies stored tokenizer settings, retains existing index segments,
and reports `batchRows`, `selectedFragments` and `remainingRows`. Inspect the
new head version before selecting another batch. A single fragment exceeding
admission is refused. Indexes without complete, matching physical tokenizer
metadata are refused before writes; custom stop-word lists are preserved,
including an explicit empty list. Synthetic Linux fixtures verified two-batch catch-up of
106,496 physical / 53,248 live pending rows, preserved snapshots and payloads,
and interruption handling; production throughput remains unqualified.

**Background indexing and watch leases in 0.26.104:** A retry for the same
project and file waits until its previous worker task finishes, including when
the original caller cancels. Searches and unrelated files remain eligible;
blocked retries do not trigger additional demand-driven workers. A lease renewed
while teardown is queued keeps the project watched. Explicit indexing/removal
operations can still detach watchers. Focused mocked-worker and lease tests cover
these behaviors; a production CPU or latency improvement has not been measured.

## Quick Start

Requires **Node.js 22.12.0 or newer**.

```bash
npm install -g grepmax        # 1. Install
cd my-repo && gmax add        # 2. Add + index
gmax "where do we handle auth?" --agent  # 3. Search
```

gmax auto-detects your platform (GPU on Apple Silicon, CPU elsewhere). Models download when indexing or search needs them; current-repo status does not download models.

### Earlier release: 0.26.99

[0.26.99](https://github.com/reowens/grepmax/releases/tag/v0.26.99) routes daemon
startup through recognized installed systemd user services, preserving their
resource limits when hooks or CLI/MCP startup find no running daemon. The prior
0.26.98 repairs cover busy read-only startup, FTS adoption and cleanup backoff.
Granite Small remains the default.

### CPU worker budget

Automatic workers use process CPU affinity and the tightest readable Linux
cgroup-v2 ancestor quota, rounded down with a one-CPU floor. The default keeps
up to four workers. `gmax config --worker-threads auto` removes the stored
override and reports this automatic value; `GMAX_WORKER_THREADS` still wins over
a stored explicit count. Restart the daemon through its existing service owner.
Background file work shares one pool-wide limit across projects:
`max(1, min(effective CPUs - 1, max workers - 1))`. Foreground query work has
priority. Cancelled or failed callers retain their native file ownership until
the worker completes or exits; timed-out children remain tracked through shutdown.
Explicit worker settings remain unchanged and do not bypass file admission.

### Setup & Config

```bash
gmax setup                    # Interactive wizard (models, embedding mode, plugins)
gmax config                   # View current settings
gmax config --embed-mode gpu  # Switch to GPU (Apple Silicon)
gmax config --worker-threads 2  # Cap worker processes (auto = default); applies on daemon restart
gmax doctor                   # Health check
gmax doctor --fix             # Repair checks; full-table maintenance is disabled
```

**Storage containment:** full-table compaction is disabled, including forced maintenance and doctor repair. Existing retained index copies are not reclaimed by this release. The verified prune-only recovery path is separate work; normal incremental indexing remains available when the host is healthy and not quarantined. A persistent host safety stop blocks mutation and normal daemon restart; an explicit read-only start can serve the retained index. Installing an update preserves existing quarantine. Speculative embedding warmup and maintenance timers are disabled. Under the default `strict` host policy on macOS, startup, heavy queries, worker forks and MLX launches require known normal OS memory pressure and a healthy kernel-zone sample; warning or unavailable probes pause heavy work while the daemon serves bounded reads. The explicit `critical-only` policy keeps semantic search and indexing available under warning or unavailable probes. Known critical pressure still stops the daemon.

### Optional EmbeddingGemma 2 on Apple Silicon

Granite Small remains the default. The experimental `gemma2` tier uses the qualified text-only BF16 MLX backend, a separate index and port, and explicit in-process indexing. It has no CPU fallback and does not run a watcher or daemon. See [setup and return to Small](mlx-embed-server/gemma/README.md).

### Core Commands

```bash
gmax "where do we handle auth?" --agent  # Semantic search (compact output)
gmax extract handleAuth                  # Full function body with line numbers
gmax peek handleAuth                     # Signature + callers + callees
gmax trace handleAuth -d 2              # Call graph (2-hop)
gmax skeleton src/lib/auth.ts           # File structure (bodies collapsed)
gmax symbols auth                       # List indexed symbols
```

### Analysis Commands

```bash
gmax log src/lib/auth.ts                 # Git commit history for a path or symbol
gmax test handleAuth                     # Find tests via reverse call graph
gmax impact handleAuth                   # Dependents + affected tests
gmax similar handleAuth                  # Find similar code patterns
gmax audit --top 10                      # God nodes, hub files, file cycles, dead candidates
gmax surprises --experimental --agent    # Experimental: similar but graph-disconnected file pairs
gmax dead handleAuth                     # Unused-symbol check via call graph (DEAD / PUBLIC EXPORT / LIVE)
gmax context "auth system" --budget 4000 # Token-budgeted topic summary
gmax context src/lib/auth.ts --budget 4000 # Deterministic file/path context
```

### Project Commands

```bash
gmax project                  # Languages, structure, key symbols
gmax related src/lib/auth.ts  # Dependencies + dependents
gmax status                   # All indexed projects + chunk counts
gmax status --json            # The same plus daemon, settings and workers, as JSON
gmax status --current --json   # Cached setup/status for this repo only
```

The recorded benchmark below showed about 20% fewer LLM tokens and a 30% speedup on its workload. Results depend on the repository, query and agent workflow.

<div align="center">
  <img src="public/bench.png" alt="gmax benchmark" width="100%" style="border-radius: 8px; margin: 20px 0;" />
</div>

## Agent Plugins

gmax integrates with Claude Code, OpenCode, Codex, and Factory Droid. Install all detected clients at once:

```bash
gmax plugin add               # Install all detected clients
gmax plugin                   # Show plugin status
gmax plugin remove             # Remove all plugins
```

Or manage individually:

```bash
gmax plugin add claude         # Claude Code only
gmax plugin add opencode       # OpenCode only
gmax plugin add codex          # Codex only
gmax plugin add droid          # Factory Droid only
gmax plugin remove claude      # Remove specific plugin
```

After upgrading with `npm install -g grepmax@latest`, run `gmax plugin update` (or `gmax plugin update <client>`) to refresh integrations. Package installation does not modify your agent configuration; its postinstall script only prints this reminder.

Claude updates preserve the existing marketplace source, installation scope and
disabled preferences. The Claude CLI selects the active account/configuration;
plugin cache operations honor `CLAUDE_CONFIG_DIR` (default `~/.claude`). Codex
instructions follow `CODEX_HOME` (default `~/.codex`), and matching STDIO
registrations retain their options. A different launch configuration is reported
instead of overwritten. Reconnect existing sessions as needed to consume updates.

### How it works per client

- **Claude Code:** The plugin starts the gmax MCP server with the core tool profile (`semantic_search` first), so search is in the agent's tool list when `gmax` is on PATH. Startup, cwd-change and subagent hooks report current-repo setup. In an indexed repo they tell the agent to use gmax for where/how questions. In a repo gmax has not indexed, the main session asks you once whether to index it: a yes runs `gmax add`, a no runs `gmax decline` and later sessions stop asking. Nothing is indexed without your yes. See [House rules](#house-rules) for stricter session text.
- **OpenCode:** Tool shim with dynamic SKILL + session plugin for daemon startup. Model calls gmax tool directly.
- **Codex:** MCP server registration + AGENTS.md skill instructions.
- **Factory Droid:** Skills + SessionStart/SessionEnd hooks for daemon lifecycle.

### Current-repo status

```bash
gmax status --current --json
gmax status --current --cwd /path/to/repo --json
```

This reads bounded registry metadata and optionally pings an existing daemon;
it does not open the index, index files, start services or load models. The MCP
`repo_status` tool provides the same setup information, including unregistered
repos. Counts are cached and do not establish index freshness.

| Signal                      | What it establishes                                                                  |
| --------------------------- | ------------------------------------------------------------------------------------ |
| `indexState`, `matchedRoot` | Whether this repo is registered/indexed; preserve pending, error and unknown states. |
| `daemon.state`              | Daemon readiness, independently of whether this repo is indexed.                     |
| Client STDIO registration   | How the client is configured to launch Gmax.                                         |
| Actual client tool catalog  | Whether Gmax tools are attached and available to that agent session.                 |

`not_registered` applies to this repo even if another project is indexed or its
daemon is ready. Status does not add a project or search a different one.

### MCP Server

MCP is local-only: the client spawns it and communicates through stdin/stdout pipes. It has no HTTP, SSE, or TCP listener and cannot be reached over the network. The daemon socket is restricted to your user account.

Register a STDIO server with command `gmax` and args `["mcp"]` in your client.
For Codex, the existing installer adds this registration and agent guidance:

```bash
gmax plugin add codex
# Standard registration alone: codex mcp add gmax -- gmax mcp
```

Register on the host/user where the agent executes, with `gmax` available on its
PATH and the correct workspace/configuration home. A GUI and a remote agent may
use different environments. After registration or upgrade, reconnect if needed
and confirm `repo_status` and `semantic_search` in the **actual client catalog**.
A successful direct server listing, hook or CLI hint does not prove attachment;
automatic catalog refresh on cwd changes is not promised.

Select the startup catalog using the registration's environment:
`GMAX_MCP_TOOL_PROFILE=core` exposes exactly `semantic_search`, `repo_status`,
`list_projects`, `list_symbols`, `extract_symbol`, `code_skeleton`,
`trace_calls` and `impact_analysis`. Explicit core is recommended for new or
selected clients. `GMAX_MCP_TOOL_PROFILE=full`, or leaving it unset, preserves
all 28 existing names and arguments. Full adds `peek_symbol`, `find_tests`,
`related_files`, `find_similar`, `build_context`, `summarize_project`,
`diff_changes`, `audit`, `dead`, `get_neighbors`, `find_paths`,
`subgraph_for_files`, `surprising_connections`, `review_risk`, `index_status`,
`recent_changes`, `review_report`, `investigate`, `review_commit` and
`summarize_directory`. The directory summarizer is deliberately disabled;
its full-profile compatibility entry reports that no summaries were generated.

Only exact `core` and `full` are valid. An empty, whitespace or unknown value
prints a stderr diagnostic and exits 2 before registering a client or opening
the transport. The profile is read once per server lifecycle; calls and registry
changes do not expand it. Keep command `gmax` and args `["mcp"]` unchanged. To
migrate a selected registration later, back up its existing environment, change
only this key, and use that client's supported restart/reconnect. Confirm the
eight names in its actual catalog; shipping this option does not activate it in
existing sessions. Restore the prior key/value (or remove the newly added key)
and reconnect to roll back. No automatic refresh or child-session inheritance
is promised. An unregistered current repo is indexed only when the person asks
(`gmax add`) and never silently falls back to another corpus.

`gmax mcp` uses the official MCP SDK v2.3.0 and serves both legacy (2025 handshake) and modern (2026-07-28 discovery and per-request metadata) clients over the same stdio entry. SDK major 2, JSON-RPC 2.0 and the date-versioned MCP protocol are distinct; a catalog listing alone does not establish the actual request protocol. Discovery and catalog listing perform no daemon, model or watcher startup. Index-reading tools acquire watch leases lazily; one timer renews the primary projects actually used, and disconnect closes the SDK connection and its timer.

Clients requesting progress receive operation-stage messages with increasing stage counts and no estimated percentage. Cancelling a daemon read closes that request's IPC connection and prevents subsequent tool operations or fallback work; concurrent requests and the session's watch leases continue. An already-running local native query finishes under its existing deadline before its store closes. Cancellation does not undo completed indexing writes. Optional LLM startup, health and all inference rounds receive the caller signal. Aborting prevents later dispatches and a report append when observed before its synchronous write boundary. Already-started native work drains before its local store closes; this is not a native-quiescence guarantee. An accepted model-start request or server-side inference may continue after the client aborts. Cancellation never kills a shared model server or another client's leases.

`gmax mcp` starts a stdio-based MCP server for clients that support MCP but can't run shell commands (Cursor, Windsurf, custom agents). Search-backed tools use the singleton daemon when available, avoiding a separate embedding worker per MCP session, and use an in-process worker for supported offline/secondary-store access. An unsupported daemon command requires `gmax watch restart`.

`trace_calls`, `dead`, and `index_status` also advertise output schemas and return `structuredContent` with `schemaVersion: 1`, alongside the existing text. `semantic_search` answers in text alone: clients that show `structuredContent` in place of the text would hand the agent a JSON copy larger than the pointer lines. Trace results preserve caller ancestry and legacy edge classifications; unresolved callees have no location. Graph conclusions carry `approximate: true`. Index health includes embedding identity, watcher/reconciliation state, and the last compaction result; unavailable health is null or unobserved. Annotations are explicit and independent of output schemas. Only bounded `repo_status` claims no environmental writes. Watch-capable tools conservatively advertise possible destructive effects because background reconciliation can replace/remove indexed rows; this does not mean source files are deleted. Other helper calls can write query logs; local LLM tools can start an enabled model, and review appends its report. All have a closed local domain. These advisory hints do not change existing startup, logging, watching or model authorization requirements. `review_commit` inference errors (including timeouts and invalid output) fail rather than returning a clean verdict; valid clean/finding result shapes are unchanged. Foreground CLI failures remain nonzero, and background CLI acknowledgement still means queued.

Trace adds `evidenceVersion: 1`, reference evidence, center-selection evidence and coverage summaries. Evidence identifies indexed spellings, source chunks and candidate targets; `bindingResolved: false` and a null callsite preserve what the index cannot establish. Legacy `EXTRACTED`/`INFERRED` and `free`/`member`/`type` labels do not prove a call or target binding. Coverage separates producer limits from display limits, reports unknown totals as null, and treats missing metadata from older daemons as unknown. The existing `omittedCallees`/`omittedImporters` fields count display omissions only. Public evidence spans are one-based. CLI `trace --agent` keeps its data rows and appends a reserved `# evidence` summary line; parsers should skip that comment line.

Trace, neighbor and path traversals enforce request-local work budgets during consumption. Trace/neighbors admit at most 500 visited nodes; paths retain their 1,000-node ceiling. Pending queues, retained node occurrences and expansions have separate ceilings, alongside 10,000 examined edges, 20,000 copied symbol items, 10,000 fetched rows, 1,500 queries and a shared 15-second deadline. Existing smaller per-query windows still apply. Trace exposes optional `coverage.work`; neighbor/path daemon responses include `work`, and text output reports exhausted, hop-limited, budget-limited or target-found outcomes. A limited or legacy-unknown empty result does not prove absence. Counts cover admitted traversal work, including rejected fetched rows; they do not bound native scan bytes, row width or event-loop scheduling latency. File-subgraph aggregation and other graph tools retain their existing contracts.

| Tool                     | Description                                                                                                                          |
| ------------------------ | ------------------------------------------------------------------------------------------------------------------------------------ |
| `repo_status`            | Bounded current-repo registration/index state and optional daemon ping; no indexing or startup.                                      |
| `semantic_search`        | Search by meaning. Pointer mode matches CLI `--agent` output; `detail=code/full` returns snippets.                                   |
| `code_skeleton`          | File structure with bodies collapsed (~4x fewer tokens).                                                                             |
| `trace_calls`            | Call graph: importers, callers (multi-hop), callees with file:line.                                                                  |
| `extract_symbol`         | Complete function/class body by symbol name.                                                                                         |
| `peek_symbol`            | Compact overview: signature + callers + callees.                                                                                     |
| `dead`                   | Unused-symbol check via call graph. Returns `DEAD`, `PUBLIC EXPORT`, or `LIVE` with caller count.                                    |
| `audit`                  | Graph summary: god nodes, hub files, symbol-derived file dependency cycles, and dead-code candidates.                                |
| `surprising_connections` | Experimental orientation signal: embedding-similar file pairs with no direct indexed static file edge. Requires `experimental:true`. |
| `get_neighbors`          | Graph primitive: symbols reachable from a node along call edges within N hops.                                                       |
| `find_paths`             | Graph primitive: shortest call-graph path between two symbols.                                                                       |
| `subgraph_for_files`     | Graph primitive: local dependency subgraph for a set of files.                                                                       |
| `list_symbols`           | Indexed symbols with role and export status.                                                                                         |
| `list_projects`          | List every indexed project (name, root, status, chunks) to pick a search scope.                                                      |
| `index_status`           | All-project index health; use `repo_status` for lightweight current-repo setup.                                                      |
| `summarize_project`      | Project overview: languages, structure, key symbols, entry points.                                                                   |
| `summarize_directory`    | Compatibility entry; summarization is disabled and generates no summaries.                                                           |
| `related_files`          | Dependencies and dependents by shared symbols.                                                                                       |
| `recent_changes`         | Recently modified indexed files.                                                                                                     |
| `diff_changes`           | Search scoped to git changes.                                                                                                        |
| `find_tests`             | Find tests via reverse call graph.                                                                                                   |
| `impact_analysis`        | Dependents + affected tests for a symbol or file.                                                                                    |
| `find_similar`           | Vector similarity search.                                                                                                            |
| `build_context`          | Token-budgeted topic summary.                                                                                                        |
| `investigate`            | Agentic codebase Q&A using local LLM + gmax tools.                                                                                   |
| `review_commit`          | Review a git commit for bugs, security issues, and breaking changes.                                                                 |
| `review_report`          | Get accumulated code review findings for the current project.                                                                        |
| `review_risk`            | Deterministic risk ranking of symbols a commit touches (blast radius × tests × churn). No LLM.                                       |

## Search Options

```bash
gmax "query" [options]
```

| Flag                        | Description                                                                             | Default |
| --------------------------- | --------------------------------------------------------------------------------------- | ------- |
| `--agent`                   | Compact one-line output for AI agents; the default when stdout is not a terminal and no other view option is given. | `false` |
| `-m <n>`                    | Max results.                                                                            | `5`     |
| `--per-file <n>`            | Max matches per file.                                                                   | `3`     |
| `--role <role>`             | Filter: `ORCHESTRATION`, `DEFINITION`, `IMPLEMENTATION`.                                | —       |
| `--lang <ext>`              | Filter by extension (e.g. `ts`, `py`).                                                  | —       |
| `--file <name>`             | Filter by filename.                                                                     | —       |
| `--exclude <prefix>`        | Exclude path prefix.                                                                    | —       |
| `--symbol`                  | Append call graph after results.                                                        | `false` |
| `--imports`                 | Prepend file imports per result.                                                        | `false` |
| `--name <regex>`            | Filter by symbol name.                                                                  | —       |
| `--in <subpath>`            | Restrict to a sub-path of the project (repeatable).                                     | —       |
| `--seed-file <path>`        | Bias results toward files in your working context (repeatable).                         | —       |
| `--seed-symbol <name>`      | Bias results toward an identifier you're working with (repeatable).                     | —       |
| `--skeleton`                | Show file skeletons for top matches.                                                    | `false` |
| `--context-for-llm`         | Full function bodies + imports per result.                                              | `false` |
| `--budget <tokens>`         | Cap output tokens (for `--context-for-llm`).                                            | `8000`  |
| `--explain`                 | Show scoring breakdown per result.                                                      | `false` |
| `--scores`                  | Show relevance scores.                                                                  | `false` |
| `--compact`                 | Compact hits view (paths + line ranges + role/preview).                                 | `false` |
| `--plain`                   | Disable ANSI colors and use simpler formatting.                                         | `false` |
| `-c, --content`             | Show full chunk content instead of snippets.                                            | `false` |
| `-C <n>`                    | Context lines before/after.                                                             | `0`     |
| `-s, --sync`                | Sync local files to the store before searching.                                         | `false` |
| `--root <dir>`              | Search a different project.                                                             | cwd     |
| `--all-projects`            | Search every indexed project; results grouped by project.                               | `false` |
| `--projects <list>`         | Search only these projects (comma-separated names).                                     | —       |
| `--exclude-projects <list>` | With `--all-projects`, skip these projects.                                             | —       |
| `--min-score <n>`           | Minimum score relative to this query’s top match, not an absolute confidence threshold. | `0`     |

v0.26.50 carries an explicit `--per-file` value into retrieval as well as formatting. Values must be positive safe integers. Omitted requests retain the searcher's configured `GMAX_MAX_PER_FILE` cap or three; larger explicit values still respect `-m` and the existing candidate/rerank bounds. Explicit overrides require a daemon advertising `capabilities.perFileSearch: 1`; older live daemons are refused with an update/restart hint, without opening a fallback reader. An incompatible optional local HTTP fast path is skipped. v0.26.49 and older releases do not support this retrieval override.

## Experimental Orientation

`gmax surprises --experimental` finds file pairs that are semantically similar but not already connected by the indexed static graph. Use it for architecture orientation, duplicate-logic sweeps, and cross-package drift checks, not as proof that two files are unrelated.

```bash
gmax surprises --experimental --agent
gmax surprises --experimental --in packages/app/src --dir-depth 4 --agent
gmax surprises --experimental --exclude generated --top 10
```

The CLI and MCP output include score, max similarity, pair count, representative symbols, directory buckets, top similarities, applied penalties, and `gmax skeleton` follow-up hints. On large monorepos, prefer `--in`/`--exclude`; the default scan is capped at 50,000 rows and user-provided `--max-rows` is capped at 100,000. If a narrow `--in` scope returns no findings, increase `--dir-depth` so subdirectories are compared inside the scope.

Surprises excludes generated code, bindings, fixtures and GraphQL schema/operation output by default. Use CLI `--include-generated` or MCP `include_generated: true` to include these families; `--include-tests` / `include_tests` controls test files separately.

### Analysis coverage and compact output

Project overviews disclose when their language, directory, role and symbol breakdowns cover the first 200,000 chunks. CLI and MCP output label sampled chunk/file counts and show the full project chunk inventory separately. Inventory counting streams only paths in small batches with an execution deadline.

Architecture audits omit unresolved same-name definitions from rankings, cycles and dead-code claims, and report the number omitted. Compact CLI audit and MCP cycle rows retain total file/edge counts and show up to eight complete paths within 1,000 characters, with an explicit omitted-file count.

CLI `gmax skeleton --agent` and MCP `code_skeleton` text show at most 120 lines / 6,000 characters per file and report omitted lines and characters. CLI human output and JSON structure remain complete.

## Existing-index document search

`gmax mcp --existing-index-only` exposes a separate read-only stdio MCP contract
for Markdown document coverage and semantic pointers. It uses an existing daemon,
index and already-warm compatible query worker. It cannot start a daemon, watch a
project, initialize a model, fall back to another backend or mutate the index.
Cold, busy or unavailable resources return an explicit unavailable state.

Document query admission follows the configured host guard policy. On macOS,
default `strict` requires fresh aggregate resource admission; explicit
`critical-only` checks OS/kernel critical pressure without an aggregate scan or
ledger access. Warning or unavailable measurements stay diagnostic in that mode.
Both policies preserve containment checks. Up to four document queries can wait
FIFO for an already-warm compatible worker for up to two seconds, taking a turn
between indexing files. After four consecutive document queries, waiting ordinary
work gets a turn. Saturation or wait expiry returns `busy`; cold workers still
refuse. This wait cannot start, replace or scale workers, and it never interrupts
an in-flight file. Admission/readiness are checked again before dispatch, and the
overall ten-second deadline includes waiting. Readiness means a request can be
admitted, including this bounded wait. Long indexing files can still return `busy`.

Results contain canonical paths and one-based source ranges, without cached source
bodies. The first slice uses dense retrieval with explicit path scope and bounded
deadlines. Consumers must reread and authorize current source before using a
pointer. See [the document-search contract](DOCUMENT-SEARCH.md) for tool schemas,
limits, hash provenance and isolated qualification.

## Background Daemon

Startup never kills other daemons or workers by process name. Upgrades request
shutdown through the current Gmax home's socket and wait up to 90 seconds for exit;
failed shutdown or a still-running predecessor refuses replacement. A live or
unverifiable PID in this home's daemon/drain markers also blocks direct startup.
Registered standalone watchers are not killed automatically: stop their owned
sessions before starting the daemon. Unknown ownership requires explicit recovery;
startup does not guess from a stale heartbeat or PID. Read-only startup leaves
standalone watchers running.

A single daemon watches your projects via native OS file events (FSEvents/inotify). Changes are detected in sub-second and incrementally reindexed. All writes to LanceDB are routed through the daemon via IPC, eliminating lock contention.

Repeated saves to the same file share one pending entry. Ordinary saves become eligible for indexing after two seconds without another save to that path, or ten seconds after its first pending save during continuous editing. These are eligibility delays; active work, retries and resource limits can delay completion. Other ready files and catch-up work continue. Saves during indexing queue one follow-up; unchanged content is skipped and unchanged chunk embeddings are reused where compatible. Work already in flight may still finish or be discarded if the file changes.

Filesystem watching belongs to gmax, in both daemon and standalone watch modes. A desktop monitor may read gmax status and invoke gmax commands, but it is optional. Watching, indexing and search must work with any such app and its helper absent or stopped. Any future shared watcher extraction must be an independent component or package with an interface and lifecycle usable without that app; no app can become a gmax runtime dependency.

The daemon watches only projects that are in use: each Claude Code session (its MCP server and session hooks) holds a lease on its project, and `gmax add` / `gmax index` take a short one. When the last lease ends the project is unwatched; its index stays searchable, and the next session's catch-up scan picks up whatever changed in between. Set `GMAX_WATCH_ALL=1` to watch every registered project instead. To keep one project watched with no session open, pin it: `gmax watch pin [dir]` takes a lease that never expires and survives daemon restarts, and `gmax status` marks the project `pinned`. `gmax watch unpin [dir]`, an `unwatch` for every holder or `gmax remove` drops the pin.

```bash
gmax watch --daemon -b        # Start daemon manually
gmax watch stop               # Stop daemon
gmax watch restart            # Stop it, wait for it to exit, start a fresh one (--json)
gmax watch pin [dir]          # Keep a project watched with no session open
gmax watch unpin [dir]        # Drop the pin
gmax status                   # See all projects + watcher status
```

Human `gmax status` also explains the serving daemon's CPU and worker limits.
For example, a daemon with eight CPUs in its affinity set, a two-CPU quota and
an explicit four-worker setting shows:

```text
Daemon CPU capacity: 2 effective CPUs (affinity: 8; cgroup quota: 2 CPUs)
Configured workers: 4 (explicit: config); automatic default: 2
Background indexing allowance: 1 file across all projects
```

These are the pool's initialization snapshot and configured allowances, not CPU
utilization, running native threads or proof that indexing has stopped. Effective
CPUs combine affinity-aware parallelism with the tightest readable Linux
cgroup-v2 ancestor quota, rounded down with a one-CPU floor. The quota itself is
shown before rounding. Incomplete quota visibility is labeled; unavailable quota
data is not treated as unlimited. Worker counts describe processes: an explicit
environment override is labeled `GMAX_WORKER_THREADS`, a stored override is
labeled `config`, and the default is labeled `automatic`. Explicit overrides
retain their existing behavior. The automatic default is what the existing
resolver would choose from the reported capacity without an override; the
background allowance applies globally across this pool's projects.

`gmax status --json` adds `daemon.cpuConfiguration` with `capacity` (`affinityCpus`,
`quotaCpus`, `quotaStatus`, `effectiveCpus`), `maxWorkers`, `automaticWorkerThreads`
and `backgroundIndexingLimit`. `quotaStatus` is `limited`, `unlimited`, `partial`,
`unavailable` or `not-applicable`; `partial` means some ancestor metadata could
not be read or parsed, and `quotaCpus` retains the tightest readable finite quota,
or null if none was available. `daemon.workerThreadsSetting` carries the serving
daemon's `{value, source}` (`env`, `config`, `default`); the existing numeric
`daemon.workerThreads` remains compatible. The existing `settings.workerThreads`
describes the invoking client's configuration, which may differ from the daemon.
Older daemons may omit the new IPC fields. JSON uses null and human output says
`unavailable` for unreported diagnostics, an uninitialized pool, or no serving
daemon; it never substitutes the client's CPU/configuration for daemon values.
Status does not initialize a pool or refresh CPU limits. After changing service
CPU limits, a deliberate daemon restart is needed to refresh this snapshot.

The status header and configured embedding-model line describe the serving
daemon pool's initialized tier, dimension, mode and model IDs, not the invoking
client's saved configuration. This does not prove that a backend is currently
ready or loaded. Older daemons and uninitialized pools report unavailable.
JSON adds `daemon.embeddingConfiguration` (`generation` and `embedMode`);
existing `settings` continues to describe the client. `settings.storedWorkerThreads`
is the persisted count or null for auto, distinct from the resolved client count.
Human status flags a saved worker setting that differs from the running
generation. A daemon environment override remains authoritative across restart;
the notice does not promise that restarting alone applies the saved value.

Idle projects now explain whether a watch lease was reported, expired, absent,
or unavailable. A reported lease includes its latest expiry; absence means only
that no live lease was reported, not that all background work is stopped.
Queued/active index health takes precedence over an unleased explanation.
JSON adds per-project `watchLease` summaries and an `idleReason` for idle rows.
The daemon's existing live-lease snapshot omits already swept/dead leases, so
their earlier expiry cannot be reconstructed. These displays do not change
leases, watchers, work admission, or start any additional status requests.

Search warnings explain unavailable lexical retrieval and reranking inputs when
those stages actually run. Missing FTS is identified from index availability,
never from zero hits; `gmax repair --fts` only builds a missing index after an
explicit request. Query-embedding or reranking failures identify the failed
stage and point to `gmax config` / `gmax status --json` without starting models or
changing fallback behavior. CLI warnings go to stderr, including agent mode;
successful HTTP search responses may carry an optional `warnings` array.
See [search degradation and recovery](docs/search-degradation.md).

Common non-search daemon failures in `add`, `index`, `remove`, `project`, and
`symbols` retain their reason and suggest a manual next step: status/wait/retry
for busy or starting/closing daemons, and `gmax watch restart` for unsupported
commands. Existing configuration errors already list valid choices or ranges.
Guidance stays on stderr and does not retry or change exit codes or store-access
rules. See [CLI error guidance](docs/cli-error-guidance.md).

Adding or indexing a project can start the daemon automatically. MCP acquires primary-project watch leases lazily when an index-reading tool is used; discovery and catalog listing start no background work. It shuts down after 4 hours of inactivity, and hands off to a fresh daemon after 24 hours or once its memory footprint passes 2.5 GB. File-change batches are processed on up to four worker processes by default, added only when work backs up, with one kept free for searches; full-table compaction and new FTS/ANN index builds are disabled by containment. Existing indexes remain readable. Host safety stops persist across restart and block heavy operations.

`gmax watch status` reports failed files, native watcher recovery or polling, dropped-event counts, and the last complete filesystem reconciliation. FSEvents dropped-event warnings keep the native stream attached and preserve the accompanying events. A reconciliation covers the gap; repeated warnings coalesce into one later scan, with a 30-second scan interval. Recovery stays visible until a complete scan covers the latest gap. Other backend errors still trigger subscription recovery; repeated terminal failures fall back to five-minute polling, where recent edits can lag. Search and MCP responses retain health warnings even after the file queue drains. On macOS, gmax also forwards up to eight existing policy-excluded directories to the native event stream, prioritizing dependency, build and development output. Discovery is bounded; remaining paths retain glob filtering and file-policy checks. Policy edits refresh exclusions, and a policy change during subscription setup is checked before keeping a directory exclusion. Live edit batches can run during reconciliation instead of waiting for the full filesystem walk. Whole-project reindex and removal still quiesce the watcher and drain its work before changing the project. A complete reconciliation means the filesystem scan completed; queued embedding work can still be pending.

Live filesystem edits take priority over background catchup and cleanup. Background batches hold up to 50 paths and run as many files at once as the worker pool's background allowance (effective CPUs minus one, shared across projects). They commit settled files every 10 files or 30 seconds, and yield between files only when a live edit is ready; files already in flight finish first. Catchup and cleanup alternate, and one background file is admitted after three consecutive live batches so cleanup continues during sustained editing. Existing retry backoff and worker limits remain in effect.

`gmax status --json` exposes `projects[].health.queue`; daemon IPC and MCP `index_status` expose the same `indexState.queue`. Counts `live`, `catchup` and `cleanup` cover waiting paths; `activeFiles` covers the selected current batch, including files not yet dispatched. `oldestLiveEditAgeMs` includes both waiting and current-batch live edits until commit, and is null when none remain. Human/agent status, `gmax watch status` and MCP health text show these measures separately. Initial full indexing uses its existing progress counters rather than these watcher queues. Older daemons may omit queue diagnostics.

Temporary embedding backend outages preserve existing indexed rows and retry with backoff from five seconds up to one minute, without exhausting individual files' retry budgets. MLX failures report bounded transport/protocol details in the daemon log. `gmax status --json` includes the most recent resource snapshot when a recycle threshold has been reached; these counters help investigate memory growth, whose cause requires measurement over time.

## Running under the Claude Code sandbox

Claude Code's Bash sandbox (the default on macOS) allows writes only under the working directory,
the added directories, and the session temp dir, and blocks every Unix socket unless it is listed.
Child processes inherit the profile, so a gmax command run from an agent shell inherits it too —
and gmax needs both kinds of access. A read command either asks the daemon over
`~/.gmax/daemon.sock`, or, with no daemon running, opens the shared store itself; opening the store
takes a lease, which means a `mkdir` under `~/.gmax`. A "read" is a writer as far as the filesystem
is concerned.

Two settings keys cover it (`~/.claude/settings.json`, or the project's `.claude/settings.json`):

```json
"sandbox": {
  "network": { "allowUnixSockets": ["~/.gmax/daemon.sock"] },
  "filesystem": { "allowWrite": ["~/.gmax"] }
}
```

| Key                                | What it unlocks                                                                                                                     |
| ---------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| `sandbox.network.allowUnixSockets` | Every read command — search, `test`, `impact`, `trace`, `peek`, `status` — via the daemon. This is the one that matters day to day. |
| `sandbox.filesystem.allowWrite`    | The in-process fallback, used only when no daemon is running (autostart disabled, CI). With a daemon up, nothing needs it.          |

Without them gmax refuses rather than failing with a bare `EPERM`, exits `2`, and prints the key to add:

```
gmax: cannot reach the daemon socket from this sandbox. Add to Claude Code settings: "sandbox": {"network": {"allowUnixSockets": ["~/.gmax/daemon.sock"]}}
gmax: cannot open the store from this sandbox. Add to Claude Code settings: "sandbox": {"filesystem": {"allowWrite": ["~/.gmax"]}}
```

`gmax doctor` reports the same thing ahead of time as `WARN  Claude Code sandbox` whenever your
settings enable the sandbox without allowing the socket or the store directory. It never edits
Claude Code settings, `--fix` included — they are not gmax's files to write.

On Linux the per-socket list does not exist; the only option is
`"network": { "allowAllUnixSockets": true }`. See
[`docs/known-limitations.md`](docs/known-limitations.md).

## Local LLM (optional)

gmax can use a local LLM (via llama-server) for agentic codebase investigation. This is entirely opt-in and disabled by default — gmax works fine without it.

> **Memory footprint.** `gmax llm start`, `investigate`, and `review` can load a multi-GB
> GGUF model (typical coding models run 16–21 GB). On a memory-constrained machine that can stall
> or hang the host. Start it deliberately, not as a reflex — and if you run coding agents against
> this repo, they should be told not to invoke these on their own initiative. The bundled skill
> already carries that instruction.
>
> Everything else in gmax — search, `trace`, `impact`, `context`, `--context-for-llm` — uses
> local embeddings and the index without a generative LLM.

```bash
gmax llm on                   # Enable LLM features (persists to config)
gmax llm start                # Start llama-server (auto-starts daemon too)
gmax llm status               # Check server status
gmax llm stop                 # Stop llama-server
gmax llm off                  # Disable LLM + stop server
```

### Investigate

Ask questions about your codebase — the LLM autonomously uses gmax tools (search, trace, peek, impact, related) to gather evidence and synthesize an answer.

```bash
gmax investigate "how does authentication work?"
gmax investigate "what would break if I changed VectorDB?" -v
gmax investigate "where are API routes defined?" --root ~/project
```

### Review

Automatic code review on git commits. Extracts the diff, gathers codebase context (callers, dependents, related files), and prompts the LLM for structured findings.

```bash
gmax review                           # Review HEAD
gmax review --commit abc1234          # Review specific commit
gmax review --commit HEAD~3 -v        # Verbose — shows context gathering + LLM progress
gmax review report                    # Show accumulated findings
gmax review report --json             # Raw JSON output
gmax review clear                     # Clear report
```

#### Post-commit hook

Install a git hook that automatically reviews every commit in the background via the daemon:

```bash
gmax review install                   # Install in current repo
gmax review install ~/other-repo      # Install in another repo
```

The hook sends an IPC message to the daemon and returns instantly — it never blocks `git commit`. Findings accumulate in the report.

### LLM Configuration

Set `GMAX_LLM_MODEL` to a GGUF file on your machine before starting; the built-in fallback path is machine-specific and may not exist. The server accepts loopback addresses only.

To use a chat server that already runs on another machine you own (Ollama, llama-server, any OpenAI-style `/v1` API), set `GMAX_LLM_URL` to its base and `GMAX_LLM_MODEL` to the model name it lists, for example `GMAX_LLM_URL=http://studio.example.ts.net:11434/v1 GMAX_LLM_MODEL=gemma4:26b`. gmax then never starts, stops or adopts a local `llama-server`: `review` and `investigate` send their requests there, `gmax llm status` reports the server as remote with whether `/models` answers, `gmax llm start` checks it, and `gmax llm stop` has nothing local to stop. Set it where the command runs, and in the daemon's environment for background reviews; a bad value there turns chat off with its error and leaves search and indexing running. The URL is `http://` or `https://` (Tailscale Serve, for one) on a private network: loopback, 10/8, 172.16/12, 192.168/16, the tailnet's 100.64/10 or a `*.ts.net` name, IPv6 ULA (fc00::/7) or link-local (fe80::/10). Any other name is resolved, and every address it resolves to must be private. It takes no API key. Embedding is not affected.

| Variable                | Description                                          | Default                   |
| ----------------------- | ---------------------------------------------------- | ------------------------- |
| `GMAX_LLM_URL`          | Base of a chat server on a private network           | Unset (local server)      |
| `GMAX_LLM_MODEL`        | Path to GGUF model file, or the model name with `GMAX_LLM_URL` | Machine-specific fallback |
| `GMAX_LLM_HOST`         | Loopback address (`localhost` maps to IPv4 loopback) | `127.0.0.1`               |
| `GMAX_LLM_BINARY`       | llama-server binary                                  | `llama-server`            |
| `GMAX_LLM_PORT`         | Server port                                          | `8079`                    |
| `GMAX_LLM_IDLE_TIMEOUT` | Minutes before auto-stop                             | `30`                      |

### Summary compatibility commands

The summarizer is decommissioned. `gmax summarize` and MCP `summarize_directory` remain compatibility entries backed by a no-op; they do not generate summaries. `GMAX_SUMMARIZER` does not enable them. Investigation and review use the separate optional LLM described above.

## Architecture

Default shared data lives in `~/.gmax/`; configured secondary stores retain their own project indexes:

- `lancedb/` — LanceDB vector store (centralized, all projects)
- `cache/meta.lmdb` — file metadata cache (hashes, mtimes)
- `cache/watchers.lmdb` — watcher/daemon registry (LMDB, crash-safe)
- `daemon.sock` — Unix domain socket for daemon IPC
- `daemon.pid` — PID file for daemon dedup
- `logs/` — daemon and server logs (5MB rotation)
- `config.json` — global config (model tier, embed mode)
- `models/` — ONNX embedding models
- `hf/` — pinned Hugging Face cache for MLX embedding models
- `watch-leases.json` — active session/CLI watch leases
- `grammars/` — Tree-sitter grammars
- `projects.json` — registry of indexed directories

**Pipeline:** Walk (gitignore-aware) → Chunk (Tree-sitter) → Embed (384-dim Granite via ONNX/MLX) → Store (LanceDB + LMDB) → Search (vector + FTS + RRF fusion + ColBERT rerank)

**Supported Languages:**

- _Structure-aware_ (Tree-sitter chunking + call graph): TypeScript, JavaScript/JSX, Python, Go, Rust, Java, C#, C++, C, Ruby, PHP, Swift, Kotlin, Scala, Lua, Bash, JSON.
- _Text-indexed_ (semantic search only, no call graph): Markdown, YAML, CSS, HTML, SQL, TOML, XML, and other common formats.

## Configuration

```json
// ~/.gmax/config.json
{
  "modelTier": "small",
  "vectorDim": 384,
  "embedMode": "gpu"
}
```

### Model Tier

gmax embeds with IBM's Granite r2 code-embedding models. Two tiers are available:

| Tier              | Model                                | Dim | Params |
| ----------------- | ------------------------------------ | --- | ------ |
| `small` (default) | `granite-embedding-small-english-r2` | 384 | 47M    |
| `standard`        | `granite-embedding-english-r2`       | 768 | 149M   |

**384d remains the default.** In the recorded 97-case model-tier comparison
on gmax's own repo, the larger 768d model scored **~10 points
_worse_ on Recall@10** than 384d, consistently on both the MLX GPU and ONNX CPU
embedding paths, with and without ColBERT rerank:

| Model             | Recall@10 | Reported MRR |
| ----------------- | --------- | ------------ |
| `small` / 384d    | **0.72**  | **0.51**     |
| `standard` / 768d | 0.62      | 0.44         |

<sub>Historical gmax-repo comparison: 97 cases, MLX GPU, rerank off. CPU/q4 and rerank-on comparisons showed a similar gap. These figures are not a current-release benchmark; see the evaluation caveats below.</sub>

The larger tier performed worse on that fixture and doubles dense-vector width; compute and memory costs depend on the backend.
Unless you have a measured reason to switch (e.g. a recall complaint on a very
large repo — benchmark it first), stay on 384d.

The model tier is part of the persisted embedding generation. You can change the desired
configuration, but existing indexes remain on their built generation until you explicitly run the
guarded whole-corpus rebuild:

```bash
gmax config --model-tier standard   # changes desired configuration only
gmax config                         # shows configured vs built identity
gmax status                         # reports current / legacy / stale / unbuilt per project
gmax repair --rebuild               # guarded whole-corpus rebuild through the daemon
gmax repair --fts                   # build a missing full-text index once (after a rebuild)
```

`legacy` means the existing index is compatible but its exact model fingerprint was inferred from
the previous registry shape. Run `gmax index` in that project to persist exact identity; no reset or
re-embedding is required when the cached files are unchanged.

Cache metadata migrations are lazy and do not require a reset. Catchup stamps compatible legacy
entries in place, hashes Markdown and MDX by exact bytes, and reprocesses only legacy Markdown or
paths whose declared vector state disagrees with LanceDB. Files that intentionally produce no
vectors remain valid cached entries.

A model change cannot be applied by a per-project `gmax index --reset`, even when vector widths
match: one query embedding cannot safely search rows from another embedding space. Stale-generation
search and sync fail before mutation, preserving the existing index. Run `gmax repair --rebuild` to
replace the whole corpus, or restore the prior model tier as the non-destructive alternative.

### Ignoring Files

gmax respects `.gitignore` and `.gmaxignore`:

```gitignore
# .gmaxignore
docs/generated/
*.test.ts
fixtures/
```

### House rules

`gmax config --house-rules on` sets `"houseRules": true` in `~/.gmax/config.json`
(or `$GMAX_HOME/config.json`). Agent session text then uses the stricter wording:
indexing needs separate authorization, discovery never starts services or loads
models, other registered projects never stand in for the current one, and hooks
claim no MCP attachment. The default is off. `gmax config --house-rules off`
turns it off.

### Declined projects

When you tell the agent not to index a repo, it runs `gmax decline`, which adds
the repo root to `declined.json` in the gmax home. Later sessions in that repo
stop asking. `gmax add` in that repo indexes it and removes the entry.

A Claude Code session with no person at it is told not to index instead of being
asked to put the question: the hooks read `CLAUDE_CODE_ENTRYPOINT`, and `sdk-cli`
(the CLI run with `-p` or no terminal) means no person. Any other value, the
Agent SDK's included, or none, keeps the question.

### Environment Variables

| Variable                       | Description                                                                                                                               | Default                                 |
| ------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------- |
| `GMAX_EMBED_MODE`              | Force `cpu` or `gpu`                                                                                                                      | Auto-detect                             |
| `GMAX_WORKER_THREADS`          | Worker processes for embedding; overrides `gmax config --worker-threads`                                                                  | `min(cores, 4, max(2, floor(cores/2)))` |
| `GMAX_RESOURCE_BUDGET_MB`      | macOS aggregate admission budget across clients, stores, workers and models; accepts 256–6144 MiB                                         | `6144`                                  |
| `GMAX_WORKER_RSS_RECYCLE_MB`   | Recycle workers that remain above this RSS; `0` disables the check                                                                        | `1536`                                  |
| `GMAX_DEBUG`                   | Debug logging                                                                                                                             | Off                                     |
| `GMAX_RERANK`                  | Force ColBERT rerank (`1`); concentrated candidates can also enable it automatically ([why](docs/known-limitations.md))                   | Off                                     |
| `GMAX_ARCHIVE_PENALTY`         | Score factor for docs under an `archive` or `archived` folder; `1` turns it off, `--history` waives it ([why](docs/known-limitations.md)) | `0.5`                                   |
| `GMAX_CONCENTRATION_THRESHOLD` | Top-ten candidate share in one file that enables ColBERT; set above `1` for a true rerank-off baseline                                    | `0.7`                                   |
| `GMAX_ANN`                     | Experimental IVF_FLAT vector index (`1`); leave off unless validating recall on your corpus                                               | Off                                     |

## Troubleshooting

```bash
gmax doctor                   # Check health
gmax doctor --fix             # Repair checks; full-table maintenance is disabled
gmax doctor --agent           # Machine-readable health output
gmax index                    # Reindex (auto-detects and repairs cache/vector mismatches)
gmax index --reset            # Full reindex from scratch
gmax watch restart            # Restart daemon
```

`gmax doctor` reports ANN index state. `ANN: vector index not built` is normal with the default exact-search configuration.

`gmax doctor` and `gmax status` report persistent safety stops and daemon startup quarantine. `doctor` exits with code 2 when startup is blocked; `status --json` includes `daemon.startupBlockedReason`. Installing an update preserves these stops. macOS kernel-zone probes use `zprint -L` to omit the wired-memory report and kernel symbolication while retaining the same zone counters and pressure thresholds.

When heavy work is paused, the daemon keeps metadata, bounded symbol/file lookups, stored skeletons by exact file path, and keyword search available. Search uses the existing FTS index and excludes unindexed rows, loads no embedding model, returns at most 20 results, and reports keyword-only scores and retained-index freshness. CLI agent output preserves the keyword-only warning, and daemon reads skip client-side model setup. Native queries have a two-second deadline and run one at a time with 48 MiB of combined Lance cache capacity. Indexing, watchers, vector/graph scans, and model launches remain paused. Missing FTS indexes return an error; paused search never rebuilds an index or falls back to a corpus scan.

To serve bounded reads under an existing startup quarantine, run `gmax watch --daemon --read-only -b`. This preserves the safety markers. When a daemon is running but too busy to answer, the command sends it the pause with up to 30 seconds to accept and never starts a second daemon; it exits 1 if the pause is not accepted. `status --json` reports `daemon.service.mode` and its reason; `doctor` reports paused availability and skips native corpus diagnostics. Pausing is sticky for that daemon process. Full service requires a deliberate restart after host recovery and quarantine review. Known critical OS or kernel pressure still stops even the read-only service.

On Linux the daemon can run as a systemd service, so the unit's CPU and memory limits cover it and its workers: `ExecStart` runs `node …/dist/bin.js watch --daemon` directly, with `Restart=on-failure` and `Environment=GMAX_DAEMON_IDLE_TIMEOUT_MS=0`. A daemon that is its unit's main process leaves restarts to the unit. Its 24-hour or memory recycle exits with status 75 instead of spawning a successor, and `gmax watch restart` and a version-mismatch `gmax watch --daemon -b` refuse and print the `systemctl` restart command, since a daemon started from the CLI would run outside the unit's limits. `gmax watch stop` still stops it; start it again through `systemctl`.

**Service-aware startup (0.26.99+):** startup recognizes `gmax.service`
in `$XDG_CONFIG_HOME/systemd/user` (default
`~/.config/systemd/user`) for the default `~/.gmax` home. Hooks already delegate
to the background CLI launcher; that path and implicit CLI/MCP startup use
`systemctl --user start` and return the unit's MainPID. A masked, ambiguous,
unreadable or failed service is reported without starting a detached daemon or
per-project watcher. Existing quarantine and Gemma-profile gates run first.
Secondary stores keep their own routing. A read-only launch with no live daemon
refuses to start a normal unit; the host operator must configure the service for
read-only operation first. Upgrade the installed package to use this routing;
publication alone does not change a running daemon.

Full-table compaction and new FTS/ANN index builds are disabled in the containment release, including forced maintenance and doctor repair. Existing indexes remain readable; missing lexical indexes fall back to available retrieval. Do not repeatedly force repair, use future cutoffs or manually remove index fragments.

`gmax fts-refresh --table /path/to/lancedb/chunks.lance` reads the durable FTS receipt. `--check --expected-version N` checks native coverage and input admission; `--run --expected-version N` appends one fragment-bounded FTS delta after all store owners close. The result reports total `unindexedRows`, selected `batchRows`/`selectedFragments` and `remainingRows`; a completed batch may leave a backlog. Inspect the fresh head before explicitly selecting another run. Stored tokenizer settings and existing index segments are preserved; a single oversized fragment is refused. Missing, incomplete, unsupported or inconsistent physical tokenizer metadata is refused before writes; legacy token-file layouts are not supported. Physical metadata files are capped at 1 MiB each and parameter JSON at 64 KiB per segment. This Linux-only command admits at most 100,000 physical input rows and 64 MiB of live content, with a 120-second deadline, 90-second CPU limit, two-CPU affinity, 2 GiB address-space cap and sampled 1 GiB helper RSS guard. It requires 8 GiB available host memory and disk headroom for 512 MiB sampled growth plus 1 GiB margin. Sampled guards can overshoot and are not a native cumulative-write cap. The command preserves quarantine, refuses configured native automatic cleanup and never stops services, compacts data or prunes versions. Interrupted writes require inspection and the exact `--acknowledge-uncertain` attempt ID before retry; no automatic retry runs. Corpus-statistic updates can change BM25 scores. See `--help` for the command contract.

The package includes a separate Python prune-only helper pinned to Lance 13, plus an exclusively leased Node wrapper. Runtime preparation uses `uv >=0.12.18`, an existing Python interpreter and locked wheels; it does not download Python, build from source, load an embedding model or run during installation. The helper currently supports macOS and Linux. The daemon runs independent prune-only retention: at most 128 old versions per pass, keeping current, tagged and two-minute recent versions. It retries backlog every minute and checks settled history every five minutes; status polling and watched edits do not prevent cleanup. Runtime setup happens before writer suspension. Bulk project indexing defers retention without stopping watchers or closing reads, with a one-minute retry. Reads also remain available while watcher work quiesces; admission closes briefly to drain old native readers before pruning starts. Older readers and external store owners are drained under an exclusive lease; new read-only queries may use the protected current version while history is deleted. Writers resume and watchers reconcile edits after the pass. Full-table compaction admission never gates this reclamation. Normal configured host policy applies; explicit offline recovery retains its separate admission.

`gmax recover --table /path/to/lancedb/chunks.lance --json` reads the durable recovery receipt without starting a daemon or preparing Python. `--check` samples admission without pruning. `--prune --version <current-version> --cutoff <absolute-ISO-timestamp>` explicitly requests one offline prune. A prior uncertain attempt requires `--acknowledge-uncertain <attempt-id>` after inspection. Recovery never creates/clears quarantine, stops other owners, retries automatically or enables rewriting.

Production recovery currently requires macOS, a persistent `autostart-disabled` file in the selected store home, and closed store owners. Recovery uses the shared aggregate resource budget and requires measured OS pressure and healthy kernel pressure. The configured `critical-only` policy permits a known OS memory warning while retaining aggregate accounting; the default `strict` policy pauses on warnings. Immediately free RAM is measured for diagnostics but has no fixed minimum: macOS can reclaim cached memory, so a low free-page count alone must not prevent cleanup. The helper reserves 512 MiB of admission capacity; this is not an OS-enforced footprint cap. Recovery samples have an eight-second total ceiling, including a five-second kernel probe allowance, three-second command allowance and three-second footprint allowance, with fresh sampling at deletion admission and five-second heartbeat scheduling. Unknown, stale, critical, kernel-warning or over-budget measurements refuse/interrupt recovery. A prune has a ten-minute wall-time ceiling so rate-limited deletion of thousands of manifests can finish; the 90-second CPU limit and guarded heartbeat remain. Pruning needs at least 1 MiB of measured metadata disk headroom, not full-table rewrite space. Initial wheel setup requires 512 MiB; an existing environment is checked against the lock offline without that download-space requirement.

The child waits for launch and deletion admission tokens, with verified helper PID/start identity recorded as the primary exclusive owner. Existing readers retain exclusion if the parent dies while the helper is alive. Current/tagged/post-cutoff metadata is verified after pruning; recovery refuses more than 256 protected versions before deletion to bound verification. Explicit recovery requires verification and acknowledgement of interrupted attempts. Automatic retention may make a fresh exclusively owned prune-only pass after interruption; it re-verifies retained state and links the prior uncertain attempt without claiming that attempt succeeded. Linux/APFS fixtures exercise native retention and interruption; supported production host admission is tested separately and still runs freshly for each operation.

If a short-lived client child exits during memory sampling, confirmed dead processes can leave the sample while all surviving processes retain measured footprints. An uncertain exit, new process or changed identity requires a complete fresh measurement; a recovery sample may do that once within the original deadline while retaining any observed OS warning for the final policy check. Normal service requires normal pressure for this retry. It never accepts an unmeasured live process. Continued changes, unavailable measurements and critical pressure still refuse admission; warning admission follows the recovery policy above.

For an operator-coordinated recovery window:

1. Check live host pressure and service availability first. Keep development online when recovery admission is already known to refuse. Preserve the configured normal-service policy and any pre-existing safety markers.
2. Once admission is plausible, create a private, durable task-owned autostart marker and gracefully close the identified daemon and its managed children. Verify shared store owners have drained. `--check` samples resource admission; it does not drain owners or acquire the exclusive prune lease.
3. Take a fresh bounded version/tag inventory after draining, with a shared lease and small native Session caches. Close that reader before pruning. Choose an explicit real-clock cutoff and verify the union of current, tagged and post-cutoff versions fits the 256-version verification bound. A snapshot from before resumed indexing is unsuitable; never silently move the cutoff to fit the bound.
4. Run one `recover --prune` with that current version and cutoff. Both `--store <value> recover` and `--store=<value> recover` preserve recovery's table-version option; the explicit `--table` selects the recovery store. Require a verified result and completed receipt before claiming recovery. Record signed table allocated-byte recovery separately from global filesystem free-space change.
5. Wait for the recovery child and helper to close before lifting exclusion. Clear only the unchanged marker created by this operation, then restore normal service and verify search/watcher health and unchanged configuration. If ownership or the marker changed, preserve containment and inspect it. An uncertain receipt requires retained-state inspection and explicit acknowledgement before another attempt; never automatically retry.

Explicit helper calls persist a private `.gmax-prune-state.json` receipt outside the table before deletion. Cancellation, invalid results, lost ownership and abandoned running receipts remain uncertain; a verified explicit retry records the prior uncertain attempt. Successful receipts include before/after file lengths, allocated bytes and filesystem free space. These measurements do not imply zero retained copies or a macOS physical-footprint cap. Current, tagged and post-cutoff versions are protected; unverified files are retained. Full-table rewriting remains disabled regardless of receipt state.

`~/.gmax/logs/daemon.log` records containment skips and retained historical compaction outcomes, including duration, logical size, disk size before/after, free space, and bytes reclaimed. `gmax status --json` exposes historical compaction under `daemon.compaction` and independent retention under `daemon.versionCleanup`; their `at` timestamps identify when each was recorded. Retention reports versions removed, eligible backlog, allocated bytes before/after and signed net reclamation, with `rewritten: false`. Five-minute resource snapshots track footprint, RSS, heap, external/ArrayBuffer memory, Lance cache, workers and pending work for memory investigations. Reading status uses retained snapshots and does not scan the index directory. Logs rotate to `daemon.log.prev`.

`gmax doctor --fix` refuses work under quarantine. With a current daemon it requests prune-only version cleanup; it does not enable full-table rewriting. Without a daemon, the historical full-table optimizer remains disabled. It exits nonzero when a requested optimization did not complete or an older daemon could not verify its outcome. A busy or failed daemon is never retried as a second writer in the CLI process.

### Known issues

For detection and recovery guidance, check
[`docs/known-limitations.md`](docs/known-limitations.md) — it covers what each case means and
whether you need to act.

| You see                                                     | What it means                                                                                                                                                                                                                                                           |
| ----------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `Optimize panicked ... inverted/builder.rs`                 | The historical FTS merge defect is fixed in the shipped LanceDB 0.39.0 runtime. If it recurs on a current release, preserve the version and logs and report a regression; the rebuild guard remains a recovery tripwire.                                                |
| `disabling auto-rebuild until an optimize succeeds`         | Recovery remains paused under containment. Preserve diagnostics; use existing indexes or vector retrieval rather than forcing optimize.                                                                                                                                 |
| `ANN: vector index not built`                               | Normal — exact search is the default.                                                                                                                                                                                                                                   |
| `cannot reach the daemon socket from this sandbox` (exit 2) | The shell is sandboxed. Add the two keys in [Running under the Claude Code sandbox](#running-under-the-claude-code-sandbox); `gmax doctor` warns about the same gap.                                                                                                    |
| `npm audit` reports advisories on install                   | Record the installed version and dependency path and report new findings. JavaScript consumer audits do not cover the Python embedding environment; maintainers also audit its locked registry dependencies with `pnpm run audit:python` (Python 3.11+; no model load). |

## Contributing

See [CLAUDE.md](CLAUDE.md) for development setup, commands, and architecture details.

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
allows one immediate same-sample re-read within50ms. Only fresh complete metrics
or confirmed departure are accepted. Persistent absence, malformed values and
unreadable in-scope processes still stop the job; missing RSS is never zeroed.
The immutable first failure includes process/field details for metric errors,
separate from cleanup and final observations.

### Benchmarks

Two retrieval evaluation harnesses emit JSON via `:json` variants. Additional token and experimental-orientation harnesses are available as `bench:tokens` and `bench:surprises`.

```bash
pnpm bench:recall          # 97-case internal eval against gmax's own repo
pnpm bench:recall:json
pnpm bench:oss             # P1 definition-lookup across express, lodash, platform (sverklo-bench fixtures)
pnpm bench:oss:json
GMAX_EVAL_RERANK=1 pnpm bench:oss   # toggle ColBERT rerank
```

The OSS harness expects indexed express, lodash and platform fixtures at the paths defined in [src/eval-oss.ts](src/eval-oss.ts). The historical comparison in [known limitations](docs/known-limitations.md#colbert-rerank-is-opt-in-shape-sensitive-helps-monolithic-files-hurts-modular-repos) combines these with the internal fixture: four datasets / 131 cases. It is not a current release acceptance run.

Both retrieval harnesses request 20 results for diagnostics, but `mrrAt10` and Recall@10 credit only ranks 1–10. Later matches retain their actual ranks and count as found/hits, with zero reciprocal-rank credit. This cutoff correction shipped in v0.26.49; historical MRR figures recorded before the correction may include ranks 11–20 and require a new run or rescoring before comparison. Also set `GMAX_CONCENTRATION_THRESHOLD=2` for a true rerank-off comparison: `GMAX_EVAL_RERANK=0` alone does not disable automatic concentration gating. Freeze fixtures and record source, embedding/index identity and ranking configuration before drawing conclusions.

`pnpm bench:recall` also drives the model-tier comparison behind the 384d default — see [Model Tier](#model-tier) for why the larger 768d model is _not_ the default.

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

In a source checkout, [scripts/eval-documents.cjs](scripts/eval-documents.cjs) measures the released [document MCP contract](DOCUMENT-SEARCH.md) through an explicit installed entry point. It uses only Node built-ins and sequential `document_search_status` / `semantic_search` calls. It performs no model warmup, daemon startup, indexing, refusal retries or fallback to normal hybrid search.

```bash
node scripts/eval-documents.cjs \
  --fixture docs/measurements/documents/fixture-v1.json \
  --sha256 <reviewed-fixture-digest> \
  --root /absolute/already-indexed/project \
  --entry /absolute/installed/grepmax/dist/bin.js \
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
  --entry /absolute/installed/grepmax/dist/bin.js \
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
  --entry /absolute/path/to/installed/grepmax/dist/bin.js --entry-sha256 <digest> \
  --snapshot <new-private-snapshot-directory> --output <new-private-report.json>
```

For `--mode replay`, replace the entry arguments with `--input <prior-lexical-report.json> --input-sha256 <digest>` and point `--snapshot` at its immutable snapshot. Replay uses saved lexical candidates without rescoring queries. Live mode snapshots the complete predefined scope and builds the bounded filesystem index before MCP initialization; it permits one case-order pass with one-second gaps, without retries, warmup, runtime startup or native fallback. The existing-only entry must expose the expected restricted capabilities. Coverage, generation, project/store identity and every indexed/current competitor digest and range must verify. Refusals remain separate from relevance. A final full source-byte/file-set fence invalidates comparisons if the corpus changed; checkpoints are provisional and the final JSON is authoritative.

The lexical CLI retains its one-million-token default. A frozen fusion design may explicitly allow 1,100,000 token occurrences; all other source/window limits and the 384 MiB Node heap setting remain unchanged. The heap setting is not an operating-system physical memory cap. Outputs and snapshots refuse overwrite and use private permissions; reports exclude question text and source bodies. The broader study requires at least 16 of 20 comparable cases, no dense top-ten target losses, and protected document recall at least as high as either arm on the same cohort. Other predefined positive cohort bounds are supported. Exit 0 means collection completed with some comparable cases, even if the gate fails; exit 2 means none, and exit 1 means interrupted/preflight failure.

The October 8 experiment recovered both original residuals: Redis rank 1, People rank 3, 15/15 replay document hits with no dense top-ten target loss. Its broader 393-file, 20-case pass produced only two comparable cases (15 busy and three pressure refusals; one busy case also lacked indexed coverage), below the frozen 16-case minimum. Broader qualification is **insufficient**. Questions were source-curated after the rule freeze and held out from parameter selection, not independently adjudicated real-user questions. Representative/window differences prevent like-for-like section accuracy claims. This evaluation does not change production retrieval or authorize integration, release or rollout.

## Attribution

grepmax is built upon the foundation of [mgrep](https://github.com/mixedbread-ai/mgrep) by MixedBread. See the [NOTICE](NOTICE) file for details.

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE).

On macOS, heavy work uses a shared resource ledger and a bounded batch footprint probe covering every gmax process and its children. Native stores, workers and model launches reserve headroom before allocating it. Under the default `strict` policy, warning or unknown measurements pause heavy work; known critical pressure persists a stop under either policy. The 6 GiB admission budget is a conservative scheduling threshold, not an OS-enforced memory cap. It may be lowered with `GMAX_RESOURCE_BUDGET_MB`. Existing safety markers remain in place after upgrades.

MCP sessions started before this resource policy must reconnect after upgrading before heavy work can resume. Keyword search through the bounded read service stays available while those sessions are running. Cached resource snapshots in `gmax status --json` distinguish aggregate physical footprint from daemon RSS.

### Host guard policy

`hostGuardPolicy: "critical-only"` in `~/.gmax/config.json` (or
`GMAX_HOST_GUARD_POLICY=critical-only`) selects an explicit availability policy.
Warning and unavailable pressure probes remain diagnostic and do not pause
semantic search or indexing. Confirmed critical OS or kernel pressure still
persists a safety stop and shuts down. This mode disables aggregate memory
admission and the requirement to reconnect older MCP clients; native cache and
worker limits remain. The default `strict` policy keeps aggregate admission.
Restart the daemon after changing policy. An existing safety-stop marker requires
explicit operator review and clearing; selecting a policy never clears it.
Full-table compaction remains disabled in either policy.

Root `.gmaxignore` exclusions also filter native filesystem events. Simple
positive rules update both daemon and standalone subscriptions when the policy
changes. Rules with negations, escapes or advanced pattern syntax remain in the
indexing policy only, preserving re-included files. Source JSON outside an
excluded path stays indexable.

### Remote background embedding (local source; not activated)

Latest real worker result and cleanup (private record): one Windows request produced
validated dense and ColBERT output with the matching prepared models. The normal
client reported a task-wait timeout; the artifact was recovered and owned cleanup
confirmed. Terminal/deadline corrections are source-only after that run.
Production remote offload remains inactive.

Local remains the default, including foreground query encoding. The optional
background route sends changed chunks to a named trusted worker while P3 keeps
parsing, reuse, file validation and all Lance/FTS writes. Remote outages defer
background work; there is no silent local-inference fallback. Uncertain cleanup
retains job custody and prevents duplicate submission.

The source connects the prepared offline ONNX runtime, fixed worker task,
Windows/Mac resource adapters and terminal custody. Historical fake validation
passed 18 cases and the corrected-source typecheck passed; later source repairs
have no new Gmax unit/typecheck coverage. See the current selected outcome above.
The Mac roster was not changed; existing MLX remains dense-only.

Gmax worker operations use nonmultiplexed, operation-owned SSH; ordinary Platform
connection sharing is unchanged. Private preparation/asset helpers require an
expressly authorized owned guard. Fixed senders request a kernel 2 GiB memory cap,
no job swap and verified cleanup. Prepared models, Windows-native dependencies,
read-only cache permissions and admitted routes must match the selected identity.
A failed guard stops retries; an unused inference budget is not retry permission.
See the source, setup and current evidence (private record).
Use the [stopping point and saved continuation](docs/plans/gmax-remote-background-embedding.md#remote-embedding-stopping-point)
and [private worker boundary](docs/remote-embedding-worker.md) for the connected
contracts, evidence and remaining handover proof. No live work or automatic next
batch is queued. No numerical parity, fan/noise or performance improvement is claimed.
