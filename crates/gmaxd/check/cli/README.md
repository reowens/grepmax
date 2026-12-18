# Comparing the native CLI with the historical implementation

The six historical comparisons and compatibility checks are opt-in. The
[release procedure](../../../../docs/releasing.md) verifies artifacts. Each
Linux x64 glibc driver takes four explicit inputs. Prepare them separately.
A comparison never builds the reference or installs a package.

| Argument | Input |
| --- | --- |
| `--reference` | A separate, clean checkout of `1e37845a0c05781c5ba1f4974aa9f44c7d39a436`. Use that commit's frozen pnpm lockfile, local dependencies, compiled `dist/bin.js`, `dist/index.js` and JS hooks. Keep ancestor directories free of `node_modules`. |
| `--rust` | Absolute path to the candidate executable matching the platform inventory. |
| `--payload` | Assembled Linux x64 GNU platform directory including `gmax-assets.json`, the binary, bundled ONNX library and other listed files. |
| `--out` | New directory in an existing parent, separate from the inputs. Use a short path for Unix sockets and a different directory per run. Admin and serve require a path under `/tmp`. Serve limits the absolute path to 40 characters. |

For a separately authorized comparison, substitute the driver below.

```sh
node "crates/gmaxd/check/cli/$DRIVER" --reference "$GMAX_TS_REFERENCE" \
  --rust "$PAYLOAD/bin/gmaxd" --payload "$PAYLOAD" --out "$NEW_DIR"
```

| Driver | Observations |
| --- | --- |
| `differ.mjs` | Core CLI output, exit status, daemon state and repeated cases |
| `read/read.mjs` | Read commands, bypass, autostart, tier and MLX requests, worker errors and handoffs |
| `admin/differ.mjs` | Changes to files and modes, downloads, watcher lifecycle, registry refusals and foreground processes |
| `mcp/replay.mjs` | Ordered sessions, individual messages, side logs, cancellation, signals, trailing output and exits |
| `serve/serve.mjs` | HTTP responses, IPC, startup and shutdown behavior |
| `hooks/hooks.mjs` | Pinned JS hooks, snapshots, spawn records, daemon messages, mixed lease chains and independent Droid and OpenCode expectations |

The two admin cleanup cases also take `--cleanup-runtime` and `--uv`.
Point these at an absolute path to the prepared virtual environment for the
reference's locked `lance-maintenance` project and an absolute path to its
`uv` executable. The runner copies the environment into each side's scratch
home and uses offline mode. Missing inputs leave the cleanup cases uncovered.

Read, replay and serve reset scratch state between client passes. Admin and hooks reset their fixtures for each side of each case.
Scratch comparisons other than hooks use the fixed IPC projects under
`/tmp/gmax-ipc-contract`. Keep the [fixture recipe](../../../../tests/fixtures/ipc-contract/README.md),
model and grammar inputs, source revisions and build records with results.
Never substitute an installed CLI or a live store for a missing input.
Live modes access the real home and require separate authorization.
Hooks also support a reference-only capture with `--node-only`, `--reference`
and `--out`.

For a focused recovery, pass `--case-ids <file>` with a JSON array of
the exact `id` strings from one driver's inventory. IDs distinguish
repeated labels. Use a fresh output directory. Do not combine this with
`--only` or `--commands`. Unknown and duplicate IDs fail the run. A
filtered inventory always has `complete: false`. The read and admin
drivers append finished observations to `observations.ndjson` so a timeout
does not discard file, stream and exit evidence. A journal cannot replace
the final inventory.

Read and MCP wait for the scratch daemon's fixture watches to settle
before the daemon-up phase. MCP checks JSON on the original wire bytes
before masking timing fields. Serve compares valid hits including
`metadata.path` and separately expects unverified rows to be removed.
The custom MLX watcher fixture expects an offline backend to defer a
changed file while keeping its retry budget. For unsupported Gemma
profiles, the admin driver checks the refusal, failed files, exit status,
stdout, file changes and handoffs. Rust must omit the reference's
incorrect CPU fallback warning. These cases report an intended difference.

Read `inventory.json` alongside `results.json` or the hooks `report.json`
and logs. A complete inventory describes coverage. Inspect failures
separately. Only rows marked `equal` describe matching pairs. The inventory
records mixed lease chains, independent assertions, expected differences,
reference-only observations, filtered cases, and uncovered cases separately. Shared-daemon observations
establish client agreement only. Keep store, privacy, PDF and watcher
expectations with their independent fixtures.

## Expected changes in native behavior

Use the same pinned invocation and the same native payload for both
ordinary comparisons and cases with an expected change. Keep the
observations from both clients. An `intended` result means the driver
checked the specific change and the remaining behavior. A missing
expectation, an extra effect or a different exit must still fail the
case. Never regenerate expectations from a candidate run.

Core, admin, hooks and MCP use `installationExpectation` in
[inputs.mjs](inputs.mjs) to select the expected guidance. A release
under `lib/gmax/releases` uses direct installation text. Otherwise a
payload with a regular `package.json` uses npm text. The remaining layout
uses standalone text. The reference keeps its original npm instructions.

For admin comparisons, put the checks next to the driver in the module
for guidance, doctor, Droid, adapters or project lifecycle. Each receives
the case, both observations, the file differences and the installation
inputs. Return `null` for cases owned by other modules. For an owned case,
return a reason and a list of failed assertions. Check the full file
changes, including modes, when a command intentionally writes different
files. The driver retains the signal and unexpected Node handoff checks.
The inventory records the helper digests with the driver digest.

The admin driver records `registryWrite` when a case creates or replaces
`projects.json` or changes its metadata. A native write must leave a
regular file with mode `0600`, including cases that omit a full file
snapshot. Leave pre-existing fixture modes alone. When the reference uses
its default permissions, compare the registry contents separately and
keep the original mode difference in `fileDiffs`. Idle registrations
also check the exact status on each side. The unregistered background
watcher must exit and log its refusal before the next fixture can reuse
its registry.

For admin cases with a matching daemon, the fixture advertises the
version of the client under test. Explicit mismatch cases keep their
old daemon version. Foreground watch replies, restart confirmations
and the mismatch notice must each report the exact version from that
side's verified inputs. Compare the rest of the output and effects as
usual. Keep both replies and classify a validated version difference
as intended.

MCP checks the Gmax name and version against each verified input in
`result.serverInfo` and `result._meta["io.modelcontextprotocol/serverInfo"]`.
The [identity check](mcp/server-info.mjs) substitutes only the verified
version in those fields before comparing bytes. The inventory records
both versions and their reply positions. A wrong version fails even if
both peers send it. Protocol versions, IDs, tool output and other fields
stay subject to the existing comparison rules.

MCP records validated changes in `intended.json` and unexpected differences
in `results.json`. Use the session verdict in the inventory. An expected
change in one message cannot excuse another difference in that session.
The cancellation fixture allows a single matching watch lease on either
side of the cancellation boundary. The unreadable-store fixture requires
the public refusal for each affected tool result sent to the model stub.

Keep the four version checks, installation-specific output, native
adapter effects and other intended outcomes separate from paired comparison
counts. A focused run can explain a prior difference. Use a complete
inventory when reporting results for all six groups.

## Tooling and compatibility

Set `GMAX_TS_REFERENCE` to the absolute reference checkout for the
historical exporters, consumer fixture readers, IPC recorder and Node
sides of the lower-level checks. The Linux x64 index, generation, Markdown
and LLM fixture scripts take the native library from the candidate
`GMAX_PACKAGE_ROOT/lib/libonnxruntime.so.1` or an explicit absolute
`ORT` path. The JavaScript package in the working tree supplies no
candidate library for these checks. Run historical TypeScript drivers via
`tsx` with their original arguments. Compare regenerated output in a
separate directory. The native CLI table, MCP catalog and committed IPC
fixtures are maintained explicitly.

`pnpm dev` runs `GMAX_BIN` or the CLI mode of `GMAXD_BIN` (default
`crates/gmaxd/target/debug/gmaxd`). `pnpm build` prepares the local package
entry. [release-draft.cjs](../../../../scripts/release-draft.cjs) creates
the native archives for GitHub Releases and packs one `grepmax` npm package
with their download metadata. Installation fetches only the host's archive.
`pnpm build:tools` compiles shared TypeScript utilities separately.

`pnpm test`, `pnpm test:watch` and `pnpm run test:typecheck` use
[compat.cjs](../../../../scripts/compat.cjs). They require tar, development
dependencies and the pinned Git object locally or in a clean
`GMAX_TS_REFERENCE` checkout. The runner copies the pinned source into a
temporary workspace, then overlays the current `src/` and finally
[`compat/src/`](../../../../compat/README.md). Watch mode mirrors edits
to both trees and `tests/`. This workspace is for white-box checks only.
Comparisons always use the separate clean reference.

Recall, token, seed and graph evaluations whose labels name old source
files use the Git tree at `GMAX_TS_REFERENCE` as their corpus. Use a
matching prepared index and keep each evaluation's search scope and
model settings with the result. Frozen external studies such as IVF
continue to require their own recorded SDK and snapshot identities.
Shared tool launchers and native process tests use an explicit `GMAX_BIN` or the checkout's prepared
`dist/gmax`. No legacy application is shipped in the npm wrapper.
