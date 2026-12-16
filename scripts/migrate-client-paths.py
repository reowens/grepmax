"""Preview or migrate legacy grepmax npm commands in explicit client settings files.

Python 3.11+. No discovery, subprocesses, service changes, or plugin cache edits.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import stat
import tempfile
import tomllib

BIN = "node_modules/grepmax/dist/bin.js"
HOOKS = "node_modules/grepmax/plugins/grepmax/hooks/"
NAMES = ("start", "stop", "cwd-changed", "subagent-start", "pre-grep", "activity")
# Same retired template digests as cli/admin/install_droid.rs.
DROID = {
    "SessionStart": ("startup|resume", "start", "bb9d2dff7a4690437dc90758e3042eb53bafc042c16f8c72c6be95d5657c9e3c"),
    "SessionEnd": (None, "stop", "07f2d88380fd97482556b84c336b822edf2ddccbd00962084c8b2b8c729071d9"),
}


def read_file(path, limit=16 << 20):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as src:
        info = os.fstat(src.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_uid != os.geteuid():
            raise ValueError(f"expected an owned regular file without links: {path}")
        data = src.read(limit + 1)
        if len(data) > limit:
            raise ValueError(f"file too large: {path}")
        return data, info.st_dev, info.st_ino, info.st_mode & 0o777


def is_node(name):
    return name == "node" or (name.startswith("/") and name.endswith("/node"))


def npm_path(name, suffix):
    return name in (suffix, "./" + suffix) or (name.startswith("/") and name.endswith("/" + suffix))


def migrate_hook(path, event, matcher, command, binary):
    # A shell hook may contain arbitrary code. Accept literal simple commands only.
    if not isinstance(command, str) or re.search(r"""[$\x60\\;&|<>()*?[\]{}#~\r\n]""", command):
        return
    try:
        words = shlex.split(command)
    except ValueError:
        return
    if words and is_node(words[0]):
        words = words[1:]
    if not words:
        return
    script, *args = words
    if npm_path(script, BIN):
        return shlex.join([binary, *args])
    for name in NAMES:
        if npm_path(script, HOOKS + name + ".js"):
            return shlex.join([binary, "hook", name, *args])
    if event in DROID:
        expected, name, digest = DROID[event]
        old = path.parent / "hooks" / "gmax" / f"gmax_{name}.js"
        if matcher != expected or command != f'node "{old}"':
            return
        data = read_file(old, 65536)[0]
        if name == "start":
            data = re.sub(rb'^const BIN = "[^"\r\n]*";$', b'const BIN = "@GMAX_BIN@";', data, count=1, flags=re.M)
        if hashlib.sha256(data).hexdigest() == digest:
            return shlex.join([binary, "hook", "droid-" + name])


def mcp_edits(root, prefix, key, binary):
    servers = root.get(key)
    if not isinstance(servers, dict):
        return
    for name in ("gmax", "grepmax"):
        server = servers.get(name)
        if not isinstance(server, dict):
            continue
        base = prefix + (key, name)
        cmd = server.get("command")
        if key == "mcp":
            if server.get("type") != "local" or not isinstance(cmd, list) or "args" in server:
                continue
            words = cmd
            target, script = base + ("command", 0), base + ("command", 1)
        else:
            args = server.get("args")
            if server.get("type", "stdio") != "stdio" or not isinstance(args, list):
                continue
            words = [cmd, *args]
            target, script = base + ("command",), base + ("args", 0)
        if not words or not all(isinstance(w, str) for w in words):
            continue
        offset = int(is_node(words[0]))
        if len(words) > offset + 1 and npm_path(words[offset], BIN) and words[offset + 1] == "mcp":
            yield target, binary
            if offset:
                yield script, None


def edits(path, root, binary):
    if path.suffix == ".toml":
        yield from mcp_edits(root, (), "mcp_servers", binary)
        return
    for key in ("mcpServers", "servers", "mcp"):
        yield from mcp_edits(root, (), key, binary)
    projects = root.get("projects")
    if isinstance(projects, dict):
        for project, config in projects.items():
            if isinstance(config, dict):
                yield from mcp_edits(config, ("projects", project), "mcpServers", binary)

    hooks = root.get("hooks")
    if not isinstance(hooks, dict):
        return
    for event, groups in hooks.items():
        if not isinstance(groups, list):
            continue
        targets = {}
        for i, group in enumerate(groups):
            if not isinstance(group, dict) or not isinstance(group.get("hooks"), list):
                continue
            for j, hook in enumerate(group["hooks"]):
                if not isinstance(hook, dict) or hook.get("type", "command") != "command":
                    continue
                command = hook.get("command")
                if not isinstance(command, str):
                    continue
                new = migrate_hook(path, event, group.get("matcher"), command, binary)
                try:
                    words = shlex.split(new or command)
                except ValueError:
                    continue
                if words and Path(words[0]).name in ("gmax", "grepmax"):
                    target = (json.dumps(group.get("matcher")), *words[1:])
                    if target in targets and (new or targets[target]):
                        raise ValueError("duplicate native hook for the same event and matcher")
                    targets[target] = bool(new)
                if new:
                    yield ("hooks", event, i, "hooks", j, "command"), new


def unique_object(pairs):
    result = dict(pairs)
    if len(pairs) != len(result):
        raise ValueError("duplicate JSON key")
    return result


def parse_json(text):
    # Keep original character offsets, comments, whitespace and number spellings.
    tokens = []

    def token(match):
        if match[0].startswith('"'):
            tokens.append(match.span())
            return match[0]
        return " " * len(match[0])

    clean = re.sub(r'"(?:[^"\\]|\\.)*"|//[^\r\n]*|/\*.*?\*/', token, text, flags=re.S)
    root = json.loads(clean, object_pairs_hook=unique_object)
    spans = {}
    strings = iter(tokens)

    def locate(value, key):
        if isinstance(value, str):
            spans[key] = next(strings)
        elif isinstance(value, dict):
            for k, v in value.items():
                next(strings)  # key
                locate(v, key + (k,))
        elif isinstance(value, list):
            for i, v in enumerate(value):
                locate(v, key + (i,))

    locate(root, ())
    return root, spans


def parse_toml(text):
    # Only the normal Codex server tables. Verify the full parsed result below
    # before accepting a patch, including when a multiline string resembles TOML.
    root = tomllib.loads(text)
    spans = {}
    for match in re.finditer(
        r"""^[ \t]*\[ *mcp_servers\.(['"]?)(gmax|grepmax)\1 *\][ \t]*(?:#.*)?\r?$""", text, re.M
    ):
        end = re.search(r"^\s*\[", text[match.end():], re.M)
        section = text[match.end():match.end() + end.start() if end else None]
        for key, prefix in (("command", ""), ("args", r"\[\s*")):
            value = re.search(rf"""^[ \t]*{key}\s*=\s*{prefix}("(?:[^"\\]|\\.)*"|'[^']*')""", section, re.M)
            if value:
                field = ("mcp_servers", match[2], key) + ((0,) if key == "args" else ())
                spans[field] = tuple(match.end() + i for i in value.span(1))
    return root, spans


def migrate(path, data, binary):
    if path.suffix not in (".toml", ".json", ".jsonc"):
        raise ValueError(f"expected .toml, .json or .jsonc: {path}")
    parse = parse_toml if path.suffix == ".toml" else parse_json
    text = data.decode("utf-8")
    expected, spans = parse(text)
    if not isinstance(expected, dict):
        raise ValueError("settings must be an object")
    patches = []
    for field, replacement in list(edits(path, expected, binary)):
        if field not in spans:
            raise ValueError(f"unsupported command layout in {path}")
        start, end = spans[field]
        parent = expected
        for key in field[:-1]:
            parent = parent[key]
        if replacement is None:
            comma = re.match(r"\s*,", text[end:])
            if not comma:
                raise ValueError(f"unsupported argument layout in {path}")
            patches.append((start, end + comma.end(), ""))
            del parent[field[-1]]
        else:
            patches.append((start, end, json.dumps(replacement, ensure_ascii=False)))
            parent[field[-1]] = replacement
    for start, end, value in sorted(patches, reverse=True):
        text = text[:start] + value + text[end:]
    if patches and parse(text)[0] != expected:
        raise ValueError(f"could not safely preserve settings in {path}")
    return text.encode("utf-8"), sum(bool(value) for _, _, value in patches)


def save(path, before, after):
    def stage(data, label, mode):
        fd, name = tempfile.mkstemp(dir=path.parent, prefix=path.name + label)
        try:
            with os.fdopen(fd, "wb") as out:
                out.write(data)
                out.flush()
                os.fchmod(fd, mode)
                os.fsync(fd)
            return Path(name)
        except BaseException:
            os.unlink(name)
            raise

    tmp = stage(after, ".gmax-stage-", before[-1])
    try:
        backup = stage(before[0], ".gmax-backup-", 0o600)
        print(f"Backup {backup}", flush=True)
        if read_file(path) != before:
            raise ValueError(f"settings changed during migration: {path}")
        os.replace(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", default="gmax", help="absolute path to a stable gmax executable")
    parser.add_argument("--apply", action="store_true", help="back up and atomically replace each changed file")
    parser.add_argument("files", nargs="+", type=Path)
    args = parser.parse_args()
    if args.bin != "gmax" and (not os.path.isabs(args.bin) or Path(args.bin).name not in ("gmax", "grepmax")):
        parser.error("--bin requires an absolute path to gmax or grepmax")
    plans = {}
    for file in args.files:
        path = file.parent.resolve() / file.name
        if path in plans:
            parser.error(f"duplicate file: {path}")
        before = read_file(path)
        try:
            result, count = migrate(path, before[0], args.bin)
        except (ValueError, RecursionError) as err:
            parser.error(f"{path}: {err}")
        print(f"{path}: {count} recognized command(s) to migrate")
        plans[path] = before, result
    if args.apply:
        executable = shutil.which(args.bin)
        if not executable:
            parser.error(f"executable not found: {args.bin}")
        if npm_path(os.path.realpath(executable), BIN):
            parser.error("upgrade gmax before applying changes, it still points at the retired npm CLI")
        for path, (before, result) in plans.items():
            if before[0] != result:
                save(path, before, result)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as error:
        raise SystemExit(str(error))
