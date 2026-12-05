# Disposable IVF-flat comparison

The adapter expands a full 20-question manifest into 35 paired searches on a disposable copy of a shared Gmax store. [Public Gmax labels](gmax-questions.json)

| Scope | Stored path prefix | Language | Pairs |
|---|---|---|---:|
| Gmax repository | `roots.gmax` | All | 10 |
| Gmax library | `roots.gmax` + `src/lib/` | `ts` | 10 |
| Second repository | `roots.platform` | All | 10 |
| Second repository plans | `roots.platform` + `docs/plans/` | `md` | 5 |

`gmax-questions.json` contains the ten public Gmax labels, taken from the first distinct `src/lib/` TypeScript cases in `src/eval.ts`. The runner requires the full manifest supplied separately as `$QUESTION_MANIFEST`. It includes the ten Gmax labels, ten labels from the second repository (five package TypeScript and five Markdown plans), both absolute root prefixes as stored in the snapshot, and both committed source revisions. It also includes `schemaVersion: 1`, the shuffle `seed`, and a `questions` array with each question's `id`, `project`, `text`, `expectedPath` relative to its root, and `support` line range and excerpt. Root prefixes end in `/` and cannot overlap. Admission checks the installed SQL predicate and requires a matching supporting chunk for each scoped case before creating an index.

## Inputs for the selected run

Supply a consistent full copy of the shared store, created with independent writable files or a reflink under an exclusive snapshot procedure. Preserve the stored absolute paths. Set `$RUN_DIR` to the canonical absolute path of the owner-only directory (mode `0700`) that directly contains the copy's `lancedb` directory, outside Gmax homes and both source trees. The copy contains one `chunks.lance` table with the path B-tree and content FTS index. Admission requires that table to be free of any vector index. Record the source copy procedure with the snapshot receipt. The adapter checks the copy's source manifest SHA-256, current table version, row count, vector dimension, index coverage, path labels and file isolation. The receipt supplies the provenance for how the copy and frozen features were made.

Set `$INSTALLED_GMAX_PACKAGE` to the canonical absolute package directory of installed Gmax `0.26.121`. This comparison targets the LanceDB `0.41.0` SDK and matching Linux native package pinned at Gmax source revision `d6ba3906`. The adapter uses that installed package's searcher, intent detection, predicates, LanceDB and ColBERT scoring for both arms. Its runtime checks match the installed Gmax version, the searcher file SHA-256, the packaged Lance SDK's recorded entry digest, and the loaded native package/version. A later SDK needs qualification on its own inputs.

Supply a `snapshot.json` with these fields. SHA-256s are lower-case hex of the exact bytes.

| Field | Value |
|---|---|
| `schemaVersion` | `1` |
| `sourceStore`, `copyMethod` | Absolute original store path and `independent-files` or `reflink` |
| `sourceVersion`, `sourceManifestSha256`, `rowCount` | Original Lance table version, manifest byte digest and total shared rows at that version |
| `roots`, `rootFingerprints` | Objects keyed by `gmax` and `platform`. Copy the prefixes from the full question manifest. Both stamped root fingerprints at the captured version must match `generation.fingerprint` |
| `generation` | The serialized Gmax embedding generation from the capture. Include `tier`, `vectorDim`, `onnxModel`, `mlxModel`, `colbertModel`, `onnxProfile` if stamped, and `fingerprint` |
| `gmaxVersion`, `searcherSha256` | Installed package version and digest of its `dist/lib/search/searcher.js` |
| `sdkVersion`, `nativePackage`, `nativeVersion` | Installed Lance SDK version, matching Linux native package name and version |
| `indexes` | `path` and `content`, each with `name`, `indexedRows` and `unindexedRows` |
| `vectorsSha256` | Digest of the frozen `vectors.json` |
| `skiplistSha256` | Effective production ColBERT skip-list digest, or JSON `null` when absent. The scorer checks `models` under `GMAX_PROJECT_ROOT` or the current directory first, then the shared models directory |

Supply frozen `vectors.json` with `schemaVersion: 1`, `sourceVersion`, `sourceManifestSha256`, `questionManifestSha256`, `embeddingFingerprint`, and `queries`. Each of the 20 entries supplies the question's exact `id` and `text` and the production `dense`, `colbert`, `colbertDim` and `pooled_colbert_48d` query features. Freeze all features from the exact captured generation. Keep a receipt from the approved feature producer. Digests and dimensions tie the supplied bytes to the run, and the producer establishes their model provenance. The adapter uses the supplied arrays and local score computation.

## Execution after selection

Run from the canonical Gmax checkout path with the default production ranking settings. Use Node 22.12 or newer directly under the existing Linux operation guard. The guard requires new receipt and log paths and owns CPU affinity, niceness, aggregate RSS, memory headroom, deadline and no-swap containment. The adapter samples write bytes and free space every 100 ms, checks again at phase boundaries, and reports the physical increase of the copy and the new index. These are sampled stops. The guard receipt is the record for aggregate resource usage and conditions observed during cleanup.

```bash
python3 "$PWD/scripts/guard-local-operation.py" \
  --receipt "$RUN_DIR/guard.json" --log "$RUN_DIR/comparison.jsonl" \
  --cwd "$PWD" --operation ivf-flat-comparison --no-autostart -- \
  node --experimental-strip-types scripts/ivf-flat-comparison/compare.mts \
    "$RUN_DIR/lancedb" "$RUN_DIR/snapshot.json" \
    "$QUESTION_MANIFEST" "$RUN_DIR/vectors.json" \
    "$INSTALLED_GMAX_PACKAGE"
```

The adapter marks the copy as single-use and leaves it in place for inspection. It emits JSON lines for admission, the build, post-append index coverage, actual query plans, both fresh-row controls, each paired result, and the final thresholds. Both arms use the post-append version and the installed searcher's projection, query timeout, FTS, fusion, scoring and top-ten diversification. Each pair checks that FTS results stayed fixed. An unexpected plan, filter leak, absent exact candidate set, failed fresh-row control, changed input identity, or resource stop makes the run inconclusive. Treat results as complete only when the adapter emits `complete` and the operation guard records successful cleanup.

## Preparation evidence

The prepared questions and 10/10/10/5 scope assignments were checked against committed source. Preparation covered source verification and diff inspection. The approved disposable copy, its receipt, frozen vectors and selected run window are pending. Native query behavior, index build feasibility, planner choices, fresh-row visibility, latency and quality outcomes remain unverified.
