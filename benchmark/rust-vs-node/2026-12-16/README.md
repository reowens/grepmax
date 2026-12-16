# Node and native Rust on Linux x64, December 16, 2026

## Daemon startup

The native daemon replied to a ready ping later but returned the first
search result sooner. With an existing index the Rust launch won all eight
pairs on time to first result. Each query returned ten hits on each side.

| Median of eight launches | Node | Rust |
| --- | ---: | ---: |
| Empty store to ready | 312 ms | 373 ms |
| Indexed store to ready | 305 ms | 412 ms |
| First search after ready | 411 ms | 49 ms |
| Indexed launch to first result | 717 ms | 462 ms |
| Shutdown immediately after that query | 94 ms | 666 ms |

The [startup observations](data/starts.jsonl) alternate launch order.
A ready ping marks when the daemon accepts requests. Rust opens both
[embedding sessions](../../../crates/gmaxd/src/embed/mod.rs) during
[startup](../../../crates/gmaxd/src/main.rs). The TypeScript reference
can mark the daemon ready while its worker still has initialization to
do. The timing does not isolate the cost of each startup stage.
The launch-to-result figure takes the median of paired sums. Adding
two column medians can give a different answer.

**A restart also pays for shutdown.** The separate [running-daemon
trial](data/restart.jsonl) measured 977 ms on Node and 1,320 ms on Rust
for stop, launch and the first search combined. The stop alone took
97 ms and 868 ms respectively. This is one observation per side.
The repeated shutdown samples above were taken immediately after a query
while watch subscriptions could still be starting. They ranged from
80 to 121 ms on Node and 293 to 855 ms on Rust. The harness times
SIGTERM to process exit. It cannot attribute the delay to a particular
[shutdown step](../../../crates/gmaxd/src/main.rs#L507). The native
[stage timer](../../../crates/gmaxd/src/stamp.rs#L102) only logs steps
lasting at least one second, longer than any measured stop.

## Search, clients and hooks

Rust returned results sooner on 115 of the 116 warm queries.
All 464 requests in the [paired passes](data/paired-search.jsonl)
succeeded with nonempty results. Both daemons received each query in
turn, reversing the order on the second pass. The table uses that second
pass for warm latency.

| Measurement | Node | Rust | Node / Rust |
| --- | ---: | ---: | ---: |
| Warm daemon search, median | 32.1 ms | 24.5 ms | 1.31× |
| Warm daemon search, p95 | 37.3 ms | 28.6 ms | 1.31× |
| CLI search including launch | 288 ms | 35.1 ms | 8.19× |
| MCP launch to initialize reply | 110 ms | 7.41 ms | 14.92× |
| MCP semantic search | 37.0 ms | 29.6 ms | 1.25× |

The first [post-index search blocks](data/search.jsonl) were excluded
together. Node missed the load limit at 4.16, and Rust entered at 3.97.
The paired passes used the two indexed stores after all edits were
searchable, with a shared entry load of 3.86.

The [client timings](data/clients.jsonl) cover five measured CLI
invocations per command and three fresh MCP sessions per side. CLI
search includes starting a process and formatting the answer. The
daemon measurement sends queries directly over the socket. All ten
[hook cases](data/hooks.jsonl) matched with a simulated daemon. Over
15 repetitions per case, the Node medians were 3.06 to 4.41 times
the Rust medians.

## Indexing and watched edits

Both [index runs](data/index.jsonl) embedded 1,360 files without failures
and produced 26,355 chunks. Node took 409 seconds and 3,408 CPU seconds.
Rust took 388 seconds and 3,149 CPU seconds. Peak summed process-tree RSS
was 2,159 MiB for Node and 926 MiB for Rust, sampled every 200 ms.
Shared pages may count toward multiple processes. Node ran three worker
processes and Rust opened three sets of sessions in one process.

All [100 edits](data/edit.jsonl) became searchable in 11.64 seconds for
Node and 19.30 seconds for Rust. Half were searchable by 7.96 and 15.72
seconds respectively. The gap was already 7.76 seconds at that point.
The remaining 50 files took another 3.68 seconds on Node and 3.58 seconds
on Rust. The [watcher and cleanup logs](data/daemon-excerpts.txt) reported
2.8 seconds on Node and 7.9 seconds on Rust for the largest Express batches of 50 files.
Batch boundaries varied, so the two batches contain different files.
The measurements include watcher scheduling and polling as well as
embedding and writing. Each implementation handled one burst. Rust
used 55 CPU seconds for the burst compared with 85 for Node.

## Idle with three projects watched

After a minute to settle, the [121-second sample](data/idle.jsonl)
showed median process-tree RSS of 280 MiB on Node and 335 MiB on Rust.
Rust stayed at 335 MiB across all twelve samples. Node started at
368 MiB and fell to 280 MiB between the 40 and 50 second samples.
The samples do not identify what Node released.
Average CPU use was 0.05% and 0.09% of one core respectively. Node
deferred version cleanup because its helper could not start (`ENOENT`).
Rust completed cleanup. The short window and different background work
limit what this tells us about sustained idle use.

## Inputs and scope

- Linux x64, 24 logical CPUs, 61 GiB RAM. One shared workstation, with
  separate scratch homes and cached small CPU embedding models. The
  one-minute load had to be below 4 at block entry. This does not
  control other work after a block starts. Both sides used identical
  ONNX Runtime bytes and the same four-thread configuration. The
  [checksums](data/inputs.sha256) identify the query list, source
  archives, runtime and cached model files.
- Node 26.13.1 with the prebuilt TypeScript reference at
  `1e37845a0c05781c5ba1f4974aa9f44c7d39a436`. Rust used the packaged
  Linux x64 GNU release build targeting glibc 2.28, through its own
  `gmax` symlink. Both used version metadata `0.26.127`. See the
  [input digests](data/runs.jsonl) for the exact builds. The working
  checkout status changed during harness edits. The executable digests
  and project inputs stayed the same.
- Separate copies of the tracked Gmax source at the reference commit
  and source archives of Express 4.21.1 and Lodash 4.17.21. The same
  87 Express and 13 Lodash files received the same edits.
- See the [method and reproduction commands](../README.md#running-the-paired-comparison)
  and [measurement table](results.md). These measurements concern
  application performance. They do not cover first-time setup, model
  downloads, relevance or other platforms.
