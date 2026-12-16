# Node and Rust measurements

Each value summarizes one block unless a range and sample count appear beside the median. CLI, MCP and hook timings use medians within each block. Ratios use unrounded values. For time and memory, a ratio above 1 favors Rust.

| Measure | Unit | Node | Rust | Count (Node / Rust) | Node / Rust |
|---|---|---:|---:|---:|---:|
| Daemon start on an empty home | ms | 415 (403 to 830, n=8) | 557 (532 to 1,681, n=8) | 8 / 8 | 0.74x |
| Indexed daemon launch to ready | ms | 310 (302 to 344, n=8) | 356 (346 to 381, n=8) | 8 / 8 | 0.87x |
| First search after ready | ms | 413 (402 to 429, n=8) | 46.1 (43.0 to 53.1, n=8) | 8 / 8 | 8.97x |
| Indexed launch to first successful search | ms | 722 (704 to 774, n=8) | 404 (393 to 425, n=8) | 8 / 8 | 1.79x |
| Indexed daemon stop immediately after first result | ms | 39.7 (33.7 to 47.0, n=8) | 32.2 (28.8 to 41.2, n=8) | 8 / 8 | 1.23x |
| Chunks indexed (gmax repo, express, lodash) | chunks | 26,355 | 26,355 | 1 / 1 | 1.00x |
| Full index, wall time | s | 417 | 392 | 1 / 1 | 1.06x |
| Full index, CPU time | CPU s | 3,453 | 3,186 | 1 / 1 | 1.08x |
| Full index, peak memory (process tree RSS) | MiB | 2,083 | 930 | 1 / 1 | 2.24x |
| Paired search p50 over 116 eval queries | ms | 32.0 | 26.1 | 1 / 1 | 1.23x |
| Paired search p95 over 116 eval queries | ms | 38.4 | 29.0 | 1 / 1 | 1.32x |
| Paired search p50, first pass | ms | 32.5 | 24.6 | 1 / 1 | 1.32x |
| 100-file edit until every file is searchable | s | 7.87 | 8.22 | 1 / 1 | 0.96x |
| 100-file edit until first file is searchable | s | 3.01 | 3.26 | 1 / 1 | 0.92x |
| 100-file edit until 50 files are searchable | s | 4.49 | 6.41 | 1 / 1 | 0.70x |
| 100-file edit, client writes | ms | 0.79 | 1.84 | 1 / 1 | 0.43x |
| 100-file edit, daemon and worker CPU | CPU s | 53.3 | 44.0 | 1 / 1 | 1.21x |
| Single watched edit until searchable | ms | 2,161 | 2,396 | 1 / 1 | 0.90x |
| Stop running daemon, relaunch and get first result | ms | 1,065 | 650 | 1 / 1 | 1.64x |
| Daemon stop after watches settled | ms | 117 | 88.6 | 1 / 1 | 1.33x |
| CLI start (gmax --version) | ms | 247 | 6.37 | 1 / 1 | 38.79x |
| gmax search --agent, daemon ready | ms | 288 | 36.8 | 1 / 1 | 7.83x |
| MCP server start to initialize answer | ms | 116 | 8.04 | 1 / 1 | 14.39x |
| MCP semantic_search call | ms | 39.8 | 27.2 | 1 / 1 | 1.46x |
| MCP trace_calls call | ms | 81.9 | 63.4 | 1 / 1 | 1.29x |
| MCP code_skeleton call | ms | 13.1 | 2.94 | 1 / 1 | 4.44x |
| MCP server memory after initialize | MiB | 88.1 | 28.4 | 1 / 1 | 3.11x |
| MCP server peak memory after 3 tool calls | MiB | 93.7 | 32.6 | 1 / 1 | 2.88x |
| Hook start | ms | 28.9 | 6.80 | 1 / 1 | 4.25x |
| Hook stop | ms | 27.2 | 6.20 | 1 / 1 | 4.39x |
| Hook cwd-changed | ms | 29.8 | 6.90 | 1 / 1 | 4.32x |
| Hook subagent-start | ms | 21.8 | 6.60 | 1 / 1 | 3.30x |
| Hook pre-grep | ms | 20.7 | 6.50 | 1 / 1 | 3.18x |
| Hook pre-grep (bash) | ms | 23.3 | 6.30 | 1 / 1 | 3.70x |
| Hook activity | ms | 29.3 | 7 | 1 / 1 | 4.19x |
| Hook activity (throttled) | ms | 25.2 | 5.50 | 1 / 1 | 4.58x |
| Hook repo-status | ms | 16.3 | 5.10 | 1 / 1 | 3.20x |
| Hook watch-lease | ms | 17 | 5 | 1 / 1 | 3.40x |
| First query after cold idle | ms | 322 | 42.0 | 1 / 1 | 7.67x |
| Cold idle CPU, average over the window | % of 1 core | 0.07 | 0.07 | 1 / 1 | 1.00x |
| Cold idle memory (process tree RSS), median | MiB | 273 | 334 | 1 / 1 | 0.82x |
| Cold idle daemon RSS, median | MiB | 181 | 336 | 1 / 1 | 0.54x |
| Cold idle embedding worker RSS, median | MiB | 95.3 | 0 | 1 / 1 | - |
| Cold idle other child RSS, median | MiB | 0 | 0 | 1 / 1 | - |
| Cold idle process tree PSS, median | MiB | 182 | 332 | 1 / 1 | 0.55x |
| Cold idle process tree anonymous PSS, median | MiB | 123 | 205 | 1 / 1 | 0.60x |
| Cold idle process tree file-backed PSS, median | MiB | 59.1 | 127 | 1 / 1 | 0.47x |
| First query after warm idle | ms | 37.9 | 25.3 | 1 / 1 | 1.49x |
| Warm idle CPU, average over the window | % of 1 core | 0.07 | 0.08 | 1 / 1 | 0.80x |
| Warm idle memory (process tree RSS), median | MiB | 465 | 366 | 1 / 1 | 1.27x |
| Warm idle daemon RSS, median | MiB | 181 | 368 | 1 / 1 | 0.49x |
| Warm idle embedding worker RSS, median | MiB | 290 | 0 | 1 / 1 | - |
| Warm idle other child RSS, median | MiB | 0 | 0 | 1 / 1 | - |
| Warm idle process tree PSS, median | MiB | 372 | 364 | 1 / 1 | 1.02x |
| Warm idle process tree anonymous PSS, median | MiB | 292 | 223 | 1 / 1 | 1.31x |
| Warm idle process tree file-backed PSS, median | MiB | 80.4 | 140 | 1 / 1 | 0.57x |

## Rust shutdown stages

Stage timings cover work inside the daemon. The stop above measures SIGTERM to process exit.

| Stop condition | Stage | Median (ms) | Min (ms) | Max (ms) | Count |
|---|---|---:|---:|---:|---:|
| Immediately after first result | stop admission | 0.05 | 0.05 | 0.07 | 8 |
| Immediately after first result | control release | 0.29 | 0.15 | 0.74 | 8 |
| Immediately after first result | operation drain | 10.6 | 5.78 | 19.3 | 8 |
| Immediately after first result | maintenance drain | 0.00 | 0.00 | 0.00 | 8 |
| Immediately after first result | LLM server stop | 0.01 | 0.00 | 0.01 | 8 |
| Immediately after first result | watcher quiesce | 0.86 | 0.57 | 1.95 | 8 |
| Immediately after first result | MLX server stop | 0 | 0 | 0 | 8 |
| Immediately after first result | watcher store cleanup | 6.74 | 5.49 | 7.48 | 8 |
| Immediately after first result | store close | 0.10 | 0.07 | 0.23 | 8 |
| Immediately after first result | control finish | 0.01 | 0.01 | 0.02 | 8 |
| Immediately after first result | total | 18.9 | 14.8 | 28.3 | 8 |
| After watches settled | stop admission | 0.09 | 0.09 | 0.09 | 1 |
| After watches settled | control release | 0.29 | 0.29 | 0.29 | 1 |
| After watches settled | operation drain | 0.01 | 0.01 | 0.01 | 1 |
| After watches settled | maintenance drain | 0.00 | 0.00 | 0.00 | 1 |
| After watches settled | LLM server stop | 0.01 | 0.01 | 0.01 | 1 |
| After watches settled | watcher quiesce | 39.7 | 39.7 | 39.7 | 1 |
| After watches settled | MLX server stop | 0.00 | 0.00 | 0.00 | 1 |
| After watches settled | watcher store cleanup | 7.08 | 7.08 | 7.08 | 1 |
| After watches settled | store close | 0.10 | 0.10 | 0.10 | 1 |
| After watches settled | control finish | 0.02 | 0.02 | 0.02 | 1 |
| After watches settled | total | 47.4 | 47.4 | 47.4 | 1 |

## Idle process memory

Idle sampling records PID and process start ticks, `/proc/<pid>/status` memory, and `/proc/<pid>/smaps_rollup` memory. PSS apportions shared pages. A sample with missing per-process memory can still contribute its process tree RSS.

| Phase | Side | Samples with both memory reads | Samples |
|---|---|---:|---:|
| cold | node | 19 | 19 |
| cold | rust | 19 | 19 |
| warm | node | 7 | 7 |
| warm | rust | 7 | 7 |

| Phase | Side | Process | PID | Samples seen | RSS first → last (MiB) | Anonymous RSS first → last (MiB) | PSS first → last (MiB) |
|---|---|---|---:|---:|---:|---:|---:|
| cold | node | daemon (gmax-daemon) | 2890008 | 19 | 270 → 170 | 175 → 75.4 | 221 → 121 |
| cold | node | worker (gmax-worker) | 2890054 | 19 | 95.3 → 95.3 | 35.5 → 35.5 | 49.2 → 49.2 |
| cold | rust | daemon (gmax-daemon) | 2890073 | 19 | 346 → 335 | 205 → 205 | 342 → 331 |
| warm | node | daemon (gmax-daemon) | 2890008 | 7 | 181 → 181 | 81.0 → 81.0 | 132 → 132 |
| warm | node | worker (gmax-worker) | 2890054 | 7 | 290 → 290 | 211 → 211 | 241 → 240 |
| warm | rust | daemon (gmax-daemon) | 2890073 | 7 | 368 → 368 | 223 → 223 | 364 → 364 |

## Query after each idle window

Each pair uses the same query. The search after cold idle warms both daemons. The second pair reverses the order.

| Phase | Side | First query (ms) | Hits | Watches settled at query | Latest version cleanup | Counted |
|---|---|---:|---:|---|---|---|
| cold | node | 322 | 10 | yes | completed – old versions reclaimed without rewriting data | yes |
| cold | rust | 42.0 | 10 | yes | completed – old versions reclaimed without rewriting data | yes |
| warm | rust | 25.3 | 10 | yes | completed – old versions reclaimed without rewriting data | yes |
| warm | node | 37.9 | 10 | yes | completed – old versions reclaimed without rewriting data | yes |

## Load and exclusions

Each block requires a one-minute load average below 4 at entry and successful observations. Startup trials share the reading at the beginning of their block. Load at the end includes the daemon's work.

The matched post-edit search pair replaces both post-index search blocks.

| Run | Side | Block | Load at gate | Waited | Load at end | Top other at gate | Top other at end | Counted |
|---|---|---|---|---|---|---|---|---|
| node-cold-0 | node | empty startup 1 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| rust-cold-0 | rust | empty startup 1 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| rust-cold-1 | rust | empty startup 2 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| node-cold-1 | node | empty startup 2 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| node-cold-2 | node | empty startup 3 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| rust-cold-2 | rust | empty startup 3 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| rust-cold-3 | rust | empty startup 4 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| node-cold-3 | node | empty startup 4 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| node-cold-4 | node | empty startup 5 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| rust-cold-4 | rust | empty startup 5 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| rust-cold-5 | rust | empty startup 6 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| node-cold-5 | node | empty startup 6 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| node-cold-6 | node | empty startup 7 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| rust-cold-6 | rust | empty startup 7 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| rust-cold-7 | rust | empty startup 8 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| node-cold-7 | node | empty startup 8 | 3.92 | 90 s | - | node-MainThread 13% | - | yes |
| n1 | node | indexed startup 1 | 3.73 | 0 s | - | codex 25% | - | yes |
| r1 | rust | indexed startup 1 | 3.73 | 0 s | - | codex 25% | - | yes |
| r1 | rust | indexed startup 2 | 3.73 | 0 s | - | codex 25% | - | yes |
| n1 | node | indexed startup 2 | 3.73 | 0 s | - | codex 25% | - | yes |
| n1 | node | indexed startup 3 | 3.73 | 0 s | - | codex 25% | - | yes |
| r1 | rust | indexed startup 3 | 3.73 | 0 s | - | codex 25% | - | yes |
| r1 | rust | indexed startup 4 | 3.73 | 0 s | - | codex 25% | - | yes |
| n1 | node | indexed startup 4 | 3.73 | 0 s | - | codex 25% | - | yes |
| n1 | node | indexed startup 5 | 3.73 | 0 s | - | codex 25% | - | yes |
| r1 | rust | indexed startup 5 | 3.73 | 0 s | - | codex 25% | - | yes |
| r1 | rust | indexed startup 6 | 3.73 | 0 s | - | codex 25% | - | yes |
| n1 | node | indexed startup 6 | 3.73 | 0 s | - | codex 25% | - | yes |
| n1 | node | indexed startup 7 | 3.73 | 0 s | - | codex 25% | - | yes |
| r1 | rust | indexed startup 7 | 3.73 | 0 s | - | codex 25% | - | yes |
| r1 | rust | indexed startup 8 | 3.73 | 0 s | - | codex 25% | - | yes |
| n1 | node | indexed startup 8 | 3.73 | 0 s | - | codex 25% | - | yes |
| n1 | node | index gmax,express,lodash | 3.99 | 0 s | 12.3 | codex 29% | codex 40% | yes |
| r1 | rust | index gmax,express,lodash | 3.83 | 5 s | 10.3 | codex 27% | codex 16% | yes |
| n1 | node | search after indexing | 4.15 | 180 s | 3.98 | codex 58% | codex 58% | no |
| r1 | rust | search after indexing | 3.77 | 120 s | 3.55 | codex 23% | node-MainThread 14% | no |
| n1 | node | paired search after edits | 3.74 | 0 s | 3.50 | gmax-daemon 168% | gzip 100% | yes |
| r1 | rust | paired search after edits | 3.74 | 0 s | 3.50 | gmax-daemon 168% | gzip 100% | yes |
| n1 | node | burst edit (100 of 100 searchable) | 3.98 | 0 s | 4.66 | codex 25% | gmax-daemon 124% | yes |
| n1 | node | single edit (1 of 1 searchable) | 3.94 | 25 s | 4.27 | codex 26% | gmax-daemon 207% | yes |
| r1 | rust | burst edit (100 of 100 searchable) | 3.55 | 0 s | 4.12 | postgres 67% | gmax-daemon 144% | yes |
| r1 | rust | single edit (1 of 1 searchable) | 3.95 | 5 s | 3.71 | tailscaled 44% | codex 44% | yes |
| n1 | node | restart after watches settled | 3.93 | 45 s | 3.93 | codex 51% | postgres 54% | yes |
| r1 | rust | restart after watches settled | 3.71 | 0 s | 3.71 | codex 8% | postgres 57% | yes |
| n1 | node | clients | 3.92 | 5 s | 4.17 | postgres 38% | gmax-daemon 82% | yes |
| r1 | rust | clients | 3.73 | 0 s | 3.73 | postgres 60% | codex 31% | yes |
| run 1 | both | hooks | 2.34 | 0 s | 2.31 | t3 21% | gmax-daemon 293% | yes |
| n1,r1 | both | cold idle (19 samples per side) | 3.50 | 0 s | - | gzip 101% | - | yes |
| n1,r1 | both | first query after cold idle | 2.57 | 0 s | - | - | - | yes |
| n1,r1 | both | warm idle (7 samples per side) | 3.50 | 0 s | - | gzip 101% | - | yes |
| n1,r1 | both | first query after warm idle | 2.34 | 0 s | - | - | - | yes |
