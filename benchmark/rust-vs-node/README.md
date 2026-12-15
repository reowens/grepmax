# Node against Rust

Measurements of gmax's Node implementation and its Rust implementation, both
at commit `02fa28a0`, on 1 machine: a 24-core Linux workstation (61 GiB of
memory, Node 26.13.1). The Node side is this repo's `dist/bin.js` run with
`node`. The Rust side is the release build of `crates/gmaxd`, called through
a link named `gmax` for the client; its daemon starts the way the user unit
starts it, `gmax watch --daemon`, which reads `config.json`'s `gmaxd` key and
execs `gmaxd serve`.

## How it was measured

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

None yet. No block has run behind a passing gate: round 1 (Node's gmax
repo index; Rust's gmax repo index and its express and lodash round) ran
under 1-minute loads of 4.3 to 36 and is listed in `results.md`'s load table
but not counted. The next round waited 10 minutes at loads of 6 to 22 and did
not start. The load came from other work on the machine: other sessions'
test, typecheck and guard runs and the live gmax daemon (about 0.45 cores
steady, up to 2.75). `results.md` and `charts/` are written by `chart.mjs`
from `data/`; a chart with no counted data is not drawn. The live 24 h
records (`charts/live-24h.svg`) are uncontrolled, and Node's file has 25
samples only.

Still to run, in order: express and lodash rounds n1, n2, r2, r3 and n3
(`run --only express,lodash --rest gmax,express,lodash`, n1 with `--reuse`,
the rest `--from-snap`); a quiet gmax repo index per side (`--only gmax
--index-only` as n4 and r4, then r4's express and lodash round with
`--reuse`); the idle window with the hooks timing beside it.

The edit test of round 1 found 88 of 100 files: the 12 it missed were in
lodash's `dist/` and `vendor/` folders, which gmax never indexes. The pick
now leaves those folders out.

## Files

| File | What it does |
|---|---|
| `bench.mjs` | `run`: 1 daemon run (index, search, edit, restart, clients); `idle`: the idle window |
| `hooks-timing.mjs` | runs the hooks harness's timing mode and records its table |
| `live24h.mjs` | copies the numeric fields of the live daemon's 24 h records |
| `dump-queries.mts` | writes `queries.json`, the 116 eval queries |
| `chart.mjs` | writes `data/results.json`, `results.md` and `charts/*.svg` |
| `lib.mjs` | homes, the socket, `/proc` sampling, the load gate |
| `data/` | raw data, 1 JSON line per sample |
