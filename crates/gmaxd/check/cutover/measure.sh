#!/bin/bash
# measure.sh: samples a gmax daemon, Node's or gmaxd, for the cutover's 24 h check.
#
#   measure.sh --out <file.jsonl> (--unit <user unit> | --pid-file <daemon.pid>)
#              [--socket <daemon.sock>] [--root <project root>] [--query <text>]
#              [--minutes <n>] [--interval <s>] [--probe-every <s>]
#
# Every --interval seconds (60) it writes 1 JSON line: the daemon's pid and
# implementation (the basename of /proc/<pid>/exe: node or gmaxd), its RSS and
# CPU-seconds, the RSS summed over every process in its cgroup (Node runs
# worker children), and the cgroup's memory.current and cpu.stat usage. Every
# --probe-every seconds (300) it also sends 1 search for --query in --root
# straight to the socket and records the latency, so a probe can never start
# a daemon. It only reads: /proc, the cgroup files and 1 socket request.
# Runs until --minutes (0, the default, means until stopped).
set -euo pipefail
exec python3 - "$@" <<'PY'
import argparse, json, os, socket, subprocess, sys, time

p = argparse.ArgumentParser()
p.add_argument("--out", required=True)
p.add_argument("--unit")
p.add_argument("--pid-file")
p.add_argument("--socket", default=os.path.expanduser("~/.gmax/daemon.sock"))
p.add_argument("--root")
p.add_argument("--query", default="where does the daemon accept socket connections")
p.add_argument("--minutes", type=float, default=0)
p.add_argument("--interval", type=float, default=60)
p.add_argument("--probe-every", type=float, default=300)
a = p.parse_args()
if not a.unit and not a.pid_file:
    sys.exit("measure.sh: --unit or --pid-file is required")
TICK = os.sysconf("SC_CLK_TCK")
PAGE = os.sysconf("SC_PAGE_SIZE")

def daemon_pid():
    try:
        if a.unit:
            out = subprocess.run(["systemctl", "--user", "show", "--property=MainPID", "--value", a.unit],
                                 capture_output=True, text=True, timeout=5).stdout.strip()
        else:
            out = open(a.pid_file).read().strip()
        pid = int(out)
        return pid if pid > 0 else None
    except (OSError, ValueError, subprocess.SubprocessError):
        return None

def rss_kb(pid):
    try:
        return int(open(f"/proc/{pid}/statm").read().split()[1]) * PAGE // 1024
    except (OSError, IndexError, ValueError):
        return None

def cpu_s(pid):
    try:
        f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
        return (int(f[11]) + int(f[12])) / TICK
    except (OSError, IndexError, ValueError):
        return None

def cgroup_dir(pid):
    try:
        for line in open(f"/proc/{pid}/cgroup"):
            if line.startswith("0::"):
                return "/sys/fs/cgroup" + line[3:].strip()
    except OSError:
        pass
    return None

def read(path):
    try:
        return open(path).read()
    except OSError:
        return None

def sample(pid):
    s = {"ts": int(time.time() * 1000), "pid": pid}
    if pid is None:
        s["error"] = "no daemon pid"
        return s
    try:
        s["impl"] = os.path.basename(os.readlink(f"/proc/{pid}/exe"))
    except OSError:
        s["impl"] = None
    s["rssKb"] = rss_kb(pid)
    s["cpuSeconds"] = cpu_s(pid)
    cg = cgroup_dir(pid)
    s["cgroup"] = cg[len("/sys/fs/cgroup"):] if cg else None
    if cg:
        procs = [int(x) for x in (read(f"{cg}/cgroup.procs") or "").split()]
        s["cgroupProcs"] = len(procs)
        s["cgroupRssKb"] = sum(r for r in (rss_kb(q) for q in procs) if r is not None)
        mem = read(f"{cg}/memory.current")
        s["memoryCurrent"] = int(mem) if mem else None
        stat = dict(l.split() for l in (read(f"{cg}/cpu.stat") or "").splitlines() if len(l.split()) == 2)
        s["cpuUsageUsec"] = int(stat["usage_usec"]) if "usage_usec" in stat else None
    return s

def probe():
    req = {"cmd": "search", "query": a.query, "limit": 10}
    if a.root:
        req["projectRoot"] = a.root
    t0 = time.monotonic()
    out = {"query": a.query}
    try:
        c = socket.socket(socket.AF_UNIX)
        c.settimeout(60)
        c.connect(a.socket)
        c.sendall((json.dumps(req) + "\n").encode())
        buf = b""
        while b"\n" not in buf:
            chunk = c.recv(1 << 16)
            if not chunk:
                break
            buf += chunk
        c.close()
        resp = json.loads(buf.split(b"\n", 1)[0])
        out["ok"] = resp.get("ok") is True
        data = resp.get("data")
        out["results"] = len(data) if isinstance(data, list) else None
        if not out["ok"]:
            out["error"] = str(resp.get("error"))[:200]
    except Exception as e:
        out["ok"] = False
        out["error"] = f"{type(e).__name__}: {e}"[:200]
    out["latencyMs"] = round((time.monotonic() - t0) * 1000, 1)
    return out

end = time.monotonic() + a.minutes * 60 if a.minutes > 0 else None
next_probe = time.monotonic()
with open(a.out, "a") as f:
    while True:
        now = time.monotonic()
        s = sample(daemon_pid())
        if now >= next_probe:
            s["probe"] = probe()
            next_probe = now + a.probe_every
        f.write(json.dumps(s) + "\n")
        f.flush()
        if end is not None and time.monotonic() + a.interval > end + 1:
            break
        time.sleep(max(0, a.interval - (time.monotonic() - now)))
PY
