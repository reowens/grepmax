---
type: plan
status: partial
created: 2026-10-29T13:06:23Z
updated: 2026-12-06T01:13:25Z
surfaces:
modules:
  - src/lib/workers/orchestrator.ts
  - src/lib/index/batch-processor.ts
  - src/lib/index/index-config.ts
domain:
audience: internal
parent_plan: docs/plans/gmax-delivery.md
related_plans:
related_docs:
  - docs/remote-embedding-worker.md
current_state: >
  The independent builder-1 comparison passed coverage and lost 0.0257 in overall reciprocal rank against an allowance of 0.0200. Production embedding runs on linux-host.
next_step: >
  Follow the builder-1 rollout's independent-stage traces for the top-position losses before a live route trial.
summary: "Dell one-shot and M4 Pro reusable hybrid embedding measurements completed. Production routes locally."
---

# Remote background embedding

## Remote embedding stopping point

The [independent December evaluation](assets/pro-embedding-query-quality-20261205/studio-independent-results.json)
keeps production embedding on linux-host. builder-1 found all 24 linux-host answers and 1 additional
answer. Its overall mean reciprocal rank dropped by 0.0257 against an allowed
drop of 0.0200. The [rollout plan](gmax-studio-rollout.md#independent-evaluation-of-the-passage-ranker)
records the 2 largest rank changes and the replay command.

The [passage-ranking replay](assets/pro-embedding-query-quality-20261205/studio-passage-ranking-results.json)
recovered both builder-1 misses on the latest 32 questions and all 4 documentation
answers on each index. It preserved all previous top-ten hits across 96 known
questions. The [rollout plan](gmax-studio-rollout.md#documentation-and-missing-answer-repair)
records how the candidate recovered the missing answers.

The [fresh builder-1 comparison](assets/pro-embedding-query-quality-20261205/studio-fresh-results.json)
keeps production embedding local. Both rankers returned 21 of 32 answers on
linux-host and 19 on builder-1. Each returned 1 of 4 documentation answers. See the
[builder-1 rollout](gmax-studio-rollout.md#fresh-evaluation-and-local-routing-decision)
for the 2 lost passages, the compiled candidate and the verified rollback copy.

The December 2 UTC Dell Node 26.13.1 handover returned one validated hybrid result and confirmed terminal cleanup. The request returned 384 dense dimensions, 48 pooled dimensions, and 25 ColBERT tokens. That check had no paired local output. The November timing and parity comparison below remains the evidence for the local-routing decision. The run and launcher repair are recorded in the Platform dependency refresh plan.

### M4 Pro reusable hybrid server results, November 19 UTC

The private Apple Silicon server returned both first and warm hybrid results on the same process using MLX Granite Small on Metal and ONNX ColBERT on CPU. linux-host received every row through the private tunnel. Four requests were submitted across two server windows; three complete responses reached linux-host. Production routes locally.

| Same 16 Gmax chunks | Launch through first valid result | First request after readiness | Second request | Total linux-host CPU in window |
| --- | ---: | ---: | ---: | ---: |
| builder-2, ONNX Granite + ONNX ColBERT | 7.491 s | 1.051 s | Incomplete response | 0.479 s, including failed request and cleanup |
| builder-2, MLX Granite + ONNX ColBERT | 10.709 s | 1.430 s | 0.353 s | 0.448 s, including both requests and cleanup |
| Saved local linux-host ONNX reference | 2.340 s | — | Unmeasured | 2.388 s for one fresh process |

The warm MLX request used 0.0146 CPU-seconds on linux-host. Server processing occupied 0.324 seconds. The Mac's peak aggregate physical footprint was 1.28 GiB and MLX reported a 792 MiB peak Metal allocation. These counters can overlap. The Mac guard observed at least 19 GiB available. Both Mac process groups and linux-host cgroups drained, and linux-host's owned swap peak was zero in both windows.

All 5,871 token IDs matched linux-host. Every returned MLX field was identical between first and warm requests. On the builder-2, switching Granite from ONNX to MLX left all ColBERT outputs identical; the worst dense cosine between the two builder-2 configurations was 0.990772. Against linux-host, the worst MLX dense cosine was 0.984553, pooled cosine was 0.997949 and individual token cosine was 0.950511. The builder-2 ONNX baseline also differed from linux-host (worst dense cosine 0.991979). No ranking comparison ran in this experiment.

The first ONNX window shut down before linux-host finished reading its second response. The server now keeps the tunnel endpoint available until an authenticated completion acknowledgement after the client validates both responses. The MLX pair exercised this fix. Its warm latency is promising for repeated work. Startup cost, the missing ONNX warm result, and the fresh-process local reference limit comparisons.

Private linux-host evidence: `~/.local/state/gmax-remote-source/pro-server-16-1Vo9PQRc/{onnx,mlx}/` contains the request receipts, outputs, agreement reports and host guards. The MLX directory also has both request timings. `~/.local/state/gmax-remote-source/pro-host-9btXcgrn/` contains the scoped launch procedure and host cleanup proof. The two windows used the prepared Granite Small and ColBERT models, frozen Python environment, Mac arm64 runtime and original 16 source chunks identified below.

### Saved-output rank stability, December 5 UTC

Rank stability differed across hosts even when token IDs matched. The offline screen used the 16 saved linux-host ONNX document embeddings as fixed probes, with the same 15 other chunks in each candidate arm. All 16 chunks came from `src/lib/index/chunker.ts` at `eb6b11bc`. Each saved batch matched the source text digest and linux-host token IDs. The screen used dense and pooled cosine, and direct token MaxSim on saved signed bytes dequantized by `scale / 127` with the verified ColBERT skip list. MaxSim used document-token probes and direct sums of maximum dot products. Ties used original chunk index.

| Candidate comparison | Dense top-1 changes / shared top-3 / shared top-5 | Pooled top-1 changes / shared top-3 / shared top-5 | Token MaxSim top-1 changes / shared top-3 / shared top-5 |
| --- | ---: | ---: | ---: |
| linux-host to Dell, November pair | 0 / 48 / 80 | 0 / 48 / 80 | 0 / 48 / 80 |
| linux-host to builder-2 ONNX | 3 / 45 / 66 | 8 / 34 / 59 | 3 / 44 / 66 |
| linux-host to builder-2 MLX | 4 / 41 / 65 | 8 / 34 / 59 | 3 / 44 / 66 |
| builder-2 ONNX to builder-2 MLX, linux-host probes fixed | 4 / 42 / 75 | 0 / 48 / 80 | 0 / 48 / 80 |
| builder-2 MLX first to warm, linux-host probes fixed | 0 / 48 / 80 | 0 / 48 / 80 | 0 / 48 / 80 |

Top-1 changes count probes out of 16. Shared top-3 and top-5 count candidate overlap summed across probes, with maxima of 48 and 80. The builder-2 ONNX and MLX runs had identical pooled and token vectors. Their differences against linux-host are therefore shared across both builder-2 configurations. For the four dense top-1 changes from linux-host to builder-2 MLX, the baseline winner's lead over the runner-up ranged from 0.000055 to 0.008085 cosine.

The screen ran on linux-host from saved files without model inference or a service call. One file's document neighborhoods provide a diagnostic for mixed-host vector changes. User-query relevance remains open. Before considering offload, compare fixed, same-generation linux-host query features against both candidate arms across a representative multi-file corpus with labeled answers. Capture per-query ranks, top-k losses and gains, and MRR at a fixed cutoff. A steady-state speed claim still requires a warm local-worker baseline. Production routes locally.

Private linux-host evidence is under `~/.local/state/gmax-remote-source/saved-rank-20261205-8fnhQzb6/`. The replay script and receipt record input hashes, source chunk ranges, every per-probe ranking and top-1 margin. SHA-256 of `rankings.json` is `111b0146495213b625d9f5d6b6376a5c9b82eb6a888eed615fae78f5646e096e`. The November Dell exact control and December 2 Node smoke retain their separate evidence above.

### builder-2 retrieval-quality comparison preparation, December 5 UTC

The [question and model manifest](assets/pro-embedding-query-quality-20261205/cases.json)
contains 32 labeled Gmax searches with answers in 32 files. It includes 26
natural-language code questions, two exact-symbol controls, and four
documentation questions. Every answer span was read from the pinned
`d6ba39063ea058a9046537ed34926e4ab4a15a09` source. The 94-file candidate
corpus also includes related code and documentation that can compete with the
labeled answers. The fixture SHA-256 is
`12e04e3b9465f321c12dabec08a7c46ef23f1b294a6c3bd074b08ac8980651b2`.
The original two spans for `reuse-text` and `poll-exit` crossed chunk
boundaries. Narrowing them left every answer in a non-anchor chunk.
Before scoring the builder-1 comparison, inspection of the chunker's zero-based
line numbers further narrowed `reuse-text` to lines 24–25. The questions and
corpus were identical. The scoring manifest SHA-256 is
`2fc3cefde75a2b1b1b3d4630ca0a3f7b4e84b49bedbaa7cf7484af1ff3116369`.
The 2,584-row chunk artifact SHA-256 is
`425079304226e709f5c0878b89bb9baf48229b52f3919784cac87432762ed2bd`.

#### Freeze the inputs before scoring

1. Materialize the manifest's complete set of tracked TypeScript files and
   additional paths from its Git commit in a disposable checkout. Hash the
   concatenated UTF-8 lines sorted by path. Each line contains the
   repository-relative path, a tab, lowercase SHA-256 of the Git blob bytes,
   and a newline. Verify each answer span SHA-256 against the original
   inclusive lines with their line terminators.
2. Prepare all chunks once with the pinned Gmax chunker, grammar bytes and
   normal prepared text, using one fixed logical root in embedded paths.
   Freeze each row's stable ID, relative path, inclusive lines, chunk index,
   anchor flag, exact embedded-text SHA-256 and ranking metadata. Before
   inference, verify each answer span appears intact in at least one
   non-anchor candidate row and record the matching IDs. Use the full row set
   in every arm. Record identical batch boundaries, ordered text digests,
   and request partitioning within the existing byte and row limits.
3. Capture each exact query once on linux-host with CPU Granite Small and ONNX ColBERT
   using the pinned generation and normal query encoder. Preserve its
   single-query dense preprocessing and the ColBERT query entry point with
   the 32-token query expansion. Freeze `query-features.json` with
   `schemaVersion`, `fixtureSha256`, `sourceCommit`,
   `generationFingerprint`, and an ordered `queries` array. Each entry has
   `id`, `querySha256` of the exact UTF-8 query, the encoder's `dense`,
   `pooled_colbert_48d`, `colbert` and `colbertDim`, plus the exact
   ColBERT `input_ids` and `attention_mask`. Check one entry per question,
   finite values, 384 dense values, 48 pooled values, and 32 rows of 48 token
   values with 32 integer IDs and 32 attended mask entries. Hash the complete
   artifact after writing. Reuse the same bytes for every search arm.
4. Check the exact ONNX weights including Granite's external data, tokenizer
   and config files, and ColBERT skip list against the manifest. Check builder-2
   MLX's Granite revision and snapshot inventory digest using the existing
   builder-2 MLX snapshot verifier. Record the actual source, lockfile, model
   inventory and native runtime digests on each host. The generation
   fingerprint establishes compatibility across backends. The file digests
   establish the input bytes. The manifest values come from the saved linux-host
   preparation and builder-2 readiness receipts under
   `~/.local/state/gmax-remote-source/`.
5. Collect linux-host ONNX, builder-2 ONNX, and builder-2 MLX document vectors for the identical
   chunk texts. All arms use ONNX ColBERT. Verify coverage, finite dense and
   pooled vectors, exact document token ID sequence, valid scales and
   signed-int8 lengths, and bind every output row to the frozen input ID.
   Save the dense, pooled, packed token, scale and token-ID artifacts with
   digests. Keep ranking metadata and lexical content fixed in disposable
   tables. The earlier 16 saved document probes are an independent
   diagnostic.

#### Quality decision

Use the same pinned Gmax `Searcher`, lexical index coverage and native
scorer on linux-host for all arms. Supply the saved encoder return values through
the searcher's injectable worker and call the existing model-free
`rerankColbert` when its normal policy activates. Use exact vector search,
the normal automatic rerank policy, a limit of 10, a maximum of three hits
per file, and the same disposable project scope with no seeds or extra
filters. Record the resolved ranking knobs and verify matching lexical
retrieval across the arms. The document vectors are the intended change.
Record actual rerank activation and stage outcomes. Missing inputs, degraded
searches or conflicting provenance leave the comparison incomplete.

An answer earns the rank of the first returned non-anchor chunk whose exact
relative path and inclusive range contain its frozen evidence span. A miss
is recorded as null and scores zero reciprocal rank. Report rank per query,
gains and losses at ranks 1, 3, 5 and 10, and mean reciprocal rank (MRR) at
10 for the combined set and each case group. Retain the returned top-10 IDs
and inspect every newly missed answer against the saved stage membership.

The linux-host baseline must retrieve at least 24 of 32 answers at rank 10 or
better, including at least two of the four documentation answers. Below
that floor the screen is inconclusive. Compare each builder-2 arm independently
with linux-host. A candidate passes this screen only if it loses zero baseline
top-10 hits and its MRR@10 falls by at most 0.02 overall and at most 0.05
within either the code or documentation subset. Improvements elsewhere
cannot offset a newly missed top-10 answer. This is a small within-repo
screen. Retain local routing when the screen is incomplete or fails.
A pass supports subsequent evaluation. Steady-state speed requires its own
warm local-worker baseline and selected resource window.

#### Separate 81-file Mac ColBERT indexing experiment

The committed [Mac harness](../../scripts/colbert-eval/index-screen.cjs)
expects `docs/measurements/colbert-backend-wave1-20261023/bundle-v4/sources.json`
and its `sources/gmax/` tree. It uses the 81 entries marked `candidate` and
checks the source-file hashes before execution. The historical
[corrected bundle receipt](colbert-backend-evaluation.md#wave-2-independent-review)
records SHA-256
`67add9647140e2b4843d79e9b1153fab1b9079fc4a05561ca1d9c1ff454e100b`
for its `result-manifest.json`.

The run root recorded in the [Mac experiment notes](../../scripts/colbert-eval/MAC-SMOKE.md)
is `docs/measurements/colbert-mac-smoke-20261023/`. Expected inputs include
`venv/bin/python`, `requirements.lock`, `inputs.json`, `model/`,
`index-models/`, `index-grammars/`, and `index-host.json`.
The prior Mac record confirms preparation and a stopped attempt. The two
private roots are absent from this Linux checkout and a bounded local
lookup found no alternate copies. Present availability on the Mac remains
unverified. The [ColBERT plan](colbert-backend-evaluation.md#current-disposition--deferredunselected)
keeps the experiment deferred. It compares ONNX CPU with MPS ColBERT on
released v0.26.96 indexing code, holding Granite CPU fixed. It has no
completed warmup or timed indexing pass and supplies no result for the
builder-2 Granite backend comparison above.

### December 5 P3 versus Pro indexing timing

A paired disposable-store screen used the same 16 non-anchor chunks from
the frozen corpus and the LanceDB 0.42.1 candidate. linux-host ran ONNX Granite and
ColBERT locally. The builder-2 ran Granite on Metal and ColBERT on CPU, sending
results back to linux-host through the private tunnel. Each measured request included
encoding, any transport, and the append to an already-created LanceDB table.

| Phase | linux-host local | builder-2 offload |
|---|---:|---:|
| First batch after readiness | 1.643 s | 1.235 s |
| Warm batch | 1.227 s | 0.384 s |

The builder-2 processed the warm request in 0.350 s. Both arms wrote all 16 rows,
and ColBERT token IDs matched. The minimum corresponding dense-vector
cosine was 0.9753. linux-host's maximum owned RSS was 510 MiB, with zero owned swap.
The builder-2's maximum physical footprint was 1.20 GiB. Both guards confirmed
cleanup. The first builder-2 attempt stopped before inference because the staged
JavaScript needed the Gemma contract file alongside it. The corrected
attempt used the completed linux-host timing without rerunning that arm.

The 3.2× warm result applies to this one batch. Retrieval quality on all 32
labeled queries and sustained indexing throughput remain open. Production
embedding remains local.

### December 5 builder-1 timing

The builder-1 used the same pinned models, 16 chunks, MLX arm64 runtime and
LanceDB 0.42.1 candidate. Its job account rejected SSH port forwarding with
`administratively prohibited: open failed`. The offload attempt ended before
submitting an embedding request. The same fixture then ran within a guarded
builder-1-owned process group, using local loopback and a disposable store.

| Phase | builder-1 encoding | builder-2 encoding | builder-1 encoding and local write |
|---|---:|---:|---:|
| First batch after readiness | 1.720 s | 1.168 s | 1.738 s |
| Warm batch | 0.278 s | 0.350 s | 0.290 s |

All 16 rows were written and ColBERT token IDs matched the builder-2. The maximum
absolute difference between corresponding dense-vector elements was 0.000981.
Peak builder-1 footprint was 1.12 GiB and both builder-1 cohorts cleaned up. The
builder-1's compute took about 20% less time on the warm sample, with a slower
first batch. This first run measured only builder-1-local execution.

The transport follow-up found two existing builder-1 routes. The tailnet
service answered its health request as EmbeddingGemma 2. The Platform
`embed-batch` lane targets Darwin ARM64, but the fixed Gmax entry creates an
ONNX runtime. Neither route serves the Granite Metal and ColBERT CPU pair
used in the builder-1 timing. The job account still has a recorded SSH
forwarding refusal. No inference was dispatched in this transport follow-up.

#### linux-host-to-builder-1 end-to-end timing

The follow-up used a fixed, two-batch job over the builder-1 job account's
existing SSH command channel. It did not require port forwarding. builder-1
computed the same 16 embeddings with Granite on Metal and ColBERT on CPU.
linux-host received the vectors and wrote them to a disposable LanceDB index.

| Warm batch, including transport and the index write | Time |
|---|---:|
| linux-host local | 1.227 s |
| M4 Pro offload | 0.384 s |
| builder-1 offload | 0.322 s |

The builder-1 spent 0.279 s encoding. It saved 0.905 s versus linux-host local and
0.062 s versus the recorded builder-2 arm. The three arms matched row and token
IDs. Both ends confirmed process cleanup, and linux-host recorded zero owned swap.
The temporary builder-1 runtime was removed. Production still routes locally.

#### P3-to-Studio retrieval quality

The paired screen scored all 32 labeled queries with the pinned Gmax
Searcher, identical query features from linux-host, and separate disposable
LanceDB tables. Both tables held the same 2,584 chunks across 94 files.
The document token IDs and lexical retrieval matched across arms.

| Result | linux-host local | builder-1 offload |
|---|---:|---:|
| Answer in the top 10 | 19/32 | 19/32 |
| Answer ranked first | 6/32 | 4/32 |
| Mean reciprocal rank at 10 | 0.2875 | 0.2476 |

The screen is inconclusive because linux-host retrieved fewer than the 24 answers
required to validate the baseline. The builder-1 also lost one linux-host top-10 answer
and gained a different one. For `poll-exit`, the answer was second on linux-host.
It dropped out of builder-1 vector retrieval, remained second in lexical
retrieval, and was excluded by the three-results-per-file cap. For
`dead-lease`, the builder-1 moved the labeled answer from outside the top 10
to third. Automatic reranking ran on 10 linux-host queries and 9 builder-1 queries.

linux-host captured the queries once. An operation guard observed supervisor swap
after document batch 143 and cleaned up its no-swap workload. The first
144 complete batches were retained and the final 18 captured in a fresh
guarded window. Both disposable stores completed scoring, and the builder-1
runtime and model copies were removed. The comparison artifact SHA-256 is
`6cc4759d33ba9fefd82f55c6322f03ad24a32cc0569162ceebf906c721f8ef50`.
Keep production indexing local. A rollout decision needs a representative
baseline that clears the retrieval floor.

##### Local baseline diagnosis

Replayed the 13 linux-host misses from the saved query vectors and disposable
index. All 13 reproduced their original top ten. Full stage traces
explained where the labeled passages dropped out.

| What happened to the labeled passage | Cases |
|---|---:|
| Ranked outside the final ten | 7 |
| Dropped before final scoring after comparing pooled vectors | 2 |
| Dropped when combining keyword and vector candidates | 1 |
| Outside both retrieval lists | 1 |
| Excluded by the three-results-per-file limit | 1 |
| Suppressed as an overlapping passage | 1 |

The benchmark missed valid evidence for `definition-boost`. Both systems
returned the explanatory comment at rank two, but the frozen label expected
the implementation farther down the same file. The comment independently
answers the question. Counting it after the fact gives 20/32 for each
system, still below 24/32. The original scores and rollout rule remain
the decision record. For `fts-complete`, the file overview suppressed the
answer-bearing passage. The overview's displayed excerpt omitted the
completion condition.

Most misses occurred after retrieval. Investigate final ranking first
with this set as development evidence. Use fresh questions from actual
search workflows, with equivalent source passages labeled up front, for
the next rollout decision. Keep the ten-result window, three-per-file cap
and 24-answer floor fixed for that comparison.

## Plan to improve linux-host search and decide on builder-1 offload

**Goal.** Improve the results people see in Gmax and find out whether the
builder-1 can speed up background indexing while preserving those results. The
builder-1's one warm batch took 0.322 s end to end versus 1.227 s on linux-host. The
quality comparison is still inconclusive. The first change to investigate
is how strong keyword matches lose rank after retrieval.

### 1. Find the smallest ranking fix

- [x] Reuse the two disposable stores, the 32 saved query encodings, the full
  traces for the 13 linux-host misses, and the pinned Searcher. Keep the old results as
  the control. For the seven passages that reached final ranking, record the
  keyword rank, vector rank, combined score, any rerank score, structure
  penalties, and final rank. Put the labeled passage beside the results that
  displaced it. Check `remote-custody` first. Its answer led keyword search and
  ended up 33rd in final scoring.
- [x] Compare the current behavior with one targeted change at a time in the
  disposable replay. Start by preserving strong keyword evidence through final
  scoring when a candidate has weak or missing vector support. Use the same
  scoring scale for candidates with and without a rerank score. Confirm the
  traced scores support that change before writing it. Evaluate the separate
  overlap issue with `fts-complete`: a file overview should not suppress an
  answer-bearing body when the displayed overview leaves that answer out.
- [x] Keep the smaller change that recovers evidence on the development set
  without losing its previously found answers. Compare rank and count before
  and after, including named-symbol lookups, documentation preference and
  archive/history behavior. Keep the normal ten results and three-per-file cap.
  Look at earlier candidate cutoffs only if the final-ranking changes leave
  those misses as the leading cause. If neither change helps, retain current
  ranking and use the traces to identify the next cause before editing.

The seven traces reproduced the same results. On three reranked misses,
the expected passage had only a fused score, leaving it around 0.03–0.06
after scoring while the tenth result scored 18–30. For `remote-custody`,
reranking was off, and the first keyword result finished at 33.
Reciprocal-rank normalization restored
`skip-tokens` but lost `ignore-change`. The targeted documentation keyword
bonus and the file-overview change restored zero top-ten answers. All three
stayed at 20/32 after crediting the previously verified alternate passage.
Retained the current ranker. The next development check should preserve
keyword-only passages at the pooled candidate cutoff before trying another
final-score adjustment.

### 2. Verify on fresh questions before choosing a host

- [x] Freeze 32 fresh questions drawn from actual Gmax workflows before
  looking at their rankings. Include four documentation questions,
  named-symbol lookups, and natural-language questions about code behavior.
  Label all equivalent passages that contain enough text to answer each
  question. Check that the indexed chunks contain the credited passages in
  their displayed excerpts. Keep this set out of ranking development.
- [x] Freeze the exact ranker, corpus, models and settings before the run.
  Encode each question once on linux-host and reuse those encodings with two
  disposable indexes. Build one from linux-host document vectors and one from builder-1
  document vectors. Reuse the saved vectors for unchanged inputs. Verify
  matching chunk IDs, keyword results and token IDs. Run the same focused
  comparison for both arms, then save per-question ranks and any lost answers.
- [x] Apply the existing limits. linux-host must find at least 24 of the 32 answers
  in the top ten, including at least two of the four documentation answers.
  The builder-1 must lose zero linux-host top-ten answers. Its mean reciprocal rank at
  ten may fall by at most 0.02 overall and 0.05 within either the code or
  documentation group. A weak linux-host baseline keeps the result inconclusive. A
  builder-1 quality loss keeps production local even if the speedup holds.

The [frozen questions](assets/pro-embedding-query-quality-20261205/studio-holdout-cases.json)
were authored from Gmax workflows and checked against rendered excerpts
before scoring. They are source-backed examples. linux-host and builder-1 reused the
same 94-file corpus and fixed document vectors, with exact search and
identical lexical results. linux-host found **16/32** answers in the top ten,
including **1/4** documentation answers. builder-1 found **18/32**, including
**2/4** documentation answers. builder-1 gained three and lost `no-reuse`,
which linux-host had ranked seventh. Mean reciprocal rank rose from 0.2643 to
0.2785. The result is **inconclusive** under the 24/32 linux-host floor. The builder-1
also missed an answer linux-host found. [Per-query results](assets/pro-embedding-query-quality-20261205/studio-holdout-results.json)

### 3. Verify the route that would run in production

The fresh quality check did not clear the baseline floor. Leave route
qualification and the canary pending until a new comparison passes.

- [ ] Once quality passes, use the fixed Platform job to carry the builder-1's
  Metal Granite and CPU ColBERT workload. The experiment used a bounded job
  over SSH, and the current production entry runs ONNX. Bind the prepared
  builder-1 runtime to the reviewed source and exact model files. Keep the
  existing private transport, request validation, cancellation, and cleanup
  rules. Foreground queries and all index writes stay on linux-host.
- [ ] Run a bounded disposable indexing trial through that route. Use the
  same input for linux-host local and builder-1 offload. Compare total time through the
  write and linux-host CPU cost for repeated batches. Include an ordinary update and
  a worker refusal or interruption. Confirm the affected file stays queued,
  previously committed rows remain searchable, and a retry after confirmed
  cleanup writes the file once. A single warm batch does not establish the
  cost of running the production route.

### 4. Roll out and roll back

- [ ] After both checks pass, select the release and one canary project.
  Background embedding is currently a global setting. Use a separate Gmax
  instance and disposable copy for the first canary, or add an explicit
  per-project setting before enabling a live canary on the shared daemon.
  Save the current configuration and index state. The dependency release
  separately needs qualified Lance 15 helpers.
- [ ] Advance only after the canary shows the speedup with stable search and
  no growing queue or failed files. If search regresses, work stalls, or
  cleanup is uncertain, restore local routing. Wait for confirmed remote
  cleanup before resubmitting. Restore the saved index or re-embed affected
  files locally if the new vectors must be withdrawn. Decide about a full
  reindex only after the canary shows whether existing and newly embedded
  rows can safely coexist.

**Earlier cutoff follow-up.** Reserving one, four, or eight places for
keyword results in the pooled candidate list did not add or lose any
top-ten answers. Every variant stayed at 20/32 on the development set.
The cap and final ranking were held fixed. Neither `seed-cutoff`
(keyword rank 81) nor `paused-read` (keyword rank 413) could receive
those reserved places. No variant was promoted to a new quality
comparison. [Replay results](assets/pro-embedding-query-quality-20261205/studio-keyword-cutoff-results.json)

The [builder-1 rollout plan](gmax-studio-rollout.md#fresh-evaluation-and-local-routing-decision)
owns the fresh evaluation and the decision to keep production on linux-host.

### Apple Silicon server comparison design

**Decision.** Can a private, reusable embedding server on the builder-2 return complete Granite Small and ColBERT results with lower linux-host CPU use and competitive end-to-end latency? The reference is the saved 16-chunk linux-host run below (2.34 s elapsed, 2.388 linux-host CPU-seconds including guards). linux-host keeps foreground queries and all index writes.

**Existing evidence.** The [Mac backend evaluation](colbert-backend-evaluation.md#historical-recenter--registrations-recovered-indexing-retry-pending) already measured warm ColBERT document and query inference, replayed stored outputs and screened 30 labeled questions. Warm batch-16 document inference favored MPS, individual queries favored ONNX, and both document backends retrieved 28/30 labeled answers in the top ten. The 81-file indexing experiment never reached a timed pass. MPS ColBERT and the existing MLX Granite dense server are separate implementations. None of those runs establishes linux-host-to-Pro hybrid service performance.

| Proposed owner | Work and handoff |
| --- | --- |
| Mac worker and containment | Confirm the named builder-2, native arm64 execution, scoped worker admission, private authenticated access, cached model identities and available memory. Prepare a loopback endpoint behind an owned tunnel, one request in flight, fixed model selection and bounded shutdown. Preserve other sessions and registration files. Hand the launch and cleanup procedure to the sole run owner. |
| Embedding runtime | Prepare two explicitly identified hybrid configurations behind the same request contract. Baseline: current production ONNX CPU Granite and ColBERT in reusable sessions. Apple GPU candidate: existing MLX Granite dense endpoint with the same ONNX ColBERT. Bind model and tokenizer identities, preserve row order and return dense, pooled, packed tokens, scales and token IDs. Keep candidate results isolated from production indexes. |
| linux-host client and measurement | Reuse the exact 16 real source texts, digest and saved local outputs from the paired comparison. Implement the bounded client path and timing capture. This agent alone runs live requests after both preparation owners hand off. Record startup, first and warm request latency, linux-host whole-unit CPU, server processing time, host memory including observable Metal allocations, and confirmed shutdown. |

**Shared proposed execution budget.** One focused experiment invocation. Run the two configurations consecutively in fresh owned server windows. For each, time startup through readiness and the first valid response, then send the identical batch once more to the same process. Four requests total, 16 chunks each. Verify session/model reuse, actual device/backend, input hash and terminal cleanup. Compare warm request latency separately from cold startup. Capture each arm's full linux-host CPU cost and its warm request cost separately. Keep the existing 180-second window, two-core CPU budget, 2 GiB owned memory cap and 8 GiB host floor. linux-host uses its no-swap guard. The Mac owner must establish what the native guard can account for on unified memory before admitting the GPU arm. If an arm cannot be contained or its cached model is unavailable, record the specific gap and finish the other admissible work.

**Decision rules.** Require all 16 rows, finite unit dense/pooled vectors of the expected dimensions, exact token IDs and valid packed lengths/scales on every response. Report exact agreement and worst per-row deviations from the saved reference; compare cold and warm outputs as well. For MLX dense, report cosine and absolute drift separately from the unchanged ColBERT outputs. Treat dense drift as a reason for a subsequent retrieval-quality decision before any index uses it. Favor the service for further evaluation only if the warm path beats the recorded local elapsed time and reduces linux-host CPU on a comparable boundary. Otherwise keep local routing and identify the measured bottleneck. A single paired sample supports a screening decision only. An MPS ColBERT port, sustained throughput trial and production rollout are separate proposals.

### November 19, 2026 UTC — paired comparison on Gmax source

**Keep background indexing local on linux-host.** With 16 chunks, the maximum for one normal client request, sending work to the Dell added 118.83 seconds of elapsed time and consumed 0.259 more linux-host CPU-seconds including the guards.

| Same 16 inputs | Local linux-host ONNX | linux-host client using Dell |
| --- | ---: | ---: |
| Command elapsed, including model or client startup | 2.34 s | 121.17 s |
| Total linux-host CPU, entire systemd unit including guards and descendants | 2.388 s | 2.647 s |
| linux-host command and descendants only, user + system CPU | 2.31 s | 2.24 s |

Gmax's chunker produced 97 chunks from `src/lib/index/chunker.ts` at `eb6b11bc`. The sample took 16 evenly spaced positions including both ends and used the indexer's formatted embedding text (20,205 UTF-8 bytes total). Both arms consumed identical texts and matching model files. Each ran once in a fresh process under the same linux-host limits. The local arm used the CPU Granite Small and ColBERT implementations. The remote arm used the normal linux-host client and verified Windows runtime. Timing excludes shared input preparation and index writes. A running local indexing worker may already have loaded its models.

All 16 dense vectors, pooled vectors, token ID sequences, packed int8 vectors and scales matched exactly across 5,871 tokens. The Dell native job occupied 30.30 seconds, including runtime validation, inference and disposal. Both linux-host arms passed their guards, the Dell confirmed terminal cleanup, and the client released custody.

The earlier one-chunk request spent 96.0 seconds outside its reported 29.7-second native job. The transport log recorded 25.0 seconds of synchronization (including 9.4 seconds for job code, 10.0 seconds for the transfer ownership check and 1.3 seconds uploading), 24.1 seconds starting the run, 3.7 seconds fetching the run log and 2.6 seconds removing the run. Approximately 41 seconds remain outside those named intervals. The full-batch request also spent about 91 seconds outside its native job. Upload bandwidth alone cannot explain this latency. These two observations do not establish sustained throughput or builder-2 performance.

Private linux-host evidence: `~/.local/state/gmax-remote-source/compare-16-ptUCa0qG/` contains the input selection, runner, per-arm times and guards, and `agreement.json`. Normal client terminal receipt: `~/.gmax/remote-embedding-records/4e980c48-0797-41a5-ae29-9f75f1b85130/terminal.json`. Worker transport log: Platform `tmp/gmax-jobs/009d38d4aca44b0f826b9d27832b890c.transport.log`.

### First normal Dell completion

**On November 19 UTC, the normal linux-host client received and validated one hybrid embedding from the Windows Dell in 125.7 seconds.** The worker used Granite Small and ColBERT from the verified cache for runtime `eb6b11bc` and generation `8e2958f0`. Production indexing continues to use its local route. The builder-2 has no embedding qualification from this run.

The single synthetic chunk returned a 384-dimensional dense vector, a 48-dimensional pooled vector and 25 ColBERT token vectors (1,200 packed bytes). The dense and pooled norms were both within 0.000001 of 1. The native job ran for 29.7 seconds and reached 750 MiB peak committed memory. The client accepted the result before its 180-second deadline and released custody. Both linux-host guards drained and removed their cgroups, with zero owned swap and zero cleanup errors. This run measured one cold request. It did not compare against local inference or establish steady-state throughput.

| Evidence on linux-host | Receipt |
| --- | --- |
| Client result and outer guard | `~/.local/state/gmax-remote-source/current-handover-BRssjWDJ/{inference,sender-guard}.json` |
| Normal terminal response, worker identity and inner guard | `~/.gmax/remote-embedding-records/d7e9992f-f0ed-40b2-bc55-342f8ebbf829/{terminal,identity,guard}.json` |
| Worker result | Platform `tmp/gmax-jobs/2bf485d9eed146b294ef6dcedbab3396/result.json` |
| Result artifact SHA-256 | `8cd3e7762107cab74fcfff9477397a19665bb151da9a821b57bde1838933ae36` |

### October 30 baseline

The goal
remains one background dense+ColBERT offload path while linux-host keeps foreground query
encoding, parsing/reuse, revision validation and the authoritative Lance/FTS writer.
The source is integrated locally, unreleased and not production-activated.

| Boundary | Retained result | Checked-in evidence |
| --- | --- | --- |
| Prepared Windows cache | Full hash, native PE, readonly/access and alias verification passed in 40.202s: 17,642 files, 1.2539 GB hashed, 37,046 ACL checks. e025 manifest/DC7 runtime/7d2 dependencies and models are reusable. | Preparation summary (private record) |
| Matching-model execution | 2 historical requests: the first failed before model entry; the second loaded dense+ColBERT and produced 1 validated row (384 dense, 48 pooled, 25 tokens/1,200 packed bytes). | Actual model result and limits (private record), validated output summary (private record) |
| Normal client handover |Still incomplete. The original client reported a task-wait timeout. Artifact recovery did not retroactively pass the request or accept expired output into live state. Native final resource flags/peaks were discarded by the old timeout branch and cannot be inferred from project exit0. | Original client outcome (private record), complete receipt (private record) |
| Ownership and cleanup |Exact task Missing, owned processes/children/reservations 0, local sender lock removed and custody reconciled; all local groups removed. linux-host sender guard passed 163.598s with zero owned swap/OOM. | Cleanup (private record), custody (private record), local guard (private record) |

### Contracts and ownership references

- [Gmax private worker boundary](../remote-embedding-worker.md) owns the fixed
  request, offline cache, factory and linux-host/worker division of responsibility.
- Source integration and commit map (private record)
  connects the protocol, sender, executor, model cache roots and worker adapters.
  [Local worker tasks](gmax-local-workers.md) covers developer build/test/package
  tasks, not authorization for production embedding or a new inference budget.
- [Linux operational guard procedure](../../CLAUDE.md#guarded-local-operational-commands)
  and revision 5 source/evidence (private record)
  cover the owned linux-host controller. No actual recovery event was observed; the earlier
  running-process missing-VmRSS cause remains unknown. Persistent/malformed/
  permission/identity errors still fail closed.
- In the separate **Platform repository**, `scripts/lib/gmax-embedding-worker.md`
  (section `Gmax stopping point and evidence ownership`) links the fixed transport,
  Windows/Mac native boundaries and its operating procedures. Platform
  the host's worker-pool plan owns roster/admission; the host's memory-guard plan
  owns compiler containment, whose non-Linux refusal is compiler-only;
  the host's session plan owns the host and quiet-profile/WOL closure.
  These are repository-qualified paths, not links assuming a shared checkout.

### Remaining state as of October 30

The file-URL loader correction was exercised successfully. Source-only fixes
Platform `bb58acef91`/`541ef86a5e` and Gmax `ca02405` retain timeout/native evidence;
Platform `3c9b477355` separates the unchanged native cutoff, receipt tail and
artifact tail inside the same 180s and shares artifact metadata/stream deadlines.
Those post-run fixes have not been exercised. Recovered vectors alone do not
establish normal completion or production activation/release readiness. The 18 historical fake passes and
prior passed Gmax compile cover their recorded sources, not these later repairs.
No new tests, Gmax compilation or syntax checks ran in the latest request batch.

The Mac adapter exists but its route is not admitted. MLX remains dense-only,
optional and deferred; it is not a qualified ColBERT replacement. Numerical/
bitwise parity, sustained operation and fan/noise/performance benefit are not
established by this one recovered result. SSH lifetime, ACL/private replacement,
cache-root and loader repairs are retained history, not fresh preparation gates.
Earlier possible shared-hardlink ACL effects remain unmeasured; no broad reset ran.

Public/linux-host Gmax 0.26.110 remains the delivered baseline, with health confirmed only
at its [retained handover](assets/mcp-cleanup-release-20261029/isolated-guard/completion.md),
not rechecked here. Power-saver and NetworkManager WOL persistence are complete;
Ethernet/PCI wake state was retained, while driver/BIOS/physical wake acceptance
is untested. The Platform host/guard notes own the separate compiler-OOM
correlations; power-saver is not shown to have caused that interruption. This
closeout changes no host, service, cache, client, index or production route.

### October 30 continuation, selected November 19

Only when the user later selects it, one end-to-end owner uses the verified
unchanged assets and committed terminal-handover fixes to demonstrate **one normal
bounded client completion**, retaining its exact native result and cleanup.
Count setup/capture, native execution, collection and cleanup within the existing
180s; retain 2 CPUs, 2 GiB, 8 GiB floor, local fresh memory.max/swap0/oom.group1 and
Windows owned Job Object protections. Changed identities require their applicable
integrity/access checks. Do not restart full cache installs, the 18 passing tests,
Gmax compilation, a broad profile or local reference inference by default.
Ordinary in-scope fixes/records need no milestone approval loop once selected;
a resource/deadline/metric/containment or cleanup failure still stops and drains.
No release, continuous activation, Mac/MLX work, new agent or operational batch
is selected or queued by this saved continuation. Pending saved prompts remain
untouched. The sections below are retained dated history, not parallel work queues.

### November 19, 2026 UTC: linux-host admission stopped before dispatch

The selected one-request continuation stopped at 02:27:09 UTC on linux-host. The sender guard recorded `memory controller not delegated` before starting the client (`commandStarted: false`). The transient unit requested delegation and placed the supervisor in a subgroup, but its parent did not expose the enabled memory controller the guard requires. No inference request reached the Dell, and the guard reported zero cleanup errors. The October Windows timeout remains the most recent dispatched result.

linux-host receipt: `~/.local/state/gmax-remote-source/normal-handover-AkTh3iyS/sender-guard.json`. The next setup step is to verify memory-controller delegation inside a fresh, operation-owned unit without submitting a request. Preserve the original refusal and all sender limits.

### November 19, 2026 UTC: empty linux-host admission verified

The new `scripts/guard-local-unit.sh` starts a uniquely named user service, places its supervisor in a subgroup and enables the memory controller for children of that service. The first wrapper invocation exited before launching the guard. Disabling systemd argument expansion preserved the shell's unit-identity check. The corrected invocation admitted `/usr/bin/true` with a 2 GiB memory limit, zero permitted swap and grouped OOM handling. The payload exited zero, the cohort drained, and the guard removed its cgroup with zero cleanup errors. Receipt: `~/.local/state/gmax-remote-source/guard-empty-pX2Ik0iF/guard.json`. The Dell client completion is still pending.

### November 19, 2026 UTC: normal Dell failure receipt returned

linux-host submitted one request (`a907cad4-16ef-4351-8a6c-2a5539bb6ad7`). The Dell worker exited 75 with `remote embedding artifacts: prepared identity differs` and produced no artifact. Its terminal failure and confirmed cleanup returned within 110.2 seconds. The sender guard passed, both local cgroups drained and were removed, and the client released custody. The outer operation recorded the failed client exit. This run establishes delivery of a failure receipt; successful vector handover remains open.

The same prepared manifest and runtime commit (`dc7f3b03`) were used as in October. The request identities differ only in the artifact digest: October `6bda6006…`, current sender `a3498f4a…`. The preprocessing definition hashed by the current sender changed for both Granite and ColBERT. The next compatibility step is to align the prepared worker runtime and assets with linux-host's current embedding generation before another request. Keep the identity check intact. linux-host receipts: `~/.local/state/gmax-remote-source/normal-handover-S1ExXqPO/` and `~/.gmax/remote-embedding-records/a907cad4-16ef-4351-8a6c-2a5539bb6ad7/`.

### November 19, 2026 UTC: current Dell cache prepared and verified

The Windows job prepared 10 model files and 16,818 dependency files from Gmax runtime `eb6b11bc`. The frozen install initially hit a Windows access error in the shared pnpm store. Platform `f9cc5f0b25` uses a per-lockfile store and copies the package files so sealing this cache does not affect another installation. The successful attempt exited zero and released its reservation.

The verifier bound the cache to the committed lockfile, Windows Node version, model generation, preparation marker and producer receipt (Platform `5f346b28ec`). It verified 17,776 files totaling 1,271,828,606 bytes and both AMD64 ONNX Runtime binaries. The manifest SHA-256 is `8162750f9a1ed9d59b59e31313fc20a43eb2cf7814f20147bdab972905f71ebf`. The native job confirmed cleanup, the verifier removed its temporary files, and the linux-host guard drained and recorded zero owned swap. linux-host evidence is in `~/.local/state/gmax-remote-source/current-preparation-mzREv8ZB/`, including `prep-store.json`, `ready.json` and their guard receipts.

## Windows cache verified; one request failed before model loading

Exact current outcome, fixes and cleanup (private record) records collector revision5
(`628aa37`), corrected atomic rename (`f2b1c74c2e`) and full verification of17,642
files in40.202s. Exactly1 embedding request/native bridge job ran, but Node rejected
the Windows `--import` path before the prepared entry/model load. The sender
separately hit its180s deadline. Mandatory native/task/reservation/process/local
cleanup is confirmed; no second request ran. Loader file-URL correction
`349c4604f6` is source-only/unexercised. Prepared dc7/e025 runtime/deps/models are
retained, production offload remains inactive, and no numeric/fan claim is made.
The18 fake passes/once-passing Gmax compile were reused; no new tests/compile ran.
Earlier sections and failed receipts below are dated history, not current readiness.


### Proposed continuation after the deadline stop

> Historical c6b83ef proposal, subsequently selected. Its actual outcome is in
> [the current stopping point](#remote-embedding-stopping-point); it is not a queued batch.

The goal is one working background dense+ColBERT offload path, with foreground
query encoding and authoritative parsing/reuse/Lance/FTS writes staying on linux-host.
Windows preparation is **verified**, not an unfinished cache-install task. The
remaining critical path is actual use of loader correction `349c4604f6` and
sender setup/result collection fitting the existing total180s. One earlier
request reached a native bridge job but loaded0 models and returned0 vectors.

The next proposed batch is finite and is **not authorized by this docs recenter**:

1. Before another live attempt, inspect only the fixed sender's existing reuse,
   setup and collection paths against the retained transport timings (private record).
   Only95.144s remained after job-code completion,38.914s at native-task start,
   and16.417s at actual native launch. These boundaries do not identify each
   call's cost. Select verified source/archive/cache reuse and the corrected
   file-URL command, rather than blindly repeating that sequence. Reuse e025/DC7,
   unchanged7d2 dependencies and model generation; do not restart installs,
   transfers or a separate full verification by default. Required per-job checks
   must still fit the same deadline. Changed identities require the applicable
   integrity/access checks; a directory or marker alone never proves validity.
2. Once that batch is expressly selected, one end-to-end owner submits exactly
   **one** small real request with1–2 short synthetic chunks through the complete
   linux-host sender/Windows executor/result path. Its selected dense+ColBERT model load
   is part of that future selection. Setup, transport, execution, result capture
   and cleanup share the absolute180s, without phase resets. Preserve hard2GiB,
   CPU2, nice10/below-normal,8GiB floor, local swap0/oom.group1 and Windows owned
   Job Object custody. No warmup, paired/reference arm, local model load, new
   test suite or Gmax compiler rerun is proposed; retain the18 historical fake
   passes and prior compile with their recorded source coverage.
3. Retain the exact request/runtime/model/tokenizer/manifest/output identities;
   validate actual vector shapes, finite values, normalization, token/packed
   ColBERT bounds and terminal cleanup. No fresh reference inference or numeric
   parity claim follows from sanity checks. Complete in-scope ordinary fixes,
   confirmed cleanup and records within the selected owner window without
   milestone approval loops. A resource/deadline/essential-metric/containment or
   cleanup failure still stops and drains; no unchanged retry or limit increase.
4. Commit the resulting source/records locally and state whether a real embedding
   result succeeded. No publication, continuous background activation, Mac route
   admission, MLX work or model migration is included.

Public/linux-host Gmax0.26.110 remains the deployed baseline, last confirmed ready/open/
active in its delivery record and not rechecked here. This feature is local,
unreleased and inactive. Power-saver and WOL configuration/persistence work are
complete and unchanged; physical wake/BIOS behavior is untested. The noise
workaround is separate from offload, with no new acoustic/performance claim.
The Mac adapter exists but its route is not admitted; current MLX is dense-only
and optional/deferred. Collector revision5 had no recovery event in actual use;
the earlier running-process missing-VmRSS cause remains unknown. Native/loader
source fixes have only their stated coverage, not an implied rerun of the old
18 cases or compilation. No live work is running, and no operation starts from
this proposal.

## Replacement corrected; required process-metric safety stop

Exact error, source correction and cleanup (private record) record ReplaceFileW
code5 and the implemented atomic owned-handle rename. The subsequent operation
stopped on missing VmRSS for a running owned PID before the new native path.
Cleanup confirmed remote processes0, temporary files removed, and corrected
runtime hashes retained. No inference, model load, test/compiler rerun or
activation occurred. Essential metric enforcement is the specific blocker;
there is no automatic unsafe retry or new milestone approval requirement.


## SCP continuation: corrected runtime delivered, interrupted with inference0

Actual operations, fixes and custody (private record) record successful SCP delivery
and corrected runtime dc7/e025 materialization. Ordinary access/ACL errors were
corrected with confirmed cleanup, retaining all caps. The last native attempt
failed at owned private hardlink replacement; its Win32 code remains unknown.
Native cleanup is confirmed; tool interruption prevented local guard8 final
receipt. No inference/model load, test/compiler rerun or activation occurred.
Continue this same selected outcome from the exact checkpoint, not a new
permission gate; no automatic duplicate inference or unsafe retry is allowed.


## Selected final verification and conditional hybrid job

Exact outcome, identities and cleanup (private record): **STOPPED: verification did not pass; no inference**.
Verification operations1/1; conditional embedding submissions0/1.
The prepared ColBERT cache-root defect was corrected before live work; the
actual raw-TS/manifest input repair and single-pass verifier retain all hashes,
resource and custody limits. Historical18 fake cases/compile were reused.
Remote runtime remains old25c/cdf1: the correction did not execute.
The timeout was controller input handoff, before verifier/native compile.
SCP payload correction is source-only/unexecuted.
No automatic retry, activation, publication, Mac work or host changes follow.
The earlier three-run section below is historical and was not rewritten.


## Three-run selection: runtime generated, final verification timed out

Ledger, exact hashes and outcome (private record) record2 passes and1 timeout:
owned input ACLs/readback and native runtime materialization passed; final
read-only/hash verification did not return. Manifest25c5da2e… binds10 model and
16704 dependency files, but final native-DLL/alias/permission readiness is
unconfirmed. All3 runs are consumed, with no inference/test/compiler rerun.
Owned cleanup completed after one failed lookup; failures remain immutable.
Post-timeout verifier fixes/metric fixtures are source-only, not rerun. No
automatic fourth operation, activation or release is authorized.


## Second preparation: dependency marker complete, runtime access blocked

Exact second-attempt evidence (private record) records successful matching dependency
resume/marker publication, then EPERM opening the staged input. The separate
local guard first trigger was missing VmRSS; it stopped and drained safely.
Owned task/reservation cleanup completed. Two preparation attempts are consumed;
no third attempt, inference or activation ran. Input-ACL source correction is
unexecuted; runtime/native-DLL/manifest/read-only readiness remains incomplete.


## Prep-only continuation: captured output collision, cleanup complete

Latest exact evidence (private record) records source staging/reuse and one native
preparation attempt returning `EEXIST` before dependency work. Cleanup and
reservation release completed; local groups were removed with zero owned
swap/OOM. No inference, tests or compilation ran. The empty-output handling
fix is committed source-only, unexecuted. Matching runtime/native DLL/manifest
and read-only verification remain incomplete. No automatic retry follows.


## Ratified owner window: assets staged; preparation stopped, inference 0

Complete owner evidence and source commits (private record) records 10 exact model files
(161.6 MB) staged/hash-checked, followed by one preparation controller stopped at
its 180-second guard. Buffered logs reached native setup with 27.8 seconds left;
actual native invocation/result and partial cache effects remain unconfirmed.
There was no second preparation attempt and no model inference.

Final cleanup passed after two failed identity lookups: no matching owned task,
process or lease remained, and the exact stale local marker was removed. All
local cohorts were removed with zero owned swap/OOM. Failed receipts remain failed.

The kernel cap, asset producer, scoped provenance, absolute-deadline and prelaunch
custody source corrections are committed locally. Post-failure corrections are
unexecuted/untested/uncompiled. Reuse the historical 18 fake passes and corrected
compile with their original coverage; neither was rerun. The matching Windows
runtime/dependency/native-DLL closure, final read-only cache and one real hybrid
result remain unqualified. This failed guard closed the window: no automatic
retry, release or activation. Power-saver/WOL and unrelated work are unchanged.

## Earlier continuation proposal (historical; subsequently ratified)

Finite six-step continuation and agent briefs (private record) assign a source-first
Platform native-launch owner and this sole end-to-end operator. The launcher
cause remains unknown; repaired error capture must expose the actual failure.
The proposal separates source, dependency, native/runtime and model keys so
logging-only changes do not trigger a dependency rebuild. It also identifies
necessary fixed-sender kernel-cap wiring, not an optional review gate.

Proposed later execution ceiling:2 preparation attempts, second only after an
actionable ordinary error/correction and proven terminal cleanup with passing
guards; ANY resource/guard/capture/cleanup failure stops. Exactly1 inference
job, no warmup/reference arm. Retain180s and all hard caps. Reuse the passing
compile/18 fake cases, with no default rerun. No agents or live operation start
now. Dell preparation/native compatibility remain unresolved; Mac/MLX, release,
production activation, power/WOL and unrelated work stay outside this proposal.


## Exact source reused; bounded native preparation result remains uncertain

The selected investigation/resume ran no tests or compilers and reused the
retained18 fake passes/production compile. One bounded marker read passed:
old cache `e581d5…` has its older-lock completion marker and no partial marker;
it is **not** the required `7d2a762d…` lock. No current-lock completion or embedding
manifest was observed. Old cache data/permissions were not deleted or relabeled.

Remote markers match the prior3-file archive/input digest: job.cs changed at
09:29:36UTC and source.ready at09:30:37, just before the09:30:41 guard stop.
That places the earlier window in native-helper/source setup, not a proved
slow dependency install. Subphase network/ACL/extraction durations were not
retained; no exact causal timing was invented.

Platform `1adf5426aa` enables verified fixed-packet source reuse, requests SID-form
ACL rules without skipping inherited/explicit writer checks, and selects the
existing2CPU/below-normal/2GiB commit+RSS/8GiB-floor native Job envelope for fixed
prepare requests. These remain dependency-preparation tasks, not model jobs.
Gmax `7e2a3f4` adds `scripts/remote-embedding-prepare.mjs`, requiring the exact
captured prepare packet and owned cleanup proof; it cannot resume inference.

Exactly one admitted continuation reused the **same captured packet**, verified
source digest and staged archive without recapture/retransfer. Normal progress
recorded job-code complete with112152ms remaining and native-task start106098ms.
The local operation returned after89.947s, within180s, but failed with exit75:
**Windows scheduled task exit differs from native result**, plus missing run.log.
It is not a dependency-preparation pass. Peak owned RSS268,361,728B; zero owned
swap/OOM; empty cohort removed with no cleanup errors. Native resource verdict
could not be accepted from the uncertain result. **Inference dispatches/jobs0.**

Cleanup only reconciled the exact reservation/task
`2026-10-30T10-15-17-678Z_run`. It was Missing; task/temp/process removal checks
passed and owned reservation/uncertainty lock were released. Cleanup guard passed,
zero owned swap/OOM, no errors, empty group removed. Partial cache effects from
the native attempt remain unknown; no successful new marker, runtime/model/
manifest closure, token/numeric parity or inference is claimed.

The transport removed task records before checking the returned mismatch and
lost its launcherError/native fields. Platform `2ca68eaa62` now preserves the
bounded launcher error/state/exits and records before uncertain cleanup. This
necessary correction is **source-only/unrerun**; the deleted historical error
cannot be reconstructed. There is no basis to blame ONNX, memory capacity,
package downloads or numeric incompatibility from this missing error.

Exact normalized markers, hashes, phase log, guard/cleanup and returned result (private record)
are the continuation. Private raw PowerShell metadata stays unchanged; the
tracked summary strips provider serialization and retains its original hash.
The current blocker is native launcher/result reconciliation, not source-copy
reuse or an unqualified placeholder. The safety stop remains, with no automatic
extra window, compile/test, model load, inference retry, release or activation.
linux-host power-saver/WOL, old cache, unrelated jobs/dirty/index/history remain preserved.


## Corrected SSH metadata passed; dependency preparation deadline stopped batch

The newly selected resume reused the passing03:34:41 compile and18 fake cases:
**zero compiler/test reruns**. Canonical nonmultiplexed metadata passed in9.317s,
peak owned RSS95,277,056B, normal-exit empty cohort, zero owned swap/OOM and no
cleanup errors. Dell policy was healthy, Node22.23.1/prior dependency cache were
present, and no embedding manifest existed. This is one successful operational
use of corrected SSH, not proof that the historical retained PID was a master.

Exactly one fixed **dependency-preparation** request followed, pinned to Gmax
`fd81c10390abfd08d144ec49e3dc5f7126d9117a`, outer job
`93a6c684473e4137a8b598c611021992`. It hit the unchanged180s local operation
deadline at09:30:41.603910UTC, before any terminal preparation result. Peak owned
RSS412,471,296B; zero owned swap/OOM; the local cohort drained and was removed.
The raw receipt retains cleanupErrors `["operation deadline"]` from its final
check, so this is not an error-free successful preparation. No further
preparation window, retry or inference job was started.

**Failure cleanup only:** the exact owned reservation identified task name
`2026-10-30T09-27-43-200Z_run`; it was Missing with no result. Standard task-removal
checks passed, the owned reservation and matching local lock were released.
A separately identified cleanup-only guard passed in10.564s, peak93,810,688B,
zero owned swap/OOM, no errors, empty group removed. No live task was signalled.
This does not prove whether the native preparation had ever started. Dependency
cache partial effects remain unknown; no successful preparation is claimed.

**Real embedding dispatches/jobs:0.** No prepared embedding model/runtime/manifest installation, model download,
local inference, production route change or store/index operation ran. The frozen
Gmax source packet transfer was attempted; apply completion is unconfirmed.
The exact model assets were found locally for later copying, but no asset hashes
or worker read-only closure were manufactured. Owned private source packet/log
remain for provenance; the generated remote transfer filename was not retained,
so no broad shared-directory cleanup was attempted. No completed manifest exists.

From source, job-code readiness/staging and transfer preflight/SCP/apply could
reuse a full timeout after earlier phases. Platform `22cb207e7a` now clips those
phases to one remaining budget for operation-owned Gmax clients only; ordinary
Platform behavior is unchanged. This necessary correction is **source inspected,
unrerun**, not proof of the exact remote delay. No new compile/test or operational
attempt followed it. Limits, guard source, auth, SSH sharing defaults and other
jobs/settings were not weakened.

Exact requests, source/archive hashes, original receipts and cleanup (private record)
are the continuation record. The current blocker is the actual deadline stop,
not capacity, a failed compile or another retained-SSH-child claim. Preparation
and the single real dense+ColBERT batch remain incomplete. No automatic retry,
release, activation, Mac work or fan/noise/parity claim follows this record.
linux-host power-saver/WOL and unrelated dirty/index/private work remain preserved.


## Operation-owned SSH correction completed locally, unexercised

The selected source-only repair is committed in Platform `6c64097eaf` and Gmax
`fd81c10`. Platform `operationSshWorker` clones the selected identity with an
operation lifetime marker. Central `sshOpts` places `ControlMaster=no`,
`ControlPersist=no`, `ControlPath=none` **before** worker extras/shared defaults;
`transportSshOpts` preserves the original raw defaults for unmarked Platform
callers. No roster, shared option array, process environment or SSH config is
mutated. Authentication, host keys, network admission and deadlines are retained.

Every fixed Gmax task, including preparation, receives cloned identities in
`dispatchGmaxJob`. Policy, probe/status, reservations, staging, task polling/stop,
artifact streams, terminal publication, git/rsync and cleanup use the selected
options. The sender checks the bridge's `GMAX_SSH_LIFETIME` contract before any
submission. Canonical `scripts/remote-embedding-metadata.mjs --worker dell-win`
uses the same clone for **both** policy reads and metadata; future expressly
selected guarded preparation uses this entry instead of the immutable private
failed script. A sender-only change would not have covered that earlier path.

Source/diff/control-flow and whitespace inspection only. Fake fixture source
asserts precedence, unchanged defaults and unclobbered roster objects, but no
fixture, syntax check, compiler, guard, SSH or model invocation ran. The retained
passing compile predates this SSH correction; no new passing runtime claim is
made. The historical failed guard remains failed and its retained PID cause
unproven; it drained the cohort **after failure**, not at normal exit. Guard
limits, first-trigger records, PID/cgroup fencing and empty-cohort requirement
are unchanged. No shared master/socket was killed/removed by this repair.

Dell assets staged0 and inference jobs0 remain. No automatic new preparation
window, retry, test, compile, release or activation is started. linux-host power-saver/WOL,
public110, unrelated dependencies/query work and all other index entries are
preserved. Exact repair receipt (private record) records scope and local commits.


## Dell preparation stopped safely; corrected compilation passed

The selected1–4 operation reached a real cleanup stop before asset staging or
inference. **Compilation now passes; Dell embedding remains NOT RUN.** Exactly
one `node_modules/.bin/tsc --noEmit --incremental false` ran, exit0, under the
fresh verified2GiB kernel cap/no-job-swap gate and canonical revision4 limits.
Peak owned RSS373,993,472B, elapsed1.819s, zero owned swap/OOM, no cleanup errors,
empty group removed. Existing18 fake cases were not rerun. The observed working
HEAD was `3594d8a` (includes an unrelated history-source commit); existing dirty
dependency/query changes were preserved, not staged or hidden. This compile is
not a clean release artifact qualification or a model/runtime result.

A separate guarded prerequisite metadata read used the existing Dell roster,
network-policy admission and standard authenticated Windows transport. Policy
admission succeeded. The read returned job profile `C:\Users\<job-account>`, Node
22.23.1 and one existing dependency cache key, **no embedding manifest**. No
worker cache/model/runtime files, ACLs, helper artifacts or settings were written.
The immutable receipt preserves exact cache identity, not invented asset hashes.

The metadata command exited0, but its guard failed at03:35:57.206UTC with
**`owned descendants retained after command exit`**. Owned cleanup drained the
group and removed it, with zero owned swap/OOM and no cleanup errors. Peak owned
RSS98,353,152B. No further window/retry was opened. **Real inference attempts:0**;
no fixed embedding dispatch, outer inference job or remote reservation was begun.
The local operation/group ID belongs to metadata only, not an embedding job.

Platform `scripts/worker-pool.mjs:193` sets SSH `ControlMaster=auto` and
`ControlPersist=600`; an owned connection master can outlive its command. That
is a source-grounded cleanup hypothesis, **not a proven identity** of the retained
process: the event receipt did not record its PID/executable. No shared master
was killed or transport setting weakened. This is a local owned-lifetime stop,
not proof that Dell is offline, model-incompatible or missing authorization.

Exact logs, cap/guard receipts and metadata (private record) supersede the older
corrected-uncompiled state while preserving all prior failed receipts unchanged.
The remaining continuation is specific: resolve the owned SSH client's lifetime
without changing shared clients, then a separately selected fresh preparation
window can prepare the exact selected runtime (correction `153d6f9`), matching
small384d dense+ColBERT model/tokenizer bytes, Windows dependencies/native helper
and read-only manifest closure before the single still-unstarted real batch.
No automatic retry, extra test/compile, model load, route switch or release is
queued. Numeric/token/native parity and noise benefit remain unmeasured.
linux-host product110, power-saver, WOL, stores, Mac roster and client settings are untouched.


## Recenter: Dell-win first, source complete but runtime unproven

**Historical proposal; selected operation and actual safe-stop outcome are recorded above.**

**On track for the selected source milestone; not ready to publish or claim
working offload.** The goal is background **dense plus ColBERT** inference on a
trusted worker, with local foreground search and linux-host parsing/reuse/source fences,
leases and sole store-write authority preserved. Local remains default; remote
outages never silently move inference back onto linux-host. Quiet operation is a separate
host outcome, not a promised consequence of this feature.

- **Done:** source integration `6346da3`, contained dependency closure `2575c91`,
  real Platform Windows/Mac adapters `49ccde8152` and optional MLX assessment
  `6dbbb3f`. One fake-only invocation passed18/18 across3 files,0 skipped.
  The one typecheck reported3 diagnostics at2 locations; `153d6f9` fixed them.
  `b93a8e9` retains exact evidence. Both payloads had verified hard2GiB/no-job-swap
  protection, zero owned swap/OOM and complete group cleanup.
- **Unverified:** corrected final compilation (no rerun); real fixed transport,
  Windows native helper artifact/prepared runtime, exact model/tokenizer/dependency
  inventories and read-only job-account permissions; real token/numeric parity.
  There has been **no real remote embedding run**. Source stubs are not the blocker.
- **Not selected:** worker/model preparation or downloads, real inference,
  Mac route activation, MLX port, release/deployment, benchmarks or further host
  operations. The passing18 cases will not be rerun automatically.

### One recommended next batch — proposal only

1. Run **one corrected-source production typecheck**, with the same hard2GiB
   kernel cap, no-job-swap and existing CPU/RSS/deadline/host/cleanup limits.
   A failure yields diagnostics and in-scope corrections, not an automatic loop.
2. **Only if it passes**, prepare the existing **dell-win** fixed task using the
   exact committed runtime/lock/dependencies and linux-host's matching published embedding
   generation, model/tokenizer hashes and read-only cache permissions. Determine
   supplied asset availability then; none has been observed here. Necessary
   worker bundle/C# helper artifact preparation is a distinct production runtime
   preparation step, **not a second Gmax typecheck, test suite or hidden native
   qualification campaign**. Include it explicitly in that later batch's scope.
3. Only under later explicit authorization for the exact models/resources, run
   **one small real dense+ColBERT batch**, retaining result identity, token/numeric
   comparison against the matching linux-host representation and terminal/resource/cleanup
   evidence. No broad corpus, matrix, retry, release or permanent route switch is
   implied. Any missing same-artifact comparison input is an exact setup fact to
   resolve, not permission to invent parity or launch a baseline campaign.
4. Record the outcome and stop. No automatic release or further activation.

This is one proposed bounded path through results/docs, not permission to execute
any step now or a new reviewer/audit/export gate. Mac/MLX stay outside the Dell
critical path: Mac source exists, but builder-3 is off and builder-2's xcode/device roster
still does not admit embedding; sampled Mac CPU throttling is not Windows
logical-CPU affinity. Existing MLX is dense-only, not the ColBERT replacement.

linux-host remains this local machine, on completed110 with rollback109. Power-saver's
last retained24 EPP values were `power`; one user quiet report is not a new
acoustic measurement. WOL magic64 applied/saved with `Unsaved=false` and PCI wake
enabled is closed host work; driver/backing-YAML/BIOS/physical-wake limits are
not an urgent test queue. Compiler containment `4434ed5` remains source-only and
separate, not a prerequisite added to this Gmax path. Core8 config/direct8 versus
last parent329/full28, unknown relevance-attempt count and unrelated dirty
Lance/Arrow/query work remain unchanged. No operation starts in this recenter.


## Bounded fake validation complete; diagnostic fixes unrerun

User selected exactly one fake-only Vitest invocation and one production typecheck.
`node_modules/.bin/vitest run --config vitest.remote-embedding.config.mts` passed
**18/18 cases,3 files,0 skipped**. Dedicated setup omits grammar-download global
setup and blocks child-process/native-model APIs. Coverage is fake routing,
protocol, custody, executor cancellation/settlement and dummy artifact/link bytes;
real transport submission, OS adapters, models and stores were not exercised.

The single `node_modules/.bin/tsc --noEmit --incremental false` exited1 with3
diagnostics at2 selected locations. Commit `153d6f9` corrects remote sync's
`classifyFile` status from `present` to `indexable` and replaces `Object.hasOwn`
with target-compatible `Object.prototype.hasOwnProperty.call`. **Neither tests
nor compilation were rerun after these corrections; final source has no passing
compile receipt.** No unrelated compiler errors were reported. Installed
Vitest5.0.5/TypeScript7.0.2 and the existing dirty dependency/query working tree
were retained; this is not an isolated clean-release qualification.

Both payloads ran serially in fresh canonical revision4 guard cohorts. Before
each payload exec, an admission gate verified sole owned membership and kernel
`memory.max=2147483648`, `memory.swap.max=0`, `memory.oom.group=1`. Existing
2CPU/nice10/2GiB aggregate RSS/180s/min8GiB available and containment/OOM/cleanup
controls stayed intact. Test peak owned RSS271,761,408B; compiler365,920,256B.
Both had zero owned swap/OOM, no cleanup errors, empty cohorts and removed groups.
Compiler guard preserves its command-failure first trigger; it was not a resource
stop. No shared cgroup, service, global swap or host setting changed.

Commands, immutable receipts, logs, source hashes and scope (private record) record the
validated head `aba2703` and corrected-unrerun source `153d6f9`. No additional
invocation, remote action, model load, release, activation or push is queued.
Prepared assets/read-only cache permissions, actual daemon delegation, route
admission and real token/numeric/native compatibility remain operator/runtime
inputs. linux-host power-saver/WOL and local-default routing are unchanged; no fan gain.


## Remote embedding source integration completed locally

**Historical source-only closeout; subsequent validation and unrerun fixes are recorded above.**

The selected source/fixture/documentation batch is locally implemented, including
real fixed-task execution paths rather than permanent refusal stubs. Final Gmax
integration is `6346da3`; worker Platform implementation is `49ccde8152` and the
contained hashed dependency closure is Gmax `2575c91`. Source boundaries,
commit chain and remaining operator inputs (private record) are the complete handoff.

Default routing and foreground query encoding remain local. Explicit remote
background routing sends only changed formatted chunks, at most16 per job and
one active remote file. linux-host retains parsing, reuse, source/policy revalidation,
leases and the only Lance/FTS writer. The fixed sender caches committed source
once, persists inner/outer job identity before execution, records native task
identity when returned, clips deadlines and awaits terminal/cleanup evidence.
Unknown cleanup retains custody across controller replacement; no automatic
resubmission or hot local-inference fallback occurs.

Windows uses the existing native Job Object with pre-resume2-CPU affinity,
below-normal priority,2GiB committed-memory bound, sampled aggregate RSS and
8GiB memory floor. Mac has an owned process-group adapter with nice10,
sampled RSS/floor/deadline and average2-core CPU-time throttling, **not affinity
or a hard kernel CPU cap**. Linux no-swap isolation protects only the linux-host sender.
Mac roster admission is unchanged: builder-2 remains xcode/device-only and builder-3 off.

**Source-only completion:** no tests, syntax checks, typechecks, compilation,
builds, model loads, remote probes or activation ran. Fake fixtures are source,
not passing evidence. Exact prepared manifest/model/runtime/dependency bytes,
read-only cache permissions, admitted route and actual native/token/numeric
compatibility remain unobserved operator/runtime prerequisites. No missing
blanket-refusal implementation is being relabeled as a host limitation. No
release, host/config change, push or fan/noise/RSS gain is claimed. Product110,
rollback109, power-saver and completed WOL configuration remain unchanged;
core8 config/direct8 versus last parent329/full28 remains historical evidence.
This source batch is finished; no further operation is started or queued.

## Historical planning and quiet-host context

The [quiet-host recenter](gmax-delivery.md#recenter-quiet-p3-finish-wol-closure-before-optional-offload)
originally put one proposed WOL readback/persistence closure ahead of optional embedding
work. Power-saver was selected again; no new acoustic result or measured
embedding-offload benefit is claimed. That planning snapshot preceded the
completed source-only work above; it is retained as historical context.

The earlier bounded 16-chunk dell-win design below is the prepared v1 proposal,
not an activated worker or a mandate to reload models per job indefinitely.
The user also discussed Mac MLX and proposed agent ownership. Three **proposed**
spins are: linux-host contract/routing/integration; matching-model Mac+dell-win worker
backend; source-only MLX dense+ColBERT compatibility assessment. None is launched
or authorized to load a large model by this documentation update.

Mac is a plausible additional worker, not qualified as compatible. Existing MLX
serves dense vectors only; it does not replace the ColBERT representation. Exact
model/tokenizer/normalization identity and cross-platform numerics still matter.
Persistent model reuse versus the prepared bounded job's cold-load cost remains
a design decision to settle in that selected work, without silently migrating
models or introducing a hot local fallback. The settled linux-host writer, reuse, fencing,
background-only routing and local foreground-query boundaries below remain.
No new backend experiment, release, service or worker activation is queued.

## Decision and evidence

User selected planning on October 29, then selected source implementation. The
source boundaries below are implemented locally; they are not activated-host evidence. The
[delivery plan](gmax-delivery.md) owns shipped state; [local-worker integration](gmax-local-workers.md#source-checkpoint-and-limits)
owns the existing named-machine transport. The separate cooling owner owns fan
and power settings. No cooling, worker, model, service or client setting changes
are part of this documentation batch.

Released 0.26.110/source `920afc5419ea65bc314833a79b6c09600e1cc556` forks local
processes in `src/lib/workers/pool.ts:190`. The child reads/parses/skeletonizes
files, skips reusable chunks and computes dense plus ColBERT representations
in `src/lib/workers/orchestrator.ts:298,374,393`. linux-host's batch processor supplies
reuse keys, revalidates the file after work and writes vectors at
`src/lib/index/batch-processor.ts:648,665,836`. Those ownership boundaries stay.
The MLX client is localhost-only and dense-only
(`src/lib/workers/embeddings/mlx-client.ts:11,245`); changing its address alone
would leave ColBERT on linux-host and would not establish authenticated fleet inference.

The retained passive window, October 29 at 12:44:03–12:44:13 UTC, measured Gmax
at 0.872 core, including its entire child at 0.351 core, versus about 6.26 busy
host cores. Package temperature rose 74→91°C; fan RPM was unreadable. Most host
CPU was not attributed by the two-census process sample. These are not embedding
stage timings, acoustic measurements or a prediction of offload benefit.
Source records: `~/.local/state/gmax-p3-fans/20261029-live/observation.json`
and `guard.json`; no new sample is selected here.

## Chosen transport and first target

Use the existing named Gmax job/artifact bridge, initially **`dell-win`**
(Windows x64), with a fixed new `embed-batch` task. Do not add an HTTP listener,
public endpoint, fleet registry, streaming protocol or arbitrary shell command.
The endpoint is the existing roster identity and authenticated Windows Worker
SSH/job-account path, not a new invented address or credential. The current
roster and its pinned-host/authentication procedure remain authoritative.

Implementation boundary in the separate Platform repository:

- `scripts/worker-pool.tsv:40` lists `dell-win` enabled for named tasks;
  [accepted Gmax Windows source/cache tasks](gmax-local-workers.md#short-windows-cache-and-selected-unit-acceptance)
  establish an existing route, not current idle capacity or inference readiness.
- `scripts/gmax-worker.mjs:49-74` sends an exact frozen packet and fetches named,
  hashed artifacts with `allowFallback:false`; uncertain completion refuses.
- `scripts/lib/worker-windows.mjs:147-153,750` accepts the exact Gmax bridge,
  source closure and job envelope. `scripts/lib/worker-windows-job.cs:185-214`
  creates a memory-limited, kill-on-close job and assigns a suspended child
  before execution. No new transport or interactive remote shell is needed.
- The Linux alternative is deliberately not v1: `scripts/gmax-worker.mjs:39-45`
  refuses an enrolled Linux Worker without a Gmax capability; signed lanes in
  `packages/worker/src/job-contract.mjs:10` and `job-executor.mjs:16-25` admit
  verification tasks, not embedding. Do not disguise inference as a test, use
  an administrator SSH escape, enable a held Mac, or reroute automatically.

The retained Windows verification and real hybrid output are recorded in the
[current stopping point](#remote-embedding-stopping-point). They establish the
selected prepared bytes/access and one matching-model execution, not fresh host
availability, numerical parity or passing normal terminal handover. Do not reopen
completed cache preparation or invent a new endpoint. No new server is required. A metadata-only
`describe` operation reads the prepared runtime/model manifest and files without
creating an ONNX session; it establishes configuration, not loaded readiness.

## Routing, inference and payload contract

1. Add optional typed global configuration
   `backgroundEmbedding: { mode: "local" | "remote", worker?: string,
   runtimeCheckout?: string, runtimeCommit?: string, identity?:
   { generation, artifactDigest, runtimeDigest, colbertDim } }`.
   Missing configuration remains `local`. `remote` also requires an explicit
   reviewed immutable Gmax source checkout/full commit matching the activated
   package and prepared runtime, with its adjacent Platform integration. The
   global npm install does not itself have an adjacent Platform checkout; never
   infer this from daemon cwd or capture an unrelated/private working tree.
   Validate the source/package identity and refuse an absent or mismatched bridge.
   This reuses a selected committed runtime, not a new worktree created by this
   planning turn. `remote` requires the named admitted
   `dell-win` route for v1; unknown names/capabilities refuse. This is only
   background watcher/catch-up `processFile` work and daemon-owned pending-project
   synchronization (`daemon.ts:indexPendingProject`). Pass an explicit background
   route through `syncer.ts:SyncOptions`; the default stays local for direct
   CLI/user-requested full index/rebuild. Foreground query encoding and reranking
   retain their existing local route.
   Do not use this setting as an excuse to start/index another repo.
2. linux-host retains file reads, containment, chunk/skeleton construction, formatting,
   content hashes, reuse lookup and filling, native stores, writes and leases.
   `processFile` carries a background-route tag and task attempt fence from its
   existing caller. Only chunks absent from reuse go remote. A fully reused
   file makes zero remote calls and must not initialize local document models.
3. The bounded executor calls the existing Granite and ColBERT model methods
   with the prepared generation, without adding another inference algorithm.
   Preserve dense normalization, the 256-token Granite limit, the 512-token
   ColBERT document limit, quantization, scale, pooled vectors and token IDs.
   Split parser initialization from model initialization: remote-mode parsing
   must not call the current combined `ensureReady()` and accidentally load
   ColBERT locally. Local foreground query readiness remains independently lazy.
4. Use a versioned data-only request: `protocolVersion`, unique `jobId`,
   `daemonEpoch`, opaque `fileRevisionId`, `attemptId`, ordered `chunkId`s,
   input digest, deadline and exact embedding-generation fingerprint plus
   artifact-contract digest. Each item contains only already formatted document
   text (and a separate dense-input text only where the existing contract needs
   it). No absolute project paths, file contents outside selected chunks,
   credentials, environment, executable/command, native objects or store handles.
5. Initial bounds: 16 chunks per request; 32 KiB UTF-8 per chunk; 512 KiB total
   text and 1 MiB serialized embedding-input envelope; keep the existing separate
   64-MiB Gmax runtime-source cap (≤88 MiB complete base64 packet), never ship
   the indexed Platform source tree as a runtime packet. Split at existing chunk
   boundaries without new truncation. Dense/ColBERT token limits remain exactly
   those above, rather than changing eligibility or model behavior. Reject a
   single oversize chunk as deferred with a reason; do not silently alter it.
   One outstanding remote job across the daemon, one awaiting client request,
   and at most one background file waiting in a local child. Leave other work
   queued in the existing processor, preserving foreground pool priority.
6. Fixed `embeddings.json` artifact: matching IDs/digests/fingerprint, ordered
   results with dense float32 vectors, signed-int8 packed ColBERT bytes in
   canonical base64, positive finite scales, pooled float32 vectors and integer
   token IDs. Dense dimension must equal linux-host generation; token count ≤512;
   packed byte length must exactly equal token count × declared ColBERT width
   from the prepared artifact contract. No duplicate/missing/unrequested IDs,
   extra arrays, NaN/Infinity or malformed base64. Cap decoded result at 8 MiB
   and serialized artifact at 12 MiB; validate before allocation/commit. Do not
   put vectors in the existing small terminal-status/log fields.
7. Inference uses the identical prepared ONNX Granite model and ColBERT int8
   model, tokenizer assets, quantization and pinned ONNX runtime as linux-host's active
   generation. Require the existing generation fingerprint **and** a digest of
   the exact model/tokenizer files, preprocessing contract and runtime revision;
   matching architecture names or dimensions alone are insufficient. V1 refuses
   Gemma/MLX-only generations and unsupported tiers, rather than switching
   models. No corpus migration or re-embedding is included. Float32 conversion
   and cross-OS inference do not imply bitwise parity; actual numeric/token
   parity is unqualified until an explicitly selected real-runtime check.

## Execution, failure and resource ownership

Keep a bounded one-shot job, not a new always-on inference service. Models live
in the worker's dedicated, read-only, prepared model cache; no download on a
background request. They load once per admitted job and are disposed on terminal
exit. Dependency/runtime preparation is keyed by committed Gmax source/lock,
platform/architecture, Node and model-manifest digest. Cache the immutable source
packet bytes on linux-host once per daemon/runtime revision; never recapture the whole
working tree per chunk. Existing frozen-source transfer per job is retained for
v1; its overhead and cold model load may slow catch-up. Persistent model hosting
is not required for this first implementation or silently added as a prerequisite.

The named worker gets one reservation/job, a 180-second total deadline including
transfer/setup/inference/result collection, 2 CPUs and below-normal priority,
2 GiB aggregate owned RSS ceiling and existing host admission/memory floor
(at least 8 GiB free/available by the platform's native metric). Keep the existing
Windows Job Object memory/kill-on-close/deadline protections; add narrowly scoped
embedding-job affinity/priority before `ResumeThread` plus whole-job working-set
sampling, since existing committed-memory accounting is not an RSS equivalent.
A failure to enforce or observe the selected bounds refuses work. This is not
permission to change the worker's global configuration or other jobs.

Mac source uses sampled average2-core CPU-time throttling with nice10, not
logical-CPU affinity or an instantaneous kernel CPU cap. Its memory floor/RSS
and owned-group cleanup are sampled/supervised. Route admission is still absent
from the unchanged builder-2 roster; this does not make the adapter source a stub.

The linux-host transport/controller uses the corrected fresh owned Linux cgroup with
`memory.swap.max=0` before payload exec, existing 2-CPU/nice10/2-GiB/180-second/
8-GiB-floor, containment/OOM/cleanup rules. Apply that isolation only to its own
helper, not the shared daemon/service. Delegation from the actual daemon
launch context has not been established by the earlier agent-owned guard receipts;
missing delegation is a truthful remote-unavailable state, never an unguarded
fork or permission to change the service cgroup. Windows Job Object limits do **not** prove
zero pagefile use: record that platform difference explicitly; no swap-policy,
pagefile or power change is selected. A later Linux target would require its
actual delegated/systemd per-job no-swap enforcement and an admitted capability,
not a fallback or a second transport in this batch.

Use the existing Windows source lock, slot reservations, authenticated host
selection, native task launcher and hashed-artifact collection. Extend only the
exact new task/input/artifact shapes. Cancellation closes the owned request and
uses the existing worker task cancellation/deadline path; retain the slot and
attempt fence until terminal receipt **and** owned job cleanup are confirmed.
Disconnect/unknown cleanup is `remote_unknown`, never an opportunity to submit a
duplicate job. Persist the single outstanding job identity, worker, fence and
terminal/cleanup state in a private bounded record under linux-host
`PATHS.globalRoot/remote-embedding-job.json`, without chunk text or secrets.
Recover that record before admitting remote work after a daemon restart; epoch
changes invalidate returned data but do not erase remote custody. First trigger
and terminal/cleanup evidence stay distinct.

Check remote availability/custody before dispatching parsing work, not after
repeatedly spawning a local child. Do not feed a remote outage into the current
5–60-second backend retry loop (`batch-processor.ts:793`) or the full-sync
`processFileWithRetry` timeout retry (`syncer.ts:378`). Default retries are zero
for a submitted job. Refusal/outage leaves the file pending as `remote_deferred`, with reason and no local-inference fallback or
spawn loop. For unknown completion, retain the outstanding identity and block
new remote submission until terminal reconciliation from the existing receipt
mechanism. Resume deferred work only on explicit operator retry/routing change
or one confirmed transition from unavailable to ready; give it a new attempt ID
only after the prior attempt is terminal. Invalid/partial responses never fill
half a file's embeddings or commit a subset; collect all non-reused chunks for
the current file first. Keep existing file revalidation immediately before write;
a changed/deleted/policy-excluded file or generation/epoch/attempt mismatch drops
the result. Remote completion cannot authorize a linux-host write by itself.

Store leases and filesystem truth remain exclusively linux-host-owned. Remote failure
never closes shared connections or frees a local worker beneath an unresolved
native operation. Foreground local query work remains separate from the remote
reservation. Offload is not a claim that parsing/Lance/FTS CPU or all fan noise
will disappear.

## Implemented source boundaries

1. **Protocol and opt-in configuration:**
   `src/lib/workers/remote-embedding/{protocol,client}.ts` validates exact
   generation/artifact/runtime identities, input/output budgets and attempt
   fences. `src/lib/index/index-config.ts` retains the optional global route.
2. **Background preparation and authoritative writes:** `orchestrator.ts` and
   `pool.ts` carry a parse/reuse-only remote tag. `batch-processor.ts`,
   `syncer.ts` and `daemon.ts` connect watcher and pending-project work, with
   post-result content/policy fencing. Foreground query encoding and direct
   CLI synchronization keep their existing route.
3. **Prepared ONNX execution:** `src/embedding-batch.ts`,
   `remote-embedding-executor.ts`, `remote-embedding-artifacts.ts` and
   `remote-embedding/onnx-runtime.ts` connect bounded input/output to the
   existing Granite/ColBERT math. Exact inventory verification precedes lazy
   offline imports, including a contained hashed pnpm dependency-link closure.
   Cache roots are trusted adapter inputs; the request supplies no paths.
   Models are reused within one job and disposed after native settlement.
4. **linux-host sender and custody:** `remote-embedding/fixed-transport.ts` and
   `scripts/remote-embedding-submit.mjs` call the existing Platform bridge,
   cache a frozen committed source packet, persist outer identity before
   dispatch, map abort to owned cancellation and retain unknown custody.
   The canonical revision5 Linux operational guard is used; its strict metric
   semantics and observed coverage are linked from the current stopping point.
5. **Worker packet, resources and terminal result:** Platform `49ccde8152`
   connects fixed packets, prepared bootstrap, hashed12MiB artifacts and
   Windows/Mac owned-job adapters. Windows affinity/priority are read back
   before resume; Mac uses sampled average CPU-time throttling. Terminal
   cleanup proof, not sender exit, permits custody release. No roster changed.
6. **Fake fixture sources and operator documentation:** routing, executor,
   artifact and Platform fixed-task fixtures were added/aligned as source only.
   README and the worker/source integration notes describe setup and rollback.
7. **Source versus runtime completion:** initial source closeout used only
   scoped source/diff inspection. Later explicitly selected fake/compile/cache/
   real-worker evidence and post-run unexercised repairs are separated at the
   current stopping point. No earlier proposed command is an automatic gate.

## Completion, permissions and remaining facts

Source integration is complete; normal bounded client/terminal handover is not
proved passing. The [stopping point](#remote-embedding-stopping-point) separates
18 historical fake passes, the recorded passed compile, verified cache, one
recovered real hybrid output and later source-only corrections. Artifact sanity
checks do not establish cross-platform numerical parity or continuous readiness.
No new test/compile/model campaign, deployment or activation follows from source
completion. Large-model authorization remains governed by the existing contract;
this document grants none. Keep model/cache identities and the selected native
controls unchanged for any later expressly selected operation.

Existing 0.26.110 deployment/isolated-guard completion remains complete, with its
exact rollback in the [retained receipt](assets/mcp-cleanup-release-20261029/isolated-guard/completion.md).
Core8 is configured and directly advertised; the retained parent catalog check
was 329/full28, not an observed core8 refresh. The failed relevance attempt count
remains unknown, with no retry/reset; unrelated later dependency, ColBERT query,
resource-history and hourly-hook work stays separate. CPU attribution/backend
experiments and cooling settings are not selected by this plan. No current
availability/version claim is added to AGENTS.md or CLAUDE.md.

## Version History

- **2026-11-19T02:54:44Z** Status: active → partial — Verified a normal hybrid client completion against the current linux-host generation.
- **2026-11-19T02:50:03Z** Status: blocked → active — Resumed the selected end-to-end linux-host and Dell handover.
- **2026-10-30T03:37:27Z** Status: awaiting → blocked — Corrected source compile passed. Dell metadata succeeded but local guard found retained descendants after exit; cleaned. No asset staging/inference. No automatic further window or retry.
- **2026-10-30T01:01:00Z** Status: partial → awaiting — Selected source/fixtures/docs integrated locally with Platform49ccde8152 and Gmax6346da3/2575c91. Zero execution; preparation/runtime qualification/activation remain separately unselected, no source stub or automatic gate.
- **2026-10-30T00:32:05Z** Status: blocked → partial — Implementation incomplete, not unavailable-host proof. Real factory/entry/sender committed; worker adapters/terminal/dependency integration continue under SAME approval; zero execution.
- **2026-10-30T00:14:55Z** Status: in-session → blocked — Usable offload incomplete: native Mac/Windows embedding containment, production model/cache/offline factory, sender custody transport and pending-sync remote route are missing. Partial source committed, zero execution.
- **2026-10-30T00:10:17Z** Started (active → in-session).
- **2026-10-30T00:10:17Z** Status: awaiting → active — User selected source implementation only; no test/compile/model/remote activation budget.
- **2026-10-29** Docs-only quiet-host recenter: WOL closure proposed first; Mac/Windows backend and source-only MLX work are proposed, not started. No model load, verification or release selected.

- **2026-10-29T13:07:41Z** Status: in-session → awaiting — Planning complete; implementation, verification and worker activation are not started.
- **2026-10-29T13:07:41Z** Started (planned → in-session).
