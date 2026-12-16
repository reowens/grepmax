# Node and Rust measurements

Each value summarizes one block unless a range and sample count appear beside the median. CLI, MCP and hook timings use medians within each block. Ratios use unrounded values. For time and memory, a ratio above 1 favors Rust.

| Measure | Unit | Node | Rust | Node / Rust |
|---|---|---:|---:|---:|
| Daemon start on an empty home | ms | 312 (308 to 517, n=8) | 373 (362 to 396, n=8) | 0.84x |
| Indexed daemon launch to ready | ms | 305 (299 to 313, n=8) | 412 (395 to 456, n=8) | 0.74x |
| First search after ready | ms | 411 (402 to 416, n=8) | 48.8 (47.2 to 53.0, n=8) | 8.42x |
| Indexed launch to first successful search | ms | 717 (702 to 721, n=8) | 462 (444 to 503, n=8) | 1.55x |
| Indexed daemon stop | ms | 94.0 (80.3 to 121, n=8) | 666 (293 to 855, n=8) | 0.14x |
| Chunks indexed (gmax repo, express, lodash) | chunks | 26,355 | 26,355 | 1.00x |
| Full index, wall time | s | 409 | 388 | 1.05x |
| Full index, CPU time | CPU s | 3,408 | 3,149 | 1.08x |
| Full index, peak memory (process tree RSS) | MiB | 2,159 | 926 | 2.33x |
| Paired search p50 over 116 eval queries | ms | 32.1 | 24.5 | 1.31x |
| Paired search p95 over 116 eval queries | ms | 37.3 | 28.6 | 1.31x |
| Paired search p50, first pass | ms | 32.4 | 23.8 | 1.36x |
| 100-file edit until every file is searchable | s | 11.6 | 19.3 | 0.60x |
| Stop running daemon, relaunch and get first result | ms | 977 | 1,320 | 0.74x |
| CLI start (gmax --version) | ms | 256 | 6.10 | 42.02x |
| gmax search --agent, daemon ready | ms | 288 | 35.1 | 8.19x |
| MCP server start to initialize answer | ms | 110 | 7.41 | 14.92x |
| MCP semantic_search call | ms | 37.0 | 29.6 | 1.25x |
| MCP trace_calls call | ms | 81.5 | 68.2 | 1.20x |
| MCP code_skeleton call | ms | 11.8 | 3.54 | 3.35x |
| MCP server memory after initialize | MiB | 86.5 | 28.6 | 3.03x |
| MCP server peak memory after 3 tool calls | MiB | 95.2 | 32.5 | 2.93x |
| Hook start | ms | 28.1 | 7.20 | 3.90x |
| Hook stop | ms | 26.3 | 6.50 | 4.05x |
| Hook cwd-changed | ms | 28.5 | 7.20 | 3.96x |
| Hook subagent-start | ms | 20.2 | 6.20 | 3.26x |
| Hook pre-grep | ms | 19.6 | 6.40 | 3.06x |
| Hook pre-grep (bash) | ms | 20.8 | 6 | 3.47x |
| Hook activity | ms | 26.4 | 6.50 | 4.06x |
| Hook activity (throttled) | ms | 25.6 | 5.80 | 4.41x |
| Hook repo-status | ms | 20 | 5.60 | 3.57x |
| Hook watch-lease | ms | 18.4 | 5.60 | 3.29x |
| Idle CPU, average over the window | % of 1 core | 0.05 | 0.09 | 0.55x |
| Idle memory (process tree RSS), median | MiB | 280 | 335 | 0.84x |

## Load and exclusions

Each block requires a one-minute load average below 4 at entry and successful observations. Startup trials share the reading at the beginning of their block. Load at the end includes the daemon's work.

The matched post-edit search pair replaces both post-index search blocks.

| Run | Side | Block | Load at gate | Waited | Load at end | Top other at gate | Top other at end | Counted |
|---|---|---|---|---|---|---|---|---|
| node-cold-0 | node | empty startup 1 | 2.88 | 0 s | - | codex 21% | - | yes |
| rust-cold-0 | rust | empty startup 1 | 2.88 | 0 s | - | codex 21% | - | yes |
| rust-cold-1 | rust | empty startup 2 | 2.88 | 0 s | - | codex 21% | - | yes |
| node-cold-1 | node | empty startup 2 | 2.88 | 0 s | - | codex 21% | - | yes |
| node-cold-2 | node | empty startup 3 | 2.88 | 0 s | - | codex 21% | - | yes |
| rust-cold-2 | rust | empty startup 3 | 2.88 | 0 s | - | codex 21% | - | yes |
| rust-cold-3 | rust | empty startup 4 | 2.88 | 0 s | - | codex 21% | - | yes |
| node-cold-3 | node | empty startup 4 | 2.88 | 0 s | - | codex 21% | - | yes |
| node-cold-4 | node | empty startup 5 | 2.88 | 0 s | - | codex 21% | - | yes |
| rust-cold-4 | rust | empty startup 5 | 2.88 | 0 s | - | codex 21% | - | yes |
| rust-cold-5 | rust | empty startup 6 | 2.88 | 0 s | - | codex 21% | - | yes |
| node-cold-5 | node | empty startup 6 | 2.88 | 0 s | - | codex 21% | - | yes |
| node-cold-6 | node | empty startup 7 | 2.88 | 0 s | - | codex 21% | - | yes |
| rust-cold-6 | rust | empty startup 7 | 2.88 | 0 s | - | codex 21% | - | yes |
| rust-cold-7 | rust | empty startup 8 | 2.88 | 0 s | - | codex 21% | - | yes |
| node-cold-7 | node | empty startup 8 | 2.88 | 0 s | - | codex 21% | - | yes |
| n1 | node | indexed startup 1 | 3.89 | 0 s | - | postgres 14% | - | yes |
| r1 | rust | indexed startup 1 | 3.89 | 0 s | - | postgres 14% | - | yes |
| r1 | rust | indexed startup 2 | 3.89 | 0 s | - | postgres 14% | - | yes |
| n1 | node | indexed startup 2 | 3.89 | 0 s | - | postgres 14% | - | yes |
| n1 | node | indexed startup 3 | 3.89 | 0 s | - | postgres 14% | - | yes |
| r1 | rust | indexed startup 3 | 3.89 | 0 s | - | postgres 14% | - | yes |
| r1 | rust | indexed startup 4 | 3.89 | 0 s | - | postgres 14% | - | yes |
| n1 | node | indexed startup 4 | 3.89 | 0 s | - | postgres 14% | - | yes |
| n1 | node | indexed startup 5 | 3.89 | 0 s | - | postgres 14% | - | yes |
| r1 | rust | indexed startup 5 | 3.89 | 0 s | - | postgres 14% | - | yes |
| r1 | rust | indexed startup 6 | 3.89 | 0 s | - | postgres 14% | - | yes |
| n1 | node | indexed startup 6 | 3.89 | 0 s | - | postgres 14% | - | yes |
| n1 | node | indexed startup 7 | 3.89 | 0 s | - | postgres 14% | - | yes |
| r1 | rust | indexed startup 7 | 3.89 | 0 s | - | postgres 14% | - | yes |
| r1 | rust | indexed startup 8 | 3.89 | 0 s | - | postgres 14% | - | yes |
| n1 | node | indexed startup 8 | 3.89 | 0 s | - | postgres 14% | - | yes |
| n1 | node | index gmax,express,lodash | 3.37 | 0 s | 13.3 | gmax-daemon 124% | postgres 20% | yes |
| r1 | rust | index gmax,express,lodash | 3.72 | 10 s | 10.3 | codex 26% | dockerd 28% | yes |
| n1 | node | search after indexing | 4.16 | 180 s | 3.83 | codex 38% | gmax-daemon 180% | no |
| r1 | rust | search after indexing | 3.97 | 95 s | 4.30 | winedevice.exe 4% | winedevice.exe 5% | no |
| n1 | node | paired search after edits | 3.86 | 15 s | 4.24 | postgres 33% | postgres 39% | yes |
| r1 | rust | paired search after edits | 3.86 | 15 s | 4.24 | postgres 33% | postgres 39% | yes |
| n1 | node | edit (100 of 100 searchable) | 3.83 | 0 s | 4.43 | gmax-daemon 34% | node-MainThread 23% | yes |
| r1 | rust | edit (100 of 100 searchable) | 3.92 | 20 s | 5.26 | winedevice.exe 5% | postgres 35% | yes |
| n1 | node | restart | 3.98 | 10 s | 3.82 | t3 5% | node-MainThread 92% | yes |
| r1 | rust | restart | 3.88 | 40 s | 3.88 | postgres 52% | postgres 13% | yes |
| n1 | node | clients | 3.82 | 0 s | 4.23 | postgres 73% | postgres 25% | yes |
| r1 | rust | clients | 3.88 | 0 s | 3.89 | node-MainThread 12% | codex 9% | yes |
| run 1 | both | hooks | 3.90 | 60 s | 3.46 | postgres 13% | postgres 8% | yes |
| n1,r1 | both | idle | 3.46 | 0 s | - | postgres 68% | - | yes |
