---
type: plan
status: active
created: 2026-10-10T06:45:25Z
updated: 2026-12-19T04:37:01Z
surfaces:
  - store
  - daemon
  - search
  - mcp
modules:
  - src/lib/store/vector-db.ts
  - compat/src/lib/daemon/daemon.ts
  - compat/src/lib/daemon/rows-handler.ts
  - crates/gmaxd/check/cli/inputs.mjs
  - scripts/install.sh
  - scripts/migrate-service.cjs
  - scripts/migrate-client-paths.py
  - compat/src/commands/mcp.ts
domain: Complete storage/query repair, session resource reduction, document-search rollout, and Linux commissioning with conditional GPU support
audience: internal
parent_plan:
related_plans:
  - docs/plans/gmax-supergrant.md
  - docs/plans/gmax-node-retirement.md
  - docs/plans/gmax-private-index.md
  - docs/plans/gmax-pdf-ingestion.md
  - docs/plans/gmax-archived-doc-ranking.md
  - docs/plans/gmax-watcher-correctness.md
  - docs/plans/colbert-backend-evaluation.md
related_docs:
  - docs/linux-gpu-p3-design.md
current_state: >
  0.26.129 is on npm (latest) and GitHub, published December 19 UTC, and the P3 CLI, daemon and Claude Code plugin run it. Health is indexed in its own separate store and searchable. December 20: Health is watched by its own user unit, gmax-health.service (GMAX_HOME=~/dev/health/.gmax-store, GMAX_WATCH_ALL=1, after gmax-health-unlock.service); an added and a deleted file reached search with no gmax index. Release installs restart only gmax.service, so gmax-health.service needs its own restart after an upgrade. Health sessions use it through ~/dev/health/.claude/settings.local.json (GMAX_HOME). Fixed on main, uncommitted and unreleased: repo status (session-start hook, MCP repo_status) probed only the main store's daemon and reported Health as daemon=unobserved; it now probes a routed store that has a daemon socket. Reported from a Health session December 20, not started: no outline for .sh files and weak search over them; call graph merges same-named functions in different files (pain.add_entry and swallow.add_entry). December 20 (owner): all private and encryption work, including its plan (gmax-private-index.md, linked below), is moved off main to the local branch parked/private-vault-features and is not planned.
next_step: >
  None selected. Other work waits for the owner.
summary: 0.26.129 is published to npm and GitHub and running on the P3. Health has its own encrypted index store; private-vault work is parked.
---

# Gmax status

**Health index.** Health has its own fscrypt-encrypted store at
`~/dev/health/.gmax-store`, routed through `stores.json`; it is indexed and CLI and MCP search work.
[Health store record](gmax-private-index.md#december-18-encrypted-health-store)
Unreleased private-vault work moved to the local branch
`parked/private-vault-features` (formerly `private-next`).

The scoped private-index inventory and source comparison are complete. P3
archived the verified reader quarantine evidence and restored ordinary service.
The offline Mac preparation tool passed scratch verification. Live source
custody and final ordinary-store exclusion remain open before intake.
[Private-index handoff](gmax-private-index.md#current-status)

## December 18: 0.26.128 released

- Published from `ba7a219e`: npm `grepmax@0.26.128`, the public GitHub release
  and tag `v0.26.128`.
- The published install step refused the P3's pinned local builds.
  `postrelease.sh --install --migrate-service --prefix ~/.local` replaced them;
  the running daemon is `~/.local/lib/node_modules/grepmax/native/bin/gmaxd`
  and reports 0.26.128. Backup: `~/.local/.grepmax-backup-5UIgvw`.
- The first migration attempt timed out: the staged CLI had 10 s to report its
  version while first use downloads the native archive. Fixed on `main`.
- Follow-up for the next release, unverified: that first `--version` took over
  10 s with `ignore-scripts=false`. If npm 12 skips the postinstall download, a
  new user's first `gmax` command downloads the archive, possibly inside a hook.
- Claude Code refused to update the plugin ("this GitHub address may belong to
  somebody else now") because the history rewrite removed the commit it was
  installed from. Removing and re-adding the marketplace fixed both P3 accounts,
  now on 0.26.128. The GitHub release notes carry those 3 commands.
- `gmax plugin update` now recognizes that refusal and re-registers the plugin
  from the installed package. Committed on `main`, not yet released; it ships
  in the next patch. Checked with the real Claude Code in throwaway config
  folders, faking only the refusal.

## December 18: 0.26.129 released

- The first run was ended by a SIGTERM from an unknown source after the
  version commit `4b52583a` and tag `v0.26.129` were pushed.
- `--resume` finished it after the owner's approval: npm `grepmax@0.26.129`
  is `latest`, the GitHub release `v0.26.129` is public (December 19 UTC).
- Installed on the P3: `gmax --version` and the daemon over IPC both report
  0.26.129; the Claude Code plugin is at 0.26.129 in both P3 accounts. Health
  search from its encrypted store works on it.
- npm blocked the package's postinstall script ("not covered by
  allowScripts"), as npm 12 does by default. The first `gmax --version`
  ran the same setup from the shell entry and created `native/` at 20:36
  PST; the install completed. Documented in the README, the Rust
  distribution guide and CLAUDE.md on December 19.
- December 19, on `main`, unreleased: `package.json` no longer declares
  `postinstall`, so npm prints no blocked-script warning and every npm
  install now does setup on the first `gmax` command, including installs
  that allowed scripts. That first command downloads the archive, possibly
  inside a hook (see the 0.26.128 follow-up above). The stale frozen-commit
  staging worktree `/tmp/gmax-release-129.D9GjAx5X` was removed.

## December 18 release simplification

This section supersedes the release steps recorded below for 0.26.128 and
0.26.129. Their results stay as history.

- **A release is** `npm version <bump>`, `node scripts/release-draft.cjs
  --dispatch`, then install. It builds every platform from HEAD.
  [docs/releasing.md](../releasing.md) is the procedure.
- **No longer release steps:** qualification, TypeScript comparisons and smoke
  campaigns. No release waits on their results, and no run is pending. A
  comparison against a pinned reference remains a debugging tool.
- **Removed:** the source-hash acceptance proofs, the draft/publish/verify
  stage script, the publisher's typed commit and unchanged-files checks, and
  the refusal when HEAD had moved past the version tag.
- **Next version: 0.26.128.** It was never published, and versions go out in
  order. The release changes are committed on `main`. It ships plain `gmax`
  without `--private`. The committed source still holds the hidden `storage`
  and `pdf demo` commands.
- **Release after that: private indexing.** The uncommitted private work is
  saved on the local `private-next` branch (worktree
  `.claude/worktrees/private-next`), including the private README and security
  text. The [friction write-up](gmax-private-index.md#user-friction-and-the-next-release)
  starts it.
- **Superseded:** the frozen 0.26.129 commit, its `release/0.26.129` branch
  and the temporary wrapper in `/tmp/gmax-release-129.*`.
- **Public state, checked December 18:** GitHub and npm serve 0.26.127.
  Nothing from 0.26.128 or 0.26.129 is public.
- **Not run:** the changed release tests, and no release has used the new route.
- **Why it took so long:** [the delay account](gmax-release-delay.md).

## December 18 disposable private recovery

The owner independently restored both vault keys from encrypted external
backups into a fresh signing bundle on the same Mac. Fresh approvals opened
the synthetic snapshot and mounted original. Linux refused the former signer,
and fixture cleanup was verified. The next step is live source and
ordinary-store readiness with owner approval. Live enrollment and Health
indexing remain paused.
[Two-key recovery record](gmax-private-index.md#december-18-disposable-two-key-recovery-and-replacement-approval)

## December 18 managed private installation

The signed arm64 Mac helper `1.0.1` was installed and verified against its
independent code pin. The signed rollback package and root-only prior tree
were retained. Native snapshot approval passed against the empty disposable
vault, and fixture cleanup was verified. The dedicated Linux `0.26.128` CLI
and matched protected runtime were installed. The single installed probe
rejected a synthetic invalid path before enrollment or source routing. This
installation check preceded the separate two-key recovery rehearsal. Live
pairing, custody changes, intake and indexing remain paused.
[Installation and verification record](gmax-private-index.md#december-18-managed-installation-and-installed-verification)

## December 17 one-command private enrollment and native Mac approval

The [private index plan](gmax-private-index.md#december-17-one-command-enrollment-and-native-mac-approval)
records the managed Linux `gmax add PATH --private` route and the native
signed Mac approval flow. The route requires an administrator-prepared source,
matched owner runtime and pinned app. It preserves separate confirmation of
activation and refresh. The selected synthetic Linux routing and enrollment
checks and Swift source checks passed. At that point, installed physical
approval, independent recovery and live intake were still open. The
[December 18 record](#december-18-managed-private-installation) covers the
later signed installation and disposable approval.

## December 17 managed private vault workflow

The [private index plan](gmax-private-index.md#december-17-managed-vault-registration-and-activation)
records managed first-vault registration, staged encrypted intake and
separate owner-confirmed activation. The active selection gates document
access and refresh. The focused disposable qualification passed nine selected
cases, including first encrypted refresh, with a narrow retry of two fixture
assertions. The [installed Linux rehearsal](gmax-private-index.md#december-17-installed-linux-rehearsal)
passed registration, intake, activation, refresh and snapshot search in an
offline guest with a simulated Mac peer, synthetic originals and fixture
embeddings. Health indexing and live pairing remain paused.

The installed signed Mac helper completed disposable pairing and authenticated
encrypted backup readback. A tmux picker intercepted the first snapshot approval
launch. For the second attempt, macOS acknowledged the scratch foreground
launch request. P3 recorded no verified approval, and the guard closed. The
failure stage is unknown. The pairing and backup were retained for an
approval-only retry with more specific scratch diagnostics. That installed
launcher used macOS Terminal. The December 18 retry completed snapshot
approval and disposable cleanup. Independent restore was still open at that
point and completed in the [later rehearsal](#december-18-disposable-private-recovery).
[Installed Mac verification](gmax-private-index.md#december-17-installed-disposable-mac-verification)

## December 16 native release handoff

**Version 0.26.128 is qualified locally and unpublished.** The
[README](../../README.md#install) describes a single npm package,
`grepmax`, and a direct installer hosted on GitHub. Both select one host
archive. A website is optional. The earlier standalone experiment and
platform-specific npm packages are outside the release.

| Existing evidence | What it covers | Limit |
| --- | --- | --- |
| [0.26.128 qualification](#version-026128-qualification) | Six unfiltered groups, five platform checks and release assembly | Local payloads. MCP server versions were validated from the recorded replies. |
| [December 15 qualification](#corrected-rust-qualification-and-remaining-work) | All 3,358 cases in six groups on Linux x64 GNU and add, index and search on five targets | Earlier source `b3c269c7…`, before the current installer and migration changes |
| [December 16 npm checks](#node-and-the-native-release) | Global and scripts-disabled project installs on all five targets | Local registry and private HTTPS relay using test version `0.26.127` |
| [Direct install and migration](#node-and-the-native-release) | Real Linux x64 GNU archive from source `9f72e8ba…`, 153 passing cases and two TypeScript checks | Simulated downloads and service changes. The P3 previews were read-only. |
| [December 16 daemon follow-up](../../benchmark/rust-vs-node/2026-12-16-followup/README.md) | [70 focused Rust tests](../../benchmark/rust-vs-node/2026-12-16-followup/data/rust-tests.txt) passed. Compared startup, shutdown, indexing, watched edits, idle memory, search, CLI, MCP and ten hooks. | Native source `9d0c9f74…` before the version bump, on one shared Linux x64 GNU workstation. |

### Version 0.26.128 qualification

On December 16 the [release assembler](../../scripts/assemble-gmaxd.mjs)
accepted all five targets. Each assembled asset manifest matched the
tested one byte for byte. Native source SHA-256 was
`08458b00c85918d37c9efad65f70c1d9d8953af3dc9977a19d9c63ce37805552`.
All six [comparison drivers](../../crates/gmaxd/check/cli/README.md) used
the packaged Linux x64 GNU binary and clean TypeScript commit
`1e37845a0c05781c5ba1f4974aa9f44c7d39a436` (0.26.127).

| Driver | Cases | Matched after normalization | Stderr only | Separate checks |
| --- | ---: | ---: | ---: | ---: |
| Core | 171 | 148 | 2 | 21 |
| Read | 1,734 | 1,732 | 2 | 0 |
| Admin | 720 | 551 | 7 | 162 |
| MCP replay | 184 | 157 | 18 | 9 |
| Serve | 161 | 129 | 0 | 32 |
| Hooks | 388 | 366 | 0 | 22 |
| **Total** | **3,358** | **3,083** | **29** | **246** |

All cases ran once. No uncovered or unstable cases remained. Of the
246 separate checks, 230 verified intended changes, 14 were independent
assertions and two exercised mixed hook chains. The [release rules](../../scripts/gmaxd-acceptance.cjs)
allow the 29 stderr differences. Read and admin observed no handoffs
from Rust to Node. All 46 observed native admin registry writes left
regular files with mode `0600`.

**Cross-version evidence.** Admin checked each client's version in nine
watch cases. The original MCP driver flagged 141 sessions. The
[server identity check](../../crates/gmaxd/check/cli/mcp/server-info.mjs)
verified 212 version fields in 207 recorded steps against each side's
own version. All remaining reply bytes matched under the original
ordering rules. This accounts for 114 additional matching sessions
alongside 43 original matches, nine intended outcomes and 18 remaining
stderr differences. There were no missing replies or stray stdout.
The integrated MCP driver was updated after capture. The counts use
the saved responses, with no second replay.

**Platform coverage.** All five targets reported 0.26.128, indexed the
fixture, finished the watch scan with empty queues, built the full-text
index, ranked `compute_sales_tax` first with hybrid search, stopped and
left a `0600` registry. Both GNU binaries target glibc 2.28 and ran on
newer systems. Both Linux ARM64 checks used QEMU. Three offline
containers could not fetch external grammars. Studio used CPU fallback
after MLX failed to start. Its disposable directory was removed.

The local [qualification record](gmax-cutover-0.26.128.json) has SHA-256
`9da300561d62cba9b648dc71d413e7da79b44fb15181a5f265e044af21ac1faa`.
It and the assembled `npm/` directory are Git-ignored. Raw evidence
is under `/tmp/gv.SPBctY` on the build host. No public installation,
publication or live migration ran.

### December 16 performance findings

The [updated build](../../benchmark/rust-vs-node/2026-12-16-followup/README.md#build-identities)
ran against TypeScript pin `1e37845a…` on Node 26.13.1. The
[earlier Rust build](../../benchmark/rust-vs-node/2026-12-16/README.md)
used source `9f72e8ba…`. Both comparisons used the same three projects
and cached CPU models.

| User-visible operation | Pinned Node | Updated Rust | Sample per side |
| --- | ---: | ---: | --- |
| Indexed launch to ready | 310 ms | 356 ms | Median of 8 launches |
| Indexed launch to first search result | 722 ms | 404 ms | Same 8 launches |
| Warm search sent directly to the daemon | 32 ms | 26 ms | Median of 116 queries |
| CLI search with the daemon running | 288 ms | 37 ms | Median of 5 searches |
| MCP launch to initialization reply | 116 ms | 8 ms | Median of 3 sessions |
| Full index of 1,360 files | 417 s | 392 s | One run, 26,355 chunks |
| Peak memory during indexing | 2,083 MiB | 930 MiB | Same run, process tree RSS |

Rust opens its embedding sessions during startup. It answered the
ready ping later and returned the first search result sooner in all
eight indexed pairs. All 464 requests across two passes of the 116
matched queries on both sides returned results. The [full measurements](../../benchmark/rust-vs-node/2026-12-16-followup/results.md)
record the excluded post-index timings and the paired replacement.
These timings measure latency. The six compatibility comparisons
remain part of release qualification.

### Daemon performance follow-up

- **Shutdown.** Stop signals now wake the daemon and interrupt the
  lock refresher. Watchers receive the stop request before outstanding
  work drains. Median time from SIGTERM to exit after the first result
  fell from 666 to 32 ms on Rust. Node took 40 ms. In a separate
  [trial after watches settled](../../benchmark/rust-vs-node/2026-12-16-followup/data/restart.jsonl),
  Rust stopped in 89 ms and Node in 117 ms. The full restart through
  the first result took 650 ms on Rust and 1,065 ms on Node.
- **Watched edits.** Ready edits can proceed without another debounce
  interval. The pool sees pending work beyond its dispatch window and
  each batch writes metadata in one LMDB transaction. In [one burst per side](../../benchmark/rust-vs-node/2026-12-16-followup/data/edit.jsonl),
  Rust reached 50 searchable files in 6.41 s, down from 15.72 s, and
  all 100 in 8.22 s, down from 19.30 s. Node took 4.49 s and 7.87 s.
  A separate single edit took 2.40 s on Rust and 2.16 s on Node.
- **Idle memory.** Keep the existing model retention policy. Both
  cleanups completed. During three minutes of cold idle, median RSS
  was 334 MiB on Rust and 273 MiB on Node. The [per-process samples](../../benchmark/rust-vs-node/2026-12-16-followup/data/idle.jsonl)
  locate the drop in the Node daemon's anonymous pages. Its worker
  stayed steady. After the same query, one minute of warm idle showed
  366 MiB on Rust and 465 MiB on Node. Accounting for shared pages
  narrowed the gap to 364 and 372 MiB of PSS. The query after cold
  idle took 42 and 322 ms respectively. After warm idle it took 25
  and 38 ms. These short windows cannot establish long-term growth.

**Remaining performance work** includes empty-store readiness (557 ms
on Rust and 415 ms on Node) and the delay before watched edits appear,
especially the first 50 files. Against the earlier Rust run, peak RSS
during the burst rose 29% while CPU time fell 20%. Median warm search
rose from 24.5 to 26.1 ms. The shared host and differing batch boundaries
limit causal conclusions. Track these separately from the release.

### December 16 release preparation

The local annotated tag `v0.26.128` points to
`e51280250ac4615350b69c96fdd42a804d5a4192`. The native source SHA-256
matches the qualified build inputs. The packer reused the five qualified
payloads. The archive inventory, modes and digests were checked for all
103 assets. The local release directory under `.git/local-releases/v0.26.128/`
holds the notes, checksums, five host archives, one npm tarball and the
source receipt.

| File | SHA-256 |
| --- | --- |
| `grepmax-0.26.128.tgz` | `ab0c1fefe243c699e90809c18630d6e53e79f490ff0d82da39d7a9cbc9516fd3` |
| `release-SOURCE-ARTIFACT.json` | `4d3e5077300a268c0fdf1073851a0c35cebbbafee0637a20dfd435c67ba4b5a8` |

The draft stage (`scripts/release-stage.cjs`, removed December 18) pushes a missing tag
only after approval. The release commit is 30 commits ahead of remote `main`. Pushing
the tag would expose the source before publication. No tag or branch was
pushed, no GitHub draft was created and no publication or handover ran.

### December 16 publication changes

GitHub reported `disabled_manually` for both `bounded-validation.yml`
and `prune-validation.yml`. Their December 14 branch pushes triggered
[bounded cleanup](https://github.com/reowens/grepmax/actions/runs/49387336266)
and [prune validation](https://github.com/reowens/grepmax/actions/runs/49387334858).
The only active workflow in the listing is the manual publisher. Other
branches retain old files. Review the actual ref before any push.

The [release stages](../releasing.md) keep qualification and packing local.
Draft approval makes the tagged source public and uploads missing assets.
Publication needs explicit approval for one Ubuntu job. The local workflow
caps that job at 15 minutes, compares the package with the tag and publishes
the approved tarball. The [local verifier](../../scripts/verify-registry.py)
handles npm propagation. Installation is separate. The workflow on GitHub
still uses the previous publication steps until commit `7c1f5d01` reaches
`main`. The release tag still points to `e5128025`. The last listed
GitHub run remained the December 14 bounded validation push.

The read-only draft preview selected the existing 0.26.128 commit and
receipt. Both source and archive validation steps ran locally against all
seven saved files. Ten registry tests and 56 of 57 Node tests passed.
The remaining test matched “npm pack” inside “npm package” in a comment.
The assertion now uses word boundaries. Static inspection confirmed the
corrected pattern. It was not rerun. No runner, release or installation
was requested.

### Release sequence

1. **Complete.** Selected 0.26.128, ran the six pinned comparisons and
   qualified the five builds and their notices. The local `npm/`
   directory contains the assembled payloads, manifest and acceptance.
2. The commit, tag and draft files are ready locally. Once the source
   can be made public, create the tagged GitHub draft and compare all seven
   uploaded digests. Make the installer and release commit available on
   `main` before dispatch. The [release workflow](../../.github/workflows/release.yml)
   publishes the GitHub assets first so npm setup can fetch its archive.
3. Verify both public install paths, including deferred npm setup. Check
   both command names and `gmax doctor`. Keep the installation checks
   separate from the live [P3 handover](../../README.md#migrating-existing-services-and-agent-paths).
4. At handover, repeat the service preview for the installed prefix,
   preserve the backup and confirm the CLI and running service use the
   same released build. No client edits were indicated in the three
   files previewed on December 16.

The December 5 handoff below is historical for Rust distribution.
Production indexing stays local. P3 previously completed remote hybrid
embedding on the Dell and M4 Pro. Private pairing remains stopped.

## December 15 Rust cutover on P3

**Rust is serving production on P3.** On December 15, 2026, the main PID
of the active user unit `gmax.service` (116589) owned the listening socket
`~/.gmax/daemon.sock`. Its executable was `~/.local/lib/gmaxd/gmaxd-7bbb366b`
and its command was `gmaxd serve` with daemon version `0.26.127`. The unit
entered active state December 14 at 23:35:55 PST and reported zero automatic
restarts. That timestamp identifies this activation only.

The unit starts `~/.local/bin/gmax watch --daemon`. The CLI link resolved
to the older `gmaxd-7d51c0db` at observation time. Use the running executable
to identify the daemon. Reconcile the two builds at the next authorized
handover. The [original rehearsal](../../crates/gmaxd/check/cutover/STEPS.md)
predates this configuration.

**December 16 read-only previews.** The user unit still starts
`~/.local/bin/gmax watch --daemon`. That link resolves to
`~/.local/lib/gmaxd/gmaxd-7d51c0db`. Both `/proc/<MainPID>/exe` and the
`gmaxd` configuration pin point to `~/.local/lib/gmaxd/gmaxd-7bbb366b`.
There is no `~/.local/bin/grepmax`. The service preview proposed
`~/.local/lib/node_modules/grepmax/native/bin/gmaxd`. The client preview
found zero recognized commands to migrate in `~/.codex/config.toml`,
`~/.codex/hooks.json` and `~/.claude/settings.json`. No activation,
service change or settings rewrite took place.

### Node and the native release

Commit `a8900313` removed the Node application fallback. The npm package
excludes the old CLI. Rust handles the CLI, daemon, MCP, hooks and indexing.

**December 16 installation paths.** [Direct setup](../../scripts/install.sh)
uses one GitHub URL and needs no website. A POSIX shell, `curl` and Python
3.9+ install the matching archive without Node. The alternative is one
npm package. Both consume the same five-platform GitHub release and
download only the host's archive. The script needs to reach `main` and
the new release is unpublished. See [setup, migration and remaining work](gmax-node-retirement.md#6-direct-setup-and-migration).

**December 16 direct install check.** A fresh glibc 2.28 Linux x64
candidate installed from one matching archive through simulated GitHub
transport. Both aliases worked with empty PATH before and after moving
a prefix containing spaces. Doctor found the bundled runtime. All 153
[migration and compatibility cases](gmax-node-retirement.md#december-16-migration-checks)
and both TypeScript checks passed. The six Linux service fixtures passed
after correcting the stub and tightening service checks. The unloaded
LaunchAgent fixture and P3 preview predate those final changes.

**December 16 distribution correction.** Publish only `grepmax` on npm.
[Setup](../../scripts/native-download.cjs) selects the host OS, CPU and
Linux libc and downloads a single versioned GitHub archive. It checks
the archive digest, inventory and executable identity before moving the
tree into the package. If npm skips scripts the first launch performs
setup. Later commands execute Rust with no Node process. The [release
workflow](../../.github/workflows/release.yml) makes the five GitHub
assets available before publishing the one npm package.

**41 focused local checks passed.** They covered target selection, digest
failures, an isolated npm pack and install, deferred setup, both aliases,
archive preparation, draft handling and simulated service handover.
The downloads and executables were fixtures. No version was changed and
nothing was published. The earlier [five-target results](#real-npm-and-standalone-installations)
cover the previous packaging and remain historical.

**All ten real npm installs passed on December 16.** One 54,373-byte
`grepmax` tarball installed globally and with project scripts disabled on
Apple silicon and Linux x64 and ARM64 with both glibc and musl. Every
install fetched only its matching archive. Extraction keeps the installer's
file ownership, including in containers without permission to change it.
Both command names ran after relocation with Node off PATH. Both hosts
that bundle a maintenance helper also launched it in each setup mode.

The original Linux x64 helper required glibc 2.43. Its replacement targets
2.28 and passed all 30 maintenance and five fault-recovery cases on Debian
trixie. The local build inputs now contain the tested helper. The
[draft builder](../../scripts/release-draft.cjs) checks the glibc requirement
before packing the Linux x64 archive. The [test summary](gmax-node-retirement.md#december-16-test-results)
records the additional suites and exclusions.

The [installation record](gmax-cutover-single-npm.json) covers the actual
Rust builds, a local npm registry and a private HTTPS relay. It checks the
requested GitHub URL. Public npm and GitHub delivery remain untested.
That installation check reused version `0.26.127`. The later
[0.26.128 qualification](#version-026128-qualification) covers the
updated native builds.
See the [current release plan](gmax-node-retirement.md#5-one-npm-package-and-five-github-archives).

The [December 15 dependency inventory](gmax-node-retirement.md#dependency-inventory-december-15-2026)
found an npm dependency in the Rust build itself. The [LMDB build script](../../crates/gmaxd/lmdb-js/build.rs)
reads nine pinned inputs from the lmdb-js distribution, including the LZ4
sources and compression dictionary. The inventory originally identified direct
Node calls in doctor and Droid hooks, indirect calls from Python and shell
tools, and legacy JS hooks still used for comparisons.

On December 15 the [nine pinned LMDB, LZ4 and dictionary inputs](../../crates/gmaxd/lmdb-js/vendor/lmdb-js-3.5.12/PROVENANCE.md)
were imported from the cached lmdb-js 3.5.12 archive with upstream notices.
The archive matched the lockfile SHA-512 and all nine files matched the
build script's SHA-256 pins. Native notice staging now includes the local
crate's third-party notices. The [Cargo and musl changes](gmax-node-retirement.md#21-make-the-lmdb-build-independent-of-npm)
select the vendored inputs by default and keep the same pins for
`GMAX_LMDB_JS_DIR`. The musl wrapper now propagates container failures.
The later qualification covered native builds. The dedicated store
compatibility checks remain separate.

The [gmaxd Cargo package](../../crates/gmaxd/Cargo.toml) now owns the
native version. On December 15 its manifest and lock entry were aligned
with `0.26.127` without a release bump. The CLI, MCP and default daemon
ping use the compiled Cargo version. The explicit daemon override remains
available. The version hook synchronizes distribution metadata. The native
source digest no longer includes `package.json`. The later installation
checks verified the CLI and daemon version on all five targets.

The [platform packer](../../scripts/pack-platforms.mjs) now emits a
per-target `gmax-assets.json`. It inventories `bin/gmaxd`, immutable
assets, notices, bundled or system ONNX policy and helper availability.
The [manifest reader](../../scripts/gmax-assets.cjs) checks release inputs.
The [Rust resolver](../../crates/gmaxd/src/assets.rs) selects runtime
assets for the CLI and daemon. The December 15 standalone installer
experiment remains separate from the npm release. None of its additional
tools or owner provisioning steps are required for this distribution.

The [native Droid hooks and doctor changes](gmax-node-retirement.md#36-remaining-native-operations)
are in source. Droid updates migrate managed hooks to session leases.
Doctor reports the Gmax build and installed asset information without
starting Node. Later comparisons covered the expected output and files.
The preview left live settings unchanged.

The [OpenCode and installation guidance update](gmax-node-retirement.md#36-remaining-native-operations)
keeps TypeScript in the host and uses native Gmax for skill lookup,
watch leases and tool execution. The adapter was checked against the
documented V1 and V2 APIs only. Setup, help, doctor and asset failures
distinguish installation layouts. The comparison fixtures cover guidance
and generated files. Live OpenCode V2 integration remains unverified.
OpenCode V2 is the forward target. Keep the existing
V1 adapter for now without tying application retirement to V1 support.

The [December 15 TypeScript reference](gmax-node-retirement.md#typescript-reference-selected-december-15-2026)
pins commit `1e37845a0c05781c5ba1f4974aa9f44c7d39a436`, its lockfile
and tracked fixtures for unchanged behavior. Pending registration, privacy
and storage rules have separate expectations. The storage and PDF entry
points delegate to Rust and cannot independently validate those native
features. Watcher acceptance remains with its owner. No generated outputs
or external model assets were captured, and no build or deployment changed.

**December 15 application retirement.** [All six comparison drivers](../../crates/gmaxd/check/cli/README.md)
now take the pinned checkout separately from the candidate payload. Historical
exporters and fixture readers use the same pin. Shared-daemon comparisons
establish client agreement only. The [retirement handoff](gmax-node-retirement.md#45-retirement-handoff--december-15-2026)
records 112 unchanged files removed and 19 edited compatibility files
preserved alongside shared tools. The wrapper and hosted rebuild no longer
compile the legacy application. Git history preserves it without a branch.

**December 16 TypeScript cleanup.** All 19 edited files are now in
[the test-only overlay](../../compat/README.md) under `compat/src/`.
The six comparison drivers still use a separate clean, prebuilt commit.
Shared development tools remain in `src/`. OpenCode runs its adapter
inside the host.

**Distribution and handover.** The [checkout migration helpers](../../README.md#migrating-existing-services-and-agent-paths)
preview managed npm service changes and known paths in selected client
settings. Apply them only to the installation they describe. The GitHub
installer refuses alias conflicts and leaves the service alone. Neither
publication nor an installer run reconciles the live P3 builds. No client
settings were migrated on P3.

**December 15 local verification.** The frozen Cargo daemon check used
vendored LMDB. The release tools compiled. TypeScript checks passed for
the shared tools and compatibility overlay. All 19 retained files have
[documented owners](gmax-compatibility-inventory.md). Keep them while
feature parity is open.

The [focused run](gmax-node-retirement.md#46-local-verification--december-15-2026)
reported 45 passing and 5 failing tests. All six drivers rejected the
candidate checkout as their own reference. The real native npm launcher
dispatched a stand-in payload with scripts disabled and Node absent from
PATH. The installer refused a group-writable test bin directory. This
blocked activation and three dependent cases, and the parent test failed.
The [fixture](../../scripts/native-install.test.cjs) now isolates each
scenario and sets explicit permissions.

**All four blocked installer scenarios passed** in one local rerun. Node
also counted the parent test, reporting five passes and zero failures.
The 45 earlier passing checks were excluded. The rerun confirmed staging
and activation, offline rollback and replay rejection, interrupted switch
recovery and signer revocation with synthetic payloads. These installer
checks did not exercise real platform packages or service handover.

The [release rules](../../scripts/gmaxd-acceptance.cjs) cover Apple silicon
and Linux x64 and arm64 on both glibc and musl. Windows is excluded.
Each target needs add, index and search evidence. Only Linux x64 glibc
runs the six comparison groups. The 22 packaging tests recorded in
`1e37845a` preceded the platform runs below.

**December 15 qualification results.** All five [initial packages](gmax-node-retirement.md#47-pinned-comparisons-and-platform-qualification--december-15-2026)
passed version, add, index, search and stop. Linux x64 GNU and musl ran
on native hardware, both Linux ARM64 packages ran under QEMU and macOS
ran on an Apple silicon Mac Studio. Those searches used vector retrieval
during reconciliation. The initial Linux x64 GNU build required glibc 2.43.

The [focused follow-up](gmax-node-retirement.md#48-reconciliation-and-focused-qualification--december-15-2026)
used a glibc 2.28 build on the local x64 GNU host. It passed steady-state
search with both vector and full-text retrieval. Of the 240 original
differences, 33 matched and one passed an explicit privacy check. The
[case ledger](gmax-cutover-comparisons.json) classifies the remaining 206
differences, including 37 confined to stderr. All three missing admin
cases passed. Across the 243 selected cases, 34 matched and three passed
separate expectations. No previously passing case ran again.

Both clients had promised CPU fallback for an unsupported Gemma profile.
The corrected Rust binary passed the four affected refusal checks without
loading Gemma.

### Corrected Rust qualification and remaining work

**All six comparison groups and five platform proofs passed** on
native source SHA-256
`b3c269c785d7f80fd92295cb9bdd4c370eee5058e8bef794f1f63bb518c5a021`.
All 3,358 cases ran against TypeScript commit
`1e37845a0c05781c5ba1f4974aa9f44c7d39a436` with the packaged Linux x64 GNU
candidate. There were 3,092 equal pairs, 29 stderr-only differences
allowed by the [release rules](../../scripts/gmaxd-acceptance.cjs) and
237 separate checks. No cases were uncovered. Read and admin recorded
zero Rust handoffs to Node.

The [full report](gmax-node-retirement.md#412-full-qualification-with-owner-only-registries--december-15-2026)
and [final record](gmax-cutover-final.json) are Git-ignored. The record's
SHA-256 is `1b5dd98e0dc5594ff2b46751e916c78a7f1dc5d9abf0c145b54b3c36868384eb`.
The previous attempt exposed lease timestamp rounding, a detached
watcher racing the next fixture and an optional V8 stack frame. The
fresh run covered the corrections and the concurrent registry and
enrollment changes.

All 46 observed native admin registry writes and all five registries
after shutdown had mode `0600`. Every platform completed indexing and
watcher reconciliation, built the full-text index and ranked
`compute_sales_tax` first with hybrid search. Studio used CPU fallback
after MLX failed to start. Both Linux ARM64 checks used QEMU. Three
offline containers could not fetch external grammars.

#### Real npm and standalone installations

The following December 15 installation and recovery records concern the
previous layout. See the [current evidence](#december-16-native-release-handoff)
for the direct script and single npm package.

**All 15 installation combinations passed on December 15.** Each of the
five qualified packages worked through the standalone installer, global
npm with postinstall and project npm with scripts disabled. Both command
names ran without Node on PATH. Doctor located the expected assets, MCP
listed 28 tools and exited cleanly on SIGTERM, and paused daemons reported
the matching payload. Linux ARM64 ran under QEMU. Pro handled macOS after
Studio lacked npm on its build PATH.

The [installation report](gmax-node-retirement.md#413-real-installations--december-15-2026)
and [record](gmax-cutover-installation.json) are Git-ignored. The record's
SHA-256 is `23cc22bbfd2e3901e3640d4d3c3bacf22896f5af91c43d70653a1eca9502cf90`.
Linux x64 GNU also passed offline rollback between two archives of the
same version while keeping the daemon paused. All signing keys were
disposable. The live installation, private enrollment and services were
unchanged.

#### Cross-version installer recovery

**All 31 recovery scenarios passed.** The five targets above each passed
offline rollback, two forced interruptions before commit, cleanup after
commit, failed startup and a stopped-service upgrade and rollback.
Studio ran the macOS checks. Linux x64 GNU also reached the full 60-second
readiness timeout. The [corrected installer](../../crates/gmax-release/src/install/daemon.rs)
stopped and reaped its stalled child before restoring the original paused
daemon. It still defers to ownership checks when daemon markers exist.

The [recovery report](gmax-node-retirement.md#414-cross-version-recovery--december-15-2026)
and [record](gmax-cutover-recovery.json) are Git-ignored. The record's
SHA-256 is `366de75ee2f3df36a9d5be326dcec5c2752c6b605fa9bdd7ebf8b0824b770c8a`. The original `0.26.127` archives were byte-identical
to the previous run. The second version, `0.26.128-rollback.1`, came from a
scratch build of the same source with only version metadata changed. It
used development signatures and was verified for recovery only. No release
version, live service or user store changed.

#### Earlier standalone HTTPS rehearsal

**All five targets passed.** Disposable Ed25519 keys exercised both
encrypted recovery copies, the signed delegation, the three installers
and the stable index. A wrong root fingerprint stopped the bootstrap
before download. The private HTTPS server delivered the qualified
`0.26.127` archives through same-origin redirects. Each target staged,
activated, checked the pinned receipt, ran the native CLI and doctor,
then uninstalled in scratch with Node off PATH.

The [local report](gmax-node-retirement.md#415-signing-custody-and-https-installation--december-15-2026)
and [receipt](gmax-cutover-https.json) are Git-ignored. The receipt SHA-256
is `13e4bfccbf7fc0c581ae239910eddd8ff0f51435c0ae16b3a3ba3037978dc56f`.

The December 16 correction supersedes the proposed owner handoff. The
standalone rehearsal did not exercise the new npm download flow. No
publication, live handover or enrollment change occurred.

#### Earlier full comparison before the sync fix

The six unfiltered drivers completed all 3,358
rows against TypeScript commit `1e37845a0c05781c5ba1f4974aa9f44c7d39a436`.
No case was skipped or unstable. All differing IDs appeared in the earlier
run. The read and admin drivers recorded no Rust handoffs to Node.

| Group | Paired cases | Matched | Stderr only | Beyond stderr | Separate checks passed |
|---|---:|---:|---:|---:|---:|
| Core CLI | 167 | 148 | 2 | 17 | 4 |
| Read | 1,734 | 1,732 | 2 | 0 | 0 |
| Admin | 710 | 570 | 10 | 130 | 10 |
| MCP replay | 184 | 156 | 18 | 10 | 0 |
| Serve | 129 | 129 | 0 | 0 | 32 |
| Hooks | 378 | 366 | 0 | 12 | 10 |
| **Total** | **3,302** | **3,101** | **32** | **169** | **56** |

The [release rules](../../scripts/gmaxd-acceptance.cjs) allow a difference
confined to human-readable stderr when all other observations agree.
Read and serve meet that rule. The 56 separate passes cover 40 expected
differences, 14 independent assertions and two mixed Node/Rust hook
sequences. They do not count as matching pairs.

#### Earlier platform evidence and limits

All five packages passed add, index, reconciliation, full-text index
creation, hybrid search and shutdown. Every search ranked
`compute_sales_tax` first. The native source SHA-256 was
`0e577670876aab5c3b08056e97fb6c4ec864f964aa504f57c090b6ff23b7b746`.
Newer private-index enrollment edits are outside this snapshot.

- Linux x64 GNU and musl ran on native hardware. Both Linux ARM64 runs
  used QEMU. The GNU builds target glibc 2.28 and ran on newer glibc.
  The three offline containers indexed the fixture despite failures
  downloading 16 external grammars.
- Studio could not measure aggregate resource use and refused indexing.
  The identical Apple silicon package passed on Pro with CPU fallback
  after MLX startup failed. This run leaves MLX unverified.

The local [full report](gmax-node-retirement.md#49-full-qualification-of-the-corrected-source--december-15-2026)
and [case record](gmax-cutover-qualification.json) are Git-ignored.
The case record has SHA-256
`5036929eb8516ac538e06f2c06eb74412874e8a244635bce0a3564389feb3c97`.
No production signing, publication or service handover ran.

#### Focused follow-up on the 169 differences

The [comparison drivers](../../crates/gmaxd/check/cli/README.md#expected-changes-in-native-behavior)
now check deliberate changes against explicit expectations. Each case
retains both clients' observations. The pinned reference and release
rules are unchanged.

| Cases | What the drivers check |
|---:|---|
| 81 | Installation guidance in admin (46), core (17), hooks (10) and MCP (8). Three admin cases also check the OpenCode files. |
| 33 | The doctor footer reports the verified native version, installation channel, assets and ONNX selection. The rest of the report must match. |
| 25 | Claude marketplace paths, Codex alias handling, OpenCode V2 and combined installs preserve user content and run the expected client commands. |
| 17 | Droid installs native hooks, preserves custom entries and refuses malformed settings before writing. |
| 9 | Idle registration, refusal to start an incompatible daemon and accurate progress on index reset. One case checks both registration and daemon identity. |
| 2 | MCP cancellation allows one watch lease across steps 3 and 4. An unreadable store yields a public refusal for all seven affected tool results. |
| 2 | An invalid working directory acquires no hook lease. A file in place of the store directory yields `store_unavailable`. |

The only product fix removed a misleading `Creating FTS index...` event
from [ordinary sync](../../crates/gmaxd/src/index/sync.rs). Full-text
maintenance runs separately. Sync still checks for cancellation after
writes. Both clients reported identical progress in the reset case
against the rebuilt daemon.

The focused run recorded 1 match and 168 validated changes across
130 admin, 17 core, 12 hook and 10 MCP cases. No case failed or went
uncovered. Admin recorded no native handoffs to Node. All five exit
changes met their expectations, including the two daemon refusals,
the Codex alias and the two Droid settings cases.

The Linux x64 GNU package used the npm layout and native source SHA-256
`da32528c8e6e02b6ed1e4db7df73f9a0293d63a08e2d7b4d7f3f415442950c28`.
The [focused record](gmax-cutover-focused.json) is Git-ignored. Its SHA-256
is `bc00440fc829f99ed20cc2845924692f938ab780083477873e7ac58c3f942187`.
See the [focused report](gmax-node-retirement.md#410-focused-comparison-of-the-169-differences--december-15-2026)
for the inputs and scope. All four inventories were filtered. The
subsequent full qualification above used a fresh set of observations.

#### Deployment context

Local HEAD `1e37845a` was 88 commits
past tag `v0.26.127`. The three commits after the running daemon changed
release acceptance, platform selection and packaging. The P3 observation
does not establish publication, qualification on other hosts or deployment
of the pending private-index and PDF changes.

## December 15 encrypted storage and private indexes

[SuperGrant adoption](gmax-supergrant.md) tracks the proposed verifier and
key-custody transition. The [private index plan](gmax-private-index.md)
retains ownership of source admission, migration, restore proof and isolation.
Keep the existing delivery sequence independent of a new library release.

The [P3 private checkout plan](gmax-private-index.md#private-checkout-and-independent-search-on-p3)
starts with synthetic isolation under the existing Linux login. An older
client must remain unable to read the files during an authorized unlock.
The plan separates snapshot search from original document access, uses
Mac approval without a T3 fork and requires a verified restore before
cutover. The separate-account proposal was declined. Real enrollment
and indexing remain blocked pending proof of exclusion.

The [first same-login experiment](gmax-private-index.md#same-login-experiment-on-p3)
stopped before releasing the synthetic source key. The outside supervisor
could open the namespace worker's filesystem root. An independent empty
FUSE mount failed. The guard verified cleanup. No real document was opened.

The [system-managed mount experiment](gmax-private-index.md#system-managed-mount-experiment)
passed on P3 under the existing login. Older readers could see the public
control while the owner alone read the synthetic files. Lock, recovery
after an interrupted database write and disconnect left no test mount or
unit.

The [encrypted Git checkout experiment](gmax-private-index.md#encrypted-git-checkout-experiment)
passed both migration refusal cases and the mounted-view check. An old
symbol remained retrievable after deletion, and an open file stayed
readable. Each condition blocked migration. With a clean disposable store,
ordinary indexing, persisted reads and native symbol lookup returned only
the public control during unlock. The test used a SQLCipher snapshot and
placeholder vectors. Production enrollment remains disabled.

The [client override and interrupted refresh checks](gmax-private-index.md#client-overrides-and-interrupted-refresh)
passed with disposable stores. The installed symbol reader exposed only
the public control through the tested routes. The fixture recovered all
seven original results after interruption at five replacements and
verified seven replacements after publication. The interactive owner
command still updates one database in place.

The [PDF helper isolation check](gmax-private-index.md#pdf-helper-isolation-and-cleanup)
passed on P3. The ordinary control was readable from a second session.
The protected launcher, Poppler tools and Tesseract denied the same
access. Forced failures left no helper or extra descriptor behind.
Native text and OCR extraction worked afterward. The temporary runtime
was removed.

The [December 15 owner integration](gmax-private-index.md#december-15-owner-integration)
includes staged native snapshot search with the originals absent,
independent encrypted checkout and index keys, local PDF extraction,
English OCR and Granite. The Mac helper built on the Pro. Synthetic
recovery and a pinned SSH forward passed. The [protected owner sessions](gmax-private-index.md#december-15-protected-owner-sessions-on-p3)
passed the system-managed embedding, document and refresh checks on
disposable data. Store lock and quarantine recovery checks also passed.
Foreground Touch ID, Secure Enclave signing, scope separation and
offline recovery passed with disposable keys on the Pro. The Mac and
P3 still need to complete a paired session. The selected private index
needs an authenticated origin for every retained version. A legacy MCP
client regained a working directory in the source after a quiet interval.
Real migration and ingestion remain disabled pending enforceable
ordinary-client exclusion.

The [three-origin owner search checks](gmax-private-index.md#december-15-three-origin-owner-search)
verified authenticated encrypted collection staging, saved-generation
search and exact original selection on disposable data. The Swift
helper built and passed the focused approval handoff checks. The
[authenticated intake prototype](gmax-private-index.md#december-15-authenticated-source-intake)
stages sealed checkpoints from prepared source roles over the approved
checkout connection. P3 verified a disposable Swift-produced stream and
its receipt. Live activation still requires a verified exclusion controller
and live owner pairing.

The [trusted intake controller path](gmax-private-index.md#december-15-trusted-intake-controllers)
adds a scoped root Linux authority, an isolated read-only source view, retained
store scanning and signed Mac source capabilities. The handshake authenticates
the exact Mac origin set before publication. P3 passed 31 focused
synthetic checks and the Pro passed four against that earlier controller.
The [writable-primary path](gmax-private-index.md#writable-p3-ordinary-primary)
uses two scoped kernel-enforced store scans and preserves the existing
ordinary home on shared writable ext4. The local batch passed 28 Python
and one Rust case. All three disposable guest cases passed with real ext4
immutable flags and interruption recovery. Both unprivileged packaging modes
passed in disposable directories, with a scanner fixture for the controller.
The [installed P3 guest proof](gmax-private-index.md#installed-disposable-p3-verification)
used a real reboot of the same ext4 disk. The corrected installation
confirmed old native client denial during approved intake, refused a conflict
between scans, and published an inactive encrypted candidate with all three
synthetic origins. Installed recovery restored the ordinary store from the
original seal journal on a subsequent boot. The corrected physical P3 trial
verified installed custody, old-client denial, same-boot refusal, rejection
of an alternate recovery inventory, exact-inode restore and cleanup.
Complete source and inventory coverage, Mac custody and archive read mode,
and installed owner pairing before live activation.

The P3 checkout is still accessible to the ordinary login. Source and
retained-store coverage remains incomplete. The Pro and T7 custody and
archive mount requirements are unmet. The managed Mac installation and
owner pairing were pending when readiness was assessed. P3 stayed in service.
[Real-source readiness](gmax-private-index.md#december-15-real-source-readiness)

The [work completed while P3 remained online](gmax-private-index.md#december-15-work-while-p3-remained-online)
records the known rescue-copy comparison, ordinary-store compatibility,
and the Mac pairing and provisioning paths.

The [focused Darwin verification](gmax-private-index.md#december-15-focused-darwin-verification)
built the Mac helper and passed all five disposable pairing and recovery
cases. The [signed provisioning and initial pairing attempt](gmax-private-index.md#december-15-signed-mac-provisioning-and-initial-pairing)
verified and installed the signed arm64 helper and its independently pinned P3
host key. Both guarded P3 bootstrap fixtures passed, covering public-pin
publication and refusal when a reservation races confirmation. A later Mac
handoff stalled before opening a window because AppKit refused the app's
activation-policy request. The signed replacement passed the disposable
return connection and guarded cleanup checks. The owner reported a code
prompt that did not match the instructions and stopped before confirming the
intended window or approving anything. The live P3 entry point remains
disarmed. Live pairing, owner approval and recovery remain pending. No Health
indexing occurred during the pairing work.

The [storage contract](gmax-private-index.md#storage-modes) keeps standard
shared storage as the default. It proposes optional encryption for each
shared store and independently keyed private vaults with separate agent
grants. Rust and TypeScript now check ordinary store admission, registration
and indexing exclusions. The [experimental Linux provider](gmax-private-index.md#experimental-shared-provider)
implements preflight, provisioning, foreground unlock, lock, status and
crash recovery for a new empty shared home on prepared ext4. No ordinary
client is admitted. The [disposable ext4 run](gmax-private-index.md#december-15-disposable-ext4-validation)
passed all 12 scenarios in one local VM. A broader build hit the 2 GiB
guard. The focused executable exercised the provider directly. The full
CLI and launcher remain unverified. No existing store was converted.

The [session and scratch checks](gmax-private-index.md#session-and-scratch-checks-after-the-guest-run)
added after that run require a live generation and verify an unnamed encrypted
file on unlock. A [separate focused guest](gmax-private-index.md#december-15-focused-guest-validation)
passed all three checks for synthetic PDF extraction, encrypted scratch and
session replacement. A subsequent [native database session](gmax-private-index.md#supervised-native-database-session)
adds an explicit `--database` option for supervised LanceDB and LMDB
handles. [All eight database cases](gmax-private-index.md#december-15-database-guest-validation)
passed in one disposable Linux guest with the real engines, including
forced shutdown, recovery and refusal to reopen after metadata loss.
That focused executable used an empty table and a synthetic store identity.

A [later guest run](gmax-private-index.md#december-15-synthetic-project-validation)
passed four cases with a synthetic project. Two chunks survived lock and
reopen. Fixed vectors retrieved the expected text and line. Lock cancelled
a prepared append before submission and discarded buffered search hits.
A [separate interrupted append run](gmax-private-index.md#december-15-interrupted-append-recovery)
passed four cases. A fresh worker allowed a matching retry at the unchanged
base version and recognized a committed batch after lost acknowledgement.
Repeating both operations preserved four rows and the original versions.
This coverage is limited to the single-writer synthetic guest.
Ordinary clients and real projects still cannot use the encrypted session.
Migration, private enrollment, agent grants and macOS support remain open.

### Ordinary indexing exclusions

On December 15, all 17 selected [registration and source exclusion checks](gmax-private-index.md#registration-and-source-exclusions)
passed on disposable Linux projects. Rust and TypeScript refused newly
protected writes against real LanceDB tables. The run covered restart
selection and rechecks. Live daemon restarts, older writers and existing
ordinary rows remain outside that coverage.

All seven [Linux enrollment preflight fixtures](gmax-private-index.md#private-enrollment-preflight)
passed in one focused December 15 run. The inspector found an orphaned
Lance row without changing the table version and refused enrollment even
in a quiet home. The command-line entry point and coordination with live
or older writers remain unverified.

The proposed [writer exclusion protocol](gmax-private-index.md#writer-exclusion-during-private-enrollment)
temporarily stops ordinary work across the user's stores, waits for pending
operations to settle and repeats the checks before installing exclusions.
Enrollment stays disabled wherever older writers can bypass the controls.
All eight [Linux coordinator cases](gmax-private-index.md#disposable-linux-writer-coordinator)
passed in one focused December 15 run. The harness simulated restarts by
reopening files within one process. The live daemon and CLI do not participate.

### Synthetic PDF extraction

The [Linux demo](gmax-pdf-ingestion.md#december-15-implementation-boundary)
adds `gmax pdf demo [--json]` for one synthetic report. It captures page
text and word positions in memory. The [synthetic extraction check](gmax-pdf-ingestion.md#december-15-synthetic-extraction-result)
passed in the focused native build. File candidate and refusal cases remain
untested. Real PDF input, indexing, search and OCR remain disabled.
Private use also depends on the owner vault and coordinated shutdown.

## December 5 execution order

| Work | December 5 result | What remains |
|---|---|---|
| Watcher logs and startup help release | The handoff in `9921d6eb` identifies the tested source and package files at pre-version baseline `d6ba3906`. Publication and installation are pending. | Select that release batch. One owner publishes it, verifies package identity, installs on P3, checks the running version, and refreshes the plugin. Record a natural requeue with its reason when available. [Release handoff](gmax-catchup-throughput.md) |
| File watching | The installed P3 build returned all 16 original-folder cases in `f12d85da`. The separate 3 h 57 min journal interval remains its own observation. | Run the disposable nested and ignored folder checks and repeat the Pro check. Start the continuous 24-hour observation after the last planned P3 restart. [Watcher evidence](gmax-watcher-correctness.md) |
| Archived-document ranking | `91f6bf78` implements header status and durable refresh. The focused disposable run passed 210 of 211 tests, including restart and status changes with reused embeddings. On `b4806d89` the single legacy-table fixture passed read-only search, writable migration, reopening, ranking and history mode. | Schedule production migration and release separately. [Ranking plan](gmax-archived-doc-ranking.md#phase-2-frontmatter-status-column) |
| Container and workers | The matrix in `de8ab21b` records host and task coverage and the evidence needed for each remaining lane. The earlier P3 and Dell receipts retain their selected scope. | Select the worker, task and inputs for any further acceptance. Select the private destination and choose between the qualified 0.26.110 container and qualifying a current image. [Worker matrix](gmax-local-workers.md#current-use-and-next-task), [container plan](gmax-p3-container.md) |
| Mac embedding | The Studio completed the warm batch in 0.322 s versus 1.227 s on P3. The latest independent comparison found 24/32 answers on P3 and 25/32 on Studio. Studio retained every P3 hit, but the overall mean reciprocal rank drop was 0.0257 against an allowance of 0.0200. Production indexing stays local. | Diagnose the two first-place losses from the saved traces. Preserve the prepared route for the next full batch, with the live trial and isolated canary conditional on passing quality. The coordinator owns the batch through the rollout decision. [Studio rollout plan](gmax-studio-rollout.md#independent-evaluation-of-the-passage-ranker) |
| Search speed | The disposable IVF-flat comparison draft contains 20 questions for 35 paired searches. Gmax continues to use exact search. | Supply a consistent writable snapshot and fixed vectors, validate paths and expected answers against that snapshot, and select a measurement window. Record latency, missed answers, index coverage, and disk cost. [Comparison plan](gmax-performance-followups.md#5-evaluate-lancedb-ivf-flat-for-search-latency) |

The coordinator still owns the worker-cap and embedded-path decisions. Keep the current worker cap and warning pending a decision on refusing excess configuration. Keep absolute paths in indexed text pending a decision on a new embedding generation for checkout portability.

The coordinator prompt `resume-gmax-backlog-orchestration` links the six assignment briefs.

### Agent readiness review, December 5

Use six GPT-6.2-Sol agents on high reasoning when the work is assigned. The earlier ranking and watcher agents were interrupted. Start their assignments from committed evidence. The following instructions update the December 5 handoff briefs.

| Owner | First assignment | What must happen before completion |
|---|---|---|
| Document search | Implement the header-status feature on disposable data. Cover old tables, setting and clearing a status, and restart during the refresh. Include status in the stored-row comparison so a status-only edit updates every affected row. | Record fixture results before scheduling a release that changes the live store. Only mark a project refreshed after its work is durably recorded. |
| File watching | Check the two original folders on the installed P3 build. Specify the disposable nested and ignored folder checks and the exact Pro check. | Schedule the continuous 24-hour observation after the last planned P3 restart. Record attachment, fallback events and gaps. The earlier 3 h 57 min interval stands on its own. |
| Release | Prepare the exact source and package list for the tested requeue logs and startup help, including the release toolchain change. The existing ranking plan places the header-status change in a later release. Confirm the selected batch before tagging. | One owner publishes, verifies package identity, installs on P3, checks the running version, and refreshes the installed plugin. Record a natural requeue with its reason when one occurs. |
| Container and workers | List each outstanding worker check by machine, task and expected artifact. Reuse the P3 and Dell receipts. Record which Mac workers are available. | Select the image version and private destination before transfer. The qualified read-only prototype is 0.26.110. A current image needs its own qualification. Production cutover, rollback and conditional GPU work have separate requirements in the container plan. |
| Mac embedding | Prepare real search questions with labeled answers across multiple files and fixed query features for the same model version. Establish a quality decision rule before measuring. Locate the prepared Mac inputs for the separate 81-file indexing comparison. | Run comparisons only with the inputs, host and resource window selected. Report ranking changes and indexing time separately. A warm P3 baseline is needed for a steady-state speed comparison. |
| Search speed | Prepare the disposable-only comparison tool and its 20-question input list for 35 paired searches. Validate paths, filters, expected answers and model version against the snapshot. | A consistent writable copy of the shared table, fixed vectors and a selected resource window are needed before running the comparison. Record latency, missed answers, index coverage and disk cost under the existing plan's decision rules. |

The coordinator owns the two open policy decisions about worker limits and embedded file paths. Neither decision blocks source preparation. Keep heavy P3 measurements and release handover in separate windows. The focused test allowance is shared across the selected batch. Record unverified cases explicitly and keep each plan open until its remaining work is finished.

## Dependency versions: every dependency at its latest release

Owner ruling: gmax uses the latest version of each dependency, and no fix is
made on an old version. `scripts/check-versions.cjs` (`pnpm run check:versions`)
is its guard: dependencies are kept current by upgrading them, and a release
never waits on a newer one. `scripts/release-draft.cjs` runs it after the local tag check
and before the build, and prints what it reports (a newer
release, or a registry it could not read) under "Upgrade next" and continues.

- **npm:** each direct, dev and optional dependency's `pnpm-lock.yaml` version
  equals the newest stable release up to `dist-tags.latest` that is past pnpm's
  `minimumReleaseAge` (1440 minutes, pnpm 11+'s default, since
  `pnpm-workspace.yaml` sets none); `minimumReleaseAgeExclude` versions count at
  any age. `onnxruntime-node` equals the exact version the latest
  `@huggingface/transformers` depends on.
- **Rust:** each `lance-maintenance/native/Cargo.toml` dependency's `Cargo.lock`
  version equals crates.io's `max_stable_version`. `lance`, `lance-io`,
  `lance-table` and `lance-index` instead equal the `lance` requirement of the
  `lancedb` crate at the locked `@lancedb/lancedb` version, never a newer Lance
  on crates.io (the store is written by LanceDB's Lance); a newer one prints a
  held line. Every engine string (`prepare-bounded-runtime.cjs`,
  `assemble-bounded-runtime.cjs`, the helper's `main.rs` and `engine.rs`, and the
  Python `pylance` pins) names the locked `lance` version.
- **Python:** every package in each tracked `uv.lock` equals PyPI's newest final,
  unyanked release. A package locked at more than 1 version passes only when each
  older entry's markers name the Python version alone and it is the newest
  release whose `requires-python` admits that entry's Python floor. A git source
  must sit at its remote's `HEAD`.
- **Held by a parent:** a lagging crate or Python package whose latest release
  falls outside a requirement of a locked parent (any `Cargo.lock` or `uv.lock`
  package that depends on it) is current at the newest release every parent
  admits. Requirements come from the parent's published manifest (crates.io
  dependencies, PyPI `requires_dist` without extra-only entries; a git parent
  holds nothing). It prints as a held line naming the loosest binding parent and
  does not fail the check; below that release it is a lag.
- An unreadable registry gives 1 line naming what could not be checked.

Tests: `node --test scripts/check-versions.test.cjs scripts/release-draft.test.cjs`
(stubbed registries). On `a9e7b57` the real run exits 0 with 7 held lines: the 5
`arrow-*` crates at 58.4.1 (lance 14.0.2 requires `^58.0.0`; latest 60.1.0) and
`fsspec` 2026.7.0 in both MLX locks (datasets 5.1.0 requires `<=2026.7.0`;
latest 2026.9.0). That tree has `web-tree-sitter` 0.27.2 (chunk output unchanged
on 869 files, so `CHUNKER_VERSION` stays), `mlx-embeddings` and `mlx-vlm` at
upstream `HEAD`, and both MLX locks at their latest. The `fsspec` constraint is
`>=2026.6.0` (the GHSA-27vj-qcqg-25rc fix), since `>=2026.9.0` held `mlx-vlm` at
0.7.6. The Gemma contract now names mlx 0.32.4, transformers 5.22.2 and
`mlx-vlm` `a54f1a0d86fa`: its digest changed, so an existing gemma2 index needs a
rebuild, and Gemma's evaluation has not been re-measured on these versions (that
needs a model load). The MLX tests that load no weights pass on an Apple Silicon
Mac in both environments. The 3 `test_registry_verification.py` deadline tests
now read the deadline from `release.yml` (`7c3c07a`, in 0.26.113).

### December 5 dependency refresh

Updated the npm, Rust, and Python locks. LanceDB 0.42.1 and its seven native
packages use Lance 15.0.0. The Rust and Python maintenance helpers follow that
engine, and the Rust helper uses Arrow 59.3.3 and Lance's public compaction
task API. Existing prune and FTS receipts retain their original engine
versions. The Python maintenance project now declares NumPy directly because
the standalone recovery script imports it and pylance 15 makes it optional.
Transformers.js 4.3.2 continues to select ONNX Runtime 1.30.0.

The version check passed for 37 npm, 23 Rust, and 165 Python entries. Five Rust
Arrow crates are at the newest version admitted by Lance and their other
parents. The official SDK runtime was generated in a scratch directory from
the registry tarball verified against the lockfile integrity. Native
compilation and qualification, application tests, and Apple Silicon runtime
checks were outside this update. No release or deployment was selected.

The Gemma contract now uses MLX 0.32.5, Transformers 5.26.0, and MLX-VLM at
`d3effe6db7db`. Existing Gemma indexes require a rebuild when adopting the new
contract. The prior evaluation remains tied to its original dependencies.

The December 5 isolated P3 install resolved the frozen pnpm lock with
lifecycle scripts disabled, and the TypeScript CLI build completed. The
focused storage check opened a disposable
LanceDB 0.41.0 table using the vendored 0.42.1 SDK, searched its existing FTS
index, appended and retrieved a vector, and reopened both rows. Both guarded
operations completed with zero owned swap. The Pro comparison's 94 source
files and 32 labeled queries were staged from the pinned commit and matched
the recorded corpus and answer-span digests. This preparation captured no
embedding vectors or timings.

The isolated Rust release build hit its 180-second guard deadline while
compiling DataFusion dependencies. Owned RSS peaked at 1.70 GiB, owned swap
peaked at zero, and the guard drained and removed the cgroup. The source
digest was `2c932673f977cd74f601f8667dddf79a4d5c948d0d387014530212397a84edcb`.
The 35-minute continuation stopped after 633.7 seconds when Lance
bitpacking reached the 2 GiB RSS limit. A single-job retry with optimization
level 1 for that crate reached the same limit. Both drained their cgroups
with zero owned swap. The locked pylance 15 environment and native dependency
notices for 423 packages are ready. A release helper binary and native
qualification are still pending a build environment that can compile this
crate within its approved resource limits.

The [P3 and Pro paired timing](gmax-remote-background-embedding.md#december-5-p3-versus-pro-indexing-timing)
completed on disposable data. The warm end-to-end batch took 1.227 s on P3,
0.384 s with Pro offload, and 0.322 s with Studio offload over the fixed SSH
job. The [32-query Studio quality screen](gmax-remote-background-embedding.md#p3-to-studio-retrieval-quality)
was inconclusive. Both arms retrieved 19 answers in the top 10, below the
24-answer baseline floor, and the Studio missed one answer P3 found.
The [baseline replay](gmax-remote-background-embedding.md#local-baseline-diagnosis)
reproduced all 13 P3 misses. Seven labeled answers ranked outside the final
ten despite reaching final ranking, and one apparent miss was a labeling
gap. Counting its equivalent passage gives 20/32 for both systems. Production
indexing continues locally.

**December 7 qualification and release.** The refresh is committed in `34208693`
with the release gate green: vitest, script and Python tests, both typechecks,
Biome, `pnpm audit` (hono, @hono/node-server and cross-spawn overrides; the
unused `node-gyp` devDependency removed) and the Python audit. Lance 15 needed
`last_modified: None` in the local commit handler (`c41d0d4e`), and the native
lock moved to serde_json 1.0.157 for RUSTSEC-2026-0649 and RUSTSEC-2026-0650
(`b1967ab6`). `scripts/qualify-bounded-native.sh all pro` passed 30 of 30
native acceptance cases and the fault acceptance on linux-x64 and darwin-arm64,
`cargo audit` found no vulnerability, and `prepare-bounded-runtime.cjs
--required` accepted the assembled artifacts (source digest `fe3c0439`). The
P3 mounts the disk-full test volume through platform
`scripts/fleet/p3/gmax-qualify-fixture.sh` with `GMAX_QUALIFY_FIXTURE_MOUNT`
(`1f161aae`) and builds with 8 jobs (`36e8de63`). The MLX tests passed on the
Pro in both locked environments, 69 run and 9 skipped each. `v0.26.123`
shipped from `f8b7ff45`. The P3 runs it, and the Pro has it in `/opt/homebrew`
with the Claude plugin at 0.26.123 in `~/.claude` and `~/.claude-robot`. Newer releases left for the next
refresh include openai 7.71.0, Transformers 5.27.0, Arrow 60.2.0 (held by
Lance 15), uvicorn 0.56.0 and mlx-vlm 0.8.4.

## Archived and superseded docs: demoted and labelled

Owner ruling: search demotes archived docs and labels them in results; they are
never hidden by default. Not built, and no plan selected yet.

- **Today:** no ranking stage reads file time, git time or frontmatter
  (`src/lib/search/searcher.ts:523-1349`; the store has no time column,
  `src/lib/store/vector-db.ts:1076-1141`). Every `.md` or `/docs/` chunk takes
  the same 0.6 penalty (`searcher.ts:437`), so an archived doc competes as an
  equal. In 5 live pairs the older or superseded doc ranked first 4 times; a
  `status: deprecated` doc in an `archive/` folder ranked 1 and its
  `superseded_by` successor printed at 17 (`--in docs -m 20`); in the full
  38-row shortlist the successor ranks 15.
- **First step (no reindex):** demote chunks whose path has an `archive` or
  `archived` folder at search time, tag them in results, and skip the demotion
  when the query asks for history. A simulated 0.5 factor moves the successor
  from 15 to 8 in that shortlist.
- **Later step:** read frontmatter `status` (`archived`, `deprecated`,
  `outdated`) into a column at index time, which re-chunks only Markdown.
- Plan: [gmax-archived-doc-ranking.md](gmax-archived-doc-ranking.md), proposed.
  Evidence: [findings](assets/archived-doc-ranking-20261109/findings.md).

## Power-loss torn commits: rollback built and tested, not installed

On 2026-11-08 a power loss at about 17:53 brought 36 files of the last 11 Lance
commits (versions 4355 to 4365, written 17:52:46 to 17:53:13) back as 0 bytes:
ext4 delayed allocation had not written their contents. Every search, catch-up,
batch and version cleanup then failed with `Invalid range 0..0 for object of size
0 bytes`, and the daemon kept running broken until the files were moved by hand.

- **Detection:** `assessTornStore` in `src/lib/store/torn-store.ts` reads the
  manifests newest first, makes the checks Lance's `read_manifest` makes, decodes
  the fragment list and requires every data and deletion file it names to exist at
  full size. The first version that passes is the restore point. It takes no lease.
- **Rollback:** `repairTornStore` moves only empty or unreadable files newer than
  the restore point into `~/.gmax/quarantine-torn-store-<stamp>/` with a
  `moved.txt` list, and only while the exclusive store lease is held. It never
  deletes and scans only the table's own directories, so `*.pre-*` backups are out
  of reach. It moves nothing and reports when a loadable manifest sits above the
  restore point or a damaged file is older than it.
- **Where it runs:** automatically at daemon start before any writer opens the
  store (`repairTornStoreBeforeOpen` in `src/lib/daemon/daemon.ts`), and once per
  daemon lifetime when opening the table fails with this error (`onStoreDamage` in
  `src/lib/store/vector-db.ts`). `gmax doctor --torn-store` is the read-only check;
  with `--fix` it repairs offline and refuses while the daemon holds the store.
  Automatic is the default because a power loss always restarts the daemon, and
  the start check covers that case with no operator present.
- **MetaCache:** after a rollback, `reconcileMetaWithTable` removes the entry of
  every file whose metadata records vectors at a content hash the table no longer
  holds, so the next catch-up re-embeds it. The rows' `hash` column is the file
  content hash; a presence check alone misses an edited file whose older rows
  survive the rollback. `MetaCache` gained a `readOnly` option for the dry run.
- **Durability:** Lance 14.0.2 (LanceDB 0.41.0) builds its local store with
  `LocalFileSystem::new()` in `lance-io/src/object_store/providers/local.rs` and
  never calls object_store 0.14.2's `with_fsync`. No storage option reaches it, so
  durable commits cannot be turned on from gmax and nothing was measured.
- **Checks:** `pnpm typecheck` passed. 1 focused vitest run of 10 files passed 113
  of 113, including `tests/torn-store.test.ts` (6 tests: torn tail rolled back with
  exactly the 2 damaged files quarantined, reads and new commits working and 2
  files marked for reindex; whole store untouched; 2 refusal cases; no lease; error
  classification). `pnpm test:typecheck` fails only in the unchanged
  `tests/no-daemon-bypass.test.ts` and `tests/no-daemon-commands.test.ts`.
- **Live dry run:** the assessment on the live store found it healthy (latest
  version whole), and the reconcile dry run marked 0 files: all 34,738 paths in the
  table carry the hash their metadata records. That is consistent with the
  catch-up after the manual repair (117 changed, 111 deleted at 18:01:38) having
  re-embedded the lost files.
- The 2 0-byte `_gmax-owned-<id>.jsonl` and `_gmax-reads-<id>.journal` files are
  normal: their finalized bounded receipt selected 0 fragments and verified 0 rows.
- **Open:** install on the host. The daemon start path, the mid-run trigger and
  `doctor --torn-store --fix` are covered by the library fixture and typecheck, not
  by a daemon-level or doctor test; `_indices` files are not checked.
- **Open question:** both automatic paths try once: start waits 5 s for the
  exclusive lease, and the mid-run attempt latches even when a live reader held
  the store. Retrying after a lease timeout repairs without a restart but repeats
  the wait while readers stay; keeping 1 attempt leaves the daemon failing until
  restart, with the log naming the holders. Retry after a lease timeout, or keep 1?

## P3 catch-up throughput and daemon startup: planned

[Catch-up throughput](gmax-catchup-throughput.md) owns the 2026-11-05 findings and plan:
catch-up embeds 1 file per batch on the P3, an empty `daemon.pid` blocks startup,
and every service start prints a false legacy-index warning. Awaiting the owner's go.

## Remote embedding stopping point

The [M4 Pro server comparison](gmax-remote-background-embedding.md#m4-pro-reusable-hybrid-server-results-november-19-utc) returned a warm GPU Granite and CPU ColBERT batch in 0.353 seconds. Its first valid result took 10.709 seconds from launch. All token IDs matched P3, and the warm results repeated exactly. Dense vectors differed across backends. Retrieval quality and warm local performance remain open.

The subsequent [16-chunk comparison](gmax-remote-background-embedding.md#november-19-2026-utc--paired-comparison-on-gmax-source) found exact agreement across all outputs. Local P3 execution took 2.34 seconds and used 2.388 P3 CPU-seconds including guards. The Dell route took 121.17 seconds and used 2.647 P3 CPU-seconds. Keep indexing local with this transport.

On November 19 UTC, the normal P3 client accepted a 384-dimensional Granite Small vector, a 48-dimensional pooled vector and 25 ColBERT token vectors from the Windows Dell. The one-chunk synthetic request completed in 125.7 seconds and both hosts confirmed cleanup. Production background routing stays local. The Mac Pro embedding route and sustained offload remain unqualified. The [remote embedding plan](gmax-remote-background-embedding.md#remote-embedding-stopping-point) records the exact runtime, manifest and receipts.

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
P3 power-saver/WOL, old cache, unrelated jobs/dirty/index/history remain preserved.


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
P3 power-saver/WOL and unrelated dirty/index/private work remain preserved.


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
window, retry, test, compile, release or activation is started. P3 power-saver/WOL,
public110, unrelated dependencies/query work and all other index entries are
preserved. Exact repair receipt (private record) records scope and local commits.


## Platform boundary diagnosis: shared SSH lifetime, not proven job collision

Source establishes a mismatch between Gmax's exit-empty operation guard and
Platform's shared SSH ControlMaster=auto/ControlPersist600 endpoint socket.
The failed metadata receipt retains1 live member before failure, but no PID or
executable; an SSH master is a strong explanation, not proven identity. Shared
socket reuse creates a possible cross-job cleanup effect, not an observed second
job collision. No embedding dispatch/reservation/artifact staging occurred.
Exact command chain, source anchors, uncertainties and narrow repair (private record)
cover policy, metadata and full sender propagation. Proposed repair is explicit
operation-owned nonmultiplexed SSH options ahead of defaults, preserving shared
clients and guard drain. No code/settings or runtime operation changed here;
compile remains passed once, inference0, and the safety stop remains in force.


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
P3 product110, power-saver, WOL, stores, Mac roster and client settings are untouched.


## Recenter: Dell-win first, source complete but runtime unproven

**Historical proposal; selected operation and actual safe-stop outcome are recorded above.**

**On track for the selected source milestone; not ready to publish or claim
working offload.** The goal is background **dense plus ColBERT** inference on a
trusted worker, with local foreground search and P3 parsing/reuse/source fences,
leases and sole store-write authority preserved. Local remains default; remote
outages never silently move inference back onto P3. Quiet operation is a separate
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
   exact committed runtime/lock/dependencies and P3's matching published embedding
   generation, model/tokenizer hashes and read-only cache permissions. Determine
   supplied asset availability then; none has been observed here. Necessary
   worker bundle/C# helper artifact preparation is a distinct production runtime
   preparation step, **not a second Gmax typecheck, test suite or hidden native
   qualification campaign**. Include it explicitly in that later batch's scope.
3. Only under later explicit authorization for the exact models/resources, run
   **one small real dense+ColBERT batch**, retaining result identity, token/numeric
   comparison against the matching P3 representation and terminal/resource/cleanup
   evidence. No broad corpus, matrix, retry, release or permanent route switch is
   implied. Any missing same-artifact comparison input is an exact setup fact to
   resolve, not permission to invent parity or launch a baseline campaign.
4. Record the outcome and stop. No automatic release or further activation.

This is one proposed bounded path through results/docs, not permission to execute
any step now or a new reviewer/audit/export gate. Mac/MLX stay outside the Dell
critical path: Mac source exists, but Air is off and Pro's xcode/device roster
still does not admit embedding; sampled Mac CPU throttling is not Windows
logical-CPU affinity. Existing MLX is dense-only, not the ColBERT replacement.

P3 remains this local machine, on completed110 with rollback109. Power-saver's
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
inputs. P3 power-saver/WOL and local-default routing are unchanged; no fan gain.


## Remote embedding source integration completed locally

**Historical source-only closeout; subsequent validation and unrerun fixes are recorded above.**

The selected source/fixture/documentation batch is locally implemented, including
real fixed-task execution paths rather than permanent refusal stubs. Final Gmax
integration is `6346da3`; worker Platform implementation is `49ccde8152` and the
contained hashed dependency closure is Gmax `2575c91`. Source boundaries,
commit chain and remaining operator inputs (private record) are the complete handoff.

Default routing and foreground query encoding remain local. Explicit remote
background routing sends only changed formatted chunks, at most16 per job and
one active remote file. P3 retains parsing, reuse, source/policy revalidation,
leases and the only Lance/FTS writer. The fixed sender caches committed source
once, persists inner/outer job identity before execution, records native task
identity when returned, clips deadlines and awaits terminal/cleanup evidence.
Unknown cleanup retains custody across controller replacement; no automatic
resubmission or hot local-inference fallback occurs.

Windows uses the existing native Job Object with pre-resume2-CPU affinity,
below-normal priority,2GiB committed-memory bound, sampled aggregate RSS and
8GiB memory floor. Mac has an owned process-group adapter with nice10,
sampled RSS/floor/deadline and average2-core CPU-time throttling, **not affinity
or a hard kernel CPU cap**. Linux no-swap isolation protects only the P3 sender.
Mac roster admission is unchanged: Pro remains xcode/device-only and Air off.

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

## Recenter: quiet P3, finish WOL closure before optional offload

**Historical recenter snapshot; remote source work is now completed above.**

**October 29, 2026: selected WOL closure completed.** User “go” selected the
bounded readback/persistence operation after the documentation recenter. P3 is
this local machine. The host-owned closure and limits (private record)
record the 15:50:21 UTC final readback. No further host action, test, compile,
model load, agent, runtime qualification, release or push is queued.

| Area | Established state and limit |
| --- | --- |
| Product | 0.26.110/source `920afc5` publication and P3 handover completed, last verified ready/open/active; exact 0.26.109 rollback retained in the [delivery receipt](assets/mcp-cleanup-release-20261029/isolated-guard/completion.md). No fresh service check here. |
| Quiet operation | Power-saver re-enabled at 13:54:58 UTC and verified again 15:50:21: all 24 EPP values `power`, Ethernet `enp128s31f6` up/carrier1 and address/default-route identities preserved. Automatic cooling retained; no BIOS, manual fan/PWM or RAPL changes. |
| WOL | Applied magic64/version28; versioned NM `TO_DISK|NO_REAPPLY` accepted, saved magic64/version4 and `Unsaved=false`. PCI wake enabled. Driver bit read denied; Netplan backing-file bytes, firmware and physical wake remain unverified. Host closure (private record). |
| Gmax guard | Local commit `afb8dda`, revision4 protected the 3 selected WOL stages: all passed, zero owned swap/OOM, no cleanup errors, empty groups removed. This is actual operational evidence, not qualification of every failure branch; [source repair limits](assets/mcp-cleanup-release-20261029/isolated-guard/process-metrics-repair.md) remain. |
| Platform compiler cap | Local commit `4434ed5aa99e1eef8c365cf80432de7358c6e5c2`: admitted whole-job kernel cap, not just Node heap flags. Owning implementation record (private record); source-only, no runtime qualification/restart. |
| MCP | Core profile configuration/direct advertisement of 8 tools remain completed evidence; the last retained parent catalog had 329 tools/28 Gmax tools. No catalog, attachment or current-repo readiness claim was rechecked. |
| Remote embedding | [Source integration](gmax-remote-background-embedding.md) completed locally after this recenter; not activated, compiled or runtime-qualified. No large-model load authorized. |

**Noise evidence:** the user's “No noise now” described the first power-saver
activation, before the incident rollback. It is not a new acoustic measurement
after re-enabling, a measured fan-RPM result or proof of 24/7 quiet operation.
Keep power-saver selected. The passive Gmax CPU sample did not isolate embedding
stage cost and cannot promise that offloading inference removes all host noise.

**Interruption attribution, corrected:** the retained evidence strongly correlates
the server interruption with two host-global OOM events and two other Platform
native TypeScript 7 API compilations. Q3 Home owned the first shared compile
(`20261029-063545.log`, Q4 joined); Room Privacy lane A phase 17 L3 round 4 owned
the second (`20261029-063920.log`). The second was **not** Q3's retry. Kernel
victim PID-to-PPID ancestry is absent, so this is strong time/exit-137 correlation,
not reconstructed parentage. The normal shared provider scope had no individual
hard cap; Node heap flags do not cap this native compiler. Power-saver is not
shown to have caused the interruption. Full private provenance is retained in
the OOM summary (`~/.local/state/gmax-delivery/20261029-0.26.110/isolated-guard/oom-investigation-1793281719065-summary.json`)
and the retained cross-thread provenance (`~/.local/state/gmax-delivery/20261029-0.26.110/isolated-guard/oom-investigation-1793281719065-launch-read.json`); do not copy
private cross-thread command/source material into public records.

**Compiler repair scope:** every admitted tsc-resource payload now enters the
Python pre-exec supervisor from `work-scheduler.mjs:1098`. The declared MiB
becomes `memory.max` in bytes, no larger than a finite ancestor ceiling; API's
default stays 11,000 MiB. Fresh empty cohort, `memory.swap.max=0`, `memory.oom.group=1` and exact
membership/start-time readback gate exec. Nested/shared owners and daemon loans
reuse the same budget/cohort, not a second allowance. Joining/admission remains.
Refusal exit 126 and OOM exit 137 are not cached compiler verdicts. Linux missing delegation or
essential metrics, stale loan metadata, unpreservable ancestry and non-Linux
without a hard-cap backend refuse. The 6-file local commit includes its owning
notes; no compiler/test/build/service execution, restart or runtime/noise result
was reported. No new compile campaign is a prerequisite for the next proposal.

### Small next proposal, in order

1. **WOL configuration/persistence closure completed, 15:50:21 UTC.**
   The supported NM route already read applied/saved magic64, so no redundant
   runtime Reapply ran. An explicit version-checked save-to-disk request was
   accepted and read back; all other applied/saved settings and live network
   identities stayed unchanged. PCI wake reads enabled. The direct Netplan
   backing read and ethtool hardware-bit read were denied; BIOS and physical
   wake remain untested. No NIC restart/link bounce, suspend/wake or reboot ran.
   The private receipt and all 3 cleaned guard stages (`~/.local/state/gmax-delivery/20261029-0.26.110/isolated-guard/wol-closure-1793288744073-summary.json`)
   preserve before/after values and exact selected-property rollback identity.
   The old 14:00:03.735 UTC failure remains historical and immutable; its exact
   executable path and event-time process state remain unproven.
2. **Optional next feature: select the proposed remote-embedding work.**
   Three proposed spins are (1) P3 contract/routing/integration, (2) matching-model
   Mac and dell-win worker backend, (3) source-only MLX dense+ColBERT compatibility
   assessment. None has started. Preserve P3's authoritative writer/reuse/source
   checks and local foreground query path; settle matching model contracts and
   model lifetime before activation. Existing MLX is dense-only, not a complete
   ColBERT replacement; Mac compatibility and persistent reuse versus bounded
   per-job cold loads remain unqualified design questions. No fan gain promised.
3. **Qualify compiler containment only when separately selected.** A future
   expressly approved bounded operation can establish real enforcement/cleanup
   of the source-complete cap. No new stress, benchmark, compiler campaign or
   automatic verification gate is selected here or required before WOL closure.

Quiet P3 operation is the priority; optional offload is separate from the power
profile that helped. Unrelated CPU attribution, resource history, backend/native
Lance0.41 work and dirty/index/private history remain preserved and unselected,
not blockers for a release that has already completed. The relevance attempt
count remains unknown; no query budget is reset. Saved prompts remain pending.

## Process-metric guard repair locally complete; WOL remains unverified

The selected canonical guard repair is source-complete in
`scripts/guard-local-operation.py` revision4; [exact semantics and incident limits](assets/mcp-cleanup-release-20261029/isolated-guard/process-metrics-repair.md)
record pinned proc identity, strict live RSS/swap parsing, confirmed nonlive
accounting and structured immutable process-metric failures. Existing scoped
no-swap/CPU/RSS/deadline/host-memory/containment/OOM/cleanup bounds are unchanged.
Source/diff inspection only: zero tests, compilation, guard runs or hardware
checks. The historical WOL failure is not proven to be an exit race; its exact
helper invocation/path was not retained, so no old operational copy is guessed
or rewritten. NetworkManager Reapply accepted the request, but NIC WOL state and
profile persistence remain unverified. No WOL/power/network action or retry ran;
power-saver must remain enabled. Platform compiler caps have a separate owner.
Published/deployed110 stays unchanged, remote embedding remains planned only,
and no relevance query budget, saved prompt, release or push is selected here.

## Remote background embedding planned; implementation awaits selection

User “plan it now” selected documentation only. The
[implementation-ready remote background embedding plan](gmax-remote-background-embedding.md)
chooses a bounded named `embed-batch` task on the existing `dell-win` Gmax route,
with explicit background-only opt-in and no silent P3 fallback. P3 keeps parsing,
reuse, source fencing, store writes and foreground query embedding. The plan
settles payload/resource/cancellation/unknown-job custody and 7 source-batch steps;
it does not claim current worker inference compatibility or availability.
No implementation, model load, worker activation, test, compile or release ran.
The separate cooling owner owns fan/power controls; the passive thermal context
cannot quantify inference cost or promise acoustic benefit. Completed110 and its
rollback stay intact; the historical directcore8/parent28 distinction and unknown
relevance-attempt budget are unchanged. Deferred CPU/resource/backend work remains
unselected. Next is selection of that finite source batch, not an automatic run.


## 0.26.110 deployed; isolated guard complete; core8 configured

**October29,2026, user “go”:** the scoped guard/policy correction and remaining
published110handover are complete. [Exact completion/evidence](assets/mcp-cleanup-release-20261029/isolated-guard/completion.md)
records source920afc5, original single publication/workflow40860070807 and unchanged
verified341-file archive. No compiler/pack/test/native/LLM/search/profile rerun.
Earlier36/36 fake cases retain the later unrerun literal-fixture correction limit.

New reusable operational wrapper creates/verifies a fresh owned no-swap cgroup
before exec, preserving2CPU/nice10/2GiB/180s/min8GiB,containment/OOM/cleanup.
Host SwapUsed is diagnostic; first trigger/final/cleanup are separated. Five
ordinary operations passed with zero job swap/current/peak/zswap, no OOM/failure,
closed cohorts and removed groups. Shared groups/global kernel/cache/processes
unchanged. R1(stage/handover/plugin),R2(config/metadata) had actual passing use;
finalR3 failed-metric cleanup/report refinement is source-only, no fault test.
The14,573,568B/160,866,304B old failures remain failed/historical/immutable.

P3 **110ready/open/active**, PID2840070; exact109rollback at
`~/.local/state/gmax-handover/20261029-0.26.110-isolated/previous-install`.
Config/worker4/quotas/unit/store identities preserved, owned marker removed.
Claude plugin110 refreshed; all16payload files match published bytes. Standard
Codex`gmax`/`["mcp"]` selected env nowcore, privatebackup/allotherconfig preserved.
Direct metadata connection110advertised exact8and closed; zero tool/search calls.

**Remaining client condition, honestly separate:** parent currentactual329/28Gmax,
owner also329/28. No safe refresh capability exposed; actualcore8is NOT confirmed.
A normal supported client/provider MCP reconnect must consume updatedstandard
registration and actuallyadvertise8. No forcedT3/provider restart/reset/fork/new
session/adapter/model switch or indexing. Currentrepo remainsnot_registered.
No automatic nextbatch/relevance retry; unknown attempted-query budget remains.
Later dependency/Lance0.41/Arrow/hourly-hook work stays separate and preserved;
CPU/backend/resource-history deferred, pending prompts untouched.


## Isolated operational guard and 0.26.110 handover — selected

User “go” selects the scoped guard/policy correction and the unfinished110
P3/plugin/core8 delivery. New `scripts/guard-local-operation.py` applies zero
owned-job swap via a fresh verified cgroup before payload exec; shared cgroups
and host settings stay unchanged. Existing2CPU/nice10/2GiB ownedRSS/180s/min8GiB,
containment/OOM/cleanup protections remain. Host allocation is diagnostic; the
first trigger and independent final sample are preserved. Historical failures
14,573,568B and160,866,304B remain failed and immutable. No compiler/pack/publication
or test/native/profile/query rerun. Use the published920afc5/341-file archive,
109dependency baseline, a fresh staging prefix and exact109rollback; no later
dependency/hook work is included. Complete P3/plugin/selected core8 and truthful
catalog/records without another milestone. No pending prompt consumption.


## Swap guard semantics — investigation complete; correction PROPOSED

October29,2026: [source-grounded diagnosis and finite correction](assets/mcp-cleanup-release-20261029/swap-guard-semantics.md)
conclude **wrong proxy for owned spill, not wrong arithmetic**. Pinned Linuxv7.0
source and matching installed atomic-counter header do not support a per-CPU
stat-fold/KB bug. Swap slots can be allocated before eviction, retained by cache,
or used by zswap without disk writes. Existing0host-SwapUsed rule faithfully
implements the selected literal budget, but cannot prove our task spilled or
caused pressure. Which mechanism caused either old stop remains unknown.

Definite reporting bug: both private controllers overwrite the first error with
a final post-cleanup failure; final clamped growth is not the trigger or peak.
Compiler phases all exited0 before that final stop; staging's trigger can differ
from its later160,866,304B sample. Original failed receipts remain failed.

Recommended finite future selection: isolated owned-job cgroup swap.max=0,
current/peak/events plus unchanged CPU/nice/RSS/deadline/8GiB/containment/cleanup
limits; host allocation diagnostic, host floor/critical/OOM protection retained,
PSI and disk counters separate. Existing cgroup is shared; parent permission/
memory-delegation metadata supports a fresh owned sibling scope, not mutation
of peer clients or Gmax service. Creation remains unexercised/fail-closed.
Fix first-trigger/final receipt separation in the same two controllers. No broad
tolerance, RSS-only/pswpout-only fallback, supervisor project or new test gate.
This is an explicit policy-scope change requiring selection, not today's waiver.

No repeated process inventory/passive memory window, tests/builds/compile/native/
MCP/LLM/runtime/profiles, source/contract/kernel/config/service changes, deployment
retry or push. Only retained data, official kernel/source and bounded read-only
permission metadata used. Published110/P3last109/core8 pending unchanged. Prior
Next-server holders are not causal proof or grounds to stop all servers.


## P3 swap investigation — READ-ONLY COMPLETE

October29,2026: [focused findings](assets/mcp-cleanup-release-20261029/swap-investigation.md)
trace both failed guards to the same local P3 host/procfs. KiB conversion and
baseline routing are correct. Their metric is net host-wide swap allocation,
not owned-work swap or disk-write bytes; final growth is not a retained trigger/
peak sample. Historical per-process/cgroup/counter attribution is unavailable.

Two passive reads35.096s apart found33.09→31.74GiB available,12.81GiB retained
swap,44.15MiB net swap allocation decline,pswpout0 and14.05MiB disk-counter
swap-in. zswap is enabled, so zero disk-output does not exclude compressed-swap
activity. No binding inspected cgroup high/max limit or OOM event explains current
swap; “all activity idle” is not claimed. Three largest Next servers hold5.79GiB;
Gmax service≈90MiB, daemon18.5MiB. Separately51MCP clients hold917MiB; no orphan
or historical-cause claim.734readable process statuses,0unreadable; PID1 namespace
symlink comparison denied and not bypassed. Full caveats/citations are in the note.

Recommendation: owners verify the three Next dev-server lifetimes and normally
close any unused servers, before speculative kernel/guard/Gmax changes. None was
stopped. Global rule remains unchanged; no tests/build/runtime/model/MCP/query/
service/config/deployment/guard retry/remote action or push. Published110,
last-deployed109/core8 pending and unknown relevance-attempt budget stay intact.
No new execution starts automatically; saved prompts untouched.


## Dependency upgrade batch — CONSOLIDATED COMPLETION

**October 29, 2026:** completed the selected dependency edits and focused
compatibility work. This record consolidates the whole batch; the dated entries
below retain the original commands, partial results and subsequent corrections.

**Implementation complete:** npm minor/patch updates and override floors;
Granite/Gemma Python HTTP/TLS updates; Rust helper minor/patch updates;
LanceDB SDK and seven native packages 0.41.0 with Python maintenance 14.0.2;
generated official SDK runtime/notices and helper/version/receipt contracts;
Apache Arrow JS 21.2.0; unused dotenv removed. Gemma's exact model-runtime contract
and the separate bounded Rust engine 12 remain unchanged. All source/fixtures,
manifests/locks and local dependency synchronization for these selections are
complete; unrelated work is preserved.

**Selected validation complete:** the original focused JavaScript invocation
passed 48 cases with 3 schema admission fixture failures and 5 filtered exclusions.
The fixture correction was then explicitly verified using only those 3 failed
cases; all 3 passed and the 2 already-passing cases were excluded. The small native
JavaScript store case and parent prune/FTS guards passed. No passing case was
rerun to manufacture a new acceptance receipt.

**Native Python 14.0.2 compatibility now passed:** one focused invocation ran
the existing bounded-retention native test and the new tiny FTS delta native
test, **2 passed, 0 failed, 0 skipped**. Pruning preserves current/tagged versions,
rows, indexes and unselected history across bounded batches. FTS adds coverage
for 8 synthetic pending rows while preserving all 24 rows, prior/tagged data,
existing data-file hashes and the other index. This exercises the helper's real
native implementation and admission callback in disposable stores; it does not
claim a live-process/stdin handover or production maintenance result.

The pinned wheel-only environment was prepared outside the repository with
`uv sync --locked --no-dev --no-build --no-python-downloads` using existing
Python 3.13. One shared guarded window covered preparation and the single test
process: 2 CPUs, nice 10, 180 s, max 2 GiB owned RSS, min 8 GiB available, zero swap growth.
Both phases exited 0; controller elapsed **1.9460336189949885 s**, peak sampled
aggregate owned RSS **219971584 bytes**, final available **39535783936 bytes**,
swap growth 0, no owned survivors. Test body reported 2 cases in 0.668 s. Private
homes/stores were removed and tested source/lock hashes remained unchanged.
Exact runner, logs, source hashes, locked environment and receipts:
`~/.local/state/gmax-dependency-tests/20261029-python-native-u6oy5mih/`
(`tests-receipt.json`, `validated-inputs.json`, `completion.json`).

**Remaining delivery work, not started by this batch:** prepare a scoped source
commit; produce emitted application JavaScript and a package from the final
dependency tree; publish a new dependency release and perform its separately
selected guarded installation/handover. The generated SDK alone is not an
application build. The separate published 0.26.110 uses the earlier SDK 0.40/
Python 13 dependency baseline and does not contain these upgrades; its unfinished
P3/plugin/core activation work belongs to its own delivery record below.

**Remaining validation limits, not automatic extra gates:** no final-tree
TypeScript compilation, fresh packed-consumer qualification, broad regression
suite, Mac-native run, Python embedding-server HTTP compatibility campaign,
model-inference/relevance or performance measurement. The selected focused
JavaScript/schema/native-Python compatibility checks are complete. No additional
test/compiler/audit/review/profile or release is selected automatically.

**Deferred upgrades:** Granite Hugging Face Hub 2; the separate Rust engine/Arrow
major migration; forced fast-uri/protobufjs major overrides; ONNX beyond the
version pinned by Transformers.js; Gemma exact model-runtime changes. These
remain optional/unselected, not unfinished implementation in the approved batch.

### Optional dependency review — October 29, 2026

Read-only review of the deferred choices is complete. Recommendation: take only
the compatible **protobufjs 7.6.5 → 7.6.6 patch** in a later selected change.
It [backports fixes from 8.x](https://github.com/protobufjs/protobuf.js/releases/tag/protobufjs-v7.6.6)
and remains within ONNX Runtime Web's declared `^7.2.4` range. The patch was
missed in the earlier minor-update pass. It is **recommended, not applied**:
the workspace override/lock still select 7.6.5. No new test allowance is implied.

The optional majors remain deferred for these concrete reasons:

- **Granite Hugging Face Hub 2:** Transformers 5.21.1 permits it, but the
  [migration changes HTTP libraries, exception types and certificate handling](https://github.com/huggingface/huggingface_hub/releases/tag/v2.0.0).
  New listing features offer little benefit to the existing cached-model path.
  Gemma already locks Hub 2.2.0; this is not a blanket Hub 1 constraint.
- **fast-uri 4:** the installed Ajv declares 3.x, and existing
  [3.1.9 includes the current 3.x security fixes](https://github.com/fastify/fast-uri/releases/tag/v3.1.9).
  No demonstrated need justifies forcing a major override.
- **protobufjs 8:** ONNX Runtime Web declares 7.x. Prefer the compatible 7.6.6
  patch above rather than overriding the parent's major dependency range.
- **ONNX Runtime 1.31:** Transformers.js 4.3.2 pins Node runtime 1.30.0.
  Retain the single-runtime alignment; do not introduce a second native runtime.
- **Separate Rust Lance migration:** the bounded maintenance executable remains
  disabled. Correction to the earlier proposal: the
  [Lance 14.0.2 manifest uses Arrow 58](https://github.com/lance-format/lance/blob/v14.0.2/Cargo.toml),
  so Arrow 60 is a separate migration and must not be bundled automatically.
  No existing native artifact may be relabeled as upgraded or newly qualified.
- **Gemma MLX/Transformers changes:** exact runtime versions are part of the
  hashed contract and embedding-generation identity. Preserve them until a
  deliberate model-runtime/index migration is selected.

**Stopping point selected by the user:** save these recommendations and leave
this dependency session here. The completed edits and selected compatibility
checks above stand; protobufjs 7.6.6, other optional upgrades, final application
build/package, dependency commit and dependency release remain unapplied or
unselected as recorded. This closeout changes documentation only: no installs,
tests, builds, audits, review agents, profiles, services, publication or saved
prompt consumption. Separate release/delivery records retain their own scope.

## 0.26.110 published — P3 handover stopped by safety guard

**October29,2026:** the entire selected MCP64d10ed/fff1556/0b98ac8 and
Table-cleanup37aa904 source/fixtures/README/catalog/docs batch is published as
[0.26.110](https://github.com/reowens/grepmax/releases/tag/v0.26.110), source
`920afc5419ea65bc314833a79b6c09600e1cc556`. [Completion and exact stop](assets/mcp-cleanup-release-20261029/completion.md)
retains all receipts. One manual workflow40860070807 published and verified the
identical341-file npm archive; no republish or verification-only recovery.

The original emitted compiler/runtime phases exited0 but final host guard failed
14,573,568bytes swap growth. Preserve that failure unchanged. After explicit user
resume, unchanged outputs were reused; fresh guarded packaging passedzero swap,
18.585845s/630,263,808B peakownedRSS/no survivors. No extra compile/tests/native/
LLM/relevance/profile/audit/review; retained36/36 fake cases have a later fixture-
only literal expectation tightening unrerun. Cleanup's runtime/RSS effect unproven.

**Actual unfinished delivery:** ordinary isolated staging hit zero-host-swap
failure **160,866,304bytes**,1.647504s/224,145,408B ownedRSS,35,792,224,256B
available/no survivors. No automatic further retry or raised limits. Host-wide
counter growth is not attributed to the owned process. Global installation is
still109; no service handover/shutdown/config/store/latch change occurred, so no
rollback needed. Exact109rollback directory step was not reached; live109 remains
untouched and prior108rollback retained. No fresh ready/open/active observation.
Plugin refresh, selected Codex core8 configuration/direct list and active core8
confirmation have NOT run. Last retained active provider329/full28 remains a
prior observation; Gmax staysnot_registered, no indexing/query-budget reset.

Complete public source uses109's SDK/native0.40/Python13/qualifiedRust12 baseline;
later unrelated dependency/Arrow/Lance0.41, ColBERT/private/dirty/ITA work is
preserved/excluded. Publication complete; continuation must not publish again.
Remaining staging/P3/plugin/core8 steps are retained but no further guard window
is automatic. This is an actual safety blocker, not a new test/review gate.
CPU/backend/resource-history stay deferred; saved prompts untouched.


## Three schema cases — CORRECTION VERIFIED

**October 29, 2026:** user explicitly selected one new invocation containing
only the three previously failing schema cases. Result: **3 passed, 0 failed,
2 previously passing cases excluded**, runner/controller exit 0. This verifies
the fixture-local admission correction under the retained no-autostart flag:
physical vector width, mismatched configured width after reopening, and table
creation after a missing-table response. SDK/native 0.41.0 and Arrow 21.2.0 were
used. The original 48/3/5 failure receipt below remains unchanged and historical;
no passing case from that run was repeated.

The private one-file/name-filtered config retained the same test mocks and limits:
2 CPUs, nice 10, 180s deadline, max 2 GiB owned RSS, min 8 GiB available memory,
zero swap growth, bounded native caches and no service/model startup. Controller
elapsed **1.6609801029553637s**, peak sampled owned RSS **203313152 bytes**,
final available memory **32225226752 bytes**, swap growth 0. All owned processes
closed and private homes/stores were removed. Tested source/dependency hashes
were unchanged afterward. No additional implementation or dependency changes.

Exact command/config, logs, JSON report, input hashes and cleanup receipt:
`~/.local/state/gmax-dependency-tests/20261029-schema-three-t1_xc6fe/`
(`tests-receipt.json`, `results.json`, `validated-inputs.json`, `completion.json`).
This closes the three observed schema failures within the selected scope; it is
not a whole-suite, native Python-helper, packaged-consumer or performance result.
No additional test/build/compiler/audit/review/profile or release is selected.
Separate delivery work, its authorization/evidence and pending prompts remain
unchanged by this dependency-test batch.

## Dependency focused tests and dotenv cleanup — COMPLETE WITH VALIDATION LIMITS

**October 29, 2026:** user “go” selected the proposed single focused local
compatibility invocation and subsequent unused-dotenv cleanup. The invocation
ran once, with no rerun or additional compiler/build/audit/review campaign.
Separate MCP/cleanup delivery work and its original host-guard receipts are
preserved; this dependency batch neither authorizes nor validates that release.

**Actual result: 48 passed, 3 failed, 5 intentionally excluded; exit 1.**

- `lance-cleanup.test.ts`: **28 passed**, fake subprocess/admission/result guards.
- `fts-refresh.test.ts`: **15 passed**, fake native-helper and receipt guards.
- `version-cleanup.test.ts`: **2 passed**, fake prune/resource ownership guards.
- `lancedb-native-compatibility.test.ts`: **1 passed, 5 excluded** by name filter.
  The selected tiny disposable-store case covers FTS, exact vectors, filters,
  indexes, mutation, temporary compaction and reopening under SDK/native 0.41.0
  and Arrow 21.2.0. Production containment remains unchanged.
- `vector-db-schema-dim.test.ts`: **2 passed, 3 failed**. All three failures
  report `gmax store is quarantined and has no existing table`: the controller's
  `GMAX_NO_AUTOSTART=1` correctly prevented fixture table creation. This is
  fixture admission coupling, not evidence of an Arrow/native ABI failure.

**Correction, not rerun:** the schema fixture now mocks only
`assertStoreMutationAllowed` and `storeMutationDeniedReason` within that file,
independently admitting its temporary stores while retaining the original
module's full-table containment and disk checks. No product policy, host marker
or service configuration changed. The corrected fixture has source/diff
inspection only; there is no all-green result for the final tree.

**Scope and resource controls:** one direct local `node_modules/.bin/vitest run`
with a private focused config, five explicit files and a name filter. Repository
setup mocks were retained; grammar-download global setup was omitted. A private
`os.homedir` mock and temporary data root kept test metadata/stores private.
Native caches were 16 MiB/8 MiB; Lance CPU/I/O threads 2. Tests ran serially on
CPUs 0/1, nice 10, with a 180s deadline, max 2 GiB aggregate owned RSS,
min 8 GiB available memory and zero swap growth. Controller elapsed
**2.1909067309461534s**, peak sampled aggregate owned RSS **359526400 bytes**,
final available memory **43497840640 bytes**, swap growth 0. All owned processes
closed; private test homes and scratch stores were removed. The run failed
assertions, not these resource limits. No model or Python helper runtime loaded.

**Subsequent authorized cleanup:** no source/script/test/plugin usage of
`dotenv` was found. Removed the unused 17.4.2 direct dependency from the manifest,
pnpm lock and local installation. Lock-only resolution and frozen installation
used scripts disabled, two CPUs, nice 10, 180s deadlines and network concurrency 4.
No additional test invocation followed. The 48/3/5 receipt describes the fixture
before correction and the dependency manifest before dotenv removal.

Exact command/config, full log, JSON test report, controller, tested-input hashes
and post-run correction/removal hashes are retained at
`~/.local/state/gmax-dependency-tests/20261029-focused-se75mo3b/`
(`tests-receipt.json`, `results.json`, `validated-inputs.json`,
`post-run-correction.json`). Prune/FTS parent guards were exercised with mocks;
native Python 14.0.2 read/write compatibility, packaged consumers, other npm SDKs
and the corrected schema fixture remain unqualified. No profile, model/server
load, production store operation, global install, daemon restart, version bump,
commit, publication or P3 handover was selected by this dependency batch.
Pending prompts, other dirty work and the separate delivery records are preserved.

## Approved delivery resumed — October 29, 2026

The user explicitly selected one fresh guarded preparation window after reviewing
the prior host-wide swap failure. Prior failed receipts remain unchanged. Reuse
the unchanged emitted compiler/runtime outputs: the previous compiler exited0,
but its combined host guard failed; no passing guarded compiler result is claimed.
Source/fixture bytes match selected commits and artifact content contains both
MCP-profile and table cleanup changes; no source or native runtime changed since
emission. Fresh packaging/admission uses the same twoCPU/nice10/2GiB/180s/
min8GiB/zero-swap limits, with no automatic second retry. No tests/native cases,
LLM/relevance/profile work is added. Public109 dependencies (SDK0.40/Python13/
qualified Rust12) remain isolated from later unrelated dependency work. Complete
one publication,109rollback P3 handover/plugin refresh and selected Codex core8
registration; actual provider advertisement remains separate from direct listing.


## MCP and table-cleanup delivery — SAFETY STOP BEFORE PUBLICATION

**October 29, 2026:** user “ship it” selected the complete MCP64d10ed,
receiptfff1556, plan0b98ac8, deterministic Table-cleanup37aa904 and required
README/catalog/docs release, P3 rollback/handover and selected Codex core8 setup.
The full candidate is assembled on public109records `aa7985a` in
`.claude/worktrees/gmax-mcp-cleanup-release-026110`; v0.26.110 was confirmed unused
in public tags/registry. No version bump/tag/source commit/publication was made.
Unrelated later dependency/Arrow/Lance0.41 upgrades and ColBERT/private/ITA work
were preserved and excluded; candidate uses the published109 Lance0.40/Python13/
qualified-Rust12 dependency baseline. All three new selected fixture files exist;
selected product source/fixtures byte-match the committed implementation.

**Actual safety blocker:** isolated frozen/offline, script-disabled dependency
preparation passed. The ONE combined emitted production compilation
`node_modules/.bin/tsc --incremental false` exited0, as did official SDK/runtime
preparation, chmod and existing qualified bounded-runtime copying. However,
that combined controller **FAILED** its final zero-host-swap-growth guard:
**14,573,568 bytes** growth. Elapsed **3.408306s**, peak sampled aggregate owned
RSS **381,321,216 bytes**, final available **30,335,418,368 bytes**, no live owned
processes. Limits unchanged: two CPUs0/1, nice10,2GiB owned RSS,180s deadline,
min8GiB available, zero swap growth. Exit0 is not a passing guarded result.
The retained global counter does not attribute swap growth to the compiler,
preparation or a particular unrelated process. No new window/rerun or cap raise.

**Disposition:** stop before versioning, pack/publication, P3/package/plugin
handover or selected MCP configuration/refresh. No new tests or native/model/
LLM/runtime-feature/relevance calls, metadata RPC, maintenance/indexing, remote
builder/review/profile/audit or service action. Existing36/36 fake-only evidence
is retained, with its later literal-name fixture tightening still unrerun; it
does not validate the cleanup or override this guard failure. No new native
compatibility evidence, RSS/fan/cache-eviction or relevance benefit is claimed.
Current release remains109; exact109rollback/core8 activation were not performed.
Prior observed active catalog329/full28 remains the last pre-activation state;
Gmax repo not_registered, quality attempted-query count unknown/no retry.

**Preserved continuation, not an automatic retry:** candidate, exact selected
patch and locked local dependencies are ready. The failed guarded preparation
needs a separately selected safe continuation before pack/version/tag/publish;
then the already specified109rollback P3 handover/plugin refresh, selected-server
core8 env and direct-vs-active catalog verification remain unfinished. No new
code/test/review gate was introduced, and no source defect was reported by tsc.
Full receipts/logs/source/dirty-index before-images:
`~/.local/state/gmax-delivery/20261029-0.26.110/`
(`deps-controller-receipt.json`, `compile-prep-receipt.json`, phase logs,
`selected-local.patch`, `release-worktree.txt`). All owned child groups closed.
CPU/backend/resource-history work remains deferred; saved prompts untouched.


## Apache Arrow JS 21.2 — COMPLETE LOCALLY

**October 29, 2026:** user “do 2” selected the second major-dependency proposal,
following the coordinated storage upgrade. `package.json` advances
`apache-arrow` **^18.1.0 → ^21.2.0**; pnpm locks and installs **21.2.0**.
The existing LanceDB SDK/native 0.41.0, Python maintenance 14.0.2, Rust helper,
generated SDK runtime/provenance and model pins are unchanged.

The [SDK 0.41.0 manifest](https://github.com/lancedb/lancedb/blob/v0.41.0/nodejs/package.json)
accepts Arrow `>=15.0.0 <22.0.0`. Source/declaration inspection compared the
installed 18.1.0 package with the integrity-verified official 21.2.0 archive.
Gmax's `Schema`, `Field`, scalar/list/`FixedSizeList` constructors and
vector/batch `toArray()` APIs remain available; `StructRowProxy` declarations
are unchanged. The new schema/vector/batch branding and optional batch metadata
need no Gmax adaptation. Application source, fixture source and schema/row
materialization behavior were not changed; no fixture was executed.

Both local pnpm operations used `--ignore-scripts`, two CPUs, nice10, a 180s
deadline and network concurrency 4: lock-only resolution followed by frozen
installation. pnpm's normal supply-chain policy verification passed. This batch
adds 4 lock package entries and removes 20 obsolete entries, including Arrow 18,
its old CLI dependencies, `json-bignum` and FlatBuffers 24; Arrow 21 reuses the
already-locked FlatBuffers 25. The root and both installed/generated SDK paths
resolve the same Arrow 21.2.0 entry, verified by module-path resolution without
importing Arrow or native code. Existing generated SDK provenance is unchanged;
the application was not rebuilt and the generated SDK was not regenerated.

Scoped manifest/lock diff inspection and source/provenance hashes are retained
with before-images and upstream declarations under
`~/.local/state/gmax-arrow-upgrade/20261029-21-6pylokfh/`
(`completion-receipt.json`). No tests, typechecks, builds, standalone audits,
native imports/store/model operations, profiles, global installation, release or
daemon restart. Native interchange and runtime compatibility are **UNTESTED**;
no CPU/memory improvement is claimed. Earlier evidence applies to its original
dependency versions. All prior approved changes and unrelated work are preserved;
earlier “Arrow unselected” statements below describe their original batches.

## LanceDB 0.41 / Lance 14 storage upgrade — COMPLETE LOCALLY

**October 29, 2026:** user “do 1” selected the coordinated SDK/native/Python
upgrade from the major-dependency proposal. The separate JavaScript Arrow
upgrade was not selected. Implementation, existing fixture expectations,
manifests, lockfiles, notices, generated vendor runtime and documentation are
complete together in the working tree. No version bump, commit or release for
this storage batch. Separate cleanup/MCP changes and their records are preserved.

**Selected versions and contracts:**

- `@lancedb/lancedb` and all seven optional native platform packages advance
  **0.40.0 → 0.41.0**. The
  [official SDK Cargo manifest](https://github.com/lancedb/lancedb/blob/v0.41.0/Cargo.toml)
  pins embedded Lance **14.0.2**. JavaScript Arrow remains **18.1.0**, within
  the SDK's declared `>=15.0.0 <22.0.0` peer range.
- Python maintenance advances **pylance 13.0.0 → 14.0.2**. Its lock changes
  only pylance and the required namespace packages: `lance-namespace` and
  `lance-namespace-urllib3-client` **0.11.1 → 0.13.0**. Python >=3.10 and the
  existing PyArrow version remain supported by upstream package metadata.
- Prune/FTS helpers and the standalone recovery utility require exactly
  **14.0.2**; new parent-side result validation requires that engine too.
  Persisted prune/FTS receipt readers retain engines **12.0.0**, **13.0.0**
  and **14.0.2**, preserving historical evidence without relabeling it.
  Existing fake/native fixture versions are aligned; the Python wrong-engine
  fixture now rejects 13.0.0. Fixtures were edited, not executed.
- The separate bounded-maintenance Rust executable remains Lance 12/Arrow 58,
  with its prior minor dependency edits preserved. No artifact is rebuilt,
  qualified, relabeled or enabled. Containment, leases, host limits, rollback,
  tokenizer validation, accepted FTS formats 1–3 and model identity are unchanged.

**Source compatibility evidence, not runtime qualification:** compared pinned
[Python 13](https://github.com/lance-format/lance/blob/v13.0.0/python/python/lance/dataset.py)
and [Python 14.0.2](https://github.com/lance-format/lance/blob/v14.0.2/python/python/lance/dataset.py)
sources. `create_index_uncommitted`, `commit_existing_index_segments`,
`list_indices`, `index_statistics`, `get_fragments` and `config` retain the used
signatures and implementations. `cleanup_old_versions` adds optional
`delete_concurrency`; the existing explicit-version, tagged-version and deletion
rate arguments remain available. `versions()` now delegates timestamp conversion
to a shared utility. The serialized `InvertedIndexParams` struct is unchanged
between 13 and 14; builders still serialize it as `params` metadata for staged
and committed FTS segments. Strict physical metadata checks remain intact.
SDK declaration inspection found breaking lazy-listing/realtime APIs unused by
Gmax; no compatibility adapter or new feature was added.

**Local resolution and runtime preparation:** pnpm lock resolution and the
frozen local installation used `--ignore-scripts`, two CPUs, nice10, bounded
deadlines and network concurrency 4. The installation also synced the earlier
approved 17 npm minor/patch updates into `node_modules`; their earlier completion
record below describes the historical lock-only state before this installation.
pnpm's normal supply-chain policy verification passed; the eight new release-age
exceptions name only the exact selected SDK/native 0.41.0 versions.
The installed SDK and Linux x64 GNU native package metadata both report 0.41.0.
uv resolution used the existing Python 3.13 interpreter, `--no-build` and
`--no-python-downloads`; the final maintenance lock passed an offline consistency
check. No Python environment was installed or native library imported.

The official SDK archive was verified against its registry SHA512 integrity.
The existing `prepare-lance-runtime.cjs` copied its runtime/notices and generated
provenance without executing the SDK. All **60 official runtime files** match
the downloaded archive byte for byte; the tracked Apache license is unchanged.
The old generated directory was retained before replacement, so the fresh
`dist/vendor/lancedb` contains no stale SDK files. Generated entry SHA256:
`94c176eb8929639acad70b3c389a1eb2a1b57a02906293a70f7b10cc6bd3232f`.
`NOTICE` identifies 0.41.0. Application JavaScript was not rebuilt.

Before-images, versioned upstream sources/diffs, original generated runtime and
file-hash provenance receipt are retained under
`~/.local/state/gmax-lance-upgrade/20261029-041-m4w_0j10/`
(`upstream-sources.json`, `runtime-preparation.json`). Scoped source/fixture/lock
diff and syntax inspection provide the remaining local evidence.

**Limits and preservation:** no tests, typechecks, compilation, native store
smoke, standalone audits, independent review, profiles, models, service startup,
live store operations or daemon restart. Native ABI, helper read/write and
cross-version storage behavior are **UNEXERCISED**; no performance improvement
is claimed. Global installations and the running daemon are unchanged; generated
vendor preparation is not a new runnable/qualified application build. Earlier
MCP/compiler/native evidence does not validate this dependency state. Existing
unrelated work, earlier approved minor changes and pending prompts are preserved.
Arrow 21, Hugging Face Hub 2, ONNX changes and release/P3 handover remain unselected.

## Deterministic write-table cleanup — COMPLETE LOCALLY

**October 29, 2026, user “go”:** the selected source/docs/local-commit batch is
complete, source-inspected only. This supersedes the historical unselected
Table-handle recommendation below; it selects no release or verification round.
Existing MCP implementation **64d10ed** and receipt/docs **fff1556** remain intact
and local/unreleased alongside this cleanup. Deployed 0.26.109 is unchanged.

`src/lib/store/vector-db.ts` now closes each operation-owned Table in `finally`:

- `insertBatch`: await `add` and mark the committed write, then close before the
  write gate finishes. Its schema-error diagnostic awaits `schema` and closes
  its separate handle whether schema inspection or the existing diagnostic throws.
- `deletePaths` and `deletePathsExcludingIds`: await each existing query/delete
  and close after all batches, including no-match results and failures. Empty
  input/missing table still returns without creating or disposing a handle.
- `ensureTable`/`ensureTableUnsafe`: close a newly acquired handle if validation,
  schema setup or seed removal fails before ownership transfers to the caller.
  Successful acquisition still returns an open handle. `openExistingTableUnsafe`
  retains failed-acquisition cleanup without masking its original error.

The narrow `closeOwnedTable` helper invokes synchronous `Table.close()`, preserving
an in-flight operation error if close also throws; a close-only error after
successful work propagates. The installed official SDK 0.40.0 declaration
(`node_modules/@lancedb/lancedb/dist/table.d.ts`, `Table.close`) documents resource
release, repeat-safe close and rejection of later use. Its `LocalTable.close`
implementation delegates directly to native close; `Connection.openTable`
constructs a new local wrapper. No SDK/native code was executed to inspect this.

**Ownership and behavior:** shared Connection/Session, native cache lifetime,
leases, write-gate admission/draining, SQL predicates, batch sizes, committed-write
markers and independently pinned/shared reader handles remain unchanged. Only
locally acquired handles are disposed, after their awaited work settles. The
existing schema diagnostic/error translation is retained. No broader handle,
worker, cache, recycle or memory-policy refactor and no fixture change.

**Verification and limits:** scoped source/control-flow/diff and whitespace
inspection only. ZERO tests, typechecks/compilation, builds, native/store/model/
MCP/search/status calls, probes, profiling, independent review, package/version/
release, service/client/config operations, remote actions or pushes. Earlier MCP
36-test/compiler receipts do not validate this changed source. Closing a handle
does not establish allocator/cache eviction, lower RSS, a leak cause, fan or
relevance gains. The memory guard evidence is unchanged; Platform quality remains
unmeasured with attempted-query count **unknown**, without retry/reset authority.
CPU attribution, resource history and backend experiments remain unselected.
Pending prompts, unrelated dependency/ColBERT/private work and index/ITA entries
are preserved. No next execution starts automatically.

## Minor and patch dependency updates — COMPLETE LOCALLY

**October 29, 2026:** user “do the minots” selected minor/patch dependency
updates following the read-only registry comparison. Direct edits and lockfile
resolution are complete; no package version, commit, publication or deployment.

- **npm:** 17 manifest entries updated with the pnpm lock: Transformers.js
  4.3.2; MCP server/client/core 2.4.0; OpenTelemetry API 1.10.0; ignore 7.0.14;
  LMDB 3.5.9; numkong 7.8.6; OpenAI 7.45.1; uuid 14.0.3; web-tree-sitter
  0.27.1; Biome 2.6.4; Node types 26.6.6; legacy MCP fixture 1.32.2;
  node-gyp 13.1.0; tsx 4.23.15; Vite 8.3.5; Vitest 5.0.5. Override floors
  advance qs to 6.17.1, Hono to 4.13.14 and its Node server to 2.1.5.
  Release-age exceptions are exact selected versions, including Biome's matching
  platform packages; script/build permissions are unchanged.
- **Granite Python:** 21 existing locked packages advance within their numeric
  major, including FastAPI 0.162.0, Uvicorn 0.54.0, MLX-LM 0.32.2, MLX/Metal
  0.32.4, Transformers 5.21.1 and setproctitle 1.3.8. The updated transitive
  graph adds 9 packages and removes 18 no-longer-required packages, including
  the datasets/aiohttp/Pandas/PyArrow branch. Advisory floors are preserved or
  raised, including constraints on packages no longer required by the graph.
  Hugging Face Hub is selected at 1.33.0 to avoid the resolver's initial 2.x
  selection. These are dependency changes, not model weights or configuration.
- **Gemma Python:** FastAPI 0.156.4 → 0.162.0, Starlette 1.9.0 → 1.10.0 and
  certifi 2026.10.19 → 2026.10.23; other lock versions are retained. HTTP/TLS
  manifest floors are aligned. MLX 0.32.3, Transformers 5.20.2, the MLX-VLM
  Git revision and `gemma-contract.json` remain unchanged: the backend checks
  exact runtime versions and hashes that contract into its identity.
- **Rust:** object_store 0.14.1 → 0.14.2, uuid 1.27.0 → 1.29.0,
  Tokio 1.53.2 → 1.54.1, serde_json 1.0.151 → 1.0.154 and libc
  0.2.190 → 0.2.191. Cargo generated the lock; existing Lance 12/Arrow 58
  engine pins remain unchanged. No native artifact is built or relabeled.

**Compatibility exclusions:** dotenv 18, JavaScript Arrow 21, Python Lance 14,
Rust Lance 14/Arrow 60 and other major changes are excluded. LanceDB/all native
npm packages remain 0.40.0 with Python maintenance 13.0.0: the official
[SDK 0.41.0 manifest](https://github.com/lancedb/lancedb/blob/v0.41.0/Cargo.toml)
embeds Lance 14.0.2, requiring the excluded major maintenance alignment. ONNX
Runtime remains 1.30.0, matching Transformers.js 4.3.2, to preserve a single
runtime version. No Gemma contract, index or model identity is changed.

**Resolution and inspection:** pnpm ran locally with `install --lockfile-only
--ignore-scripts --no-frozen-lockfile --network-concurrency=4`; its normal
supply-chain policy verification passed. uv ran locally with `--no-build
--no-python-downloads` and the existing Python 3.13 interpreter. The first
Granite attempt refused dynamic Git metadata because builds were disabled;
subsequent resolution supplied static metadata from the exact pinned upstream
requirements/pyproject files. Resolution-only metadata overrides were removed
from the final lock manifests, retaining the generated package graph and hashes.
Both final Python locks passed `uv lock --check --offline --no-build
--no-python-downloads` without metadata overrides. Cargo/rustc were unavailable
on PATH, so checksum-verified official components in a temporary directory
provided Cargo resolution and compiler-version discovery only. All resolvers
used two CPUs, nice10 and bounded deadlines. Scoped manifest/lock parsing and
diff inspection found no existing-package numeric-major upgrades.

**Limits:** no tests, typechecking, compilation, standalone audits, independent
review, native/model imports, model/server startup, store actions or profiles.
Project environments/node_modules and installed/live runtimes are unchanged;
runtime/API/ABI compatibility is untested. Unrelated working-tree changes and
all pending prompts are preserved. Earlier MCP verification applies only to
its recorded dependency state and does not validate these new versions.

## MCP core/full local implementation — COMPLETE LOCALLY

**Batch `mcp-core-full-20261029`, October 29, 2026:** user “go” selected
stages1–6 of the plan below; implementation, fixtures, README and owning docs are
complete locally. Stage7 packaging/publication/P3/core activation is NOT selected.
Parent orchestration-only, no further agents, pending prompts untouched.

Startup-only `GMAX_MCP_TOOL_PROFILE=core|full` preserves unset->full28, exact
core8 order and all full input signatures; invalid/empty values refuse on stderr
with exit2 before resource/transport work. Each lifecycle captures one selection
for all discovery factories. No call-triggered expansion or client refresh claim.
Explicit effect annotations are independent of output schema presence; descriptions
acknowledge watch/lease/model/log/report writes and the deliberately disabled
summarizer's compatibility result. Existing startup/scheduling/lease rules remain.

Review inference rejection, timeout and invalid output now fail instead of
returning clean; genuine empty-diff and clean/finding successes retain their
shapes. Existing MCP isError, foreground CLI exit1/finally cleanup, and background
queued acknowledgement/error-log callsites are preserved. Optional signal flows
through MCP ping/llm-start and both libraries, including health/all inference
rounds/forced synthesis and pre-report checks. Started native context/dispatch
work settles before local store close; context selection retains its15s deadline
and clears its timer. Abort does not kill shared model/daemon/native work or undo
a completed synchronous write; accepted server-side model work may continue.

Exact selected paths (the whole local batch): `src/commands/mcp.ts`,
`src/lib/llm/investigate.ts`, `src/lib/llm/review.ts`,
`tests/mcp-profiles.test.ts`, `tests/review-failure.test.ts`,
`tests/llm-request-lifecycle.test.ts`, `README.md`, `docs/plans/gmax-delivery.md`,
`docs/future-sessions.md`. Implementation commit: **64d10edb3ba9a345ffe5143cd8eb79bf93bd1616**.
Only selected deltas are committed; unrelated ColBERT work, older private README/
plan/handoff history and index/ITA entries remain outside this batch.

**Approved verification used exactly once each, with no reruns:**

- One fake-only invocation: `pnpm exec vitest run --config
  ~/.local/state/gmax-mcp-core/20261029-local/focused.vitest.config.mjs
  tests/mcp-profiles.test.ts tests/review-failure.test.ts
  tests/llm-request-lifecycle.test.ts` — **3 files / 36 tests passed**, runner
  exit0/controller passed; elapsed **1.640892s**, peak sampled aggregate owned
  RSS **491671552 bytes**, final available **34620256256 bytes**, swap growth0,
  no live owned processes. The small private config bypasses the repo global
  grammar-download setup, with no extra fixture campaign. The `pnpm exec`
  wrapper unexpectedly printed a cached supply-chain/install check and ran the
  existing postinstall (“already up to date”); source inspection confirms that
  script only prints guidance. Manifests/lockfiles are unchanged and no client
  configuration/service action followed. This was not another requested audit.
- One production compilation: `node_modules/.bin/tsc --noEmit --incremental false`
  — compiler exit0/controller passed, elapsed **0.842497s**, peak sampled
  aggregate owned RSS **339156992 bytes**, final available **34764148736 bytes**,
  swap growth0, no live owned processes. It excludes test typechecking and emits
  no package/distribution. No second compilation/build is inferred.
- Both used the retained guard convention: two CPUs0/1, nice10,180s deadline,
  max2GiB aggregate owned RSS, min8GiB available, zero swap growth, owned
  TERM/KILL cleanup. Guards passed. Source/fixture/README bytes were unchanged
  after these checks, except the core-catalog fixture expectation was tightened
  to an independent literal eight-name list instead of importing the production
  list. This fixture-only correction is **not rerun** under the spent allowance;
  production source and README remain exactly those that passed. Final docs
  bookkeeping followed. The36/36 result applies to the pre-tightening fixture.

Private retained before-images, validated-input hashes, exact commands, controller,
focused config, complete logs and numeric receipts:
`~/.local/state/gmax-mcp-core/20261029-local/`
(`tests-receipt.json`, `compile-receipt.json`, `validated-inputs.json`). The metrics
above are durable summaries; private paths are supplementary. Scoped diff/link
inspection supplies documentation verification, not another suite or review.

**Limits:** fake SDK/IPC/OpenAI/store/graph/report/CLI fixtures establish local
contracts, not live transport/native/model inference or deployed behavior. No
independent review or whole28-tool result/schema campaign. Local/unreleased on
0.26.109; retained active parent catalog remains **329 / full28 Gmax**, selected
client env unchanged, current repo **not_registered**. No version/tag/push,
packaging, P3 operation, activation, live MCP/native/store/model/search/status call,
profile/benchmark or relevance retry. Native Table-handle cleanup and relevance/
CPU/backend/resource-history work remain deferred. Stage7 requires later express
selection; do not start it or request another milestone as part of this closeout.

The original plan below is retained with stages1–6 checked; its initial
READY/AWAITING START authorization statements are historical to the later “go.”

## MCP core/full profile and correctness batch — READY/AWAITING START

**Plan ID: `mcp-core-full-20261029`. Planning selected October 29, 2026; implementation,
verification and delivery NOT authorized.** The user accepted the completed one-pass
review and asked for a plan. This is its finite implementation checklist, not another
independent review or a new test/release permission. The umbrella remains active;
READY/AWAITING START describes this batch, not a Runlist lifecycle transition.
Parent remains orchestration-only. No further agents are authorized by this plan.
Each owner returns within 45 minutes; this plan creates no delegated work.

Baseline: released **0.26.109**, source
`60bc601196075961367d0fa58e511090c9ddcb82`; discovery docs `8e8f0cd`, then catalog
closeout `b8e87c6`. Retained parent actual catalog **329 total / 28 Gmax tools NOW**;
the separate old child remains **301 / no Gmax**, not global invisibility. This
checkout is still `not_registered`, `matchedRoot=null`, daemon `unobserved`.
These are retained observations, not fresh RPCs. No indexing or other-corpus
search is implied. Native Table-handle cleanup, relevance attempts (attempt count
unknown/no retry), CPU/backend/resource-history work remain deferred/out of scope.

### 1. Freeze the startup profile and compatibility contract

- [x] In `src/commands/mcp.ts`, read `GMAX_MCP_TOOL_PROFILE` once at command
  lifecycle entry, before client/resource registration, timers or `serveStdio`.
  Absent means `full`; exact `core` and `full` are accepted. Empty, whitespace,
  case variants and any other present value fail closed: one stderr diagnostic
  naming the accepted values, exit code **2**, no stdout/protocol/catalog and no
  startup work. This follows the CLI's invalid invocation exit convention
  (`src/bin.ts`); never fall back to the broader profile for a typo.
- [x] Capture the immutable selection outside `createServer`; every pinned
  connection/disposable discovery factory in that lifecycle uses the same set.
  Core is exactly, in this deterministic order: `repo_status`, `list_projects`,
  `semantic_search`, `list_symbols`, `extract_symbol`, `code_skeleton`,
  `trace_calls`, `impact_analysis`. Full retains all **28 existing names and
  input signatures**, including the disabled summarizer compatibility entry.
  Preserve existing result/success shapes and full catalog ordering. Use a
  fixed core ordering, not registry readiness, to determine membership.
- [x] Recommend explicit `core` for new/selected clients. Ship the selectable
  profile separately from migration: existing registrations without the env
  override stay full28. STDIO command `gmax`, args `["mcp"]` stay unchanged;
  no installer rewrite, T3 adapter/code or protocol migration. No tool-call
  side effects enable names, no automatic cwd/registry catalog reshaping, and
  no promise to force a client refresh. Derive server instructions from the
  captured profile so core instructions do not recommend unavailable tools.

### 2. Describe environmental effects and disabled functionality honestly

- [x] In `src/commands/mcp.ts`, make explicit annotations part of each tool's
  registration metadata, independent of `MCP_READ_OUTPUT_SCHEMAS`. Keep input
  and existing output schemas intact. `repo_status` is read-only/closed-world;
  the 27 helper tools can log calls, and 20 acquire/renew watch leases. Avoid
  claiming those tools never modify their environment. Do not change logging,
  watching, startup, scheduling, leases or model enablement to improve hints.
- [x] Settled conservative metadata: `repo_status` gets readOnly=true,
  destructive=false, idempotent=true, openWorld=false. The following watch-capable
  tools get readOnly=false, destructive=true (background reconciliation can
  replace/delete indexed rows), idempotent=false, openWorld=false:
  `semantic_search`, `code_skeleton`, `trace_calls`, `extract_symbol`, `peek_symbol`,
  `dead`, `audit`, `surprising_connections`, `get_neighbors`, `find_paths`,
  `subgraph_for_files`, `list_symbols`, `related_files`, `recent_changes`,
  `diff_changes`, `find_tests`, `impact_analysis`, `find_similar`, `build_context`,
  `review_risk`. These are conservative effect hints, not a claim of source-file
  deletion. The remaining seven (`index_status`, `list_projects`,
  `summarize_directory`, `summarize_project`, `investigate`, `review_commit`,
  `review_report`) get readOnly=false, destructive=false, idempotent=false,
  openWorld=false, reflecting logging/startup/additive report writes and the
  local closed domain. Hints remain advisory; no automatic consent bypass.
- [x] Descriptions distinguish bounded repo setup, all-project status, index
  reads/watch acquisition and explicit local-LLM startup/report writes. Keep
  the no-autostart safety switch and large-model authorization rule. Describe
  `summarize_directory` as disabled; return an explicit disabled/unavailable
  message instead of implying there were no eligible chunks. Retain its name,
  arguments and text result envelope in full; exclude core. Leave the no-op
  in `src/lib/index/summaries.ts` disabled; do not resurrect the summarizer.

### 3. Propagate review failures through every existing caller

- [x] In `src/lib/llm/review.ts`, replace the inference catch returning
  `clean:true` with a meaningful thrown failure (preserve cause/message),
  including transport timeout. Preserve `ReviewResult` for successful clean
  and findings cases; an empty diff remains genuinely clean. Never append a
  successful review report after inference failure. Keep failure distinct from
  caller abort. Empty/unparseable inference output must also fail rather than
  letting `parseFindings`' fallback empty array become a clean verdict; retain
  the existing supported JSON/fence extraction for valid responses.
- [x] Callsite map, to retain shared-helper compatibility: MCP
  `src/commands/mcp.ts:3352-3404` catches and returns `isError:true`; foreground
  `src/commands/review.ts:116-136` already catches, prints `Review failed`, sets
  exitCode=1 and finally calls `gracefulExit`; daemon
  `src/lib/daemon/daemon.ts:2983-3006` already catches/logs failure inside its
  shared operation. Background CLI (`review.ts:72-94`) and
  `src/lib/daemon/ipc-handler.ts:457-462` acknowledge **queued**, not completed.
  Preserve that contract and do not fabricate successful background review.
  No caller API/CLI rewrite is needed; exercise the foreground catch with fakes.

### 4. Carry caller cancellation without taking shared-process ownership

- [x] `src/commands/mcp.ts`: use the existing request signal (`mcpSignal`) for
  the two LLM startup IPCs and their bounded daemon preflight. Use the existing
  signal-aware `sendMcpCommand` with ping's existing 2s timeout and llm-start's
  existing 90s timeout; check cancellation before/after startup and before
  entering a library. Do not expand `isDaemonRunning` for unrelated callers.
  Thread optional `signal?: AbortSignal` into both library options; absent
  signal preserves direct CLI and background behavior.
- [x] `src/lib/llm/investigate.ts`: check before resources/health/each round,
  before and after each internal tool dispatch and before returning an answer.
  Pass `{signal}` to `client.models.list` and the second options argument of
  **every** `chat.completions.create`, including the forced final answer.
  `src/lib/llm/review.ts`: pass `{signal}` to inference, check around context
  work and after inference/parsing, then immediately before synchronous
  `appendReview`. Abort must escape context/risk fallback catches and health
  catch remapping; normal non-abort degradation remains as before.
- [x] Preserve native ownership: an in-flight native context/tool operation
  need not be interruptible. Stop scheduling subsequent work, settle/drain
  already-started owned native promises before closing their local VectorDB
  in `finally`, and do not race abort against store close. In review context
  gathering, retain the existing bounded context-selection timeout, clear its
  timer, and drain launched work on cancellation before cleanup. Cancellation
  prevents the report append when observed before its synchronous boundary;
  it cannot undo a completed write or preempt synchronous JS mid-write.
- [x] Do not stop/kill a shared model server, daemon, worker/native job or
  another client's leases. Socket abort settles the caller; an already-accepted
  `llm-start` may still complete on the daemon. HTTP abort releases this request,
  not a guarantee of server-side inference quiescence. Keep these limits in
  README; no `llm-stop`, service signal, server lifecycle or engine rewrite.

Installed API grounding (read-only source evidence): server SDK 2.3.0
`ServerContext.mcpReq.signal` is an AbortSignal in
`node_modules/@modelcontextprotocol/server/dist/createMcpHandler-D4NN8WsG.d.mts`;
the existing adapter is `src/lib/utils/mcp-execution.ts`. OpenAI 7.15.0 accepts
`RequestOptions.signal` in `node_modules/openai/internal/request-options.d.ts`;
`models.list(options)` and `completions.create(body, options)` accept it, and
`node_modules/openai/client.mjs` distinguishes user abort. Daemon IPC
`src/lib/utils/daemon-client.ts:23-85` already accepts signal, removes its listener
and destroys its owned socket, returning `{ok:false,error:"aborted"}`; callers
must recheck their signal rather than turn cancellation into a normal failure.

### 5. Add minimal fake-based fixtures; propose one verification budget

- [x] Add **only three focused fixture files**: `tests/mcp-profiles.test.ts`
  (mock SDK/registration, registry, IPC, resource client, timers, logging and all
  native/model constructors); `tests/review-failure.test.ts` (mock OpenAI, git,
  context/store/report and CLI lifecycle); `tests/llm-request-lifecycle.test.ts`
  (controllable deferred OpenAI/IPC/native fakes and request AbortControllers).
  Reuse the in-process registration pattern from `tests/mcp-read-verbs.test.ts`,
  not the subprocess campaigns in `tests/mcp-sdk-v2.test.ts`. No real socket,
  child/server process, store/model/search, user cache or shared service access.
- [x] Exact assertions: explicit core eight/order; full28 and absent->full
  retain the frozen name set and representative existing input signatures;
  each invalid value rejects before registration/startup; changing env after
  entry cannot change later factory
  catalogs; no tool-triggered expansion. Assert annotation presence and the
  representative setup/watch/log-only/LLM-report effects, independent of output
  schema presence; disabled summary is explicit and absent from core. Do not
  add an optional 28-tool result/schema matrix or token/overhead benchmark.
- [x] Review fixtures: genuine empty-diff clean, successful empty findings,
  successful findings keep their shapes; inference rejection, timeout and
  invalid output fail with no append, MCP isError and foreground CLI nonzero
  (mock `gracefulExit`, no subprocess). Cancellation fixtures cover pre-abort
  (no startup), abort during llm-start (no library), abort during health/inference
  (same signal reaches request), abort between dispatches/rounds (no next call
  or forced-final request), cancellation during native work (close after drain),
  and abort immediately before report append (zero write). One other fake
  request continues; no shared kill/stop/unwatch is emitted. Include listener/
  timer cleanup and non-abort error preservation, not new process campaigns.
- [x] **PROPOSED, NOT AUTHORIZED NOW:** one local invocation,
  `pnpm exec vitest run tests/mcp-profiles.test.ts tests/review-failure.test.ts tests/llm-request-lifecycle.test.ts`;
  and one guarded production compilation,
  `node_modules/.bin/tsc --noEmit --incremental false`. Use the existing local
  compile-controller pattern (private controller
  `~/.local/state/gmax-local-integration/20261029-upgrade-discovery/compile-controller.py`),
  adapting only selected command/output paths. Keep 180s per invocation, 2GiB
  aggregate owned RSS, at least 8GiB available, zero swap growth, two CPUs/nice10,
  owned TERM/KILL cleanup and no survivors. The compiler emits no package.
  No second typecheck, full suite, audit, profile, benchmark, live LLM/native
  smoke, model load, semantic query or independent review. No rerun of passing
  cases or budget reset on failure; fix from retained evidence and disclose
  remaining validation limits. Production compilation excludes tests; the
  focused runner transpiles the fixtures, with no added test-typecheck gate.

### 6. Complete the selected implementation, fixtures and documentation together

- [x] Exact implementation edit set: `src/commands/mcp.ts`,
  `src/lib/llm/investigate.ts`, `src/lib/llm/review.ts`, the three fixture files
  above, `README.md`, `docs/plans/gmax-delivery.md`, `docs/future-sessions.md`.
  Read-only compatibility dependencies are `src/commands/review.ts`,
  `src/commands/investigate.ts`, `src/lib/daemon/daemon.ts`,
  `src/lib/daemon/ipc-handler.ts`, `src/lib/utils/daemon-client.ts`,
  `src/lib/utils/mcp-execution.ts`, `src/lib/utils/watcher-launcher.ts`,
  `src/lib/llm/report.ts`, `src/lib/llm/tools.ts`,
  `src/lib/output/mcp-results.ts`, `src/lib/index/summaries.ts` and
  `src/commands/codex.ts`; no edits there are presently required. No manifests,
  lockfiles, SDK/runtime upgrade, AGENTS/CLAUDE, T3 or service changes.
- [x] README explains core selection, compatibility default, invalid-profile
  refusal, full advanced names, environmental effects, failure/cancellation
  limits, unchanged registration and the difference between indexed readiness,
  advertisement and actual request protocol. Record actual evidence/limits in
  this plan and point the handoff here. Preserve all unrelated dirty/ITA/index
  bytes and private history. Complete the whole batch and selected verification
  before a scoped source/fixtures/docs commit or release preparation; never
  hide unfinished in-scope work in a release worktree.

### 7. Later delivery and core activation — conditional on one explicit selection

- [ ] A future start must state whether it covers implementation/verification
  only or **also** the complete following delivery sequence. Old release or
  installation permissions do not apply. Once selected, finish the chosen
  sequence without another milestone permission loop; stop only for an actual
  blocker, safety guard or user STOP. This plan itself authorizes none of it.
- [ ] After all source/fixtures/README/docs and the selected evidence are complete,
  make one scoped batch commit; prepare one release candidate/package from the
  complete selected source, preserving unrelated work. Package assembly is
  distinct from tests/compilation: the proposal uses applicable compiler
  evidence and the existing bounded packaging path without prepublish hooks
  silently adding tests/builds. If release needs emitted JS, select emission
  in the **one** guarded production compilation before execution (instead of
  `--noEmit`), or use matching emitted evidence; a noEmit receipt alone cannot
  produce/qualify changed dist. No second compiler invocation is inferred.
- [ ] Only if expressly authorized: version once, publish once via the existing
  release workflow, perform the normal guarded install/P3 handover preserving
  unit/store/model/CPU/resource limits and exact previous-install rollback.
  Reuse package/source evidence where applicable; any selected bounded
  identity/health reads are operational handover evidence, not another test or
  query round. No indexing, repair/FTS/prune, model load or relevance retry.
- [ ] Only in that later ratified handover, back up the **selected existing**
  standard client registration, change only its env override to
  `GMAX_MCP_TOOL_PROFILE=core`, retain `gmax` args `["mcp"]` and all other config,
  and use the client's supported restart/reconnect lifecycle. Observe its
  actual parent catalog for the exact eight Gmax names; do not assert a total
  catalog count or visibility in every child. At most one bounded selected
  metadata/catalog connection, no retrieval/tool-call campaign; `repo_status`
  only if separately included in the handover's metadata allowance. An
  unregistered current repo stays unregistered. If the host cannot refresh,
  report activation pending without T3 changes or endless reconnect attempts.
- [ ] Rollback activation independently: restore the owned prior env value
  (or remove only the newly added key), preserving other config, then the same
  supported lifecycle; full28 remains available. Retain the prior install for
  a separately needed package/P3 rollback. Record publication/source/package,
  install/handover, backup/rollback location and actual core catalog evidence
  or explicit pending state here and in the handoff; no secrets/private config
  contents in Git. Publishing a selectable core profile is not proof that the
  active registration has migrated. No extra acceptance/review/profile gate.

Official references retained from the completed review (checked October 29,
2026; no new browsing needed for this plan): MCP's current revision is
[2026-07-28](https://modelcontextprotocol.io/docs/2026-07-28/learn/versioning),
released [July 28, 2026](https://blog.modelcontextprotocol.io/posts/2026-07-28/).
[Tools/list and change subscriptions](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)
do not promise client auto-refresh or hidden tool search; a call must not expand
the modern connection catalog. SDK **2.3.0**, JSON-RPC **2.0** and date-versioned
MCP are separate; do not label this a migration to “MCP2.0.” The installed SDK
[dual-era STDIO entry](https://raw.githubusercontent.com/modelcontextprotocol/typescript-sdk/v2.3.0/packages/server/src/server/serveStdio.ts)
already supports modern and legacy clients. Actual parent request protocol
remains unknown: the retained handshake/metadata receipt does not record it.

## 0.26.109 shipped — Lance upgrade, discovery and standard MCP setup

**Retained October 29, 2026 evidence; not rechecked during this docs closeout.**
[0.26.109](https://github.com/reowens/grepmax/releases/tag/v0.26.109), source
`60bc601196075961367d0fa58e511090c9ddcb82`, is published. P3 was last verified
**ready/open/active** with configuration, unit, store identities and limits
preserved. Hooks were refreshed to enabled Claude plugin 0.26.109; all seven
selected payloads matched its CLI-selected cache. Exact 0.26.108 rollback is
recorded in the [completion evidence](assets/lance-discovery-release-20261029/completion.md).

The release includes SDK/native 0.40.0, embedded Lance 13 and Python maintenance
13.0.0. The separately qualified Rust engine remains 12, unchanged and not newly
qualified for forward mutation; full-table maintenance remains disabled. One
focused native invocation passed **3 cases**, with **8 unselected cases skipped**.
The final production compilation was reused. One publication was followed by
successful verification-only recovery from a registry metadata timeout; no
republish or performance/relevance claim.

Standard Codex STDIO registration (`gmax`, args `["mcp"]`) was repaired with other
configuration preserved. A direct 0.26.109 MCP connection advertised **28 tools**,
including `repo_status` and `semantic_search`; metadata reported Gmax
**not_registered** and Platform **indexed**, with its daemon ready. At the
earlier retained check on October 29, the active catalog had **301 entries and
no Gmax tools**. That is a dated prior observation, not the current parent state.
Registration/direct listing alone still do not prove attachment.

**Selected item 1 — agent visibility: COMPLETE for the parent provider.**
On October 29, 2026 the parent reported its current actual `ALL_TOOLS` scan:
**329 tools including 28 `mcp__gmax__` tools**, including
`mcp__gmax__repo_status` and `mcp__gmax__semantic_search`. All 28 descriptions
identify current repo `<repo>`,
`index=not_registered`, `matchedRoot=null`, `daemon=unobserved`.
This is actual parent catalog advertisement, superseding the earlier retained
301/no-Gmax parent visibility result; it is not inferred from CLI configuration
or the direct server's 28-tool listing. No reconnect/configuration change is
needed for this selected parent goal.

The owner's separate child catalog scan still has **301 tools / zero Gmax tools**.
Parent visibility is confirmed; child attachment is not. Neither observation
establishes search readiness for this **unregistered** repo. No indexing is
authorized. No search/status RPC, client process, provider reconnect or runtime
verification was performed to record this confirmation. No automatic cwd/catalog
refresh or visibility in every client is claimed.

README now documents current-repo status, standard MCP setup and these distinctions.
This closeout changes documentation only: no fresh RPC/service checks,
tests, builds or publication. Original quality attempt count remains unknown,
with no retry/reset. Table-handle cleanup remains proposed/unimplemented;
CPU attribution/resource history/backend experiments remain deferred.


## Historical 0.26.109 preparation — completed

This stage prepared the whole selected upgrade/discovery batch on public
0.26.108 history. Its approved publication, P3 handover, hook refresh and standard
MCP verification are now recorded above. The later parent catalog confirmation
also completes selected item 1; the earlier attachment condition is historical.
[Preparation evidence](assets/lance-discovery-release-20261029/preparation.md)
preserves the earlier scope and native-case selection. It does not authorize a
new test or query round. Older local/prepublication records below are historical.

## Upgrade and agent discovery — final local integration complete

**October 29, 2026 UTC.** Upgrade commit `4b414da` is retained: official
SDK/all npm native packages 0.40.0, embedded Lance 13, Python maintenance 13.0.0;
separate qualified Rust 12 maintenance remains unchanged/unqualified for core 13
mutation. The prior 58-file official generated SDK match was reused without
another preparation run. No version bump/publication/global install/P3 action.

All 16 frozen discovery files, including new `repo-status.js`/`repo-status.ts`,
are integrated along with durable ordinary-retrieval guidance. A targeted
macOS/Linux source check also fixed the plugin manager's hardcoded Claude cache
home: detection/removal now honor `CLAUDE_CONFIG_DIR` before the default home.
No runtime/client configuration was changed. [Discovery implementation and
standard MCP registration](gmax-agent-discovery.md#corrected-direction-existing-mcp-registration-no-t3-code-changes)
distinguish current-repo registration/index status, daemon state and actual MCP
attachment. The earlier T3 adapter proposal is withdrawn at the user's request.
**No T3 code changes are selected or shown necessary.** Use existing standard MCP
registration: STDIO command `gmax`, args `["mcp"]`. The current active provider's
registration/inheritance/launch/catalog state is unverified; absent advertisement
does not establish missing T3 infrastructure or a Mac/Linux cause. Gmax-owned
status/context works when the installed release and client integration consume
it; no automatic cwd/registry refresh is promised. The existing Codex installer
uses `codex mcp add gmax -- gmax mcp`; no registration or activation ran here.

[Final integration record](assets/local-integration-20261029/completion.md):
`node_modules/.bin/tsc --noEmit --incremental false` passed on final combined
source in 0.845s, peak 339,361,792bytes aggregate owned RSS, zero swap growth,
43,484,372,992bytes final available, no owned survivors. Two CPUs/nice10,
2GiB/180s, minimum 8GiB/zero-new-swap guards unchanged. An earlier integration
attempt before the later config-home fix had compiler exit 0 but **failed the
final host guard** on 6,283,264bytes global swap growth; its receipt is retained,
not called a passing guarded run. The subsequent material source fix received
one final authorized compilation; no passing check was repeated for receipts.
The upgrade-only 0.846s receipt predates discovery and remains historical.

Zero tests/test typechecks, hook/CLI/MCP startup, native imports/stores/models,
queries, profiles/benchmarks/audits/reviews or live host probes. Native and hook/
transport behavior remain unexercised; no RSS/relevance improvement claimed.
P3 remains the previously recorded deployed 0.26.108 (not freshly verified).
Quality attempt count remains unknown, ranks unmeasured, and no retry/budget reset.
Table-handle cleanup remains proposed/unselected; FTS complete and unchanged;
CPU attribution/resource-history/backend experiments remain deferred. All local
selected work is finished; stop without automatically activating or publishing it.

## Plan housekeeping closeout — October 29, 2026

The user explicitly selected closeout and archival of exactly the two records
below. Both were moved through Runlist to `docs/archived/`, marked `archived`,
and given completed closeouts. Historical content, dates and evidence are
retained; incoming/outgoing links and the document index are updated. The prior
five-plan inventory is now four managed nonarchived plans; the FTS note was
scoped into metadata as a reference document before its archive operation.

| Archived file | Closeout and retained evidence | Remaining scope |
| --- | --- | --- |
| [Architecture and operations history](../archived/architecture-operations-history.md) | Historical relocation completed October 28; archived October 29. Dated CLAUDE excerpts are preserved as history. | None in this record; current status belongs to this delivery plan and policy remains in CLAUDE/AGENTS. |
| [Fragment-bounded FTS release note](../archived/gmax-fts-fragment-release.md) | 0.26.103 source `82bae78`, [publication](#026103-publication-and-development-reconciliation-record--october-28-2026-utc) and [handover/catch-up](#026103-serving-production-fts-catch-up-complete--october-28-2026-utc) completed October 28; archived October 29. Final snapshot 8379 had zero unindexed rows. | None for this release note; later FTS history/current operations stay here and in the runbook. |

Needs an explicit disposition or carry-forward before archival:

- [Session-start hint trim](session-start-hint-trim.md): `queued-after`, updated
  October 24 (created October 22). Discovery commit `dbdb188` supersedes the old
  unconditional startup survey and removes its duplicated fallback, but the
  plan also requires moving the complete notation/role key into the skill.
  That key remains in `src/lib/help/agent-cheatsheet.ts`; the skill lacks the
  full key. Do not call the entire old plan completed. Decide whether to retain
  or carry forward that requirement before closing it as superseded; no new
  implementation or verification is selected by this inventory.
- [Local workers](gmax-local-workers.md): `partial`, updated October 27. Recorded
  P3/Windows typechecks and one Windows unit invocation cover their selected
  routes, not wider task/native/runtime/package or named Mac acceptance. Its
  completion-scope section explicitly retains those gaps. Keep the partial
  record unless those optional routes are explicitly retired or carried to a
  named owner; do not infer readiness from its three checked boxes.

Keep active/reference:

- This delivery umbrella owns current status, locally complete but unreleased
  upgrade/discovery, the unresolved production-memory cause, proposed/unselected
  Table-handle cleanup, missing quality rankings/unknown query count and deferred
  resource-history/CPU work. Its shipped 103–108 sections are historical records
  that could later be split out; the umbrella itself is not ready to archive.
- [Backend evaluation](colbert-backend-evaluation.md): `deferred`, updated
  October 29, with six open deliverables and measurement-gated experiments.
  Completed paired runs do not complete the remaining model/backend scope.
- [Agent discovery](gmax-agent-discovery.md) remains a local implementation and
  configuration-boundary reference; installed consumption/tool attachment is
  unverified. Do not mark it deployed or turn the withdrawn adapter into a task.

Exactly the selected two records are archived. Delivery, session hint, local
workers, backend evaluation, discovery and resource-history work remain in place.
No saved prompt was consumed, and no product/runtime/release action or new
verification was performed by this docs-only closeout.

## Stable Lance dependency upgrade — locally complete, not released

**October 29, 2026 UTC.** The explicitly selected stable dependency upgrade is
complete locally: official JS SDK/all seven npm native pins **0.39.0 → 0.40.0**,
embedded engine **12 → 13**, and Python maintenance **pylance 12.0.0 → 13.0.0**.
Manifest/locks, helper result guards, historical-receipt compatibility, existing
version fixtures, NOTICE and generated official runtime were updated together.
Exact pins are reproducibility choices, not a user freeze; the durable SDK
packaging rule now records that preference without current status/version data.

[Full selected-file, compatibility and preparation record](assets/lance-upgrade-20261029/completion.md)
and [guarded compiler receipt](assets/lance-upgrade-20261029/typecheck-receipt.json):
one production compilation passed, zero tests; two CPUs/nice10, 2GiB/180s,
minimum 8GiB/zero swap growth, no surviving owned processes. Installed SDK/native
and all 58 generated SDK files match 0.40.0; Python 13 wheels were installed without
native import. Python 14.0.2 forward-writer compatibility with SDK core 13 is not
established, so13.0.0 is the newest aligned stable maintenance selection. The
separate qualified custom Rust maintenance executable remains 12 and was neither
rebuilt nor relabeled; it is absent from generated runtime and full-table
maintenance remains disabled. Its cross-engine mutation use is not qualified.

**Limits:** native/store compatibility unexercised; no RSS improvement or search
quality gain claimed. No release/version bump/push/global install/P3 action.
The Table-handle cleanup remains unselected. The existing quality safety stop,
unknown attempted-query count and both existing case-set receipts remain intact;
no retry or query budget reset. CPU/backend/resource-history work stays deferred.
The approved local upgrade is finished; no further action starts automatically.

Project status belongs in this plan and its linked plans, never in `AGENTS.md` or
`CLAUDE.md`. [Architecture/operations history](../archived/architecture-operations-history.md)
preserves status, incident measurements and release context moved out of
`CLAUDE.md`; those excerpts are historical and add no execution authorization.

## Current direction — better search results

**Read-only memory investigation complete — October29,2026.** The
[evidence/source note](assets/search-quality-platform-20261029/memory-investigation.md)
validates the guard's MainPID-only Linux VmRSS/KiB-to-byte parsing, independently
of service/worker and owned-client RSS. The receipt's2,879,823,872byte value is
the final cleanup sample; the precise trigger sample/time and initial daemon-only
RSS were not retained. Initial service RSS already3,649,089,536bytes changed by
only479,232bytes during the1.118s controlled window. The same daemon's earlier
06:24 preflight recorded1,655,394,304bytes; the later increase is not attributed
to any workload or a version regression. Event heap/external/ArrayBuffers/cache
occupancy/uptime/queue/recycle counters are absent; old104/105 resource snapshots
are null, and the available daemon.log ends October27. Configured Session cache
capacities are not measured resident memory. Worker setting4 does not imply four
loaded workers and is not part of daemon-only VmRSS.

**Historical recommendation — now selected and completed locally above:** released108
`VectorDB.insertBatch`, `deletePathsExcludingIds` and `deletePaths` open
operation-local native Tables without deterministic `close()`; the write gate
only accounts writes. Add local `try/finally` closes after awaited work, including
the insertBatch schema-error handle, without changing connection/Session ownership,
insert/delete/meta order or a concurrent searcher's pinned Table. This is a real
source lifetime gap; GC/native retirement may eventually release handles, and
the retained evidence does not prove it caused the event or that closure will
reduce RSS below the guard. Do not turn it into a whole-repository handle audit,
new cache/worker budget, measurement campaign or query retry.

Released production recycle has five-minute sampling, a30-minute minimum age,
busy/maintenance deferral and a one-hour forced-deferral bound; the query guard
has no such waiting policy. Event-time uptime/recycle state and actual overrides
are missing, and the handover PID differs from the failed-query PID. Thus high
RSS at an immediate diagnostic guard does not establish failed recycling.
No new probes/RPCs, resource readings, tests/builds, models, source/config/index
edits, signals/restart, installs or release occurred in this investigation.
Only owning plan/handoff/evidence documentation changed; both original case sets,
all guard receipts, unknown attempted-query count and unmeasured quality outcome
remain intact. That investigation itself granted no implementation authority; the later user “go” selected only the local cleanup recorded above.

**Corrected Platform execution — SAFETY STOP, October29,2026 UTC.** The selected
`formatCents`, `<ErrorClass>` and `resolveActor` manifest was locked before the
same approved batch resumed with the actual registered Platform corpus. The
unchanged controller stopped the owned client on
`Production profile guard: daemon-rss-watermark`: sampled daemon RSS
2,879,823,872bytes exceeded the existing2,684,354,560byte (2560MiB) maximum.
No cap was raised and no new execution/retry followed the stop.

The client results checkpoint and stdout log are both empty (zero bytes).
Consequently no top10 list, score, expected rank, candidate trace or complete
search result is retained, and the exact attempted-search count is **unknown**.
An empty in-place checkpoint must not be interpreted as proof that zero calls
were attempted or as permission to reuse the budget. All three Platform case
outcomes are unmeasured after the guard stop, not passes, misses or proven
candidate exclusions. No relevance defect was selected and no source fix was
invented. The capture/checkpoint limitation is recorded, not expanded into a
new helper/diagnostics implementation or measurement campaign.

[Corrected pre-call manifest](assets/search-quality-platform-20261029/manifest.json),
[guard/cleanup receipt](assets/search-quality-platform-20261029/receipt.json),
[empty checkpoint retained as-is](assets/search-quality-platform-20261029/results.json)
and [honest classification/attempt-count limit](assets/search-quality-platform-20261029/analysis.json)
retain the actual disposition separately from the original Gmax artifacts.
Full local driver/controller/logs:
`~/.local/state/gmax-search-quality/20261029-platform-definitions/`.
The controller ended in1.117788604s, peak sampled owned RSS12,562,432bytes,
zero swap growth, minimum available memory46,909,988,864bytes. CPUs0/1/nice10,
2GiB owned RSS,180s,min8GiB available,zero swap-growth,1GiB service-RSS growth
and2560MiB daemon RSS bounds remain unchanged. Service RSS started at
3,649,089,536bytes and ended at3,649,568,768bytes; this is guard context only,
not attribution or a performance measurement. Owned cleanup verified no live
client descendants, unchanged source/config/unit hashes and CPU limits, and no
service signals. No safety latch, service restart, worker/model setting or store
ownership was changed. No rollback was necessary because no install/handover ran.

Zero product/test edits, focused-test invocations, production compilations,
post-fix searches, publications or handovers. No indexing/registration,
extra native reader, explicit model/server start or model/dependency change,
FTS/maintenance or review/audit/profile work was initiated.
Original Gmax cases remain never queried and their original preflight records
are unchanged. Platform definition-query quality and freshness are still
unmeasured; natural-language/general quality was never covered by this cohort.
The quality outcome is incomplete for the concrete resource guard; return that
outcome without another approval loop or automatically starting further work.

**Historical parent-selected case correction — started October29,2026 UTC.** Option B
is now selected within the same approved batch, without added query/test budget.
The corrected immutable pre-call manifest is
`~/.local/state/gmax-search-quality/20261029-platform-definitions/manifest.json`.
Exact queries are `formatCents`, `<ErrorClass>`, `resolveActor`; expected files
and declaration lines23/37/115 were frozen before results. Matching requires the
exact expected relative file and either the returned definition-symbol match or
coverage of its current declaration line, as the existing evaluator describes.
Scope is registered Platform only, limit10/default rerank policy, existing
explain/diagnostics on the same calls, no seeds/extra filters/warmups/variants.
Original Gmax records remain unchanged and never queried. This continuation
resolves a corpus prerequisite; it is not another benchmark or resource profile.

**Prerequisite resolution — Option B prepared, no searches, October29,2026 UTC.**
The [read-only resolution note](assets/search-quality-three-cases-20261029/prerequisite-resolution.md)
confirms canonical roots `<other-repo>` and
`<repo>` are separate, not parent/child or aliases.
Path-containment/index policy does not import a sibling checkout, so the original
cases cannot use Platform as their valid scope. This is stronger than project-name
matching and makes an out-of-scope indexed-row RPC unnecessary. It does not assert
the absence of all historical orphan rows from the shared store.

Actual existing `src/eval-oss.ts` `PLATFORM_CASES` provide a concrete alternative:
`pf-p1-01` query `formatCents` → `<format-file>`, declaration23;
`pf-p1-03` query `<ErrorClass>` → `<errors-file>`, declaration37;
`pf-p1-09` query `resolveActor` → `<auth-middleware-file>`,
declaration115. File/symbol expectations were checked from current local source,
with hashes retained in the note. They are historical labeled definition queries,
not manufactured labels for latency samples. Original fixture lines8 and71 have
drifted for the first/third cases; preserve file+symbol truth rather than stale
line scoring. The historical harness root also differs; use the actual registered
Platform root only if this three-case change is selected. Individual indexed-row
freshness and ranks remain unverified. No performance/natural-language quality
claim follows from these exposed symbol cases.

The original Gmax manifest and preflight receipt are unchanged, all three original
cases stay `not_run`, and the search budget is still0/3 used. No ping/status was
repeated and no row/search RPC, new window, source/test/config edit, test/compile,
model/native reader, indexing/registration or release ran. Option A (unchanged
original cases) lacks scope; Option B is ready for narrow case/corpus selection
without more content indexing; Option C would register/index Gmax and is outside
scope. Do not silently substitute or run either alternative.

**Three-case batch disposition — BLOCKED BEFORE SEARCH, October29,2026 UTC.**
The locked cases below could not run against their required corpus. The one
bounded client window made exactly one `ping` and one `status` call and attempted
**zero search calls**. P3 daemon2906322 reported0.26.108 ready/open/active,
Small/CPU/384 with the existing Granite Small and17M ColBERT model identities,
worker setting4/config. The selected Gmax root was absent from status. Because
status lists active project processors rather than every registered project,
the owner separately read the local registry and confirmed it contains only
`<other-repo>`, status indexed; there is no registered
`<repo>` project. The registry hash and bounded project
membership snapshot are retained in the analysis. No row lookup or search ran.

This is an **unavailable selected corpus**, not measured candidate absence, low
ranking, stale indexed content or an actionable retrieval defect. The expected
files/semantics are valid against released source, but they are outside the only
registered P3 project. Registering/indexing Gmax, changing project scope or
substituting other questions is outside this batch. No such action was taken,
and the window was not retried. All three expected ranks are `not_run`/unknown;
this is neither an all-pass quality result nor a demonstrated search miss.

[Locked manifest](assets/search-quality-three-cases-20261029/manifest.json),
[partial results/supporting reads](assets/search-quality-three-cases-20261029/results.json),
[guard/cleanup receipt](assets/search-quality-three-cases-20261029/receipt.json)
and [classification/blocker](assets/search-quality-three-cases-20261029/analysis.json)
preserve the actual outcome. Full local driver/controller and original evidence:
`~/.local/state/gmax-search-quality/20261029-three-labeled-cases/`.
The controller completed in0.326948771s, peak sampled owned RSS12,689,408bytes,
zero swap growth; minimum available memory38,809,247,744bytes. No resource guard
tripped. CPU0/1/nice10,2GiB owned RSS,180s,minimum8GiB available,zero swap growth,
1GiB service-RSS-growth and2560MiB daemon-RSS limits were retained. Cleanup
confirmed no live owned processes, unchanged source/config/unit hashes and
service CPU limits; no service signals were sent. The serving service remains
running intentionally. No rollback was needed or performed.

No product/test edit, unit-test invocation, production compilation, additional
search/follow-up, model/dependency change, index/FTS/maintenance action, commit,
publication or handover ran. Only plan/handoff/evidence documentation and approved
Runlist bookkeeping changed. Prior0.26.108/107/106, CPU and FTS delivery remain
complete; CPU attribution/backend/resource history remain deferred. The batch is
incomplete for this precise missing-corpus input, with no new execution selected.

**Original approved execution October29,2026 UTC:** one owner, no delegation, three
existing labeled questions locked before any search. Exact manifest/source hashes:
`~/.local/state/gmax-search-quality/20261029-three-labeled-cases/manifest.json`.
The locked cases from `src/eval.ts` are:

1. `Where is the LMDB meta cache opened with compression?` →
   `src/lib/store/meta-cache.ts` (`MetaCache.constructor`).
2. `How do we merge vector and keyword results before rerank?` →
   `src/lib/search/searcher.ts` (`Searcher.search`).
3. `How does worker pool shutdown terminate children?` →
   `src/lib/workers/pool.ts` (`WorkerPool.destroy`).

All three source targets match released0.26.108/source`2ebdb62`, with their
documented behavior confirmed before querying. Scope is exactly
`<repo>/`, limit10, explicit rerank false/default
concentration policy, no seeds or extra filters. Existing explain/diagnostics
are enabled on these same three calls to retain ranks without extra searches.
One guarded180s client window retains root-relative top10 paths/scores/ranges,
expected-file rank, candidate pointers/stage ranks and effective version/model/
scope; no source snippets/vectors/raw environment/holder identities. Existing
two-CPU/nice10/2GiB/minimum8GiB available/zero swap-growth, service-growth and
daemon-RSS guards apply; no retry after guard/refusal. Bounded readiness/status
and exact three-file indexed-row metadata are supporting reads, not searches.
If all three targets are appropriately found, no patch/test/compile/release is
needed. Otherwise choose one defensible product failure, preserve explicit
scope/model/budgets/ownership/JSON, complete the smallest patch/fixture/docs,
one focused unit invocation and final local production compilation, then the
authorized complete commit/publication/P3 handover. Only after the new release
serves P3 may the selected original failing query run once more. No other
queries, tests, review, profiles, model/dependency work or maintenance selected.
Earlier recenter/no-execution wording below is historical to that docs-only turn.

**All selected implementation and release work through 0.26.108 is complete.**
The retained completion receipt (`~/.local/state/gmax-delivery/20261029-0.26.108/completion.json`)
records source `2ebdb621bda25ada7b400d968700544dbea7b853`,
[release0.26.108](https://github.com/reowens/grepmax/releases/tag/v0.26.108),
and P3 ready/open/active at handover. This is recorded evidence, not a fresh live
check. The 0.26.106 six product features, 0.26.107 definition-eligibility fix,
earlier CPU delivery and two-batch FTS catch-up are also complete.

Recenter on the user's prior choice: **better search results with the current
models**. When an existing example or ordinary use supplies one concrete query
and expected file/symbol that was missed, distinguish whether that candidate was
absent or ranked too low before choosing a change. No specific next implementation,
query collection, capture, test or profile is selected now. The completed
0.26.107 eligibility correction is the baseline, not another proposal.

Fan reduction, production throughput and relevance gains remain **unmeasured**.
The repeated roughly 2,000–2,300 catch-up counts remain unattributed; they do not
prove repeated indexing of the same unchanged files. 0.26.108 targets selection
of intermediate saves and is not a proven explanation of all-day fan activity.
Ordinary use can supply feedback about fans, freshness and result quality;
this is not a manual measurement assignment or another acceptance gate.

CPU attribution, resource history (including its unresolved overhead regression)
and backend/indexing experiments remain **DEFERRED/UNSELECTED**. No automatic
worker count reduction from 4 to 2, pacing/concurrency/model tuning or new diagnostics is selected.
The delivery umbrella remains active, saved prompts remain untouched, and no new
work starts from this documentation update.

<a id="per-file-save-coalescing--ready-for-implementation--awaiting-ratification"></a>

## Per-file save coalescing — SHIPPED in0.26.108

**Completed October29,2026 UTC under the user's single ratification through
release.** Complete selected scheduler source,15 focused fixtures, README and
plan/handoff documentation are included in source `2ebdb621bda25ada7b400d968700544dbea7b853` / tag
`v0.26.108`. [Release](https://github.com/reowens/grepmax/releases/tag/v0.26.108).
Ordinary saves share one pending entry per path and become eligible after
**2s since the last save**, capped at **10s since the first pending save** during
continuous edits. Ten seconds bounds eligibility, not completion or admission.
Other ready files and catch-up work proceed through one project timer;
deletion/force/lifecycle behavior, native ownership, hash skips and compatible
unchanged-chunk reuse remain preserved. Edits during active work can still need
one coalesced follow-up; already-running work can still be superseded.

One focused fake-clock invocation passed **15/15 cases**, with **53 unrelated
cases skipped**, in1.186s; peak374,300,672 bytes, zero swap growth and owned cleanup.
The existing non-timing fixtures were adjusted only to mature save windows for
manual dispatch; those53 cases and test-typechecking were not run.

The single local production compilation/runtime preparation passed in
1.972s, peak335,855,616 bytes; packaging passed in
12.572s, peak632,107,008 bytes. Both retained the existing
two-CPU/nice10/2GiB/180s/minimum8GiB available/zero swap-growth guards and
closed owned groups. No source changed after the passing compile; packaging
changed only version metadata and copied unchanged qualified native payloads.
The335-file archive has330 byte-identical payloads from0.26.107. Only the batch
processor, README and three version manifests differ; dependencies, native
payloads and provenance are unchanged. Archive SHA256:
`e968ea468d3f515434a6d30b7512e3cced9e6fab9c960a6483d61c9fca9d3a03`.

Exactly one publication dispatch, [run40822910285](https://github.com/reowens/grepmax/actions/runs/40822910285),
succeeded. The normal hosted rebuild matched the approved tar bytes; registry
visibility was delayed after npm acceptance, then the published download matched
the approved archive. No publication retry or verification-only recovery ran.

Published-byte staging matched all335 files and passed in22.745s,
peak1,169,068,032 bytes, zero swap growth and owned cleanup.
Install lifecycle scripts were disabled; unchanged manifests permitted retaining
the exact working0.26.107 dependency tree. Normal same-unit handover confirmed
daemon2467304 serving **0.26.108 ready/open/active**. Configuration, unit,
Small/CPU/384, saved workers4, two-CPU quota200000/100000, weight10/nice10 and
store/cache directory identities are preserved. Predecessor exited; the owned
autostart marker was removed, with no external safety marker cleared.
Exact0.26.107 rollback: `~/.local/state/gmax-handover/20261029T052046Z-0.26.108/previous-install`.
Earlier rollback installations remain intact. This was normal readiness/version
validation, with no live search or functional/native/model exercise.

Public evidence: `docs/plans/assets/save-coalescing-release-20261029/`.
Full release/reconciliation receipts: `~/.local/state/gmax-delivery/20261029-0.26.108/`.
Handover receipts: `~/.local/state/gmax-handover/20261029T052046Z-0.26.108/`.
No independent review, audit, additional test/compile round, profile, benchmark,
FTS action or maintenance was invoked. **Fan/CPU/speedup gain is unmeasured**;
quiet scheduling does not eliminate edits during native work or identify the
cause of the prior catch-up counts. CPU attribution/resource history/backend
experiments remain deferred. Unrelated private/dirty/intent-to-add work is
preserved and excluded; private history is not pushed. The umbrella stays active.

The ratified implementation/verification/delivery checklist below records the
completed scope; its original planning-only/future-approval wording is historical
and creates no remaining hold or new acceptance gate.

### Historical planning record — subsequently ratified and completed

The original October29 planning turn allowed source/plan/handoff reads and docs
only, with zero tests or compilation then. The user subsequently ratified the
whole implementation-to-release batch, which completed as recorded above.
The original contract and completed checklist below preserve that sequence;
they contain no current implementation, release or verification queue.

### Selected outcome and evidence boundary

Finish necessary indexing efficiently, then idle. Coalesce intermediate saves to
the same file without slowing unrelated ready files or the catch-up backlog.
Released baseline is 0.26.107/source
`ed5b9cf98fee50520c26f60a555af7aa1eb7fc47`. It already deduplicates normalized
paths, skips cached/unchanged content and reuses unchanged chunk embeddings.
Its project-wide 2s timer preserves the earliest start instead of waiting for
quiet on each edited path. Saves spanning active/completed passes can therefore
cause sequential work; five filesystem events do not imply five committed
reindexes or five simultaneous native jobs.

The earlier bounded read at 04:43:50 UTC found 2,274 catch-up paths waiting,
four selected and zero failed. Retained service records included 18 reindexed
in 153.8s, 16 in 65.9s and four in 20.1s; catch-up summaries repeatedly reported
roughly2,000–2,300 paths. Those are prior observations, not fresh measurements
from this planning turn, and do not identify repeated unchanged files or establish
thermal cause. This fix has no promised fan, CPU or elapsed-time improvement.
0.26.107 eligibility delivery and FTS9801→9802→9803/zero pending remain complete.
CPU attribution, resource history and backend/model experiments stay deferred.

### Smallest implementation and timing contract

Product source change: `src/lib/index/batch-processor.ts` only, in `PendingWork`,
`handleFileEvent`, `enqueueWork`, `scheduleBatch`, `schedulePendingBatch`,
`processBatch` ready selection and its settle/requeue scheduling, plus the existing
`startBatch`/`pause`/`resume`/`close` lifecycle where necessary for timer ownership.
Use existing `Date.now()`/timeout conventions and no public configuration/API.
Add internal constants for **2,000ms quiet** and **10,000ms maximum wait**.
Two seconds retains the current nominal save delay; ten seconds limits eligibility
postponement during continuous edits without imposing pauses on the backlog.

Extend pending work with optional ordinary-save timing `{firstPendingAt,
lastEventAt}` and a pending explicit-force marker if needed for bypass semantics.
Keep `queuedAt` and work-kind priority for existing health/ordering; do not reuse
its active-work age as the start of a new follow-up save window. For a normal
live `change` (also additions), calculate:

`quietEligibleAt = min(lastEventAt + 2000, firstPendingAt + 10000)`

Path eligibility is no earlier than its existing `retryAt`; project backend and
post-batch delays still apply. **Ten seconds bounds quiet-window eligibility,
not dispatch, completion, project-lock acquisition or resource admission.** Keep
existing batch-size limits, map order among eligible paths, live/background
fairness, background dispatch window and post-batch 2s defer. Filter for eligibility
before filling each work-kind's bounded candidate list; skip a hot first entry
rather than allowing it to block later ready files.

For each genuine live save to an already-pending path, keep its first pending
save time and update only its latest event time. The last change/unlink remains
the pending event, one entry per normalized path. Internal requeues preserve the
original timing record; incoming genuine saves merge latest timing into that
record without resetting its first time. Never derive a new save timestamp from
retry, policy-requeue or catch-up bookkeeping. Explicit force generations retain
their existing supersession/clear rules; do not infer pending urgency from a
force flag belonging only to the active batch.

Maintain **one project timer**, not one timer per path: compute the earliest
eligible pending deadline including existing per-path retries and project delay
floors. Re-arm later when the only candidate becomes hot, earlier when another
candidate becomes ready, and do nothing if the effective deadline is unchanged.
Replace the current no-ready 30s fallback with the actual next deadline. Do not
add a fresh 2s delay repeatedly when a quiet deadline fires. While an active batch
or project-lock waiter owns progress, avoid event-driven wakeups that cannot
start work; recompute after it settles. Re-evaluate eligibility inside
`processBatch` after mutex admission, so saves while waiting cannot select a
superseded ready snapshot. Preserve explicit error/backend backoffs; no busy
rescheduling, polling interval or additional admission loop.

### Queue-path compatibility

- **Ordinary change/add:** first pending save starts the bounded window; later
  saves on that path reset quiet only. Other ready paths continue normally.
- **Unlink/rename:** unlink bypasses the new quiet window, retaining existing
  project scheduling and apply-time missing/excluded checks. Rename is the
  existing old-path unlink plus new-path change; the new path gets ordinary
  save timing. If an unlink is superseded by recreation, the latest change gets
  save timing; do not retain delete-only urgency for the recreated path.
- **Explicit forced repair/delete:** bypass additional quiet delay and preserve
  filtering bypass and forced-generation semantics; a normal event cannot erase
  an outstanding explicit repair. Latest filesystem/policy checks still decide
  whether to write/delete. Force alone does not bypass existing safety/backoffs.
- **Catch-up/cleanup:** internal scan entries have no added quiet delay and do
  not refresh live-save timestamps. A live save promotes an existing catch-up
  item through existing priority merging and starts/updates save timing. Later
  catch-up events preserve that timing; forced repair retains its bypass.
  Initial full sync in `syncer.ts` is unchanged.
- **In-flight saves:** selection removes the pending item as today. The first
  subsequent real save creates a fresh follow-up timing window, separate from
  active bookkeeping; further saves merge into that one pending item. When an
  unfinished active item is requeued, preserve newer pending timing/force state;
  when no new save exists, retain the selected record rather than restarting
  quiet. No concurrent same-file native job is introduced.
- **Pause/resume/close:** pause preserves pending timing and existing backoff
  ownership; genuine saves while paused still update their path's latest time.
  Resume schedules from retained deadlines plus existing resume/post-batch
  floors, without replaying/re-aging events. Close clears the one timer, cancels
  queued admission and prevents late callbacks. Existing native cleanup remains.
- **Policy files:** keep the existing policy invalidation/rescan route; internal
  rescan/requeue is not a new save. No watcher-manager/catch-up protocol change.

`watcher-manager.ts`, `syncer.ts`, `pool.ts`, worker/orchestrator, embedding reuse,
store and IPC remain unchanged. Preserve native ownership/cancellation fencing,
stat/hash skips, exact formatted-input dense/ColBERT reuse, apply-time validation,
batch writes and metadata publication. No worker/thread/quota/global-admission
change, retry-policy change, model load, maintenance or stale-result/commit redesign.
Quiet scheduling reduces some intermediate dispatches; it cannot eliminate edits
during native work or the existing validation-to-commit window.

### Historical targeted-fixture and verification budget — fulfilled

Extend the existing mocked fixtures in
`tests/project-batch-processor.test.ts` under one named
`per-file quiet scheduling` subgroup, using fake clocks and deferred mocked
worker results. Reuse `tests/setup.ts` mocks and the existing keyed-mutex fixture;
use temporary ordinary files only, no native/model/store workloads. Adjust only
existing direct-dispatch fixture assumptions made obsolete by readiness checks.
Meaningful deterministic cases (parameterize compatible variants):

1. Five quick saves dispatch once 2s after the last save; another path's earlier
   timer cannot dispatch the hot path early.
2. A repeatedly saved early map entry cannot block a later ready live file or
   eligible catch-up/cleanup work; existing fairness is retained.
3. Continuous saves become eligible at the original 10s bound, without asserting
   completion/admission by 10s; later pending windows get a fresh bound.
4. Multiple in-flight saves queue one follow-up; internal requeue/catch-up does
   not reset its first/latest timestamps or overwrite newer work. Preserve the
   cache-hit follow-up path when the worker already read the latest revision.
5. Unlink/recreate and explicit force bypass the added quiet delay as specified;
   a forced event arriving in-flight is not cleared by an older generation.
6. Pause/resume and close retain/cancel the timer correctly; saves during mutex
   wait are re-evaluated after admission. Backend/retry floors remain respected,
   including when the only path is not yet ready; no repeated zero-delay wakeups.

**Proposed future ratification budget: at most ONE small focused unit-test
invocation**, one worker, only the named timing subgroup above. Do not run the
whole file/suite or reset this budget after fixes. A minimal disposable Vitest
configuration may select that file/subgroup, reuse `tests/setup.ts`, set
`globalSetup: []`, `maxWorkers: 1`, `fileParallelism: false`; this avoids the default
grammar downloader. No additional acceptance harness, new installs or native cases.
Also propose **ONE guarded local production compilation** of final source, using
the established compiler recipe (`tsc --incremental false`, with existing supported
module flags and emission to an owned package staging directory), reused for
packaging; no separate no-emit/test-typecheck round or second local compilation.
Reuse established two-CPU/nice 10/2 GiB aggregate owned RSS/180s limits,
minimum 8 GiB available memory, zero swap-growth guard and owned-process cleanup.
Existing installed tools only; abort evidence is retained without an automatic
retry. These future guards are not permission for host reads now.

No tests or compilation are authorized or run by this plan update. No independent
review, broad passing-suite reruns, audit, profile, benchmark, runtime query or new
measurement is proposed. If the one invocation fails, fix using its evidence;
report any remaining validation limit without silently adding a rerun. A failure
that prevents the selected result blocks release, without creating another gate.

### Completed one-owner implementation and delivery checklist

The user's one ratification covered **all** normal substeps through final
delivery, without milestone approval loops or a separate release approval.
Every selected item below is complete; this checklist selects no further action.

- [x] Implement only the scheduler/timing contract above, preserving all unrelated
  dirty and intent-to-add bytes, including the unreleased ColBERT query refactor.
- [x] Complete the targeted fake-clock fixtures and a scoped user-facing README
  watch-behavior paragraph (2s quiet,10s eligibility cap and in-flight limitation).
  Preserve the README's existing unrelated changes. Update this plan/handoff.
- [x] Inspect the finite diff, run the single authorized focused invocation and
  single guarded final-source production compilation, retaining honest results.
  Complete all selected source/fixtures/docs and necessary fixes before release.
- [x] Commit the complete selected change. Isolate release source if needed so
  unrelated work remains preserved and excluded; no partial selected batch may
  be hidden by that checkout. Commit version/manifests through the established
  release procedure; package the existing compiled final source and required
  runtime/license payloads without another local compile or verification suite.
- [x] Publish once through the existing approved `release.yml` workflow; its
  normal archive rebuild is part of publication, not another local compilation
  budget. Retain exact source/archive/provenance and published-byte reconciliation
  using the established process. No new CI/review/audit/profile gate is added.
- [x] Stage/install those published bytes through the established guarded P3
  procedure, retaining the exact previous install as rollback. Perform normal
  same-unit version/readiness handover only, preserving configuration, unit,
  worker/model/quota/weight/nice, store/cache identity and safety markers. Include
  existing bounded readiness reads/owned-process cleanup; no functional query,
  new measurement, profile, maintenance or FTS run. If handover fails, restore the
  retained prior install/service through the existing rollback procedure and
  report the actual serving version; do not invent successful delivery.
- [x] Finish release/handover/rollback and validation-limit records in this plan
  and `docs/future-sessions.md`; commit the scoped final documentation so selected
  work is not left uncommitted. Return the concrete committed/published/serving
  result. Keep the delivery umbrella active and deferred work unselected.

The finite scheduler fix and delivery are complete. This does not prove the
cause of P3's repeated catch-up counts or laptop fan behavior. Recorded rollback,
privacy, safety-marker and cleanup outcomes remain intact. The current direction
above is for recentering; no new investigation or implementation starts here.

## Soft inferred-definition eligibility release — SHIPPED in0.26.107

Completed October29,2026 (UTC), under the explicit prepare/commit/release and
normal P3 handover authorization. Source `ed5b9cf98fee50520c26f60a555af7aa1eb7fc47`,
tag `v0.26.107`, [release](https://github.com/reowens/grepmax/releases/tag/v0.26.107).
The complete selected batch is committed and shipped: the inferred return in
`src/lib/search/intent.ts`, one aligned existing assertion in `tests/intent.test.ts`,
and the scoped limitations/owning-plan/handoff documentation. All unrelated dirty,
intent-to-add, private-history, ColBERT query-feature and resource-history work
is preserved and excluded from the public source and package.

Automatically inferred DEFINITION remains a ranking hint, without inferred
`definitionsOnly` eligibility. Normal and paused readers inherit that change;
explicit `filters.def` precedence and directly supplied definition-only intent
remain restrictive. Normal definition-ranking boost, bare-symbol promotion,
models/dependencies, scope, budgets, ownership and JSON shapes are unchanged by
source reasoning. Broader eligibility can change returned matches and native
cost; no production expected-answer gain or cost improvement was measured.

**Validation and packaging:** the passing standalone production no-emit compile
was reused, not rerun:0.836990295s, peak310,296,576 bytes, zero swap growth and
owned compiler cleanup. Receipt:
`/tmp/gmax-soft-definition-typecheck-rs1_b_kt/typecheck-receipt.json`.
The normal archive-producing compilation/runtime preparation then passed locally
in1.991502464s, peak353,021,952 bytes; packaging passed in11.178067142s,
peak608,202,752 bytes. Existing guards: CPUs0/1,nice10,2GiB aggregate owned RSS,
180s, minimum8GiB available memory and zero swap growth. Owned child groups
closed cleanly with zero swap growth. No source changed after compilation;
only release version metadata and records changed. The test assertion received
source/diff inspection only: zero test invocations or test-typecheck rounds.

The335-file archive retains331 byte-identical payloads from0.26.106. Only
`dist/lib/search/intent.js` and the three version manifests differ; no files are
added or removed. Dependencies, native payloads and provenance are unchanged.
The clean public-source checkout includes the complete selected source/assertion
and projected docs without unrelated root changes. Source and archive manifests
retain exact hashes; neither a synthetic fixture nor absent private relevance
artifacts were presented as a newly reproduced production miss.

**Publication:** one dispatch of existing release.yml, run40817041765, passed;
hosted rebuilt content and registry bytes matched the approved archive. One npm
publication; no second dispatch, verification-only rerun or publication retry.
[Workflow](https://github.com/reowens/grepmax/actions/runs/40817041765).
Archive SHA256: `8deb49e4e50d2c7064f2f007ba67caf262fd30af124a43dd940183e6951827a8`.

**P3 normal handover:** a cache-busted published tarball download matched that
approved hash and staged successfully on the first attempt. All335 package files
matched. Staging retained the exact working0.26.106 dependency tree after proving
unchanged manifests; separately resolved dependencies are retained as evidence,
not installed in the serving tree. Guarded staging took105.778308262s,
peak sampled owned RSS1,890,308,096 bytes, zero swap growth,
and all owned staging processes closed within the same limits above.

The existing `<prefix>-gmax.service` now serves0.26.107; daemon1788060 was
confirmed **ready/open/active**, matching systemd MainPID. Config and unit hashes,
store/cache directory identities, Small/CPU/384,stored workers4 and kernel limits
(two CPUs200000/100000,weight10,nice10) are preserved. The predecessor exited;
the temporary owned autostart marker was removed and no safety latch was cleared.
Exact0.26.106 rollback:
`~/.local/state/gmax-handover/20261029T041714Z-0.26.107/previous-install`.
Earlier rollback installs, including0.26.105 under the0.26.106 handover and the
older0.26.104 install, remain untouched. This is normal version/readiness handover
validation, not runtime search/feature correctness validation.

Public receipts: `docs/plans/assets/soft-definition-release-20261029/`.
Full local release/reconciliation state:
`~/.local/state/gmax-delivery/20261029-0.26.107/`.
Handover state: `~/.local/state/gmax-handover/20261029T041714Z-0.26.107`.
Private-root reconciliation preserves unrelated working bytes and index entries;
private history is not pushed. The normal service intentionally stays running;
compiler/package/staging groups and owned markers are cleaned up.

**Completion boundary:** zero unit-test invocations, test smokes, new runtime
search/native/model queries, independent review, audit, benchmark/profile or CPU
capture. No dependency/model change, FTS repair/refresh, compaction/pruning,
maintenance or migration ran. FTS9801→9802→9803/zero pending and prior CPU/six-feature
releases remain complete history. CPU attribution, resource history and backend
experiments stay DEFERRED/UNSELECTED. Runlist bookkeeping leaves this delivery
umbrella active and consumes no saved prompt. All selected work is complete;
return the shipped result and start no new investigation or validation campaign.
Earlier local-only/uncommitted statements below are historical and superseded
by this explicit release outcome, not outstanding selected work.

<a id="next-selected-direction--better-search-results"></a>

## Prior better-results direction record — before0.26.108

The current direction is recorded above. This dated section preserves the
completed0.26.107 investigation and its original limits; it is not a new queue.

The first selected source-grounded eligibility correction is now **SHIPPED
in0.26.107**, as recorded above. It keeps inferred definition intent soft while
preserving explicit definition restrictions. The original investigation did not
establish a production expected-answer miss or measured gain; that limitation
remains. No additional research, test, profile or release is selected after this
completed batch. The original investigation/local-only records below are history.

The earlier investigation used local file/source searches and reads, read-only Git
views/diffs and owning plan/handoff edits only. No implementation, sample
collection, tests, review, benchmark/profile, compilation, query/model/native
execution, remote/live check or release ran. New UI/CLI behavior was source-
reasoned and production-compiled, not runtime-exercised. The44 retained test
passes span two older invocations; the later fixture correction remains unrerun.
The0.26.105 CPU delivery/profile is complete history, not a CPU-gain claim for
0.26.106. These limits create no automatic acceptance gate.

CPU attribution is **DEFERRED/UNSELECTED**, not the next required gate. The
resource-history prototype is **DEFERRED/UNSELECTED** because its overhead
regression remains unresolved; it did not ship and does not block the completed
release. Other migration, broader recall and memory/host roadmaps remain optional
or deferred, not hidden unfinished approved work. FTS catch-up is complete in
two normal content-bounded batches9801→9802→9803 with zero pending.

All six features, both helpers/user docs, one publication and normal P3 handover
are complete in0.26.106. Existing completion records identify source `b4955e0`,
public records `d547e8a` and private reconciliation `cd9720f`. Daemon942028
ready/open/active is the **recorded handover observation**, not a fresh live check.
Release, rollback and chronological evidence below remain unchanged. Earlier
"unreleased", "pending" and "next" claims are historical where superseded by this
current disposition; they do not reopen completed CPU/CLI/FTS delivery.

<a id="better-results-investigation--soft-inferred-definition-intent-proposed"></a>

## Better-results investigation — soft inferred definition intent (SHIPPED in0.26.107)

The following preserves the historical investigation/local-only implementation
record. The shipped outcome above supersedes its former no-release scope.

Investigation completed October 29, 2026 (UTC), as the single research owner,
without further delegation. The subsequent explicit “begin now” authorizes the
prepared narrow source/assertion/docs change and one guarded local production
compilation. Published baseline remains
`b4955e0e1869c0538017e20c8b45f39d13267c8f` / `v0.26.106`; public records
`d547e8a` and private reconciliation `cd9720f` remain the previously recorded
receipts, without fresh service or release verification.

**Implementation completion — October29,2026 (UTC).** The same owner completed
the explicitly selected five-file batch without further delegation:
`src/lib/search/intent.ts` now returns `{ type: "DEFINITION" }` for inferred
definition intent; the one existing assertion in `tests/intent.test.ts` now
expects `definitionsOnly` to be undefined. The selected bare-symbol paragraph in
`docs/known-limitations.md`, this plan and the current handoff describe broader
eligibility without promising rank or production quality. No caller, filter
builder, ranking weight, payload/type, native/snapshot fixture, model or dependency
was changed. Normal Searcher retains its existing definition-ranking hint;
paused keyword search inherits eligibility without new ranking logic. Explicit
`filters.def` precedence and directly supplied definition-only intent remain
unchanged, as do scope, candidate/result budgets, store/lease ownership, refusal
paths and JSON schemas. These compatibility conclusions are source/diff reasoning,
not runtime tests. Root's ColBERT query-feature refactor and four read-only
caller/filter/fixture boundary files match their saved pre-edit SHA256 values
(six files checked, zero changed). All unrelated dirty/ITA/private work remains.

The **one final-source local production compilation** ran
`node_modules/.bin/tsc --noEmit --incremental false` and passed exit0 on its first
invocation. Elapsed0.8369902950362302s; peak sampled owned RSS310,296,576bytes;
zero swap growth; final available memory44,588,781,568bytes. The unchanged
retained controller recipe enforced CPUs0/1, nice10,2GiB aggregate owned RSS,
180s, minimum8GiB available memory, zero swap-growth checks and owned-process
cleanup. It recorded `noLiveOwnedProcesses: true` both for the phase and final
cleanup. No guard trip, type error, retry or source edit after compilation.
Compiler receipt: `/tmp/gmax-soft-definition-typecheck-rs1_b_kt/typecheck-receipt.json`;
log: `/tmp/gmax-soft-definition-typecheck-rs1_b_kt/typecheck-phase-0.log`;
controller and selected-file pre-edit copies/preservation hashes are in the same
private directory. The controller differs only in its output `STATE` directory
from the previously inspected recipe. Scoped source/docs diff inspection and
`git diff --check` passed. The production compiler excludes the test assertion;
that edit received source/diff inspection only. Compilation includes existing
dirty production source too and does not qualify those unrelated changes.

**Historical local-only completion, before explicit release authorization.**

No tests/test-typechecks, new fixtures/helpers, runtime queries/native dataset
execution, benchmarks/profiles, audits/independent review, model loads, remote
or live/P3 actions, installs, maintenance/FTS, staging/commits/pushes, versioning,
publication or deployment ran. Runtime incidence, ranking gain and native cost
remain unmeasured; no extra validation is made a completion gate. This local
fix is complete and uncommitted/unreleased. Published0.26.106 and its shipped
six-feature/CPU/FTS records stay unchanged. Runlist start/completion bookkeeping
uses the existing delivery plan, leaves the umbrella open and consumes no saved
prompt; all CPU/backend/model/dependency/resource-history work stays deferred.

**Historical preparation continuation — October29,2026 (UTC).** The user requested “plan
the fix and prepare to start”, not implementation. Exact callers/types/assertion,
the local compiler launcher/configuration and the retained guard controller were
read statically. The following checklist is ready for one owner after an explicit
start, with no new discovery round. No source/test changes, compiler, tests,
queries, models, remote actions, staging or worktree creation ran. Lifecycle
`status: active` is unchanged; readiness here is the disposition of this batch.

**Strongest retained example and evidence limits.** The exact query
`where is the source` expects the fixture file `source.ts`, row `native-row`,
whose content defines `source()`. The [retained fixture](../../tests/searcher-row-ids.test.ts)
(lines230–290) supplies this query, target and injected query/rerank behavior.
The [October27 handoff record](../future-sessions.md) (historical paragraph beginning
“Source and test typechecks passed”, originally lines1647–1655) attributes its
earlier exclusion to missing `defined_symbols`; adding `["source"]` corrected
the fixture. The [original failure receipt](assets/p3-cpu-20261027/search-focused-receipt.json)
records exit1, and the [targeted corrected receipt](assets/p3-cpu-20261027/native-snapshot-receipt.json)
records exit0. Neither receipt contains a candidate trace or the original failed
row snapshot. Thus the exact example is linked through the retained narrative
and corrected fixture, rather than a newly reproduced/raw per-query failure.
Its store was native but inputs/reranking were injected, with48-dimensional
ColBERT-shaped data; it identifies no real model or production index. This is a
corrected fixture-metadata omission, **not an outstanding fixture defect or an
observed production miss**. Do not remove metadata from that fixture or reopen
the completed snapshot work to manufacture another failure.

The private `docs/measurements/` directory is absent here, including the
30-question `candidate-holdout-v3.json` and `label-screen-01/` referenced by the
[deferred backend plan](colbert-backend-evaluation.md). Its summary reports two
Stripes answers outside10 in ColBERT-only screening, without their query/target
bytes or released blended candidate lists; that cannot locate this defect.
[Known limitations](../known-limitations.md#small-result-lists-preserve-ranks-relevance-still-needs-validation)
records cancelled-MCP-request and search-pipeline ranking problems, but lacks
the exact queries/expected spans and full traces here. Its separate per-file
triage records scored targets suppressed by diversity and other pooled cuts;
these are different mechanisms, not evidence for inferred-definition filtering.
The retained P3 profile queries such as `cache` are latency inputs with stage
counts and no expected answers, and were not relabeled as relevance evidence.

**Static causal finding in the released baseline, before this local fix.**

- [intent.ts](../../src/lib/search/intent.ts), lines10–15, infers `DEFINITION`
  **and** `filters.definitionsOnly=true` from `where is`, `what is` or `define`.
  This inference is made even without an explicit symbol/role filter.
- [Searcher.search](../../src/lib/search/searcher.ts), lines556/590, passes that
  inferred intent to `buildWhereClause`. Lines186–195 add
  `(role = 'DEFINITION' OR array_length(defined_symbols) > 0)` unless an explicit
  `def` predicate already applies. The same clause is passed to vector retrieval
  (lines674–683) and FTS (lines689–699), before fusion, pooled selection or rerank.
- A row with no definitions and a different/empty role is therefore ineligible
  in **both** retrieval arms. Reranking or widening its window cannot recover it.
  [fallbackChunk](../../src/lib/index/chunker.ts), lines1254–1275, legitimately
  emits blocks without definition metadata; doc-like chunks become `DOCS`
  (lines337–338). Symbol-free content is not by itself a broken index. This
  connects the predicate to a valid product chunk class, independently of the
  synthetic fixture's omitted metadata. No live frequency is inferred.

**Classification:** high confidence in pre-fusion **candidate exclusion** for
rows failing that predicate, and in the static causal path. The historical
synthetic exclusion is supported by the handoff, with the provenance limits
above. **Unknown** for any production expected file/symbol: there is no usable
local query + expected indexed row + results/candidates record. Even an eligible
row could subsequently miss the bounded vector/FTS windows or rank below output.
No claim that a complete expected file was absent, FTS was missing, or a reranker
would fix a documented production ranking miss follows from this finding.

The preparation's read-only comparison with `b4955e0` found no differences in `search/`,
`store/vector-db.ts`, `index/chunker.ts`, `daemon/paused-reads.ts`, the relevant
fixture or `tests/intent.test.ts`. Released views confirm the predicate and
inference. Root has unrelated unreleased ColBERT `queryFeatures` extraction in
`workers/embeddings/colbert.ts` / `workers/orchestrator.ts`; those dirty bytes
were not used to claim released query behavior and must remain untouched.

**Three possible fixes; choose the first.** Make automatically inferred
`DEFINITION` a ranking hint only, by omitting its inferred `definitionsOnly` flag
in `detectIntent`. This is the smallest coherent change and retains the existing
definition role boost. A second option is adding selected roles/`parent_symbol`
exceptions to the SQL predicate; that still excludes valid fallback/doc chunks
and invents another eligibility taxonomy. A third is unioning an unfiltered
retrieval arm; that adds reads and candidate-budget choices for a problem the
existing bounded retrievers can address. No ranking weight/window sweep is needed.

**Exact ownership and pre-implementation dirty baseline.** The owner edits only
`src/lib/search/intent.ts`, `tests/intent.test.ts`, one explanatory paragraph in
`docs/known-limitations.md` under “Bare-symbol queries promote the symbol's
definition over its usages”, and this plan/current `docs/future-sessions.md`
handoff. The first two files are clean and match `b4955e0`; the three docs are
already dirty and must receive narrow additive/scoped edits preserving their
existing content. `searcher.ts`, `paused-reads.ts`, `search-handler.ts`,
`search-run.ts`, `mcp.ts`, `searcher-filters.test.ts` and the corrected
`searcher-row-ids.test.ts` are clean read-only reference boundaries. Root's dirty
`workers/embeddings/colbert.ts` (84 insertions/3 deletions) and
`workers/orchestrator.ts` (1 insertion/71 deletions) are unrelated query-feature
work and must not be changed, reverted or copied into a release. All other dirty,
untracked and intent-to-add work stays with its existing owner. No worktree,
staging, commit or cleanup is needed for this batch.

**Five ordered implementation steps — completed locally under the later begin-now instruction:**

1. Make the one product data change in `detectIntent` (`intent.ts`, line15):
   return `{ type: "DEFINITION" }` instead of including
   `filters: { definitionsOnly: true }`. Retain the classifier regex and other
   intent types; the `SearchIntent` type needs no change. Retain
   `Searcher.applyStructureBoost`'s existing1.2 definition-intent multiplier
   within its existing eligible chunk-type branch. Add no weight or retrieval arm.
2. Preserve the established caller behavior without editing those callers:
   `Searcher.search` uses `intent || detectIntent(query)` (sixth argument), so
   directly supplied `SearchIntent` objects bypass inference unchanged.
   `buildWhereClause` keeps explicit `SearchFilter.def`'s exact
   `array_contains(defined_symbols, ...)` predicate and its precedence over the
   generic definition-only branch; a supplied
   `{ type: "DEFINITION", filters: { definitionsOnly: true } }` still produces
   `(role = 'DEFINITION' OR array_length(defined_symbols) > 0)`. All other
   explicit filters remain AND-composed. `handleDaemonSearch` passes undefined
   intent, as do the CLI `runSearch` fallback and MCP `searchViaDaemon` fallback;
   they inherit the fix. `DaemonSearchPayload` has no intent field: add none.
   `searchPausedIndex` directly calls `detectIntent` and the same where builder,
   inheriting broader eligibility with no new ranking step. Its payload filters
   still apply, including `def`, role and scope. There is no supplied-intent
   parameter on that paused path; do not invent one. Preserve all existing
   safety/refusal, lease/store ownership and response/JSON shapes.
3. In `tests/intent.test.ts`, existing case
   `detectIntent > classifies 'where is' as DEFINITION`, keep the type assertion
   and replace only `expect(result.filters?.definitionsOnly).toBe(true)` with
   `.toBeUndefined()`. No other existing assertion requires alignment. Keep
   `searcher-filters.test.ts` cases `handles DEFINITION intent with definitionsOnly`
   and `def filter overrides DEFINITION intent` unchanged. Keep
   `searcher-row-ids.test.ts > keeps native payload reads on their retrieval version while a writer updates rows`
   and its `defined_symbols: ["source"]` unchanged. Zero test invocations, new
   test cases/helpers or synthetic reproductions are planned.
4. Complete the source, existing assertion and scoped documentation together.
   In the selected known-limitations paragraph and owning records, distinguish
   ordinary `where is the source` / `what is ...` / `define ...` wording from
   an explicit structured definition filter. Before, symbol-free/non-DEFINITION
   rows fail inferred eligibility; after, they compete within the same scoped
   bounded retrieval while normal search retains the existing definition ranking
   hint. Wording `define source` alone is also inference, not a strict filter.
   Explicit `filters.def: "source"` still requires that symbol; a directly
   supplied definition-only intent still restricts eligibility. Bare-symbol
   promotion is unchanged. Broader eligibility promises no rank/quality gain,
   and the corrected `source` fixture is not a demonstrated improvement case.
5. Inspect the five-file diff, then perform **one guarded local production
   compilation on the final source** using the recipe below. Fix any in-scope
   type error from its existing output; repeat only that failed compilation if
   needed, with the same controls. Do not repeat a passing compilation or add
   test-typechecking. Unrelated dirty-source errors are reported honestly rather
   than repaired/reverted under this scope. Record the complete change, compiler
   outcome and validation limits in the owning plan/handoff, and return without
   an intermediate checkpoint. No test, benchmark/query/model/native run, audit,
   independent review, profile, package, publication or live action is included.

**Retained compiler recipe — inspected in preparation, run once as recorded above.** From this existing checkout use
`node_modules/.bin/tsc --noEmit --incremental false` directly. The installed
shell launcher forwards to TypeScript's local Node/native compiler launcher;
it invokes no npm lifecycle scripts. `tsconfig.json` includes `src/**/*` and
excludes tests/scripts; `--noEmit --incremental false` avoids emitted output and
incremental-state writes. It does not validate the edited test assertion, which
gets source/diff inspection only. Do not substitute `pnpm build`, `release:check`,
`test:typecheck`, package preparation or a worker task.

Reuse the actual controller already retained at
`/tmp/gmax-three-features-typecheck-_x5msou2/controller.py`: after start, copy it
to a fresh private typecheck evidence directory, change only `STATE` to that
directory, and run that copy with `python3`. It already contains exactly the
compiler command above, repository cwd,250ms guard polling, first two allowed
CPUs/nice10,2GiB aggregate owned RSS,180s deadline, minimum8GiB available memory
and zero swap-growth admission/final checks. Its child environment sets
`GMAX_NO_AUTOSTART=1`, `NODE_OPTIONS=--max-old-space-size=768`,
`MALLOC_ARENA_MAX=2`; cleanup signals only the owned process group (TERM,0.5s,
KILL if still owned, wait3s), verifies no live owned descendants and writes a
receipt/log. Do not overwrite old evidence, alter limits or create a new harness.
The compile sees preserved dirty `src` work too; its result is a checkout-wide
production compilation, not validation or inclusion of unrelated changes.
No controller copy, compiler or admission/host sample was executed in preparation;
the later implementation invocation and actual outcome are recorded above.

**Compatibility/resource boundaries and completion criteria.** This changes
eligibility only for automatically inferred definition intent. Existing scoped
predicates, empty-project fail-closed behavior, explicit definition-only intent,
current models/dimensions/index format, daemon store ownership, FTS adoption,
snapshot/payload reads, cancellation and response schema stay unchanged. Normal
retriever limits (default500 per arm), stage1=200, stage2=40, rerank20 plus the
existing bounded symbol additions, final limit and per-file diversity stay
unchanged, including all existing overrides. The paused reader still uses
existing-index-only FTS `fastSearch`,20-row cap and2s timeout, without embedding,
scan fallback or recovery. More rows becoming eligible can change native cost
and displace previous matches; bounded counts are not a speed/no-regression
guarantee. Hits and scores may change for affected questions, but exact response
field/protocol compatibility must remain.

Completion means the one behavior change, necessary existing assertion/doc
alignment, scoped diff and the one production compilation outcome are recorded;
runtime relevance improvement is explicitly unverified. A single retained or
user-supplied production query with its expected indexed file/span and saved
results/candidate scope could later establish whether this mechanism matters.
That missing fact does not demand a new broad benchmark or another research
round. No such collection is authorized here. CPU attribution, backend/model
experiments, resource history, dependency/model migration, graph recovery,
window/weight tuning, optional exports and all live/release actions remain
**DEFERRED/UNSELECTED**. All unrelated dirty/intent-to-add work is preserved.

## Six-feature status and CLI release — complete

Completed October 29, 2026 (UTC), under the explicit instruction to finish status
items2–4 and then release the complete selected batch without further checkpoints.
All six features are included in `b4955e0e1869c0538017e20c8b45f39d13267c8f`,
tag `v0.26.106`:

1. Serving-daemon CPU capacity, affinity/quota, workers/source, automatic default
   and global background indexing allowance.
2. Actual lexical/query-embedding/rerank failure and unavailability explanations;
   no empty-hit/disabled-rerank inference, stderr CLI warnings, optional HTTP warnings.
3. Original non-search CLI reasons plus manual busy/readiness/closing/protocol
   recovery guidance in add/index/remove/project/symbols.
4. Initialized serving-daemon embedding tier/dimension/mode/model IDs in status,
   with unavailable legacy/uninitialized values and no backend-readiness claim.
5. Idle-project explanations using the existing reported watch-lease snapshot,
   presence/expiry/absence/unavailability and queued/active index-health precedence.
6. Saved-versus-serving worker notices, retaining startup validation and daemon
   environment precedence; restart alone is not promised to apply a saved value.

Source for the last three additions is `src/commands/status.ts`, a read-only
initialized-pool identity accessor in `src/lib/daemon/daemon.ts`, and additive
status IPC in `ipc-handler.ts`. Existing JSON fields and compact agent output
remain compatible. No extra probes, RPCs, model loads, lifecycle changes, retries,
automatic recovery, ranking/fallback changes or scheduling tuning were added.
Both new source helpers and both focused user docs are in the source commit and
package. README contains all six durable behaviors. The package has335 files:
314 unchanged from0.26.105,17 changed and4 added, zero removed. Dependencies,
qualified native binaries/provenance and package identity are otherwise unchanged.
The public checkout excludes unrelated private source, README/history edits and
prototypes. Hash manifests record copied source and packaged bytes.

**Validation:** the necessary final public-source production compilation and
runtime preparation passed locally:1.986952766s, peak sampled owned
RSS341,807,104 bytes. Packaging passed separately in10.916145817s, peak619,065,344
bytes. Both used the existing controller's two CPUs(0,1),nice10,2GiB aggregate
owned RSS,180s, minimum8GiB host available memory and zero swap-growth guards;
zero swap growth and no live owned processes remained. No source changed after
compilation, only release version metadata and docs. Earlier typechecks below
are historical and do not constitute runtime coverage of the new features.

**Publication:** one dispatch of existing release.yml, run40806913854, completed
successfully. Hosted rebuilt content matched the approved archive, npm accepted
one publication, and registry bytes were verified. No verification-only rerun or
second publication/version was needed.
[Release0.26.106](https://github.com/reowens/grepmax/releases/tag/v0.26.106).
Archive SHA256: `c5ccdf2865838094ddd3198035db71705962560e414dcc43902cfd52819e505d`.
[Workflow](https://github.com/reowens/grepmax/actions/runs/40806913854).

**P3 handover:** the first staged install hit a cached canonical tarball404;
it did not change the live install or service and cleaned up within guards
(15.325s, peak1,055,375,360 bytes). The sole failed-staging recovery downloaded the
published tarball with a cache-busting URL and required the same approved hash.
Staging then succeeded in110.356s, peak1,984,008,192 bytes, within the same limits,
zero swap growth and no live owned processes. All335 installed package files
matched. Unchanged dependency manifests permitted retaining the exact working
0.26.105 dependency tree; newly resolved dependencies are retained separately.
No build/publication/test phase was repeated.

The normal same-systemd-unit handover confirmed daemon942028 serving0.26.106
**ready/open/active**, matching MainPID of `<prefix>-gmax.service`. Config and unit
hashes and store/cache directory identities are unchanged: Small/CPU/384,
stored workers4, quota200000/100000(two CPUs), weight10,nice10. The predecessor
exited and the temporary owned autostart marker was removed; no safety latch was
cleared. Exact0.26.105 rollback install:
`~/.local/state/gmax-handover/20261029T023232Z-0.26.106/previous-install`.
The older0.26.105-release rollback remains untouched at
`~/.local/state/gmax-handover/20261029T010000Z-0.26.105/previous-install`.

Public receipts and full hash manifests:
`docs/plans/assets/status-guidance-release-20261029/`.
Full local release/continuation state:
`~/.local/state/gmax-delivery/20261029-0.26.106/`.
Handover state:
`~/.local/state/gmax-handover/20261029T023232Z-0.26.106/`.
Private-root reconciliation retains unrelated working bytes and index entries;
private history is never pushed. The normal serving daemon intentionally remains
running; compiler/package/staging child groups and owned markers are cleaned up.

**Limits and recenter:** zero unit-test invocations or new test writing,
test-typecheck, independent review, audit, runtime feature smoke, benchmark/profile,
CPU capture, large model/summarizer exercise or maintenance. Normal readiness/
version handover is not runtime feature correctness validation or a CPU-gain
measurement. FTS9801→9802→9803/zero pending remains historical completed work and
untouched.0.26.105 records and unrelated dirty/intent-to-add work are preserved.
Optional CPU attribution and the resource-history prototype remain unselected;
no dependency upgrade, model/config/quota tuning or other prototype was included.
Selected implementation/publication/handover is complete. The next direction is
better search results as recorded above; no execution starts here. Earlier
records are historical and
their old no-release restrictions are superseded only by this explicit release.

## Three-feature CPU status and CLI guidance batch — complete locally

Completed October 29, 2026 (UTC), within the selected implementation/docs and
production-compilation scope. After both search delegations failed before
execution due to model capacity, the user consolidated the remaining search work
and final integration into the existing CLI implementation owner. No replacement
agent, model change or additional approval checkpoint was introduced.

1. **Serving-daemon CPU status:** the completed CPU-agent implementation below
   reports effective CPUs, affinity and fractional inherited quota, configured
   workers/source, automatic default and global background indexing allowance.
   Additive JSON fields preserve legacy values; older-daemon/no-pool diagnostics
   remain unavailable instead of substituting invoking-client data.
2. **Search degradation explanations:** `src/lib/search/degradation.ts` and
   `searcher.ts` use existing FTS adoption/query outcomes and actual query-encode,
   rerank payload-read and rerank calls. Missing FTS, failed lexical retrieval,
   unavailable/failed query encoding, host-safety refusal and actual rerank
   failures/missing token inputs get bounded reasons and supported manual actions.
   Empty hits do not imply missing FTS; inactive or candidate-free reranking is
   not labeled degraded. `src/commands/search-output.ts` renders optional warnings
   on stderr in direct and HTTP-backed CLI modes. `src/commands/serve.ts` retains
   optional warnings only on successful HTTP search responses. Existing daemon
   warnings/hints already carry these messages; no new protocol schema or extra
   probe, index scan, retry, timer or model access was needed. Missing/malformed
   optional warning metadata does not fail valid hits; legacy generic lexical
   warnings receive a conservative explanation without assuming a missing index.
3. **Non-search CLI guidance:** `src/lib/utils/cli-error-guidance.ts` is used only
   by the error-rendering catches in `add.ts`, `index.ts`, `remove.ts`, `project.ts`
   and `symbols.ts`. It preserves the original reason and supplied exclusive
   operation, suggesting status/wait/retry for busy, initializing/not-ready and
   closing daemons, or the existing restart command for unsupported live-daemon
   commands. It does not duplicate existing restart guidance. Unknown errors and
   existing sufficient config choice/range messages remain unchanged.

Ranking/scoring, returned results, fallback/refusal policy, exit codes, resource
and store ownership, scheduling and safety markers are unchanged. New hints do
not include private query/source/argv/environment/path/stack content. Human search
and error guidance uses stderr; successful result stdout remains compatible.
No hint executes a recovery action.

**Final combined production compilation passed:** exactly one final invocation
of `node_modules/.bin/tsc --noEmit --incremental false`, after all final source
edits, exited0. The existing local controller was copied with only its output
directory changed. Guarded elapsed0.845086602s; peak sampled owned
RSS296,775,680 bytes; zero swap growth; no live owned processes after cleanup.
Limits: two CPUs (0,1), nice10,2GiB aggregate owned RSS,180s, minimum8GiB available
host memory and zero swap growth. Final available memory39,225,815,040 bytes.
Receipt: `/tmp/gmax-three-features-typecheck-_x5msou2/typecheck-receipt.json`;
compiler log: `/tmp/gmax-three-features-typecheck-_x5msou2/typecheck-phase-0.log`.
The earlier CPU-agent typecheck below is retained separately and is not counted
as this final-source validation. No source changed after the combined pass.

`README.md`, [search degradation](../search-degradation.md), and
[CLI error guidance](../cli-error-guidance.md) document the behavior. Both
specifically requested new docs have scoped force/intent-to-add entries because
the existing ignore rule excludes `docs/`; they are visible in the working diff.
No other index entries were changed by integration. New source helpers remain
ordinary untracked files pending any separately selected staging/commit work.

**Limits:** source/diff reasoning and production typechecking only; zero tests or
test writing, test-typecheck, independent review, audit, benchmark/profile, native
dataset/model execution, live P3/RPC/SSH action, install/preparation/package,
maintenance, commit/push, versioning, publication or deployment. Resource reads
were solely the approved local compiler admission/guard and owned cleanup.
No blocker remains for this selected outcome; runtime behavior has not been
exercised.0.26.105 remains the published/deployed release without a fresh live
claim. Its records and all unrelated dirty/intent-to-add files are preserved.
FTS9801→9802→9803/zero pending remains historical completed work and untouched.
The optional CPU attribution proposal below remains unratified and unexecuted.

## CPU configuration status visibility — integrated

Selected October 29, 2026 (UTC): the user accepted one implementation agent for
this finite feature, documentation and one bounded local production compilation.
This supersedes the earlier docs-only restriction only for the selected feature;
the optional CPU attribution plan below remains **proposed and unratified**.
The user subsequently added degraded-search explanations and actionable non-search
CLI errors. The initial separate ownership and compilation deferral were later
superseded by the consolidated owner integration recorded above.

The CPU feature's source and user documentation are complete locally:

- `src/lib/utils/cpu-capacity.ts` retains the numeric `effectiveCpuCount` API and
  its existing parser/rounding policy, adding an optional snapshot callback for
  affinity-aware parallelism, the tightest readable fractional cgroup-v2 quota,
  effective whole-CPU capacity and explicit quota visibility. Missing/malformed
  ancestor metadata is distinguished from unlimited quota. Existing numeric-only
  callers and injected detectors remain compatible; no competing parser exists.
- `src/lib/workers/pool.ts` captures those inputs at its existing initialization
  read, computes the hypothetical automatic count through `resolveWorkerThreads`
  without an override, and exposes the actual pool maximum and global background
  file allowance. Dispatch and reporting share the unchanged allowance formula.
  Scheduling, overrides, service limits and native ownership remain unchanged.
- `src/lib/daemon/daemon.ts` and `ipc-handler.ts` add optional `cpuConfiguration`
  status data from the serving daemon's existing pool. Reading status never
  initializes a pool, samples processes, loads models or starts a timer.
- `src/commands/status.ts` displays daemon effective CPU/affinity/quota, configured
  workers with explicit/automatic source, automatic default and global background
  indexing allowance. Additive JSON `daemon.cpuConfiguration` and
  `daemon.workerThreadsSetting` preserve the numeric legacy field. Unreported
  older-daemon/no-pool/no-daemon diagnostics remain null or clearly unavailable;
  invoking-client values are never substituted. Existing `settings.workerThreads`
  still describes the client. These are capacity/allowance snapshots, not native
  thread activity, CPU utilization or evidence of quiescence. Compact `--agent`
  output is unchanged.
- `README.md` gives concrete output and field/legacy/initialization semantics.

**Retained validation and precise limit:** one local production-only
`node_modules/.bin/tsc --noEmit --incremental false` passed (exit0), through the
existing release compilation controller restricted to that single command.
It ran before the two additional agents were announced and before the final
numeric-helper compatibility adjustment; it is **not final combined-source
validation**. The final combined-source pass is recorded above. Initial receipt:
`/tmp/gmax-status-cpu-typecheck-0nbeijq9/typecheck-receipt.json`; compiler output:
`/tmp/gmax-status-cpu-typecheck-0nbeijq9/typecheck-phase-0.log`.
Elapsed0.850s, peak sampled owned RSS262,569,984 bytes, zero swap growth, all owned
processes closed. Guards: two CPUs/nice10,2GiB aggregate owned RSS,180s,
minimum8GiB host available memory and zero swap growth. Source/docs diff inspection
was the only other validation in that agent's handoff. **The single final combined
production compilation is now complete under the existing authorization.**
No test was written or executed; no test-typecheck, build, package/install, audit,
review, profile, model/native/dataset execution, P3/RPC/SSH/live action, maintenance,
commit, push, version change, publication or deployment ran for this feature.

Completed0.26.105 reconciliation and ALL unrelated dirty/intent-to-add files are
preserved. Its old44 distinct passes and final unrerun CLI fixture correction
remain historical evidence, not coverage of this feature. FTS9801→9802→9803/zero
pending remains completed and untouched. No release is authorized.

Historical source-grounded alternatives, **all three shipped in0.26.106** as
serving identity, idle-lease explanations and saved-worker notices. They are not
remaining suggestions or unfinished implementation:

1. Show the serving daemon's embedding model/mode in status: its current header
   and JSON settings use `readGlobalConfig` in the invoking client, while the
   pool already retains its embedding generation and mode. This would explain
   stored-versus-serving model differences without changing models or indexing.
2. Explain why an indexed project is idle: status IPC already returns watch
   leases, but CLI `loadStatusView` drops them and `projectState` renders only
   `idle`. Show whether a lease exists and its remaining expiry, with unavailable
   handling for older daemons. No watcher policy change is needed.
3. Flag a saved worker-setting change awaiting daemon restart: JSON now exposes
   both client and serving worker settings, but human status does not compare
   them. Add a concise pending-change indication and existing restart guidance;
   do not apply the new count or restart automatically.

<a id="cpu-attribution-next-plan--proposedawaiting-ratification"></a>

## CPU attribution proposal — DEFERRED/UNSELECTED

Superseded as a next direction by better search results. The original proposal
below is retained as history; no capture/profile or other execution is selected,
and this proposal is not a release or quality gate.

Planning recorded October 29, 2026 (UTC), from local retained evidence and scoped
source reads only. **This is a proposal, not permission to execute.** The completed
0.26.105 delivery below remains complete. No fresh host read, P3/RPC/SSH action,
measurement, test, build, audit, review, implementation, commit or release ran
while writing this plan. Unrelated dirty and intent-to-add work is preserved.

1. **One owner first exhausts the retained evidence; decide whether a capture
   adds a useful missing distinction.** Start from
   `~/.local/state/gmax-delivery/20261029-0.26.105/completion.json`
   (source `b7066b82d42a7929a9a3ea7a762e8bde0147177d`, records `e1a085e`, root
   reconciliation `f63cc67`). The completion section below traces the actual
   [profile results](assets/cpu-quota-release-20261029/profile-results.json),
   [analysis](assets/cpu-quota-release-20261029/profile-analysis.json),
   [guard receipt](assets/cpu-quota-release-20261029/profile-receipt.json),
   [controller](assets/cpu-quota-release-20261029/profile-controller.py) and
   [driver](assets/cpu-quota-release-20261029/profile-driver.py).
   Full retained originals are in
   `~/.local/state/gmax-profile/20261029T010000Z-0.26.105-production-search/`
   (`results.json`, `partial-results.json`, `analysis.json`, `receipt.json`,
   `controller.py`, `driver.py`, `profile.log`). Do not overwrite them.

   Already established: 12 warmups/48 measurements completed in134.645s; default
   p50/p95 1.984/2.725s, rerank 2.143/2.723s; 914/1010 measured cgroup periods
   throttled. Inclusive mean daemon other-thread CPU was2.832/2.883s per request,
   main-thread0.178/0.197s, workers1.088/1.130s. Pending files changed992→2354;
   six status snapshots show indexing, and workers naturally increased1→2.
   The two 2s foreground-free intervals used2.261/0.640 CPU-seconds and had
   0/2 throttled periods respectively. These short, differently situated
   intervals do not provide a matched background baseline. Zero swap growth,
   no guard trip,972,632,064-byte sampled service-RSS growth and owned cleanup
   are retained observations, not a fresh host admission.

   Competing explanations can coexist: **quota contention** limits aggregate
   service execution; **daemon non-main-thread work** may be foreground-linked
   native/runtime work or background store work; **worker processes** may spend
   CPU on search or natural indexing; **natural indexing/verification** may
   explain CPU and queue variation independently of our searches. Kernel TIDs
   identify execution threads, never a Lance/vector/FTS stage or causal
   bottleneck. The prior `workerCpuMs` actually sums every non-daemon cgroup PID;
   stable membership alone is not proof of worker role. No isolated query cost,
   controlled version comparison or speedup is established.

   Existing results lack per-request start/end timestamps/raw counter snapshots,
   a daemon TID series, and contemporaneous per-project queue classifications.
   Diagnostics `stages` are candidate counts, **not stage durations**. Rejoin what
   is available locally first, keeping those absences explicit. If that supports
   a defensible next proposal, skip live capture and proceed to steps5–6. A fresh
   window is justified only if simultaneous CPU/throttling, work-state and
   request timing would change the choice between foreground/native scheduling
   and background admission work. Missing internal-stage timers alone do not
   justify a window or block a useful conclusion.

2. **Only if needed, prepare one state-only adaptation of the retained capture.**
   After ratification, use one fresh private directory under
   `~/.local/state/gmax-profile/<UTC>-026105-cpu-attribution/` for the
   controller/driver copies, numeric JSONL, partial results, receipt and analysis.
   Keep changes limited to the schedule and allowlisted observations below; no
   product/source/test edits, installed instrumentation, dependency work or new
   harness. Reuse direct Unix-socket `ping`/`status`/`search`, not CLI fallback,
   autostart or an independent native store opener. Admission and identity reads
   belong inside the one180s clock, starting at the first live read. Require the
   recorded version, ready/open/active service, matching MainPID/cgroup ownership,
   Small/CPU/384, stored worker override4, unchanged config/unit/source identity,
   `cpu.max=200000 100000`, weight10/nice10 and no containment marker. A changed
   identity is a blocker, not authority to restart or reconfigure anything.
   This permits only existing normal Small CPU search; no model experiment,
   installation, download, summarizer or large-model load.

3. **Run at most ONE read-only180s window with three observational phases.**
   Seconds0–30: admission plus natural service observation, no owned searches.
   Seconds30–150: at most24 serial searches, no extra warmups. Reuse exactly the
   six query strings/labels and platform project/path prefix in the retained
   driver, limit10, default and explicit rerank. Use two rounds of that driver's
   rotated query order and alternating mode order (12 requests per round).
   Set diagnostics true for these diagnostic requests; retain only the counts,
   numeric settings and gate/FTS booleans. This changes diagnostic collection,
   not the corpus or ranking settings; latency is labeled accordingly. Do not
   start a search at/after130s; each has a20s timeout bounded by150s. After the
   cap is reached, simply observe. Seconds150–180: no owned searches, observe
   natural work. A request error/refusal/timeout ends search issuance with no
   retry; safety limits can end the entire window earlier. Search disconnect
   does not prove native work ended; continue observation only while safe.
   These phases compare activity within one unchanged service, not before/after
   versions. No induced file edits/indexing, watcher pause/stop, cache clearing,
   FTS catch-up, compaction/prune/rebuild/migration or worker/model/quota change.

   Sampling and retained fields are fixed and bounded:

   - Every1s (at most181 periodic plus48 search-boundary samples): monotonic and UTC
     timestamps/read duration; service `cpu.stat` cumulative usage/user/system,
     `nr_periods`, `nr_throttled`, `throttled_usec`; daemon and service-member
     PID/start identity, self user/system ticks and RSS; daemon main TID and up
     to256 daemon TIDs with start identity and self ticks. Resolve members only
     from that cgroup (cap32 PIDs), never a host process inventory. Confirm worker
     role by direct-parent identity plus exact `gmax-worker` comm/title; otherwise
     label it other/unknown service CPU. Retain only role labels, numeric
     identities/counters and missing/truncated flags; no raw comm/argv/env.
     Retire/replacement identities cannot be joined as one process/thread.
     If thread/PID caps are exceeded, mark coverage partial rather than expand.
   - Every5s, at most37 `status` calls including a final slot before180s: timestamp
     both request and response, timeout2s, one outstanding status request, no
     catch-up burst. Retain target-project and all-project aggregate numeric
     pending/live/catchup/cleanup/activeFiles counts, indexing/verifying/failure
     counts, watcher mode/catchupRunning/lastReconciledAt and worker count.
     Replace roots with run-local labels; no raw leases/paths/status payload.
     `activeFiles` includes work waiting on the pool; `indexing` and pending
     counts alone do not prove native execution. Existing `resources.operations`
     and maintenance state may be retained only with their snapshot timestamp;
     null/stale snapshots are not current active-work gauges. No fresh pool task
     queue/in-flight method count is exposed by status; report that gap.
   - At most2 `ping` calls (3s timeout) and24 searches: maximum63 RPCs total. Record search
     start/end, phase/round/query label/mode, latency, result/warning counts,
     response bytes/digest and response indexState allowlist. Discard query text,
     content, vectors, candidate traces, result paths and ranking environment
     immediately. Keep the existing2MiB response cap. Record absent stage wall/CPU
     timings as unavailable; do not manufacture them from thread samples. No
     perf/eBPF/stack attachment, policy change or debug-logging restart.

4. **Enforce unchanged guards and owned cleanup; never restart the window.**
   Reuse the receipt's limits:180s hard capture deadline,20s search timeout,
   two allowed CPUs/nice10 for the owned client,2GiB aggregate owned RSS,
   at least8GiB host MemAvailable, **zero used-swap growth** from the admission
   baseline, at most1GiB service-RSS growth and daemon RSS at most2560MiB.
   Guard checks stay every250ms, including admission/final samples. Keep the
   controller lightweight and bound its own observation processes to the same
   two-CPU/nice10 policy; preserve existing client environment limits without
   applying them to production. Track only the controller and its known child
   group using direct numeric `/proc` reads; replace the old all-host `ps -eo`
   discovery, retain no process inventory. No new children beyond that owned
   Python client/observer, no dependencies or external probes.

   On any threshold, daemon PID/start change, containment marker, lost essential
   guard visibility, user STOP or deadline: close owned sockets, retain partial
   evidence and stop the client group. Reuse SIGTERM,0.5s grace then SIGKILL only
   for the still-owned group, wait up to3s and verify its exit; never signal a
   daemon/worker/service process. The180s observation deadline excludes only
   this bounded cleanup (up to3.5s) and local record writing; it grants no further
   searches or extended sampling. A final guard failure marks partial even if
   requests finished. No raised cap, retry, replacement capture, diagnostic
   campaign or service recovery. Finish independent analysis/docs from partial
   evidence; missing ownership/credentials/input or required forbidden recovery
   is a real blocker, not an invitation to expand scope.

5. **Join once and select a concrete next proposal, with uncertainty.** Use
   common5s bins and exact request overlaps; label bins with status-request
   overlap/age and process/thread coverage. Compute CPU-seconds/elapsed seconds
   (100%=one core), daemon main versus non-main, confirmed workers versus other,
   cgroup residual and throttled-period fraction. Preserve user/system splits;
   process totals already include threads, so never add them twice. Exiting or
   newly seen workers/TIDs have unknown edge CPU, not zero; retain residuals and
   tick quantization. `throttled_usec` is not per-query stall time and must not
   be subtracted from latency. No synthetic idle subtraction or causal model.

   If consecutive search-free bins show indexing activity with worker CPU and
   throttling, prioritize a later **quota-aware background CPU admission/pacing**
   proposal; current one-file admission does not bound native threads per file.
   If non-main daemon CPU and throttling concentrate in search-overlap bins at
   similar observed background state, prioritize **daemon native search thread
   budgeting/serialization** investigation. A particular vector/FTS/Arrow stage
   remains unproven. If worker CPU dominates search overlaps with little daemon
   CPU, propose **foreground worker encode/rerank queue timing and scheduling**
   as the next focus, keeping model/worker override unchanged until separately
   selected. If daemon main-thread CPU dominates, propose a **bounded JS search
   materialization/scoring** investigation using retained prior source evidence.
   Throttling in both phases supports aggregate quota competition, not which
   stage is slow. Low throttling with latency leaves queue/I/O/native waits
   unresolved; propose minimal wall-time instrumentation only if needed to
   choose a fix. None of these observations alone establishes causality.

   If indexing never varies, all searches overlap active indexing, another
   consumer is unobservable, identity coverage is partial or a guard stops the
   run, report the confounding explicitly. Foreground-free means no *owned*
   search, not an idle production service. Rank only supported candidates;
   “no change justified; stage attribution unresolved” is a valid finite result.
   Optional stage instrumentation would require later source changes/deployment
   and separate selection; it is not a prerequisite/export-completeness gate.
   No speedup/SLO claim without a controlled comparison, and no such comparison
   is authorized here.

6. **Close the whole selected scope without milestone approval questions.** One
   owner, no further delegation, returns within45 minutes: local evidence
   analysis, only-if-needed one bounded window, owned cleanup, joined analysis,
   this plan/handoff update and one clear next CPU proposal (or explicit
   inconclusive/no-change result). Retain numeric results/guard/cleanup receipts
   in the new state directory and link them here; publish only privacy-safe
   summaries if needed. Preserve completed0.26.105 receipts, completed
   FTS9801→9802→9803/zero pending history and unrelated working/index bytes.
   No commits/pushes are included. Ratification authorizes the entire six-step
   observation/analysis/documentation scope once, including the minimal
   state-only controller adaptation and required read-only P3 access; it
   authorizes **ZERO test/typecheck/build/audit/review invocations**, no product
   implementation/dependency upgrade, service/config/FTS/maintenance action,
   release or new profiling permission beyond this single optional window.
   Stop only for actual safety/ownership/credential/input blockers or user STOP;
   otherwise complete analysis, docs and the next recommendation without another
   checkpoint question. Ratification of measurement never starts the proposed
   CPU implementation.

## CPU batch end-to-end completion — COMPLETE

Execution began October 29, 2026 (UTC), after explicit user ratification
**“ok ratify1-7 go”**. All seven steps are authorized as one batch, owned by one
implementation/release agent with no further delegation. The scope below governs
execution; older holds are historical. Root/index/intent-to-add preservation is
recorded under `~/.local/state/gmax-delivery/20261029-0.26.105/`.
The CLI fixture now resets module cache in a hoisted callback; this correction
is static and deliberately unrerun. Existing evidence remains unchanged.

**Ratified boundary:** the user approved this complete seven-step batch once, including
its ordinary substeps, in-scope corrections, local build/package preparation,
scoped source reconciliation, commits/version/tag/push, publication through the
existing manual workflow, P3 installation/normal service handover and rollback,
**at most ONE postdeployment search-profile window**, and final documentation.
Parent remains orchestration-only; one delegated owner, using the parent's model
and settings, keeps this entire deliverable through completion, with no further
delegation or automatic reviewer. The owner returns within45 minutes. Completion
of a step is not a permission checkpoint. Give progress while continuing; do not
ask again for an ordinary action inside this ratified boundary.

1. **Preserve the checkout and settle the complete source scope.** Capture the
   current HEAD, index (including intent-to-add entries), scoped diffs and before
   copies without resetting, stashing, cleaning or discarding anything. The
   selected implementation is `src/lib/utils/cpu-capacity.ts`, `src/config.ts`,
   `src/commands/config.ts`, `src/lib/workers/pool.ts`; fixtures are
   `tests/cpu-capacity.test.ts`, `tests/worker-threads-setting.test.ts`,
   `tests/config-command.test.ts`, `tests/worker-pool-resilience.test.ts`,
   `tests/setup.ts`, plus `vitest.cpu-quota.config.mjs` and CPU documentation in
   this plan, the handoff and the affected README/config explanation. Preserve
   earlier published worker/lease fixes. The shared checkout records0.26.103
   metadata/HEAD63078ee while the last recorded public/P3 release is0.26.104;
   reconcile against local tag `v0.26.104` and its source receipt, rather than
   copying every dirty file or accidentally reverting published behavior. Keep
   unrelated ColBERT/Gemma/evaluation/daemon/Depot/worker-plan edits, historical
   assets and instruction-file changes out of this CPU release and intact in
   the shared checkout. This is a scoped comparison, not a new repository audit.

2. **Finish CPU/config/worker coherence in one owner pass.** Resolve the retained
   CLI auto mismatch using source/fixture reasoning. `tests/setup.ts` imports
   config with `effectiveCpuCount=8`; the CLI file then mocks1, while the cached
   config function can retain the earlier8 binding and display4. Preferred
   correction: isolate the CLI file's module imports from the setup cache
   (a hoisted `vi.resetModules()` before its imports), retain its1-CPU mock and
   expected1 assertion, and retain the stored-value-removal assertions. This is
   a static fixture diagnosis, not evidence of a production quota defect; do
   not change production defaults merely to satisfy the fixture. In the same
   pass, resolve any in-scope inconsistency between helper/default/CLI/admission
   paths: affinity plus tightest readable cgroup-v2 ancestor, whole-CPU/one-CPU
   floor, default versus explicit override precedence, foreground priority,
   shared file limit `max(1, min(effective CPUs - 1, max workers - 1))`, and
   cancellation/error/timeout ownership through confirmed exit and strict
   shutdown. Keep the root `resolve` correction; its targeted case passed and
   the double-slash exact-key mismatch was not an established production bug.
   Update affected fixtures/explanations together. Implementation completion
   means every selected source/fixture/doc change is present and coherent by
   scoped source/diff inspection, with no known in-scope defect deferred to
   another release. Optional hardening/new optimizations remain outside scope.

3. **Prepare one complete release locally, with zero further unit tests.** Reuse
   the [40-pass receipt](assets/cpu-quota-tests-20261029/summary.json) and
   [four-new-pass receipt](assets/cpu-quota-five-cases-20261029/summary.json):
   **44 DISTINCT passing cases across TWO invocations, one reported auto failure**.
   No passing case, failing case, collection or broad suite is rerun. The exact
   auto correction will remain unrerun and must be disclosed. No independent
   review, audits, separate source/test typecheck or native acceptance is added.
   After step2 is wholly complete, a private release worktree may start from the
   accepted public source and receive **every** final CPU source/fixture/doc hunk,
   including new untracked helper/fixture/selection files. Record a scope-to-commit
   mapping; an isolated checkout cannot conceal unfinished CPU work. Preserve
   unrelated root index/worktree entries. Reconcile published source into the
   development history with a scoped merge/hunk integration and captured conflict
   copies; include all CPU changes and preserve all unrelated edits. Do not use a
   blanket checkout/reset, overwrite the dirty index, force-push or leave the
   release as an unrecorded divergent subset.

   Choose the next unused patch after the last public version (expected0.26.105;
   establish the version during authorized release work). Set the three version
   manifests together using `npm version <version> --ignore-scripts
   --no-git-tag-version` and the existing `scripts/sync-versions.sh` logic with
   the already-installed local formatter; do not let lifecycle hooks push early
   or let `npx` fetch tools. Commit/tag only after the whole selected batch and
   required preparation below are complete. Use existing locked local tools,
   a fresh worktree `dist`, and the retained unchanged qualified native payloads
   from `~/.local/state/gmax-delivery/20261028-0.26.104/native`:

   ```text
   node scripts/prepare-lance-runtime.cjs
   node_modules/.bin/tsc --incremental false
   chmod +x dist/bin.js dist/index.js
   node scripts/prepare-bounded-runtime.cjs <retained-native-dir> dist/vendor/maintenance --required
   npm pack --ignore-scripts --json --pack-destination <new-owned-release-state>
   ```

   These are production compilation/runtime-copy/archive operations, not unit
   tests; the emitting compiler supplies the build's necessary type checking.
   No `release:check`, `prepublishOnly`, `worker:package`, consumer/native smoke,
   Python tests, broad style check, local dependency install or native rebuild.
   Bind archive checksum/version/tag/source SHA in `release-SOURCE-ARTIFACT.json`;
   inspect package bytes/modes and the scoped source mapping against0.26.104 to
   ensure the complete selected payload and unchanged dependency/native/model
   assets. Reuse receipts rather than invent a qualification campaign. A compile
   or package defect authorizes its in-scope repair and repetition of only the
   failed required preparation and invalidated downstream artifact steps; it
   adds no test budget or review round. A resource guard abort never authorizes
   another resource run or raised caps.

4. **Publish this complete artifact once.** Push the scoped release source and
   tag through the existing main history without discarding development work;
   keep product source at dispatch HEAD identical to the tagged archive source.
   Public history receives only this release's scoped changes on the accepted
   public baseline; keep private development history local during reconciliation.
   Create the draft GitHub release with `grepmax-<version>.tgz` and
   `release-SOURCE-ARTIFACT.json`, then dispatch the existing workflow once:
   `gh workflow run release.yml --ref main -f version=<version>
   -f source_commit=<full-sha> -f archive_sha256=<sha256>`.
   Its existing hosted reconstruction, archive identity, trusted npm publication,
   registry-byte confirmation and GitHub publication are the **sole remote
   execution exception**. Add no CI checks or Depot work. Record the workflow
   result; if publication was accepted but registry propagation times out, do
   not republish or bump again. Resolve that same publication using the existing
   bounded registry confirmation or at most one `verify_only=true` recovery
   dispatch. Confirmed bytes permit installation. Missing credentials
   or an unresolved artifact/publication mismatch is a real blocker.

5. **Install on P3 and perform the normal same-unit handover, retaining rollback.**
   Reuse the retained0.26.104 staging/handover procedure in
   `~/.local/state/gmax-handover/20261028T231503Z-0.26.104/` with fresh
   paths/version/observed predecessor; do not blindly execute old hardcoded
   controllers. Stage `bash scripts/postrelease.sh --install` with
   `npm_package_version=<version>`, `npm_config_prefix=<owned-stage>`,
   `GMAX_NO_AUTOSTART=1`, audits/funding disabled. Confirm published payload
   identity; preserve the exact working dependency tree when manifests are
   unchanged, as in the prior handover. Capture current service/config/store
   identities and exact previous installation for rollback. Use an exclusively
   owned temporary autostart marker, graceful shutdown IPC and
   `systemctl --user stop <prefix>-gmax.service`; wait for the predecessor's exit
   before the atomic package swap. Remove only that owned marker, then
   `systemctl --user start <prefix>-gmax.service`. Confirm daemon **ping**, unit
   MainPID and ready/open/active state, not merely CLI `--version`. Preserve
   Small/CPU/384, stored workerThreads4, config/unit hashes, store/cache identities
   and `cpu.max=200000 100000`, weight10/nice10. Defaults/admission take effect
   without migrating config or overriding the user's explicit worker setting.
   A failed swap/readiness handover restores the exact previous package and same
   unit when safe; preserve any new safety/quarantine marker and leave the
   service safely stopped when it prevents rollback startup. Never force-start
   around a guard. Postrelease's warning-only restart output is not deployment
   success. No integration/plugin refresh or unrelated host upgrade is selected.

6. **Take at most ONE explicitly ratified postdeploy P3 search profile.** This
   ratification includes one window because the requested outcome includes a
   profile; it is explicit authorization, not inferred from release
   wording or the rejected before/after rounds. Reuse the0.26.104 live-search
   driver/controller procedure at
   `~/.local/state/gmax-profile/20261028T231716Z-0.26.104-production-search/`,
   adapting state/version bindings, the stricter zero-swap condition and the
   optional metadata omission specified below; do not expand the workload.
   Through the serving daemon on the registered platform corpus, use the same
   six queries, at most12 warmups and48 measured requests, serial default versus
   explicit rerank, at most20s/request and180s total. There is no prior-version
   arm, passing baseline rerun, standalone model load, new native probe or FTS
   operation. Omit the driver's optional native metadata helper: ordinary bounded
   ping/status and existing process/cgroup counters suffice for this experiment.
   Retain numeric latency, inclusive daemon/main/other-thread/worker CPU,
   throttling, background queue context, RSS, sample count and stop reason.
   A refusal/guard/deadline ends this one allowance: close owned clients/helpers,
   record partial or unavailable evidence, confirm ordinary service state if
   safe, then proceed directly to documentation. No retry, raised cap, extra
   diagnostic campaign or performance-success gate. A partial shared-host window
   establishes neither causal speedup nor a stable tail-latency improvement.

7. **Close documentation and return the actual result plus next items.** Update
   this owning plan and handoff with source/version/archive/publication receipts,
   exact installed/runtime outcome or rollback,44 retained passing cases and the
   unrerun correction, build/package results, the one profile's complete/partial/
   omitted result, guards and owned cleanup. Commit/push only these scoped final
   records as part of the ratified delivery; instruction files receive no status.
   Report remaining defects/blockers honestly. List only evidence-supported next
   CPU work, with limits and priority, as proposals for a later batch; do not
   execute them, reopen unrelated old backlogs or create another release loop.

**Execution limits for ratification:** every local build/package/staging child
window retains two-CPU affinity, nice10,2GiB aggregate owned-process RSS,180s
deadline,8GiB minimum host available memory and **zero swap growth** (the later
user restriction is stricter than historical512MiB receipts). The single profile
also retains1GiB aggregate service-RSS growth and2560MiB daemon-RSS guards; P3's
existing two-CPU service quota/weight/nice remain unchanged. Retain final guard
samples and terminate/reap only owned process groups, with bounded TERM/KILL
cleanup. Guards can overshoot between samples; record that honestly. No large
local model/summarizer, model/config migration, maintenance, compaction, pruning,
FTS rerun or native rebuild is authorized. FTS already completed9801→9802→9803
in **two normal content-bounded batches**, ending zero pending; that is historical
snapshot evidence, not permission to check or refresh coverage again.

**Stop boundary:** stop dependent execution only for missing input/credentials,
an ownership/resource/safety failure requiring forbidden action, an irreversible
scope expansion that cannot be avoided, or a later user STOP. Apply the defined
safe abort/owned cleanup/rollback first where possible and finish the records;
continue independent in-scope documentation. An unresolved in-scope defect blocks
publication of the whole batch, not just its unfinished file. Ordinary fixes,
milestones, changed hashes and a partial profile create no new approval gate.
No publication/deployment/speedup is promised in the face of an actual blocker.

### Completed seven-step delivery receipt

Source/fixture coherence is complete for the selected batch, including the
hoisted CLI cache reset (not rerun), inherited quota defaults, shared admission,
native ownership and tracked timeout shutdown. All selected changes, the durable
contract/status relocation, and both immutable test-evidence directories are
included on public baseline `7d82c41` in
`.claude/worktrees/gmax-cpu-quota-release-026105`. Root private history and
unrelated edits remain preserved. No selected defect is knowingly deferred.

Required local preparation passed in13.114s: runtime copy, emitting TypeScript
compilation, executable modes, unchanged qualified native payload copy and
`npm pack --ignore-scripts`. Peak sampled owned RSS658,333,696 bytes, zero swap
growth, no surviving owned processes. No unit tests, separate typechecks, audits,
reviews or native acceptance ran.44 distinct retained passes span two prior
invocations; the static CLI fixture correction is deliberately unrerun.

The archive contains331 files: seven changed payloads plus the new compiled
CPU helper;323 payloads, dependencies, native and model assets are unchanged
from0.26.104. [Preparation receipt](assets/cpu-quota-release-20261029/package-controller-receipt.json),
[payload comparison](assets/cpu-quota-release-20261029/payload-comparison.json) and
[source mapping](assets/cpu-quota-release-20261029/source-copy.json) retain details.
Release source/tag is `b7066b82d42a7929a9a3ea7a762e8bde0147177d` /
`v0.26.105`. Archive SHA256 is
`04119ee62085f6c9024f9900dac91fc459b8e20c232e9299b923201f9d2fb67a`.
The initial [publication run](https://github.com/reowens/grepmax/actions/runs/40797401611)
matched archive bytes and npm accepted publication, then timed out after repeated
registry404s. The one permitted [verification-only recovery](https://github.com/reowens/grepmax/actions/runs/40798456941)
**passed**, with publication skipped and public registry bytes matching the
approved archive. [GitHub release0.26.105](https://github.com/reowens/grepmax/releases/tag/v0.26.105)
is public. Exactly one npm publication and one verification-only recovery ran.
Development merge `74e1e4e5ccac7ea39d960acc48800111267e9f96` retains private
history locally and preserves unrelated index entries/working bytes.
[Scope mapping](assets/cpu-quota-release-20261029/scope-to-commit.json),
[reconciliation](assets/cpu-quota-release-20261029/reconciliation.json) and
[validation limits](assets/cpu-quota-release-20261029/validation-reuse.json)
record the complete source and retained evidence.

Published P3 staging passed in121.820s with331 matching package files, exact
0.26.104 working dependencies retained, peak sampled owned RSS2,022,060,032 bytes,
zero swap growth and no surviving staging processes. The ordinary same-unit
handover confirmed predecessor2571667 exited, then serving daemon3991578 reported
**0.26.105, ready/open/active**, matching the unit MainPID. `cpu.max=200000 100000`,
weight10/nice10, Small/CPU/384 and stored workerThreads4 remain unchanged, as do
config/unit hashes and store/cache directory identities. The owned autostart
marker was removed; no safety stop appeared. Fresh exact rollback:
`~/.local/state/gmax-handover/20261029T010000Z-0.26.105/previous-install`.
The older0.26.103 rollback remains intact. No store maintenance/FTS action ran.
The **one** postdeployment profile completed in134.645s:12 warmups and48
measured requests (24 default,24 explicit rerank), no refusals or warnings, no
triggered resource guard and no live owned profiler process. Default latency
p50/p95 was1983.850/2724.855ms; explicit rerank2142.545/2722.704ms. Inclusive
mean service CPU was4093.673/4212.854ms per request. Mean daemon main-thread CPU
was177.917/196.667ms, other-thread CPU2832.083/2883.333ms and worker CPU
1087.917/1130.000ms (default/rerank).914 of1010 sampled CPU periods were throttled.
These execution buckets include natural background indexing and do not identify
individual internal search stages or establish isolated query CPU cost.

Sampled service RSS began1,707,450,368 bytes and peaked2,680,082,432 bytes:
972,632,064 bytes growth, below the1GiB growth guard. Final daemon RSS was
1,492,443,136 bytes, below2560MiB. Peak owned client RSS20,467,712 bytes and minimum
host available memory45,902,737,408 bytes remained within limits. Maximum sampled
swap growth was **zero**, from an existing16,993,079,296-byte used-swap baseline;
this is not a claim that the host had no swap in use. No service signals were
sent by the profiler; source/config/unit hashes and CPU limits were preserved.
The optional native metadata helper was omitted; no FTS, maintenance or model
experiment ran. Profile source, numeric results, guards and interpretation:
[results](assets/cpu-quota-release-20261029/profile-results.json),
[receipt](assets/cpu-quota-release-20261029/profile-receipt.json),
[analysis](assets/cpu-quota-release-20261029/profile-analysis.json).

Background indexing remained enabled: pendingFiles was992 before warmup,
1491/1780/2360/2356 at round starts and2354 afterward; pool workers increased
naturally from1 to2. Status activeFiles includes processor work waiting on the
pool and is not a measurement of native file concurrency. The two existing
background intervals remain context only. No before-version arm or FTS refresh
ran. This48-request shared-host sample establishes **no causal speedup, stable
tail-latency improvement, SLO or relevance claim**.

The bounded post-profile health read confirmed the same daemon3991578 serving
0.26.105 ready/open/active with the matching active unit; config remained
unchanged and no containment marker was present. [Health receipt](assets/cpu-quota-release-20261029/p3-post-profile-health.json).
All selected implementation, fixtures, contract relocation, package/publication,
P3 handover, the sole profile and final records are complete. No known selected
source defect is deferred. Validation remains deliberately limited to44 prior
unit passes across two invocations, the unrerun static fixture correction and
required compilation/packaging plus ordinary deployment confirmation.

**Proposed next batch, not started:** first isolate the observed daemon
non-main-thread CPU and two-CPU quota throttling from natural background work,
using a separately selected bounded evidence budget. Preserve current model,
worker override, guards and completed FTS state. The substantial service-RSS
growth also argues for retaining the existing memory cap while interpreting
that later work. Do not infer an optimization target or another profile from
these inclusive buckets alone. Unrelated ColBERT/Gemma/evaluation/Depot/local-worker
work remains preserved and outside this completed release.

The retained execution history follows unchanged.

## Five outstanding CPU/CLI cases executed; auto confirmation still fails — October 29, 2026 (UTC)

The user's subsequent explicit **“go”** authorized exactly one additional local
invocation containing only the corrected root-cgroup case and four previously
skipped CLI worker-thread cases, retaining the40 earlier passes. One test agent
performed it without delegation, source/test edits, trial collection or rerun.
The existing bounded controller was adapted only for fresh evidence/selection,
two-CPU admission and the user's stricter **zero swap-growth** threshold (including
a final sample). The broad reusable CPU config was not executed.

Exact wrapper command from the repository root:

```text
python3 docs/plans/assets/cpu-quota-five-cases-20261029/focused-test-controller.py
```

It launched exactly once:

```text
/usr/local/bin/node --max-old-space-size=768 node_modules/vitest/vitest.mjs run --config <repo>/docs/plans/assets/cpu-quota-five-cases-20261029/focused-vitest.config.mjs --reporter=json --outputFile=~/.local/state/gmax-cpu-quota-five-cases/20261029T003810Z/focused-tests-results.json
```

The fresh config includes only `tests/cpu-capacity.test.ts` and
`tests/config-command.test.ts`, disables global setup, reuses mocked
`tests/setup.ts`, and uses one Vitest worker with serial files. Its root resolves
relative to its own URL. The exact anchored `testNamePattern` is:

```text
^(?:effective CPU capacity > handles root membership and rejects unsafe or non-unified membership|config command > worker threads > stores a valid count and says a daemon restart applies it|config command > worker threads > auto removes the stored value|config command > worker threads > rejects a count outside 1\.\.cores|config command > worker threads > shows the value and its source)$
```

Static selection used the actual suite/test source, installed Vitest's ` > `
separator and the immutable prior receipt's ancestor/title fields. Post-run JSON
confirms **exactly these five cases executed**; none of the40 retained passes ran:

- **Passed:** root membership and unsafe/non-unified membership rejection,
  including the assertions not reached during the prior failure.
- **Passed:** CLI valid count/restart message, out-of-range count rejection,
  and displayed worker value/source.
- **Failed:** CLI `auto removes the stored value`, at
  `tests/config-command.test.ts:188`: confirmation displayed
  `Worker threads set to auto (4 on this machine).`, expected1.

**Result: exit1;4 passed,1 failed,20 filtered skips.** The20 skips are unselected
cases in these two files, not additional outstanding selected cases. Static
reading suggests a fixture/module-cache interaction: `tests/setup.ts` imports
`CONFIG`/`src/config` while mocking effective CPUs to8; the CLI test later supplies
a1-CPU mock, but cached config can retain the setup binding, whose default is4.
This is an unverified cause inference, not a proven production quota failure.
No source/test correction or further invocation was attempted.

The0.661-second controller window peaked at249,847,808 bytes sampled aggregate
owned-process-group RSS, with zero swap growth and44,254,986,240 bytes minimum
host available memory. Two CPUs/nice10,2GiB group RSS,120s deadline and8GiB
available-memory floor remained enforced; no guard stopped the run. All owned
processes exited and the temporary HOME/GMAX_HOME was removed.

Retained evidence is **40 prior passing cases plus4 new passing cases across TWO
invocations**, yielding44 distinct passing cases and1 unresolved CLI case within
the45-case CPU scope. This was not a fresh45-case combined run. The prior root
failure is superseded by its pass here. All immutable prior receipt files remain
unchanged; recorded source hashes match the prior receipt except for the already
documented `cpu-capacity.ts` correction.

[Summary and exact command](assets/cpu-quota-five-cases-20261029/summary.json),
[selection](assets/cpu-quota-five-cases-20261029/selection.json),
[raw results](assets/cpu-quota-five-cases-20261029/focused-tests-results.json),
[guard/cleanup receipt](assets/cpu-quota-five-cases-20261029/focused-tests.json),
[config](assets/cpu-quota-five-cases-20261029/focused-vitest.config.mjs),
[controller](assets/cpu-quota-five-cases-20261029/focused-test-controller.py) and
[log](assets/cpu-quota-five-cases-20261029/focused-tests.log) preserve the invocation.
Full local state is
`~/.local/state/gmax-cpu-quota-five-cases/20261029T003810Z/`.

**The CPU batch is not release-ready: the selected CLI auto-confirmation failure
is a concrete remaining blocker.** Packaging/build were not performed; that
limitation does not add a new acceptance gate. No typecheck, build, audit, review,
profile/benchmark, package preparation/install, model/native dataset execution,
live/P3/RPC/store access, maintenance/FTS, remote execution, versioning,
publication/deployment, commit or push occurred. No measured CPU improvement is
established. FTS remains complete9801→9802→9803/zero pending and was left alone.
All unrelated dirty and intent-to-add work was preserved. The single additional
invocation budget is consumed; this record authorizes no correction or rerun.

The following entries predate this additional invocation and retain their
original authorization, observations and historical validation limits.

## CPU root-path and focused-selection correction complete; unexecuted — October 29, 2026 (UTC)

After the failed invocation below, the user explicitly answered **“go”** for one
sole correction agent using existing evidence. This authorized only the narrow
source/fixture/selection-documentation correction, file reads and scoped diff
inspection; it authorized **zero tests or other execution**. No further delegation
or independent review occurred. The correction is complete locally; release and
live/P3 actions remain held.

The retained failure and exact source/fixture establish the mismatch:
`0::/` makes `path.posix.normalize(root + relative)` retain `/sys/fs/cgroup/`.
Appending `/cpu.max` therefore asks the injected reader for
`/sys/fs/cgroup//cpu.max`. The exact-key fixture supplies only
`/sys/fs/cgroup/cpu.max`; the missed read is caught, and `dirname(current)` then
moves outside the visible root, leaving affinity8 instead of the expected2.
Linux filesystem lookup resolves these interior repeated separators equivalently;
this is a proven helper/fixture path mismatch, **not evidence of a production
quota failure**. `src/lib/utils/cpu-capacity.ts` now uses `path.posix.resolve`
on the already-absolute combined path, removing the trailing separator and making
both controller lookup and the root stopping condition canonical. The fixture
and its expected2 assertion are unchanged. No runtime result is claimed for this
unexecuted source change.

The selection defect is also established statically. Installed Vitest's
`dist/chunks/run.BTlFXlnv.js` builds `fullTestName` with `createTaskName`, whose
default separator in `dist/task-utils.js` is ` > `; `interpretTaskModes` matches
that field. The JSON reporter's space-joined `fullName` is different. Thus the
recorded `config command worker threads` pattern misses the nested suite
`config command > worker threads`.

New reusable [vitest.cpu-quota.config.mjs](../../vitest.cpu-quota.config.mjs)
keeps the same four files, mocked setup, disabled global setup, one worker and
serial files, and changes that pattern arm to `config command.*worker threads`.
It retains all effective-capacity, worker-default/override, global file-admission
and file-retry/lifecycle selections. It includes these four CLI cases:

- stores a valid count and says a daemon restart applies it;
- auto removes the stored value (including the effective-default confirmation);
- rejects a count outside1..cores;
- shows the value and its source.

For a future **separately explicitly authorized** invocation, the command template
is shown below, with a fresh evidence directory substituted. This is preparation
only: no collection, test, name-matching experiment or controller invocation ran.
The existing bounded controller's private HOME/GMAX_HOME, two-CPU/nice10,
2GiB RSS,120s deadline,8GiB host-available floor,512MiB swap-growth ceiling and
owned-process cleanup still apply; the config itself does not enforce them.
Do not execute or overwrite the historical controller/config/results directory,
or infer authorization to rerun passing cases from this template.

```text
node --max-old-space-size=768 node_modules/vitest/vitest.mjs run --config vitest.cpu-quota.config.mjs --reporter=json --outputFile=<fresh-evidence-directory>/focused-tests-results.json
```

**Validation remains limited to the existing40 passed,1 failed,38 filtered skips.**
Those results and their exact command, hashes, old selection config, logs and
cleanup receipts are unchanged. The corrected source/config are unexecuted; the
four CLI cases and the later unsafe/non-unified assertions in the failed case
remain unvalidated. No tests, typechecks, builds, audits, benchmarks/profiles,
package/model/native preparation or execution, probes/RPCs, production store
access, maintenance/FTS, remote execution, deployment, release, commits or pushes
ran for this correction. All unrelated dirty/intent-to-add work, the prior CPU
patch and instruction/history migration are preserved; no reset, stash, deletion
or isolated worktree was used. FTS remains complete9801→9802→9803 at zero pending;
no new observation or action was taken. No new acceptance gate is added.

The following invocation record predates this correction and retains its original
command, results and authorization boundaries.

## CPU quota/admission single focused invocation failed — October 29, 2026 (UTC)

The user's latest explicit **“go”** authorized one shared local focused invocation,
consumed by the test agent without delegation or rerun. It superseded the earlier
no-tests hold only for this run. Implementation and test sources were unchanged.

The existing bounded local controller was reused with only evidence paths, fixture
prefix, selected config and source-hash list adapted. It invoked `/usr/local/bin/node
--max-old-space-size=768 node_modules/vitest/vitest.mjs run --config
~/.local/state/gmax-cpu-quota-tests/20261029T002307Z/focused-vitest.config.mjs
--reporter=json
--outputFile=~/.local/state/gmax-cpu-quota-tests/20261029T002307Z/focused-tests-results.json`
once. The config includes the four requested files and name pattern
`effective CPU capacity|worker threads setting|config command worker threads|global indexing CPU admission|file retry admission`.
Global setup was disabled; one Vitest worker used temporary HOME/GMAX_HOME,
injected controller metadata and mocked children, with no model/native setup.

**Result: exit1;40 passed,1 failed,38 filtered skips.** CPU capacity passed11/12,
worker settings9/9 and selected worker file-retry/global-admission cases20/20.
The failing case, `handles root membership and rejects unsafe or non-unified
membership`, expected2 and received8 at `tests/cpu-capacity.test.ts:92`.
Source reading indicates root membership leaves a trailing slash in `current`,
producing `/sys/fs/cgroup//cpu.max`, absent from the exact-key injected fixture.
A live filesystem quota failure is not established. Later unsafe/non-unified
assertions in that case were not reached. **The configured name filter also
unintentionally skipped all four CLI worker-thread cases, including auto
confirmation** (all13 config-command cases were skipped); that requested coverage
remains unvalidated. Neither limitation was repaired or rerun under this budget.

The1.101-second controller window peaked at280,272,896 bytes sampled aggregate
owned-process-group RSS, with zero swap growth and44,534,636,544 bytes minimum host
available memory. Two-CPU affinity/nice10,2GiB RSS,120s deadline,8GiB host-available
floor and512MiB swap-growth ceiling remained enforced; no resource guard stopped
the run. All owned processes exited and the temporary home was removed.

[Summary](assets/cpu-quota-tests-20261029/summary.json),
[guard/cleanup receipt](assets/cpu-quota-tests-20261029/focused-tests.json),
[raw results](assets/cpu-quota-tests-20261029/focused-tests-results.json),
[log](assets/cpu-quota-tests-20261029/focused-tests.log),
[config](assets/cpu-quota-tests-20261029/focused-vitest.config.mjs) and
[controller](assets/cpu-quota-tests-20261029/focused-test-controller.py) preserve
scope, command and source hashes. Full local evidence remains at
`~/.local/state/gmax-cpu-quota-tests/20261029T002307Z/`.
No further tests, source/test edits, typechecks, builds, reviews, profiles, live/P3
or FTS actions, commits, pushes or release occurred or are authorized by this
record. Release remains held; no CPU speedup or production behavior is claimed.

The following implementation-only record predates this invocation; its
unexecuted-validation statements describe that earlier handoff.

## CPU quota/admission implementation complete locally; release remains held

The user selected **one delegated implementation agent** with “spin the agent
now” to finish the existing CPU-capacity/default-config/global indexing-admission
patch, its fixtures and associated plan documentation. This narrow source-edit
authorization supersedes the older docs-only hold for this batch only. No further
delegation, tests (including a focused invocation), typechecks, builds, profiles,
audits, package preparation/install, model loads, native dataset execution,
probes/live RPCs, production store access, maintenance, FTS, remote execution,
deployment, releases, commits or pushes were authorized or performed by this agent.

**Implementation and fixtures are complete locally; validation is unexecuted.**
Completion is based on source reading and scoped diff inspection only. No unit
test for this CPU quota/global-admission patch has run; earlier worker/controller
results do not qualify it. No measured CPU improvement or production behavior is
claimed. Release remains held, and this record adds no verification or review
gate and grants no further execution permission.

The completed batch consists of:

- `src/lib/utils/cpu-capacity.ts`: affinity-aware capacity, constrained on Linux
  by the tightest readable cgroup-v2 `cpu.max` from membership through the visible
  `/sys/fs/cgroup` ancestors. Fractional quotas round down with a one-CPU floor;
  missing or invalid metadata leaves other readable limits/affinity authoritative.
- `src/config.ts` and `src/commands/config.ts`: defaults use that effective budget;
  stored values retain their host-core bounds and environment overrides retain
  precedence/semantics. The `auto` confirmation now displays the effective default.
- `src/lib/workers/pool.ts`: all projects sharing the pool share a file-ownership
  limit of `max(1, min(effective CPUs - 1, max workers - 1))`. Queries/reranks retain
  foreground dispatch; blocked files do not drive scale-up or force existing
  queries to yield. Caller cancellation does not free running native ownership.
  Terminal IPC results/errors and confirmed exits release eligible successors.
- `tests/setup.ts`, `tests/cpu-capacity.test.ts`,
  `tests/worker-pool-resilience.test.ts`, `tests/worker-threads-setting.test.ts`
  and `tests/config-command.test.ts`: deterministic CPU/controller/child-process
  fixtures covering ancestor/fractional/malformed quotas, defaults/overrides,
  global admission, single-CPU progress, foreground dispatch and lifecycle cleanup.
  These fixtures were edited, **not executed**.

Static source reasoning also found and fixed an ownership defect: a child-process
`error` can mean an IPC/signal failure while native work still runs, so it cannot
release a file slot. Error/timeout retirement now retains that slot until confirmed
exit and tracks the retired child in PID/memory/shutdown bookkeeping. This also
fixes timeout children escaping strict shutdown tracking. Failed kill requests
remain fail-closed; duplicate exits cannot release a successor's slot. Shutdown
handles child errors without an unhandled event. No extra optimization or
independent review was added.

The shared dirty checkout, earlier released worker/lease fixes, direct
`AGENTS.md`/`CLAUDE.md` contract updates and
`docs/plans/architecture-operations-history.md` were preserved. Exact paths and
the preexisting before-edit recovery state remain in
[the current handoff](../future-sessions.md). Finish every approved batch change
before release; do not ship a subset or infer another acceptance round.

FTS already completed9801→9802→9803 in two normal content-bounded calls, ending
with zero unindexed rows. The64MiB content cap explains the second batch. Later
profile RSS guards are separate outcomes; do not report them as FTS failures or
rerun FTS. See [the runbook](../runbooks/p3-fts-catch-up.md). The user rejected
additional CPU rounds; no earlier “go” or experiment label authorizes more.

## 0.26.104 deployed/profiled; continuous execution contract committed — October 28, 2026 (UTC)

Contract commits20d2863/5f2b034 make approved release work continue through
publication,P3 installation/normal handover,one bounded profile,recorded results
and next items without checkpoint approval turns. Review is opt-in; go authorizes
one focused test if needed and the included profile once. Preserve existing
resource/rollback/large-model/local-only controls. No new package release was
made for the contract changes.

P3 serves0.26.104 on2333206,ready/open/active through the same two-CPU/weight10/
nice10 service. Model/config/unit/store/cache identities are preserved;330 payloads
matched and159 working dependency manifests were copied unchanged. Exact0.26.103
rollback is retained. No FTS refresh,pruning,compaction or migration ran.

The one profile completed12 warmups and45/48 measured requests,22 complete pairs:
median2.588s default/2.580s reranked. The unchanged1GiB service RSS-growth cap ended
the152.92-second window at aggregate service RSS2,638,815,232 bytes; owned profiler
peak266,604,544 bytes,zero swap growth and all owned processes closed. No rerun or
raised cap. Same daemon remained healthy. Service CPU averaged1.895cores,79.1% of
periods throttled; daemon non-main threads supplied73.5% of observed process CPU,
including background indexing. Snapshot9667 had511680 rows,30352 unindexed,65FTS
segments and no vector index; no after snapshot was reached. No stablep95,release
speedup,FTS causality or memory leak is established.

Next batch: one bounded FTS-tail catch-up/paired-query experiment,then evidence-led
native/global foreground-background CPU budgeting changes. Keep related work in
one measured batch before another release. [Detailed handoff](../future-sessions.md),
[completion](assets/p3-cpu-20261027/0.26.104-handover.json),
[contract](assets/p3-cpu-20261027/completion-contract-20261028.json),
[analysis](assets/p3-cpu-20261027/production-search-026104-analysis.json),
[guard receipt](assets/p3-cpu-20261027/production-search-026104-receipt.json) and
[samples](assets/p3-cpu-20261027/production-search-026104-samples.json) retain proof.

## 0.26.104 worker/lease release published — October 28, 2026 (UTC)

Clean isolated commit **4bcd8bd07778e2c8cc25793c27af7c08ac30e85e** contains only
public0.26.103 plus the two source fixes, three test edits, README and three
version-only manifests. The nine lease cases passed in the approved invocation;
worker evidence is78 retained passes plus one separately passed corrected case.
All five copied source/test hashes match. No fresh combined suite was run.

Official pinned TypeScript7.0.2 build/test typechecks, scoped style/runtime
preparation and npm pack passed locally in15.03 seconds, with658,853,888 bytes
peak sampled owned RSS under two-CPU /2 GiB /180-second and host guards. Every
owned process closed; packaging invoked zero tests.330 payloads contain six
changes and324 byte/mode-identical files; dependencies, native/Python/Lance/model
payloads and licenses are unchanged. Archive125,585,725 bytes, SHA-256
`8bac73bd3795c8a0ee021983763ac28d1a5cd8cb1a49cd91c1ad9f57b3f59014`.

The user explicitly directed immediate release with no further tests/review
gates. No independent publication review was performed. Source/tag and assets are
public; existing publisher40784187421 **succeeded**, accepting npm submission at
23:01:48UTC and matching public registry bytes at23:08:29. npm latest is0.26.104;
GitHub publication completed at23:05:03. One dispatch, no republish. P3 remains
on0.26.103 with no install/service/store action. Next handover and one useful CPU
measurement, then batch actual CPU work before another release. Root private
history/pending edits are preserved; development reconciliation remains ordinary
housekeeping rather than another acceptance or publication gate.
No performance gain is asserted from the earlier contended production profile.

[Handoff](../future-sessions.md),
[delivery receipt](assets/p3-cpu-20261027/0.26.104-delivery.json),
[candidate](assets/p3-cpu-20261027/0.26.104-candidate.json),
[package receipt](assets/p3-cpu-20261027/0.26.104-package-receipt.json),
[payload comparison](assets/p3-cpu-20261027/0.26.104-payload-comparison.json),
[validation reuse](assets/p3-cpu-20261027/0.26.104-validation-reuse.json) and
[source identity](assets/p3-cpu-20261027/0.26.104-source-artifact.json) retain scope.
Full state: `~/.local/state/gmax-delivery/20261028-0.26.104/`.

## Lease teardown fix integrated; nine focused cases passed — October 28, 2026 (UTC)

The two selected agents completed the source and regression edits in separate
files, with no test/model/live action. The parent integrated them without a new
review gate. Release and sweep now recheck current leases inside both the project
lock and admitted shared operation before detaching; unconditional operation
teardown remains unchanged. Five new promise-barrier cases plus four existing
lease cases are prepared, using the real mutex and mocked watcher/admission.
The approved lease runtime invocation passed9/9 with no failures/skips; its
1.10-second window peaked at502,759,424 bytes owned RSS with zero swap growth,
no retained owned processes and its temporary home removed.

Parent source/test typechecks and scoped style checks pass. The bounded static
window took2.18 seconds at569,032,704 bytes peak owned RSS, zero swap growth and
no live owned process afterward. All validated worker source/test hashes remain
unchanged, and no passing worker case was repeated. The isolated no-model
nine-case invocation then passed and the combined release candidate was prepared
as recorded above. No publication, installation, live profile or service action
occurred.

[Current handoff](../future-sessions.md),
[candidate](assets/p3-cpu-20261027/lease-teardown-candidate.json),
[static checks](assets/p3-cpu-20261027/lease-teardown-static-checks.json) and
[agent reports](assets/p3-cpu-20261027/lease-teardown-agent-reports.json) preserve
scope, hashes, limits and before-edit recovery state. P3 remains on0.26.103;
production incidence and performance impact of both source defects are unproven.

## Worker admission fix; focused validation complete — October 28, 2026 (UTC)

The two selected source/evidence-only investigations completed without edits or
runtime checks. They found (1) lease-driven unwatch checks ownership before
waiting for the project lock and can detach after renewal, and (2) caller-aborted
file work can be retried while its original native task still runs. Both are
source findings in0.26.103; neither is attributed to the measured P3 incident.

The owner implemented the second finding first: exact projectRoot/path ownership
fences same-pool file retries while allowing queries and independent files to
proceed. Blocked retries do not count for demand scale-up or existing-query
fairness. Timeout retains file ownership until confirmed child exit; terminal
cleanup and synchronous send failure release eligible successors. The single
approved local invocation passed **78/79 cases, including all eight new
regressions**. Its sole failure was an old host-admission assertion expecting
task removal after SIGKILL request without child exit. Only that test was
corrected to check one retained task before exit and zero afterward; product
source is unchanged. The separately approved targeted invocation then passed
the corrected case (one pass,45 unselected skipped). The78 earlier passing cases
were not rerun; no fresh combined suite is claimed. Typechecks and scoped style
checks pass after correction. The invocation took0.87 seconds at300,683,264 bytes
peak sampled owned RSS, zero swap growth, all owned processes closed and its
temporary home removed. The targeted run took0.45 seconds at210,018,304 bytes
peak sampled RSS, zero swap growth, no live owned process and its temporary home
removed. Focused validation is complete; no additional invocation is queued.
No models, live service action, installation, profile or publication ran. The
separate lease fix remains next.

See the [current handoff](../future-sessions.md),
[investigations](assets/p3-cpu-20261027/cpu-contention-investigations.json),
[candidate](assets/p3-cpu-20261027/worker-file-admission-candidate.json) and
[static-check receipt](assets/p3-cpu-20261027/worker-file-admission-static-checks.json),
[runtime receipt](assets/p3-cpu-20261027/worker-file-admission-tests-receipt.json),
[results](assets/p3-cpu-20261027/worker-file-admission-tests-results.json) and
[correction checks](assets/p3-cpu-20261027/worker-file-admission-correction-static-checks.json),
[targeted correction receipt](assets/p3-cpu-20261027/worker-file-admission-timeout-validation-receipt.json)
and [targeted result](assets/p3-cpu-20261027/worker-file-admission-timeout-validation-results.json).
Private before-edit recovery files, check logs and the executed one-case controller
are under `~/.local/state/gmax-worker-fence/20261028/`.

## Partial production search profile; next target is catch-up lifecycle — October 28, 2026 (UTC)

The single approved live profile completed 12 warmups and **17/48 measured
requests** before the unchanged 512 MiB global swap-growth guard stopped it.
The **eight complete default/rerank pairs** had median latency **1.754/1.906 s**.
No qualified p95 or isolated reranking-overhead estimate follows from this
partial sample. The two-second pre-query window already used 3.997 CPU-seconds;
measured service CPU averaged 2.000 core equivalents, with **314/326 periods
throttled (96.3%)**. All CPU measurements include background indexing.

Journal events requeued a 1,125-file catch-up backlog across watch/unwatch
transitions before and during this run. Their cause is unresolved. Investigate
lease transitions, cancellation/quiescence of in-flight work and foreground
admission before selecting an optimization. Metadata snapshot 8727 had 506,336
rows, 13,808 unindexed rows, 67 FTS segments and no vector index. The earlier
zero-tail result was scoped to snapshot 8379. No after-run metadata snapshot completed.

The guard stopped at 65.79 seconds and 608,178,176 bytes sampled global swap
growth. Owned-process peak RSS was 272,248,832 bytes; every owned process and
metadata reader closed. Existing service health, source/config/unit hashes,
models and two-CPU limit were preserved. No service restart, extra profile/test,
code change or release was performed. See the [detailed handoff](../future-sessions.md),
[analysis](assets/p3-cpu-20261027/production-search-026103-analysis.json),
[process receipt](assets/p3-cpu-20261027/production-search-026103-receipt.json) and
[samples](assets/p3-cpu-20261027/production-search-026103-samples.json).

## 0.26.103 serving; production FTS catch-up complete — October 28, 2026 (UTC)

The controlled handover is complete on ready/open daemon3608673 through existing
`<prefix>-gmax.service`: unchanged two-CPU quota, CPU weight10, nice10, configuration
and store/cache identities. All330 staged payloads and158 runtime dependency
packages matched, and the seven changed hashes matched after swap. Exact0.26.102
is retained for rollback. Staging took133.45 seconds at1,949,782,016 bytes peak
sampled RSS under the approved2 GiB/180-second guard.

A host resource guard cancelled the first FTS attempt after admission. All owned
helpers closed; a shared-leased inspection established8329 was a normal append
with the same64 FTS segments as8328. After a30-second zero-swap-growth window,
the exact inspected uncertain attempt was acknowledged through the released API.
Three freshly admitted batches completed at8376→8379:61,546/35,438,
52,004/34,575 and43,802/31,780 physical/live rows. Every call stayed within100,000
physical rows and64 MiB live content. The final snapshot has503,645 indexed live
rows, zero unindexed and67 FTS segments. Helper post-admission time, including
append and verification, totaled5.805 seconds;
the full owner window took13.44 seconds, peaked at439,431,168 bytes sampled RSS,
recorded zero swap growth and closed every owned process. The durable receipt
is completed and preserves the acknowledged uncertain-attempt chain.

The controllers invoked no compaction/pruning, raised no caps and patched no
installed helper. Service/configuration protections and only-owned-marker cleanup
were preserved. Zero backlog is scoped to8379; normal ongoing indexing can add
new pending rows. [Actual handover/catch-up receipt](assets/p3-cpu-20261027/0.26.103-handover.json)
and [current handoff](../future-sessions.md) preserve detailed recovery, inspection,
process and per-batch records. No additional test invocation/review was used.
The subsequently selected production profile is recorded above; no extra
maintenance is queued.

## 0.26.103 publication and development reconciliation record — October 28, 2026 (UTC)

[0.26.103 is public](https://github.com/reowens/grepmax/releases/tag/v0.26.103)
from82bae78d9d284d1523d03af85e10dc94c88192c7 and npm `latest` is0.26.103.
Its125,585,020-byte archive matches independent public SHA-256/SHA-512 checks:
`909605f7b09a5235370567526c88e6acef73ddccca7e3572f57e4af2fb72cb4f`.
Seven payloads changed and323 remain identical; dependencies/native/model
payloads and existing admission/containment limits are unchanged.

Both findings from the single static review were corrected by the owner:
physical tokenizer parameters are checked before admission, explicit empty/custom
stop-word lists are retained, and staged new parameters are checked before
commit. The authorized correction invocation passed five native cases with
zero failures (six unselected cases skipped), in7.18 seconds at673,677,312 bytes
peak sampled RSS. All owned processes closed and temporary fixtures were
removed. Historical21-pass coverage is retained with its exact original scope;
no second review round or repeated suite was added.

The [publisher run](https://github.com/reowens/grepmax/actions/runs/40686317045)
matched the hosted archive and npm accepted the upload, then its registry wait
timed out during acknowledged server processing. That workflow remains failed.
Independent public-byte and latest checks subsequently passed, and the existing
GitHub draft was completed at12:27:35 UTC. One npm dispatch, no republish or
repeat hosted build. [Delivery/reconciliation evidence](assets/p3-cpu-20261027/0.26.103-delivery.json)
and [current handoff](../future-sessions.md) retain exact records and limits.

Development merge63078ee preserves private history, including Pro handoff e57891d,
113 byte-identical pending files and all69 prior intent-to-add entries. Four
version/README working files were integrated and five evidence/plan files added;
there is no staged content or conflict. Main is42 ahead / zero behind origin,
and the private history was not pushed. Full recovery files and the backup
branch are recorded in delivery state.

At publication, P3 remained on0.26.102; that step performed no service action or
production write. The subsequently selected controlled handover and production
catch-up are complete in the current section above.

## Initial fragment-bounded FTS validation before review — October 28, 2026 (UTC)

The local helper now builds a single FTS segment for a deterministic prefix of
pending fragments using Lance12's uncommitted-build/disjoint-segment commit APIs.
Each run stays within100,000 physical rows (including deletions) and64 MiB live
content, copies persisted tokenizer settings and retains prior index segments.
A remaining backlog is reported rather than silently processed in another batch.
Old receipts remain readable; new receipts identify batch rows/fragment counts.
The final ownership check still precedes durable completion.

Source/test typechecks, Python syntax and scoped diff/format checks pass. The
single explicitly approved invocation passed21 cases (six native,15 guards),
with the earlier83,561-row case deliberately skipped and no failures.106,496
physical pending rows with deletions completed in two batches under the
unchanged cap; snapshots, base hashes, sampled row IDs, other index and stored
FTS settings were preserved. Reduced-cap content boundaries, interruption/reopen,
partial receipts and final ownership-loss handling passed. The invocation took
9.87 seconds and peaked at640,131,072 bytes sampled owned-group RSS; all owned
processes closed and temporary home/fixtures were removed.

[Source/scope proof](assets/p3-cpu-20261027/fts-fragment-source-receipt.json),
[process receipt](assets/p3-cpu-20261027/fts-fragment-native-receipt.json) and
[current handoff](../future-sessions.md) retain exact evidence and limits. These
are synthetic four-dimensional Linux fixtures; no production or broader-platform
qualification is claimed. This implementation is neither published nor installed;
P3 remains on0.26.102, and no production FTS write or cap increase was attempted.
If selected, prepare the next candidate and its single publication review before
controlled installation and freshly admitted production batches. No extra test
invocation is queued.

## 0.26.102 serving; FTS physical-row admission refusal — October 28, 2026 (UTC)

The selected controlled installation/handover is complete. P3 serves0.26.102 on
ready/active/open daemon PID2622469 through unchanged `<prefix>-gmax.service`:
two-CPU quota, weight10, nice10, original config/unit hashes and store/cache
directory identities. All330 staged archive payloads and158 runtime dependency
versions matched; eleven changed/added payloads were checked again after swap.
The exact0.26.101 installation remains in the handover state's `previous-install`.

Fresh production FTS preflight at version7671 saw92,719 live unindexed rows but
refused the whole physical input with category `rows`. It never reached a write
call or created a write-attempt receipt. No FTS update, data compaction or version
pruning ran. All owned helpers closed and the service resumed on0.26.102.
A separately leased read-only metadata snapshot at7710 observed1,756 pending
fragments containing **142,855 physical /93,098 live /49,757 deleted rows**; the
largest fragment has2,194 physical rows. Counts can advance during normal indexing.

The next implementation needs bounded fragment batches under the existing
100,000-physical-row and64 MiB-content caps. The installed whole-backlog index
optimizer does not select subsets; a cap increase or broad maintenance is not
an authorized workaround. [Handover/admission receipt](assets/p3-cpu-20261027/0.26.102-handover.json)
and [current handoff](../future-sessions.md) retain actual source/cleanup evidence,
rollback and the explicit remaining work. No new test suite, review or model
load was added to this operational step.

## 0.26.102 published; P3 handover remains separate — October 28, 2026 (UTC)

[0.26.102 is public](https://github.com/reowens/grepmax/releases/tag/v0.26.102)
from `77963b2497ec8046e82f76ee325fa2f13d2904f6`. The existing manually dispatched
[publication workflow](https://github.com/reowens/grepmax/actions/runs/40673648148)
succeeded. Hosted build content and public npm SHA-256/SHA-512 bytes match the
approved 330-file,125,582,007-byte archive:
`0c1e19b6a664d18f7fa16ea0114c4985685939e196c23b23458ff368fe48f55b`.
Publication was submitted once; registry propagation was observed without a
second publish. [Delivery receipt](assets/p3-cpu-20261027/0.26.102-delivery.json).

Development merge `1517fe0` retains the published source and prior local history.
Of121 snapshotted working files,117 stayed byte-identical; only version metadata
and README integration changed before the deliberate handoff/plan update.
Sixty-six intent-to-add entries are retained, with no staged/unmerged paths;
main is40 ahead / zero behind origin/main and was not pushed. The backup branch
and full recovery files are recorded in the
[reconciliation receipt](assets/p3-cpu-20261027/0.26.102-reconciliation.json).

P3 remains installed on0.26.101. Publication made no service/configuration change
or explicit production FTS update. Controlled installation/handover through the
existing unit and fresh production FTS admission/update remain the next actions;
preserve existing resource limits, containment and the prior installation for
rollback. No extra review round or passing-suite repeat is queued.

## 0.26.102 release candidate ready — October 28, 2026 (UTC)

Isolated candidate `77963b2497ec8046e82f76ee325fa2f13d2904f6` combines the
bounded-content Searcher and explicit Linux FTS catch-up on published 0.26.101,
preserving unrelated main-checkout work. The 330-file archive has SHA-256
`0c1e19b6a664d18f7fa16ea0114c4985685939e196c23b23458ff368fe48f55b`:
three added payloads, eight changed and 319 unchanged from 0.26.101. Dependencies,
model identities, native binaries and full-table containment are unchanged.

The single review found one P2 receipt-ordering defect. Owner correction
`7048bfa` now waits for final lease ownership verification before persisting
completion; the whole operation has an uncertainty handler. The explicitly
authorized focused invocation passed the real final-ownership-loss regression
and normal completion (2 passed/11 skipped), with no native dataset/model run.
Source/test typechecks and scoped formatting pass; prior search/native suites
were retained with exact scope, rather than repeated. No additional review
round is required or claimed. The final evidence-only commit changes no built
product bytes. [Regression](assets/p3-cpu-20261027/combined-release-receipt-regression.json)
and [reuse scope](assets/p3-cpu-20261027/combined-release-validation-reuse.json).

All release receipts, archive, notes and original reviewed bytes are under
`~/.local/state/gmax-delivery/20261028-0.26.102/`. The candidate is
prepared, not published or installed. Production remains 0.26.101 and no live
FTS update has run. Use the final source/archive receipt for publication, then
fresh ownership/resource admission for the service handover and actual catch-up.

## Release held for FTS catch-up — October 28, 2026 (UTC)

The user selected FTS catch-up before publication. The local explicit offline
`fts-refresh` command uses the pinned Python index-only delta route, exclusive
store ownership, input admission, process limits and durable uncertain/completed
outcomes. It refuses existing owners and retained containment, preserves prior
data/index files and never invokes compaction, pruning or an automatic retry.
The corrected **83,561-row native case passes**, leaving zero unindexed rows
while base-file hashes, sampled row IDs and the separate path index stay
unchanged. All **45 distinct focused cases passed across four explicitly
approved invocations**; passing cases were not repeated. Source/test typechecks
and scoped formatting pass. The final invocation took 2.44 seconds, peaked at
631,087,104 bytes sampled owned-group RSS and removed all owned processes/private
stores. This synthetic fixture uses four-dimensional vectors; it does not
qualify production corpus resources, timings or relevance. The writer uses I/O=2;
the fixture aborts/awaits helpers before lease release, and immutable payload
verification retains the head/schema/fragment/index invariants. Production
remains unchanged and release remains held.
See [the current handoff](../future-sessions.md) for limits, CLI semantics and
the retained [validation/source receipts](assets/p3-cpu-20261027/fts-refresh-validation.json).
The bounded-content improvement stays local for a
later combined release; no publication or service action is selected now.

## Tail attribution and local candidate complete — October 28, 2026 (UTC)

All nine measured FTS and nine hydration outliers overlapped major GC on the
unmodified installed 0.26.101 Searcher. The local candidate limits early content
to 50 Unicode characters using `CAST(left(content, 50) AS STRING)`, then restores
full bodies through final snapshot-bound row-ID hydration. It preserves the
existing UTF-16 short-body boost and full response text. The native compatibility
cast matters: SUBSTR was unsupported and plain LEFT's string-view result could
not be read by the installed JS Arrow binding.

The paired fully indexed synthetic fixture retained exact full responses for
240 queries per arm: median 25.058 → 24.251 ms, CPU 25.043 → 24.210 ms and
p95 52.279 → 32.445 ms. This is a shared-host diagnostic with an interleaved heap,
not a production tail guarantee or independent per-arm GC attribution. All 39
focused cases passed across the initial 36-pass/3-fail run and targeted 3-pass
native correction; passing mocked cases were not repeated. Source/test
typechecks and changed-file Biome checks pass. [Current handoff](../future-sessions.md),
[paired evidence](assets/p3-cpu-20261027/content-prefix-results.json) and
[validation](assets/p3-cpu-20261027/content-prefix-validation.json) retain scope,
cleanup, native compatibility findings and recovery paths. The candidate is
local only; P3 remains 0.26.101 and production FTS work remains separate.

## FTS feasibility and checkout reconciliation — October 28, 2026 (UTC)

The selected index-only experiment passed on a private 4,096-row Node-created
dataset using pinned Python Lance12. Targeting only `content_idx` with zero
index merging added one delta and eliminated the 3,584-row unindexed portion.
Base data files/fragments, schema, rows/vectors/row IDs, the path BTREE and the
pinned old snapshot were preserved. FTS-only warm median was68.769 →0.806 ms;
this is a synthetic sequential diagnostic, with changed BM25 corpus statistics,
not a production or exact-ranking claim. The later read-only production refresh
observed83,561 unindexed of493,921 rows (16.92%) at version6839. No production
mutation or service action ran. See [the current handoff](../future-sessions.md)
for evidence and the outstanding production admission/interruption boundaries.

Reconciliation merge `91eef19` now includes released0.26.101 while preserving all
38 local-only commits and pending work. Of97 dirty/untracked files,95 remained
byte-identical; README gained release notes and package.json advanced to0.26.101.
There are no staged/unmerged paths, and main is39 ahead / zero behind origin/main.
The backup branch, exact files/index/patches and recovery paths are in the
[receipt](assets/p3-cpu-20261027/0.26.101-reconciliation.json). No stash or push
was used. Tail-latency attribution is next in the user's selected order.

## 0.26.101 delivery complete — October 28, 2026 (UTC)

[0.26.101 is public](https://github.com/reowens/grepmax/releases/tag/v0.26.101)
from reviewed `c5b4766`; the existing
[publication workflow](https://github.com/reowens/grepmax/actions/runs/40645625271)
succeeded. Hosted content and public registry bytes match approved SHA-256
`9ff872d3f72cf85caf91f1706516b86433d3622fb89fdf23ecf8cbd4562c23a1`.
The existing service serves ready/active/open 0.26.101 as PID231823, with
MainPID/cgroup ownership and kernel CPU200%, weight10, nice10 verified.
Configuration/unit hashes and store/cache directory identities were preserved.
No manual rebuild or maintenance ran; the complete 0.26.100 install is retained
for rollback. [Delivery receipt](assets/p3-cpu-20261027/0.26.101-delivery.json),
[runtime receipt](assets/p3-cpu-20261027/0.26.101-handover.json) and
[current handoff](../future-sessions.md) retain the full evidence and paths.
Preflight waited for open admission before any change. No extra review or focused
suite rerun was added; the shared checkout was preserved. FTS catch-up design
remains a separate selected-work candidate.

## Production FTS observation and patch preparation — October 28, 2026 (UTC)

The selected read-only check found 411,577 indexed / 81,609 unindexed rows among
493,186 at pinned version 6669 (16.55% unindexed). The reader closed and its own
lease marker was removed. No models, maintenance or service changes ran. These
counts establish a backlog, not a measured production latency or missing-result
defect. [Observation](assets/p3-cpu-20261027/production-fts-coverage.json).

The selected narrow release is prepared as 0.26.101 at `c5b4766`, starting from
published 0.26.100 in clean branch `work/gmax-arrow-release`. The 327-file archive
differs in only Searcher JS, README and three version files; 322 other payloads
match the published archive. Source/compiled Searcher and both passed test files
match the existing 37-case/paired evidence byte-for-byte, with no suite rerun.
Isolated typechecks/Biome passed. The single requested read-only release review
approved `c5b4766` with no blocking findings; no further review is queued.
[Review](assets/p3-cpu-20261027/arrow-release-review.json),
[candidate/evidence](assets/p3-cpu-20261027/arrow-release-candidate.json)
and [current handoff](../future-sessions.md) retain the full hashes and paths.
This preparation checkpoint preceded the subsequent publication and handover
recorded above. Installed P3 is now 0.26.101.

## Local Arrow materialization follow-up — October 28, 2026 (UTC)

The selected CPU profile attributed most sampled synchronous search work to
spreading Arrow candidate proxies. The local candidate uses Arrow's shallow
`toJSON()` method for vector/FTS rows, with a plain-object copy fallback. Only
that helper and its two callers differ from the installed compiled Searcher.
Paired default median elapsed/CPU were 36.768 → 26.874 ms and
35.413 → 26.815 ms; rerank CPU was 39.482 → 30.497 ms. Every full response and
score matched. Default p95 worsened in the sample, so no tail improvement is
claimed. All 37 focused cases and source/test typechecks passed. See the
[current handoff](../future-sessions.md) for provenance, cleanup and limitations.
The candidate remains local; published/installed P3 is still 0.26.100.

The subsequently selected observation and patch preparation are recorded above.
Maintenance questions remain separate from the CPU improvement; default-p95
attribution remains optional unless selected. The [current handoff](../future-sessions.md)
records the concrete scope, evidence and next action.

## CPU release deployment and profile — October 28, 2026 (UTC)

The selected 0.26.100 installation and service handover are complete. The
[current handover receipt](assets/p3-cpu-20261027/0.26.100-handover.json) supersedes
the older 0.26.99 installed-state observation below. It verifies the actual
daemon's version and systemd ownership, unchanged two-CPU limits, configuration
and store/cache directory identities, graceful predecessor exit and the retained
0.26.99 rollback install. No index rebuild ran.

The selected larger temporary-corpus profile is also complete. A fully indexed
3,072-row fixture measured 44.153 ms median, 53.948 ms p95 and 42.424 ms CPU.
The subsequent attribution and Arrow improvement are recorded above. An initial
incomplete-FTS condition is retained separately to avoid mistaking append fallback
for indexed FTS performance. See [the current handoff](../future-sessions.md) for stage
timings, evidence, synthetic-corpus limitations and the next proposed items.
No production index maintenance, new release, extra review or suite rerun is
needed to finish these two selected actions.

## Installed P3 and main integration — October 27, 2026

The platform host receipt (private record)
owns installed-state evidence. 0.26.99 is installed after all 326 payload files
matched the approved archive; the old daemon shut down through authenticated IPC.
The new ready/active/open daemon matches unit MainPID and cgroup, and its kernel
CPU quota, weight and nice match the unchanged existing service. Configuration,
unit file and store-directory identities were preserved. The temporary owned
marker is removed; no large model or regression suite ran. No sustained-workload
or cooling acceptance is claimed. Platform documentation commit: `dd74628a03`.

Main merge `72e426e` contains the release and all 37 prior local-only commits.
Before integration, 42 dirty/untracked files were snapshotted; 41 stayed identical
and package.json retained dependency edits with only the version advancing.
README reapplication preserved the existing dirty content. No unmerged/staged
paths or development-main push remain. Recovery branch, retained two-file stash,
old installation and receipts are recorded under
`~/.local/state/gmax-handover/20261027T131543Z/`.
The selected release/checkout/runtime tasks are complete. Unrelated pending
dependency/audit changes retain their owners and are not qualified by this work.
Older checkpoints below retain their original dates and scope.

## Publication 0.26.99 complete — October 27, 2026

[0.26.99](https://github.com/reowens/grepmax/releases/tag/v0.26.99) is public from
`a5df790dd55a166ea79c079893a26dd696694c6d`, with approved SHA-256
`6289ed0c50d40bb9fc0215e1472fbf3b9056d3de7c0e4f1b27906fa48cd69ce9`.
The 326-file archive contains `999976c` plus release metadata/README changes.
All 97 focused tests and the single release review pass; native helper pins and
qualified artifacts are unchanged. No extra tests/review were run for publication.

[Original run40507991485](https://github.com/reowens/grepmax/actions/runs/40507991485)
accepted npm publication and matched the rebuild, then timed out on registry404s.
[Recovery40509542174](https://github.com/reowens/grepmax/actions/runs/40509542174)
passed with `verify_only=true`: publication was skipped, public registry bytes
matched the approved archive, and the GitHub release became public. Preserve the
original result; no republishing is needed. Detailed receipt/logs are under
`~/.local/state/gmax-delivery/20261027-0.26.99/`.

Publication itself changed no installed service. The subsequent authorized
installation and main integration are complete in the section above. The release
supports the two named user-config units/default home.
Earlier checkpoints below retain their dated scope.

## Publication 0.26.98 complete — October 27, 2026

[Workflow 40501026004](https://github.com/reowens/grepmax/actions/runs/40501026004)
succeeded: rebuilt archive matched, trusted npm publication succeeded, registry
bytes matched the approved SHA-256 and the [GitHub release](https://github.com/reowens/grepmax/releases/tag/v0.26.98)
is public. Source/tag: `fbdaea7fc98c3ef9abedcd5707a81aac39d7a94d` / `v0.26.98`.
All 84 focused tests passed across six files in one Vitest invocation. One
independent release review approved with no blocking findings; no further review
or test round ran. Existing native qualification was reused through its validator.

The artifact is the same retained candidate documented below. Local receipts
under `~/.local/state/gmax-delivery/20261027-0.26.98/` record the exact
archive hash, source, review, tests and publication result. No installation or runtime operations ran during that earlier publication;
the later0.26.99 handover closes the service-startup defect for its selected scope.
Remote main points to the clean release. Local main subsequently incorporated
it through merge `b98a022`, preserving local commits and dirty work without a
reset or force-push. Publication itself did not install or restart anything.

## Service startup follow-up — October 27, 2026

Branch `work/gmax-service-startup` at `999976c` implements the shared-launcher fix
over released `fbdaea7`, without carrying unfinished main-checkout experiments.
User-installed `gmax.service` / `<prefix>-gmax.service` own default-home startup;
service failure is refused rather than falling back to a detached daemon or
watcher. Read-only requests cannot start normal service. README documents scope.

Source and test types pass. The first invocation passed 96/97 cases and failed
on a new fixture spying on immutable ESM `fs.lstatSync`. The fixture was corrected;
the user explicitly authorized a rerun, which passed **97/97 cases in ten files**
in 5.14 seconds against unchanged `999976c`. The later 0.26.99 release review and publication completed as recorded above;
no installation or runtime change ran. Detailed evidence is in
`~/.local/state/gmax-service-startup/20261027/implementation.json`.

## Recenter — October 27, 2026

The [handoff](../future-sessions.md#next-items-to-select) lists the remaining
choices. Publication is closed. The startup ownership implementation passed all 97 focused tests, was released,
and is now installed and integrated as recorded above. An installed systemd unit
must remain the owner when hooks or CLI/MCP startup encounter no live daemon. The 0.26.98 recycle/restart fix applies to a
daemon already running as the unit's main process and does not close this gap.

Checkout reconciliation is complete at `b98a022`: both `da793ae` and release
`fbdaea7` are parents, and all 36 formerly local-only commits remain ancestors.
The tree differs from prior local main only in three version fields (0.26.98).
All 32 dirty/untracked files, modes and status were verified unchanged after
merging. Local main is 37 ahead / zero behind its tracking ref; no push ran.
Recovery branch `backup/main-before-02698-reconcile-20261027` and the snapshot
under `~/.local/state/gmax-reconciliation/20261027T122359Z/` retain the
before state. These coordination notes were updated after that preservation
check. No tests, models or runtime operations ran for this metadata/history merge.

The candidate at `fbdaea7` was built from `44b16fe` plus the four fixes and version
metadata. Earlier pnpm preparation failed before Vitest; direct runner execution
subsequently passed 84 tests across six files. The single independent review
approved that source, and workflow publication/registry verification succeeded.
Candidate qualification and publication are complete, with their limits recorded
above. No additional test or review round is queued.

The absent `colbert-backend-evaluation.md` and `session-start-hint-trim.md` are
historical references, not runnable task handoffs. Recover evidence before selecting
that work. Resource statistics remains held; model/ranking work remains optional.

<a id="current-direction--document-search-rollout-preparation"></a>

## Session ownership and current direction

This plan coordinates delivery; each linked plan owns its execution and evidence.
A documentation reconciliation does not start the next task or transfer a claim.

| Workstream | Owner and current boundary |
| --- | --- |
| Publication | [0.26.99 is complete](#publication-02699-complete--october-27-2026): exact rebuild, accepted publication and matching public bytes via verify-only recovery. No republish is queued. |
| Local development jobs | [Local workers](gmax-local-workers.md#current-use-and-next-task) owns the commands, accepted P3/Windows typechecks and selected Windows unit file. Windows uses the shorter profile cache. Other task coverage and named Mac pool use remain open. |
| ColBERT GPU/model evaluation | [Backend evaluation](colbert-backend-evaluation.md#recenter--paired-run-completed) and the recovered Pro handoff retain the paired timing, question screen and prepared complete-index comparison. The October 28 read-only registration recovery cleared the older reconnection prerequisite; no complete-index timing or production backend promotion is accepted. No experiment is queued by this reconciliation. |
| Installed P3 | Platform host receipt (private record) records installed0.26.99 and verified service/cgroup limits. Its host plan retains thermal/indexing ownership. |
| Worker enrollment | The host's developer-setup plan owns the current operator sequence. Pool admission and enrollment remain separate from Gmax source integration. |
| Startup text | The restored private [startup-text plan](session-start-hint-trim.md) retains its historical scope. No startup-text change is selected; its old 0.26.96 dependency is historical. |

The [repository execution policy](../../CLAUDE.md#local-checks-and-remote-execution)
and [verification budget](../../AGENTS.md#review-and-verification-budget) apply to
all workstreams. The records below retain dated evidence; they do not queue
another verification round, remote builder, installation or runtime restart.

## Local-worker source integration

[Gmax on the local worker pool](gmax-local-workers.md) owns the developer entry,
named tasks, frozen Gmax inputs and result/artifact handling through existing
local transports. Its [current-use table](gmax-local-workers.md#current-use-and-next-task)
links accepted P3/Windows typechecks and the selected Windows unit file, and
distinguishes unrun task coverage.
Earlier source-only receipts are dated evidence, not blanket passes for later
repairs. This integration adds no release gate; pool and machine
owners keep their scopes.

## Mac GPU baseline step 1: recovery and measurement

The records from this point onward are historical checkpoints. Their pending
steps and installed-state statements retain their original date and scope; the
October 27 publication and ownership sections above define current direction.

**Publication and runtime installation retain their separate owners. No release
or additional verification is queued in this workstream.** Checks run locally under the policy in [CLAUDE.md](../../CLAUDE.md#local-checks-and-remote-execution); Depot and other remote builders require explicit approval for that run. The existing manually invoked release workflow is the sole CI exception.

The following native and package results are dated evidence, not authorization
to repeat checks or start remote jobs. Service/version statements describe those
recorded runs, not fresh readbacks. At that baseline, normal service, MLX and file
indexing were active, and a semantic read
returned results. The qualified one-time recovery finalized the retained receipt
without data or search-index writes, preserving current table version 5600. The
source fix passed 26 native cases in 1 qualification invocation on Darwin.
[Native repair evidence](assets/mac-mlx-baseline-20261023/native-repair.json)
records the build/source/binary hashes, test cases, live result and service state.
Resource history remains held. Production ColBERT MLX and CUDA integration have not started; the separate backend-evaluation plan owns its completed Mac screen.

### Native recovery repair

The installed 0.26.96 helper compares the current head against the old before
fingerprint for repair receipts before reaching historical candidate verification.
The retained orphan receipt was `verified` at version 5410, with both owned tags
still protecting 5410; later ordinary writes advanced the table. Its reference
inventory was incomplete with no selected candidates or reclaimed files.
`lance-maintenance/native/src/orphans.rs:352` requires equal before/after
fingerprints, so comparing the newer head with that old snapshot refused recovery.
The original refusal and protected receipt are retained in
[recovery.json](assets/mac-mlx-baseline-20261023/recovery.json).

The source fix at `lance-maintenance/native/src/engine.rs:1471` routes completed
`copied` or `verified` receipts with a recorded result through the existing
historical before/candidate verification and both owned-tag checks. Incomplete
relocations retain current-head discovery even when they record an intermediate
version. Tag checks, journals, the original cumulative write cap, current-head
protection and reader drain remain enforced. The live recovery used the admitted
`runBoundedMaintenance(..., "recover")` path with an exclusive store lease; no
receipt was edited manually and no protection was bypassed.

`tests/python/test_bounded_native_acceptance.py:998` reproduces the incomplete
inventory, interruption after verification and later ordinary append/delete. The
released helper refuses that fixture; the source fix recovers it while preserving
all edited rows, search results and payload files. Changing either protection tag
still refuses recovery. Existing intermediate relocation interruption cases at
`tests/native/bounded_native_fault_acceptance.py:77` also pass.

The single qualification invocation ran 22 normal cases and 4 fault cases with
zero failures, errors or skips against separate optimized executables. The
128 MiB disposable disk image covered fresh-space loss and remaining-budget
recovery without filling the host filesystem. It was detached and removed.
The temporary native helper exited; the normal daemon owns the running MLX
process. Configuration is unchanged and no P3 action was performed. Exact command,
logs, source and executables remain under
`/Users/Shared/P3-Installer/mac-gmax-recovery-20261023/`.

### Matching permanent native artifacts prepared

[Artifact preparation evidence](assets/mac-mlx-baseline-20261023/native-artifacts.json)
records both platforms, exact source/binary hashes, acceptance case names,
commands and preserved-cache custody. The Linux qualification ran once in an
isolated native x86_64 Depot builder on Ubuntu 24.04 with Rust 1.99.1 and pinned
pylance 12.0.0, PyArrow 25.0.1 and NumPy 2.5.3. Its 128 MiB tmpfs confined the
space-loss cases. All 22 normal and 4 fault cases passed with zero skips or
failures, including refusal by the released helper and recovery by the patch.
The existing Darwin proofs and exact binary were reused without another test run.

Both artifacts have the same native source digest and pass the existing gates in
`scripts/assemble-bounded-runtime.cjs:17` and
`scripts/prepare-bounded-runtime.cjs:20`. Compiler/dependency notices include the
actual Rust 1.99.1 attribution. The refreshed source-build cache is
`lance-maintenance/artifacts/`; a separately prepared runtime copy is retained at
`/Users/Shared/P3-Installer/gmax-native-linux-20261023/prepared-runtime/`. The stale
source cache is preserved byte-for-byte under the linked receipt's custody path.
The installed runtime's files are unchanged and Mac 0.26.96 remains ready/active.

The [successful native build](https://depot.dev/orgs/s0rjb3r4ql/projects/qkhvfs3900/builds/xhrhsp9x9l)
uses only the native crate, fixture and license inputs. Before-test ABI/setup
corrections and their attempt counts are retained in the receipt. No qualification
was retried. P3 preflight was read-only; no tools, settings or services changed on
P3. These results qualify the Linux native helper in the builder and do not claim
physical P3 acceptance.

**Publication is recorded below.** The retained 0.26.97 package contains the qualified
native pair. The [publication receipt](#publication-02697) owns its disposition;
there is no queued verification or installation step here. The separate
backend evaluation workstream (its referenced plan is absent here) owns subsequent experiments;
its source preparation and Mac screen are not a production backend change.
CUDA and resource-history work remain unstarted or held as recorded above.

### Release package candidate 0.26.97

Candidate 0.26.97 is built from committed source `44b16fe6a7`. Source/test
TypeScript compilation and runtime assembly passed. The retained tarball contains
324 files (121,951,702 compressed bytes); all 655 tracked source files still match
the frozen archive after the build. Its SHA-256 is
`451383eb48b1405b2f4deb5e4be3feda1bb5c0cf3e60dbc36db3b892041caf80`.
[Release package evidence](assets/mac-mlx-baseline-20261023/release-package.json)
records commands, stage results, payload diff, hashes and cleanup.

**Linux package acceptance passed.** The single qualification invocation ran on
an isolated Ubuntu 24.04 x86_64 Depot builder for 127.616 seconds, exit 0. It
passed consumer dependency audit (zero vulnerabilities), process ownership,
document contract/import boundaries, native daemon and standalone watcher edits,
atomic saves, injected-gap convergence, policy re-inclusion/retirement, native
SDK/Session/compaction containment, prune and bounded maintenance consumers.
The three bounded cases preserved identical complete-row digests for 448 rows:
copy with Node readers, interrupted-before-copy recovery and incremental repair
with Node readers. The reader cases completed 81 and 569 reads, respectively.

The [successful package qualification](https://depot.dev/orgs/s0rjb3r4ql/projects/qkhvfs3900/builds/gnll0kdq3f)
used Node 26.12.1/npm 11.20.0, Python 3.13.17 and uv 0.13.5. An earlier builder
startup failed because Node lacked `libatomic.so.1`; its driver and tests never
started. Adding `libatomic1` and checking tool startup fixed the disposable image.
There were two builder starts, one test invocation and no test retry. Candidate
bytes and all seven frozen fixture/assertion scripts remained unchanged.

The previous Mac attempt remains recorded as failed: the fixture's private home
lacks reservations for 28 live host MCP processes, so strict catchup admission
refused. Those sessions and the guard were left intact. Linux passing does not
qualify macOS FSEvents. Both native artifact suites already passed independently
on their platforms; they were not repeated in this assignment.

Payload comparison against published 0.26.96 found no added/removed files and no
compiled JavaScript changes. The differences are the qualified native pair,
maintenance manifest/acceptance/notices, version metadata and committed README/
skill documentation. Uncommitted shared-checkout work is excluded. npm accepted publication of the retained archive, and `v0.26.97` is pushed at
its frozen source commit. No runtime installation or daemon handover ran during publication; subsequent P3 runtime work is recorded in the platform host plan.

The exact accepted archive, result, consumer log, npm audit and consumer lock are
retained under `/Users/Shared/P3-Installer/gmax-release-package-20261023/`.
The private adapter supplied that archive to real `npm pack` and verified its
returned hash. Builder success alone was not used as the verdict: exported
`result.json` has status 0 and `qualificationPassed: true`, and
`accepted-input.json` records the expected archive hash. Fixture stores/homes
were disposable and original cleanup paths completed; no local service, model,
credential or P3 setting changed.

**Added verification is withdrawn.** The user assigned the release to another
session and declined the added verification rounds. The attempted full remote
release check did not reach tests: Depot build `lq0xk85hhp` is `canceled` after
167 seconds, during source upload. No jobs were active in the recorded project
listing. [Disablement receipt](assets/mac-mlx-baseline-20261023/depot-disabled.json)
records the observed state and scope.

Gmax has no `depot.json` or dedicated Depot project in this checkout. The commands
used shared project `qkhvfs3900`, named `beyond`; its organization-wide settings
and credentials are unchanged. `.claude/settings.json` now denies Depot CLI
commands for this repository, and `AGENTS.md` points every agent to the explicit
local-only policy in `CLAUDE.md`. The shared project is not claimed to be disabled
for other repositories. No browser setting was changed.

Remote contexts and commands in the retained evidence directory are historical
only. `REMOTE-EXECUTION-DISABLED.txt` marks them as non-executable instructions.
No further checks or remote retry is queued here. The existing manual
release workflow remains unchanged; publication disposition is recorded below.

### Publication 0.26.97

[The publication receipt](assets/mac-mlx-baseline-20261023/publication-0.26.97.json) records npm acceptance of the exact retained archive, the pushed frozen-source tag and the [live GitHub release](https://github.com/reowens/grepmax/releases/tag/v0.26.97) with archive, source receipt and checksum assets. The user explicitly selected 0.26.97 and instructed publication without additional verification in this conversation. No further tests, audits, compilation or consumer qualification ran, and lifecycle scripts were disabled for publication. The remaining full local release qualification and macOS FSEvents package acceptance are not represented as passed. npm announced asynchronous processing and returned E404 at the recorded registry read; this is a dated readback, not a new registry check or proof of continuing propagation. The platform the host's session plan owns subsequent runtime installation and current bounded indexing status; this publication receipt retains its original no-install boundary.

### Measured embedding stages

[acceptance.json](assets/mac-mlx-baseline-20261023/acceptance.json) records the
single invocation, inputs, source hashes and all timings. It ran installed
0.26.96 code with a private observer around the packaged MLX server and model
calls. The model itself and all inference algorithms were unchanged. The MLX
server reported `Device(gpu, 0)`, available Metal, evaluated real embeddings and
about 91 MiB active Metal memory. Every dense batch used MLX; CPU fallback count
was zero. ColBERT's installed `executionProviders: ["cpu"]` session performed the
second neural stage (`src/lib/workers/embeddings/colbert.ts:48`).

| Stage | Measured result |
| --- | --- |
| MLX process/model startup | 6.10 s |
| ColBERT first load | 128 ms |
| Granite MLX, 16-text warm batch, including loopback HTTP | 57-71 ms |
| ColBERT CPU, same warm batch, including its preparation and output processing | 167-177 ms |
| ColBERT CPU inference within those warm batches | 163-171 ms |
| Real 3,822-byte source file, 8 vectors | Granite 38 ms; ColBERT 224 ms |

ColBERT is the larger measured embedding stage. These are 3 warm batches of 16
source substrings up to 600 characters plus 1 real source-file run, not a
production corpus benchmark or a quality comparison. End-to-end timers include
additional pressure admission checks inserted by the private harness; stage
timers exclude those checks. Do not attribute the remaining time to parsing or
storage, or derive production throughput from these end-to-end totals. No
VectorDB was instantiated and no index insert/delete was called by the profiler.

The profiling assignment materialized the managed MLX Python environment with
`uv` offline and retained it. Its temporary profiling process stopped and its
configuration/registry preservation checks passed; normal MLX is now owned by the
restored daemon described above. Private profiling command/output and observers
remain in `/Users/Shared/P3-Installer/mac-gmax-baseline-20261023/`. That earlier
profiling assignment used 1 test invocation without a retry, separately from the
native repair qualification. Current P3 workspace and commissioning status belong
to the host's session plan, section `Gmax thermal containment, 2026-10-23`. The earlier P3 qualification below is dated evidence.

## Necessity audit — October 21, 2026

**User instruction:** audit all remaining repo work for absolute necessity and stop
adding work without a demonstrated reason. The current queue below supersedes
older milestone ordering and proposals. This is an audit, not authorization to
implement an additional feature or run another experiment.

**Document search is delivered.** Gmax searches indexed Markdown documents in
registered projects through `gmax mcp --existing-index-only`. The implementation
selects the caller's project; it is not specific to this repository. It returns
source paths/lines and indexed digests, with explicit cold/busy/unavailable states.
Project ignores determine which files enter the index. An ignored file is not a
missing document-search feature. README.md and DOCUMENT-SEARCH.md describe the
supported interface; native/packaged fixtures use arbitrary temporary projects.
The connection lifecycle defect is fixed and delivered in 0.26.92. The later
three-file pilot was an owner-chosen sample, not a general feature completion gate.

**Withdrawn:** changing this repo's ignore rules, adding
`scripts/search-documents.cjs`, requiring 3/3 pilot coverage, selecting an external
consumer, and making Linux wait for that exercise. No such helper or ignore change
was implemented. Those proposals lacked a demonstrated user need.

### Current remaining necessities

| Item | Evidence and necessity | Disposition |
| --- | --- | --- |
| Daemon startup can stop another Gmax instance's processes | In 0.26.92, `ProcessManager.killStaleProcesses` finds all same-name daemons/workers, but checks this home's heartbeat/socket and never establishes each target's ownership. With no local daemon, a healthy other-home daemon can be called stale; workers are signalled unconditionally. A prior test incident is recorded in this plan. Exact installed-module simulation reproduces both cases with fake PIDs and zero real signals. This can interrupt indexing or another session. | **Delivered in reviewed 0.26.93 / 56c7806.** Public npm bytes, signed provenance, GitHub release, both installations and live handover are accepted. |
| CPU/memory/disk history | Explicit user request, implemented in an isolated candidate; source approval exists but the original +41.935 ms p95 regression and control-precision problem remain unresolved. It is absent from the installed release. | **On hold by user direction.** Preserve source-approved `0d5282c` and inconclusive diagnostic; original regression stays open. No further investigation, integration or release selected. |
| Linux P3 setup | Explicit user-requested deployment/design work. CPU installation/baseline is useful for that deployment, not required to complete the Mac product. | **CPU installation and bounded acceptance complete October 23.** Existing user installation 0.26.96 matches all 324 published files and passes search, document search, FTS, MCP and indexed file-change checks. Normal account is Small/CPU/one worker with models ready; no production project added and no test process retained. GPU/CUDA remains optional; resource statistics stays on hold. |

The delivered ownership repair verifies the target instance/home and process
start identity before signalling. Unknown ownership refuses. Its regressions cover
foreign daemons and standalone watchers, recycled PIDs and cooperative same-home
handover. The earlier audit used simulated processes; accepted release and live
handover evidence is recorded below.

### MCP context packing — delivered in 0.26.94

The selected fix is delivered. When a function body exceeds the MCP
`build_context` size budget, the tool skips it and tries later candidates. It
reuses the CLI's existing `packByBudget` helper, keeps relevance order and
file/line references, and counts entry points, separators and the footer toward
the existing approximate token limit. An oversized body is never forced in.
Existing MCP sessions need a normal restart to load the updated server code.
This does not select the broader shared context composer or model/ranking work.
Resource statistics and its performance investigation remain on hold.

**Reviewed product source/tag:**
`58faaace8ded9e34136839cc904d155f0c63e9d4` / `v0.26.94`.
Implementation is preserved in `.claude/worktrees/mcp-context-packing-20261022`.
Three regressions fail against released source and pass with the fix. Four added
registered-tool cases cover oversized-first omission, fitting-result order and
labels, oversized entry-point labels, footer reserve and no forced body.

Validation passed: 2,461 source tests in 237 files, source/test types, build and
security audits. Independent parent-model review approved the exact source and
passed 101 tests in six files. Four compiled archive cases pass; installed
0.26.93 reproduces the original omission. The exact consumer audit, ownership,
document bridge, daemon/standalone watchers, native Session/containment, locked
prune and bounded cleanup checks pass. Biome passes with pre-existing warnings.
The initial Python suite ran 50 tests with 13 optional-runtime skips.

The 324-file archive changes only `dist/commands/mcp.js` and the three version
manifests; native payloads and the other 320 files match 0.26.93.
Archive SHA256:
`1e8c7ebb903971f463d57b68f4262f7a749697c8f91b54839d8b794d46abff8e`.
Source/archive receipts, registry/provenance, installation, plugin/native and
recovery proofs are in
`/private/tmp/gmax-mcp-context-release-0.26.94-20261022`.
Product review: `/private/tmp/gmax-mcp-context-packing-review-v1-20261022.md`.

**CI failure and recovery:** the original
[publication run](https://github.com/reowens/grepmax/actions/runs/39732926638)
rebuilt identical content and accepted npm publication at 06:18:12 UTC. Registry
verification received 404s, then failed at 06:23:52 UTC on an unhandled metadata
read timeout before the 480-second deadline. The product build and tests passed;
this failure did not require another npm publication.

Reviewed workflow fix
`a8b3617d36c049ac75f7fdcd2ece99ccefab639e` retries transient HTTP/network reads
within the same deadline and caps request waits/backoff by remaining time. Wrong
version, URL or bytes, malformed metadata and nontransient HTTP errors still
fail. Nine source tests, 18 independent offline scenarios, actionlint, embedded
Python syntax and diff checks pass. The full Python suite now runs 59 tests with
13 optional-runtime skips. Product source, tag and archive are unchanged.
Workflow review: `/private/tmp/gmax-registry-timeout-review-v1-20261022.md`.

The public registry archive matches SHA256, SHA512 and size; npm latest is
0.26.94. Sigstore verifies the exact artifact against the original publisher
`58faaac`, run `39732926638`, and GitHub workflow/main identity.
[Verification-only recovery](https://github.com/reowens/grepmax/actions/runs/39734613010)
**passes with the sole npm publication step skipped**. It rebuilds/compares the
same artifact, verifies registry bytes and publishes the
[GitHub release](https://github.com/reowens/grepmax/releases/tag/v0.26.94).
The original red run is historical; no duplicate publication occurred.

**Installed acceptance:** all three existing prefixes (Homebrew Node 26.12.0,
NVM Node 22.23.1 and 22.23.4) verify all 324 package files. The last was a stale
0.26.92 install, now reconciled. Native checks pass in all three runtimes without
loading a model. Both existing plugin scopes verify 15 files; other plugin
records are unchanged. Cooperative 0.26.93 → 0.26.94 handover completed with a
ready/active/open daemon, PID 35010, and configured worker count 2. PID/readiness
is dated acceptance evidence.

Gmax configuration, store identity, safety markers and 26 unrelated root files
are preserved. Two Claude settings hashes changed after the initial snapshot;
their 06:14:03 UTC mtime precedes local installation/plugin updates. They were
left untouched and recorded in `settings-proof.json`. Do not claim all client
settings matched that earlier snapshot or restore unrelated changes.

Delivery and CI recovery are closed. No manual MFA, repeat publication,
installation, handover or model experiment remains. Resource statistics is
absent from this release and stays on hold.

### Reduced resource sampler — October 22, on hold

**Latest user direction: put this work on hold.** Preserve the isolated prototype
and all source/review/measurement evidence. Do not resume performance testing,
integration or release without new direction. The unresolved regression remains
recorded; it does not block the separately requested Linux deployment.

The user agreed to owning a small recorder that reuses built-in counters and the
reviewed bounded writer. Telegraf remains an optional independent development
reference, not a bundled dependency. Node processes use built-in CPU/memory
counters; the already-owned Python backend uses its existing resource adapter.

Work is isolated in `.claude/worktrees/resource-sampling-20261022`, branched from
retained `479eb23`. The old source, frozen unreleased0.26.91 archive, failed
+41.935ms p95 result and failed controls remain unchanged. This is a reduced
prototype, not integrated into installed0.26.94; product integration and full
release qualification must not be inferred from isolated results.

Remove request/task UUIDs, AsyncLocalStorage context, per-result CPU snapshots,
operation histograms/details and per-operation project HMAC work. Keep explicit
60-second process sampling, finite five-second capture, cached workload state,
owned-backend counters, lifecycle events and the reviewed storage/capture fences.
Disk inventory remains a separate bounded activity; it must not run per request
or be represented as an instantaneous/complete capture-end measurement. No new
monitoring dependency, model load, production scan, setting change, service
handover or publication is selected by this prototype step.

Check the real worker message path with a model-free mocked worker, retain the
capture/epoch/ownership/storage regressions, then make a bounded model-free
measurement. Compare same-treatment controls before interpreting off/on latency.
Short or noisy measurements are diagnostic only; they cannot waive the existing
3% latency/CPU/retention qualification or retroactively explain the old42ms result.
Use an independent parent-model reviewer for the exact final source under the
standing owner-plus-independent-review requirement.

**Prototype checkpoint:** exact commit
`12cc7be7e48122ab312854b29244dae7d4b87608` removes the request-side collection
paths. Focused validation passes162JavaScript tests in16files,3Python counter
tests, source/test typechecks and build. Six optional MLX server tests skip
without their runtime; no backend/model execution is claimed. The real
process-child handler fixture verifies100task replies produce no CPU samples or
resource payloads between timer ticks; off cancels periodic reports. The CLI
marks operation tracking and standalone parent CPU as not collected.

Historical disposable off/on/capture smokes passed before12cc7be, with zero
models and unchanged settings/source during that run. Their hashes do not bind
12cc7be or the corrected candidate; they are not exact-source acceptance. Evidence is
`/var/folders/n2/c5kbh3vj7_s4t9_q0xc42z0m0000gn/T/gmax-sampling-measure-YUQ8m9`.
These five-second cases do not cover baseline minute cadence or qualify overhead.
**Round1 requested changes** for12cc7be: retained CLI/MCP pools stopped
refreshing preferences and saving periodic worker samples, and the diagnostic
could write the installed service's shared safety latch. Report:
`/private/tmp/gmax-resource-sampling-review-v1-20261022.md`.

**Corrected candidate:** `0d5282cfed7cca1c2bf11100dc28805376304f22` adds
minute-throttled preference refresh at existing request/report boundaries and
worker-only emission/flush, including packets arriving during an earlier flush.
Off/on revokes the grant and resets the CPU baseline; direct-parent counters stay
uncollected. The fixture isolates HOME before product imports, so latch/ledger
writes stay private, while read-only primary containment checks and the selected
real host-pressure probes remain active. No production safety override was added.
168JavaScript tests in17files,3Python tests, source/test typechecks, build, script
syntax and diff checks pass. New regressions cover retained CLI/MCP pools,
intermediate memory spikes, stale grants/disabled-gap counters, delayed flushes,
private critical-latch/ledger writes and primary quarantine refusal. Parent-model
round2 **approved exact source0d5282c**, independently passing142JavaScript tests,
3Python tests and an async/write-failure fixture. Report:
`/private/tmp/gmax-resource-sampling-review-v2-20261022.md`. Performance, package,
release and installed-release integration are explicitly outside that approval.

The committed explicit measurement helper runs one off/off control pair, one
off/on pair (70seconds per arm, retaining actual minute collection), then a
30second off/capture pair. It retains raw cycle/stage wall times and sampling
spans in at most1MiB per case, with a10minute global/95second case bound. It
uses one owned synthetic worker, disposable Lance stores, the unchanged
critical-only policy and guarded child handles; no process-group sweep or model
starts. Every result remains diagnosticOnly/qualified:false: this is one control
pair, parent/worker self CPU excludes probe-child CPU, and no full release
acceptance or cause for the original regression can be inferred.

**Completed after review, exact0d5282c / Node22.23.1:** all three smoke cases
and all six measurement cases finished within their deadlines. Source/controller
hashes and protected settings match before/after; private fixture homes were
removed. Zero models, one owned synthetic worker per case, zero dropped records,
zero collection errors and zero queued bytes at completion. The on case includes
one actual measured-phase minute event; capture includes five measured-phase
five-second events and completes back to off. Neither terminal drain nor the
capture's initial pre-measurement sample is counted as a timer event.

| Case | p95 wall latency (ms) | Parent + worker CPU (% of one core) | Peak sampled parent RSS (MiB) |
| --- | ---: | ---: | ---: |
| Off control A,70s | 50.128 | 14.124 | 357.516 |
| Off control B,70s | 70.536 | 14.585 | 357.719 |
| Off treatment,70s | 68.523 | 14.437 | 357.141 |
| On treatment,70s | 43.579 | 13.749 | 357.422 |
| Off capture control,30s | 49.670 | 13.497 | 357.641 |
| Temporary capture,30s | 75.737 | 13.941 | 359.469 |

**Disposition: functional diagnostic completed; overhead is inconclusive.**
Off/off p95 varies+40.712%, failing both3% resolution and10% raw-pair precision.
On being faster is not evidence of an improvement. Capture's observed CPU change
is+0.444 percentage points of one core, but one noisy pair cannot establish its
incremental cost. RSS is parent-only sampled resident memory, not unique physical
memory or retained collector overhead; CPU excludes probe children. No full
idle/model/disk/retention/package qualification ran. Do not clear either the
original+41.935ms regression or the performance gate.

Raw-stage inspection locates part of the off/off variation inside the worker RPC
wall spans: processFile p95 is23.660→35.410ms and encodeQuery19.693→29.422ms.
Native query p95 is3.097→5.640ms. These composite spans do not distinguish host
probes, scheduling, IPC or worker work; they are observations, not cause attribution.
Do not rerun the same comparison and hope for a pass. If this work is resumed, reproducible collection-off controls are a prerequisite
before any overhead claim or release work. This is not an active next step.

Smoke evidence:
`/var/folders/n2/c5kbh3vj7_s4t9_q0xc42z0m0000gn/T/gmax-sampling-measure-EsB8OP`.
Measurement evidence (raw cases, summary, closure and owner binding proof):
`/var/folders/n2/c5kbh3vj7_s4t9_q0xc42z0m0000gn/T/gmax-sampling-measure-3l1wRI`.
The isolated source remains clean at0d5282c; the installed release is unchanged by this prototype and the
sampler is not shipped.

### Process-ownership repair — ready plan

**Requested now:** plan the necessary repair. This records the implementation and
acceptance contract; no product code, process, model, setting or index changes are
performed in this planning turn. Work is limited to daemon startup/handover and
its process-termination decisions.

**User-visible outcome:** starting or upgrading Gmax cannot stop a different Gmax
instance's daemon or workers. A normal same-home upgrade still shuts down the old
daemon through its socket and waits for it to finish. An unresponsive or
unidentifiable existing process produces an actionable refusal, not a guessed kill.

**Chosen minimal design: remove unsafe automatic termination rather than build a
new process registry.** A process title, a PID file, a stale heartbeat or the absence
of this home's socket is insufficient permission to signal another process.
Home-specific IPC remains the supported way to ask an existing daemon to stop.
Unidentified abandoned processes may remain running; this is an explicit recovery
limit, not permission to broaden the scan. Existing owned-child teardown remains.

1. **Freeze the failure and isolate the change.** Create an implementation checkout
   from released v0.26.92, without copying the root's unrelated dirty files. Turn
   the audit's two exact cases into regressions: another-home daemon plus worker,
   and a worker with no local daemon. They must fail against the old termination
   decisions. All OS discovery/signals/spawn calls are injected or denied by the
   harness; real tests cannot enumerate or signal the host's Gmax processes.
2. **Remove the global startup sweep.** In
   `src/lib/daemon/process-manager.ts`, remove the all-system startup path that
   calls `killProcess` for every `gmax-daemon`/`gmax-worker`. Remove its invocation
   from `Daemon.start()` in `src/lib/daemon/daemon.ts`. Startup relies on this
   home's existing socket/lock arbitration. A healthy same-home peer is reused or
   blocks the new start; a foreign same-name process is irrelevant. Keep the
   separate periodic cleanup limited to this daemon's actual children and preserve
   its two-observation protection. Do not replace the deleted sweep with cwd,
   command-line, environment or name-based ownership guesses.
3. **Close the adjacent startup/handover holes.** In
   `src/commands/watch.ts` and `src/lib/utils/daemon-restart.ts`, keep socket-based
   shutdown but remove the blind raw-PID SIGTERM fallback. A failed shutdown request
   returns an error and starts no replacement. Version-mismatch `watch --daemon -b`
   currently starts anyway after a 20-second drain wait; replace that with the
   existing bounded restart discipline (90-second exit wait), then refuse if the
   old daemon has not exited. Recheck the same-home socket before spawning so a
   concurrently started successor is adopted. PID reuse must never authorize a
   signal. `Daemon.start()` also currently kills PIDs from the standalone-watcher
   registry: a registry entry alone is insufficient. If an existing watcher cannot
   be stopped through an already-owned handle/cooperative interface, refuse before
   opening shared indexing resources and identify the watcher that needs an
   explicit stop. Do not silently absorb it or delete its registry entry.
4. **Verify the whole termination boundary with a small matrix.** Update existing
   `tests/process-manager-draining.test.ts`, `tests/daemon-restart.test.ts`,
   `tests/daemon-lifecycle.test.ts` and affected startup/host-safety fixtures;
   add focused ownership cases where the existing seams do not cover them.

   | Case | Required result |
   | --- | --- |
   | Other-home daemon/workers exist; this home is empty | Startup makes zero termination requests to them; it does not exit just because they exist. |
   | Worker belongs to a standalone watcher or unknown parent | Startup leaves it alone; registry-only takeover refuses safely. |
   | Healthy/busy same-home daemon exists | Reuse or refuse duplicate startup; no signal fallback. |
   | Same-home version upgrade drains successfully | Request shutdown on this home's socket, wait for actual exit, then start/adopt one successor. |
   | Shutdown fails, times out, or old daemon keeps draining | Explicit failure; no SIGTERM/SIGKILL and no replacement start. |
   | PID is recycled, metadata is missing/corrupt, or probes fail | Never signal from that evidence; report refusal where it blocks takeover. |
   | A successor appears while the caller waits | Adopt the ready same-home successor; do not race another startup. |
   | This daemon has an untracked direct-child worker | Existing owned-child cleanup still works; unrelated/tracked children are excluded. |
   | Quarantine/read-only startup | Preserve the existing refusal/read-only policy; no hidden process cleanup. |

   The fixture must deny real process discovery and every nonzero host signal by
   default, not merely use a temporary HOME. The packaged regression runs the exact
   candidate with synthetic discovery/liveness, records termination requests and
   verifies zero foreign targets. No model/backend/native index is needed for this
   process-control acceptance. Do not execute the old unsafe startup on the host.
5. **Review, qualify and deliver the one fix.** Run the focused regressions first,
   then both typechecks and applicable existing release checks on the immutable
   candidate. Independent review of that exact candidate uses the parent model
   with inherited options when delegation is authorized. Freeze one archive,
   verify its changed-path packaged regressions, publish through the existing local
   process, verify registry bytes, update both existing prefixes/Claude scopes and
   perform one normal home-specific handover. Final live check is version/readiness
   and preserved settings, not a new soak, model comparison or performance study.

**Files expected to change:** process-manager.ts, daemon.ts, watch.ts,
daemon-restart.ts and their focused tests; daemon-client.ts only if the existing
exit-wait/socket helpers need a small contract adjustment. Keep generic process
utilities used by unrelated owned-model/helper lifecycles unchanged. Update the
process-ownership limitation and release metadata after acceptance. No new
ownership database, service, user command, document helper or unrelated feature.

**Done:** the original two failures fail before/pass after, the matrix passes,
normal same-home upgrades still work, the exact reviewed archive is installed and
serving, and the repair no longer signals pre-existing processes based only on a
name, registry PID or local liveness failure. If safe ownership is unavailable,
refusal is the intended behavior. Record that changed recovery behavior plainly.

### Repair implementation checkpoint — October 22 UTC

The user selected **“do it”** for implementation, independent review, qualification,
publication, installation and a normal same-home handover. The isolated checkout
`.claude/worktrees/process-ownership-20261022` starts from released v0.26.92 and
contains none of the root's unrelated edits.

Current candidate: **56c7806a6166766f4ba31e10616431f8234a68ae**, version **0.26.93**.
Global startup termination and raw-PID restart fallback are removed. A same-home
upgrade requests socket shutdown and waits for actual exit. Unknown owners and
registry-only watcher takeover refuse. Cleanup changes shared control files only
after the instance acquired and validated the home lock; its own partial resources
are still released. Daemon markers are rechecked under the lock. Watcher evidence
is rechecked after startup waits, immediately before storage construction and after
maintenance recovery before writer admission. Read-only policy, definitely dead
entries and owned-child cleanup retain their intended behavior.

The early startup check was wrongly treated as valid after later asynchronous
waits. Independent parent-model review exposed the missing lifecycle boundaries:

| Rejected source | Blocker | Correction |
| --- | --- | --- |
| e3128ec | Refusal followed by CLI shutdown deleted predecessor controls. | ec09033 scoped cleanup to acquired ownership and revoked it on lock compromise. Four full refusal/cleanup regressions distinguish the fix. |
| ec09033 | A drain marker appearing during lock acquisition bypassed the initial check. | 0259162 revalidated daemon evidence under the acquired lock before granting cleanup/publication. Three late-marker regressions distinguish the fix. |
| 0259162 | A watcher appearing during lock acquisition or socket listening bypassed the initial registry check. | 56c7806 revalidates at storage/writer admission. Six lock/socket arrival regressions fail before/pass after; recovery, read-only and dead-entry cases are covered. |

All three earlier archives are rejected, even though their narrower consumer gates
passed. Do not publish them. Their private directories are
`/private/tmp/gmax-process-release-0.26.93-20261022` and the corresponding `-v2-` and
`-v3-` directories. Review reports are
`/private/tmp/gmax-process-ownership-review-v1-20261022.md` through `v3`.
The current fourth review uses **codex / gpt-6.1-sol / high / default**, with no
nested agents. Report: `/private/tmp/gmax-process-ownership-review-v4-20261022.md`.

**Checks:** 97 focused tests in seven files pass. Both typechecks, build and format
pass (three pre-existing warnings and two infos). Original startup/restart failures
also fail against released source. The built-package VM checks full failed-start
cleanup, late daemon markers and late watcher entries; it rejects the previous
archives and passes the corrected build. Its filesystem, lock, socket and process
dependencies are injected; no real targets, discovery, signals, models or stores
are used. The full suite passes: **2,457 tests in 237 files**. Exact archive qualification passes: consumer dependency audit, ownership VM, document interface, daemon/standalone watcher recovery, native Session/containment, locked prune and bounded cleanup.

No dependencies changed. JS audit reports zero affected packages; Python audits
cover 69/15/58 packages with zero affected; 50 stdlib Python tests pass with 13
capability skips. Native payloads are carried from the accepted installed package
with source/checksum checks. Previous archives changed only the six affected
compiled modules, README and three version files; the new archive must confirm the
same boundary.

**Source approved:** round4 independently passed 97 focused tests and 16 injected
proof cases; all six negative controls rejected 0259162. Exact reviewed HEAD stayed
clean. The final archive is
`/private/tmp/gmax-process-release-0.26.93-v4-20261022/grepmax-0.26.93.tgz`,
324 files, 129,265,877 bytes, SHA256
**f1d119dba343ff4ace1f8c5875640243aa91465914816f1c1843e8c8a9e58088**.
Ten packaged files differ from 0.26.92; all other 314, including native assets, match.
Main and tag `v0.26.93` are pushed at the reviewed source.

**Local repair delivered.** Both existing prefixes were installed from that exact
qualified archive with lifecycle scripts disabled. All 324 package files match in
each prefix. Native LMDB, numkong, ONNX import, filesystem event and Lance checks
pass on Node22.23.1 and Node26.12.0; no model was loaded by those checks. The exact
installed ownership VM passes in both runtimes. Both existing Claude scopes
(user and project `~`) contain the archive's 15 plugin files, preserving
scope paths, the existing marketplace source and all other plugin records.

The normal version handover requested shutdown through the home socket, observed
old **PID19843 exit**, then started **PID71965 / 0.26.93**, ready in0.6seconds with
two worker threads. The independent final IPC check reports ready, active, operations
open, resource generation1 and no pending rebuild. All nine non-registry settings
files and all 26 unrelated root files remain byte-identical; only the expected
Gmax plugin records changed. Small/GPU, critical-only policy and store/index
identity are preserved. Optional Gemma port18100 remains stopped. These PID/readiness
statements are dated acceptance evidence, not a permanent liveness assertion.

Private acceptance records: `installation-proof.json`, `installed-live.json`,
`plugin-proof.json`, `native-nvm.json`, `native-homebrew.json` and `handover.log` in
the final archive directory above.

**Public delivery is complete.** GitHub trusted publication of the exact v4 archive
succeeded in run `39717358032` using publisher source `911a267`. npm latest is
0.26.93. A full registry download matches the approved raw SHA256 and integrity;
Sigstore verification passes for its package subject, GitHub issuer, workflow,
main ref, publisher commit and run. The signed publisher commit contains the
unchanged reviewed product source. The [GitHub release](https://github.com/reowens/grepmax/releases/tag/v0.26.93)
is public. Existing local installations already contain those exact qualified bytes.

The two earlier manual web-MFA attempts each expired after about six minutes.
The user canceled that replacement path and reaffirmed trusted publishing.
**The manual-publication replacement is withdrawn. Do not restart its MFA flow.**

### Trusted-publication repair — October 22 UTC

The original Release run38037539347 completed its `publish-npm` job successfully on
October10 using `release.yml` with `id-token: write`. Commit `eb1f433` moved that
workflow out of `.github/workflows/`, and repository Actions disablement stopped
the working trusted-publisher path. The repeated manual requests were not a suitable
replacement. Latest user steering selects repair of publication, not broad CI work.

Isolated candidate **4331ed5d2cc8e2e67d26310b62662e2d2f5cf3c6** adds only an explicit
`workflow_dispatch` release publisher at the existing trusted workflow identity.
There are no push/PR triggers. All six legacy YAML files remain inactive and unchanged.
The job validates reviewed source/tag/receipt and archive hash, uses accepted native
payloads, builds on the hosted runner for truthful npm provenance, and requires the
resulting archive to match the approved bytes exactly before trusted publication.
It verifies registry bytes before publishing the prepared GitHub release. Step names,
registry progress and the run summary provide visible feedback. No credentials or
npm trusted-publisher settings change. Routine checks and native qualification are
not rerun in GitHub.

Actionlint1.7.12 passes; 15 focused gate checks (10 negative cases) and five hook tests
pass. Executing the exact build step locally from the clean publication checkout
reproduces SHA256 **f1d119dba343ff4ace1f8c5875640243aa91465914816f1c1843e8c8a9e58088**.
Parent-model review approved publisher `4331ed5` and diagnostic update `86217c6`.
The reports are `/private/tmp/gmax-trusted-publication-review-v1-20261022.md` and
`/private/tmp/gmax-trusted-publication-review-v2-20261022.md`. Actions is enabled
for the single manually dispatched publisher. The draft release holds the reviewed
archive and sanitized source/hash receipts.

Hosted runs [39715686389](https://github.com/reowens/grepmax/actions/runs/39715686389)
and [39716730756](https://github.com/reowens/grepmax/actions/runs/39716730756)
passed setup and source/archive validation, then failed compressed archive equality
before npm publication. Both produced SHA256
`2b77f2c41c709c108c9b2e79d63405050dc2d93476959828b925b5eaab9f0263`.
The diagnostic run found no differences in the 324 regular entries' names, types,
permissions, owners, timestamps or content hashes; entry order also matched.
A fresh Mac compilation matches every approved compiled module.

Approved publisher `911a267` streams both complete uncompressed tar archives through
SHA256. Only matching tar digests allow it to retain the approved gzip bytes. The
final compressed archive must still match the qualified raw SHA256. Hosted run
[39717358032](https://github.com/reowens/grepmax/actions/runs/39717358032) passed:
its complete tar SHA256 is
`d5c922d7d184cc15bc35674d5737c464729703318c6d73ea7231c05b67ec2f1f`, matching the
approved archive. Trusted npm publication succeeded at 03:34:06 UTC. The parent-model
review is `/private/tmp/gmax-trusted-publication-review-v3-20261022.md`; all 25
fixtures and lint/syntax/diff checks pass. The gzip representation, rather than
package contents or tar metadata, caused the earlier raw hash difference.

The final registry step then exhausted its eight-minute limit on a cached404 from
the canonical tarball URL. A query-bypassed download returns all 129,265,877 approved
bytes with matching SHA256/SHA512; signed provenance independently verifies.
After those proofs, the owner published the prepared GitHub release at 03:41:20 UTC.
The failed overall run does not mean npm publication failed; never republish this
immutable version. Private final evidence is `registry-proof.json`,
`registry-dist-tags.json`, `provenance-proof.json`, `provenance-statement.json`
and `registry-attestations.json` beside the qualified archive.

Cache-recovery candidate `52ea74e` adds a fresh verification query on each metadata
and tarball retry while retaining the canonical metadata URL check and raw hash.
An optional boolean `verify_only` skips only npm publication; all source, archive,
hosted build, full tar, final raw, registry and release checks remain mandatory.
It defaults to false. This allows publication verification without trying
to publish an accepted immutable version again. Actionlint, 15 original gate
fixtures, 10 compression fixtures and focused cache/dispatch assertions pass.
Independent parent-model review approved exact
`52ea74ef8b42ede9ba8ac7a1ec63136e3d6b7e69`; report
`/private/tmp/gmax-trusted-publication-review-v4-20261022.md`.
[Verification-only run39718868523](https://github.com/reowens/grepmax/actions/runs/39718868523)
**passes** on that exact source: npm publication is skipped, complete hosted tar
and final archive identity pass, registry bytes match, and the release step
succeeds. GitHub's registry check completes in three seconds. The original
provenance remains bound to actual publication source `911a267` / run39717358032;
the recovery run does not issue new provenance or republish the package.

**Repair closed.** Only the explicit release workflow is active; push/PR CI stays
absent. Both installed copies and the accepted live handover remain the previously
qualified package. No second installation, service handover, model run or index
operation was needed. Resource history and Linux retain their held dispositions.

The installed package and live daemon need no rebuild, reinstall, repeated handover
or model experiment. Resource history stays deferred; its checkout/archive and
failure evidence remain untouched. Linux remains pending actual machine/access.

### Full disposition of previously remaining work

| Item or family | Audit result | Why it is not additional required work now |
| --- | --- | --- |
| A/B storage/query repair and MCP session overhead | Closed | Accepted implementation, release and installed evidence already recorded. |
| G1 trace evidence and G2 graph work limits | Closed | Shipped in 0.26.87/88 and retained in 0.26.92. |
| Ranking correction and optional Mac Gemma | Closed | Shipped in 0.26.89/90; optional Gemma is available and Small stays default. |
| General document search and cleanup-readiness/helper launch corrections | Closed | General interface shipped; 0.26.92 fixes accepted source/package/native/installed failures. |
| Repo-specific document helper, ignore exceptions and 3/3 pilot target | Withdrawn | Invented delivery obligations; the product does not require this repo's internal docs to be indexed. |
| External consumer rollout or permanent client configuration | Remove from mandatory queue | No actual external integration was selected or blocked. |
| C1 shared context composer and C2 evidence enrichment | Optional | Possible consistency/tool-call gains are unmeasured; no current blocking task was established. |
| Additional graph resolver/binding, architecture overview and rationale links | Optional | New capabilities; current static evidence limitations are documented. |
| Callback/dynamic/cross-language graph coverage | Known limitations | A static graph cannot promise runtime binding. Add extraction only for a concrete supported case and need. |
| PPR/k-hop recovery, graph reranking, query expansion, semantic cache and related relevance research | Optional | No new demonstrated miss selects them; some earlier outside-pool premises were invalidated. |
| Gemma default promotion, larger models and automatic embedding migration | Optional/deferred | Current Small workflow works; separate model/index choices and compatibility evidence would be needed. |
| Language/DSL expansion, formatting polish, snapshot suites and module cleanup | Optional or already shipped | Shipped SQL/context/formatting work stays closed; broader changes need an observed failure or explicit request. |
| Historical performance catalog: duplicate chunks, batching, bucketing, repeated classification, split copying, hydration/serialization, housekeeping probes and graph N+1 | Reference only | Historical findings mix shipped fixes and possible optimization. No new measured user problem justifies a blanket performance project. |
| Watcher event drops, native/host long-cycle memory and kernel attribution | Retain uncertainty | Recovery/containment shipped; no fresh failure justifies another observer, soak or rewrite. |
| Old FTS creation races, missing-fragment corruption and native panic histories | Conditional regressions | Older evidence is not a current reproduced failure. Retain safeguards/recovery; reopen on actual recurrence. |
| Prune-only helper, bounded index repair and reference-proven orphan reclamation | Already delivered in A/current package | Old “unshipped” statements in limitations are stale; native upstream caveats do not reopen accepted bounded work. |
| Reader PID-reuse lease wedge and shutdown hang | Fixed | Known-limitations record and current lease code contain the fix; do not recreate it. |
| Sandboxed-client access | Supported configuration requirement | Missing Unix-socket/write permissions explain refusal; no new product feature or automatic permission widening required. |
| Consumer/source/Python security checks | Required for an actual release | Preserve existing gates; not a new scheduled audit, upgrade project or release trigger. |
| Trusted release publication | Selected repair | Restore the existing trusted publisher after the failed manual replacement; explicit releases only, no push/PR CI. Additional automation and MCP protocol features remain optional. |
| Shared watcher extraction | Optional | Standalone Gmax already owns watching; no external runtime dependency is needed. |
| Depot/account reporting and preserved dirty checkout files | Outside current product queue | Platform owns account/provider work. Preserve unrelated evaluation/collector edits; no unsolicited cleanup/integration. |
| Pending older handoff | Historical context only | Read through runlist without consuming; describes completed G2 activation and must not revive old work. |

### Audit scope and evidence

Reviewed runlist's **194 records**: one live plan, ten reference docs, one draft
evaluation, one orientation and one pending handoff; 180 archived records were
checked as retired metadata, not reopened as tasks. Inspected the current plan's
all remaining-item families, known limitations, old agent/performance/health audits,
root README/contract/security/CI docs and source/test/script TODO markers. No
standalone TODO/FIXME implementation queue was found (word-boundary search).
The old reference findings were assessed as potential obligations, not asserted
reproduced against today's source. This is a necessity audit, not a full security,
correctness or zero-defect certification of every file.

The process-ownership check executes the exact installed compiled module in a VM
with fake process IDs, mocked discovery, liveness and termination. It requests
termination of simulated foreign daemon 910001 and worker 910002 when local
liveness is absent, and of worker 910002 with no daemon present. No OS discovery,
signals, service/model startup or index change occurs. The current TypeScript
module matches source at v0.26.92. Private proof:
`/private/tmp/gmax-necessity-audit-20261021/process-ownership-proof.json`, compiled
module SHA256 `610483edc1e8e88390bdd89ac65c6ec2fec528e8666bb9346fb607ee195089bb`.
The prior real incident is in “Selected delivery — ranking correction, then optional
Gemma” below. Independent source approvals remain scoped to their reviewed changes.

**Baseline:** 0.26.92 / `3b2d52f`, public registry bytes verified, both existing
Node roots/all 324 files and both Claude scopes/all 15 files accepted. Small/GPU,
two workers, critical-only policy and settings remain unchanged. Earlier live
readiness/PID observations are dated evidence, not permanent liveness claims.

<a id="proposed-document-search-work--exact-changes"></a>

The former three-document/helper proposal at this anchor is withdrawn. Use the
necessity audit above; no replacement helper or repo-specific indexing exercise is
planned.

### Document-readiness delivery history

The following checkpoints describe their state at the time. The final 0.26.92
acceptance below supersedes all pending-login, pending-publication, offline-daemon
and review-next instructions in these historical records.

### Coding-session pilot — first read-only observation

The pilot uses the installed `/opt/homebrew/lib/node_modules/grepmax/dist/bin.js`
with `mcp --existing-index-only`, invoked by an owned bounded stdio client. Current
source is answer authority. The three named documents and SHA256 byte digests were
frozen before requests: `DOCUMENT-SEARCH.md`, `docs/known-limitations.md`, and
`docs/linux-gpu-p3-design.md`. Queries asked about source-pointer verification,
static graph limitations and CPU-before-CUDA commissioning. Prefixes were limited
to those exact files. This is a small usability pilot, not a ranking benchmark.

Observation at2026-10-21T13:32:20–21UTC:

- Bridge identity/catalog and status succeeded, generation1, warm query state ready.
  Coverage was **1/3**, partial, with degraded index metadata. `DOCUMENT-SEARCH.md`
  had a digest matching current source. The other two files were not covered;
  root `.gitignore:28` excludes `docs/`. That policy explains their exclusion and
  must not be silently bypassed or called an indexing defect.
- All three semantic requests returned **store_unavailable**, no pointers. A ready
  worker status did not establish a usable existing native store. Source inspection
  shows `existingTableForRead` refuses an absent connection or failed table open/
  protected checkout; the underlying live cause remains unassigned. Do not label
  this a fixed product bug or start a model/rebuild to mask the failure.
- All corpus byte digests remained unchanged. The owned bridge exited, with zero
  stderr bytes. No model/service startup, installation, rebuild, client-setting or
  coverage-policy change was performed. The pilot has not passed end-to-end.

Evidence: `/private/tmp/gmax-document-pilot-20261021.json` and its bounded client
`/private/tmp/gmax-document-pilot-20261021.cjs`. Next investigate store availability
through read-only evidence; define narrow intended coverage before indexing any
additional documents. Retain explicit failure/freshness states throughout.

### Document-store investigation and isolated correction

User selected **“investigate, go now.”** Investigation found a source lifecycle
counterexample: `VectorDB.performVersionCleanup` closed its connection/session and
released the cache reservation, then admitted read-only traffic while `db` remained
null. The connection could remain null after successful or failed pruning until an
ordinary operation called `getDb`. Restricted `existingTableForRead` correctly
refused to create that connection, so document search alone could not recover.
Warm-worker status and coverage metadata did not establish native-store readiness.

Isolated fix **`76c43d3`**, based only on shipped0.26.90 `86042c9`, is in
`.claude/worktrees/document-store-readiness-20261021`, branch
`fix/document-store-readiness-20261021`. Maintenance now awaits actual old-handle
closure, rechecks cancellation/containment, reopens the existing table under its
owned lease/reservation, verifies the head version, and closes the temporary table
handle before opening the read window. The current connection remains available
during and after pruning. Missing/changed/failed opens refuse before the helper or
read-window callback. Restricted document reads still cannot create a connection,
seed a table, evolve schema or start a runtime. No ranking change is included.

The new readiness regression **failed on the original source** (`db` was null at
read-window admission), then passed with the correction. Final validation:
**97 tests in7files**, source/test typechecks, changed-file Biome and whitespace
checks pass. Coverage includes real native connection/table close/reopen across
helper success and failure; missing/changed/failed head verification; cancellation;
existing no-connection/no-seeding, containment, bounded-maintenance and daemon
admission contracts. The native lifecycle tests use a private synthetic empty
store and mock the prune helper; they are not real physical-pruning acceptance.
Log: `/private/tmp/gmax-document-store-tests-20261021.log`.
Proof: `/private/tmp/gmax-document-store-investigation-20261021.json`.

Current read-only observation found no daemon socket or pid marker. Its own log
ends with a240-minute idle shutdown and normal cleanup. It was not restarted for
this investigation. Therefore the previous live heap cannot establish unique
attribution of every earlier store_unavailable response; the lifecycle defect is
independently reproduced and repaired in source. Current config/store-registry
hashes match the protected baseline. No product installation/publication, model
startup, real pruning/index rebuild or client/coverage-policy change occurred.
Resource-history source/evidence remain untouched and its performance item stays
deferred. Next review/qualify this exact small candidate, then deliver and rerun the
installed pilot; C remains open until consumer/source/freshness/coverage acceptance.

### Authorized delivery preparation — 0.26.92

The user selected **“go”** for parent-model review, package qualification, separate
release/install and the installed document pilot. The owner uses the runlist skill
for this sole plan. Resource-history performance remains open/deferred and its
0.26.91 artifact is not part of this release. Version0.26.92 deliberately avoids
confusion with that immutable deferred artifact.

ROUND1 approved exact76c43d3. Package failure qualification then exposed a separate
concrete helper-launch defect: an ENOENT spawn had no PID, but the stop handler
called ChildProcess.kill anyway; the private fixture's caller group exited143.
No live daemon existed and no production store was involved. The final guard
requires a safe positive child.pid before SIGTERM or scheduling SIGKILL, while
still awaiting child close before rejecting/releasing admission. The actual
failure fixture retains its evidence; no-PID unit regressions distinguish the fix.

Final clean source **3b2d52fc614eaecb455b22dd8863143158bc4233**, branch
`release/document-store-0.26.92`, is in
`.claude/worktrees/document-store-release-20261021`. VectorDB matches reviewed76c43d3
exactly. In addition to the helper guard, only release metadata, dev-only security
patches and test-fixture corrections differ from the prior candidate. Fresh audit
found2 moderate Vitest/mocker advisories; Vitest is pinned to patched5.0.3, with
production/optional dependency entries unchanged. The old HTTP control was race-
dependent; its native child now waits for pooling and closes the peer at reused
socket assignment, asserts ECONNRESET, then verifies two new connections through
the actual client. No model/backend is started. The child is bounded to10seconds.
ROUND2 independently approves this exact final source, including the helper and
fixture changes. Reports are `/private/tmp/gmax-document-store-review-v1-20261021.md`
and `gmax-document-store-review-v2-20261021.md`; both T3 tasks are completed and read.
They used parent codex/gpt-6.1-sol/high/default, without nested delegation.

Validation on the final candidate: **2417 tests/236files**, both typechecks, build,
format gate (existing3warnings/2infos), JS audit0known vulnerabilities and Python
registry audits69/15/58packages with0affected. Stdlib Python50tests,13capability
skips. Earlier full passes/failures, dependency choices and fixture failures remain
recorded privately; a new change justified final rechecking. Qualified bounded
native artifacts are carried from the accepted installed package, with source/
checksum/acceptance validation; no native compiler or model qualification reran.

Frozen exact tarball at
`/private/tmp/gmax-document-release-0.26.92-20261021/grepmax-0.26.92.tgz`,324files,
SHA256 **8a36930e7504bc6f104fd5f08522a3c4d04bca5ae807da8af76069a5cc539166**.
Fresh consumer dependency resolution/audit and bridge/import-boundary checks pass.
The installed-tarball lifecycle fixture passes **51 concurrent document reads**
while pruning2old versions, retains current2rows and tagged version1, and passes
post-prune plus actual missing-executable failure/read recovery. It uses synthetic
vectors and private stores, fixture-only immediate retention (production120000ms
unchanged), injected host admission, and the existing Python3.13 interpreter on a
private child PATH. The first isolated runtime setup lacked that interpreter and
refused; its failure is retained. No source/runtime defaults were weakened.
All remaining generic consumer gates passed: daemon/standalone watcher recovery, native Session/containment, real locked prune and bounded cleanup with current Node readers/all29fields preserved. The owner accepts the exact324-file package for publication.
Proof/logs are under the named release directory, including candidate-proof.json,
lifecycle-proof-final.json and consumer-final.log. User settings/markers remain
unchanged; daemon is idle/offline. npm whoami returnedE401. With the exact artifact ready, npm login --auth-type=web
--browser=false generated a fresh user login request; the old owned requests are canceled. The latest request825cdb2b was also canceled after continued user failure; no new link is generated. User-directed local Terminal npm login is the next authentication path.
No approval URL is stored in documentation because it is ephemeral. Never use the agent's
browser or reuse an expired approval link. No install/publication/startup yet.

### Publication resumed after manual authentication

The user completed login from their own Terminal; npm whoami verified **reoiv**.
Main and annotated tag v0.26.92 are pushed at exact reviewed3b2d52f. The owner
started publication of the accepted tarball with scripts disabled. Owned PTY91562
is still running at npm’s separate publication MFA requirement; a fresh approval
URL was delivered directly to the user and is not stored here. Registry acceptance
has not yet been confirmed. Installation, plugin refresh, normal startup and the
live pilot remain pending. Existing source/package qualification is unchanged.

### Publication accepted; registry processing pending

User completed the publication MFA. Owned publish PTY91562 exited0 with
`+ grepmax@0.26.92` and npm’s package-processing notice. This is publication
acceptance, not yet registry-byte verification: version endpoint still returns404
and latest remains0.26.90. A bounded registry check/download is running. Installation,
plugin refresh and normal startup wait for the exact archive match. No retry publish
is warranted and no further authentication is requested.

### Installed 0.26.92 and live coding-session pilot

npm accepted publication after user MFA and exited0. Registry metadata now exposes
0.26.92 with the exact accepted SHA512 integrity/SHA1/324-file count. Its archive
endpoint still returns404 during propagation. To continue the authorized fix,
the owner installed the already accepted immutable local archive while leaving
registry-download verification open; this does not claim registry bytes verified.
The public release binds source3b2d52f/tag v0.26.92 and SHA256 in checksum assets:
https://github.com/reowens/grepmax/releases/tag/v0.26.92.

Both existing global roots are updated: Node22.23.1/NVM and Node26.12.0/Homebrew.
All324 shipped files per root match the accepted archive. Installed native checks
pass in each runtime: LMDB write/read, NumKong, ONNX import, native watcher event,
Lance create/read and optional Gemma contract identity, without loading Gemma.
The old Homebrew26.8.1 executable is unavailable due an external library upgrade;
no OS/package-manager repair was attempted. The existing Claude marketplace source
is preserved; user/project scopes update to0.26.92 and all15plugin files per scope
match. Other plugins and all9protected settings paths are unchanged.

A fresh read found ready active0.26.90 daemon59690, started after the earlier offline
observation. Normal version handover drained it and started **71807**, confirmed
by IPC ready/active/open,0.26.92, generation1 and no rebuild pending. Small/GPU,
two workers and critical-only policy are unchanged; port18100 has no listener.
No manual production prune, rebuild, model migration or coverage change occurred.

The repeated existing-index-only MCP pilot now passes transport/read availability:
all3requests return ready; the authority question returns the expected
DOCUMENT-SEARCH.md pointer, SHA256 matching current bytes, at lines28–58. The owner
reread current source and confirmed its digest/provenance/source-authority rule.
Coverage remains **1/3** and index metadata remains degraded. The graph/Linux
questions do not return their expected sources because docs/ is excluded; results
from the covered document are not accepted as answers to those questions. This is
partial consumer acceptance, not a3/3quality claim or broad rollout. Corpus hashes
are unchanged; owned bridge exited with0stderrbytes.

Current pilot scope is the named already-covered document through this coding
workflow, with source reread/hash validation and explicit partial/unavailable
states. Admitting docs/known-limitations.md and docs/linux-gpu-p3-design.md needs a
small explicit coverage decision; no broad ignore/default secret exclusion change.
C1/context and Linux commissioning remain separate. Resource-history performance
stays open/deferred: clean479eb23checkout and frozen0.26.91archive are unchanged.
All26unrelated dirty files retain their protected digests. Evidence is final-proof,
plugin-proof, installed-live, install logs and registry metadata in the0.26.92
release directory; pilot is gmax-document-pilot-installed-02692-20261021.json.

### Final public artifact acceptance — 0.26.92

Registry processing completed. Downloaded132,876,431bytes match the reviewed
archive exactly: SHA2568a36930e7504bc6f104fd5f08522a3c4d04bca5ae807da8af76069a5cc539166,
SHA1/integrity match registry metadata, and latest resolves0.26.92. This closes the
registry-verification gate left open above; local installations therefore match
all324files of the accepted public archive. registry-proof.json and final-proof.json
record this outcome. Source/package/native/plugin/live/pilot acceptance is complete
for the readiness fix and already-covered document. Broader C rollout stays open
for the narrow two-document coverage decision; resource-history remains deferred.

<a id="resource-history-recovery-plan--current-execution"></a>

## P3 CPU acceptance — October 23, 2026

**Delivered:** the P3's normal user installation is `~/.local/bin/gmax` version
0.26.96. It was already present at execution time and was preserved, verified
against every file in the public npm archive, and tested. The originally agreed
0.26.94 was installed separately for the initial CPU baseline; it did not replace
the newer installation. No Gmax source or release change was needed.

The normal account now has Small/CPU/one worker and query logging off. Its
previously empty `~/.gmax` received the configuration and 27 verified model/grammar
files copied from the successful test. No fixture project was registered there.
No daemon or worker is left running. The existing shell profile already adds
`~/.local/bin`; a shell opened before that directory existed may need a fresh login
or the explicit binary path above. From a real project, use `gmax add .`.

**Environment:** Ubuntu 26.04.1 LTS, kernel 7.0.0-38-generic, x86_64/glibc 2.43,
Core Ultra 9 285 / 24 logical CPUs, about 64 GB RAM, Node 26.12.1, npm 11.20.0.
The recorded CPU governor is `powersave`; it was not changed. Only Intel graphics
was observed. No GPU driver, system npm prefix or system service was changed.

**Checks passed:** native CPU indexing; CLI semantic search with expected source
paths; extraction; inbound trace to the expected caller; context; lazy MCP startup
without a daemon; coding MCP search/context; document coverage and search with
matching SHA256 and source lines; native watcher create/delete and document edits;
restart with the existing index; and graceful shutdown. The existing-index-only
document bridge returns `daemon_unavailable` while stopped and starts no runtime.
On 0.26.96, indexed symbol creation, rename/removal and deletion were checked
through indexed symbols rather than live file excerpts. `doctor` reports no
orphaned readers, stale temporary files, embedding mismatch or schema mismatch.

0.26.94 initially reports missing full-text search. The 0.26.96 supported command
`gmax repair --fts` builds it in the isolated store in 0.1 seconds, after which the
warning disappears. This is existing released behavior, not a new repair.

**Bounded measurements:** a fixed source snapshot of commit `58faaac` contains
79 files / 14,114 lines / 465,915 bytes from `src/lib/index`, `src/lib/utils`,
`src/config.ts`, `src/commands/config.ts` and `package.json`. One-worker initial
indexing under 0.26.94 took 169.7 seconds and produced 1,155 rows, in addition to
the 11-row contract fixture. First fixture setup including model/grammar downloads
took 51.2 seconds; npm installation took 85.9 seconds. A CLI query against the
completed fixture during source indexing took 0.81 seconds. Sampled aggregate RSS
across owned Node processes reached about 1.4 GiB, including concurrent test
clients; sampling every 250 ms is not an exact allocator or unique-memory peak.

For 20 warm MCP requests across four fixed queries, 0.26.94 recorded median
39.4 ms / p95 64.2 ms. Current 0.26.96 with FTS recorded median 39.4 ms /
p95 45.9 ms / maximum 62.2 ms. The latter request group consumed 1.03 CPU seconds
across surviving owned processes over 0.81 wall-clock seconds, and ended at about
842 MiB aggregate RSS including both MCP clients. Different FTS state and the
small sample do not establish a version speedup. Current indexed create, rename
and deletion reached the index within about three seconds in this fixture.

The current installation occupies 1,562,943,488 allocated bytes, the normal
model/grammar/config home 192,536,576 bytes, and the isolated tested index about
24 MB. Extra archives and the separate 0.26.94 test installation are qualification
evidence, not required per-project storage. Swap remained unused at the recorded
checks. These are small-corpus results, not a large-repository capacity claim or
a CPU/GPU comparison; no further benchmark is selected.

**Evidence:** P3 `~/.local/state/gmax-p3-qualification-20261023/` retains the
harnesses, source tar, archives, logs, `results.json`,
`current-0.26.96-results.json`, `host-facts.json`, `existing-0.26.96-proof.json`
and `primary-ready-proof.json`. A local copy of the small records is in
`/private/tmp/gmax-p3-acceptance-20261023/`. Two failed harness assertions are
retained: one excluded the trailing empty source line; the other incorrectly
asked the Markdown-only document status tool about TypeScript. Corrected checks
passed; neither was treated as a product failure. The initial live-excerpt edit
observation is superseded by the current indexed-symbol rename check.

Archive SHA256: 0.26.94
`1e8c7ebb903971f463d57b68f4262f7a749697c8f91b54839d8b794d46abff8e`;
0.26.96 `9f1499e71239228284ca47de25d3fceb7bfaa95564fc6a01a0afd00e28730ade`.
Both match all 324 installed package files. Source snapshot tar SHA256:
`e4f5257607bf8aaace96bd54bc4fc2e37e20774ee378d8ac1f1418ddb613bce1`.

CPU installation and this finite acceptance are complete. Resource statistics
remains on hold. GPU/CUDA and larger workloads require a separate selection;
the historical GPU acceptance gates below are not claimed complete.

## Resource-history recovery plan — deferred

**Deferred by the later user instruction “leave this item open, move forward.”**
This section preserves the recovery contract and completed steps. It is not the
current execution queue. The original regression remains unresolved; no new run,
source change or release is selected. A future resumption starts from the recorded
step 3 checkpoint and must address the reviewer investigation's attribution limits.
The earlier instruction to keep repairing after a failed timing gate explains this
plan's origin; it does not override the user's subsequent deferral.

### What went wrong in the execution

- The owner fixed review counterexamples sequentially without first building a
  complete ownership/interval/settlement matrix. Independent review became the
  primary way to discover classes of bugs, producing repeated candidate churn.
- The timing fixture combined worker CPU, IPC, native queries and periodic native
  inserts into one percentile. It retained no per-cycle/stage timings, separate
  parent/worker CPU or event timeline. With inserts in10% of cycles, p95 can fall
  in that cohort; the aggregate cannot identify the cause of the42ms difference.
- No same-treatment A/A stability check established whether this fixture could
  resolve the3% target. Calling the71% signal "noise" was premature: product cost,
  harness bias and host variation remain competing explanations.
- The owner treated "do not publish or rerun unchanged" as "stop fixing". That was
  wrong. Source approval and passing correctness checks do not finish delivery.
- Frontmatter still described418f220/review3 while appended history described a
  later approved source and failed performance. Current state/next action must
  remain authoritative and current, with chronological evidence preserved below.

### 1. Make the failure attributable before another long comparison

Owner works in the isolated resource-history checkout. Keep477779b and its archive
as the immutable reference; create a new candidate for any harness/product change.
Preserve the failed run and all prior reports. Add bounded private fixture output:

- Raw cycle ID, treatment/order, fixed work count and database starting state;
  worker dispatch/queue/round-trip, native query, native insert and total wall time.
  Report insert and non-insert distributions as well as the original weighted
  composite; do not replace a failing composite with a faster selected subset.
- Parent and owned-worker user/system CPU separately; synthetic PBKDF CPU/wall,
  IPC control/sample/result counts and bytes, timer creation/reset counts, and
  parent event-loop delay. Establish exactly where the extra CPU and tail wait go.
- Collector tick/flush/inventory/GC timestamps, queue/drop/error state and bounded
  writer-stage wall/CPU measurements: guard/lease acquisition, enumeration,
  reservation, data write/sync and release. Profiles run only in clearly labelled
  diagnostic blocks; profiled timings cannot serve as release acceptance.
- Instrumentation is identical in both arms. Bound trace state/output to10MiB,
  write outside hot loops, retain all outcomes, and verify tracing overhead using
  a short uninstrumented cross-check. No real query/content/environment capture.

Deliverable: a small diagnostic report and timelines that can assign the observed
increase to a stage/role, or show which control is unstable. No causal claim from
one aggregate percentile.

### Step1 completed — 2026-10-21

User selected **“do1”**. Isolated commit `10dd5d67ebd328bec02bcc9bffa292cc267724b7`
adds the shared model-free case runner, bounded recorder/reporter, dry16-block
control/ABBA manifest, private case/report commands and usage documentation at
`scripts/RESOURCE-OVERHEAD.md`. Product `src/`, Python runtime and version files
remain identical to approved `477779b`; its failed-run evidence and frozen archive
are preserved. This is a new fixture candidate, not renewed release approval.

Traces retain raw cycles and insert cohorts, worker enqueue/preparation/round-trip
spans, native query/insert spans, parent/worker CPU, estimated IPC traffic split
from fixture protocol, timer/sample counters, collector/writer timelines, GC and
event-loop observations. Plain cases retain raw latencies and role CPU without the
trace wrappers. Profiles occupy separate explicitly ineligible blocks. Reports
reject mismatched state/builds, incomplete/dropped evidence, profiled controls and
invalid assignments. Per-case output ceilings reserve a total10MiB batch budget;
trace strings, counters and outstanding RPCs are bounded. Profiler transient
buffers and serialization copies are disclosed separately under heap/RSS ceilings.

Validation: **8 focused checks passed**, including480-cycle trace capacity and
five tiny mixed-path cases (3 operations each): traced/plain off/on, plus a separate
parent/worker profile smoke. All completed with zero model loads, trace omissions,
pending RPCs and queue drops; private reports reject smoke as qualification.
Plain/traced off/on fixtures have matching starting state and source/runtime
bindings. Syntax, test typecheck, formatting and whitespace checks passed.
Evidence: `/private/tmp/gmax-resource-step1-final-20261021/step1-proof.json`, raw
case files, dry manifest and report; final test log
`/private/tmp/gmax-resource-step1-tests-v3-20261021.log`. Total retained evidence
is about97KiB. Primary config/store/client hashes, unrelated root dirty files and
the immutable334-file archive hash still match the earlier preservation proof.

**The original regression is still unattributed.** These tiny cases verify evidence
plumbing, not timing precision or performance acceptance. No12-minute matrix,
full qualification, model, daemon, reviewer, install or publication ran in step1.
The next action is step2: a finite outer controller and controlled attribution.

### 2. Run one bounded diagnostic matrix, with controls

Initial diagnostic controller:12minutes maximum including setup/warmup/cleanup,
private homes, no daemon/model loading, same owned-worker and memory ceilings.
At most16 short blocks, each with80 fixed operations targeting20seconds and a hard
30second case bound. Prescribe seeds, operation order and fixture starting state.
Use same-treatment off/off and on/on controls, then counterbalanced ABBA blocks
for worker+IPC, native read and native insert paths. Prepare/reset identical tiny
store states outside measured windows; keep setup inside the controller budget.
Collect isolated writer measurements within the remaining budget, with forced
flushes explicitly labelled diagnostic, never baseline-cadence acceptance.

Controls must demonstrate resolution materially below the3% target (aim<=1%
median same-treatment bias), and retain the existing+/-10% raw-pair ceiling.
If controls vary materially, fix the fixture/state/warmup/pacing first. If controls
are stable and a treatment stage regresses, fix the product path. Both may need
repair. Do not weaken thresholds, discard slow samples, choose favourable pairs,
change host policy/affinity or repeat an unchanged experiment seeking a pass.

Check actual frequencies before optimizing. Reporter.configure clears/rearms and
forces a sample when called, but current parent control delivery is tied to
scheduling/worker attachment, not simply every dispatch. Count it. Also measure
forced per-result counters, context/metadata allocation, IPC volume, native insert
latency and synchronous guard work. These are hypotheses, not diagnoses.

### Step2 executed — 2026-10-21; control precision failed

User selected **“do2”**. Diagnostic controller/source `4fb648f` passed13 focused
checks, syntax/type/format/whitespace checks, then ran the prescribed controls and
ABBA worker/query lanes. It retained12 completed blocks and a failed insert
preparation: the row-state check used a table handle opened before four warmup
writes and saw64 rather than68 rows. The controller stopped and reaped its group.
This was an actual fixture bug; it was corrected instead of ending work there.

Commit `a435154` opens a fresh table for that preparation check. A native regression
verifies68 rows and subsequent inserts. An explicit four-block residual pass ran
only the previously unmeasured insert tail, rejecting changed product bytes,
repeated measured blocks and any new twelve-minute budget. The original evidence
is immutable; the two harness builds remain separate. All16 planned measured
blocks/1280 cycles completed, with the failed preparation also retained, from
**12:02:14.662 to12:12:42.019UTC (627.357seconds)**. This is not a passing
single-build matrix or release gate.

Controls fail unchanged requirements: off/off p95 **94.027→61.429ms(-34.669%)**;
on/on **61.825→69.857ms(+12.992%)**; median absolute p50 bias18.830%. Worker
raw pairs disagree (+8.091%/-15.278%). Query off/off drifts2.246→8.950ms.
Corrected insert on/on drifts14.744→38.134ms. No samples/cohorts were discarded.

Stage evidence localizes substantial worker-tail variation to existing admission
probes:160 admissions/320sysctl/160zprint calls per80-cycle worker block. One163.551ms
off cycle spends101.851ms in probe wall spans. Native read/write variation also
persists without measured worker probes; this is not a complete probe-only cause.
Reporter configure/timer reset counts are zero during measured work; per-result
packet p95 is0.013ms on/0.003ms off, so per-dispatch timer rearming is unsupported.
Short-block writer guards occur only in the labelled terminal drain;60second
periodic overhead remains untested here. No exact cause can be retroactively
assigned to the older untraced59/101ms observation.

The CPU description falsely said no subprocesses execute during measured work:
existing pressure probes do. Commit `66963d5` corrects the description to parent/
owned-worker **self** CPU, excluding probe-child CPU, and records the full diagnosis
and next corrective checks in `scripts/RESOURCE-OVERHEAD-DIAGNOSIS-20261021.md` in
the isolated checkout. Do not sum nested stage CPU or replace the original raw
composite with probe-subtracted wall time. The mixed query path still holds an
older table handle across inserts; step3 must define/verify current-index visibility.

Verification after the correction:14 focused checks passed in the full invocation;
the new insert smoke initially exceeded Vitest's default5second timeout because
owned fixture cleanup itself takes about5seconds. Its timeout now exceeds the
fixture's own30second bound;7 targeted checks, including the native insert
regression and residual-report validation, pass (15 distinct checks covered).
No blanket timing retry was used to obtain passing controls. Syntax/type checks
pass. Current product source, Python runtime, package/version files and immutable
reference tarball are unchanged. All17 attempted-case process groups are absent;
all completed cases have zero model loads/omissions/pending RPCs/queue drops.
Batches total3,473,696bytes (<10MiB); observed parent RSS peaks about136MiB.

Evidence: original `/private/tmp/gmax-resource-step2-matrix-4fb648f-20261021/`,
separate `/private/tmp/gmax-resource-step2-insert-tail-20261021/`, derived
`/private/tmp/gmax-resource-step2-stage-attribution-20261021.json`, preservation/
closure `/private/tmp/gmax-resource-step2-proof-20261021.json`. Live socket ping
`/private/tmp/gmax-resource-step2-live-20261021.json` verifies ready/active0.26.90,
PID10475, operations open. Primary config/store/client hashes and unrelated root
edits match the pre-run proof. No model, service transition, reviewer, full
qualification, install or publication ran.

**Next is fixture repair, not release:** verify write visibility through the exact
query path and warm native inserts; pair treatments within a shared owned process/
worker lifetime with verified equivalent state and labelled transitions; preserve
admission behavior, raw timings/cohorts and CPU thresholds. Then use the existing
one6minute corrective verification after the concrete change. Failure to resolve
same-treatment variation returns to diagnosis rather than speculative product
optimization or another full acceptance run.

### 3. Fix the demonstrated cause and verify the complete boundary class

Patch the responsible product path, fixture, or both. Each change must state the
measured cause, expected mechanism and falsifying check. Candidate optimizations
include idempotent control handling/coalescing only if frequency/cost is confirmed,
batching/avoiding repeated collector work, or correcting unmatched native state
and timing instrumentation. Keep the non-expiring ownership guard and all privacy,
quota, capture-deadline, stale-grant and host-policy guarantees intact.

Before another review, use one owner checklist covering state transitions and
pending operations: off/on, baseline/capture, deadline/stop/quarantine/storage,
acquire/revoke/release/exit, pending marker/target/close, late callback and retry.
Retain the prior independent reproducers as regressions. Run focused checks after
edits; run the complete required suite/package gates once the candidate is ready.

One targeted verification controller, maximum6minutes, follows a concrete change
and its predicted mechanism. It is not another full acceptance run. If still wrong,
continue code/trace analysis and make the next corrective action explicit; reaching
an experiment cap does not mark the problem solved or end ownership. Additional
timed work needs a stated changed hypothesis and finite budget, not an automatic
repeat. No model test is introduced by this plan.

Deliverable: explained before/after stage evidence, no safety regressions and a
stable fixture. The failed71% observation must be accounted for, not merely vanish
from a later aggregate.

### Step3 current checkpoint — repairs landed, acceptance not cleared

User requested **one agent on the original regression while the parent does step3**.
T3 capabilities selected the actual parent provider/model/options: Codex,
`gpt-6.1-sol`, high/default. The read-only research task completed and its terminal
result was acknowledged. It found that warmup consumes the32-detail/minute budget,
so earlier short blocks did not test later detail/HMAC bursts; it confirmed nine
compiled modules match the frozen archive and refuted per-dispatch timer rearming.
Full report is copied into isolated
`scripts/RESOURCE-OVERHEAD-ORIGINAL-REGRESSION-20261021.md`. Task ID:
`node:delegated-task:command%3Amcp%3Ab263ab35-7f5e-4c2c-9dc8-88a96623ffdc%3Adelegate-task%3Aoriginal-resource-regression-investigation-parent-v1-20261021`.
No experiment, source edit, model or service action was delegated.

Parent commit `95c7210` fixes exact-query freshness using checkoutLatest and a
cross-handle distinct-vector sentinel, warms incremental inserts, verifies native
IDs/vectors/schema/version/fragment counts/data sizes, and holds one parent/worker
lifetime through counterbalanced blocks. Guarded transitions/acknowledgements,
warmup, clear and confirmed native close are outside raw cycle timing. Actual
native binary and Node/V8/OpenSSL/OS identities are recorded. Owner boundary
checklist is at `scripts/RESOURCE-OVERHEAD-OWNER-CHECKLIST.md` in the isolated tree.

Its one six-minute controller completed **33blocks/1060cycles in284.251seconds**:
`/private/tmp/gmax-resource-step3-corrective-95c7210-20261021/`. Pooled off/off p95
-1.540%, on/on-18.751%; median absolute p50 bias14.602%, and individual pairs fail
10%. Raw treatment p95+8.700% cannot identify overhead under those failed controls.
The plain/traced on check+21.321% flags possible measurement cost but is itself
small/unstable, not a causal attribution.

The continuous65second block observes **one real periodic tick and32 measured
detail records**. Operation p95/max0.011/0.034ms, ingest0.029/0.044ms, cached
identifier maximum0.262ms. Periodic collection39.930ms includes26.745ms async flush
and0.327ms guard; it falls between measured cycle spans here, so overlap effects
are not cleared. Parent GC maximum0.736ms. Worst117.150ms cycle includes87.791ms
in probe waits,0.083ms operation/ingest spans, no detail append or collect overlap.
This narrows current direct-cost candidates; the older untraced41.935ms difference
still cannot be retrospectively decomposed.

A concrete changed-method hypothesis followed, not an unchanged retry:
`9e60589` removes dense control-window instrumentation, retains raw stage/cycle
wall times and role self CPU, and warms the exact operation wrapper. Its stated
four-minute cap completed **12blocks/720cycles in197.675seconds**:
`/private/tmp/gmax-resource-step3-wall-only-20261021/`. Off/off p95+5.526%, on/on
+1.372%, median absolute p50 bias8.013%; individual controls still exceed10%.
Treatment+18.584% remains unqualified. Native insert p95 is6.406/66.754ms with12
insert samples/arm; stage percentiles are not additive. Removing dense tracing
alone does not settle control precision.

The parent continued source/trace analysis after failure: insert is outside the
tracked search/index wrapper; VectorDB.insertBatch acquires its JS write gate,
opens/validates a table, then invokes SDK add. Automatic maintenance is not started
by constructing this fixture DB. Current commit **`479eb235320573584c418f8ff80af78eef36f740`**
prepares separate gate/ensure/schema/SDK/native-engine spans (with explicit engine
support flag) and restores hooks on cleanup. They have unit and native integration
coverage; **no timed run with the new internal spans has started**. Detailed
checkpoint/results are in isolated `scripts/RESOURCE-OVERHEAD-STEP3-20261021.md`.

Validation:86 focused checks passed before timed work; new additions plus final
three-file harness invocation22checks cover88 distinct checks together with the
unchanged66 resource boundary checks. Type/syntax/format/whitespace checks pass.
One Mac /var→/private/var test-path alias failure was fixed and retained in logs.
All45 measured blocks/1780cycles have matching per-run worker/native state,
visibility proofs, zero model loads/drops/errors/omissions/pending RPCs and empty
queues. Batches total6,213,574bytes (<10MiB), both owned groups absent. Private
`/private/tmp/gmax-resource-step3-proof-20261021.json` binds evidence/commits,
protected settings, unrelated edits and immutable archive preservation. Live ping
`/private/tmp/gmax-resource-step3-live-20261021.json`: ready/active0.26.90/PID10475,
operations open. Product source/Python/version files remain identical to477779b.
No real model, service transition, full qualification, install or publication ran.

**Do not call step3 complete or start step4 acceptance.** Query/warmup/state and
observability repairs are concrete; precision and original-regression acceptance
are not. Next is targeted insert-layer attribution with same-treatment controls,
a stated changed hypothesis and finite budget, using the prepared hooks. Keep raw
end-to-end/cohort evidence, admission policy and thresholds. No selected subset,
probe subtraction, changed percentile or normalization can replace a failing gate.

### 4. Review the complete final candidate and qualify once it is ready

Use one independent reviewer running the parent model with inherited settings.
Supply the exact frozen candidate, all earlier findings/responses, the ownership
matrix, diagnostic evidence and revised fixture. Review includes test validity and
attribution, not only product source. No repeated full package/boundary qualification
while source is still moving. Harness-only changes keep product-source approval
in scope but still require review of the changed qualification method.

Only after the diagnosis/repair/stability evidence and final review pass, run the
full finite qualification:3idle+3active off/on pairs,2minutes per mode,24measured
minutes inside one30minute controller, plus the separate30second off/diagnostic
pair. Retain idleCPU<=0.5%onecore, medianactivep95regression<=3%, raw-pair+/-10%,
retained managed proxy<=16MiB, queue<=2MiB and diagnosticCPUincrement<=1%. Preserve
raw per-stage/cycle evidence so another failure is immediately actionable.
No concurrent builds/reviews/heavy tests or watched-root document edits during
measurement. Use actual production cadence in acceptance, not diagnostic forcing.

If a gate fails, publication remains held and the identified failure returns to
step3 with evidence. Do not finish with only "unreleased/cause unresolved". Never
relax a safety/performance requirement to force completion.

### 5. Deliver and verify the user-visible result

Bind the accepted source, exact tarball, review and all final evidence. Publish,
verify registry bytes, install both existing Node runtimes/plugin scopes and
perform the established graceful handover without restarting/replacing Small just
for metrics. Verify installed off-by-default behaviour, private inspection/export,
explicit bounded capture, stop/expiry and restored saved preference, plus all
protected settings/client/index identity hashes. Use fresh npm approval links or
the exact terminal command if authentication is needed; no agent browser.

Done means the cause is explained and repaired, the fixture distinguishes treatment
from its own variation, the reviewed candidate passes unchanged gates, and the
installed feature is verified. New history stays off by default. Live0.26.90,
Small/GPU/two workers/critical-only and root evaluation/Depot edits are preserved
until the reviewed delivery step. C1/context and C/D remain separately queued.

## Recenter decision

This is the delivery coordination plan. The session ownership map above names
the current execution plans; this record replaces the four former open records:
host safety/disk recovery, multi-fragment cleanup, semantic-search landscape, and
embedding migration. Their history is preserved in the archive. Archiving means
superseded or explicitly deferred, not that every proposal was implemented.

The earlier 36-item inventory mixed current repair needs, optional research and
already-shipped agent features. It is not an execution queue. Token-budget packing,
impact rollups, agent not-found recovery, SQL-template skeleton summaries and
search/daemon module extraction already shipped; do not recreate them.

## Delivered baseline

- **Current release: 0.26.92**, source `3b2d52f`, published and registry-byte-verified;
  both existing Node roots and Claude scopes updated, normal handover and installed
  document-readiness acceptance complete. See the final public artifact acceptance.
- A/B storage and session-overhead work is complete, including bounded cleanup,
  protected readers, interrupted-writer recovery and lazy MCP startup.
- G1 trace evidence and G2 graph work limits shipped in 0.26.87/88 and remain in
  the current release. The later host review completed their live activation.
- Ranking correction shipped in 0.26.89; optional isolated Mac Gemma integration
  shipped in 0.26.90. Small remains the default; no model promotion is selected.
- The new resource-history collector did **not** ship. The original performance
  regression and failed controls remain open/deferred, with their evidence intact.
- Native-query latency, watcher-drop causality and long-cycle resource behavior
  retain the limits recorded below. No repeated unchanged production observation
  or claim of permanently flat disk use is part of completion.

## Ordered deliverables

**A/B/G1/G2, ranking, optional Gemma and the document-readiness repair are closed.**
General document search is delivered and the extra consumer-rollout obligation is
retired. The necessity audit at the top identifies one current process-ownership
defect. Linux deployment is separately pending; C1/context is optional and
resource-history recovery is deferred.
The remaining-work table at the top is authoritative; the original contracts and
dated acceptance records below are retained for reference, not instructions to
repeat completed checks or select a consumer again from scratch.

Root owns integration and delivery. GitHub Actions remains disabled; explicit local
qualification/publication is the selected path. Future automation or trusted-
publisher reconfiguration requires its own selected change. Preserve settings,
sessions, host protection and the Small model/index identity.

### A. Complete storage and query repair

**Outcome:** ordinary edits can regain path/content index coverage and reclaim
obsolete data through bounded operations while searches remain usable. A successful
small cleanup must not stand in for handling the known remaining eligibility cases.

1. Use the existing manifest inventory, uncovered-index evidence and query-stage
   timings. Inspect the pinned SDK/native capabilities and implement incremental
   path and content index refresh with exact ownership/current-head checks. Keep
   source/write/free-space/reader budgets and atomic publication. A full-table
   rewrite, disabled containment, larger memory allowance or looser guard is not a
   solution. If the SDK cannot supply a bounded operation, implement the necessary
   helper contract rather than silently invoking its full rebuild.
2. Resolve remaining cleanup eligibility: oversized source fragments, affected index
   updates that exceed the write ledger, and fresh unreferenced objects missed by
   version cleanup. Use an ownership-proven bounded migration/reclamation strategy;
   never delete objects solely because they look unused. Retained readers, tags,
   current rows and interruption recovery remain protected. Any unsupported case
   must stay explicit; it cannot be labeled reclaimed or cleared.
3. Root reviews the final implementation. Add only regressions for demonstrated
   gaps and the new operation. Reuse existing native, reader, quota and crash cases
   for changed contracts. Verify mixed indexed/unindexed fragments, edit/delete
   transitions, indexed-query equivalence, preserved current rows, protected
   readers, cumulative writes and interruption recovery in temporary stores.
4. Run the source/native/package checks locally for the final change, then complete
   one release/install/handover sequence using the accepted artifact. Preserve
   settings and sessions. Verify installed version and the changed operation;
   another unchanged timed production observation is not a release prerequisite.

**Completion:** the changed operations have accepted correctness/resource evidence,
the accepted artifact is installed, and each selected coverage/eligibility case has
a working bounded implementation. A demonstrated unsupported case is a blocker:
keep A open and resolve it before advancing to B; documenting it is not completion.
Close delivered subitems immediately; do not reopen them without a new failure or
contract change. Report limits without claiming permanently flat disk size or
universal query latency.

#### Milestone 1 implementation progress — October 10

Delivered 0.26.85 contains selected path/content index segments,
small compatible segment merging, partial physical-row relocation, resumable
complete-reference orphan inventory, a durable cumulative source-read journal,
protocol-3 receipts with protocol-2 recovery, capability-gated daemon admission and
one-minute follow-up admission after a completed unit. Existing safety budgets and
independent version retention remain in place.

Root review corrected physical-row verification after deletions, effective coverage
for retired fragment bits, logical coverage across segments, immutable FTS merge
inputs and explicit bounded-backlog refusal. Optimized native run 38036901011 passed
21 shipping and four fault cases on each of macOS/Linux. Packaged-consumer run
38037232882 passed on both platforms with concurrent Node protected readers and
independent Python verification of all 29 production-schema fields. Historical source CI passed before the user stopped GitHub CI; earlier failed runs
remain failed evidence. Final release-source checks then ran locally: 2,304 source
tests, 41 script tests, 23 Rust cases (plus a nested subprocess check), typechecks,
formatting and dependency audits passed. Python discovery passed 60 of 64 tests;
the four opt-in MLX HTTP cases then passed in the locked environment without model
loads. The 21 native shipping cases ran against the accepted binary in a temporary
store, including the task-owned small-volume cases. The packed npm consumer passed
watcher, prune, concurrent reader and new repair checks.

0.26.85 is published at source `6d1ff59`. A local publish attempt refused an
overwrite because the existing release had completed; the registry source and
SHA-512 integrity were verified before installation. Both existing Node roots
match all 313 registry package files, both plugin scopes match all 15 plugin files,
and the serving daemon is ready/active on 0.26.85 with five watch leases. Settings
and the two unrelated Depot edits remain unchanged. The installed temporary-store
check preserved all 29 fields and completed orphan reclamation and row relocation
within the existing read/write caps. No production manual prune/rebuild or unchanged
storage/timing observation was performed. Milestone A is closed.

#### October 10: zero GitHub CI

The user explicitly prohibited all GitHub CI and directed that workflows be moved
and preserved. GitHub Actions is disabled for this repository. All six workflow
files were moved byte for byte to `automation/legacy-github-workflows/`; none was
deleted. The release hook no longer watches CI or polls the registry. The full local
release suite is explicit `release:check`, and version staging names only the three
version files. Twelve focused hook/quarantine checks passed. There is no automatic
GitHub publication job. Publication and installation are explicit local operations;
future Depot work must not use GitHub Actions. The abandoned CI-reuse patch remains
isolated and unintegrated. The MCP startup
patch was subsequently reviewed and integrated under milestone B.

Private delivery proof is in `/private/tmp/gmax-milestone-1-evidence/`:
`local-release-checks.json`, `artifact-proof.json`, `final-proof.json` and
`installed-smoke.json`. It establishes the delivered selected cases, not permanent
flat disk size or universal query latency. B is next; C remains queued.

#### Milestone 1 implementation contract — preplanning complete

Milestone 1 is A above. This section fixes its scope and sequence; it does not create
another plan. The implementation and qualification above are now delivered;
this retained contract records the design that guided them. The pinned
implementation is Lance 12.0.0 / LanceDB 0.39.0, as recorded in the maintenance and
package locks. No SDK upgrade is required by this plan.

**Capabilities checked in source:**

- `CreateIndexBuilder.fragments(...).execute_uncommitted()` passes selected fragment
  IDs through both B-tree and inverted-index training. It can build bounded index
  segments without a data rewrite.
- `DatasetIndexExt.commit_existing_index_segments(...)` retains disjoint existing
  segments and rejects unsafe partial replacement/metadata mismatches. Use this
  path, not the ordinary builder's `replace(true).await`, which replaces the whole
  logical index. Compute effective coverage at the exact protected head.
- General `optimize_indices` has index-name/merge options but no source-fragment
  selector. `append()` alone does not bound its uncovered-data input. Do not use it
  for this operation or assume a cumulative-write cap also bounds reads.
- Native cleanup presently insists on whole selected files totaling at most 32 MiB,
  and counts affected index objects before copying. Increasing those constants
  would not solve index-write amplification safely.
- Lance exposes staged fragment writes, deletion-vector updates and `Operation::Update`
  transactions. These are the chosen primitives for partial row relocation: copy a
  small set of live rows, mark exactly those originals deleted in the same data
  commit, and leave other rows/addresses in place. This is a proposed composition
  of verified APIs; its query and crash correctness still requires new regressions.
- Deferred index remapping exists, but introduces a fragment-reuse mapping whose
  eventual drain also needs bounds. It is not the default fix and must not become
  another unchecked accumulating structure.
- SDK cleanup explanation has a candidate-list limit, not a bounded enumeration
  guarantee, and shares the retained-manifest timestamp cutoff. It cannot alone
  prove that a newer unreferenced object is safe to delete.

Source references: pinned `lance` `index/create.rs`, `index/scalar.rs`, `index.rs`,
`index/append.rs`, `dataset/fragment.rs`, `dataset/write.rs`; `lance-table`
`transaction/operation.rs` and `transaction/index_maintenance.rs`; Gmax
`engine.rs`, `selection.rs`, `meter.rs` and `prune.py`. The upstream
[compaction options](https://docs.rs/lance/12.0.0/lance/dataset/optimize/struct.CompactionOptions.html)
confirm deferred remapping and source/buffer controls. The Cargo source provenance is
`cbeec97cb893a66ad6b3db87f25a57ab0093f358`.

**Fixed scope and implementation order:**

| Work unit | Implementation | Required result |
| --- | --- | --- |
| 1. Bounded index repair | Add an index-refresh operation to the metered native helper. Select an uncovered cohort from manifest/index metadata; build path/content segments preserving existing field, tokenizer and position settings; publish with the exact head/owner and keep disjoint old segments. Bound small-segment merging so repeated edits do not create unlimited query fan-out. | Coverage increases for selected current live rows; existing indexed/unindexed matches remain equivalent; no data file or large base index is rewritten. This is the first implementation change. |
| 2. Remaining storage eligibility | Keep the shipped small-fragment path. Add bounded row relocation for larger fragments or expensive remaps. Stage all fields and selected row addresses; commit new rows plus original-row deletions atomically, then index the newly created fragments within the same protected operation. Remove the exhausted original fragment only when no live rows remain. | Larger fragments make finite progress without whole-fragment copying or whole-index remapping. Each commit preserves exact row content/IDs and prevents duplicate or missing live rows. Old physical files are reclaimed only after retained-reader/version protection permits it. |
| 3. Orphan reclamation | First reclaim helper-owned abandoned objects through the durable ownership journal. For pre-existing unowned objects, add a bounded resumable reference inventory covering every retained manifest, tag, reader, branch/base declaration and pending operation. Expire recent-object protection only under unchanged exclusive ownership. | Reclaim only objects with a complete absence-of-reference proof, even when newer than the oldest retained manifest. Truncated inventories, unsupported references, unknown owners or a changed head defer deletion. Never fabricate a new manifest to move the cleanup cutoff. |
| 4. Daemon integration and delivery | Route all new operations through the existing exclusive admission, protected-read window, runtime capability checks and recovery-before-writers lifecycle. Schedule one bounded unit at a time; retention keeps priority and live edits regain admission between units. | Autonomous progress with explicit coverage/deletion/backlog state, then one reviewed release and installation for the completed milestone. No new maintenance command or user-driven pruning loop is required. |

**Resource and recovery contract:**

- Keep the 512 MiB non-refunding cumulative write allowance and at least 1 GiB
  extra free-space margin. Every data, index, metadata, journal and verification
  write is charged, including retries and recovery for the same attempt. Preserve
  the existing host-policy checks, process reservation and finalization reserve.
- For oversized-file relocation, replace the whole-file-size eligibility proxy
  with a qualified range-read meter for the selected rows. Keep a 32 MiB ceiling
  on submitted source-data reads per unit, including selection and verification;
  target at most 8 MiB of copied row payload. Keep the existing 32,768 live-row and
  64-fragment limits, 64-row scan batches and bounded caches. Large underlying
  files are not permission to read them in full. Refuse an oversized range before
  issuing it; shrink the next work selection rather than resetting its allowance.
  Do not advertise this path until the new meter is exercised end to end.
- Metadata enumeration gets explicit object/file/version limits and a durable
  cursor. A cursor is progress, never proof of a complete reference inventory.
  Revalidate the inventory's head, protected versions and ownership before any
  delete; a mismatch invalidates the proof. No full production row scan.
- Bound index segments and mapping metadata as well as bytes. Merge only selected
  small compatible segments under the same ledger; never merge a large base as
  automatic fallback. The first implementation must establish finite catch-up
  capacity in the mixed-fragment fixture, not merely create more small segments.
- Extend the helper request/receipt with a versioned operation discriminator,
  selected source identity, coverage before/after, owned output identities and
  explicit intermediate committed heads. Keep protocol-2 recovery supported.
  An old or unknown receipt/capability cannot authorize a new operation.
- Each manifest publication is atomic. A relocation's data commit and subsequent
  index commits are distinct valid heads; do not claim one multi-operation atomic
  SDK transaction. Protected readers stay on the before head until verification
  and drain. On interruption, distinguish uncommitted owned output from a valid
  committed intermediate head, recover idempotently, and preserve current rows.
  Never roll back across a newer user write or report partial coverage as complete.
- `no-work` is valid only when the selected operation has no eligible backlog.
  Backlog excluded by a bound gets a specific reason and progress counts. A
  refusal must not disable independent version retention or repeatedly retry
  the same impossible batch without selecting another eligible unit.

**Checkout and integration:** root implements on one isolated branch/worktree from
this planning commit. The shared main checkout contains two unrelated Depot edits;
preserve them byte for byte and keep them outside commits and package staging.
Before integration, compare against the then-current main and reconcile only actual
conflicts. The version hook now stages only the three version files. Release
from an explicitly reviewed checkout without including unrelated edits. Do not create a PR. The user superseded the repeated-release-CI requirement on October 10: routine
pushes must return promptly, qualification runs explicitly, and publication may
reuse accepted native artifacts for the same source and acceptance contract. Keep
artifact identity and packaging validation; do not rebuild unchanged qualified
binaries merely because a release tag was pushed.

**Change map:**

- Native: extend `lance-maintenance/native/src/engine.rs`, `meter.rs`, `owned.rs`
  and `selection.rs`; isolate index refresh, row relocation and reference inventory
  in small modules rather than growing one monolithic handler. Extend the durable
  commit/receipt contract only where the new operations require it.
- TypeScript: extend `src/lib/store/bounded-maintenance.ts`, `vector-db.ts` and
  `src/lib/daemon/daemon.ts`; retain the existing coordinator, leases and paused
  reads. Add operation-specific status to existing diagnostics. Do not redesign
  search ranking, MCP transport, watcher ownership or resource policy here.
- Qualification/package: extend the existing native shipping/fault acceptance,
  Node-created full-schema consumer fixture and lifecycle/receipt tests. Update
  source digests/capability manifests through the existing packaging scripts.
  The historical Linux and macOS workflows are preserved outside the active
  GitHub directory; execute checks locally under the zero-GitHub-CI rule.

**Finite acceptance for the new change:**

| Case | Pass condition |
| --- | --- |
| Mixed indexed/unindexed edits | Selected path/content coverage grows, untouched index/data objects remain byte-identical, and exact-file plus lexical queries match the scan baseline before and after edit/delete transitions. |
| Larger fragment / large affected index | The old path refuses or cannot progress; the new bounded relocation moves a selected subset, preserves all production-schema fields and live IDs, and completes the finite fixture over several admitted units without exceeding reads/writes/segment limits. |
| Newer orphan | An owned orphan and an aged unowned object newer than the oldest retained manifest are reclaimed only with complete proof. Referenced, recent, externally owned, truncated-inventory and changing-head controls remain untouched. |
| Readers and interruption | Old readers keep valid snapshots; cancellation or injected failure at staging, data commit, either index publication and reader drain recovers without row loss, duplicate live IDs, lost old segments or allowance reset. |
| Scheduling and status | Continuous simulated edits cannot starve retention or eligible repair; one refused cohort cannot hide eligible work. A completed small unit cannot clear a larger remaining backlog. |
| Delivery | Final source/native/package checks pass on Linux/macOS. The registry artifact, both existing installations, plugin scopes and serving daemon match; settings/sessions remain preserved. A small operation-specific installed check verifies the new contract. |

Use new temporary fixtures and existing relevant regressions, not another unchanged
15-minute observer or a new multi-hour storage study. Root performs review after
implementation. Source checks and native qualification are explicit operations, not automatic
work that blocks every push. Reuse accepted evidence for unchanged contracts;
reruns are justified by a relevant source change or failed gate. No PR, new agent spin, live manual recovery or
publication occurs during preplanning. This historical preplanning phase is closed. Do not reserve a release version before the
final source is ready; account for concurrent sessions before tagging.

**Preplanning exit:** scope, chosen APIs, bounds, change locations, failure behavior,
acceptance and delivery order are recorded. The remaining uncertainty is whether
this proposed API composition passes its new implementation regressions; that is
implementation work, not a reason to repeat planning or historic observations.
Milestone 1 is complete as recorded above. B/C remain
inside this same plan.

### B. Reduce session resource overhead

**Outcome:** additional agent sessions do not unnecessarily duplicate substantial
Gmax state, and ordinary indexing leaves bounded capacity for interactive reads.

Start from the known per-session MCP residency and existing daemon query routing.
Prefer lazy initialization and existing IPC sharing before introducing a new shared
server architecture. Address native/cache retention or busy/embedding-transport
cases only when existing evidence identifies a concrete owned defect. Keep process,
cache and queue budgets explicit; do not add a permanently resident extra worker.

**Completion:** a defined multi-session temporary scenario demonstrates lower
incremental resident state and preserved search/cancellation/lease behavior; root
review, local checks, release and installation are complete. Host kernel drift that
is not attributed to Gmax is a recorded limitation, not an endless Gmax task.

#### October 10: MCP startup implementation and acceptance

0.26.86 source `bcd5eb9` contains the reviewed lazy-startup change. The ordinary
`gmax mcp` entry avoids loading the full CLI command registry. Local search/cache,
worker, watcher registry and parser dependencies load only when required; concurrent
parser requests share one initialization. Disabled summaries stay disabled and no
local model starts. Existing daemon routing and per-session watch leases remain.
Explicit global CLI options retain the compatible registry path.

The finite three-session comparison on Node 22 measured aggregate RSS decreasing
from 390.9 MiB to 263.1 MiB (32.7%). The candidate loaded zero database/parser/native
modules during discovery and daemon-routed searches. This is temporary-fixture
process residency, not a guarantee about total physical host memory. New sessions
use the change; existing sessions adopt it on reconnect and are not forcibly killed.

Root review and all local checks passed: 2,311 tests in 227 source files, 41 script
cases, 23 Rust cases, all 64 Python cases including four separately exercised MLX
HTTP checks without model loads, both typechecks, formatting and registry dependency
audits. The packed consumer passed watcher, pruning, protected-reader and repair
contracts. Native source/binaries are unchanged and qualified artifacts were reused.
Regression cases preserve search, progress, cancellation, distinct renewable leases,
local fallback and clean session teardown. No GitHub CI ran.

Main and `v0.26.86` are pushed, npm publication completed after user MFA, and the
GitHub release is published. The successful publication used the CLI and user MFA
without the preview or GitHub CI. Registry SHA-512
integrity and byte-for-byte equality with the accepted tarball were verified. The
registry omits `gitHead`; source identity is tied to the recorded clean release
checkout `bcd5eb9` through the exact source-qualified tarball, not a registry source
attestation. Review source/provenance guarantees with trusted publishing next session.
The identical registry artifact is already installed in both Node roots. All 314
package files and 15 plugin files match, both plugin scopes are
updated, and the daemon is ready/active on 0.26.86. Both installed entries passed
the three-session startup checks with zero heavy modules. Settings and unrelated
Depot files are unchanged. Existing clients reconnect to adopt the startup change.
No reinstall or repeated startup/native acceptance was needed because the artifacts
are identical. Milestone B is complete.
Private evidence is `/private/tmp/gmax-mcp-startup-evidence/`, including
`qualification-summary.json`, the paired session reports and accepted tarball.

### CI and release requirements review — completed for 0.26.87

The requested review was completed during G1 delivery below. The earlier zero
GitHub CI direction explains the disabled configuration; the selected current path
is explicit local qualification/publication. Release-only CI remains an optional
future change. Trusted publishing was reviewed without changing credentials or
publisher settings; the permanent automation architecture remains unselected.

The review covered triggers, checks, runner/provider choices, artifact builds,
publication/installation, push speed, duplicate work, local/Depot execution,
Linux/macOS coverage, the incoming build box and npm OIDC workflow identity. The preserved `release.yml` has `id-token: write` and npm OIDC publishing;
its move plus repository Actions disablement stopped that path from running.
Do not change credentials or publisher settings to make the review easier.

No future CI architecture has been approved. Do not restore old automation, delete
preserved YAML or add push/PR jobs without a selected change. The review no longer
blocks C; C still requires selection of its consumer and authority contract.

#### Selected G1 release path — October 19

The user authorized completing the review, artifact qualification, publication and
installation. For 0.26.87 use the existing explicit local release path. Actions
was verified disabled through the GitHub API; all six archived workflows remain
unchanged. This resolves the path for G1 without selecting a permanent automation
architecture or restoring routine push/PR jobs.

| Concern | Reviewed evidence and selected treatment |
| --- | --- |
| Triggers/push speed | Archived CI runs Linux plus macOS on main pushes and PRs, while release tags invoke native/consumer work again. Keep routine pushes free of hosted jobs for G1; publish explicitly after acceptance. |
| Duplicate checks/minutes | Reuse the hash-bound 182-test G1 source acceptance and type/lint results. Run fresh dependency audits, clean compilation, allowlist audit, standalone packed-consumer gates and packaged/installed G1 checks. No repeated source suite or native rebuild solely for a tag. |
| Native/Linux/macOS | Installed 0.26.86 carries accepted darwin-arm64/linux-x64 binaries with matching native-source digest and execution/fault proofs. The checkout's ignored older artifact directory does not match and is excluded. Validate/reuse the installed assets; this Mac cannot provide a new Linux execution result. |
| Depot/build box | No configured Depot release provider or commissioned Linux P3 is available. Neither becomes an implicit publishing dependency. Their integration belongs to separately selected work. |
| Trusted publishing | The archived release workflow expects GitHub owner/repo reowens/grepmax, workflow release.yml, id-token permission and a hosted Linux publish runner. It is inactive. npm whoami confirms reoiv after user web login; trusted-publisher inventory itself requests extra MFA, so its actual settings remain unverified and unchanged. Current publication uses user authentication. |
| Provenance/artifact | Commit only owned source/tests, public README and version files; exclude Depot edits and in-progress private plans. Compile/pack in a clean detached checkout. Publish the exact accepted tarball, record source SHA and checksums, and verify registry byte identity. Manual local checksums are not npm/Sigstore build provenance. |
| Install/rollback | Install that registry artifact into the existing NVM and Homebrew prefixes, refresh existing plugin scopes and verify file identity plus real installed trace behavior in isolated fixtures. Preserve settings, existing sessions and the host stop; the release hook skips daemon handover while quarantine is active. Retain previous artifact/assets for rollback. |

The official [npm trusted-publisher documentation](https://docs.npmjs.com/trusted-publishers/)
currently supports hosted GitHub/GitLab/CircleCI publishers, not self-hosted runners.
The [provenance documentation](https://docs.npmjs.com/generating-provenance-statements/)
also requires a supported cloud build environment. A local Linux box can perform
checks/builds but cannot simply impersonate that OIDC identity. A future optional
release-only workflow needs explicit runner/workflow identity and artifact/provenance
design; restoring the archived omnibus workflow would duplicate accepted work.

Release qualification found a fresh Python audit blocker: aiohttp 3.14.3 is affected
by GHSA-2g87-pp6c-29x5, GHSA-494j-54xm-rwp3 and GHSA-5wr8-gcqf-gqf3, whose patch is
3.14.4 ([maintainer release](https://github.com/aio-libs/aiohttp/releases/tag/v3.14.4)). Raise the existing advisory floor and refresh only aiohttp plus its required
yarl>=1.25.1 dependency. The updated 69-package MLX lock and 15-package maintenance
lock audit clean. Four HTTP contract checks pass in a fresh locked environment
without lifespan/model loads; four audit-gate tests pass. JavaScript audit has no
findings. Source commits: 1508cf9 (G1/version/docs) and b85d60f (Python security patch).

The final b85d60f artifact is `grepmax-0.26.87.tgz`, 315 allowlisted files,
SHA-256 `6d332a2abd7656d4ee9e49e7c0a01edc07c5b345479fdfbb5280ac3f39918497`.
Standalone consumer audit, document boundary, daemon/standalone native watcher
recovery, native session/containment, prune and bounded cleanup acceptance all
passed. Real packaged G1 trace checks passed for nested candidate ancestry, exact
producer spelling omissions, public spans/schema, legacy unknown metadata and
actual CLI agent output, without model/daemon startup. The watcher fixture first
used fresh-home strict defaults and paused on warning pressure; rerunning under
the user's selected critical-only policy passed without changing production policy
or clearing the real stop. The rejected pre-audit tarball is retained separately.
Evidence: `/private/tmp/gmax-g1-release-0.26.87/`; `SOURCE-ARTIFACT.json` binds source,
checks and accepted artifact, while rollback 0.26.86 is retained in `rollback/`.

#### G1 publication and installed acceptance — October 19

[0.26.87 is published](https://github.com/reowens/grepmax/releases/tag/v0.26.87)
from clean source commit `b85d60f47993ec9a804f5dd02698f66a4c549c72` and annotated
public tag `v0.26.87`. npm latest resolves to 0.26.87. The downloaded registry
archive matches the accepted tarball's SHA-256 and SHA-512 integrity exactly.
Public release assets contain `SOURCE-ARTIFACT.json` and `SHA256SUMS`; the registry
omits gitHead, so this is explicit source/checksum binding, not build provenance.

Both existing NVM Node 22.23.1 and Homebrew Node 26.8.1 installations report
0.26.87. All 315 packaged files in each installation match the registry archive.
Both existing Claude user/project scopes point to 0.26.87; all 15 plugin files
match. Actual installed graph/CLI checks pass on both Node versions using isolated
temporary stores: nested candidate ancestry, producer omissions, public spans/schema,
legacy unknown metadata and the agent evidence summary. No model or live index was
loaded. Settings, host-stop hashes and both unrelated Depot file hashes remain
unchanged; existing client sessions were preserved.

The live daemon remains ready on 0.26.86 under the existing host quarantine. No
handover, marker removal or forced session restart occurred. G1 publication and
installed acceptance are complete; live activation is explicitly deferred until
host policy permits a separately selected handover. This does not close C/D or
implement G2 hard bounds/context composition.

Private evidence is `/private/tmp/gmax-g1-release-0.26.87/`, including
`registry-metadata.json`, registry tarball, `installed-identity.json`,
`installed-nvm-trace.json`, `installed-homebrew-trace.json`, plugin inventories and
preserved-settings hashes. The prior 0.26.86 artifact/assets remain available for
rollback. The clean release worktree is retained for reproducible inspection.

### C. Complete one document-search consumer rollout

**General document search is delivered; the extra rollout obligation is retired.**
The product searches indexed Markdown in registered projects. The 0.26.92 native
connection/helper fixes are delivered. A test sample's ignored documents do not
make the feature incomplete. No repo-specific helper, changed ignore rules, 3/3
sample target or unspecified external integration is required. A future actual
consumer need can be selected on its own merits. Preserve source-pointer/freshness
and explicit unavailable contracts already shipped.

### D. Commission the Linux P3 and qualify optional GPU acceleration

**Requested deployment work; CPU installation and acceptance selected October 23.**
This is not a necessary Mac product repair and no longer waits for C. The user
requested this milestone on October 19. The supplied MPN 30J5005MUS specifies no discrete GPU and
a 330 W adapter; actual open-box contents need inspection. Plan for an optional
add-in NVIDIA card rather than assuming an original card was removed.
The detailed phases, contracts and acceptance gates are in
[Linux GPU Support and P3 Ultra G2 Commissioning](../linux-gpu-p3-design.md).

1. Confirm actual machine/OS/RAM/storage/GPU configuration and validate the shipped
   Linux CPU path in temporary stores. Freeze representative workload baselines
   for indexing, query latency, freshness and resources; separate inference from
   storage/native-query cost.
2. If no NVIDIA GPU is installed, retain CPU service. Confirm exact upgrade
   constraints and demonstrate a useful acceleration target before recommending
   hardware. Buying a card requires a separate user decision. An available test
   GPU may qualify software but cannot establish final P3 acceptance.
   October 19 hardware research, following the user's maximum-capability preference,
   recommends RTX PRO 4000 Blackwell **SFF Edition** 24 GB and single x16 riser
   **5C51D95675** if absent. Lenovo's updated power matrix supports one with the
   65 W 285 and 330 W adapter. Tustin advertised $2,999.99; the researched riser
   was $59.99. Verify actual open-box mounting/adapter before ordering. See the
   supporting design for priced alternatives and stale-listing corrections.
3. Spike native ONNX Runtime CUDA on Linux x64 with the exact Granite/ColBERT
   graphs. Qualify driver/runtime assets and actual operator placement. Registering
   CUDA alone is not evidence of GPU execution or speedup. Record proceed/defer.
4. Implement explicit provider selection, compatibility-qualified CPU fallback,
   a single shared GPU owner, bounded queue/host/VRAM use, fair query/indexing
   service, cancellation and crash recovery. Preserve CPU/MLX preferences and
   model-generation correctness. GPU inference remains optional.
5. Run fixed correctness, failure, packed-consumer and real-device performance
   acceptance. Target at least 2x accelerated-model throughput and 1.5x end-to-end
   indexing versus the same P3 CPU baseline, with interactive p95 within 10% of
   baseline under indexing. Freeze absolute resource budgets before integration.
   Unmet gates require an explicit scope/defer decision, not a passing label.
6. Deliver one accepted artifact through the selected release process, install on
   the P3 and verify actual backend/status and rollback. Hardware absence leaves
   CUDA deferred/awaiting; CPU commissioning can close separately.

**Completion:** Linux CPU commissioning has accepted installed evidence; any GPU
support claimed as delivered has real NVIDIA execution, qualified model/index
compatibility, bounded resource/failure behavior and accepted P3 performance.
Planning, mocks or another host's speedup do not close P3 GPU delivery. The current
Mac's settings/host containment stay unchanged; no GPU or model startup is part of
this planning task.

## Improvement implementation brief — October 19 agent review

The user approved three parallel source/design reviews: graph evidence and
identity, composed context, and independent evaluation. All three completed;
root reconciled their findings below. This is a bounded implementation brief,
not another execution queue or approval to begin runtime implementation. The later
user instructions selected G1 for preparation and then three-agent implementation;
G1/G2 delivery and their later live activation are complete. The gaps below are
observations from the October 19 reviewed source, not a current unimplemented-task
list. C is now partial on 0.26.92; D follows C; C1/C2 remain separate candidates. Reviewed source:
`5e590adc07c1a5e993997977522794725027267e` (0.26.86). Pinned comparison sources and
license cautions are in the [related-project review](../2026-10-19-graphify-related-projects.md).
No source changes, tests, benchmarks, index writes or daemon/model operations
were performed during this review. Proposed gains remain unmeasured.

### Verified gaps and existing behavior

- `EXTRACTED` describes legacy indexed reference evidence, not binding resolution
  or necessarily call syntax. `instanceof T` and `ErrorCodes.VALUE` can enter the
  reference column (`src/lib/index/chunker.ts:923,949`), then receive a free-call
  label (`src/lib/graph/graph-builder.ts:643-652`). Mixed free/member references
  also lose occurrence distinctions; builtin suppression can drop a real inbound
  free call (`graph-builder.ts:165,644`). Source-chunk locations are not callsites.
- Definitions and paths use bare-name selection/identity. Same-file/family
  preference is a heuristic; a located candidate is not a resolved target
  (`graph-builder.ts:255,325,435`; `src/lib/graph/graph-traversal.ts:28,66`).
- Producer caps precede renderer omission counts. For example, trace takes 15
  callee spellings before MCP computes `omittedCallees`, so the latter can be zero
  despite upstream omissions (`graph-builder.ts:274`; `src/lib/output/mcp-results.ts:191`).
  A cap hit without a probe cannot establish an exact omitted count.
- Traversal checks the visited limit before consuming an entire neighbor batch,
  allowing overshoot (`graph-traversal.ts:34,73`). Its budget-10 test permits 50
  results (`tests/graph-traversal.test.ts:48`). Reporting a cap does not enforce it.
- CLI context already composes entry points, bodies, skeletons and related files;
  MCP has a separate composer that stops at the first oversized body. Their
  rerank settings differ today, and headings/footer escape some budget accounting
  (`src/commands/context.ts:227,287,334,438`; `src/commands/mcp.ts:3187,3211,3230`).
- Test discovery includes sibling/file candidates and reference/text fallbacks;
  it does not prove executed coverage (`src/lib/graph/impact.ts:138,235,247`).
  Existing graph/relevance gauges do not grade exact binding or all answer facts.

Free/member/type distinctions, seed weighting, density-aware budget packing,
bounded traversal primitives and structured trace output already exist. Improve
their contracts and demonstrated gaps rather than recreating these features.

### Recommended implementation sequence

1. **G1 — Trace evidence and coverage contract.** Add optional, versioned evidence
   and coverage metadata through `graph-builder.ts`, daemon trace types/handler,
   `mcp-results.ts` and affected trace presentation. Preserve existing public fields
   and ranking. Separate indexed spelling, source chunk, candidate definition and
   actual selection basis; report binding as unestablished. Callsite and generation
   are unavailable unless actually supplied. Preserve ambiguity and distinguish
   unknown omissions from exact renderer counts/lower bounds. Legacy omission
   fields do not establish producer completeness; old-daemon metadata absence is
   unknown. Safe bounded N+1 probes can establish cap hits without full counting.
   This patch has no store schema/reindex migration or new binding resolver.
2. **G2 — Enforce graph work bounds.** Before adding context graph expansion,
   enforce node/queue/expansion limits while consuming batches and propagate
   partial reasons. Define visited, examined-edge, fetched-row and query budgets
   separately; a returned-node limit alone is not a memory/work ceiling. Distinguish
   exhausted search from hop/node/deadline-limited results. Exact scoped endpoint
   and occurrence-level identity need a separate producer design; G1 does not
   repair binding or authorize an end-to-end identity rewrite.
3. **C1 — Shared context composer, fixed retrieval.** Extract a request-local pure
   composer/rendering helper used by CLI and MCP. Adapters retain their existing
   search options, ordered candidates, containment and path-mode no-search behavior.
   Deduplicate exact source spans, preserve homonyms/excerpts, and choose one
   body/signature/pointer representation per card. Skip oversized upgrades so
   smaller useful candidates can fit; keep `atLeastOne:false`. Budget the complete
   result, including labels, headings, footer and any structured payload. Declare
   the existing `ceil(chars/4)` estimate rather than claiming an exact token cap.
   Do not duplicate bodies across MCP text/structured fields; specify transport
   framing exclusions. Define tiny/nonfinite budgets and a minimal-envelope failure.
   Relationships/tests/rationale initially say `not_requested`; no new graph walk,
   test scan, document query, ranking change or hidden retrieval fanout belongs here.
4. **C2 — Evidence enrichment, conditional.** Add bounded paths only after producer
   contracts preserve scoped endpoints, edge evidence, ambiguity and hard limits.
   Preserve test-discovery method/target and sibling/text-fallback uncertainty.
   Rationale requires explicit source/link evidence and document status, not
   co-occurrence. Use section states `not_requested`, `complete`, `partial`,
   `unavailable`; complete means the requested bounded operation completed, not
   repository-wide coverage. Canonical symbol resolution and explicit document-link
   extraction remain later candidates with their own measured failure cases.

### G2 implementation and qualification — October 19

The user selected G2 after G1 delivery. One owner implemented and reviewed the
trace caller tree plus neighbor/path traversal bounds. Existing graph identities,
ranking and query scopes remain unchanged; context expansion and file-subgraph
aggregation are outside this patch. No new agents or model loads were started.

Each request shares an admission ledger: 500 visited spellings/queued nodes/
retained node occurrences/expansions for trace and neighbors, with the path
primitive retaining its intended 1,000-node ceilings. Separate ceilings cover
10,000 examined edges, 20,000 copied symbol items, 10,000 fetched rows and 1,500
queries, plus a shared 15-second deadline. The seed counts toward visited nodes;
queue counts include current-frontier siblings, and retained occurrences bound
duplicate/homonymous tree rows independently of unique spellings. Rows rejected
by language/policy still consume the row ledger. Native queries use the smaller
per-query window/remaining allowance and remaining deadline. Importer duplicate
scans and local-definition lookup now have bounded traversal windows.

Partial symbol columns are discarded before identity/evidence classification.
No skipped query is relabeled a checked callee absence. Work metadata separates
exhausted traversal, requested hop boundary, resource/query/deadline limits and
target discovery; older producer work coverage is unknown. The optional
`coverage.work` trace field survives CLI/MCP serialization, and neighbor/path IPC
responses include `work`. Existing multi-hop peek/search/LLM trace consumers retain
the notice. Unchecked neighbor locations no longer read as proven external names.
These are admitted-work ceilings, not native scan-byte/row-width or event-loop
scheduling guarantees. Binding resolution and canonical occurrence identity remain
separate work.

Source qualification: 239 targeted tests across 13 suites passed. After the final
row-admission/timeout refinements, the 60 affected tests across three suites pass;
source and test typechecks pass. Scoped Biome has no errors and the one existing
unrelated optional-chain warning. Native Arrow/store and IPC tests verify shared
row/query limits; fixtures cover wide fanout, duplicate-heavy trees, cycles, exact
caps, independent queue/edge/expansion bounds, deadline checks, path discovery and
legacy/partial output. Source commit: `d89f560`. Clean compiled 0.26.88 G2/native/
CLI/schema checks pass. Evidence: `/private/tmp/gmax-g2-release-0.26.88/`.

Release qualification passed for the clean 316-file 0.26.88 artifact. SHA-256:
`14f5a435a354976f8e16d5a5991e5f906bb30680bc0548436d20ef2d7a97bdb8`.
The first packed watcher run failed its retained-subscription assertion.
Watcher/store modules are byte-identical to 0.26.87; an instrumented diagnostic
passed the original daemon/standalone assertions. All 316 packed files match that
diagnostic build. The failed record is retained; the intermittent cause remains
unproven. Resumed consumer acceptance passed native runtime/session containment,
prune, bounded cleanup and actual G2/native/CLI/schema checks. JavaScript consumer
audit has zero findings; unchanged Python lock/native acceptance evidence is reused.
Source main and annotated tag v0.26.88 are pushed; the
[GitHub release is public](https://github.com/reowens/grepmax/releases/tag/v0.26.88).
npm publication completed after user browser/MFA verification. Registry metadata
and tarball visibility propagated separately; downloaded bytes match both accepted
SHA-256 and SHA-512 integrity, and latest is 0.26.88. The registry omits gitHead;
public source/checksum assets bind the artifact without claiming build provenance.

Both existing NVM Node 22.23.1 and Homebrew Node 26.8.1 installations report
0.26.88 and pass actual G2/native/CLI/schema fixtures. All 316 package files per
runtime match the downloaded registry archive. Existing Claude user/project scopes
are updated to 0.26.88; all 15 plugin files match. Settings/host-stop hashes and
both unrelated Depot file hashes are unchanged. Existing sessions were preserved.
The live daemon still responds ready on 0.26.86 under quarantine; live G1/G2
activation remains explicitly deferred. No marker was cleared and no forced
handover occurred. G2 publication and installed acceptance are complete; C1/C2
context work and C/D are not started by this closeout.

Private proof includes `source-verification.json`, `registry-metadata.json`,
`registry-dist-tags.json`, registry tarball, `installed-identity.json`, both
installed trace reports, watcher failure/diagnostic/resumed consumer logs and
`SOURCE-ARTIFACT.json`. The accepted 0.26.87 rollback archive remains available.

### Host stop review and live activation — October 19

The user questioned the reported quarantine and clarified that owned packages
should be exempt. Review confirmed two separate mechanisms: a downstream developer tool's
`critical-only` exemption forbids its automatic Gmax worker cuts/restores/restarts;
Gmax itself owns critical-pressure protection. The stop was Gmax's persistent
`~/.gmax/safety-stop.json`, written October 14 at 16:24:45 UTC after known critical
memory pressure. It was not a macOS Gatekeeper/XProtect package quarantine. The
build-only XProtect exemption has its own scope and was not changed here.

Fresh probes showed memory normal and kernel warning, permitted by the existing
`hostGuardPolicy: critical-only`. No explicit autostart-disabled marker or environment
stop was present. Under the user's clarification and after review, the exact old
stop bytes were archived in `~/.gmax/safety-history/`; fresh/concurrently changed
records would have aborted the operation. Config hashes remained unchanged.
Critical protection stays enabled and may latch again on a new critical reading;
this was recovery from a reviewed old stop, not a blanket safety bypass.

`gmax watch restart --json` gracefully stopped PID 48295 through IPC. A successor
was adopted at PID 33308 and confirmed ready on 0.26.88. Status reports one current
worker and configured two-worker threads; small GPU settings remain unchanged.
A live `graph.trace` of GraphBuilder returned G2 work metadata: hop-limited as
requested, 25 visited spellings, 44 retained nodes, 451 fetched rows and 18 queries,
all within their declared ceilings. Current pressure remains memory normal/kernel
warning, and no new safety stop is present. Existing client sessions were not
forcibly restarted. G1/G2 live activation is complete; earlier dated activation
deferrals above are superseded by this review.

Private operational evidence: `/private/tmp/gmax-host-resume-20261019/`, including
review/original stop, archive path, restart result, config hash, post-restart pressure,
ping/status, live trace and `verification.json`. The initial live-trace probe used
an invalid wire field and was rejected without work; it is retained separately.
The corrected target-field request passed. No new package release, source policy
change, global exemption change or manual reindex was required.

### G1 ready specification — selected for implementation preparation

**Outcome:** a trace consumer can distinguish indexed reference spellings and
candidate locations from binding-resolved calls, and can see where producer or
renderer limits prevent a complete enumeration. This is the first patch selected
by the user after the three-agent review. The subsequent instruction explicitly
authorizes implementation by three agents with separate file ownership. Root owns
integration and central verification; producer, transport/output and fixture/review
agents have completed. Three initial characterization fixtures passed on the unchanged
graph builder before producer edits. The dated source acceptance below was followed
by publication and installed delivery in 0.26.87, as recorded above.

**Scope:** `graph.trace` / `trace_calls` / CLI `trace`, including inbound/raw/agent
presentation. Preserve graph membership, order, existing query limits, confidence
and resolution fields, tool names, current line conventions and error behavior.
The new metadata has one-based public spans; conversion happens exactly once at
the serializer boundary. A source chunk is neither a canonical symbol identity nor
an exact callsite. Do not repair mixed-reference suppression, resolve aliases,
alter extraction/ranking, add traversals, enforce G2 limits, or migrate/reindex the
store in G1. Those defects remain recorded and must not be reported as fixed.

#### Contract and compatibility decisions

- Keep MCP `schemaVersion: 1`. Add optional `evidenceVersion: 1`, node edge evidence,
  center-selection evidence and top-level coverage. Supporting TypeScript types
  and aggregation helpers belong in a small `src/lib/graph/trace-evidence.ts` module;
  MCP validation mirrors the wire contract. Existing fields retain their meaning.
- An edge's evidence contains `referenceSpelling`, `referenceColumns`,
  `sourceChunk`, `targetCandidate`, `selectionBasis`, `callsite: null` and
  `bindingResolved: false`. Source/candidate locations are nullable chunk spans;
  missing end lines stay null. `referenceColumns` records the matching existing
  index columns, including simultaneous reference/member/type membership; it is
  not an occurrence count or a parser-proven reference kind. Unknown column
  evidence is null, not an empty array implying a checked absence.
- `selectionBasis` distinguishes `first_definition_match`, `same_file`,
  `same_language_family`, `first_candidate`, `caller_chunk_attribution`,
  `receiver_unresolved`, `no_candidate` and `unknown`. Center-selection evidence
  records the initial first-match choice separately. An inbound edge uses the
  caller chunk as source and the particular parent/center candidate as target;
  an outbound edge uses the center chunk as source and the selected callee as
  candidate. Thread this context through recursion instead of reconstructing it
  from a bare-name lookup in the renderer. Importers remain text-based candidates.
- Retain legacy `free/member/type` and `EXTRACTED/INFERRED` values for compatibility.
  Their schema descriptions and a single trace-level note explain that they do not
  prove a call occurrence or target binding. Do not synthesize exact callsites from
  `findCallSiteSnippet`: it reads the current working tree and is display evidence.
  Source/index generation remains unknown unless supplied by a real producer.
- Coverage has version 1, nullable `requestedDepth`, actual `effectiveDepth`,
  indexed-scope/depth semantics and fixed stage summaries. Capture a valid requested
  depth before adapter/daemon clamping using an optional wire field; missing legacy
  information stays null. Preserve existing depth normalization and limits.
- Stage names are `center_candidates`, `caller_rows`, `callee_spellings`,
  `callee_candidates`, `importer_files`, `caller_expansion`, `display_callees`,
  `display_importers` and `display_callers`. Each summary records its status
  (`complete`, `partial`, `unknown`), operation count, observed/retained counts,
  applicable limit, number of limited operations, reason codes and omitted count
  as `{ exact: number | null, lowerBound: number }`. Caller/candidate query-row
  observations are not unique symbols/files. `importer_files` observes/retains
  unique files because its stream stops at 100 unique files; optional `duplicateRows`
  separately counts duplicate stream rows. Spellings/display stages use their
  named units. Never add overlapping stage omissions into a total.
  Metadata remains constant-size per stage, not an unbounded per-query log.
- Existing query limits stay unchanged in this first patch. A 100-row caller query,
  25-candidate lookup, first-match center lookup or importer stream stopped at 100
  cannot prove unseen totals: mark the relevant coverage unknown. Under-limit
  exhaustion is complete only for that bounded indexed operation. A known omitted
  spelling/display slice is partial with an exact count. Filtered/suppressed rows
  are policy decisions and are counted separately from cap omissions. First-match
  candidate uncertainty must not be confused with caller enumeration completeness.
  N+1 probes are deferred; G1 adds no queries or wider query limits.
- Requested depth is the boundary of the operation, not repository-wide completeness.
  Record name-based visited pruning and the advisory expansion-stop reason when
  observed. G1 makes no hard work-bound or complete-path claim. Timeout, busy,
  cancellation and host refusals keep their existing error/fail-closed paths.
- `omittedCallees` and `omittedImporters` remain renderer-only legacy counters.
  New coverage is authoritative for producer truncation. An old daemon's absent
  metadata normalizes to unknown, never complete; it does not trigger a retry,
  local store opener, reindex or forced daemon restart. New-daemon/old-client use
  continues to work through optional additive properties.
- Human/MCP text gets one concise static-reference/coverage note. Compact trace
  keeps existing data columns and ordering and adds a reserved `# evidence` summary
  line; verify consumers/tests tolerate that prefix. Inbound display limits retain
  the existing dedupe/early-stop policy. If the remainder cannot be deduped without
  extra snippet reads, report unknown omissions rather than doing extra filesystem
  work just to count them. Raw mode retains self/repeated rows.
  Existing empty/not-found responses continue to satisfy the success schema.

#### File ownership and implementation order

1. **Characterize:** extend `tests/graph-builder.test.ts` with bounded mocks that
   respect selected columns and limits; capture current selected nodes/order and
   query count/limits before changing production code. Add a focused
   `tests/trace-evidence.test.ts` for aggregation and serialization invariants.
2. **Types and producers:** add `trace-evidence.ts`; attach optional edge metadata
   to `GraphNode` and optional coverage to trace results. Thread a request-local
   collector explicitly through `buildGraphMultiHop`, `buildGraph`, `getCallers`,
   `getImporters` and `expandCallers` only when trace requests it. Add existing
   `end_line`/reference columns to projections where necessary; no content reread
   or new query. Do not keep mutable collector state on a shared builder. Standalone
   helper/peek/dead/impact callers retain their existing behavior and signatures via
   optional internal parameters or delegating wrappers.
3. **Transport:** update `GraphTraceResult`, `runGraphTrace` and the `graph.trace`
   dispatch in `src/lib/daemon/graph-handler.ts`. Preserve metadata through daemon
   IPC and in-process fallback. Requested-depth propagation may touch CLI/MCP
   payload construction; it does not change admission, cancellation or store access.
4. **Output:** update `src/lib/output/mcp-results.ts` schema and trace serializer;
   share the concise note helper between `src/commands/trace.ts`, trace rendering
   in `src/lib/output/formatter.ts`, and `handleTraceCalls` in `src/commands/mcp.ts`.
   Normalize legacy metadata once and keep producer/display counters distinct.
5. **Verify and review:** extend `tests/graph-handler.test.ts`,
   `tests/ipc-graph-verbs.test.ts`, `tests/mcp-read-verbs.test.ts` and
   `tests/trace-command.test.ts` at their real boundaries. Reuse identifier-as-value
   and type/member extraction fixtures without changing chunker behavior. One
   independent reviewer checks binding claims, counter semantics, compatibility
   and accidental graph/query changes before integration. The native IPC fixture
   currently lacks the `./isolated-host-policy` import used by graph-handler tests;
   add that isolation before executing it. That isolation is now implemented and
   native fixture acceptance passed. Further agents require explicit assignment.

#### G1 acceptance and execution recipe

- TS/Python fixture controls: module homonyms, aliases, shadowing, same-name members,
  mixed reference columns, type-only/value references, repeated chunks and nested
  caller parents. They must retain current candidate behavior while every target
  stays binding-unestablished. Do not assert new resolution/recall improvements.
- Cap boundaries: caller rows 99/100/101; callee spellings 14/15/16; candidate rows
  24/25/26; importer files 99/100/101 plus duplicate rows; display importers 9/10/11.
  Exactly-at-cap and over-cap inputs with identical observed prefixes both remain
  unknown when enumeration was not exhausted. Callee spelling omissions remain
  exact. Test language filtering before/after the caller cap and suppression
  without relabeling those exclusions as unseen rows.
- Exercise requested/effective depths, recursion/name-visited suppression,
  advisory expansion stop, nested parent targets, inbound display truncation,
  raw self-edges and absent center. All fields must survive JSON/IPC and schema
  validation; local and daemon evidence must agree after line conversion.
- Test old-daemon/no-metadata success, unknown coverage and no fallback/retry;
  existing refused/busy/timeout paths must not become partial success. Compare
  old public fields and graph membership after stripping new metadata/summary.
- Run focused non-store suites first, with `pnpm exec vitest run --maxWorkers=2`
  and explicit files: graph-builder, trace-evidence, trace-command, mcp-read-verbs,
  and the touched extraction-control suites. Native graph-handler/IPC fixtures run
  separately on temporary stores with isolated host policy and at most one worker,
  only while host safety permits; never clear an operator stop to obtain a pass.
  The inspected setup mocks worker/resource behavior, and global setup calls
  `ensureGrammars`, which downloads missing grammars. Preparation confirmed Node
  v22.23.1, pnpm and node_modules are present, and all 17 declared grammar files
  are cached (including TS/TSX/Python). Recheck cache presence before tests; a
  missing cache is not permission to download/install as an incidental test step.
  No live index/model is needed. This is readiness evidence, not a passing test.
  G1 does not use the 30-task utility experiment as its acceptance gate.
- Then run `pnpm typecheck`, `pnpm run test:typecheck` and Biome checks on touched
  TypeScript files. Stop/rework on regression; repeat only affected checks after a
  fix. CI/release review selects required broader/publishing checks before shipping;
  planning or source fixtures alone do not establish installed delivery.
- **Ready-to-integrate:** focused checks pass, reviewer objections are resolved,
  no guessed binding/callsite claims, unknown/exact omission semantics are correct,
  old/new transports are compatible, and no new queries/schema migration occurred.
  **Delivered:** additionally accepted artifact publication/install and installed
  trace behavior are verified through the selected release process. Restore the
  accepted prior artifact on delivery failure; no data migration needs rollback.

#### G1 source acceptance — October 19, 21:18 UTC

The approved three-agent implementation is integrated in the working checkout on
base `5e590adc07c1a5e993997977522794725027267e`. Producer metadata, daemon transport,
MCP schema/serialization, CLI/human/agent/inbound notes and focused fixtures are
implemented. Independent review has no remaining blockers. Root corrected actual
candidate-retention counts, unknown advisory omissions and its limit/stop counters;
inbound rendering preserves its old early-stop/read boundary. Importer stages use
unique-file counts with separate duplicate rows. G2/context remain outside G1.

Central verification:

- Before producer edits, 3 legacy characterization tests passed with GraphBuilder
  hash `cbcdd24d799ff3b01f40b0dff5b98a2c7f907409`.
- Latest affected run: 119 tests passed across graph-builder, trace-evidence,
  trace-command and mcp-read-verbs. The first run exposed a missing cap value in
  text, an outdated wording assertion and an ESM spy issue; all were corrected.
- Extraction controls: 16 tests passed across identifier-as-value, type-position
  and member-call suites. Native temporary-store/IPC checks: 47 tests passed across
  graph-handler and ipc-graph-verbs, one worker with isolated host policy.
  These are **182 distinct targeted tests across nine suites**, not a full suite.
- Source `tsc --noEmit --incremental false` and test `tsc -p tsconfig.tests.json`
  pass. Test fixture inference errors were fixed before acceptance. Scoped Biome
  check passes with no errors and one unchanged optional-chain warning in the
  audit portion of graph-handler. `git diff --check` passes.
- The first `pnpm exec` unexpectedly refreshed existing dependencies and ran local
  install hooks before the baseline. No tracked manifest/lockfile changed. Further
  checks used direct installed binaries, with no repeated installation. All 17
  grammar caches were present. No models, live store operations or CI were run;
  the existing host safety stop was retained. Unrelated Depot file hashes match
  their pre-implementation values.

Verification summary and exact source/test hashes are recorded in
`/private/tmp/gmax-g1-evidence-20261019/verification.json`. This is source acceptance
of the then-uncommitted checkout changes; publication and installed acceptance were
completed subsequently below. Preserve this dated source record rather than
repeating unchanged tests. C/D and separate G2/context work remain undelivered.

### Acceptance and independent evaluation

- Contract fixtures: TS/Python homonyms, shadowing, aliases, unrelated same-name
  members, mixed free/member/type/value references, recursion/diamonds and split
  chunks. Assert zero guessed targets advertised as binding-resolved. Report
  precision, recall and abstention separately; suppressing all edges is not success.
- Exercise each cap at N-1/N/N+1, filtered/duplicate rows consuming caps, giant
  fanout, wide caller siblings and incomplete paths. Assert producer partial states,
  old-daemon unknown states, IPC/local parity and actual work ceilings separately.
- Composer fixtures: identical adapter search arguments/order; complete estimated
  output budget; body deduplication without merging homonyms; oversized first item;
  unreadable/stale spans, tiny budgets and path-mode no-search. A source-backed
  pointer must not be relabeled a complete definition or a fresh binding.
- Proposed consumer experiment: four pinned repositories, at least two languages,
  30 questions (10 development/20 held-out), balanced across flow, impact, tests,
  rationale and ambiguous/negative cases. Split by scenario/module, not paraphrase.
  Questions and essential facts/spans are **not yet frozen**. Seal held-out truth
  before implementation; inspected cases are development/control evidence.
- Compare against the competent current context/search plus normal follow-ups.
  Replay identical seeds and effective settings first, then paired end-to-end runs.
  Freeze consumer model/instructions and total output allowance. Count complete
  serialized output, external calls, internal store/read/graph operations, latency,
  memory and failures. Grade all essential facts and unsupported claims, not any
  overlapping search hit. Separate graph/test/rationale ablations from packaging.
- Proposed utility gate: at least 20% fewer consumer calls, no graded fact-coverage
  loss and no new unsupported relationship/coverage claims. Predeclare latency and
  resource ceilings before measurement; evaluator suggested p95 tool time <=1.25x
  baseline as a screening ceiling, not an accepted SLO. Publish paired samples and
  uncertainty. Budget breaches, undisclosed partial results and stale attribution
  reject a candidate. Host pressure/stale indexes invalidate samples; they do not
  authorize rebuilding or relaxing containment. No performance gate passed here.

Root owns scope selection, integration and release. Future implementation uses one
owner plus independent review, with tests appropriate to the actual change. Current
host limits, client settings, ranking and unrelated Depot edits remain preserved.

## Selected delivery — ranking correction, then optional Gemma

The user selected both next steps in order: deliver the qualified artifact-prior correction on current Granite Small, then integrate Gemma as an optional Mac model. The first release contains only the artifact-preference helper, Searcher application/diagnostics and regression tests, plus normal version files. Evaluation adapter changes, private evidence, existing delivery notes and unrelated Depot edits are preserved separately. A clean isolated checkout is used for release assembly and required checks. Use the established explicit local publication/install path, preserving host protection, settings and sessions. Review concrete owned source before publication; do not restore CI or alter credentials.

Ranking release source is isolated at `.claude/worktrees/ranking-artifact-release-20261021`, commit `4df16f3eda206f1c519bc7422be107640c1ad1c3`, version0.26.89. Exact accepted artifact is `/private/tmp/gmax-ranking-release-0.26.89/grepmax-0.26.89.tgz`, SHA256 `c3e44a9369ae9dfe19eebfa8e2b3726be54f63b1bc9c9023570a4ab5bb55cce3`,317files, with source/checksum binding, review and evaluation-equivalence evidence beside it. Required fresh audit patches are Vite8.3.4, legacy SDK fixture1.32.0, Pillow13.0.0 and certifi2026.10.19; no production MCPv2 dependency change. Independent parent-model reviewer cleared all findings after fixes for ambiguous manual/guide nouns, singular/plural test artifacts and an actual nonoverlapping per-file-cap fixture. All30 frozen preferences are unchanged and the executable Searcher matches the evaluated implementation, so no inference or holdout tuning was needed. Final production source passes2385tests/231files; Python base+4locked HTTP cases, both typechecks/build and packed native watcher/prune/bounded consumer gates pass. Existing Biome3warnings/2infos remain. Source/tag are pushed. After successful login and separate browser publication MFA, npm accepted the package for asynchronous processing. The registry subsequently served the exact reviewed SHA256/SHA512 bytes; the abbreviated install packument includes 0.26.89. A temporarily cached unqualified tarball URL returned 404, so installation used the downloaded, checksum-verified registry archive. Both existing Node 22.23.1 and 26.8.1 installations match all 317 package files and pass the actual packaged ranking fixture without model loads. Both existing Claude user/project scopes match all 15 plugin files at 0.26.89. Graceful version handover produced ready/active daemon 18639 on 0.26.89 with open operations and no rebuild pending; its mapped Lance native binary is from the NVM installation. Config, registry, safety-marker state and three client-settings hashes are unchanged; Small/GPU, two workers and critical-only protection remain. GitHub release v0.26.89 is public with sanitized source binding and checksum assets. Actions remains disabled. Registry/install/live evidence is beside the accepted archive; this first delivery is complete.

Qualification incident: an accidental critical-only environment override on the full source suite let `paused-daemon-startup` take its active branch and discover/kill the real daemon11317 and worker11773 through global process names. User was informed. Restored0.26.88 daemon64818 and Small embedding server65083 with normal/kernel-OK admission and unchanged settings/registry/safety markers; ordinary watcher catchup resumed. The candidate test now explicitly pins strict policy, hides pgrep through both execSync/execFileSync, denies spawn/fork and rejects non-self nonzero signals. Its3cases pass even with inherited critical-only. Production cross-home process discovery remains an existing risk: the optional Gemma path must not launch a secondary daemon; use explicit standalone/in-process paths or separately repair ownership before multi-daemon use. No model/index identity was switched by restoration.

The second delivery makes the evaluated text-only Gemma backend available as an explicit option with generation/model/preprocessing validation, a separate re-embedded index, and a tested return to Small. Production default changes and rewriting the existing Small index are not selected. Bound model work to the qualified Mac text-only path; no generative models or other-host execution. New delegated review work, if needed, uses the parent model and requires the applicable user authorization. Future model startup follows the repository hard-stop rule and any concrete current-session authorization.

### Optional Gemma delivered — October 21

Accepted source is `86042c97948cda0604a2c449a9c451423b6c4e83`, version
**0.26.90**, integrated/pushed on main with tag `v0.26.90`. The clean owned
checkout remains `.claude/worktrees/gemma-option-20261021`. The user completed
publication from their terminal after the expired browser token was abandoned;
npm accepted the request with HTTP202/exit0. Registry processing subsequently
completed and the downloaded official archive exactly matches the reviewed bytes.
Both existing Node installations and Claude plugin scopes are verified. Normal IPC
handover produced ready/active daemon10475 on0.26.90, operations open, no rebuild
pending. Small/GPU, two worker threads, critical-only protection, primary store
registration and client settings are preserved. Small's8100 backend health names
the expected Granite model; Gemma port18100 is closed. The
[GitHub release](https://github.com/reowens/grepmax/releases/tag/v0.26.90) is public
with sanitized source/artifact binding and checksums. GitHub Actions stays disabled.

The candidate adds a text-only BF16 Mac tier, shared checkpoint/tokenizer/prompt/
runtime contract, preserved Granite v1 identities, strict model/dimension/L2
validation and no incompatible ONNX fallback. All eleven artifact files and the
exact directory inventory are bound; extra weights, tokenizer overrides, dense
heads, symlinks and other unpinned loader inputs are rejected before framework
imports. It verifies 413 BF16 text tensors. Both languages compute contract
`9f0d2213d3c8e47fd491984c1312f36293e1e443c0b7021e9c7b1d880603a95f`.
The earlier five-file candidate92b1114/archive82d3328 remains superseded evidence.

Explicit `GMAX_GEMMA_PROFILE=1`, separate `GMAX_HOME`, port and re-embedded index
are required. The pinned model cannot be aliased into another tier. Profile
startup is disabled before discovery/IPC/spawn/listeners even with incomplete
configuration; explicit quarantine and machine stops still block work/mutations.
Dense inputs receive the qualified title/query prompts; ColBERT input is unchanged
and content-only vector reuse is declined. Separate Python project/lock preserves
Granite's environment. Packaged instructions specify `MLX_EMBED_MODEL` and rollback
in `mlx-embed-server/gemma/README.md`. No secondary daemon, generative model, other
host, default switch or rewrite of the primary Small index is selected.

Independent review used one explicitly authorized agent inheriting the parent
model. Initial changes requested: unpinned loader inputs, omitted model export,
inadequate independent deadline/descendant cleanup, and a final ping routed to
an isolated home. These were corrected before model startup. The supervisor owns
model/controller sessions directly; it retains child identities until cleanup,
checks budgets independently of Node/native work, stops the model first, reserves
30 seconds for cleanup and has bounded fallback signaling when probes fail.
Model-free normal/count-breach/probe-failure/exited-leader tests passed. Source
and exact harness approval is recorded in
`/private/tmp/gmax-gemma-option-review-20261021-v2.md`.

Qualification:2,408 source tests/236 files before review fixes;30 focused cases
pass after fixes, both typechecks/build pass and formatting remains accepted.
Both locked Python environments pass50 cases with8 optional skips; all eleven
qualified artifact digests validate without model imports. JS audit and registry
Python audits (69 Granite/15 maintenance/58 Gemma packages) are clean; Git pins
remain outside registry audit. Qualified unchanged native assets were reused.
Packed consumer/document/native watcher/prune/bounded gates pass. Synthetic
packaged CLI config/add/index/code/docs/contract-refusal/return-to-Small acceptance
passes; all30 frozen intent routes match without holdout inference or retuning.
All324 consumer files exactly match archive SHA256
`722e5ebe0cc38a5ca5acde9d6be57c80f41c2bc7831b3788cb4e87928e5d8fd5`.
Private binding/check evidence is `/private/tmp/gmax-gemma-candidate-20261021/`.

The user approved a new ten-minute real-backend integration window, separate from
the completed benchmark, ending **06:32:20.470952 UTC**. First attempt loaded and
encoded successfully but failed temporary FTS initialization (9.78 seconds);
its failure is retained. After reviewer-approved fixture/cleanup corrections,
the retry passed in3.50 seconds at06:24:44UTC, inside the same original window.
It used the actual packaged model backend, WorkerOrchestrator,768d VectorDB and
Searcher:3 synthetic files/6 chunks,2 queries and contract-mismatch409 rejection.
FTS was initialized via the packaged SDK only in the exclusively owned tiny
fixture, then adopted. This is model/worker/Searcher acceptance, not proof that
the contained CLI creates FTS indexes or a ten-minute soak.

Peak sampled candidate footprint was0.966GiB; coincident candidate/controller/
supervisor/launcher accounting plus64MiB probe reserve peaked at1.118GiB. Two-second
sampling does not establish an unsampled maximum or OS-enforced cap. Observed swap
growth was zero and all host/disk samples passed the retained6GiB model/2GiB
controller/8.5GiB combined/512MiB growth/20GiB free/16MiB evidence limits. Approved
swap baseline remains3,914,460,037.12 bytes. Owned model/controller descendants were
stopped/reaped and port18100 is no longer listening. Protected primary hashes,
client settings and ready Small daemon18639/live0.26.89 are unchanged.

Passing result:
`/private/tmp/gmax-gemma-candidate-20261021/runtime-integration-1792563880970835000/result.json`.
The failed first result remains in sibling runtime-integration-1792563740470952000.
Root's private evaluation seams were reapplied after integration; other existing
edits were preserved byte-for-byte. A local test mock was adapted to the unpublished
queryFeatures seam;30 local integration/evaluation cases and the test typecheck
pass. That mock adjustment and private seams are not in the accepted release.
Final installation checks verify all324 package files in Node22.23.1 and26.8.1,
all15 plugin files in each existing Claude user/project scope, and actual packaged
ranking behavior in both runtimes. Both also pass installed LMDB read/write,
numkong arithmetic, ONNX import, watcher event and native Lance fixture checks
without model loads. npm script restrictions were retained; no broad script
allowance was added. The serving daemon maps the expected NVM Lance binary.
Private `final-proof.json` and `installed-live.json` beside the archive bind this
acceptance. This optional-model delivery is complete; broader delivery remains open.

## Completed follow-up — trace audit, focused ranking fix and independent holdout

Steps 1–3 are complete. Saved traces identified unconditional test/docs priors conflicting with explicit artifact requests. The focused candidate waives only the matching prior; default priors, candidate retrieval, automatic ColBERT gate, other structural weights and file caps remain unchanged. Synthetic checks and the accepted thirty-question source-only holdout support the correction. Two overlapping topics were replaced before measurement; final review checks both the old holdout and all forty exposed development cases. Complete answer-span coverage in one exact-file chunk is primary; legacy overlap is secondary.

The first admission refusal and original manifests remain preserved in `mac-02`. The user approved a fresh swap baseline in `mac-03`, retaining every other limit and the original deadline. All four paired passes completed in 2.37 minutes: Small baseline/fixed strict Recall@10 is 70.0%/76.7%, MRR 0.281/0.326; Gemma 70.0%/83.3%, MRR 0.289/0.335. Neither fix comparison loses any top-ten hit or MRR. Ordinary code/config question ranks are unchanged. Both repetitions have identical ranks, query vectors and ColBERT features; the sample remains 30 unique questions.

Gemma fixed gains 6.67 Recall points over Small fixed (95% paired query interval [0,16.67]) and 0.00899 MRR ([-0.07312,0.09381]), meeting the fresh gain of at least five points with no MRR loss quality gate. This is a point-estimate pass with uncertainty, fewer first-place answers than Small, and no new Standard comparison. It does not select a migration or release. Peak sampled combined memory 1.70 GiB, zero swap growth and 11.12 GiB total experiment disk stayed within ceilings. All owned model children exited and protected live state matches preflight.

All 83 distinct focused tests and both typechecks passed before measurement; targeted checks pass after the disk-accounting adjustment and report-label corrections. Original reports remain; corrected reports change only the secondary scorer heading and MRR subtotal label, with all numerical outcomes identical. The [evaluation report](../embeddinggemma2-evaluation.md) links the accepted labels, amendment, frozen manifest, raw rankings/query caches, corrected reports and final verification in `embeddinggemma2-ranking-20261021-mac-03`. The candidate ranking fix is ready for separate delivery selection. Deployed Granite Small, live runtime/index, existing delivery handoff and unrelated Depot edits remain unchanged. Future subagents use the parent model per the user's updated instruction.

## Completed Mac evaluation — EmbeddingGemma 2

The user selected the concrete text-only BF16 MLX execution on this Mac. All six
frozen paired passes completed: 12,717 chunks, 30 fresh single-author questions,
six separate probes, Granite Small / Standard / Gemma, two passes each. Original
manifests and labels are unchanged. The [evaluation report](../embeddinggemma2-evaluation.md)
and [final execution manifest](../measurements/embeddinggemma2-eval-20261021-mac-01/execution-manifest-v4.json)
retain methodology, provenance, raw rankings, diagnostics and resource records.

**Recommendation: retain deployed Granite Small.** Dense Recall@10 was
50.0% / 46.7% / 66.7% for Small / Standard / Gemma; full-gmax Recall@10 was
66.7% / 70.0% / 70.0%. Gemma full MRR improved to 0.398 versus 0.315 / 0.282,
but full recall gains of +3.33 points / zero failed the frozen +5-point requirement
over both comparators. Query-bootstrap full-recall intervals were [-10,+16.7]
points versus Small and [-10,+10] versus Standard. Repeats had identical target
ranks and are not 60 independent questions. No repository had two net lost hits;
individual regressions and partial-span scorer caveats remain in the loss review.

The pinned text-only MLX conversion passed the 16-input CPU/FP32 reference check:
identical effective tokens/truncation, minimum cosine 0.9996898 and maximum
component error 0.00285292. Batch 1/8/16 memory gates and Granite old/new-stack
parity passed. Actual private VectorDB/Searcher preserved FTS and the effective
ColBERT gate. Shared feature/rerank extraction and narrow dependency/cache-root
seams were tested; no alternate hand-copied search pipeline was substituted.

Peak sampled candidate footprints were 1.58 / 1.77 / 2.27 GiB; maximum coincident
candidate+runner footprint was 3.25 GiB. Gemma loaded footprint was 1.11 GiB.
The 47.8-minute run and 11.08-GiB experiment stayed within the retained ceilings.
All observed host samples passed, every paired query sample was valid, and all
owned model children exited. Sampling is not an OS-enforced cap; framework import
and load are combined, qualification lacks RSS, and launcher/tool memory is not
part of the reported two-process sum. Full p95 times were 333 / 260 / 420 ms;
Gemma exceeded the agent-selected 1.25 tail-latency ratios. Model-specific stacks,
monitoring overhead and warmed caches limit deployment-speed interpretations.

The current full pipeline sometimes demoted a dense rank-1 answer or removed it
by per-file cap. These are recorded diagnostic outcomes, not permission to tune
against this holdout. Keep the frozen result and source-adjudication limitations.
A later selected task could investigate new development examples and obtain a
broader independently judged holdout. Model promotion, another host, quantization,
longer context, remote inference and index migration remain unselected. C1/context
and C/D keep their separate scope and order. The pending delivery handoff, live
config/service/host protection and unrelated Depot collector edits are preserved.

## Outstanding Mac ColBERT indexing comparison

The [Mac smoke record](../../scripts/colbert-eval/MAC-SMOKE.md#disposable-indexing-experiment--awaiting-client-reconnect) owns the separate CPU/MPS document-encoding experiment, its incomplete end-to-end indexing comparison and the resource-registration incident. The final [Pro MLX-session handoff](t3-thread://v1/c0d28353-0ab9-463e-b305-5bba94abe980), dated October 24, stopped at client reconnect and proposed verification before retry. The completed ranking screen and Gemma evaluation above do not establish complete-indexing speedup or close the recorded process-identity defect.

Current registration recovery, disposition of the timezone-sensitive product cleanup path and selection of any indexing retry remain open; no later recovery or completed comparison receipt is linked here. The old request to restart T3 is a dated handoff, not a current process instruction. This reconciliation performs no client restart, model load, benchmark, installation or release.

## Usage statistics audit — October 21

The user requested an audit of CPU time, memory and disk statistics for debugging
over time. This is an assessment and proposed follow-on, not authorization to add
telemetry or change runtime settings as part of the Gemma release.

Existing collection and defaults:

- The daemon already logs a structured resource snapshot every five minutes,
  alongside its footprint/recycle probe, and on selected pause/recycle events.
  It includes physical footprint, RSS, JS heap/external/array-buffer memory,
  Lance cache, workers, queue, active operations and maintenance state.
  `gmax status --json` returns the last cached snapshot, not a historical series.
  The observed live daemon snapshot showed 413 MiB physical footprint versus
  3,208 MiB RSS; these are different measurements and must remain labeled.
- Worker task results/heartbeats report RSS for pool recycling. Selected debug
  paths report task wall time. MLX debug logging can report embedding wall time
  and Metal active/cache allocations. `GMAX_DEBUG`/`GMAX_VERBOSE` are off by default.
- Query logging is off by default and currently off. The CLI toggle is
  `gmax config --query-log on`; entries include elapsed time and may contain query,
  symbol and project text. It is not a process-resource monitor.
- The selected critical-only host policy deliberately omits aggregate process,
  free-memory and swap admission scans. Its null fields are expected. Changing
  that admission policy is not required to improve observability.
- Maintenance receipts record operation-specific elapsed time and read/write/
  reclaimed bytes. CPU user/system time, peak RSS and block-I/O counts exist in
  specialized test/soak wrappers, not routine production collection.
- Runtime logs generally rotate at 5 MiB with one previous file; rotation timing
  differs by producer. There is no unified age-based resource-history retention,
  production CPU-time series, continuous per-role memory series, or ongoing disk
  allocation/growth history for indexes, models, caches, logs and temporary files.

Original recommendations, later implemented in the isolated resource-history
candidate and now deferred pending performance acceptance:

1. A bounded, local resource-history stream, separate from raw query logging.
   Record process role/start identity, package/model profile, cumulative and
   delta user/system CPU time, labeled memory counters, queue/work/error counts
   and operation durations. Each worker/backend must report its own usage so
   short-lived children and Python work are not mistaken for daemon CPU time.
   Define CPU percentages explicitly; retain missing/platform-specific fields
   as unknown rather than substitute RSS for physical footprint or block counts
   for byte counts. Do not sum shared/unified memory into a misleading total.
2. Account for disk growth by category, distinguishing logical from allocated
   bytes. Prefer operation receipts and cached accounting, with bounded periodic
   inventory off the request path. Correlate growth, latency, fallback, recycle
   and restart events using run/operation identifiers. Avoid recursive disk scans
   for each request or status call.
3. Start with inexpensive counters around a 60-second cadence and retain the
   existing five-minute physical-footprint probe. Offer a finite diagnostic mode
   with faster samples, automatic stop and a size ceiling. Establish collector
   overhead before enabling new collection by default; it must not warm models,
   start daemons, trigger indexing or alter host admission.
4. Bound retention by age and bytes, with rollups and an explicit redacted export.
   Suggested design targets are 7–14 days and 50–100 MiB, subject to measured
   overhead. Omit raw query/content/path text from resource metrics by default;
   keep the existing query log a separate opt-in. No remote telemetry selected.

The most useful first implementation is CPU time plus per-role memory and disk
growth history correlated with work/restarts. Enabling verbose logs alone does
not provide it. Audit evidence is private at
`/private/tmp/gmax-observability-status-20261021.json`; no settings were changed.

## Resource history implementation plan — October 21

**Retained specification, not current execution.** The user subsequently authorized
implementation and review, then explicitly deferred the unresolved performance
item. Product source `477779b` is approved; isolated checkpoint `479eb23` and frozen
0.26.91 package are preserved. Overhead acceptance failed and no history release
was cleared. This collector is not included in delivered 0.26.92. The default-off
contract below stands if this work is reopened. Parent-model review and a valid
final qualification are still required; documentation reconciliation starts no
collector, model, experiment, reviewer or publication.

**Outcome:** explain which Gmax process used CPU/memory, which disk category grew,
and what work/restarts coincided with the change, over a bounded local history.
Keep resource statistics separate from query logging, ranking diagnostics and
host admission. This first version is a CLI/local-file feature, not a dashboard,
remote exporter, scheduled observer, model comparison or change to host policy.

### Defaults and controls

- Propose `resourceStats: "on" | "off"` in GlobalConfig, default **off** in
  development and release. An absent setting on upgrade stays off without
  rewriting config. Passing the overhead gate never enables history implicitly;
  it qualifies the feature for users who choose it. Invalid settings report a
  collection error and disable the new collector. Existing five-minute memory
  snapshots and worker recycling counters continue unchanged. Off adds no new
  periodic counters, disk walks, history files or collector timers. Add
  `gmax config --resource-stats on|off`; it changes no model/index identity and
  needs no daemon restart. `GMAX_RESOURCE_STATS=off` is a hard disable for the run,
  including diagnostic capture.
  Do not reinterpret `queryLog`, debug flags or critical-only policy as consent
  to different behavior.
- When history is explicitly enabled: cheap counters every **60 seconds**, existing daemon physical
  footprint every **five minutes**, plus bounded operation/lifecycle events.
  Reuse existing footprint/health results. No default process-table/cohort scan
  or extra worker/backend footprint probes. Never keep an idle worker/model
  alive just to collect a sample.
- Private local storage: `GMAX_HOME/resources/v1/`, directory mode 0700/file mode 0600;
  rotating append-only JSONL with a versioned schema. Retain at most **14 days
  or 100 MiB total**, whichever limit removes data first. The limit includes
  active/rotated files, disk-inventory metadata and captures. Use 5 MiB segments;
  age/byte pruning runs only when the existing writer is active, not in a new
  background service. Expired records are omitted from ordinary reads/exports;
  old files left while collection is off are pruned when the writer resumes or
  explicitly cleared. Report the actual covered interval when the byte ceiling
  shortens retention. Disabling collection preserves stored files for explicit
  inspection/clear; clearing removes only owned history files.
- Diagnostic mode is explicit: **five-second samples for ten minutes**, maximum
  requested duration 30 minutes, maximum capture 25 MiB inside the 100 MiB global cap.
  One capture per home; it returns an ID/deadline immediately, can be stopped,
  and stops automatically on deadline, size/resource limits, collector exit or
  user off. The capture command explicitly enables temporary collection even if
  ongoing history is off, without changing that preference. It returns to the
  previous off/on history mode when it ends. Issuing config off during capture
  cancels it even if the saved setting was already off. Faster self counters and
  owned-backend reports are opt-in; disk walks
  retain the same global budget and physical footprint keeps its five-minute
  cadence. Persist completion/aborted state so a restart does not silently resume
  or extend it. A diagnostic run ending returns to the baseline cadence.
- No raw queries, source text, symbol names, paths, environment values, hostnames
  or credentials in resource records. Use random run/operation IDs and per-home
  keyed project/store identifiers; never export the local key. File categories
  and bounded outcome codes replace paths/free-form error messages. Existing
  query logging remains separately opt-in. No network telemetry or automatic
  export is added.

### Measurements and their limits

Each record carries schema/type, UTC time, process-relative monotonic time,
sequence, run/process-start identity, role, package version, model/generation
profile and a source/sample-quality indicator. PID alone cannot identify a
process; a restart starts a new counter series. Each measurement has units,
sample time/age and known/stale/partial/unsupported/error state. Missing values
stay null with a reason, not zero. Wall-clock changes cannot create negative
CPU rates or reset capture deadlines.

1. **CPU:** self user/system cumulative CPU time and interval deltas for the
   daemon, live workers and owned Python embedding backend. Canonical unit is
   microseconds; CPU percent uses elapsed monotonic time and 100%=one core,
   allowing values above100%. Node/Python adapters validate their source units
   with model-free capability cases. Include thread CPU within each process,
   never recursively count child CPU again in the parent total. Capture a final
   report on graceful exit where possible; crashes/native stalls retain a last
   sample and an explicit unmeasured tail. Interval CPU during concurrent work
   is process-wide, not exact per-query CPU attribution.
2. **Memory:** labeled RSS, JS heap/external/ArrayBuffer, cached Lance bytes,
   existing daemon physical footprint, and owned-backend MLX active/cache/peak
   allocation counters where supported. Preserve each metric's scope and age.
   RSS, footprint and MLX allocations are distinct; do not sum them into
   supposedly unique physical memory on Apple unified memory. Report sampled
   maxima separately from any OS/framework lifetime peak. Default worker
   physical footprint remains unsupported rather than substituting RSS.
3. **Work:** queue length/wait time, active work, files/chunks/batches, successes,
   failures, cancellation/timeouts, retries, cache reuse/fallback, bounded stage
   wall times and lifecycle/recycle/shutdown reasons. Carry operation/request
   IDs through the existing daemon/worker/backend boundary. Record operation
   start/end and bounded minute summaries; coalesce repeated events instead of
   one unbounded record per token/chunk. Latency summaries include count and
   sample coverage; percentile aggregation must not average percentiles.
4. **Disk:** logical size and allocated-block estimates for indexes, metadata,
   model caches, logs, temporary/maintenance files and resource history itself;
   include completed inventory time/range/coverage and category growth between
   comparable inventories. Free-space readings and known maintenance receipt
   read/write/reclaimed bytes are separate fields. APFS compression/clones and
   hard links limit interpretation; allocated estimates are not a promise of
   uniquely reclaimable bytes. OS per-PID I/O byte attribution is outside this
   first version unless a separately validated source already exists. Node
   filesystem operation/block counts must never be relabeled as byte counts.

### Collection and ownership

- The existing daemon owns one bounded history writer for its home. Extend
  `resource-snapshot.ts`, daemon heartbeat/lifecycle and the worker IPC envelope
  with additive, optional resource data. Keep legacy `daemon.resources` output
  compatible; add a separate versioned history/capability summary. Mixed-version
  workers/backends report unsupported fields rather than fail ordinary work.
- Workers report self counters with existing result/progress messages, on a
  coalesced 60-second timer while already alive, and on orderly exit. Telemetry
  packets are distinct from task progress: they cannot reset task hard deadlines,
  idle-worker reap clocks or trigger scaling/initialization. A worker blocked in
  native code may miss reports; the parent records stale data and never waits
  indefinitely or substitutes a broad process sweep.
- Add an explicit cheap resource response to the already-owned MLX server,
  separate from model loading and its activity/idle timer. Bind samples to the
  manager's owner/start identity; model ID or port alone is insufficient. A
  missing/mismatched owner, old server or unavailable endpoint produces unknown
  data and no discovery/kill/restart. Metal allocation reads stay on the existing
  safe event-loop path without model evaluation/synchronization or new threads.
  Short owned maintenance helpers report available terminal counters/receipts;
  abrupt exit is partial. Do not instrument or start generative servers.
- CLI/MCP work using an existing daemon is correlated through additive request
  metadata. Direct in-process CLI/MCP work reports its own task-bound counters;
  idle thin MCP clients get no new periodic timer or collector process. All
  profile/home records remain separate. For standalone Gemma/external-store
  processes, use bounded per-run spool files with the same schema/limits and
  an atomic per-home byte reservation/retention protocol. No secondary daemon
  or unlocked competing append/prune writers. Acquire the short local writer
  lease or skip with an explicit dropped-record counter; readers never contend
  with store leases.
- Bound writer state to 2 MiB queued data and 16 KiB per record; bound open files
  and directory state. Writes/flushes are batched and asynchronous. Track dropped
  samples, overflow, write errors and coverage gaps. ENOSPC, permissions, a corrupt
  trailing record, a full queue or collector failure cannot fail indexing/search,
  extend task deadlines or cause unbounded retry. Respect existing fresh disk and
  quarantine policies; no new collection writes while mutation is denied. Cached
  history remains readable while paused/offline. Explicitly refuse symlink/path
  escapes and delete only owned resource files during retention/clear.
- Disk collection is incremental and off the request path: one inventory across
  all categories, at most 2000 entries or 100 ms of scheduling/work per minute,
  at most two outstanding filesystem operations/handles and2 MiB traversal state.
  Use directory iteration, not recursive `du`, and skip unmounted/external roots
  by default. An already registered local secondary root requires explicit
  diagnostic inclusion. Do not follow symlinks; bound inode-deduplication state
  and mark overflow/incomplete traversal. Target a completed inventory per hour
  when the tree fits the budget; otherwise expose partial coverage rather than
  publish an exact-looking total. Inventory is not an atomic filesystem snapshot.
  A filesystem call cannot always be cancelled: expire its result, schedule no
  overlapping replacement and report it stalled; a timeout is not proof the OS
  operation stopped. Status/search never wait for inventory.

### CLI contract

Proposed commands, to implement with help/JSON contracts:

```
gmax resources                         # cached latest values, age and coverage
gmax resources --since 24h --json       # bounded historical summary by role/category
gmax resources capture --duration 10m   # returns capture ID and deadline
gmax resources capture stop <id>
gmax resources export --since 24h --output ./gmax-resources.jsonl
gmax resources clear --before 7d        # explicit owned-history deletion
gmax config --resource-stats on         # opt in to ongoing local history
gmax config --resource-stats off
```

`resources`, `status` and export read cached/local history without model/daemon
startup, disk inventory or host scans. Query/export streams are bounded by the
retention ceiling; default export output limit25 MiB, explicit truncation/coverage
metadata, sanitized IDs and no key/raw path data. Capture uses the existing
permission-restricted local socket only if the selected home has an eligible collector. Otherwise
it reports unavailable; it must not boot one. Unknown CLI options/invalid durations
fail before any mutation. Capture may temporarily override the saved history-off
preference; environment hard-disable/quarantine still refuses it. Stop/off cancels
capture without clearing safety state or enabling ongoing history. The history
command reports last known writer health, dropped records and data age even if
the daemon has exited. First-version capture targets the primary daemon home;
standalone profiles retain baseline/task-bound records but report capture
unavailable rather than create another service. No MCP tool or web dashboard is
required for this version.

### Implementation boundaries

Keep the change in an isolated checkout from accepted HEAD so existing evaluation
seams and unrelated Depot edits cannot enter the release. Expected touch points:

- New `src/lib/resources/` modules for schema, self counters, bounded writer/
  reader, capture state and incremental disk inventory; extend rather than
  replace `src/lib/utils/resource-snapshot.ts`.
- `daemon.ts`, `ipc-handler.ts`, `mlx-server-manager.ts` and
  `operation-coordinator.ts` for lifecycle, cached summaries, validated capture
  controls and work IDs. Instrument the existing CLI/MCP request boundaries for
  context, without another MCP tool or collection-driven autostart.
- Worker `process-child.ts`/`pool.ts` and optional metadata through worker/MLX
  client boundaries; preserve response compatibility and task semantics.
- `mlx-embed-server/server.py` plus a stdlib-only resource adapter testable
  without loading a model; inject optional Metal counters only once the normal
  backend already owns a loaded runtime. Consume existing maintenance receipts;
  unavailable native-helper CPU/I/O remains explicitly partial. Do not add a
  native instrumentation dependency merely to make a field non-null.
- New `src/commands/resources.ts`, command registration, `commands/config.ts`,
  `index-config.ts` and additive `commands/status.ts` fields. New behavior tests
  use isolated homes/tiny owned children and reject foreign process signals/IPC.
- Packaged documentation explains units/defaults/caps and installed CLI behavior.
  Preserve the existing debug/query logs and safety policies.

### Ordered work and acceptance

1. **Contract/writer first.** Define canonical units, quality states, process and
   operation identities, privacy fields and configuration precedence. Implement
   bounded JSONL writer/readers, reservation/rotation/retention, monotonic capture
   lifecycle and cached status. Use fake clocks/temp homes for clock rollback,
   restart/PID reuse, mixed versions, truncation, corruption, concurrent writers,
   cap exhaustion, permission/ENOSPC and symlink cases. Assert disabled/inspection
   paths create no collector/files/processes and cannot touch the primary store.
   Test absent config on upgrade, explicit enable/disable, capture while history
   is off, unchanged saved preference, return to the prior mode, hard-disable
   precedence and config off cancelling an already-off preference's capture.
2. **Counters and work correlation.** Wire Node daemon/workers, owned Python MLX
   and bounded helper completion, plus direct CLI/MCP task-bound reporting.
   Use model-free ASGI and tiny child fixtures, not model loads. Test CPU units,
   monotonic deltas/deduplication, missing exits/stale reports, worker idle reaping,
   unchanged progress/hard deadlines, backend owner mismatch, unchanged model idle
   timeout and capture autostop after blocked/timed-out reporters. Record actual
   partial coverage, not invented complete cohort totals.
3. **Disk and CLI.** Add incremental category inventory and receipt accounting,
   then the commands above. Test changing trees, sparse/hard-linked files,
   unsupported allocation fields, deep/huge directories, slow/missing/external
   roots and cancelled work under global budgets. Verify bounded readers,
   sanitized exports, complete/incomplete growth comparisons and offline reads.
   Do not run a manual production prune/rebuild or inventory every user directory.
4. **Overhead gate before release.** Compare collection off/on using the same
   model-free idle and synthetic indexing/search workload, three paired runs of
   each, two minutes per mode per pair (24 minutes measured, 30 minutes total
   wall budget including setup). Synthetic embeddings and temporary-store
   requests exercise actual collector/queue/store paths without model loading;
   this qualifies collector overhead, not production model latency. Compare the
   actual collector plus application costs, not serialization alone. Target baseline
   incremental CPU <= 0.5% of one core, active-work p95 latency regression <= 3%,
   and collector-owned retained state <= 16 MiB (queue <= 2 MiB). Report heap/RSS and
   available physical-footprint deltas with attribution limits. Five-second
   diagnostic capture targets <= 1% incremental core CPU under the same fixture;
   it must honor duration/byte limits during a separate <= 10-minute model-free
   case. At two 100 MiB/25 MiB boundary fixtures, assert storage never exceeds the
   reserved cap, including rotation/temp/spool files. Measurements with excessive
   noise or incomplete accounting do not pass; fix the collector/reduce optional
   work or leave the feature unreleased and report the unresolved gate. The
   qualified feature still defaults off. Do not silently relax
   budgets or repeat unbounded observations.
5. **Review and deliver.** One owner plus independent parent-model review of the
   exact final candidate; request a reviewer only under applicable authorization.
   Run changed-code tests/typechecks and required local release/package/security
   checks. Verify Mac behavior and Linux adapters through model-free fixtures;
   unsupported physical-memory counters stay explicit, and untested OS behavior
   is not claimed accepted. Then publish/install one accepted archive through
   the established local path, preserve both Node installations/existing client
   scopes/Small default/index identity/two-worker/critical-only settings, and
   verify an additive live sample/config off/on plus installed offline export.
   No new Gemma/summarizer load or host-policy change is needed. GitHub Actions
   remains disabled. For npm MFA, give a fresh link immediately or the exact
   terminal command; do not use the agent's embedded browser or repeat an expired
   link. Include schema, defaults, bounds, units, privacy and failure coverage in
   packaged documentation and the final source/artifact proof.

**Completion:** exact source/package is accepted and delivered; baseline data
and finite capture can explain a synthetic CPU/memory/disk-growth episode across
worker restart without double-counting or exposing text/paths. Coverage, overhead,
retention and unavailable fields are visible. Any unmet gate remains explicit;
passing source tests alone is not historical-runtime acceptance. Implementation,
review delegation, measurements and release are future execution steps, not work
performed by this planning turn.

## Work outside the execution queue

These retain their evidence and reopen conditions. They are neither scheduled tasks
nor excuses to delay A. Opening one requires a concrete selected outcome and must
replace an existing milestone or follow its closeout; it must not create another
parallel omnibus plan.

| Area | Disposition and reopen condition |
| --- | --- |
| Watcher event-drop cause | Recovery/diagnostics are shipped. The Linux causes (vanished-folder subscribe failure, unwatched new folders, silent inotify overflow, the separate subscription ignore list) are owned by [gmax-watcher-correctness.md](gmax-watcher-correctness.md). No new watcher migration. |
| Native/host long-cycle memory | Historical attribution is incomplete. A reproducible Gmax-owned allocation defect belongs in B; unrelated host behavior remains reference evidence. No daily sampling task or new soak is scheduled. |
| Lower-priority performance | Nested class/method chunk duplication; embedding overlap/batching/reranker bucketing; repeated file classification; quadratic chunk splitting; row hydration; duplicate response serialization; blocking housekeeping process checks; graph N+1 lookups. Select only for a concrete cost relevant to A/B or after this plan closes. |
| Agent formatting | Not-found recovery already shipped. Additional error/output-contract coverage requires a demonstrated inconsistency; no blanket snapshot suite is scheduled. |
| Embedded languages | SQL skeleton MVP already shipped. Broader GraphQL/CSS/template symbol support requires a concrete corpus failure. |
| Relevance research | The bounded Mac EmbeddingGemma comparison is selected above. PPR/k-hop candidate recovery, graph-distance reranking, static expansion, generated hypotheses, semantic cache, seeded/hot-cold indexing and Merkle/chunk invalidation remain unselected and gated by archived evidence/fixture thresholds. Local model startup still follows the repository's explicit in-the-moment authorization rule; this planning turn loads none. |
| MCP protocol additions | Catalog hints, progressive discovery, Tasks and subscriptions require a real supported client workflow. Keep local STDIO; no speculative transport or protocol work. |
| Shared watcher | An independent package is optional. Watching stays in Gmax unless deliberately extracted; a downstream developer tool cannot be a dependency. |
| Embedding migration | Zero-downtime staging/cutover is unimplemented and deferred until a superior model, table layout/granularity and capacity are chosen. Archiving the former plan does not ship migration. |
| Depot/account reporting | Platform owns vaulted credentials, account usage and provider integration. Gmax's two existing uncommitted generic collector edits are preserved for disposition with that handoff; they are not a delivered provider integration or a new Gmax runtime milestone. |

## Execution and closure rules

- The repository [review and verification budget](../../AGENTS.md#review-and-verification-budget)
  supersedes older blanket independent-review language in this plan. Prior review
  records are evidence, not instructions to restart review after each correction.
- One current milestone, one owner and one finite acceptance contract. No new plan
  for each diagnosis, test pass, package step or observation window.
- Implement, run focused checks within that budget, release/install when selected and close the delivered
  work. Source-only progress is not delivery. Record blocked portions explicitly.
- Run the selected focused checks once within the root budget. Additional runs
  require the user's instruction. Cancel unchanged automatic-cleanup/timing observations.
- Fix a shipping failure before publication; CI does not monopolize execution or
  block independent implementation work authorized by the user. Documentation-only replanning
  does not require native builds, runtime probes, storage operations or model loads.
- Preserve critical-only host policy, the small GPU model, maximum two workers,
  client settings and live sessions. No manual production prune/rebuild or full-table
  compaction is part of this replan.
- Update this plan and the short orientation when a milestone delivers. Archive this
  plan only after its selected deliverables close, or with an explicit transfer of
  every remaining item. Archiving a record is never evidence of a completed repair.

## Version History

- **2026-12-16T03:37:26Z** Status: in-session → active — The three-way comparison found conflicts and distinct documents on each source. A legacy MCP process held the source again. No live enrollment.
- **2026-12-16T03:31:05Z** Started (active → in-session).
- **2026-12-16T03:24:17Z** Status: in-session → active — The separate encrypted restore passed full readback and closed on the Pro. Its encrypted components matched afterward. Active writers still prevent clearance of the ordinary stores.
- **2026-12-16T03:19:35Z** Started (active → in-session).
- **2026-12-16T02:02:36Z** Status: in-session → active — Touch ID and disposable Secure Enclave recovery passed on the Pro. The revised restore launcher passed on a disposable encrypted image. The live scanner still reports writer markers.
- **2026-12-16T01:57:48Z** Started (active → in-session).
- **2026-12-16T00:35:04Z** Status: in-session → active — Protected P3 embedding, document access and refresh passed on synthetic data. Live store coverage, Mac authentication and recovery still block private enrollment.
- **2026-12-16T00:21:47Z** Started (active → in-session).
- **2026-12-15T23:51:50Z** Status: in-session → active — The staged private owner passed synthetic read-only search with Granite and OCR. The separate native scanner detected unresolved writer markers on the live host. Ordinary deployment remains unchanged.
- **2026-12-15T23:36:59Z** Started (active → in-session).
- **2026-12-15T23:20:29Z** Status: in-session → active — Recorded P3 PDF helper denial, cancellation and recovery results. No real health files or installed system programs changed.
- **2026-12-15T23:20:19Z** Started (active → in-session).
- **2026-12-15T23:13:35Z** Status: in-session → active — Recorded synthetic CLI fallback, override and interrupted keyword refresh results. No health files were accessed.
- **2026-12-15T23:13:26Z** Started (active → in-session).
- **2026-12-15T23:08:30Z** Status: in-session → active — The corrected native CLI and the encrypted Git fixture passed on P3. No health data was indexed.
- **2026-12-15T23:08:20Z** Started (active → in-session).
- **2026-12-15T22:22:51Z** Status: in-session → active — The disposable index was written. A symbol lookup failed before the Git test mount started. The launcher now preserves the CLI name.
- **2026-12-15T22:22:45Z** Started (active → in-session).
- **2026-12-15T21:54:42Z** Status: in-session → active — Recorded synthetic same-login denial and cleanup results on P3. No real documents were used.
- **2026-12-15T21:54:32Z** Started (active → in-session).
- **2026-12-15T21:50:51Z** Status: in-session → active — The system-managed fixture passed syntax checks. The administrator prompt expired before unit launch.
- **2026-12-15T21:50:51Z** Started (active → in-session).
- **2026-12-15T21:32:33Z** Status: in-session → active — Linked Phase 1 refusal and cleanup evidence.
- **2026-12-15T21:32:20Z** Started (active → in-session).
- **2026-12-15T21:15:05Z** Status: in-session → active — Linked the P3 same-login isolation and recovery plan.
- **2026-12-15T21:14:53Z** Started (active → in-session).
- **2026-12-15T20:38:18Z** Status: in-session → active — Linked the latest synthetic results to the private index and PDF plans.
- **2026-12-15T20:38:18Z** Started (active → in-session).
- **2026-10-29T14:39:55Z** Status: in-session → active — Docs-only quiet-P3 recenter; source repairs afb8dda/4434ed5 complete but unexercised. WOL closure proposed next; remote embedding/Mac agents remain unstarted.
- **2026-10-29T14:35:41Z** Started (active → in-session).
- **2026-10-29T14:20:20Z** Status: in-session → active — Canonical guard process-metric repair source-complete; no runtime verification or WOL retry. Existing limits and failed historical receipts preserved.
- **2026-10-29T14:17:30Z** Started (active → in-session).
- **2026-10-29T13:07:41Z** Status: in-session → active — Remote background embedding plan prepared; no implementation or new runtime work selected.
- **2026-10-29T13:03:50Z** Started (active → in-session).
- **2026-10-29T12:25:18Z** Status: in-session → active — Owned-cgroup guard/policy and110P3/plugin handover complete; selected core8 config/direct list confirmed, active parent329/full28 pending normal supported MCP reconnect. No extra tests/compile/pack/publication or forced refresh.
- **2026-10-29T12:09:03Z** Started (active → in-session).
- **2026-10-29T11:58:26Z** Status: in-session → active — Read-only guard semantics diagnosis complete: global allocation proxy mismatches owned spill; first-trigger overwrite proven. Narrow job-cgroup/host-safety correction proposed only; no source/contract/runtime changes or retry.
- **2026-10-29T11:56:39Z** Started (active → in-session).
- **2026-10-29T11:33:14Z** Status: in-session → active — Bounded read-only P3 swap investigation complete; host metric valid, current holders/counters recorded, historical attribution unavailable. No deployment/guard retry or host changes.
- **2026-10-29T11:32:03Z** Started (active → in-session).
- **2026-10-29T10:57:34Z** Status: in-session → active — 110 published once with fresh passing pack guard; later P3 staging zero-swap guard failed160866304bytes. Live109/core unchanged, no automatic retry or republish.
- **2026-10-29T10:43:38Z** Started (active → in-session).
- **2026-10-29T10:40:37Z** Status: in-session → active — Approved MCP/cleanup delivery stopped on actual final zero-swap guard failure; compiler exit0 is not a passing guarded result. Candidate and receipts retained; no automatic retry/publication.
- **2026-10-29T10:36:46Z** Started (active → in-session).
- **2026-10-29T10:23:52Z** Status: in-session → active — Selected deterministic write-table cleanup complete locally; source/diff inspection only, no execution or release. Umbrella remains active.
- **2026-10-29T10:20:38Z** Started (active → in-session).
- **2026-10-29T08:54:45Z** Status: in-session → active — 109 whole selected batch published once with verification-only recovery; P3/hook refresh/direct MCP verification complete. Standard registration repaired; active provider still lacks Gmax pending session reload. No new work.
- **2026-10-29T08:27:09Z** Started (active → in-session).
- **2026-10-29T07:43:28Z** Status: in-session → active — Final local upgrade/discovery integrated, including Claude config-home fix. Final guarded production compile passed; earlier swap refusal retained. Zero tests/runtime/activation; no publication.
- **2026-10-29T07:36:24Z** Started (active → in-session).
- **2026-10-29T07:22:46Z** Status: in-session → active — Stable Lance upgrade complete locally: coherent SDK/native0.40 and Python13; one guarded production compile passed; no tests/native execution/publication.
- **2026-10-29T07:17:23Z** Started (active → in-session).
- **2026-10-29T06:40:55Z** Status: in-session → active — Corrected Platform three-case execution stopped by unchanged daemon-RSS watermark; clean owned exit, empty checkpoint/no complete rankings, attempted-search count unknown. No retry or budget reuse, fix/test/compile/release. Umbrella stays active; original Gmax records preserved.
- **2026-10-29T06:36:59Z** Started (active → in-session).
- **2026-10-29T06:27:31Z** Status: in-session → active — Three-case quality batch stopped before search: selected Gmax root unregistered on serving P3; only Platform registered. Three labels locked, zero search calls; evidence and owned cleanup retained. No patch/test/compile/release or indexing; umbrella remains active.
- **2026-10-29T06:22:09Z** Started (active → in-session).
- **2026-10-29T05:31:08Z** Status: in-session → active — Ratified save-coalescing batch shipped0.26.108/source2ebdb62:15 focused cases passed once, one guarded production compilation/package, one publication and normal P3 ready/open/active handover; final records/reconciliation complete in the same owner turn. No profile/new measurement; umbrella remains active.
- **2026-10-29T05:12:23Z** Started (active → in-session).
- **2026-10-29T04:09:47Z** Status: in-session → active — Selected soft inferred-definition fix complete locally, not released: source, one existing assertion and docs finished; sole guarded production compilation passed; zero tests/runtime relevance checks. Umbrella remains open; no saved prompt consumed.
- **2026-10-29T04:07:17Z** Started (active → in-session).
- **2026-10-24T03:08:52Z** Status: in-session → paused — User stopped added verification and assigned release to another session. Depot build lq0xk85hhp is canceled before tests; no active jobs at recorded observation. Gmax remote execution is prohibited without explicit approval; local-only rule and repo Depot CLI deny settings added. No release or checks queued here.
- **2026-10-24T02:56:00Z** Started (active → in-session).
- **2026-10-24T02:56:00Z** Status: paused → active.
- **2026-10-24T02:53:20Z** Status: in-session → paused — Linux package consumer acceptance passed all stages in 1 test invocation against exact 0.26.97 archive. One builder-only libatomic setup failure preceded test startup. Full local release qualification remains outstanding; nothing published or installed.
- **2026-10-24T02:45:53Z** Started (active → in-session).
- **2026-10-24T02:45:53Z** Status: paused → active.
- **2026-10-24T02:29:03Z** Status: in-session → paused — Candidate built; sole consumer acceptance run stopped at private-registry/host-client admission. Retained exact archive and unexecuted clean-host packet; next assignment gets one fresh qualification run. No publication or installation.
- **2026-10-24T02:00:40Z** Started (active → in-session).
- **2026-10-24T02:00:40Z** Status: paused → active.
- **2026-10-24T01:52:34Z** Status: in-session → paused — Linux native qualification passed 22 normal and 4 fault cases in 1 run. Matching source-identical Darwin/Linux artifacts passed both existing assembly/preparation gates and refreshed the source cache; stale cache preserved byte-for-byte, installed runtime unchanged and Mac active. Permanent runtime package integration, release and installation remain open.
- **2026-10-24T01:26:09Z** Started (active → in-session).
- **2026-10-24T01:26:09Z** Status: paused → active.
- **2026-10-24T01:21:24Z** Status: in-session → paused — Mac restored through qualified one-time native recovery: version 5600 preserved, zero data/index writes, active daemon/MLX/indexing and semantic read accepted. Native source fix passes 22 shipping and 4 fault cases on Darwin in 1 invocation. Permanent bundle update remains open for Linux qualification and matching artifacts; installed release unchanged.
- **2026-10-24T00:54:46Z** Started (active → in-session).
- **2026-10-24T00:54:45Z** Status: paused → active.
- **2026-10-24T00:20:53Z** Status: in-session → paused — Mac baseline step 1 remains partial: isolated installed Granite Metal/ColBERT CPU profiling passed in 1 test invocation; one native recovery operation refused a protected historical orphan receipt after later table writes. Receipt/config/registry retained and bounded read-only service restored. Native source/artifacts unchanged.
- **2026-10-24T00:15:46Z** Started (active → in-session).
- **2026-10-24T00:15:45Z** Status: paused → active.
- **2026-10-23T08:09:03Z** Status: in-session → paused — P3 CPU installation and bounded acceptance complete on existing user 0.26.96; normal Small/CPU/one-worker account and models prepared, no real projects added, all test processes stopped. Resource statistics stays on hold; GPU work remains optional; queued hint trim preserved.
- **2026-10-23T07:54:44Z** Started (active → in-session).
- **2026-10-23T07:54:44Z** Status: paused → active — User selected P3 CPU installation and bounded acceptance. Resource-statistics work stays on hold; other queued work is preserved.
- **2026-10-22T07:46:47Z** Status: in-session → paused — MCP context fix0.26.94 delivered: review/tests/archive/registry/provenance/three installations/two plugin scopes/live handover accepted. Reviewed CI timeout fixa8b3617 passes verification-only recovery39734613010. Resource statistics remains on hold; P3 machine/access readiness is verified; Linux installation is not yet selected.
- **2026-10-22T06:04:49Z** Started (active → in-session).
- **2026-10-22T06:04:49Z** Status: paused → active — User selected narrow MCP context packing repair. Only that item resumes; resource statistics remains explicitly on hold.
- **2026-10-22T05:58:26Z** Status: partial → paused — User put resource statistics on hold. Preserve approved0d5282c and all timing/regression evidence; no further investigation or release. Linux deployment separately awaits machine/access; other enhancements optional.
- **2026-10-22T05:55:47Z** Status: in-session → partial — Reduced sampler0d5282c source-approved; exact smoke and six-case diagnostic complete. Functional cadence/capture pass; off/off p95 varies40.7%, overhead remains unqualified. Original regression open; no release/integration selected.
- **2026-10-22T05:06:11Z** Started (active → in-session).
- **2026-10-22T05:06:11Z** Status: partial → active — User agreed to a smaller first resource-history version: reuse reviewed pieces, periodic CPU/memory sampling, bounded local history and timed capture; omit detailed operation tracking and measure overhead in isolation.
- **2026-10-22T03:50:54Z** Status: in-session → partial — 0.26.93 ownership repair published, byte/provenance verified and installed; trusted publishing and verification-only run 39718868523 pass. Repair closed. Resource history stays open/deferred; Linux pending actual machine/access.
- **2026-10-22T02:58:58Z** Started (active → in-session).
- **2026-10-22T02:58:58Z** Status: awaiting → active — Repairing the disabled trusted-publication path after the user rejected the stalled manual publishing flow; release-only, no push/PR CI.
- **2026-10-22T01:55:44Z** Status: in-session → awaiting — Reviewed0.26.93 installed and serving; both native/plugin/runtime acceptance gates pass. Publicnpm publication alone waits for user authentication; no active publication request.
- **2026-10-22T01:51:26Z** Started (active → in-session).
- **2026-10-22T01:51:26Z** Status: awaiting → active — Public publication waits for npm authentication; proceeding with the already reviewed local installation and live verification.
- **2026-10-22T01:39:23Z** Status: in-session → awaiting — Exact source approved and all archive gates passed; npm publication waiting for browser MFA. Registry verification, installation and live handover remain.
- **2026-10-22T00:53:50Z** Started (active → in-session).
- **2026-10-22T00:52:08Z** Status: in-session → active — User requested process-ownership repair plan. Chosen minimal removal of unsafe global startup kills, registry-only takeover and raw-PID restart fallback; preserve home-specific cooperative shutdown, bounded exit/refusal, concurrent-successor adoption and owned-child cleanup. Exact file/test/failure/release contract saved. Planning only; no implementation, agent, model or service started.
- **2026-10-22T00:50:00Z** Started (active → in-session).
- **2026-10-21T23:59:24Z** Status: in-session → active — Necessity audit complete across194 doc records, live plan, historical suggestions/limitations, root docs and source markers. General document search delivered; invented helper/ignore/3-of-3 rollout withdrawn. Exact installed simulation confirms one current process-ownership bug with zero real signals. Resource statistics stay deferred; Linux is separately pending; all other enhancements optional. Six docs reconciled; validation clean; no product/runtime changes.
- **2026-10-21T23:55:03Z** Started (active → in-session).
- **2026-10-21T23:52:01Z** Status: in-session → active — User steered back to document search. Recorded concrete proposal: exact .gmaxignore rules, normal watcher coverage, bounded repository passage-search helper, three fact-bearing answer checks, and stale/deleted/unavailable acceptance. Linux-switch suggestion not selected. Planning only.
- **2026-10-21T23:50:55Z** Started (active → in-session).
- **2026-10-21T23:23:56Z** Status: in-session → active — Documentation reconciled against final 0.26.92 proof: release/install/auth closed; C partial with 1/3 coverage and exact next scope decision; D after C; resource history deferred; C1/C2 unselected. Old checkpoint directives explicitly historical. Both orientation docs agree; no runtime/index/config changes.
- **2026-10-21T23:21:16Z** Started (active → in-session).
- **2026-10-21T23:18:56Z** Status: in-session → active — Delivered0.26.92: reviewed source/tag, public registry archive SHA256 verified/latest, both Node roots324files/native checks, existing Claude scopes15files, ready active daemon71807 and fresh expected document pointer. Settings/unrelated/deferred resource evidence preserved. Coverage remains1/3; narrow two-doc coverage decision is next, resource performance stays deferred.
- **2026-10-21T23:09:56Z** Started (active → in-session).
- **2026-10-21T23:09:55Z** Status: awaiting → active — User reports publication MFA completed; resume owned publish and verify registry before installation.
- **2026-10-21T23:08:46Z** Status: in-session → awaiting — Manual login verified; owned exact-tarball publish remains alive awaiting user publication MFA. No registry acceptance or install claimed.
- **2026-10-21T23:08:22Z** Started (active → in-session).
- **2026-10-21T23:08:21Z** Status: awaiting → active — User completed manual npm login; verified reoiv. Exact reviewed 0.26.92 publication is running and awaiting its separate fresh publication MFA.
- **2026-10-21T22:40:05Z** Status: in-session → awaiting — Final document-readiness0.26.92 candidate3b2d52f is parent-model approved;2417tests/types/security and exact324-file consumer/native/prune/bounded gates pass. Ready tarball SHA2568a36930e7504bc6f104fd5f08522a3c4d04bca5ae807da8af76069a5cc539166. npm E401 requires fresh browser login; owned PTY95769 waits. No publication/install/startup yet; resource-history remains open/deferred.
- **2026-10-21T07:27:59Z** Started (active → in-session).
- **2026-10-21T07:26:51Z** Status: in-session → active — Revised resource-history plan after user questioned default-on: new history defaults off in development/release/upgrades; explicit on enables ongoing history. Timed capture may temporarily collect while history is off and restores prior mode without editing the preference; env hard-disable and quarantine still apply. Existing memory snapshots unchanged. Overhead gates qualify opt-in behavior before release, never enable it automatically. Planning only; validation clean, no runtime/config changes.
- **2026-10-21T07:25:32Z** Started (active → in-session).
- **2026-10-21T07:24:04Z** Status: in-session → active — Resource-history planning complete at user request: schema/CPU/per-role memory/disk/work contracts,60s baseline and existing5min footprint,14day/100MiB retention, finite5s diagnostic capture, privacy/ownership/failure limits, CLI and five ordered execution gates. Default-on requires measured overhead acceptance. First future implementation unit is contract/writer/readers/capture lifecycle in isolated checkout. Documentation validation clean; no implementation/model/process/config change or agent delegation in this planning turn. C1/C/D separate.
- **2026-10-21T07:13:54Z** Started (active → in-session).
- **2026-10-21T07:06:41Z** Status: in-session → active — Optional Gemma0.26.90 delivered at86042c9: parent-model review, bounded real-model integration and exact registry archive accepted; both Node roots/all324 files and both Claude scopes/all15 files verified; native/ranking checks pass. Ready active daemon10475 serves Small/GPU with2 worker threads, critical-only protection and settings preserved; Gemma stopped. Resource-statistics audit/recommendations complete; telemetry implementation remains unselected. C1/C/D separate.
- **2026-10-21T06:01:08Z** Started (active → in-session).
- **2026-10-21T06:01:08Z** Status: awaiting → active — User authorized one parent-model reviewer and the new ten-minute bounded Gemma integration test. Review exact candidate first, then execute after findings are resolved. Also audit existing CPU/memory/disk observability and recommend historical debugging statistics; no telemetry change selected yet.
- **2026-10-21T05:59:35Z** Status: in-session → awaiting — Ranking 0.26.89 is published, registry-byte-verified, installed in both Node roots/plugin scopes and active on ready daemon18639 with Small/settings/protection preserved. Optional Gemma candidate92b1114/0.26.90 is isolated, unmerged/unpublished;2408 source tests, both typechecks, audits/build/native/packed-consumer and synthetic profile acceptance pass. Await authorization for a parent-model reviewer and a new ten-minute bounded real-backend integration test; no Gemma model loaded for this candidate. Existing evaluation/Depot work preserved.
- **2026-10-21T04:48:37Z** Started (active → in-session).
- **2026-10-21T04:41:38Z** Status: in-session → active — Selected steps1-3 complete: trace audit, focused artifact-prior correction and four paired passes on30 independently reviewed fresh questions. Strict Recall@10 Small70.0→76.7%, Gemma70.0→83.3%; both MRRs improve, no lost hits. Fresh correction and Gemma-vs-Small point-estimate gates pass with uncertainty. User-approved swap baseline only; original ceilings/deadline retained. Peak combined1.70GiB, zero swap growth; all owned models exited, live hashes/ports unchanged.83 distinct focused tests plus targeted follow-up checks/typechecks pass; report-label corrections preserve all numerical results. No release/promotion selected; broader delivery remains open.
- **2026-10-21T04:33:43Z** Started (active → in-session).
- **2026-10-21T04:33:43Z** Status: awaiting → active — User approved a fresh swap baseline for the prepared query-only Small/Gemma comparison; retain all other limits and original deadline.
- **2026-10-21T04:26:15Z** Status: in-session → awaiting — Selected ranking follow-up: trace audit and focused artifact-prior candidate complete; 83 focused tests, both typechecks and scoped checks pass. Final30 source-only questions accepted by independent Opus review against old holdout and all40 development cases; execution-manifest-v2 frozen. Fresh Small/Gemma comparison refused before any model load because host swap exceeded original512MiB growth guard. No budget reset, fresh results, release, live config/service/index changes. Await host admission or explicit budget amendment; original deadline retained.
- **2026-10-21T04:06:08Z** Started (active → in-session).
- **2026-10-21T04:02:02Z** Status: in-session → active — Authorized Mac MLX evaluation completed: six paired passes over 12,717 frozen chunks, 30 unique questions and 6 separate probes. Gemma passed 16-input FP32 parity and memory qualification; full Recall@10 70.0% versus Small 66.7% / Standard 70.0% misses +5pp replacement gate, so retain deployed Granite Small. Gemma peak sampled candidate footprint 2.27 GiB; coincident candidate+runner 3.25 GiB. All 360 dense/full samples valid, repeats identical, 47.8 min / 11.08 GiB. Report and execution-manifest-v4 preserve raw evidence and ranking-loss caveats. 130 focused TS and 10 Python tests plus both typechecks pass. Protected live files/port owners and frozen inputs unchanged; owned model processes stopped. Existing delivery handoff and Depot edits preserved; no promotion or further host work.
- **2026-10-21T03:01:38Z** Started (active → in-session).
- **2026-10-21T02:58:56Z** Status: in-session → active — Mac-only text-only MLX BF16 evaluation replanned at user request. Existing specification and sole plan now reference mlx-execution-plan-v2.json: pinned conversion/runtime, byte-preserving text artifact, supervised import/load/idle/batch 1/8/16 memory, 16-input FP32 reference parity, Granite runtime controls and actual full-gmax qualification before paired GPU measurements. Original frozen artifacts and protected live files unchanged; 30 questions/6 probes retained. Runlist check: 0 errors/warnings. Planning only; no model load, tensor download, dependency install or runtime implementation. Empty interrupted reference venv disclosed; separate delivery handoff and Depot edits preserved.
- **2026-10-21T02:49:33Z** Started (active → in-session).
- **2026-10-21T02:49:32Z** Status: awaiting → active — User selected planning for text-only MLX BF16 on this Mac after pausing the CPU-first execution. Reconcile the supporting evaluation specification and preserve the frozen corpus/labels; no inference or production changes in this planning turn.
- **2026-10-21T02:36:40Z** Status: in-session → awaiting — Mac-only EmbeddingGemma Phase 1 inputs prepared in docs/measurements/embeddinggemma2-eval-20261021-mac-01/manifest.json: 734 committed source/policy files, 12,717 frozen chunks, 30 fresh source-adjudicated questions and 6 separate probes. Source/fixture/chunk validation and runlist check pass. Labels are single-author; no candidate scores, dependency installation or model execution. Live config, safety-marker existence and port ownership match preflight. Await explicit in-the-moment approval for the proposed text-only CPU/FP32 loads under the 6 GiB candidate-process and 8.5 GiB experiment ceilings before completing Phase 1 admission and implementing the bounded adapters. Existing delivery scope, separate pending handoff and unrelated Depot edits preserved.
- **2026-10-21T02:17:20Z** Started (active → in-session).
- **2026-10-19T22:37:00Z** Status: in-session → active — User clarified package exemption. Reviewed and archived the October 14 Gmax stop under current noncritical pressure; normal IPC handover now serves 0.26.88. Live G2 trace metadata verified within all limits. Critical-only/two-worker/small-GPU settings unchanged; C1 and C/D remain separate.
- **2026-10-19T22:34:15Z** Started (active → in-session).
- **2026-10-19T22:24:42Z** Status: in-session → active — G2 0.26.88 published, registry-byte-verified and installed in both runtimes/plugin scopes; 239 targeted source tests, typechecks and real installed G2 checks accepted. One intermittent watcher failure retained alongside diagnostic pass of original assertions. Live activation deferred by preserved host quarantine; C/D/context remain separate.
- **2026-10-19T21:54:24Z** Started (active → in-session).
- **2026-10-19T21:51:43Z** Status: in-session → active — 0.26.87 published, registry-byte-verified and installed in both runtimes/plugin scopes; actual installed trace checks pass. Live daemon activation deferred by preserved host quarantine. Current release review complete; C/D and separately selected follow-on work remain open.
- **2026-10-19T21:21:23Z** Started (active → in-session).
- **2026-10-19T21:19:31Z** Status: in-session → active — G1 implemented with three approved agents and source-qualified after root integration: 182 distinct targeted tests, source/test typechecks, independent review and scoped lint/format acceptance; one existing lint warning. Source evidence hashed; publication/install pending CI/release review. No live runtime/index/model/CI changes.
- **2026-10-19T21:10:26Z** Started (active → in-session).
- **2026-10-19T21:08:58Z** Status: in-session → active — G1 trace evidence/coverage planning and implementation preparation complete: contract, compatibility, file ownership, work order, fixture boundaries and readiness preflight saved. No runtime source implementation or tests run; resume handoff updated to the selected G1 work.
- **2026-10-19T21:04:59Z** Started (active → in-session).
- **2026-10-19T20:58:17Z** Status: in-session → active — Approved three-agent gmax improvement review complete and reconciled: trace-first evidence/coverage contract, separate hard-bound prerequisite, shared CLI/MCP context composer, and independent acceptance protocol recorded. Source/design review only; no implementation, tests, benchmark, index or runtime change. CI/release review remains next.
- **2026-10-19T20:54:49Z** Started (active → in-session).
- **2026-10-19T20:25:18Z** Status: in-session → active — Maximum-capability GPU research complete: recommend RTX PRO 4000 Blackwell SFF 24 GB with single x16 riser 5C51D95675, subject to arrival inspection. Lenovo power/installation diagrams and current retail alternatives checked. No purchase or runtime change.
- **2026-10-19T20:25:17Z** Started (active → in-session).
- **2026-10-19T20:18:46Z** Status: in-session → active — Exact incoming MPN identified as 30J5005MUS from eBay item 117469699031. Model-specific Lenovo PSREF specifies no discrete GPU and a 330 W adapter; update D for optional add-in upgrade, with actual open-box contents/riser unverified. No purchase or runtime change.
- **2026-10-19T20:18:45Z** Started (active → in-session).
- **2026-10-19T20:14:50Z** Status: in-session → active — October 19 planning complete: add D after C for Linux CPU commissioning, hardware decision and conditional CUDA support. Incoming GPU/VRAM are unknown and may be absent. No implementation, purchase, model load or CI change performed.
- **2026-10-19T20:13:02Z** Started (active → in-session).
- **2026-10-10T10:13:41Z** Status: in-session → active — Milestone B delivered in published, registry-verified and installed 0.26.86. Next session: full CI/release requirements review, including release-only CI and trusted publishing; future policy is not locked. C queued.
- **2026-10-10T10:04:27Z** Started (active → in-session).
- **2026-10-10T10:04:24Z** Status: awaiting → active — User reports npm login complete; resume direct CLI publication and registry verification. No preview or GitHub CI.
- **2026-10-10T10:01:00Z** Status: in-session → awaiting — B implemented and locally installed/verified in 0.26.86; npm publication requires fresh authentication/MFA. C remains queued. No GitHub CI.
- **2026-10-10T09:35:23Z** Started (active → in-session).
- **2026-10-10T09:33:04Z** Status: in-session → active — Milestone A delivered in 0.26.85: both runtimes/plugin scopes, ready active daemon and installed repair verified. Zero GitHub CI: workflows moved intact, Actions disabled. B is next; agents and isolated patches remain stopped.
- **2026-10-10T08:19:42Z** Started (active → in-session).
- **2026-10-10T06:58:33Z** Status: in-session → active — Milestone 1 preplanning complete; implementation order, pinned APIs, bounds, recovery, acceptance and isolated-checkout delivery fixed. Ready for work unit 1; no implementation yet.
- **2026-10-10T06:50:16Z** Started (active → in-session).
- 2026-10-09: Recentered the repository at the user's direction. Consolidated four
  open plans, corrected shipped items in the earlier inventory, retired repeated
  observation work and selected three ordered deliverables. No implementation,
  release, runtime restart, settings change or production storage operation occurred
  during replanning.

- 2026-10-09: Milestone 1 preplanning completed against the pinned native/SDK source. Selected fragment index builds, partial row relocation and reference-proven reclamation; recorded budgets, protocol recovery, checkout isolation, finite acceptance and one delivery sequence. No implementation or production observation was run.


## Resource history execution and hardening — October 21

**Historical evidence; current disposition is open/deferred.** All version, daemon
and pending-step statements in this section describe their checkpoint. They do not
replace the current 0.26.92 baseline or authorize another performance run.

The user's **go** selected implementation with the off-by-default decision above.
Code is isolated from root evaluation/Depot edits in
`.claude/worktrees/resource-history-20261021`. Frozen candidate `2f926df`, proposed
version0.26.91, adds private bounded history, Node self/worker and owned Python
counters, stage rollups, disk categories, status/capture/export/clear and packaged
`RESOURCE-STATS.md`. No dependency/model/index identity or host policy changed.
Thin-client self CPU, full cache/retry/fallback counters, external inventory
inclusion and helper CPU/OS I/O remain explicitly unsupported in this first
increment; direct CLI/MCP pools are task-bound and shared MCP CPU is not attributed
once per home.

The user authorized a parent-model reviewer. Review1 of immutable `3aac787`
found four blockers: settled failed reservation cleanup, capture terminal/state
quota bypass, disabled-gap CPU attribution, and invalid-preference capture
shutdown. Corrections are in `687d5ac`, `fb02959`, `4bd4065` and `9749d1e`;
regressions cover reservation write/sync ENOSPC and subsequent normal write/clear,
self/worker off/on and consecutive captures, malformed/invalid settings, and
caller environment hard-disable before capture IPC. Review1 does not approve the
later source. A separate round2 reviews exact `2f926df`, using the same parent
provider/model/high reasoning/default service tier, with no further delegation.
Private reports: `/private/tmp/gmax-resource-review-v1-20261021.md` and the pending
v2 report.

The real Mac boundary case exposed APFS allocation ahead of logical EOF: the
first physical capture exceeded25MiB despite its record counter staying within
budget. It is retained as failed evidence. The corrected writer reserves up to
16MiB of allocation headroom per write; captures account for8MiB of allocation/
metadata headroom (about17MiB of tagged records) plus reserved terminal space.
Physical qualification observes owned file allocation after every fsync, including
live reservation files. Final observed capture peak19,148,800bytes <26,214,400;
global peak97,787,904bytes <104,857,600, with terminal capture state persisted.
This is measured Mac acceptance, not a claim about arbitrary filesystem allocation
behavior. The schema distinguishes logical disk bytes from allocation estimates.

Validation so far:242 source test files/2449 tests pass;41 dedicated resource tests
pass; source/test typechecks, build and format gate pass (warnings/info retained);
JS registry and all three Python lock audits have no affected registry packages.
Stdlib Python tests pass and six real locked-environment ASGI compatibility cases
pass without lifespan/model loading. Existing exact-package consumer checks
passed under the already selected critical-only policy, after a first isolated
HOME fixture defaulted to strict and encountered18 pre-existing MCP clients;
no client was killed/restarted or host setting changed. The latest exact consumer
now also runs a guarded real CLI/IPC resource contract with no subprocess/foreign
IPC permission. That exact rerun is pending.

The first timing batch was started before source was frozen; concurrent physical
boundary tests caused about-45% p95 variation and further source fixes changed
the candidate. It is **invalid, not acceptance**, and was stopped before its
original30-minute deadline. No performance threshold was relaxed. One fresh,
clean, finite30-minute comparison will run only against frozen source, with
24minutes baseline measurements plus a separate literal30-second diagnostic
case and its matched off case. It remains model-free; no production model
latency or physical-footprint acceptance is inferred. Report whole-fixture
post-GC heap/RSS separately from collector attribution limits. A noisy/failed
final gate leaves the feature unreleased rather than trigger unbounded retries.

Primary verification at09:08UTC: daemon10475 remains ready/active0.26.90; protected
config/store/client-setting hashes match. Source/runtime binding, live baseline
and interrupted-comparison evidence are in
`/private/tmp/gmax-resource-candidate-20261021/` and
`/private/tmp/gmax-resource-overhead-v2-20261021/`. Neither new model loading nor
production history enablement, service replacement or publication has occurred.


### Asynchronous interval follow-up

Round2 of exact `2f926df` found a remaining P2: an old backend poll could settle
after stop/restart and seed a new capture's baseline/work. Its original four
reported cases were otherwise corrected; it did **not** approve source. Report:
`/private/tmp/gmax-resource-review-v2-20261021.md`. The supposedly clean comparison
was stopped before its original deadline when that source blocker arrived; its
partial data are not acceptance. All owned groups/homes were removed. No new
comparison starts before source review approval, avoiding further source changes
mid-measurement.

`418f220` fences backend/inventory/postflush results by collection generation,
as well as delayed project-identity appends. The daemon rechecks after identity
lookup before constructing a walk. Explicit worker grant IDs fence stale CPU
frames; dispatch/work context carries the grant through Node and optional MLX
request/Python work metadata, so a fresh poll cannot relabel earlier queued work.
Old completed task/tracked-work events are excluded; interval baselines and
initial backend loss are re-primed. No overlapping replacement starts while an old
collection flight settles. Unknown first-interval CPU is now null/unknown rather
than0. The managed-memory qualification proxy now includes positive paired
parent/owned-worker post-GC heap and external-memory increases; RSS remains
separately reported with no universal physical-memory claim.

Validation at09:53UTC:2456tests/242files,48dedicated resource tests, source/test
types, build and format gate pass;55stdlib Python tests (14capability skips) and
6locked real ASGI cases pass without model/lifespan loading. Exact consumer and
physical-boundary reruns are underway. Independent parent-model round3 reviews
immutable418f220 and all prior findings/responses. No new model, daemon, host
setting or production history change has occurred. Old rejected2f926df archive
is quarantined in `/private/tmp/gmax-resource-candidate-20261021/rejected-2f926df/`;
it must never be published. Final artifact/review/performance evidence is still
required for the corrected candidate.


### Owner lifetime and rollup follow-up

Round3 rejected exact `418f220` with four P2 blockers, reported in
`/private/tmp/gmax-resource-review-v3-20261021.md`: off/on could replace an inventory
whose actual filesystem work survived the wrapper timeout; quarantine/storage
pauses did not consistently revoke the grant; completed baseline bins could be
relabeled into capture; and overdue capture work mutated bins before expiry.
No performance run was started against this rejected candidate.

Corrections retain a disk owner across off/on until actual calls and handle closes
settle, revoke grants at active-to-inactive boundaries including quarantine/storage,
flush old work before capture/pause, and expire capture before any work mutation.
Capture initialization is inactive until state admission settles. Pending project
identity details are additionally limited to32 across minute boundaries, while
aggregate counts retain sampled work. Controlled tests cover pending lstat/opendir/
read/close, admission recovery and old replies/worker work, storage pauses,
pre-capture sampled/delayed-identity work, refresh-observed off/on and direct/worker/
tracked late completion with ongoing history both off and on. The new exact source
requires another independent parent-model review before expensive qualification.

Exact418f220 consumer passed under existing critical-only policy. Physical capture
peak19,505,152bytes and global peak98,144,256bytes passed their25/100MiB ceilings;
these do not transfer source approval or qualify a later archive. Live .90 remains
unchanged and new collection remains off. Root evaluation/Depot edits are preserved.


Corrected candidate `e6369f83e25f26141ac5478309acb4df21021c3f` is clean/frozen.
All2468tests/242files, source/test types, build/format and diff checks pass.
Independent parent-model round4 is running (codex/gpt-6.1-sol/high/default), with
the original brief, all three reports/responses and unresolved gates included.
Latest exact consumer and physical-boundary cases are running; no timing run has
started. The418f220 archive is quarantined under `rejected-418f220/` beside the
older rejected2f926df archive. Neither rejected artifact may be published.


On exact `e6369f8`, the physical fixture passed capture peak19,603,456bytes
(accounted26,197,951 incl8MiB headroom) and global peak98,242,560bytes, including
observed live reservation files and persisted terminal state. Current audits:
JS no known vulnerabilities; Python registry locks69/15/58packages,0affected
(with local/pinnedGit exclusions explicit);55stdlib tests pass,14capabilityskips.
Protected config/store/client settings and unrelated root edits retain saved
hashes. Private334-file archive SHA256
`1a57045f9459de0c3d97654738fccca2d843ca3ea94ebc9223b33aeedf444c4b`
is bound to this candidate but is not publishable pending source/performance gates.


Exact-source packed consumer completed successfully: isolated consumer audit,
document contract, resource realCLI/IPC/capture/export/hardoff contract, native
watcher/recovery, Session/native containment, locked prune and bounded cleanup
with Node readers/29-field preservation all pass. Source review4 remains pending;
no expensive comparison starts without approval. All package fixtures cleaned up.


### Shared writer ownership follow-up

Round4 withheld approval for exact `e6369f8`, confirming the prior four fixes but
reproducing a new P2: onCompromised only recorded an error, so a writer paused
before marker creation could resume its stale quota admission alongside a
successor. Default-limit reproduction reached257files against256; a48KiB scaled
case exceeded logical and occupied limits. Report:
`/private/tmp/gmax-resource-review-v4-20261021.md`. No timing was started.

The correction revokes the lease locally and checks ownership plus host admission
before mutations and after relevant awaits. A late-created marker settles/closes
and is safely removed without starting its target. Already submitted target work
keeps its durable reservation until actual I/O/descriptor closure settles. Fresh
retries reacquire ownership and recalculate capacity. Controlled regressions cover
both reported overlap cases with peak checks and eight marker/target await stages,
including retained reservations during stalled submitted I/O. Source and release
gates do not transfer from the rejected candidate.


Corrected `3514468fcb56c8d3afaf6c821415420db3e3981b` is clean/frozen;2478tests/
243files,24store/lease tests, both typechecks/build/format/diff checks pass.
Independent parent-model round5 (codex/gpt-6.1-sol/high/default) is running with
original brief/all prior findings/responses/unresolved gates. New exact consumer,
physical bounds and archive preparation are running; no timing starts until source
approval. Rejected e6369f8 artifact/evidence is quarantined under its named private
subdirectory, alongside earlier rejected artifacts. Live .90 stays unchanged/off.


### Non-expiring admission guard

Owner reproduced a wider pre-marker case on3514468: two compromised writers with
submitted but unresolved marker opens plus a successor reached257files against256
even after post-await lease checks prevented their target writes. Private bounded
reproducer: `/private/tmp/gmax-resource-multiple-lease-repro.cjs`. Round5 was
cancelled immediately for this known source blocker; no approval is inferred.
No overhead run started. The current3514468 package/physical results remain rejected
evidence, not acceptance of the upcoming correction.

The correction adds a kernel-backed SQLite transaction guard before the existing
lease. Hold it across all actual marker/target I/O and lease release; a soft lease
expiry cannot let another writer reach pre-marker admission. Built-in DatabaseSync
uses busy_timeout=0, journal_mode=MEMORY, BEGIN IMMEDIATE, then ROLLBACK/close;
no data is committed and no helper process/dependency is introduced. One private
empty writer-lock.sqlite inode is counted in256files, protected from clear/prune,
and refused if linked/nonempty or unexpected journal/WAL sidecars exist. JSONL data
writes remain asynchronous; only built-in connection/lock operations are synchronous
and do not wait for a competing writer. No collector service/thread/timer is added.
Node22.13+ provides this capability;22.12 needs --experimental-sqlite. Missing builtin
support reports resource_lock_unsupported without a lease-only fallback; off/read-only
paths do not import it. Node's experimental warning is retained and documented.
References: https://nodejs.org/download/release/v22.13.0/docs/api/sqlite.html and
https://www.sqlite.org/lockingv3.html .

Controlled regressions now prove repeated successors cannot submit invisible marker
opens while the revoked owner holds OS work, both default-file and48KiB cases;
all mutation-stage fencing remains. Real owned subprocess cases verify cross-process
exclusion after same-process losing connections close, and release on owner exit
without explicit database close. Guard inode survives clear; linked guard/sidecars
are refused. New source/package/physical and clean finite overhead gates are required.


Round5 terminal state is interrupted, no approval/report acceptance. Its partial
review independently reproduced both pending-marker and pending-target versions
with two compromised writers plus a successor (257files); old writes rejected
lease_lost only after the excess files already existed. The kernel guard directly
addresses both, retaining admission through target and marker settlement. Every
eight-stage compromise regression now also checks three successor attempts fail
ELOCKED before they can acquire the soft lease or mutate files. The guard is
initially created0600 using exclusive synchronous create/close before SQLite opens;
existing contenders obtain no fs descriptor on that inode. Connection/lock work
is synchronous/non-waiting; batched resource data remains asynchronous.


Frozen `477779b6332b17e4f08fb2b257cddf2f49623762` is clean;2482tests/243files,
28store/lease tests, both typechecks/build/format/diff checks pass. Round6
independent parent-model review (codex/gpt-6.1-sol/high/default) is running with
the original brief, all reports/findings/responses, interrupted round5 findings
and remaining gates. Exact packed consumer/physical cases/archive preparation
are underway. No new comparison starts before source approval. Live .90 remains
unchanged, new history stays off; no model or service startup has occurred.


On exact477779b physical qualification passed: capture occupied peak19,329,024bytes
(accounted26,197,707 incl headroom), global peak97,968,128bytes, live reservations
observed and terminal state persisted. Node26.8.1 also passed guarded private-home
capture start/stop/read/restores-off with empty0600 guard; Node22.23.1 source/focused
cases pass above. The334-file archive SHA256 is
`77917b980049e922d4cd0619c5c0e3e8be5e2b13225ea44532cd4e3a75df89ee`;
source manifest/archive proof are private under gmax-resource-candidate-20261021.
Still not publishable: source review/packed consumer completion/clean finite overhead
pending. Protected live verification confirms ready .90 PID10475, config/store/client
hashes and unrelated root edits unchanged. No actual history preference enabled.


Exact477779b packed consumer completed: isolated dependency audit, document/resource
realCLI+IPC expiry/restoration/private-export/hardoff, native watcher recovery,
Session/native containment, locked prune and bounded cleanup with Node readers all
pass. Source manifest/archive hashes still match the frozen candidate. Source
review6 and one clean finite overhead comparison remain pending; no release or
production state change. All owned consumer fixtures cleaned up.


### Approved-source overhead qualification

Independent ROUND6 approved exact477779b with no concrete source blockers. Report:
`/private/tmp/gmax-resource-review-v6-20261021.md`. It independently passed71focused
JS tests,4stdlib Python tests and guard-through-soft-release/acquisition-failure
exclusion; source remained clean. Approval explicitly excludes package/performance/
publication/install acceptance. Owner accepts the bound exact-source archive,
consumer and physical evidence above for this Mac only.

One clean approved-source comparison launched2026-10-21T10:43:48UTC, with its
original absolute30-minute deadline retained in private
`/private/tmp/gmax-resource-overhead-approved-477779b-20261021/launch.json`.
No source/build/fixture changes, heavy test suites or concurrent qualification
runs will occur during measurement. The fixture remains model-free/private and
preserves primary settings. Thresholds,24measured baseline minutes and separate
30second diagnostic/off cases remain unchanged. No accepted numbers are inferred
until raw paired noise, confounding, memory and all gates are assessed. A final
noisy/failing result leaves it unreleased, without threshold relaxation/retries.


### Overhead gate failed — resource history remains unreleased

The approved-source comparison failed its first raw active pair: off p95
59.072584ms versus on101.007167ms, a+70.988232% difference against the agreed
+/-10% raw-pair noise ceiling. Each case completed479 samples. Aggregate self+owned
worker CPU was11.9722% vs13.1344% of one core (about29,996 vs32,923CPUus per cycle);
these values do not isolate telemetry cost or explain the much larger tail-latency
difference. Both cases had zero drops/writer errors. Cause remains unresolved;
this is **failed/noisy qualification, not accepted production-overhead evidence**.
The three completed idle pairs had provisional increments0.02042/0.01922/0.00897%
of one core; those do not rehabilitate the failed complete gate.

Stopped2026-10-21T11:02:30UTC, before the original11:13:48UTC deadline and before
further active pairs/diagnostic completion. No retry or threshold relaxation.
The explicitly owned controller38114 and current case group69730/synthetic worker
were stopped; targeted verification found no live owned fixture process, and the
remaining disposable home was removed. The complete raw cases, original deadline,
launch binding and failure/cleanup record are preserved at
`/private/tmp/gmax-resource-overhead-approved-477779b-20261021/`.

Frozen477779b source and334-file archive hashes still match. ROUND6 source approval,
correctness/security/package and tested-Mac physical evidence remain valid in their
own scopes. The archive proof is explicitly publishable:false;0.26.91 has not been
published/installed/tagged or handed over. Live0.26.90/Small and new-history-off
remain unchanged. Required next work is diagnosis of this timing discrepancy,
separating telemetry/IPC cost from synthetic CPU scheduling/thermal variation and
native insert tail latency, before selecting any new bounded qualification.
No further comparison or model run is authorized by reusing this finished window.
