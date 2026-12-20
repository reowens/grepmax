# Docs

The [P3 performance batch](plans/gmax-catchup-throughput.md#p3-performance-batch-november-18-2026) records the four changes and their focused verification.

## Current stopping point: remote embedding

Start at [Delivery](plans/gmax-delivery.md#remote-embedding-stopping-point) and
[the focused stopping point](plans/gmax-remote-background-embedding.md#remote-embedding-stopping-point).
The [saved continuation](future-sessions.md#saved-continuation),
[private worker contract](remote-embedding-worker.md) and
source/commit integration map (private record)
cross-reference the separate Platform boundary and native operating procedures.
Verified Windows preparation and a real recovered dense+ColBERT result are
complete; normal client/terminal handover is still unproved. See the
actual validation/cleanup record (private record).
No live work, new batch, release or activation is queued. Historical records and
the generated document index below remain unchanged; saved prompts are untouched.

## Earlier delivery snapshot — October 29, 2026 (superseded)

**[0.26.108 is shipped](https://github.com/reowens/grepmax/releases/tag/v0.26.108).**
All selected work through its normal P3 ready/open/active handover is complete,
according to the retained receipts; this docs update performed no live check.
Use the [delivery plan](plans/gmax-delivery.md#current-direction--better-search-results)
and [current handoff](future-sessions.md#current-direction--better-search-results).
The next discussion is one concrete expected file/symbol search miss, separating
candidate absence from ranking with current models. No new implementation or
capture is selected. Fan/throughput/relevance gains remain unmeasured; CPU
attribution, resource history and backend/indexing experiments remain deferred.
The older dated baseline is retained below as history; the generated document
index follows.

## Recorded baseline — October 27, 2026 (superseded)

Gmax provides local code and indexed-Markdown search. Small remains the default.
The [current handoff](future-sessions.md#current-direction--better-search-results)
separates the completed release, dated installed-state evidence and unfinished experiments.

**[0.26.99 is published](https://github.com/reowens/grepmax/releases/tag/v0.26.99).**
The service-aware startup fix passed 97 focused tests and one independent release
review. The original publisher accepted npm but timed out on registry404s;
[verification-only recovery](https://github.com/reowens/grepmax/actions/runs/40509542174)
then skipped publication, verified exact public bytes and completed the release.
Publication is closed; the original run must not be republished.

0.26.99 is also installed on P3 under the existing `<prefix>-gmax.service`, with
ready/active/open daemon identity and kernel resource limits verified. The
Platform repository's `docs/plans/assets/p3-gmax-load-20261023/0.26.99-handover.json`
owns that point-in-time acceptance; configuration and store identities are retained.

Main merge `72e426e` integrates the release without rewriting history or losing
dirty work. Local main is 38 ahead / zero behind its tracking ref; no push ran.
The selected publication, installation, service handover and checkout integration
are complete; unrelated dependency/audit work retains its owning session.
Ranking experiments/P6 remain optional and resource statistics stays held.
The [handoff](future-sessions.md) retains evidence, recovery paths and next choices.

## Selected archive closeouts — October 29, 2026

Closed out and archived at the user's direction:
[architecture/operations history](archived/architecture-operations-history.md)
and the [completed 0.26.103 FTS release note](archived/gmax-fts-fragment-release.md).
Historical evidence is retained; [Delivery](plans/gmax-delivery.md#plan-housekeeping-closeout--october-29-2026)
owns remaining work. No other plan or saved prompt was archived.

## Document index

<!-- GENERATED:dotmd:start -->

## Active

| Doc | Status |
|-----|--------|
| [Future Sessions](future-sessions.md) | Active |
| [Gmax archived doc ranking](plans/gmax-archived-doc-ranking.md) | Active |
| [Catch-up throughput and daemon startup on the P3](plans/gmax-catchup-throughput.md) | Active |
| [Gmax status](plans/gmax-delivery.md) | Active |
| [PDF ingestion and page search](plans/gmax-pdf-ingestion.md) | Active |
| [Gmax adoption of SuperGrant](plans/gmax-supergrant.md) | Active |
| [Gmax watcher correctness](plans/gmax-watcher-correctness.md) | Active |

## Planned

| Doc | Status |
|-----|--------|
| [Open gmax work carried from an outside record](plans/gmax-carried-work.md) | Planned |
| [Shell outlines and same-name callers](plans/gmax-code-understanding-gaps.md) | Planned |

## Reference

| Doc | Status |
|-----|--------|
| [Repository Audit - 2026-07-09](2026-07-09-repository-audit.md) | Reference |
| [macOS Kernel-Zone Panic Incident - 2026-08-04](2026-08-04-macos-kernel-zone-panic-incident.md) | Reference |
| [Performance Review — 2026-08-04](2026-08-04-performance-review.md) | Reference |
| [2026-08-25 Release Triage — Retrospective](2026-08-25-release-triage-retrospective.md) | Reference |
| [Release post-mortem, December 2026](2026-12-18-release-postmortem.md) | Reference |
| [Embedding Layout Decision](embedding-layout-decision.md) | Reference |
| [Known Limitations](known-limitations.md) | Reference |
| [Linux GPU support and P3 Ultra G2 commissioning](linux-gpu-p3-design.md) | Reference |

## Archived

Archived docs are indexed by the CLI/JSON output. Recent or high-signal highlights:

| Doc | Status Snapshot |
|-----|-----------------|
| [Embedding Reembed Atomic Cutover](archived/embedding-reembed-atomic-cutover.md) | Archived: Deferred without an execution commitment. No superior model/layout/capacity decision exists; background staging and cutover remain unimplemented. |
| [Semantic Search - Measure-First Decision Record](archived/2026-05-25-semantic-search-landscape.md) | Archived: Retired as an execution plan. Shipped semantic work remains shipped; untriggered mechanisms remain deferred reference decisions. |
| [Lance FTS Incremental-Merge Panic — Upstream Pursuit](archived/lance-fts-merge-upstream.md) | Archived: Closed. lance-format/lance#8310 was fixed by lance#8312 (lance 11.0.0-beta.22); gmax pins @lancedb/lancedb 0.38.0 GA (lance 11.0.0). The 0.26.27/0.26.28 canary on the GA pin ran 2026-09-07 to 2026-09-16 with zero optimize failures, FTS rebuilds, or panics. The drop-and-rebuild guard stays as a tripwire. |
| [LanceDB 0.31 → 0.38 Upgrade](archived/lancedb-0.38-upgrade.md) | Archived: Shipped initially in v0.26.23 with a beta overlay, then replaced by the LanceDB 0.38.0 GA pin. The upstream FTS fix is included; the v0.26.27/0.26.28 canary ran September 7–16 with zero optimize failures, FTS rebuilds or panics. The drop-and-rebuild guard remains a recovery tripwire. The body below preserves the August prerelease investigation as historical evidence. |
| [Mcp Server Migration](archived/mcp-server-migration.md) | Archived: The Server-to-McpServer migration shipped in `e80daca`; the result-shape follow-up shipped in `04a87a4`. The current server registers 27 tools with Zod schemas, explicit registered-project scoping, protocol coverage, and subsequent lifecycle/performance hardening. |
| [v0.26.2 Stability Cycle](archived/stability-cycle-v0.26.2.md) | Archived: Historical v0.26.2-v0.26.5 stability cycle. SC-001 and SC-003 were fixed and live-verified; SC-002 recovery shipped and restored compaction, but FTS merge panics recurred repeatedly through 2026-08-03. The dated observation window and formal exit snapshot were never completed, and the 2026-08-04 watcher/index/store changes supersede this baseline. |
| [LanceDB FTS Panic Remediation](archived/lancedb-fts-panic-remediation.md) | Archived: H1 is falsified. The live daemon has run LanceDB 0.31 against the shared store since 2026-08-04T06:06:47 because the global install is a symlink to the working tree, and it recorded six FTS optimize panics in that window. Both 0.30 and 0.31 ship the identical lance-index 7.0.0 crate, so the upgrade never had a mechanism to fix the panic. The shipped guard nevertheless recovers every occurrence and the store converges, so the operator has approved shipping 0.31 as a no-worse runtime rather than pinning back. |
| [Graphify Derived Improvements](archived/graphify-derived-improvements.md) | Archived: Completed and shipped. Phase 1 and Phase 2 are shipped or rejected by measurement. Audit file dependency cycles are shipped. Phase 3A-3E are complete for the embedding-native orientation surface: `gmax surprises --experimental` and MCP `surprising_connections` have protocol coverage, corpus calibration, tuned scoring/filtering, actionable output, scale measurements, docs, and known-limitations coverage. |

- Use `runlist list` or `runlist json` for the full inventory.
<!-- GENERATED:dotmd:end -->
