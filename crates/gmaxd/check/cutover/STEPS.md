# The gmaxd cutover on the linux-host

> **Historical Node-to-Rust rehearsal.** See the [linux-host deployment record](../../../../docs/plans/gmax-delivery.md#december-15-rust-cutover-on-p3)
> for the live Rust service. The Node entry point, rollback assumptions and
> feature gaps below describe the rehearsal builds. Do not use this sequence
> to upgrade or roll back the current native unit.

The flip that makes `gmaxd` serve the live socket in place of Node's daemon, and its rollback. The switch is `config.json`'s `"gmaxd"` key (gmax `a43cf3a9`, `src/lib/utils/rust-daemon.ts`): the foreground `watch --daemon` that `gmax.service`'s `ExecStart` runs reads it and replaces itself with `gmaxd serve --control 1` through `process.execve`, so the PID, cgroup, CPU quota, environment, socket, store and MetaCache stay the unit's. No unit drop-in is needed. Nothing here has been run against the live service; every step was rehearsed on a scratch home (`~/.local/state/gmax-handover/r6-3q/rehearse.sh`).

Run every command as the unit's user, in a shell whose `HOME` is that user's home. `G` is the gmax checkout and `ROOT` the largest registered project, the one searches are timed on:

```bash
G=<path to the gmax checkout>
ROOT=<a registered project root>
```

## 1. Install the binary

Build the release binary at the commit being cut over and install it at a path no build overwrites. Nothing reads it until the key is set:

```bash
set -o pipefail
cd $G/crates/gmaxd && cargo build --release
B=~/.local/lib/gmaxd/gmaxd-$(git -C $G rev-parse --short HEAD)
install -D -m 0755 $G/crates/gmaxd/target/release/gmaxd $B   # or $CARGO_TARGET_DIR/release/gmaxd
```

The build needs a Rust toolchain new enough for the pinned lancedb; an older `cargo` on `PATH` fails, and a failed build leaves the previous binary in `target/`. Never pipe the build through `tail` without `pipefail`. Before the flip, check that the installed binary carries a log line or usage string only the intended build has: `strings $B | grep -q "<that string>"`.

## 2. Before the flip: 3 checks, all must pass

1. **Node's sep256 migration has finished.** The live entries are on the pre-sep256 fingerprint and chunker 6; the configured target is sep256 on chunker 7. `gmaxd` builds up to `44448634` have no port of `src/lib/daemon/embedding-migration.ts` and never stamp a migrated project, so a project still migrating at the flip would stay migrating. `160f582e` (R6-3r) ports the tracker and the stamp; until that port is checked against Node, flip only after the migration has finished under Node. Read the live registry with the installed binary (it only reads `config.json` and `projects.json`; run on a copy, it left both files untouched):

   ```bash
   $B generation --home ~/.gmax | python3 -m json.tool
   ```

   Every entry under `projects` must show `"state": "current"` and `"built"` equal to `configured.fingerprint`, which is the sep256 fingerprint (`configured.onnxProfile` is `dense=model_quantized.onnx;sep256;colbert=1-per-call`, `mark` ends `/chunker-7`). On 2026-12-09 a copy of the live registry read `"state": "migrating"` for all 4 entries, built `8e2958f0...`, target `3d8b95d9.../chunker-7` (`~/.local/state/gmax-handover/r6-3q/generation-livecopy.json`). While any entry reads `migrating`, stop here.

2. **The installed grepmax has the switch.** The unit runs the installed package (`ExecStart=/usr/local/bin/node ~/.local/lib/node_modules/grepmax/dist/bin.js watch --daemon`). 0.26.126 predates `a43cf3a9` and ignores the key, so the flip needs a grepmax release that contains it, installed by the release rules in `$G/AGENTS.md`:

   ```bash
   test -f ~/.local/lib/node_modules/grepmax/dist/lib/utils/rust-daemon.js && echo switch-present
   /usr/local/bin/node --version   # process.execve needs Node 23.11 or later
   ```

3. **A Node baseline exists.** Run `measure.sh` for 24 h on Node before the flip (section 5 has the command; use `--out ~/.local/state/gmax-cutover/node-24h.jsonl`), so the gmaxd figures have Node's beside them.

## 3. The flip

1. Set the key to the installed binary's absolute path, keeping every other key:

   ```bash
   python3 - "$B" <<'EOF'
   import json, os, sys
   p = os.path.expanduser("~/.gmax/config.json")
   c = json.load(open(p)); c["gmaxd"] = os.path.abspath(os.path.expanduser(sys.argv[1]))
   open(p, "w").write(json.dumps(c, indent=2) + "\n")
   EOF
   ```

2. Restart the unit. Node's daemon drains and exits; the restart runs `watch --daemon`, which execs `gmaxd`:

   ```bash
   systemctl --user restart gmax.service
   ```

## 4. Right after the restart

1. **The unit is up and stays up.** With `Restart=on-failure` and `RestartSec=1s`, a refused start restarts about every 2.5 s and keeps restarting: it never reaches systemd's default start limit of 5 starts in 10 s. Under a transient unit with these properties, a missing binary showed `ActiveState=activating SubState=auto-restart NRestarts=12 ExecMainStatus=2` after 30 s:

   ```bash
   systemctl --user status gmax.service --no-pager
   sleep 10; systemctl --user show gmax.service -p NRestarts -p MainPID -p ActiveState
   journalctl --user -u gmax.service -n 40 --no-pager
   ```

   `ActiveState=active` and `NRestarts` unchanged after 10 s. A line `gmax: config.json sets gmaxd to ...; no daemon was started` means the switch refused (exit 2): a path that is not absolute or not executable, no ONNX Runtime, or a Node without `process.execve`. Roll back (section 6).

2. **gmaxd is the daemon:**

   ```bash
   P=$(systemctl --user show gmax.service -p MainPID --value)
   readlink /proc/$P/exe          # ~/.local/lib/gmaxd/gmaxd-<commit>
   cat ~/.gmax/daemon.pid         # the same pid
   stat -c %a ~/.gmax/daemon.sock # 600
   ls ~/.gmax | grep ^daemon      # daemon.lock daemon.lock.lock daemon.pid daemon.sock
   ```

3. **Clients answer through it:**

   ```bash
   cd $ROOT
   gmax status
   gmax search "where does the daemon take its lock and write its pid" --agent
   ```

   `ping`'s version is the installed CLI's (`--daemon-version`), so the CLI does not restart it on a version check.

4. **Nothing is re-embedded at startup:** `journalctl --user -u gmax.service --since "-5 min" | grep -E 'Embedded |Embed: [1-9]'` prints nothing beyond files edited since the restart.

## 5. The 24 h measurement

`measure.sh` only reads `/proc`, the unit's cgroup and sends 1 search to the socket every 5 minutes; it cannot start a daemon. Run it the same way on each side:

```bash
mkdir -p ~/.local/state/gmax-cutover
systemd-run --user --unit gmax-measure -p Nice=10 \
  $G/crates/gmaxd/check/cutover/measure.sh --unit gmax.service \
  --socket ~/.gmax/daemon.sock --root $ROOT \
  --minutes 1440 --out ~/.local/state/gmax-cutover/gmaxd-24h.jsonl
```

Each line has `impl` (`node` or `gmaxd`), `rssKb`, `cpuSeconds`, the cgroup's `memoryCurrent`, `cgroupRssKb`, `cpuUsageUsec`, and every 5 minutes a `probe` with `latencyMs`. A sample with `impl` other than the side being measured means the unit restarted onto the other side: stop and read the journal.

## 6. Rollback

Remove the key and restart; Node's daemon starts as before on the same store, socket and MetaCache:

```bash
python3 - <<'EOF'
import json, os
p = os.path.expanduser("~/.gmax/config.json")
c = json.load(open(p)); c.pop("gmaxd", None)
open(p, "w").write(json.dumps(c, indent=2) + "\n")
EOF
systemctl --user restart gmax.service
systemctl --user status gmax.service --no-pager
readlink /proc/$(systemctl --user show gmax.service -p MainPID --value)/exe   # node
```

The rehearsal (`~/.local/state/gmax-handover/r6-3q/rehearse.sh`, `unit.sh`) flipped Node to gmaxd to Node on 1 scratch home, by hand-started daemons and under a transient unit with this unit's properties: `status`, 2 searches, MCP `semantic_search` and `project-stats` answered byte for byte the same on each side, Node's MetaCache entries were unchanged, nothing was re-embedded at either start, and `systemctl stop` left only `daemon.lock`.

## 7. Swapping one gmaxd build for another

Install the new binary as in section 1, check its unique string, point the key at it and restart; roll back by pointing the key at the previous binary, which stays installed. A script that does both checks `ActiveState=active`, `NRestarts` unchanged and `readlink /proc/<MainPID>/exe` equal to the new path after 15 s, and otherwise sets the key back and restarts. Every restart starts the memory warm-up again, so record its time beside the measurement in section 5.

## 8. A manual store write

`gmaxd maint --fts-refresh` and `--cleanup` need the exclusive store lease, which the running daemon's watchers share. Stop the unit and hold the stop with a runtime mask, because any client that finds no daemon starts the unit again within seconds, and `~/.gmax/autostart-disabled` would also refuse the store write:

```bash
systemctl --user stop gmax.service
systemctl --user mask --runtime gmax.service
# the writes; for the refresh, 1 batch per call at the current version:
V=$($B maint --store ~/.gmax/lancedb --coverage | python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])')
$B maint --store ~/.gmax/lancedb --fts-refresh --expected-version $V
systemctl --user unmask --runtime gmax.service
systemctl --user start gmax.service
```

Put the unmask and start in an `EXIT` trap so a failed step never leaves the unit masked. `gmaxd` refreshes the full-text index itself once 5,000 rows are outside it; a manual refresh is for a tail that cannot wait for the daemon's 10-minute check.

## What gmaxd does not do yet

- Bounded deleted-row maintenance runs through Node's helper as Node's loop does, and recovers a failed pass before the watchers resume and a pending receipt at startup (`CLAUDE.md` § The Rust daemon).
- The in-place embedding migration is ported from `160f582e` (R6-3r) and not yet checked against Node here (check 1 above).
- Idle shutdown, log rotation and proper-lockfile's `onCompromised` are ported under `--control 1` from `cffa3661` (R6-3s). The unit sets `GMAX_DAEMON_IDLE_TIMEOUT_MS=0`, which turns idle shutdown off on both sides.
- A client running a grepmax older than the switch restarts the daemon into Node on a version mismatch. Under the unit the CLI only prints the restart command, so this does not apply on the linux-host.
- `watch --daemon -b` prints `Daemon started (PID ...)` as soon as it spawns, so it prints that line even when the switch refuses. The refusal line goes to `daemon.log` or, under the unit, to the journal.
