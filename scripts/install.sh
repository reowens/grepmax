#!/bin/sh
# One self-contained entry point for GitHub Releases. The release receipt
# and the matching download both come from GitHub over HTTPS.
{
set -eu
command -v python3 >/dev/null || { echo "gmax installation requires Python 3.9 or newer" >&2; exit 1; }
exec python3 -I - "$@" <<'PY'
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
from uuid import uuid4

BASE = "https://github.com/reowens/grepmax/releases"
VERSION = r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?"
MANIFEST = "gmax-assets.json"
ENTRY = "bin/gmaxd"
ALIASES = ("gmax", "grepmax")
LINK = "../lib/gmax/current/" + ENTRY
LIMIT = 4 * 1024 ** 3
CHUNK = 1024 ** 2


def require(condition, message):
    if not condition:
        raise ValueError(message)


def platform():
    host = os.uname()
    if host.sysname == "Darwin":
        if host.machine == "arm64" or subprocess.run(
            ["/usr/sbin/sysctl", "-in", "hw.optional.arm64"], capture_output=True
        ).stdout.strip() == b"1":
            return "darwin-arm64"
    if host.sysname == "Linux" and host.machine in ("x86_64", "aarch64"):
        arch = "x64" if host.machine == "x86_64" else "arm64"
        try:
            libc = os.confstr("CS_GNU_LIBC_VERSION") or ""
        except (ValueError, OSError):
            libc = ""
        if libc.startswith("glibc "):
            require(tuple(map(int, libc.split()[1].split("."))) >= (2, 28), "glibc 2.28 or newer required")
            return f"linux-{arch}-gnu"
        if Path(f"/lib/ld-musl-{host.machine}.so.1").exists():
            return f"linux-{arch}-musl"
    raise ValueError(f"unsupported platform or libc on {host.sysname} {host.machine}")


def read_json(path):
    def unique(pairs):
        obj = dict(pairs)
        require(len(pairs) == len(obj), f"duplicate fields in {path.name}")
        return obj
    require(path.stat().st_size <= CHUNK, f"oversized {path.name}")
    return json.loads(path.read_bytes(), object_pairs_hook=unique)


def digest(path):
    result = hashlib.sha256()
    with path.open("rb") as stream:
        for part in iter(lambda: stream.read(CHUNK), b""):
            result.update(part)
    return result.hexdigest()


def download(url, dest, limit):
    args = ["curl", "-q", "-fsSL", "--proto", "=https", "--proto-redir", "=https",
            "--max-redirs", "5", "--connect-timeout", "15", "--max-time", "300",
            "--max-filesize", str(limit), url]
    with dest.open("xb") as out, subprocess.Popen(args, stdout=subprocess.PIPE) as curl:
        try:
            for part in iter(lambda: curl.stdout.read(CHUNK), b""):
                require(out.tell() + len(part) <= limit, f"oversized download from {url}")
                out.write(part)
            require(curl.wait() == 0, f"download failed from {url}")
        finally:
            if curl.poll() is None:
                curl.kill()


def fetch(work, pinned, key):
    release = f"download/v{pinned}" if pinned else "latest/download"
    receipt = work / "release-SOURCE-ARTIFACT.json"
    download(f"{BASE}/{release}/{receipt.name}", receipt, CHUNK)
    data = read_json(receipt)
    version = data["version"]
    require(re.fullmatch(VERSION, version) and (not pinned or pinned == version)
            and data["gitTag"] == f"v{version}", "wrong release version or tag")
    name = f"gmax-{version}-{key}.tar.gz"
    record = data.get("downloads", {}).get(key)
    require(record and record["archive"] == name and re.fullmatch("[0-9a-f]{64}", record["sha256"])
            and type(record["size"]) is int and 0 < record["size"] <= LIMIT,
            f"missing or invalid release record for {name}")
    archive = work / name
    download(f"{BASE}/download/v{version}/{name}", archive, record["size"])
    require(archive.stat().st_size == record["size"] and digest(archive) == record["sha256"],
            f"size or checksum mismatch for {name}")
    return version, archive


def unpack(archive, root):
    # The release producer lists individual files only. Never use tar paths
    # for links, ownership, special files or permissions beyond executable bits.
    root.mkdir()
    size = 0
    with tarfile.open(archive, "r:gz") as package:
        for index, member in enumerate(package):
            size += member.size
            require(index < 32768 and member.size >= 0 and size <= LIMIT, "oversized release payload")
            name = member.name
            require(member.type in (tarfile.REGTYPE, tarfile.AREGTYPE) and member.sparse is None
                    and not re.search(r"[:\\\x00-\x1f\x7f]", name)
                    and all(part not in ("", ".", "..") for part in name.split("/")),
                    f"unsafe archive member {name!r}")
            dest = root / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            with dest.open("xb") as out, package.extractfile(member) as source:
                shutil.copyfileobj(source, out, CHUNK)
            dest.chmod(0o755 if member.mode & 0o111 else 0o644)


def verify(root, version, key, expected, work):
    # Recheck the entire stored image before rollback, including the manifest
    # digest saved in its immutable release name at the original installation.
    require(stat.S_ISDIR(root.lstat().st_mode), "missing or unsafe release directory")
    files = {}
    for path in root.rglob("*"):
        info = path.lstat()
        if stat.S_ISDIR(info.st_mode):
            continue
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1, f"unsafe payload file {path}")
        files[path.relative_to(root).as_posix()] = info
    require(MANIFEST in files, "missing asset inventory")
    manifest = read_json(root / MANIFEST)
    checksum = digest(root / MANIFEST)
    require((not expected or checksum == expected) and manifest["schemaVersion"] == 1
            and manifest["version"] == version and manifest["platform"] == key
            and manifest["executable"] == ENTRY, "wrong release inventory")
    del files[MANIFEST]
    require(ENTRY in files, "missing native executable")
    for record in manifest["files"]:
        name = record["path"]
        info = files.pop(name, None)
        require(info and info.st_size == record["size"]
                and bool(info.st_mode & 0o111) is record["executable"]
                and digest(root / name) == record["sha256"], f"asset mismatch for {name}")
    require(not files, "unlisted files in release payload")

    # Use the actual Unix invocation names. gmaxd itself runs in daemon mode.
    env = {"HOME": str(work), "PATH": "/usr/bin:/bin", "GMAX_NO_AUTOSTART": "1"}
    def probe(exe, flag, wanted):
        output = subprocess.check_output([exe, flag], cwd=work, env=env, timeout=30)
        require(output.strip() == wanted.encode(), f"unexpected {flag} response from {exe}")
    probe(root / ENTRY, "--installation-identity", f"{version} {checksum}")
    for name in ALIASES:
        (work / name).symlink_to(root / ENTRY)
        probe(work / name, "--version", version)
    return checksum


def directory(path):
    path.mkdir(exist_ok=True)
    info = path.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == os.geteuid()
            and not info.st_mode & 0o002, f"expected an owned directory at {path}")


def selected(state, key):
    current = state / "current"
    if not os.path.lexists(current):
        return None, None
    target = os.readlink(current)
    require(re.fullmatch("selections/[0-9a-f]{32}/active", target), f"unmanaged link at {current}")
    pair = (state / target).parent
    require(stat.S_ISDIR(pair.lstat().st_mode), "unsafe selection directory")

    def slot(name):
        link = os.readlink(pair / name)
        match = re.fullmatch(rf"\.\./\.\./releases/({VERSION})-{key}-([0-9a-f]{{64}})-[0-9a-f]{{32}}", link)
        require(match, f"invalid {name} release link")
        return (state / "releases" / Path(link).name, *match.groups())

    return slot("active"), slot("previous") if os.path.lexists(pair / "previous") else None


def install(prefix, state, args, work):
    for name in ("state.json", "install.lock"):
        require(not os.path.lexists(state / name), f"use the original installer for {state}")
    for path in (state / "releases", state / "selections"):
        directory(path)
    key = platform()
    active, previous = selected(state, key)
    aliases = [prefix / "bin" / name for name in ALIASES]
    for alias in aliases:
        if os.path.lexists(alias):
            # An interrupted first install can leave one or both exact links
            # dangling. Reuse them without ever replacing any existing alias.
            require(alias.is_symlink() and os.readlink(alias) == LINK,
                    f"refusing to replace {alias}. Choose another --prefix")
    if args.rollback:
        require(previous, "no previous gmax release to restore")
        root, version, checksum = previous
        verify(root, version, key, checksum, work)
    else:
        version, archive = fetch(work, args.version, key)
        payload = work / "payload"
        unpack(archive, payload)
        checksum = verify(payload, version, key, None, work)
        root = state / "releases" / f"{version}-{key}-{checksum}-{uuid4().hex}"
        payload.rename(root)
        # Reinstalling the same payload preserves the previous version.
        if active and active[1:] == (version, checksum):
            active = previous

    # Publish active and previous together. A crash before the one atomic
    # rename cannot change the target seen by either existing CLI alias.
    pair = state / "selections" / uuid4().hex
    pair.mkdir()
    (pair / "active").symlink_to("../../releases/" + root.name)
    if active:
        (pair / "previous").symlink_to("../../releases/" + active[0].name)
    pointer = work / "current"
    pointer.symlink_to(f"selections/{pair.name}/active")
    for alias in aliases:
        if not os.path.lexists(alias):
            alias.symlink_to(LINK)
    os.replace(pointer, state / "current")
    print(f"Installed gmax {version} for {key} in {prefix / 'bin'}. Add this directory to PATH if needed.")


def main():
    require(sys.version_info >= (3, 9), "Python 3.9 or newer required")
    parser = argparse.ArgumentParser(prog="install.sh", allow_abbrev=False)
    parser.add_argument("--prefix", type=Path, default=Path.home() / ".local")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--version")
    group.add_argument("--rollback", action="store_true")
    args = parser.parse_args()
    require(args.version is None or re.fullmatch(VERSION, args.version), "invalid release version")
    require(args.prefix.is_absolute() and ".." not in args.prefix.parts
            and not re.search(r"[:\x00-\x1f\x7f]", str(args.prefix)), "expected absolute --prefix")
    os.umask(0o077)
    prefix = args.prefix
    prefix.parent.mkdir(exist_ok=True, parents=True)
    state = prefix / "lib/gmax"
    for path in (prefix, prefix / "bin", prefix / "lib", state):
        directory(path)
    lock = os.open(state / ".install.lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        with tempfile.TemporaryDirectory(dir=state) as work:
            install(prefix, state, args, Path(work))
    finally:
        os.close(lock)


try:
    main()
except (OSError, ValueError, KeyError, TypeError, AttributeError, EOFError,
        tarfile.TarError, subprocess.SubprocessError) as error:
    sys.exit(f"gmax installation failed: {error}")
PY
}
