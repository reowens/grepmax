"""Bound one Apple Silicon comparison server and all its owned children."""
import ctypes
import json
import os
import platform
import re
import signal
import struct
import subprocess
import sys
import time
from pathlib import Path

GIB = 1024 ** 3
cap = 2 * GIB
libproc = ctypes.CDLL('/usr/lib/libproc.dylib', use_errno=True)


def footprint(pid):
    # rusage_info_v2 starts with a UUID and eight uint64 fields through ri_phys_footprint.
    buf = ctypes.create_string_buffer(512)
    if libproc.proc_pid_rusage(pid, 2, ctypes.byref(buf)):
        raise OSError(ctypes.get_errno(), 'proc_pid_rusage')
    return struct.unpack_from('=Q', buf.raw, 72)[0]


def available():
    pressure = subprocess.check_output(['/usr/sbin/sysctl', '-n', 'kern.memorystatus_vm_pressure_level'], text=True, timeout=2)
    if pressure.strip() != '1':
        raise ValueError('memory pressure is not normal')
    out = subprocess.check_output(['/usr/bin/vm_stat'], text=True, timeout=2)
    page = int(re.search(r'page size of (\d+) bytes', out)[1])
    # Speculative pages are already in the free count on Darwin. Do not add
    # purgeable pages, which may overlap other reclaimable categories.
    counts = dict(re.findall(r'^(Pages (?:free|inactive)):\s+(\d+)\.', out, re.M))
    return page * (int(counts['Pages free']) + int(counts['Pages inactive']))


def members(group):
    out = subprocess.check_output(['/bin/ps', '-axo', 'pid=,pgid=,rss=,time='], text=True, timeout=2)
    found = []
    for line in out.splitlines():
        pid, pgid, rss, cpu = line.split()
        if int(pgid) == group:
            seconds = sum(float(value)*60**i for i, value in enumerate(reversed(cpu.split(':'))))
            found.append((int(pid), int(rss)*1024, seconds))
    return found


def send(group, sig):
    try:
        os.killpg(group, sig)
    except ProcessLookupError:
        pass


def main():
    prepare = sys.argv[1:2] == ['--prepare-mlx-env']
    config, receipt = map(Path, sys.argv[2:] if prepare else sys.argv[1:])
    if platform.system() != 'Darwin' or platform.machine() != 'arm64':
        raise RuntimeError('native Darwin arm64 required')
    if receipt.exists() or config.resolve() != config or not (config.is_dir() if prepare else config.is_file()):
        raise RuntimeError('invalid input or output ownership')
    if prepare:
        if config.parent != Path('/Users/Shared') or not re.fullmatch(r'gmax-pro-uv\.[A-Za-z0-9_-]+', config.name) or config.stat().st_uid != os.getuid() or config.stat().st_mode & 0o077 or (config/'venv').exists():
            raise RuntimeError('expected a fresh private environment directory')
        os.environ.update(UV_PROJECT_ENVIRONMENT=str(config/'venv'), UV_NO_PROGRESS='1',
                          UV_CONCURRENT_INSTALLS='1', UV_CONCURRENT_BUILDS='1',
                          UV_CONCURRENT_DOWNLOADS='1', RAYON_NUM_THREADS='2')
        command = ['/opt/homebrew/bin/uv','sync','--frozen','--offline','--no-install-project',
                   '--no-python-downloads','--link-mode','copy','--python',
                   '/opt/homebrew/opt/python@3.13/bin/python3.13','--project','/opt/homebrew/lib/node_modules/grepmax/mlx-embed-server']
    else:
        command = ['/opt/homebrew/bin/node', str(Path(__file__).resolve().with_name('remote-embedding-pro-server.cjs')), str(config)]
    stopped = []
    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, lambda signum, frame: stopped.append(signum))
    stats = dict(peakRss=0, peakFootprint=0, minAvailable=None, reason='admission', cleanupConfirmed=False)
    child = None
    started = time.monotonic()
    cpu = {}
    try:
        os.setpriority(os.PRIO_PROCESS, 0, max(10, os.getpriority(os.PRIO_PROCESS, 0)))
        if available() < 8*GIB or footprint(os.getpid()) <= 0:
            raise RuntimeError('host admission failed')
        child = subprocess.Popen(command, start_new_session=True)
        stats['pid'] = child.pid
        while True:
            rows = members(child.pid)
            if child.poll() is not None and not rows:
                if child.returncode:
                    raise RuntimeError('server exit %s' % child.returncode)
                stats['reason'] = 'completed'
                break
            rss = sum(row[1] for row in rows)
            measured = 0
            for pid, _, seconds in rows:
                try:
                    measured += footprint(pid)
                except OSError:
                    if any(row[0] == pid for row in members(child.pid)):
                        raise
                cpu[pid] = max(seconds, cpu.get(pid, 0))
            floor = available()
            elapsed = time.monotonic()-started
            stats['peakRss'] = max(stats['peakRss'], rss)
            stats['peakFootprint'] = max(stats['peakFootprint'], measured)
            stats['minAvailable'] = min(floor, stats['minAvailable'] or floor)
            if floor < 8*GIB or max(rss, measured) > cap or stopped or elapsed >= 175 or config.with_suffix('.stop').exists():
                raise RuntimeError('host resource, deadline or cancellation stop')
            if sum(cpu.values()) > 2*elapsed+.1:
                send(child.pid, signal.SIGSTOP)
                time.sleep(.05)
                send(child.pid, signal.SIGCONT)
            else:
                time.sleep(.05)
    except Exception as e:
        stats['reason'] = str(e)
    finally:
        if child:
            if child.poll() is None or members(child.pid):
                send(child.pid, signal.SIGCONT)
                send(child.pid, signal.SIGTERM)
                end = time.monotonic()+2
                while time.monotonic()<end and (child.poll() is None or members(child.pid)):
                    time.sleep(.05)
                if child.poll() is None or members(child.pid):
                    send(child.pid,signal.SIGKILL)
                child.wait(timeout=3)
            stats['cleanupConfirmed'] = not members(child.pid)
        else:
            stats['cleanupConfirmed'] = True
        stats['elapsedSeconds'] = time.monotonic()-started
        stats['sampledCpuSeconds'] = sum(cpu.values())
        with receipt.open('x') as f:
            json.dump(stats,f)
    return 0 if stats['cleanupConfirmed'] and stats['reason']=='completed' else 75


if __name__ == '__main__':
    sys.exit(main())
