# IPC contract fixtures

The daemon is the only process that opens the store. The CLI, the MCP server
and the hooks reach it over its Unix socket with one JSON line per request.
These files record what the daemon answers, so any other implementation of the
daemon can be checked against the same answers.

## The rule

The checked-in JSON is the historical contract. Record deliberate native
protocol or store changes separately and document which expectation changed.
For a separately authorized legacy capture, set `GMAX_TS_REFERENCE` to the
[clean, prebuilt pin](../../../crates/gmaxd/check/cli/README.md) and use an empty
directory outside the committed fixtures. Compare the output before adopting
any changes. The default output is `ipc-capture` in the working directory.

```bash
node --import tsx scripts/record-ipc-fixtures.ts --out "$NEW_DIR"
```

The opt-in check uses the same clean, prebuilt `GMAX_TS_REFERENCE` and
starts a daemon with workers and the small ONNX embedding models.
For offline cleanup, set `GMAX_IPC_CLEANUP_ENV` to a prepared Python
environment matching the reference's maintenance lock. The recorder copies
it into the temporary home and the daemon checks it with `uv`.

```bash
GMAX_TEST_IPC_FIXTURES=1 pnpm test tests/ipc-contract-fixtures.test.ts
```

## What is here

- `commands/<command>.json`: 1 file per request sent. Each holds the request
  and either the `response` line or, for streaming commands, a `stream` with
  the key sets of its progress lines and the full `done` line. Names ending in
  `--error` are the refusal case for that command; other suffixes are variants.
- `sequence.json`: the order the requests were sent in. Later answers depend on
  earlier ones (the second project is removed near the end, `pause` puts the
  daemon in bounded-read mode before the last reads).
- `store-schema.json`: the Arrow schema and index list of every LanceDB table
  after the run.

## How a recording runs

`scripts/record-ipc-fixtures.ts` writes 2 small projects (TypeScript, Python,
Swift and Markdown files whose symbols call each other) under the fixed path
`/tmp/gmax-ipc-contract`, starts the pinned `dist/bin.js watch --daemon` with `HOME` and
`GMAX_HOME` inside that directory, and copies the ONNX models and grammars
there from `~/.gmax`. It embeds on CPU with 1 worker. It never touches the live
`~/.gmax` home, its socket or its store. The LLM is off, and its model, binary
and port point at nothing, so `summarize`, `review` and `llm-*` record their
answers with no model configured. After the last request it sends `shutdown`,
then SIGTERM if the process has not exited after 5 seconds, and reads the
store schema with the daemon stopped.

The path is fixed because chunk text, and so every stored vector and score,
includes each file's absolute path.

## What is normalized

- Temp paths become `<repo>`, `<scratch>`, `<home>`, `<user-home>`, `<tmp>`.
- Pids become `<pid>`, the package version `<version>`, ISO times `<time>`,
  epoch-millisecond numbers `<epoch-ms>`, uptimes `<duration>`.
- Numbers under keys that measure time, bytes or memory become `<number>`;
  CPU counts and the platform become `<host>`.
- Row ids are random UUIDs; each file numbers them `<uuid-1>`, `<uuid-2>` in
  order of first appearance.
- Non-integer numbers (scores, distances) are rounded to 4 decimals.
- `vector.surprises` pairs are undirected; the end with the smaller path and
  line is written as `source`.
- Heartbeat lines are dropped, and progress lines are reduced to their key
  sets, because how many arrive depends on timing.

Scores come from the ONNX models on the recording machine. Another machine or
another embedding backend can round differently, so an implementation in
another language should compare scores with a tolerance rather than exactly.
