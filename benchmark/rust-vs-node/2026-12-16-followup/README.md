# Daemon performance on Linux x64, December 16, 2026

Rust returned the first search result sooner in all eight indexed launch pairs, even though Node answered the ready ping first. The largest improvement over the [earlier Rust build](../2026-12-16/README.md) was shutdown after that first query. Watched edits also became searchable sooner, with Node still ahead on both the burst and the single edit.

Both runs used the same pinned TypeScript build and source archives on one shared Linux x64 GNU workstation with 24 logical CPUs, 61 GiB of RAM and cached small CPU models. Each side [indexed 1,360 files](data/index.jsonl) from Gmax, Express 4.21.1 and Lodash 4.17.21, producing 26,355 chunks. See the [reproduction steps](../README.md#running-the-paired-comparison) and [full report](results.md) for load readings, exclusions and process memory.

A dash indicates a missing or excluded measurement. Percentages use unrounded values. Lower is better.

| Measure | Unit | Earlier Rust | Updated Rust | Change from earlier Rust | Pinned Node | Change from Node |
|---|---|---:|---:|---:|---:|---:|
| Stop just after first result | ms | 666.11 | 32.21 | -95.2% | 39.73 | -18.9% |
| Stop with settled watches | ms | — | 88.61 | — | 117.43 | -24.5% |
| Full restart to first result | ms | 1,320.26 | 649.79 | -50.8% | 1,064.82 | -39.0% |
| First file searchable | s | 4.07 | 3.26 | -20.0% | 3.01 | +8.2% |
| 50 files searchable | s | 15.72 | 6.41 | -59.2% | 4.49 | +42.7% |
| 100 files searchable | s | 19.30 | 8.22 | -57.4% | 7.87 | +4.5% |
| Burst CPU time | CPU s | 55.23 | 43.95 | -20.4% | 53.34 | -17.6% |
| Burst peak RSS | MiB | 843.64 | 1,090.11 | +29.2% | 2,037.89 | -46.5% |
| Separate single-file edit | ms | — | 2,396.38 | — | 2,161.17 | +10.9% |
| Ready with empty store | ms | 373.03 | 557.00 | +49.3% | 414.61 | +34.3% |
| Ready with index | ms | 411.64 | 355.81 | -13.6% | 310.23 | +14.7% |
| Launch to first result with index | ms | 462.16 | 403.62 | -12.7% | 722.20 | -44.1% |
| Warm search p50 | ms | 24.51 | 26.11 | +6.6% | 32.04 | -18.5% |
| Warm search p95 | ms | 28.57 | 29.02 | +1.6% | 38.36 | -24.3% |
| CLI search | ms | 35.10 | 36.78 | +4.8% | 288.05 | -87.2% |
| MCP initialization | ms | 7.41 | 8.04 | +8.6% | 115.72 | -93.1% |
| Full index | s | 388.13 | 391.83 | +1.0% | 416.92 | -6.0% |
| Index peak RSS | MiB | 925.80 | 930.09 | +0.5% | 2,083.17 | -55.4% |
| Cold idle RSS | MiB | 334.58 | 333.70 | -0.3% | 273.41 | +22.0% |
| Cold idle PSS | MiB | — | 331.68 | — | 181.81 | +82.4% |
| Search after cold idle | ms | — | 41.97 | — | 321.81 | -87.0% |
| Warm idle RSS | MiB | — | 366.27 | — | 465.21 | -21.3% |
| Warm idle PSS | MiB | — | 363.61 | — | 372.30 | -2.3% |
| Search after warm idle | ms | — | 25.35 | — | 37.86 | -33.1% |

## What changed

The daemon wakes on a Unix stop signal, interrupts the lock refresher and asks watchers to stop before waiting for outstanding work. The regular shutdown path still drains work, joins watchers and clears the draining marker. With benchmark timing enabled, the stage log measures the drain separately from total process exit time. The earlier run lacked these detailed timings.

Ready edits no longer wait through another full debounce interval between batches. The pool can see live work waiting behind its dispatch window. Stored-row lookups share that window with embedding. Each completed batch publishes metadata in one LMDB transaction. The processor skips its publication callback if the metadata transaction fails.

The new Rust build processed the 100 edits in four batches with no requeues. Each metadata commit took 8 to 9 ms. The 48-file Express batch took 2.7 seconds. Differences in batch composition and host load prevent assigning the entire improvement to a single change. The single edit spent about 2 seconds waiting for the existing save quiet period.

There was no change to idle model retention. Both version cleanups completed. Between the 30 and 40 second cold samples, the Node daemon’s anonymous RSS fell from 175 to 87 MiB. Its worker kept the same PID and memory usage. The samples identify the process and memory category, but cannot distinguish garbage collection from other ways of returning pages.

After a search, the Node worker’s anonymous RSS rose from 36 to 211 MiB. During the following minute, the Node process tree used 465 MiB of RSS and Rust used 366 MiB. Proportional set size (PSS) divides shared pages among processes and showed a smaller gap of 372 versus 364 MiB. This short observation supports keeping the existing model policy while preserving Rust’s faster first response.

## Remaining differences

Rust still trailed Node on empty-store readiness and watched edits. Both implementations started more slowly on empty stores than in the earlier comparison. Rust used 29% more peak RSS during the edit burst than the previous Rust build, while using 20% less CPU time. Warm search latency rose by 1.6 ms at the median relative to the earlier Rust run. One pair of runs on a shared workstation cannot establish the cause of those changes.

## Evidence and scope

- [Launch pairs](data/starts.jsonl) alternate the first side. Immediate stop is SIGTERM to process exit immediately after the query. The [full restart](data/restart.jsonl) is a separate single trial with one second of confirmed watcher inactivity before the stop. The earlier full restart lacked the explicit settling check.
- [Edit observations](data/edit.jsonl) include one burst per side with the same 100 files and a separate single edit. The earlier run had only the burst before the paired searches, so the two runs differ by one edit. File visibility includes the time until the polling client observes a match. Batch boundaries and system load can differ across runs.
- [Matched searches](data/paired-search.jsonl) use the same 116 queries on both sides in two passes after edits. All 464 requests returned results. The second pass supplies warm latency. We excluded both original post-index blocks because Node entered at a one-minute load average of 4.15, above the limit of 4. The matched block started at 3.74. Search times do not measure ranking quality.
- [Client timings](data/clients.jsonl) summarize five CLI searches and three MCP sessions per side. CLI time includes process startup and output. MCP initialization ends at the first initialization reply.
- [Idle samples](data/idle.jsonl) follow one minute of settling. Each side gets the same query between three minutes of cold idle and one minute of warm idle. The earlier cold window lasted two minutes. Node now has its pinned cleanup helper. See [daemon log excerpts](data/daemon-excerpts.txt) for actual maintenance outcomes.
- All [70 focused Rust tests](data/rust-tests.txt) passed. The [input checksums](data/inputs.sha256) accompany the timings. The first shell collecting output ended during Node indexing. Its original driver and workers continued and their output was recovered. No measured workload was repeated for that interruption.

## Build identities

- TypeScript commit `1e37845a0c05781c5ba1f4974aa9f44c7d39a436` on Node v26.13.1.
- Earlier native source `9f72e8bab10e50ac5592115effa54d5018e4fdf0aa18a57cd50ec40afe20a2ad`.
- Current native source `9d0c9f74f9d58b62d9465a2923243a4c4d7d0c3497f35c1d8471b94a8615ef1e`.
- Current native binary `f495a2b5aef847bb354be32e015fd84300fe1734a3f3560471c49d5b27ac4991`.
