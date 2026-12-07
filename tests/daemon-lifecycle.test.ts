import { EventEmitter } from "node:events";
import type * as net from "node:net";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Daemon } from "../src/lib/daemon/daemon";
import { handleCommand } from "../src/lib/daemon/ipc-handler";
import { getWorkerPool } from "../src/lib/workers/pool";

const footprint = vi.hoisted(() => ({ mb: 100 }));
vi.mock("../src/lib/utils/process-footprint", () => ({
  readFootprintMb: () => footprint.mb,
}));

// tests/setup.ts mocks the pool module; augment its stub pool with the
// getWorkerPids() method the orphan sweep calls.
function setTrackedPids(daemon: any, pids: number[]) {
  daemon.workerPool = getWorkerPool();
  daemon.workerPool.getWorkerPids = () => pids;
}

describe("Daemon orphan worker sweep", () => {
  let daemon: any;

  beforeEach(() => {
    daemon = new Daemon();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("kills a worker only after it looks orphaned on two consecutive sweeps", () => {
    setTrackedPids(daemon, [100, 200]); // pool tracks these
    // 999 is a gmax-worker, our child, untracked → orphan candidate.
    vi.spyOn(daemon.processManager, "findProcessesByTitle").mockReturnValue([
      100, 200, 999,
    ]);
    vi.spyOn(daemon.processManager, "findChildPids").mockReturnValue([
      100, 200, 999,
    ]);
    const killSpy = vi.spyOn(process, "kill").mockImplementation(() => true);

    daemon.processManager.sweepOrphanWorkers();
    expect(killSpy).not.toHaveBeenCalled(); // first sighting: only suspected

    daemon.processManager.sweepOrphanWorkers();
    expect(killSpy).toHaveBeenCalledWith(999, "SIGKILL"); // confirmed → killed
  });

  it("never kills a non-worker child (MLX / llama-server)", () => {
    setTrackedPids(daemon, [100]);
    vi.spyOn(daemon.processManager, "findProcessesByTitle").mockReturnValue([
      100,
    ]); // 555 is not a worker
    vi.spyOn(daemon.processManager, "findChildPids").mockReturnValue([
      100, 555,
    ]);
    const killSpy = vi.spyOn(process, "kill").mockImplementation(() => true);

    daemon.processManager.sweepOrphanWorkers();
    daemon.processManager.sweepOrphanWorkers();
    expect(killSpy).not.toHaveBeenCalled();
  });

  it("never kills a worker owned by another process (not our child)", () => {
    setTrackedPids(daemon, [100]);
    // 777 is a gmax-worker but belongs to e.g. a per-project `gmax watch`.
    vi.spyOn(daemon.processManager, "findProcessesByTitle").mockReturnValue([
      100, 777,
    ]);
    vi.spyOn(daemon.processManager, "findChildPids").mockReturnValue([100]); // not our child
    const killSpy = vi.spyOn(process, "kill").mockImplementation(() => true);

    daemon.processManager.sweepOrphanWorkers();
    daemon.processManager.sweepOrphanWorkers();
    expect(killSpy).not.toHaveBeenCalled();
  });
});

describe("Daemon repair safety", () => {
  it("fails closed before destructive rebuild prerequisites exist", async () => {
    const daemon = new Daemon();
    const conn = {
      writable: true,
      write: vi.fn(),
      end: vi.fn(),
    } as unknown as net.Socket;

    await daemon.repairRebuild(conn);

    expect(conn.write).toHaveBeenCalledOnce();
    const response = JSON.parse(
      String(vi.mocked(conn.write).mock.calls[0][0]).trim(),
    );
    expect(response).toMatchObject({
      type: "done",
      ok: false,
      error: expect.stringContaining("resources not ready"),
    });
  });
});

describe("Daemon readiness gate (IPC)", () => {
  let daemon: any;
  const conn = {} as any;

  beforeEach(() => {
    daemon = new Daemon();
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("answers ping before resources are open", async () => {
    expect(daemon.isReady()).toBe(false);
    const resp = await handleCommand(daemon, { cmd: "ping" }, conn);
    expect(resp?.ok).toBe(true);
    expect(resp?.ready).toBe(false);
    expect(resp?.capabilities).toEqual({
      exclusiveGenerationRebuild: 1,
      readVerbs: 1,
      searchDiagnostics: 1,
      existingIndexOnlySearch: 1,
      perFileSearch: 1,
      ftsBuild: 1,
      watchLeases: 1,
      watchPins: 1,
    });
  });

  it("reports ready on ping once resources are open", async () => {
    daemon.ready = true;
    const resp = await handleCommand(daemon, { cmd: "ping" }, conn);
    expect(resp?.ok).toBe(true);
    expect(resp?.ready).toBe(true);
  });

  it("rejects resource-dependent commands until ready", async () => {
    const resp = await handleCommand(daemon, { cmd: "status" }, conn);
    expect(resp).toEqual({ ok: false, error: "daemon initializing" });
  });

  it("allows resource-dependent commands once ready", async () => {
    daemon.ready = true;
    const resp = await handleCommand(daemon, { cmd: "status" }, conn);
    expect(resp?.ok).toBe(true);
  });

  it("rejects repair commands without the negotiated protocol", async () => {
    daemon.ready = true;
    const resp = await handleCommand(
      daemon,
      { cmd: "repair-v2", protocol: 0 },
      conn,
    );
    expect(resp).toMatchObject({
      ok: false,
      code: "REBUILD_PROTOCOL_REQUIRED",
    });
  });

  it("returns a structured busy response while exclusive work is pending", async () => {
    daemon.ready = true;
    let releaseQuiesce!: () => void;
    const exclusive = daemon.operations.runExclusive(
      "repair",
      () =>
        new Promise<void>((resolve) => {
          releaseQuiesce = resolve;
        }),
      async () => {},
    );

    const resp = await handleCommand(
      daemon,
      { cmd: "search", projectRoot: "/project", query: "query" },
      new EventEmitter() as any,
    );

    expect(resp).toMatchObject({
      ok: false,
      code: "DAEMON_BUSY",
      error: expect.stringContaining("repair"),
    });
    releaseQuiesce();
    await exclusive;
  });

  it("returns a structured closing response after admission closes", async () => {
    daemon.ready = true;
    await daemon.operations.close();

    const resp = await handleCommand(
      daemon,
      { cmd: "search", projectRoot: "/project", query: "query" },
      new EventEmitter() as any,
    );

    expect(resp).toEqual({
      ok: false,
      code: "DAEMON_CLOSING",
      error: "daemon is closing",
    });
  });
});

describe("Daemon self-recycle", () => {
  let daemon: any;

  beforeEach(() => {
    daemon = new Daemon();
    footprint.mb = 100;
    // Past the footprint trigger's settle-in window, short of the age limit.
    vi.spyOn(process, "uptime").mockReturnValue(60 * 60);
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("recycles when the footprint exceeds the watermark and the daemon is quiet", async () => {
    const exitSpy = vi
      .spyOn(process, "exit")
      .mockImplementation((() => {}) as never);
    const shutdownSpy = vi
      .spyOn(daemon, "shutdown")
      .mockResolvedValue(undefined);
    footprint.mb = 4096;

    daemon.maybeRecycle();

    expect(shutdownSpy).toHaveBeenCalledWith({ relaunch: true });
    expect(daemon.recycling).toBe(true);
    // Flush the shutdown().finally(() => process.exit(0)) microtask while the
    // exit spy is still installed, so the real exit is never reached.
    await Promise.resolve();
    await Promise.resolve();
    expect(exitSpy).toHaveBeenCalledWith(0);
  });

  it("leaves the restart to its systemd unit instead of spawning a successor", async () => {
    const exitSpy = vi
      .spyOn(process, "exit")
      .mockImplementation((() => {}) as never);
    vi.spyOn(console, "log").mockImplementation(() => {});
    const shutdownSpy = vi
      .spyOn(daemon, "shutdown")
      .mockResolvedValue(undefined);
    daemon.serviceUnit = {
      name: "gmax.service",
      restart: "systemctl --user restart gmax.service",
    };
    footprint.mb = 4096;

    daemon.maybeRecycle();

    expect(shutdownSpy).toHaveBeenCalledWith();
    await Promise.resolve();
    await Promise.resolve();
    expect(exitSpy).toHaveBeenCalledWith(75);
  });

  it("captures a baseline and one due snapshot, with no extra heartbeat sampling", () => {
    footprint.mb = 4096;
    daemon.vectorDb = {
      isMaintenanceActive: () => true,
      cacheSizeBytes: () => 100 * 1024 * 1024,
    };
    const log = vi.spyOn(console, "log").mockImplementation(() => {});
    daemon.maybeRecycle();
    daemon.maybeRecycle(false);
    daemon.maybeRecycle(false);
    const snapshots = log.mock.calls.filter((args) =>
      String(args[0]).includes("Resource snapshot:"),
    );
    expect(snapshots).toHaveLength(2);
    expect(daemon.resourceSnapshot()).toMatchObject({
      reason: "recycle-due",
      footprintMb: 4096,
      lanceCacheMb: 100,
      maintenance: true,
    });
  });
  it("records periodic counters while healthy without recycling", () => {
    const log = vi.spyOn(console, "log").mockImplementation(() => {});
    const shutdown = vi.spyOn(daemon, "shutdown").mockResolvedValue(undefined);
    daemon.maybeRecycle();
    daemon.maybeRecycle(false);
    expect(
      log.mock.calls.filter(([line]) =>
        String(line).includes("Resource snapshot:"),
      ),
    ).toHaveLength(1);
    expect(daemon.resourceSnapshot()).toMatchObject({
      reason: "periodic",
      footprintMb: 100,
    });
    expect(shutdown).not.toHaveBeenCalled();
  });
  it("ignores a large footprint on a freshly started daemon", () => {
    const shutdownSpy = vi
      .spyOn(daemon, "shutdown")
      .mockResolvedValue(undefined);
    vi.spyOn(process, "uptime").mockReturnValue(60);
    footprint.mb = 4096;

    daemon.maybeRecycle();

    expect(shutdownSpy).not.toHaveBeenCalled();
    expect(daemon.recycleDueSinceMs).toBeNull();
  });

  it("defers while a project operation is in flight, then forces after the grace period", async () => {
    vi.spyOn(process, "exit").mockImplementation((() => {}) as never);
    vi.spyOn(console, "log").mockImplementation(() => {});
    const shutdownSpy = vi
      .spyOn(daemon, "shutdown")
      .mockResolvedValue(undefined);
    footprint.mb = 4096;
    let release!: () => void;
    const active = daemon.projectMutex.run(
      "/some/project",
      undefined,
      () =>
        new Promise<void>((resolve) => {
          release = resolve;
        }),
    );
    await Promise.resolve();

    daemon.maybeRecycle();
    expect(shutdownSpy).not.toHaveBeenCalled();
    expect(daemon.recycleDueSinceMs).not.toBeNull();

    // Once due, the in-between heartbeat ticks re-check without resampling.
    footprint.mb = 100;
    daemon.maybeRecycle(false);
    expect(shutdownSpy).not.toHaveBeenCalled();

    daemon.recycleDueSinceMs = Date.now() - 2 * 60 * 60 * 1000;
    daemon.maybeRecycle(false);
    expect(shutdownSpy).toHaveBeenCalledWith({ relaunch: true });

    release();
    await active;
  });

  it("recycles on age alone", () => {
    vi.spyOn(process, "exit").mockImplementation((() => {}) as never);
    const shutdownSpy = vi
      .spyOn(daemon, "shutdown")
      .mockResolvedValue(undefined);
    vi.spyOn(process, "uptime").mockReturnValue(25 * 60 * 60);

    daemon.maybeRecycle();

    expect(shutdownSpy).toHaveBeenCalledWith({ relaunch: true });
  });

  it("does not recycle when under both ceilings", () => {
    const shutdownSpy = vi
      .spyOn(daemon, "shutdown")
      .mockResolvedValue(undefined);

    daemon.maybeRecycle();

    expect(shutdownSpy).not.toHaveBeenCalled();
  });
});

describe("Daemon project operation cancellation", () => {
  afterEach(() => vi.restoreAllMocks());

  it("does not start a queued add after its client disconnects", async () => {
    const daemon: any = new Daemon();
    let release!: () => void;
    const active = daemon.projectMutex.run(
      "/queued/project",
      undefined,
      () =>
        new Promise<void>((resolve) => {
          release = resolve;
        }),
    );
    await Promise.resolve();
    const conn = new EventEmitter() as EventEmitter & {
      writable: boolean;
      write: ReturnType<typeof vi.fn>;
      end: ReturnType<typeof vi.fn>;
    };
    conn.writable = true;
    conn.write = vi.fn();
    conn.end = vi.fn();

    const pending = daemon.addProject("/queued/project", conn);
    conn.emit("close");
    release();
    await active;
    await expect(pending).rejects.toMatchObject({ name: "AbortError" });

    expect(conn.write).not.toHaveBeenCalled();
    expect(conn.end).not.toHaveBeenCalled();
  });
});

describe("Daemon shutdown coordination", () => {
  it("returns one promise to every shutdown caller", async () => {
    const daemon: any = new Daemon();
    let finish!: () => void;
    const perform = vi.spyOn(daemon, "performShutdown").mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          finish = resolve;
        }),
    );

    const first = daemon.shutdown();
    const second = daemon.shutdown({ relaunch: true });

    expect(second).toBe(first);
    expect(perform).toHaveBeenCalledOnce();
    expect(perform).toHaveBeenCalledWith({});

    finish();
    await first;
  });
});
