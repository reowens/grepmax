import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({
  switched: vi.fn(),
  start: vi.fn(async () => {}),
  shutdown: vi.fn(async () => {}),
}));
vi.mock("../src/lib/daemon/daemon", () => ({
  Daemon: class {
    shutdownStage = null;
    start = h.start;
    shutdown = h.shutdown;
  },
}));
vi.mock("../src/lib/utils/logger", () => ({
  installTimestampedOutput: () => {},
}));
vi.mock("../src/lib/utils/autostart", async (original) => ({
  ...(await original<typeof import("../src/lib/utils/autostart")>()),
  daemonBypassNotice: () => null,
  daemonStartDeniedReason: () => null,
}));
vi.mock("../src/lib/utils/rust-daemon", async (original) => {
  const real = await original<typeof import("../src/lib/utils/rust-daemon")>();
  return { ...real, execRustDaemonIfSwitched: h.switched };
});

import { watch } from "../src/commands/watch";
import { readGlobalConfig } from "../src/lib/index/index-config";

let real: typeof import("../src/lib/utils/rust-daemon");
beforeAll(async () => {
  real = await vi.importActual<typeof import("../src/lib/utils/rust-daemon")>(
    "../src/lib/utils/rust-daemon",
  );
});

const paths = {
  lancedbDir: "/h/.gmax/lancedb",
  daemonSocket: "/h/.gmax/daemon.sock",
  models: "/h/.gmax/models",
  lmdbPath: "/h/.gmax/cache/meta.lmdb",
};

let dir: string;
beforeEach(() => {
  dir = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-rust-switch-"));
  h.switched.mockReset();
  h.start.mockClear();
});
afterEach(() => {
  fs.rmSync(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});

describe("the daemon switch, unset", () => {
  it("reads no binary from a config without gmaxd, or an empty one", () => {
    expect(real.rustDaemonBinary({})).toBeNull();
    expect(real.rustDaemonBinary({ gmaxd: "" })).toBeNull();
    fs.writeFileSync(
      path.join(dir, "config.json"),
      JSON.stringify({ modelTier: "small", vectorDim: 384 }),
    );
    expect(real.rustDaemonBinary(readGlobalConfig(dir))).toBeNull();
  });
  it("returns false and execs nothing, so Node's daemon starts", () => {
    const execve = vi.fn();
    expect(
      real.execRustDaemonIfSwitched({
        version: "1.2.3",
        config: {},
        execve: execve as never,
      }),
    ).toBe(false);
    expect(
      real.execRustDaemonIfSwitched({
        version: "1.2.3",
        config: {},
        readOnly: true,
        platform: "darwin",
        execve: execve as never,
      }),
    ).toBe(false);
    expect(execve).not.toHaveBeenCalled();
  });
  it("watch --daemon runs Node's daemon in this process", async () => {
    h.switched.mockReturnValue(false);
    vi.stubEnv("GMAX_SECONDARY_STORE", "0");
    await watch.parseAsync(["--daemon"], { from: "user" });
    expect(h.switched).toHaveBeenCalledWith({
      version: expect.stringMatching(/^\d+\.\d+\.\d+/),
      readOnly: undefined,
    });
    expect(h.start).toHaveBeenCalledTimes(1);
  });
});

describe("the daemon switch, set", () => {
  const binary = () => {
    const b = path.join(dir, "gmaxd");
    fs.writeFileSync(b, "#!/bin/sh\n");
    fs.chmodSync(b, 0o755);
    return b;
  };
  const ortLib = () => {
    const l = path.join(dir, "libonnxruntime.so.1");
    fs.writeFileSync(l, "");
    return l;
  };

  it("reads the binary from config.json", () => {
    fs.writeFileSync(
      path.join(dir, "config.json"),
      JSON.stringify({ modelTier: "small", gmaxd: "/opt/gmaxd" }),
    );
    expect(real.rustDaemonBinary(readGlobalConfig(dir))).toBe("/opt/gmaxd");
  });
  it("replaces the process with gmaxd serve on this home's paths, env and the CLI's version", () => {
    const execve = vi.fn();
    const b = binary();
    const lib = ortLib();
    const env = { GMAX_HOME: "/h/.gmax", LANCE_IO_THREADS: "4" };
    real.execRustDaemonIfSwitched({
      version: "1.2.3",
      config: { gmaxd: b },
      paths,
      ortLib: lib,
      env,
      platform: "linux",
      execve: execve as never,
    });
    expect(execve).toHaveBeenCalledWith(
      b,
      [
        "gmaxd",
        "serve",
        "--store",
        "/h/.gmax/lancedb",
        "--socket",
        "/h/.gmax/daemon.sock",
        "--models",
        "/h/.gmax/models",
        "--ort-lib",
        lib,
        "--meta",
        "/h/.gmax/cache/meta.lmdb",
        "--control",
        "1",
        "--daemon-version",
        "1.2.3",
      ],
      env,
    );
  });
  it("passes argv0 gmaxd to a binary named gmax, which would otherwise run the CLI", () => {
    const execve = vi.fn();
    const b = path.join(dir, "gmax");
    fs.writeFileSync(b, "#!/bin/sh\n");
    fs.chmodSync(b, 0o755);
    real.execRustDaemonIfSwitched({
      version: "1",
      config: { gmaxd: b },
      paths,
      ortLib: ortLib(),
      platform: "linux",
      execve: execve as never,
    });
    const [file, argv] = execve.mock.calls[0];
    expect(file).toBe(b);
    expect(argv.slice(0, 2)).toEqual(["gmaxd", "serve"]);
  });
  it("starts gmaxd read-only with --read-only 1, needing no ONNX Runtime", () => {
    const execve = vi.fn();
    const b = binary();
    real.execRustDaemonIfSwitched({
      version: "1",
      config: { gmaxd: b },
      readOnly: true,
      paths,
      ortLib: path.join(dir, "none.so"),
      platform: "linux",
      execve: execve as never,
    });
    const [file, argv] = execve.mock.calls[0];
    expect(file).toBe(b);
    expect(argv.slice(-4)).toEqual(["--daemon-version", "1", "--read-only", "1"]);
  });
  it("defaults to PATHS and onnxruntime-node's library", () => {
    const argv = real.rustDaemonArgv({
      version: "1",
      ortLib: real.onnxRuntimeLibrary(),
    });
    expect(argv[argv.indexOf("--ort-lib") + 1]).toMatch(
      /onnxruntime-node\/bin\/napi-v6\/.+\/libonnxruntime\.so\.1$/,
    );
    expect(argv[argv.indexOf("--socket") + 1]).toMatch(/daemon\.sock$/);
  });
  it("refuses, never falling back to Node, when the switch cannot run", () => {
    const execve = vi.fn();
    const lib = ortLib();
    const run = (over: Record<string, unknown>) => () =>
      real.execRustDaemonIfSwitched({
        version: "1",
        paths,
        ortLib: lib,
        platform: "linux",
        execve: execve as never,
        ...over,
      });
    expect(run({ config: { gmaxd: path.join(dir, "missing") } })).toThrow(
      "which is not an executable file",
    );
    expect(run({ config: { gmaxd: "gmaxd" } })).toThrow(
      "which is not an absolute path",
    );
    expect(run({ config: { gmaxd: binary() }, platform: "darwin" })).toThrow(
      "gmaxd runs only on Linux",
    );
    expect(
      run({ config: { gmaxd: binary() }, ortLib: path.join(dir, "none.so") }),
    ).toThrow("ONNX Runtime is missing");
    expect(execve).not.toHaveBeenCalled();
  });
  it("watch --daemon reports a refused switch and starts no daemon", async () => {
    h.switched.mockImplementation(() => {
      throw new Error(
        "config.json sets gmaxd to /x, which is not an executable file",
      );
    });
    vi.stubEnv("GMAX_SECONDARY_STORE", "0");
    const err = vi.spyOn(console, "error").mockImplementation(() => {});
    const exitCode = process.exitCode;
    await watch.parseAsync(["--daemon", "--read-only"], { from: "user" });
    expect(h.switched).toHaveBeenCalledWith(
      expect.objectContaining({ readOnly: true }),
    );
    expect(process.exitCode).toBe(2);
    expect(err).toHaveBeenCalledWith(
      "gmax: config.json sets gmaxd to /x, which is not an executable file; no daemon was started",
    );
    expect(h.start).not.toHaveBeenCalled();
    process.exitCode = exitCode;
  });
});
