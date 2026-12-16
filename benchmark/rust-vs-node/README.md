# Node against Rust

Start with the [December 16 daemon follow-up](2026-12-16-followup/README.md).
It compares the updated native build with the pinned TypeScript reference
and the [earlier Rust baseline](2026-12-16/README.md) on Linux x64.
The [full table](2026-12-16-followup/results.md) includes shutdown stages,
process memory, load readings and exclusions.

## Running the paired comparison

Use Linux x64 with glibc, the [clean, prebuilt TypeScript reference](../../crates/gmaxd/check/cli/README.md)
in `GMAX_TS_REFERENCE`, and an assembled native release directory in
`PAYLOAD`. Keep both outside the scratch tree. The driver verifies the
candidate against the current native source and inventory before timing.
Use the small CPU embedding pair and grammar files from a prepared cache.

Create one fresh private scratch directory per comparison. The example
expects extracted source trees for Express 4.21.1 and Lodash 4.17.21 in
`EXPRESS` and `LODASH`. Use the source tags, since the edit workload
needs the full set of source files. Run from the root of the Gmax checkout.

```bash
set -euo pipefail
work=$(mktemp -d /tmp/gnr.XXXXXX)
echo "$work"
export BENCH_DATA="$work/data" BENCH_CHARTS="$work/charts"
mkdir -p "$work/shared" "$work/corpus/gmax" "$work/c"
cp -R "$HOME/.gmax/models" "$HOME/.gmax/grammars" "$work/shared/"
git -C "$GMAX_TS_REFERENCE" archive HEAD | tar -x -C "$work/corpus/gmax"
cp -R "$EXPRESS" "$work/corpus/express"
cp -R "$LODASH" "$work/corpus/lodash"
cp -R "$work/corpus" "$work/c/n1"
cp -R "$work/corpus" "$work/c/r1"
driver=benchmark/rust-vs-node
binary="$PAYLOAD/bin/gmaxd"
run_comparison_block() {
  node "$driver/bench.mjs" "$@" --work "$work" --rust "$binary" --gate-cap 420
}
run_comparison_block starts --pairs 8
run_comparison_block run --id n1 --side node --cleanup-runtime "$NODE_CLEANUP_RUNTIME" --uv "$UV"
run_comparison_block run --id r1 --side rust
run_comparison_block starts --pairs 8 --ids n1,r1
run_comparison_block paired-search --ids n1,r1
run_comparison_block idle --ids n1,r1 --minutes 3 --warm-minutes 1
node "$driver/hooks-timing.mjs" --rust "$binary" --out "$work/hooks" --run 1 --timing 15 --gate-cap 300
node "$driver/chart.mjs"
```

Set `NODE_CLEANUP_RUNTIME` to an absolute path to a prepared runtime
named for the pinned reference's maintenance lock. Set `UV` to the
absolute path to its `uv` executable. The Node run copies the runtime
into its scratch home and exposes `uv` on that home's `PATH` before the
load gate. The pinned daemon still checks its own lock and applies its
usual maintenance admission. If those inputs are unavailable, omit both
flags and report any cleanup deferral alongside the idle results. The
earlier comparison logged `ENOENT` because its scratch `PATH` omitted
`uv`.

The follow-up used `paired-search` after both edit sets became searchable.
It sends each query to both daemons sequentially, alternates which one
goes first and reverses the order for the second pass. The report uses
`paired-search.jsonl` when both sides pass. It keeps the original
post-index timings in `search.jsonl` and lists their exclusion in the
load table. In this run Node entered that earlier block at 4.15, above
the limit of 4. The paired block entered at 3.74.

### Reading the results

- The Node side launches the pinned `dist/bin.js`. Rust launches a
  `gmax` symlink to the candidate's `bin/gmaxd` directly. Both start
  with `watch --daemon`, the same configuration and separate data homes.
  The harness checks the running executable through `/proc`.
- Startup pairs alternate order. Empty starts use fresh stores with
  cached models and grammars. They measure a cold process, without
  clearing the operating system's file cache. Indexed starts reuse each
  side's own store after the same edits. The timer begins before spawn
  and stops at a successful ready ping, polling every 5 ms. The driver
  then sends the same search to each daemon and requires a nonempty
  response. Launch-to-result time adds the two intervals **per trial**
  before taking the median. These indexed trials send SIGTERM just
  after the first result. The full run reports a separate stop after a
  second of healthy native watch status with empty queues and no
  catch-up, followed by a relaunch and first result.
- Each full run adds all three projects, measures both passes over the
  116 queries, edits 100 files in a burst, then makes one more edit after
  the burst is searchable and the watches settle. Both sides select the
  same paths. The time to first, 50th and last observed result is measured
  from the first write. A file counts when its own chunk returns with the
  new marker. `edit.jsonl` records each write and the matching probe, so
  the observed time includes polling and query work. The benchmark
  enables `GMAX_BENCH_TIMING=1` for the scratch Rust daemon and captures
  its edit and shutdown stage lines alongside the socket measurements.
  The CLI medians exclude one warmup. The hook driver also checks the
  ten scenarios it times against a simulated daemon.
- Idle sampling starts both daemons with three watch leases and lets
  them settle for 60 seconds before the cold idle window. It measures
  the same first search on both daemons, observes another minute of
  warm idle by default, then repeats the search in reverse order. Here
  cold refers to the time before either daemon receives a search in
  that lifetime. `idle.jsonl` records process-tree CPU and RSS, and
  per-PID `/proc/<pid>/status` and `smaps_rollup` memory values in KiB.
  The query records retain the latest maintenance outcomes. Compare
  those outcomes and the daemon and worker memory series before
  attributing a change in idle RSS.
- The load limit is a one-minute average below 4 at block entry. The
  load can rise during a block, particularly during indexing. Keep the
  load table with the measurements. A single indexing run per side
  gives an observation without a distribution. Search latency does not
  establish relevance or identical ranking.
- Keep `data/` and `charts/` from the scratch directory together.
  `charts/results.md` records samples and exclusions. Use separate
  directories to keep the historical measurements below intact.

## Historical setup

These historical measurements used a 24-core Linux workstation with
61 GiB of memory and Node 26.13.1. The [run records](data/runs.jsonl)
identify a modified checkout at `53d83d08` for the saved indexing runs.
The earlier description named `02fa28a0`. Prefer the run records for those
samples. They predate the [separate pinned reference](../../crates/gmaxd/check/cli/README.md)
and the current installation paths.

The historical Node client ran `node dist/bin.js`. The Rust client ran a
release build of `crates/gmaxd` through a link named `gmax`. Its daemon
started via `gmax watch --daemon`, which resolved the configured `gmaxd`
and ran `gmaxd serve`.

### How the earlier runs were measured

- **Homes.** Every run has its own `HOME` and `GMAX_HOME` in a scratch folder,
  with copies of the same model and grammar files and the same
  `config.json`: `modelTier` small (384 dimensions), `embedMode` cpu,
  `workerThreads` 4 (gmax's default on 24 cores). Both sides pick ONNX
  intra-op threads with the same formula (`onnxThreadsFor`; 4 here) and load
  the same ONNX Runtime (onnxruntime-node 1.30.0). The daemons run with the
  user unit's environment (`GMAX_DAEMON_IDLE_TIMEOUT_MS=0`,
  `MALLOC_ARENA_MAX=2`, `LANCE_IO_THREADS=4`) and no CPU quota; maintenance
  timers are left at their defaults on both sides.
- **Projects.** The gmax repo (indexed in place, read only), express 4.21.1 and
  lodash 4.17.21 (a fresh copy per home, since the edit test changes them).
- **One client for both daemons.** Indexing, search, the edit test and the
  restart are driven over the daemon socket by `bench.mjs`, so only the
  daemon differs. Client times (`gmax --version`, `gmax search --agent`, MCP)
  run each side's own client.
- **Memory and CPU** are read from `/proc` for the daemon's whole process tree
  (Node's embedding workers are child processes), including the CPU of
  children that already exited.
- **Load.** Before each run the script waits for the 1-minute load average
  to drop under 4, with 1 wait budget of 10 minutes per run shared by the
  gates before each block (at most 180 s for a later block). A run whose
  first gate fails does not start. The load and the top 3 other CPU users are
  recorded with every sample (`data/*.jsonl`, fields `gate` and `ctx`).
  `chart.mjs` counts only blocks whose own gate passed and lists every block
  with its load in `results.md`. Node and Rust runs alternate.
- **Edit test.** 100 `.js` files spread over express and lodash each get a
  new function with a unique name; a file counts once a search for that name
  in its folder returns the new chunk. Files in folders gmax never indexes
  (`dist`, `vendor`, `*.min.js` and the rest of `DEFAULT_IGNORE_PATTERNS`'s
  folder names) are left out of the pick.
- **Checks.** Every timed answer is checked: search answers `ok`, MCP calls
  have no `isError`, and the Rust client's calls to Node (hand-offs) are
  counted through a logging `GMAX_NODE` shim; all were 0.

## Results

For the current harness, see the [December 16 follow-up](2026-12-16-followup/README.md).
The observations below belong to the historical setup.

No paired block in that earlier run met the load limit. The [block log](results.md) shows the
load before each attempt. A later attempt waited ten minutes at loads of
6 to 22 and did not start. The single Rust chunk count in the generated
table has no Node counterpart and measures volume, not throughput.

### Historical hook timings

The [earlier project README](https://github.com/reowens/grepmax/blob/1e37845a0c05781c5ba1f4974aa9f44c7d39a436/README.md#node-against-rust)
reported 15 invocations per hook on each side, with matching output.
Values are median time with the maximum in parentheses. These direct
calls excluded npm setup and launch. The original repetitions are absent
from the checked-in data, so these summaries cannot establish variance
or performance on the release candidate.

| Hook             | Node           | Rust          |
| ---------------- | -------------- | ------------- |
| `pre-grep`       | 20.0 ms (24.0) | 4.6 ms (6.1)  |
| `activity`       | 27.9 ms (31.3) | 4.7 ms (4.9)  |
| `subagent-start` | 23.1 ms (44.1) | 8.2 ms (21.9) |
| `cwd-changed`    | 39.1 ms (43.5) | 8.3 ms (10.6) |

### Single observations under load

The same README recorded these preliminary observations. The
[client file](data/clients.jsonl) contains only the Rust side, and the
[search file](data/search.jsonl) also lacks Node observations. The first
three rows below survive as historical summaries without paired raw data.

| Measure                                    | Node     | Rust   | How it was measured                 |
| ------------------------------------------ | -------- | ------ | ----------------------------------- |
| CLI start                                  | 538 ms   | 7 ms   | 1 run, at a load average of 4 to 40 |
| MCP server start                           | 214 ms   | 7.7 ms | 1 run, at a load average of 4 to 40 |
| MCP server memory                          | 87 MB    | 29 MB  | 1 run, at a load average of 4 to 40 |
| Daemon peak memory, indexing the gmax repo | 1,959 MB | 735 MB | 1 run, at a load average of 4 to 40 |

Both [indexing runs](data/index.jsonl) reported 1,108 files indexed.
The one-minute loads at the start were 34.61 and 36.25, far above the
limit of 4. Node did not record a chunk count for this project. Preserve
these observations for context only.

The [live daemon chart](charts/live-24h.svg) shows cgroup memory and CPU
during different workloads. The Node series has only 25 samples. It
cannot support a matched 24-hour comparison.

The edit test of round 1 found 88 of 100 files: the 12 it missed were in
lodash's `dist/` and `vendor/` folders, which gmax never indexes. The pick
now leaves those folders out.

## Files

| File | What it does |
|---|---|
| `bench.mjs` | `starts` times paired launches, `run` measures a full workload, `paired-search` compares indexed stores and `idle` samples watched projects |
| `hooks-timing.mjs` | runs the hooks harness's timing mode and records its table |
| `live24h.mjs` | copies the numeric fields of the live daemon's 24 h records |
| `dump-queries.mts` | writes `queries.json`, the 116 eval queries |
| `chart.mjs` | writes `data/results.json`, `results.md` and `charts/*.svg` |
| `lib.mjs` | homes, the socket, `/proc` sampling, the load gate |
| `2026-12-16-followup/data/` | Updated Rust and pinned Node measurements, per-file and per-process samples, and focused test results |
| `2026-12-16/data/` | Baseline measurements before the shutdown and watcher changes |
| `data/` | historical observations |
