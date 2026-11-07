---
type: plan
status: active
created: 2026-11-05T17:30:00Z
updated: 2026-11-07
surfaces:
  - daemon
  - watcher
  - workers
modules:
  - src/lib/index/batch-processor.ts
  - src/lib/index/chunker.ts
  - src/lib/workers/pool.ts
  - src/lib/workers/embeddings/onnx-options.ts
  - src/lib/store/vector-db.ts
  - src/lib/store/store-lease.ts
  - src/lib/search/searcher.ts
  - src/lib/daemon/process-manager.ts
  - src/lib/daemon/daemon.ts
  - src/index.ts
domain: Catch-up throughput under a CPU-quota service, stale daemon markers and false startup warnings
audience: internal
parent_plan: docs/plans/gmax-delivery.md
related_plans:
  - docs/plans/gmax-delivery.md
  - docs/plans/gmax-p3-container.md
current_state: "Steps 1-6 and the batch-timeout and hard-deadline fixes run on the P3 as a local build of 6ec8970 at 400%; no public release."
next_step: "Owner answers Q2-Q5; the P3 runs a local build of the commit at 400%."
summary: "Catch-up embeds 1 file per batch because the 2 s background window cuts every slow batch and the pool admits 1 background file at 2 CPUs; Q1 sets the CPU and search trade-off."
---

# Catch-up throughput and daemon startup on the P3

Planned 2026-11-05 from source at `ff4941d` and the P3 service journal. Installed: 0.26.110 under the user systemd unit with `CPUQuota=200%`, `CPUWeight=10`, `Nice=10`, `WorkingDirectory=%h`; config Small/384d/CPU, `workerThreads` 4. `gmax status` reports 2 effective CPUs, 4 configured workers (automatic default 2) and a background indexing allowance of 1 file. The P3's largest project (`<repo>`, about 2,140 catch-up files pending at 16:56) is the subject.

## Findings

### 1. Catch-up runs 1 file per batch

4 limits stack. Limits 1-3 shrink each batch to 1 file plus a 2 s gap; limit 4 holds throughput at 1 file in flight:

- **The 2 s background window cuts every slow batch.** `src/lib/index/batch-processor.ts:808-813` stops dispatching background work once 1 file has settled and 2 s (`BACKGROUND_DISPATCH_WINDOW_MS`, :54) have passed, whether or not live work is waiting. A changed file takes 3-170 s to embed, so each batch embeds exactly 1 file.
- **Catch-up batches hold at most 4 files** (`MAX_CATCHUP_BATCH_SIZE`, :53, applied at :491-495) against 50 for live and cleanup (:52).
- **Catch-up runs at concurrency 1** (:785-788, `kind === "live" ? this.concurrency : 1`).
- **The pool admits 1 background file across all projects** at 2 CPUs: `fileCpuLimit = effectiveCpus - 1` (`src/lib/workers/pool.ts:351`), `backgroundIndexingLimit = min(fileCpuLimit, maxWorkers - 1)` (:382-384), enforced in `canDispatch` (:436-443). Half the quota is held back for queries.

Each ONNX session is single-threaded (`ONNX_THREADS = 1`, `src/lib/workers/embeddings/granite.ts:10`, `colbert.ts:7`), so 1 file in flight uses at most 1 of the 2 CPUs the unit allows.

**Origin.** Limits 1-3 arrived together in `bad7365` (2026-10-07, 0.26.63, "prioritize live edits over watcher catchup and cleanup"); before it, catch-up shared the 50-file batch at the live concurrency. README.md:519 documents the behaviour as intended. The aim was live-edit latency, not thermal containment or lock cancellation. Limit 4 arrived in `b7066b8` (2026-10-28, 0.26.105, "honor CPU quotas and share background worker admission"). The `601cdda` root on `main` is grafted; the full history is reachable with `git log --all`. Retained rollback installs 0.26.103 to 0.26.109 all carry limits 1-3.

**Journal, 2026-11-05 boot (55 batches, 16:33 to 16:56):** 46 batches reported "4 files, 1 reindexed", 4 reported 2, 2 reported 0. Mean batch time 23.4 s, about 2 s between batches. The last 12 batches cleared 13 files in about 212 s, 16 s per file; over all 55 batches it is about 25 s per file with the gap. The 2 batches with 0 reindexed left `remaining` unchanged (2190, 2171), so their first file was requeued too, most likely as a retry after an mtime change during embedding; step 1 records the reason.

**The files changed.** Sampled pending files (5 under the project's plan folder) have mtimes and commits from 06:16 to 06:27 the same morning, so this backlog is real re-embedding work, not cache misses. Whether chunk reuse is working on these edits is unmeasured (step 1).

### 2. The other 3 files are requeued untried

They are not cache hits and not deferred by the pool. The batch removes all 4 from `pending` (:535); the window break leaves 3 outside `completed`; the requeue loop (:851) calls `requeuePath(..., false)`, which re-inserts them through `enqueueWork` at the tail of the `pending` map (:240). The queue acts as a ring: 1 file leaves per batch and 3 rotate to the back with no retry charge. The journal shows this as alphabetical runs that skip 3 names per batch.

The log line misreports it: "Batch complete: N files" prints `batch.size` (:906-909) while `recentBatches` records `settled` (:899).

Unchanged files are already cheap when they reach `processOne`: stat match (:627-636) or in-process hash (:638-659), with no worker. The cost is the slot they occupy in a 4-file batch that the window then cuts.

### 3. An empty `daemon.pid` blocks startup permanently

`ProcessManager.assertStartupAvailable` (`src/lib/daemon/process-manager.ts:77-112`) throws "Cannot verify daemon marker" for any marker that is empty or not digits (:84-98). The daemon writes the marker with a plain `fs.writeFileSync` after the socket is listening (`src/lib/daemon/daemon.ts:546`, :560 at HEAD), which truncates first, so an interrupted start can leave 0 bytes. The journal for 2026-11-05 has 247 refusal lines from 08:15 until the file was removed by hand, and `Restart=on-failure` / `RestartSec=1s` kept retrying.

### 4. False legacy-index warning on every daemon start

`src/index.ts:67-75` checks `<cwd>/.gmax/lancedb`. The unit's working directory is the home directory, so the check finds the central store itself and prints "Legacy per-project index detected at ~/.gmax" on every start.

### 5. Configured workers above the CPU quota

`maxWorkers = CONFIG.WORKER_THREADS` (`pool.ts:345`) is not bounded by effective CPUs. With 4 configured and 2 CPUs, the pool may hold 4 model-loaded workers (about 1 GB each, per the comment at `batch-processor.ts:68-72`) that can never run in parallel. `gmax status` already prints the automatic default beside the configured value.

### 6. Search during catch-up

- **"Results may be incomplete" is the queue, not the search.** The footer adds it whenever `pendingFiles > 0` (`src/lib/output/index-state-footer.ts:84-100`); it says nothing about the 17 s.
- **The 17 s is unattributed.** Query encoding goes through the same pool (`src/lib/search/searcher.ts:575`). With 1 worker busy on a 3-170 s file, a query either waits for it or waits `SCALE_UP_WAIT_MS` and cold-spawns a model-loading worker (`pool.ts:933-950`, `SCALE_UP_WAIT_MS` at :277) under a quota the busy worker already half uses. This boot's journal shows 1 spawn only (16:30:15, "1/4"), and no search timestamps, so which of the 2 happened is not yet known.

### 7. Per-chunk cost on the P3 (measured 2026-11-05)

Standalone on one P-core at nice 10 with the installed models and real chunks from `<repo>` plan docs (measurement scripts not committed):

| Model file | Threads | Dense ms/chunk | ColBERT ms/chunk |
|---|---:|---:|---:|
| granite small `model_q4.onnx` (installed) | 1 | 138.7 | 53.3 |
| granite small `model.onnx` (fp32) | 1 | 145.5 | 46.3 |
| granite small `model_quantized.onnx` (int8) | 1 | 79.8 | 47.1 |
| `model_q4.onnx` | 2 | 73.5 | 28.6 |

- About 190 ms per chunk at 1 thread, the same as the service: a 554-chunk plan took 108.9 s in the journal (196 ms/chunk). Dense at 256 tokens is about 15 GFLOP per chunk, so 139 ms is about 110 GFLOPS on one core: the inference runs near the core's FP32 rate, not slowly. Per-file time is chunks to embed times 0.19 s.
- q4 is no faster than fp32 on this x86 CPU. int8 is 1.74x faster for dense, but its vectors differ from q4 (cosine mean 0.975, min 0.968 over 32 chunks; fp32 vs q4 0.985), so adopting it is Q3.
- The Mac embeds dense on the GPU through MLX and runs only ColBERT on the CPU, so its per-chunk CPU cost is about a quarter of the P3's. Its own watcher catch-up is slow on large docs too ("3 files, 1 reindexed (181.5s)", "11 files, 9 reindexed (150.2s)" in its watch log); its fast runs are bulk indexing, which has none of the catch-up limits in finding 1.
- **Cause, measured 2026-11-07** with a standalone script against the installed 0.26.110 package and its models, 1,101 real chunks from 6 `<repo>` files (48 to 256 per run, nice 10). No stage is slow; 2 things waste the quota:
  - Stage split at 1 thread and batch 16, as installed, in ms/chunk: tokenization 0.7 (dense) and 0.9 (ColBERT), dense 123, ColBERT 46, pooling and int8 quantization 0.2. Padding costs nothing: 96% of chunks fill the 256-token dense cap and 84% the 512-token ColBERT cap.
  - Each session ran 1 thread (`ONNX_THREADS = 1`, `src/lib/workers/embeddings/granite.ts:10`, `colbert.ts:7`) while catch-up averaged 1.3 of 3 files in flight, so about 2.7 of the 4 CPUs sat idle. More threads pay only with ONNX Runtime's spinning off: with it on, 2 threads used 3 cores and 4 threads ran slower than 1 (265 against 135 ms/chunk on 4 P-cores).
  - Dense ran in padded batches of 16 (`BATCH_SIZE`, `src/lib/workers/orchestrator.ts:172-175`), and per-chunk dense time rises with the batch (1 thread: 100 ms at 1, 107 at 4, 114 at 8, 130 at 32) as the activations outgrow the core's cache; the memory arena on or off made no difference.
- **ColBERT vectors depend on their batch.** `model_int8.onnx` holds 28 `DynamicQuantizeLinear` nodes, 1 activation scale per input tensor, so a chunk's ColBERT vector depends on the other chunks in its batch. Run 1 chunk at a time, 0 of 256 chunks kept identical int8 (56.6% of positions differ, by up to 28 of 127; per-token cosine mean 0.9996, min 0.954). `cc64c58` left ColBERT batches as they were; Q8 runs them 1 chunk per call (below).
- **Fixed:** intra-op threads come from the pool, `onnxThreadsFor(effective CPUs, admitted background files)`, so that every admitted file running at once asks for at most 1.5x the CPUs (2 threads at 400% with 3 files), with spinning off (`src/lib/workers/embeddings/onnx-options.ts`, passed as `GMAX_ONNX_THREADS` in `src/lib/workers/pool.ts`); dense runs 1 chunk per session call (`GraniteModel.runBatch`). `GMAX_WORKER_BATCH_SIZE` and the batch of 16 now size only the MLX request. Tests: `tests/onnx-options.test.ts`, `tests/worker-pool-resilience.test.ts`.
- **Vectors unchanged:** the same 256 chunks through the installed package and the fix give bit-identical dense vectors and bit-identical ColBERT int8, scale and 48d pooled vectors, at 1, 2 and 4 threads.
- **Speed, same chunks, under a `CPUQuota=400%` scope, 2 rounds at load 9 to 14:** 1 file alone took 208 and 185 ms/chunk before and 103 and 107 after (1.8 to 2.0x); 3 files at once took 226 to 241 ms/chunk each before and 169 to 198 after (1.2 to 1.3x). Dense is about 15 GFLOP per chunk and already runs near a P-core's fp32 rate, so with the q4 model the floor inside 400% is about 50 ms/chunk across all files; past that the levers are Q3 (int8 dense) or a GPU. Darwin, where ColBERT and the ONNX fallback get the same thread change, is not measured.
- **Live on the P3** (`cc64c58` installed 2026-11-07 at 14:12 UTC; the worker has `GMAX_ONNX_THREADS=2`): no catch-up ran, so the figures come from the journal's `Embedded` lines for ordinary live edits, files with 50 or more chunks embedded. Before, in the same 12 h journal: 59 files, 226 ms/chunk overall, 155 to 190 for files embedded alone (`customer-u-residence.md` with 205 chunks to embed: 32.2 s). After, 14:12 to 14:36 UTC: 5 files, 92 ms/chunk overall, 80 to 135 (`customer-u-residence.md` with 205 chunks to embed: 16.7 s, 1.9x).
- **Q3 and Q8 built:** the ONNX path loads only `model_quantized.onnx`, the repo's int8 file (`ONNX_DENSE_FILE`, `src/lib/index/embedding-generation.ts`; sha256 `a3fad524`, its `_data` `1f4cf47e`; the repo's `onnx/` folder has no `model_int8.onnx`), with no fallback to q4 or fp32 (`GraniteModel.resolvePaths`), and `gmax setup` downloads it (dtype `q8`, `src/lib/workers/download-worker.ts`). ColBERT runs 1 chunk per call (`ColbertModel.runBatch`).
- **Identity:** the embedding generation has `onnxProfile` (`dense=model_quantized.onnx;colbert=1-per-call`), appended to the fingerprint only when present and stored in the project registry. A store written before it keeps its fingerprint (`cc340c3dd6f2` on the P3) and reads `stale` against the configured `8e2958f019e8` (small tier); search and watching refuse it with "run gmax repair --rebuild", and the ONNX path refuses to embed for a generation without the profile (`isOnnxFallbackCompatible`). An unstamped record (a project `gmax add` registered and has not indexed yet) still reads `legacy`, inferred from the configured generation, so a new project indexes. The profile applies on every platform, since ColBERT runs on the CPU everywhere: a Mac store reads stale on this build and needs its own full re-embed. Remote embedding artifacts require the int8 file and carry the profile.
- **Tests:** `tests/onnx-profile.test.ts` (a pre-profile record reads stale, not invalid; a stamped one reads current; a profile that contradicts its fingerprint is refused; Granite loads only the int8 file) and `tests/onnx-options.test.ts` (ColBERT 1 call per chunk, a chunk's vectors equal to its vectors alone); 3 test files carry the profile (fingerprint scheme, registry round-trip, remote artifacts). Full suite on a clean export: 2,880 passed, 1 failed (`tests/claude-hook-lifecycle.test.ts`, activity.js `throttle`), which fails the same way on an export of the parent commit.
- **Speed, same 96 chunks, `CPUQuota=400%` scope, 2 threads, 2 rounds at load 15 to 18:** 1 file took 215 and 195 ms/chunk before (`cc64c58` installed) and 90 and 127 after; 3 files at once took 242 and 317 ms/chunk each before and 190 to 198 after (288 chunks in 23.9 and 31.7 s before, 19.9 and 19.4 s after). Against the installed package on the same chunks: dense cosine mean 0.980, min 0.965; pooled ColBERT mean 1.000, min 0.9998; token ids identical.

### 8. Small edits re-embed whole files

Before chunker v6, boundaries were absolute offsets: `splitByChars` cut every 1,800 characters from the start of an oversized block and `fallbackChunk` every 65 lines, with 200 characters or 10 lines of overlap. Markdown has no grammar (`src/lib/core/languages.ts:239`), so every plan took the 65-line path and then the character path. Inserting lines near the top shifted every later window, so no chunk text matched a stored reuse key: a 2-line frontmatter insertion in a 41-chunk plan left 0 of 41 chunks reusable. The 2026-11-05 backlog came from commits that inserted 2-3 frontmatter lines into about 1,000 plans.

**Built (chunker v6, Q4).** `splitLines` (`src/lib/index/chunker.ts:1250`) starts a chunk at a line that scores highest among all lines within `CUT_WINDOW` of it (0.45 of the size limit, :253) and sits at least that far from either end of the run. `cutScore` (:1385) ranks markdown headings by level, then lines after a blank line (column 0 first), then a hash of the line's own text, so each cut depends only on nearby text. A segment still over 2,000 characters or 75 lines splits at its best line with at least a quarter of the limit on each side. Chunks no longer overlap, since an overlap ties each chunk's text to its neighbour's. `fallbackChunk` (:1355) and the multi-line path of `splitIfTooBig` (:1219) use it; `splitByChars` (:1330) runs only on a single line over 2,000 characters. AST definition blocks and gap blocks that fit the limits are unchanged.

- **Reuse, 20 plan docs from `<repo>`, 3-line frontmatter insert** (scripts not committed): 0 of 573 chunks reusable before, 632 of 653 after (21 changed, about 1 per file). The anchor chunk changes too, since its preamble is the file's first 30 non-blank lines.
- **Sizes on the same 20 plans:** before 568 chunks, characters p10 957, p50 2,000, p90 2,000, mean 1,784; after 652 chunks, p10 598, p50 1,268, p90 1,816, max 2,000, mean 1,231. That is 15% more chunks and 21% fewer embedded characters, the overlap gone. The window barely moves the count: 0.35 gives 677 chunks, 0.6 gives 667.
- **11 gmax source files over 20 KB, 3-line comment insert at the top:** 641 of 653 reusable before (AST blocks already kept their text), 629 of 640 after; mean 813 to 726 characters.
- **Tests:** `tests/chunking.content-defined.test.ts` checks that an insertion, deletion or append near the top changes at most 2 chunks for markdown, TypeScript and a no-grammar file and for a dense run with no blank lines, that every chunk fits the limits, and that a file is covered once in order. The fallback test in `tests/chunking.test.ts` asserts contiguous chunks instead of overlap.
- **Rollout:** `CONFIG.CHUNKER_VERSION` is 6 (`src/config.ts:153`, history entry :190, additive), so a v5 index prints `stale_chunker` with `indexed_v=5 current_v=6`. Until the full re-embed, the first edit to each file re-embeds all of it once. That re-embed runs after the embedding-speed fix (finding 7) is installed and the plan receipts leave the index; it has not run.

### 9. Large files time out forever, and batches fail on Lance query timeouts

- **Batch timeout.** The batch aborted after 180 s of wall clock (`batchTimeoutMs`, `max(1.5 x task timeout, 120 s)`), and the pool killed any task after 300 s (`HARD_DEADLINE_MS`, sized for MLX). On the CPU path a file over about 900 chunks, or a smaller one under quota throttling, can never finish: the 2026-11-05 journal has 25 "Batch timed out after 180000ms" lines, and one 554-chunk plan was processed 148 times since 2026-11-04 with batches of 174 s and 129 s that reindexed nothing. 58 of 636 batches that day (1,596 s of 20,026 s) reindexed nothing.
- **Lance query timeouts.** 24 batches failed with "Query timeout after 15000 ms" and lost every file in them. The P3 store has only the FTS index (`listIndices`: `content_idx`); the path btree is absent and containment does not build it, so each per-file reuse lookup and path delete scans the 666k-row table (350-475 ms idle, read-only probe). Building it is Q5.

### 10. Search takes 7.5 to 9 s with the queue idle (measured 2026-11-07)

5 queries through the installed CLI took 7.49 to 8.96 s wall with `catchup=0 live=0 active=0` on 667k chunks. The CLI uses the daemon (0.24 s user CPU; `gmax --version` 0.24 s wall) and query encoding takes 7 to 13 ms (`encodeQuery` lines). A read-only probe of the same store at 4 CPUs and nice 10 split the rest:

| Stage | Time |
|---|---:|
| FTS `table.search()` | 6.1 to 6.5 s |
| Flat vector search, no filter | 0.6 to 0.75 s |
| Flat vector search with `path LIKE '<root>/%'` | 0.9 to 1.1 s |
| `path = ...` lookup | 0.30 to 0.34 s |

- **FTS is mostly unindexed.** `content_idx` (built 2026-10-26, 49 segments) covers 353,105 rows; 315,467 (47%) are unindexed and Lance scans them on every search. Under containment nothing refreshes it: the daemon only adopts the index (`createFTSIndex`, `vector-db.ts`), and `gmax fts-refresh` is explicit-only. That is Q6.
- **A torn reader marker blocks all exclusive store work.** `lancedb.lease/readers/<nonce>.json` was 0 bytes from 2026-11-05 07:09:17, 2 minutes before an unclean reboot (kernel boots at 07:09:10 and 07:11:13). `liveReaders` (`src/lib/store/store-lease.ts`) counted any unreadable marker as a live owner forever, so every exclusive acquisition timed out: the hourly "Version cleanup deferred: Timed out waiting for shared store owners to close" since then, and `gmax fts-refresh` would refuse the same way.
- **No path B-tree.** The project prefilter and every per-file lookup scan the table. Lance 0.41 answers `path LIKE 'prefix%'` and `path = ...` from a B-tree (`ScalarIndexQuery ... @path_idx(BTree)` in `explainPlan` on a synthetic table).
- **The vector floor.** The flat scan reads 667k 384-d vectors across 11,481 data fragments; with compaction contained and IVF opt-in (`GMAX_ANN`), 0.6 s is the floor for this stage.

Fixes (local commit):

- `liveReaders` moves a reader marker that is a regular file and still unreadable after 60 s to `lancedb.lease/quarantine/<name>.unverified-<ms>` and logs it. Markers land by rename (`writeOwnerAtomic`), so a live owner's marker is never partial; symlinks and other entries still block.
- `VectorDB.ensurePathIndex` builds `path_idx` when missing and replaces it when its unindexed tail passes 20% of indexed rows, so appends and table rewrites that drop coverage are caught. Owner-only, disk-pressure gated, through the write gate. Under containment there is still no maintenance timer: the daemon checks once at start and after committed writes, at most every 5 minutes.
- The daemon logs each search as `[search] <total>ms: encode, vector, fts, rerank, results, ms in handler` from `Searcher.lastTimings`.
- Lease waits keep their poll timer referenced (`delay`, `store-lease.ts`): an unref'd timer let `gmax fts-refresh --check/--run` exit 0 with no output while the daemon held the store; it now prints the lease timeout and exits 1.

After installing the local build (`9012a66`) on the P3:

- The torn marker was quarantined on the first exclusive attempt; version cleanup then removed 1,057 versions in 9 passes of up to 128 (about 5 GB) and stays at 0 eligible.
- `path_idx` was built in 845 ms.
- 5 queries: 6.64 to 7.10 s wall; the daemon line shows fts 5.67 to 6.10 s, vector 0.65 to 0.99 s, encode 7 to 10 ms. Under 1 s is not reached: FTS still brute-forces 315,505 unindexed rows.
- **The daemon's own FTS repair refuses.** With version cleanup at 0, bounded maintenance (native `index-refresh`, the shipped automatic coverage repair for `content_idx` and `path_idx`) ran for the first time since the marker and failed after 53 s with "native cleanup admission or verification refused", the default category, so the native reason matched none of the disk, ledger, lease, version or index-fit patterns. The receipt is still the finalized one from 2026-10-28, so startup recovery does not pause the daemon. While it keeps failing it retries every 10 minutes and quiesces the watcher for each attempt; a search started as the 03:09:15 attempt began took 9.87 s against 6.6 to 7.1 s outside it. Its native reason is not surfaced; that is the next diagnosis, and Q6 covers catch-up meanwhile.
- **Offline `fts-refresh` cannot hold a window here.** `systemctl --user stop gmax.service` was followed by a start from systemd in the same second, from another session's gmax use (`fts-refresh` itself starts no daemon).
- Even with FTS caught up, vector 0.73 s plus about 0.25 s of CLI start sits at the 1 s line; the levers left (IVF under `GMAX_ANN`, compaction) are outside the Q5 exception.
- **After the compaction (2026-11-07 13:04 UTC, load 9.2 from other sessions):** the 5 queries took 0.54 to 0.76 s wall through the CLI; the daemon's `[search]` line shows fts 46 to 151 ms, vector 216 to 375 ms, encode 8 to 12 ms. The same morning before it: 7.67 to 10.60 s wall, fts 6.4 to 6.6 s, vector 0.97 to 1.29 s, at load 6 to 7. Under 1 s is reached, so this finding is closed; vector search stays at 0.2 to 0.4 s, under the 0.5 s line that would raise IVF. Same top hit on all 5; queries 4 and 5 swap 1 of 5 hits (Compaction, step 3).

### 11. A unit stop waits up to 90 s and the next CLI call undoes it (measured 2026-11-07)

`systemctl --user restart gmax.service` on the P3 before the fix:

- A started, idle daemon: 0.16 s, with and without a live worker.
- A daemon still starting (between "Watching 1 of 3 registered projects" and "Watching <root>"): 25.6 s. The journal has 40 s (04:52:09) and 53 s (05:01:52) earlier the same day.
- At 04:50:30 no shutdown step logged for 90 s, then systemd killed the daemon and its worker ("State 'stop-sigterm' timed out. Killing.").

Causes:

- **A stop during startup waits for the native subscribe.** The @parcel/watcher subscribe of a large tree on Linux cannot be cancelled and takes 25 to 50 s. Shutdown waited for it twice: `unwatchProject` (`src/lib/daemon/watcher-manager.ts`) awaited the in-flight `subscriptionUpdates` promise, and the operation drain waited for the startup `watch` operation, whose `watchProject` awaited the same subscribe. "Unwatched <root>" landed in the same millisecond the startup subscribe returned; with only the first fixed, the build logged "shutdown step operation drain took 24.4s".
- **The pool replaced the worker the stop signal killed.** `KillMode=control-group` signals every process in the unit. The worker exited before `destroy()` ran, late in `performShutdown`, so `handleWorkerExit` and `maybeRespawn` (`src/lib/workers/pool.ts`) forked a replacement ("respawn #1 after exit") during every stop with a live worker.
- **The exit waited for the subscribe too.** With both waits removed, a stop during startup logged "Shutdown complete" 10 ms after "Shutting down..." and the process still exited 31 s later: `process.exit` joins libuv's threadpool, which finishes the running native crawl first. A probe with a 4 s threadpool job: `process.exit` took 4.3 s, ending by the signal took 5 ms (status 143).
- **The backstop could not win.** `SIGNAL_EXIT_BACKSTOP_MS` (`src/commands/watch.ts`) was 90 s, equal to the unit's `TimeoutStopSec`, so a wedged step ended in SIGKILL with no record of which step. The 04:50 step is not attributable from that journal and was not reproduced, since the store was compacted after it.
- **A CLI call cancelled the stop.** Shutdown removes the socket and pid file first, so a CLI call during the drain finds no daemon and runs `systemctl --user start gmax.service` (`startUserDaemonService`, `src/lib/utils/service-startup.ts`). In the default job mode that start replaces the queued stop, and the unit starts again in the same second (finding 10, offline `fts-refresh`).

Fixes (local commit):

- `unwatchProject` does not wait for an in-flight subscribe once shutdown has begun, and `watchProject` stops waiting for it when its lifecycle is aborted; `subscribeWatcherNow` already unsubscribes when its processor was removed.
- A signal-driven daemon exit ends by that signal's default action once shutdown is complete (`gracefulExit(0, { bySignal })`, `src/lib/utils/exit.ts`), which skips the threadpool join; systemd counts death by SIGTERM as a clean stop.
- `WorkerPool.beginShutdown()`, called before the first await in `performShutdown`, stops every spawn and respawn, and fails queued work when the last worker exits.
- The signal backstop is 45 s, names the step it was stuck in and ends the daemon with SIGKILL, since `process.exit` would wait for the native work it is stuck on; `performShutdown` logs any step that takes 1 s or more (`shutdown step <name> took <s>s`).
- The unit start runs with `--job-mode=fail`. A start while a stop job is queued fails ("Transaction for gmax.service/start is destructive", checked on the P3) and the CLI reports "gmax.service is stopping; a start would cancel that stop; no standalone daemon was started". An active or starting unit still succeeds, and a stopped one still starts.
- The host's unit uses `KillMode=mixed`, written by the host's unit script: systemd signals only the daemon, which ends its workers after the drain.

To hold a stop for maintenance: `touch ~/.gmax/autostart-disabled`, then `systemctl --user stop gmax.service`. While the file exists `daemonStartDeniedReason` (`src/lib/utils/autostart.ts`) refuses every CLI start of the daemon; remove it and start the unit when done.

After installing `5dd8d2a` on the P3, with the unit on `KillMode=mixed`:

- Restart of a started daemon: 0.15 s. With a live worker right after a search: 2.25 s, of which "shutdown step watcher quiesce took 2.2s" (an aborted catch-up); no respawn, no kill.
- Restart during startup: 0.04 s, from 25.6 s.
- Hold: with `~/.gmax/autostart-disabled` the stop took 0.03 s, a CLI search exited 1 with "Worker spawn denied: daemon startup is quarantined", and the unit stayed inactive until started by hand 5.5 s later.
- Searches after: 1.19 and 1.34 s wall, same top hit as before.
- A CLI search right after a plain stop started the unit again 0.4 s later (`--job-mode=fail` start path) and returned in 1.66 s.
- Not reproduced: the silent 90 s stop at 04:50. A recurrence now logs its slow step. The 45 s backstop that ends it with SIGKILL is `11eb469`, not installed: its tree also carries `b186812` (version cleanup), which is not this fix's to ship. The installed backstop still calls `process.exit(1)`, so a wedge on native work still ends at the unit's 90 s kill.

### 12. The test suite was red before these fixes, hiding new breakage (measured 2026-11-07)

Before: `vitest run` 12 of 264 files and 20 of 2,873 tests failed in 31 s, and `tsc -p tsconfig.tests.json` had 6 errors; every failure was a test left stale by an intentional change (`b4955e0` search stage guidance, `6fe7fee` table close, `07588f7` MCP annotations and the disabled summarizer, the status JSON fields, `2ebdb62` the 2 s save-quiet window, `.at` outside the ES6 lib) plus the `node:test` file `scripts/local-worker.test.cjs` collected by vitest. After `f652467`, `37019ae`, `caacc04`, `748b4f1`, `abdf094`, `d24195d` and `2b4dca3`: 262 files and 2,864 tests pass (1 file and 11 tests skipped, as before) in 31 s, and the tests typecheck has 0 errors.

### 13. The SessionStart hook blocked session start for 1.7 to 3.4 s (measured 2026-11-07)

Claude Code's own records show 6 session starts in 7 days at 1.7 to 3.4 s, all in `plugins/grepmax/hooks/start.js`; warm, the hook takes 25 to 32 ms, of which bare `node` is 21 ms. The slow runs were 2 cold branches, each a fixed wait in `plugins/grepmax/hooks/watch-lease.js` before the fix:

- **No daemon socket (records show `daemon=offline`, 1.67 to 1.83 s):** the hook spawned `gmax watch --daemon -b`, then polled for a ready daemon for up to 1.5 s (`sendDaemonLine({ cmd: "ping" }, 1500)`, line 324), then reported offline anyway.
- **Daemon up, project not watched yet (records show `daemon=ready`, 2.1 to 3.4 s):** the daemon records the lease when the `watch` line arrives, but answers only after `watchProject` has subscribed the watcher (`src/lib/daemon/daemon.ts:881-893`, `src/lib/daemon/ipc-handler.ts:162-171`), which takes seconds on a large repo. The hook waited up to 2 s for that answer (`sendOnce(cmd, Math.min(remaining, 2000))`, line 241), then ran the status ping after it.

Fix: `ensureDaemonLease` returns right after the spawn, the `watch` acknowledgement wait is 400 ms counted from the ping (`LEASE_REPLY_MS`, `watch-lease.js:21`), and `start.js:18` runs the lease and the status probe side by side. When the lease is not confirmed for a registered project with autostart on, the hook adds 1 line saying so and that later activity retries it (`start.js:22`); `activity.js` renews without the old 1.5 s and 2 s waits too. A healthy daemon gives byte-identical output to the installed 0.26.110 hook. The daemon still answers `watch` only after the watcher is up; answering after `acquire` is the structural fix and is not built.

| Case (load 15 to 26 on 24 cores) | Before ms | After ms |
|---|---|---|
| Real daemon, warm, 10 runs | 50 to 65 | 61 to 83 |
| Real daemon, during `systemctl --user restart gmax.service` | 1,140 (1 run), then 26 to 208 | 59 to 105 offline, then 62 to 85 |
| Stand-in daemon, healthy, 5 runs | 63 to 82 | 51 to 66 |
| Stand-in daemon, `watch` held 2.5 s, 5 runs | 2,061 to 2,083 | 446 to 457 |
| No socket, 5 runs | 1,677 to 1,692 | 54 to 67 |

Tests: `tests/claude-hook-start-budget.test.ts` runs the real hook against a stand-in socket in a temporary HOME (healthy output has no extra line; a held `watch` returns under 1.5 s; no socket returns under 1 s after asking for a daemon); 2 of its 3 fail against the old hook. The lifecycle test now expects the spawn path to return without a lease and the next call to take it.

## Plan

One batch; each step lists its tests. Live-edit priority from `bad7365` stays.

1. **Measure before tuning, from existing logs only.** Add per-file elapsed and reused-chunk counts to the `Processing`/`Batch complete` lines, and query queue-wait vs encode time to the search handler's debug line. No new diagnostics surface.
2. **Catch-up batching** in `batch-processor.ts`:
   - Remove the elapsed-time half of the break (:811); background work yields only when live work is ready (`hasReadyLiveWork`), on pause, or on abort.
   - Raise catch-up to `MAX_BATCH_SIZE` and commit to the store every N settled files or every 30 s inside the batch, so a long batch still publishes progress and a pause loses at most one file of work.
   - Run catch-up at the pool's background allowance instead of 1 (:786).
   - Log settled, reindexed and requeued counts separately.
   - Tests: extend `tests/project-batch-processor.test.ts` (fake clock, mocked worker): a slow first file no longer requeues the rest; a live save still preempts between files; pause mid-batch requeues only unsettled files.
3. **Background admission at low CPU counts** in `pool.ts`: when no query or live task is queued, admit background files up to `effectiveCpus` (2 here); return to `effectiveCpus - 1` as soon as a query or live task arrives. A running `processFile` cannot be preempted (`batch-processor.ts:65-66`), so with step 4's cap a query that arrives while 2 files run waits for the shorter one; only a third worker over the quota avoids that. Q1 decides which. Tests: admission with 2 and 4 effective CPUs, query arriving mid-catch-up.
4. **Workers vs quota:** cap the effective `maxWorkers` at effective CPUs and log once when config asks for more; `gmax status` shows configured and effective. Tests: config 4 with 2 CPUs gives 2 and a warning.
5. **Stale marker:** write `daemon.pid` by temp file and rename. In `assertStartupAvailable`, an empty or unparsable regular-file marker gets a connect probe of the daemon socket: an answer refuses as today; `ENOENT` or `ECONNREFUSED` renames the marker to `daemon.pid.unverified-<timestamp>`, logs it, and continues. No unlink and no signal, consistent with "Neither a PID nor a title permits termination" (:77). Symlinks, non-files and unreadable markers still refuse. The socket `listen` (`daemon.ts:546`) stays the final arbiter, so 2 starters racing after a quarantine end with one `EADDRINUSE` refusal, not 2 daemons. Tests: empty marker with no socket starts; empty marker with a live socket refuses; symlink refuses; a listen failure is fatal.
6. **Legacy warning:** skip when `realpath(<cwd>/.gmax)` equals the configured home store; keep it for a real project-local `.gmax`. Tests: cwd at home is silent; a project with its own `.gmax/lancedb` warns.

Then one release and one same-unit handover, per the delivery plan's procedure.

**Implemented** (local commit, no public release):

- Step 1: `Embedded <file>: N chunks, R reused (Ts)` per file, `Batch complete: S settled, R reindexed, Q requeued`, and `encodeQuery waited Wms, encoded Ems` from the pool (`src/lib/workers/pool.ts`).
- Step 2: catch-up batches of 50, no 2 s window, background concurrency `min(batch concurrency, pool background allowance)`, commits every 10 settled files or 30 s (`BACKGROUND_COMMIT_FILES`, `BACKGROUND_COMMIT_MS`).
- Step 3: under Q1 (c) admission stays `effectiveCpus - 1`, so 400% gives 3 background files and 1 worker for queries; no admission change.
- Step 4: `cappedWorkerCount` caps workers at effective CPUs and warns once; `gmax status` prints configured and effective workers.
- Step 5: `daemon.pid` is written through a temp file and rename; an empty or unparsable marker is renamed to `daemon.pid.unverified-<ms>` only when the socket probe gets `ENOENT` or `ECONNREFUSED` (`src/lib/daemon/process-manager.ts`).
- Step 6: `findLegacyProjectIndex` (`src/lib/utils/legacy-index.ts`) skips the central store.
- Finding 9 fix: the batch aborts only after no file settles for `max(1.5 x task timeout, 120 s, hard deadline + 60 s)`, and the hard deadline is 30 min in CPU mode, 5 min with MLX (`src/lib/workers/task-deadline.ts`).

## Measured after the change (P3, 2026-11-05)

Local build of `6ec8970` under the same unit at `CPUQuota=400%`; `gmax status`: 4 effective CPUs, 4 workers, background allowance 3 files. Journal 17:54:14 to 17:59:58 (5.7 min), while other sessions kept editing the project:

- 114 files embedded (about 20 files/min, against 2.4 to 3.8 before), 3,630 chunks, 1,440 of them reused; 0 batch timeouts, 0 failed batches, 0 Lance query timeouts.
- Pending fell from 2,183 to 2,102 while live edits added files, about 14 files/min net: roughly 2.5 h for the rest at that rate, 1.75 h at the gross rate.
- Files in flight averaged 1.3 of the allowed 3: catch-up batches yield to every ready live edit ("3 settled, 1 reindexed, 4 requeued") and wait for their slowest file before the live batch runs.
- Search during catch-up: `encodeQuery waited 0ms, encoded 324ms`; the CLI search took 9.7 s wall. Package temperature 74 to 76 °C in 3 samples, against a 110 °C trip point.

## Expected catch-up time

At 16 to 25 s per file (last 12 batches, all 55 batches) and about 2,140 files:

| Setting | Files in flight | Search during catch-up | Estimate |
|---|---:|---|---:|
| Today | 1, plus about 2 s between batches | as today | 10 to 15 h |
| Steps 2-4 at 200% | 2 | waits behind a running file | 5 to 7.5 h |
| Steps 2-4 at 400% | 3, 1 worker kept for queries | as today | 3.3 to 5 h |

Batching alone saves only the gap between batches; the gain comes from more files in flight. If step 1 shows chunk reuse is not working on these edits, fixing it shortens every row.

## Compaction (Q7)

Measured read-only on 2026-11-07 (`table.stats()` on `chunks`): 33.4 GB, 668,702 live rows from 41,662 files, 614,924 deleted rows still stored, 10,712 fragments, all small (median 24 rows, p99 1,024). Every re-embed marks the old rows deleted and appends a new fragment; only compaction drops deleted rows and merges fragments, and full-table maintenance has been disabled since the October rewrite loop (a 15 to 18 GB rewrite about every 35 minutes). The fragment count is what makes `index-refresh` refuse (B1), leaves about 315k rows outside `content_idx`, and keeps the vector scan at 0.65 to 0.99 s.

1. **Compact a copy, not the live store.** Copy `~/.gmax/lancedb` under a held store lease (the unit restarts within a second when only stopped, finding 10), so the copy is one consistent version; the daemon then keeps serving the original. Free-space precheck: twice the store size plus the disk floor.
2. **One operator command, `gmax compact --once <store>`,** the only path past `fullTableMaintenanceDisabled()` (`src/lib/store/maintenance-policy.ts:14`). It refuses a store a daemon or another writer holds, refuses without the free space, compacts with deleted-row removal, rebuilds `content_idx` and `path_idx` over every row, and cleans old versions only after the result verifies. The automatic paths (`optimize()` at `src/lib/store/vector-db.ts:1853`, the daemon timers) stay contained. Tests: each refusal, the automatic paths still skipped, live rows and ids identical before and after on a fixture with deletions and many small fragments. Built: `gmax compact --once <store>` (`src/commands/compact.ts`, `src/lib/store/compact.ts`). It takes the store's exclusive lease with a 1 s wait (a daemon's shared marker refuses it), needs the table's size plus `DISK_CRITICAL_BYTES` free, streams the live rows of the current version into new fragments (the first write overwrites, so the version number keeps rising and the store's state files stay valid), rebuilds `content_idx` (`Index.fts({ withPosition: true })`) and `path_idx` (B-tree), and before it reports compares a sha256 of every column of every row, keyed by id, against the source version, the schema, 0 deleted rows, 0 unindexed rows in both indexes and every new data file's size. Any failure after the first write restores the source version as head. It refuses a table with any other index and never prunes versions; the daemon's version cleanup removes the old ones. Fragments are capped at 8,192 rows and about 16 MiB in memory (`--target-mib`), not merged into tens: bounded reclamation skips any fragment over 32 MiB or 32,768 live rows (`lance-maintenance/native/src/engine.rs:1166-1173` at `462fc9e`), and a fragment it skips is drained by row relocation at most 1,024 rows or 2 MiB per attempt (`relocation.rs:30-31`), about 85 rows of this store's 24 KB rows. At this store's row size that gives several hundred fragments, far under 4,096. Tests: `tests/compact.test.ts`, 6 of 6 (a fixture with deletions, 60 small fragments and an unindexed tail keeps every row and id; refusals for a held lease, free space and a missing `--once`; a failed index build restores the source; `VectorDB.optimize()` still skips after a compaction).
3. **Verify the compacted copy before using it:** the same live row count and ids as the copy's source version, 0 deleted rows, no fragment over 32 MiB or 32,768 rows (step 2), 0 rows outside `content_idx` and `path_idx`, and 5 search queries returning the same top results against both.
4. **Swap with the original kept.** Under the held lease, move the original aside as the backup and the compacted copy into place, then start the unit; its startup catch-up re-embeds the files changed since the copy, compared by hash. The backup stays until the owner says to delete it.
5. **Keep it from regrowing.** With fragments far under 4,096, the daemon's bounded maintenance (deleted-row reclamation, row relocation, `index-refresh`; `src/lib/store/bounded-maintenance.ts`) can run again. Confirm each operation completes on the compacted store, and record fragments and deleted rows for 2 days of normal edits. If small fragments still climb toward 4,096, a bounded small-fragment merge in the native helper is the next fix (it needs the helper requalified on both platforms, like `0ee719d`). `0ee719d` stays uninstalled unless that growth shows it is needed.
6. **Re-time** the 5 queries from finding 10 with the `[search]` stage times. Under 1 s closes finding 10; if vector search alone stays near 0.5 s or more, an IVF index is a separate question.
7. **Record:** this section, finding 10, B1, the platform host plan's install line, and the October containment record (T6 in the host's tooling problems) get the result.

**Run on the P3, 2026-11-07 (`25d292d` installed, steps 1 to 4):**

- **Install:** `git archive` of `25d292d` with `lance-maintenance/` taken from `462fc9e` (`diff -r` identical), so `0ee719d`'s native change is not in it; `pnpm install --frozen-lockfile`, `pnpm build`, qualified helpers copied unchanged (`diff -rq` identical), `npm pack`, `npm install -g --prefix ~/.local`. The previous install is kept at `~/.local/state/gmax-handover/20261107T124631Z-0.26.110-compact/previous-install`.
- **Copy (step 1):** one process took the exclusive intent, then stopped the unit; a concurrent start cancels the stop job, and the daemon still needs the full 90 s `TimeoutStopSec` because its pool respawns a worker after SIGTERM (`[pool] respawn #1 after exit` on every stop today), so the lease was held after 40 s. Under it: `cp -a` of the store in 36.3 s and a read-transaction backup of `meta.lmdb` (catch-up compares files against `meta.lmdb`, not the store, so the snapshot must travel with the copy). Copy and source both at version 32488, 668,804 live rows, 615,853 deleted, 10,729 fragments, 33.5 GB. Hold 76.9 s. A restarted daemon opened `meta.lmdb` while blocked on the store lease, so the meta copy has to be a read-transaction backup, not a file copy.
- **Compaction (step 2):** `gmax compact --once` on the copy, CPU quota 800%, nice 10, load 6.2: 2 min 59 s wall (rewrite 102.6 s, indexes 30.6 s, row verification 45.3 s), 4.0 GB peak RSS. Result: version 33839, 668,804 rows, 0 deleted, 1,349 fragments of at most 1,024 rows and 16.5 MB, `content_idx` and `path_idx` 668,804 indexed and 0 unindexed. Live data 16.7 GB; the copy held 50.3 GB until old versions are pruned.
- **Verification (step 3):** the command's row check passed, and `table.stats()`/`indexStats()` read again separately agree. The 5 queries (finding 10) ran in-process against the copy before and after compaction: top 1 identical on all 5; queries 1 to 3 identical top 5; queries 4 and 5 swap 1 of 5 hits at ranks 2 to 5 (4: `services/push.ts:3476` leaves, `foyer/send-guest-notification.ts:79` enters; 5: `platform/iris/types.ts:852` leaves, `IrisDecisionDetailView.swift:190` enters). Both leaving chunks are still in the full-text results of the compacted table at a near score (rank 28 to 32 and 96 to 109 of 200, version 32488 against head), so this is the BM25 statistics now covering every row, not a lost match. The uncompacted copy also gave the same top 5 as the live daemon.
- **Swap (step 4):** a second hold (53.8 s, all but 0.1 s waiting for the stop), then `mv -T --exchange` of the store and of `meta.lmdb` with the snapshot, and the unit restarted before the lease was released. Backups, kept until the owner deletes them: `~/.gmax/lancedb.pre-compact-20261107` (the original, version 32488) and `~/.gmax/cache/meta.lmdb.pre-compact-20261107`.
- **Catch-up and step 5, first look:** the store version at the swap was still 32488, the copy's, so no write landed on the original after the copy; the restarted daemon re-embedded 1 file edited after the swap. Re-timing: finding 10. Bounded maintenance had not run in the first minutes: its loop waits until version cleanup has no eligible versions left (`startBoundedCleanupLoop`, `src/lib/daemon/daemon.ts`), and the compaction left about 1,350 versions, pruned 128 per pass. The first pass, at 13:04:46 UTC, ended "Version cleanup deferred: Cleanup cancelled; cleanup completion is uncertain" after the store went from 44 to 43 GB; the next pass retries the uncertain attempt. Open: why that pass was cancelled, each bounded operation completing on this store, and fragments and deleted rows recorded right after and for 2 days.
- **Why the cleanup passes were cancelled (step 5):** the daemon's 60 s deadline for runtime setup and admission (`AbortSignal.timeout(60_000)` in `performVersionCleanup`, `src/lib/daemon/daemon.ts`) was also passed to the prune helper, whose abort listener reports any abort as "Cleanup cancelled" (`runCleanupProcess`, `src/lib/store/lance-cleanup.ts`). The helper deletes at most 32 files a second (`delete_rate_limit=32`, `lance-maintenance/prune.py`) and removes old manifests only after the unreferenced data, index and deletion files, so after the compaction no pass reached a manifest. Every pass was cut 60 s after it started, the first in each process 120 s after the unit started (first tick at 60 s, then the deadline), 3 of them in one process with no stop between (13:04:46, 13:09:46 and 13:19:46 UTC; the 5 and 10 minute gaps are the failure backoff), and the receipt of the 13:51:12 UTC attempt ran 59.3 s to `uncertain`. Only the 13:45:48 UTC cancel was a unit stop. The killed passes still deleted files: at 13:50 UTC the table held 17 GB in 1,777 data files, with all 1,421 manifests, 1,293 transaction files and 3,134 deletion files still present. Fixed: the deadline bounds setup and admission only, and the prune runs under the helper's own 600 s bound (`MAX_PRUNE_MS`); a caller's timeout is reported as "timed out by its caller", not as a cancellation (tests in `tests/daemon-version-cleanup.test.ts`, `tests/lance-cleanup.test.ts`). A backlog pass keeps watched edits paused while the prune runs; reads stay open, and ordinary passes take seconds.
- **Step 5 after the fix (`b186812`, installed at 13:57 UTC, again in the 14:03 UTC install of `9f45325`, and kept by the 14:12 UTC install of `cc64c58` that bounded maintenance below ran under):** the first pass in the new process was cut by an outside unit stop at 13:59:19 UTC (reported "Cleanup cancelled", which it now only means), the next one completed: 128 versions in 22.6 s at 14:00:42 UTC. After the 14:03 restart, 9 passes 1 minute apart removed the rest in 3.7 to 11.8 s each; at 14:12:15 UTC `eligibleVersionsRemaining` was 0 and the receipt `completed`. Store folder: 43 GB at the first cancelled pass, 22 GB at 13:47 and 16.4 GB at 13:56 UTC (the cancelled passes had deleted most data files), 16.1 GB at 14:12 UTC with 2 manifests, 1 transaction file and 54 deletion files left of 1,424, 1,295 and 2,121. Bounded maintenance then ran on its own from 14:22:57 UTC, 1 operation a minute when due: `orphan-reclamation` completed 3 times (no orphans, about 0.3 s), `index-refresh` completed 3 times (about 0.36 s each) and held the uncovered rows near 15,000 across both indexes while edits landed, and `row-relocation` was refused both times it ran (14:25:57 and 14:30:57 UTC), "Native refusal reason: LanceError(IO): Generic gmax-write-budget error: Submitted source ranges exceed read allowance" (`lance-maintenance/native/src/meter.rs:148`, the 32 MiB automatic source allowance at `selection.rs:14`). That refusal reaches the daemon status as `completed` with "copy interrupted; unfinished copy discarded; deleted rows remain in the current table" (`src/lib/store/vector-db.ts` `freshCopy`), so the same-reason backoff never applies to it (fixed in the next item). Deleted rows are therefore not reclaimed: 8,211 at 14:15 and 8,888 at 14:34 UTC. Store at 14:34:35 UTC (version 33954): 668,900 live rows, 8,888 deleted rows, 1,376 fragments, 7,155 rows outside `content_idx` and 7,987 outside `path_idx`. Open: deleted-row reclamation on this store, which needs the native helper changed, and the 2-day record: a read-only snapshot (`stats()` and `indexStats()`, no lease, no writes) runs every 2 hours until 2026-11-09 14:00 UTC from a user timer on the host and appends 1 line to the host's handover state folder, `regrowth/regrowth.jsonl`.
- **Why row relocation was refused, and the fix:** relocation takes the fragment with the most deleted rows, whatever its size (`plan`, `lance-maintenance/native/src/relocation.rs`), and it read its rows with a sequential fragment scan, which schedules whole column pages: on rows of this store's width that is about the whole data file, to return the 85 to 95 rows that fit the 2 MiB payload. A repair attempt reads under a 16 MiB source journal (`SourceReads::journal` for repair receipts, `lance-maintenance/native/src/engine.rs`), not the 32 MiB automatic allowance at `selection.rs:14`, so every fragment over about 11 MB was refused, and the same fragment was chosen again on every attempt. On a fixture with this store's row shape (12 KB binary column, 384-float vector, 6 KB text), 1 attempt on a 10.6 MB fragment read 16.0 MB, 10.6 MB of it the scan. Behind it was a second refusal: the batch was sized by Arrow memory and checked by the digest's row encoding, about 1% larger on wide binary rows, so a full batch failed "Relocation decoded payload bound". Fixed: relocation takes live rows by address (`Dataset::take_rows`, in steps sized from the rows already read) and sizes the batch with the digest's own row encoding; an attempt now reads about 7 MB for 93 rows on 10.6 MB and 35 MB fragments alike. A copy discarded after a refusal now reports `failed` with the refusal category and its operation (`freshCopy`, `src/lib/store/vector-db.ts`; `BoundedMaintenanceFailure`, `src/lib/store/bounded-maintenance.ts`). The daemon counts refusals per operation (`boundedCleanupRefusals`, `src/lib/daemon/daemon.ts`) and sends a backed-off operation as `deferredOperations`, which the helper skips when planning (`Request::defers`, `repair.rs`; capability `deferredOperationsProtocol`), so index refresh and orphan reclamation keep the 1-minute cadence; with a helper that lacks the capability the attempt waits out the backoff. Tests: native acceptance `test_relocation_of_wide_rows_reads_only_the_rows_it_moves` (fails on the `0ee719d` helper with the payload refusal, passes on the fix) and `test_deferred_operations_skip_only_the_named_operations`; `tests/daemon-bounded-maintenance.test.ts`, `tests/bounded-maintenance-lifecycle.test.ts`, `tests/vector-db-bounded-maintenance.test.ts`, `tests/bounded-runtime.test.ts`. The helper needs requalifying on both platforms before it installs (B1).

Work: 1 build agent for steps 1 to 4 and 6, step 5's first checks in the same run; the 2-day record after. The run restarts the unit (model reload, about 1 minute) and copies 33 GB.


## Open questions for the owner

- **Q1 (answered: c).** 400% with 3 files in flight and 1 worker kept for queries, ruled in the host's session-host plan as P12. The ruling also rejected the 3.3-5 h estimate; findings 7-9 are the per-file cost it asked for. The slow per-chunk embedding it called a bug was 1 thread per session with most of the quota idle and dense batches of 16 that cost 20-25% per chunk; `cc64c58` fixed both with vectors unchanged, and a 205-chunk re-embed went from 32.2 to 16.7 s on the P3 (finding 7).
- **Q2:** cap workers at effective CPUs silently with a log line (step 4, as built), or refuse a config above the quota at startup?
- **Q3 (answered).** The CPU path moves to the int8 dense file, ruled 2026-11-07 in the host's session, shipped with the chunker v6 full re-embed so every vector changes once. Built: finding 7.
- **Q8 (answered).** ColBERT runs 1 chunk per call so a chunk's vector depends only on its own text, ruled 2026-11-07 in the host's session, shipped with the same re-embed. Built: finding 7.
- **Q4 (answered).** Chunk boundaries are anchored to lines and content so an edit re-embeds only nearby chunks, ruled 2026-11-07 in the host's session. Built as chunker v6 (finding 8). It re-keys every stored chunk once, so its 1 full re-embed runs after the embedding-speed fix (finding 7) is installed and the plan receipts leave the index.
- **Plan receipts leave the index (ruled 2026-11-07 in the host's session).** The host's `docs/plans/assets/**/*.json` (machine-written evidence, most of the store's 66k `.json` chunks) is excluded from indexing and its rows removed; code `.json` (manifests, schemas) stays. Done: the rule is 1 line in the host's root `.gmaxignore`, a project choice rather than a gmax default, and needed no gmax change. A policy-file edit invalidates the ignore cache and starts a catch-up (`src/lib/index/batch-processor.ts:183`, `onPolicyChange` in `src/lib/daemon/watcher-manager.ts`); the catch-up walk skips any file that is not indexable before marking it seen (`catchupScan`, `watcher-manager.ts:760`) and force-deletes every stored path it did not see, 50 paths per batch. Measured read-only before (store at 668,898 rows): 57,068 chunks from 7,050 files, the largest asset folders 11,480, 6,824 and 5,629 chunks; the set includes evidence copies of manifests and configs captured under asset folders, while the live ones stay indexed. The rule landed at 14:37:48 UTC, the catch-up queued 7,050 deletes at 14:39:14, and the last left at 15:04 UTC: 0 chunks and 0 files remain under the rule, the host's other `.json` stays at 9,029 chunks, and the store holds 611,840 rows (57,058 fewer; live edits added 10). A code search returns the lease code first. The deletes are about 141 commits of deleted rows, which version cleanup prunes; row relocation is refused on this store (step 5), so the deleted rows stay stored until deleted-row reclamation works.
- **Q5 (answered).** Scalar indexes the search and per-file paths need (the `path` B-tree) are built and kept current under containment, as a narrow exception; every other full-table maintenance stays disabled (`ensurePathIndex`, `src/lib/store/vector-db.ts`).
- **Bug B1 (was Q6): the daemon's automatic FTS repair refuses on large stores.** Native `index-refresh` refuses any table with more than 4,096 fragments ("Too many fragments for bounded metadata", `lance-maintenance/native/src/engine.rs:409-412`); this store has 11,481, so `content_idx` never catches up and every search brute-forces about 315k rows. The reason now reaches the daemon log (`9cbaa22`, `nativeRefusal` in `src/lib/store/bounded-maintenance.ts`). Done in source: (1) the whole-manifest check is gone from `open_metered`; index repair examines at most 4,096 uncovered fragments per attempt and selects at most 64, and only orphan, relocation and compaction planning, which read every fragment, keep the 4,096-fragment manifest bound (`SCAN_FRAGMENTS`, `scannable`, `lance-maintenance/native/src/engine.rs`; `src/repair.rs` `plan`). On this store those 3 steps stay refused, so the change builds index segments and rewrites no data. Linux x64 release build: native acceptance 23 of 23 (new case `test_index_refresh_runs_past_the_whole_manifest_scan_bound`), fault acceptance 4 of 4, 0 skipped, space-loss cases on a 192 MiB ext4 loop volume. The Linux artifact (source digest `775d661f`, binary `ef28ac33`) and its recipe are kept at `~/.local/state/gmax-handover/20261107-native-linux-x64-0ee719d/` on the P3, in the directory layout `assemble-bounded-runtime.cjs` reads. The recipe needs a pylance 12.0.0 fixture runtime from `git show 946c398^:lance-maintenance/{pyproject.toml,uv.lock}` (the current 14.0.2 lock makes every case skip as not qualified), the `release` profile (assembly refuses `dev`) and a small volume in `GMAX_BOUNDED_FIXTURE_BASE` (on macOS `hdiutil create -size 192m -type SPARSE -fs APFS`). Open: the darwin-arm64 release build and its acceptance from the same source, which the packaging gate (`scripts/assemble-bounded-runtime.cjs`, `scripts/prepare-bounded-runtime.cjs`) requires before the helper can ship or install; until then the P3 keeps the old helper and the FTS tail. Store at version 32363 before the change: `content_idx` 49 of 64 segments, 8,412 uncovered fragments, 315,580 rows; `path_idx` 36 fragments, 5,588 rows. Of the content backlog, 572 fragments (94,769 rows) are over 8 MiB or 32,768 rows: index repair skips them and only relocation, which this manifest refuses, can split them, so after catch-up those rows are still brute-forced. Expected loop after catch-up: an attempt with new uncovered fragments succeeds (next in 60 s), the following one refuses at the compaction scan (next in 10 min), so the index refreshes about every 11 minutes. An attempt whose first 4,096 uncovered fragments are all oversized selects nothing; this store's fragments average 62 rows. Answered: the darwin-arm64 build and acceptance run on the Pro over SSH. `0ee719d` ships in that requalification together with the row-relocation fix (Compaction, step 5): relocation appends fragments and a manifest can pass 4,096 again between compactions, and index repair still reads only the fragments it selects. Done: (2) a refusal that repeats with the same reason backs off from 10 minutes to 1 h, doubling to 24 h, and a success or a new reason resets it (`boundedCleanupDelayMs`, `src/lib/daemon/daemon.ts`; test in `tests/daemon-bounded-maintenance.test.ts`). The table changes every few minutes from watcher commits, so the backoff keys on the reason, not the version. After the compaction (Q7) the store has 1,349 fragments, under the 4,096-fragment bound of the installed helper, and both indexes cover every row; whether the installed helper's `index-refresh` then keeps up without `0ee719d` is step 5 of the Compaction section.
- **Q7 (answered).** 1 supervised compaction of the P3 store runs, with a full copy of the store taken first, ruled 2026-11-07 in the host's session; the automatic full-table rewrites stay disabled. Plan: [Compaction](#compaction-q7).
