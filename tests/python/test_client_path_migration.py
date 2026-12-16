"""All settings, scripts and executables here are disposable fixtures."""
import json
from pathlib import Path
import shlex
import stat
import subprocess
import sys
import tempfile
import tomllib
import unittest

TOOL = Path(__file__).resolve().parents[2] / "scripts/migrate-client-paths.py"
NPM = "/opt/user tools/node_modules/grepmax"
BIN = NPM + "/dist/bin.js"


class Migration(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="gmax migration ")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.binary = self.root / "gmax"
        self.binary.write_text("#!/bin/sh\nexit 99\n")
        self.binary.chmod(0o700)

    def invoke(self, *files, apply=False, success=True, binary=None):
        cmd = [sys.executable, "-B", TOOL, "--bin", binary or self.binary]
        if apply:
            cmd.append("--apply")
        result = subprocess.run([*cmd, *files], capture_output=True, text=True, cwd=self.root)
        self.assertEqual(result.returncode == 0, success, result.stderr)
        return result.stdout

    def test_preview_apply_hooks_and_repeat(self):
        file = self.root / "settings.json"
        names = ("start", "stop", "cwd-changed", "subagent-start", "pre-grep", "activity")
        hooks = [{"type": "command", "command": f'node "{NPM}/plugins/grepmax/hooks/{name}.js" --flag "two words"'}
                 for name in names]
        hooks.append({"command": f'"/opt/bin/node" "{BIN}" status --agent'})
        untouched = [
            {"type": "prompt", "command": f'node "{BIN}"'},
            {"command": f'node "{BIN}" && echo hello'},
            {"command": f'node "{NPM}/plugins/grepmax/hooks/repo-status.js"'},
            {"command": f'custom "{BIN}"'},
            {"command": "node /private/project/dist/bin.js"},
            {"command": "gmax hook start"},
            "opaque",
        ]
        data = {"hooks": {"SessionStart": [{"matcher": "startup", "hooks": hooks + untouched}]}}
        original = json.dumps(data, indent=4).replace("\n", "\r\n").encode()
        file.write_bytes(original)
        file.chmod(0o640)
        self.assertIn("7 recognized", self.invoke(file))
        self.assertEqual(file.read_bytes(), original)
        self.assertFalse(list(self.root.glob("*.gmax-*")))
        self.invoke(file, apply=True)
        self.assertEqual(stat.S_IMODE(file.stat().st_mode), 0o640)
        self.assertIn(b"\r\n", file.read_bytes())
        result = json.loads(file.read_bytes())["hooks"]["SessionStart"][0]
        self.assertEqual(result["matcher"], "startup")
        for name, hook in zip(names, result["hooks"]):
            self.assertEqual(shlex.split(hook["command"]), [str(self.binary), "hook", name, "--flag", "two words"])
        self.assertEqual(shlex.split(result["hooks"][6]["command"]), [str(self.binary), "status", "--agent"])
        self.assertEqual(result["hooks"][7:], untouched)
        self.assertIn("0 recognized", self.invoke(file, apply=True))
        backup, = self.root.glob("settings.json.gmax-backup-*")
        self.assertEqual(backup.read_bytes(), original)
        self.assertEqual(stat.S_IMODE(backup.stat().st_mode), 0o600)

    def test_json_clients_and_codex_comments(self):
        client = self.root / ".claude.json"
        local = {"command": "/usr/bin/node", "args": [BIN, "mcp", "--extra"], "env": {"SECRET": "private"}}
        custom = {"command": "node", "args": [BIN, "query"]}
        project = {"mcpServers": {"gmax": local, "unrelated": local}}
        client.write_text(json.dumps({"projects": {"~/src": project}, "mcpServers": {"grepmax": custom}}))
        opencode = self.root / "opencode.jsonc"
        opencode.write_text('// local\n{"mcp":{"gmax":{"type":"local","command":["node",'
                            + json.dumps(BIN) + ', "mcp"]}}, "url":"https://localhost/*"}\n')
        vscode = self.root / "mcp.json"
        vscode.write_text(json.dumps({"servers": {"gmax": {"command": BIN, "args": ["mcp"]}}}))
        codex = self.root / "config.toml"
        source = ('[mcp_servers."gmax"]\ncommand = "node" # keep\n'
                  f"args = [\n  '{BIN}', \"mcp\", \"--extra\",\n]\n"
                  '[mcp_servers.gmax.env]\nSECRET = "private"\n[mcp_servers.other]\ncommand = "node"\n')
        codex.write_text(source)
        out = self.invoke(client, opencode, vscode, codex, apply=True)
        self.assertNotIn("private", out)
        obj = json.loads(client.read_text())
        servers = obj["projects"]["~/src"]["mcpServers"]
        self.assertEqual(servers["gmax"], {**local, "command": str(self.binary), "args": ["mcp", "--extra"]})
        self.assertEqual(servers["unrelated"], local)
        self.assertEqual(obj["mcpServers"]["grepmax"], custom)
        self.assertEqual(opencode.read_text(), '// local\n{"mcp":{"gmax":{"type":"local","command":['
                         + json.dumps(str(self.binary)) + ', "mcp"]}}, "url":"https://localhost/*"}\n')
        self.assertEqual(json.loads(vscode.read_text())["servers"]["gmax"]["command"], str(self.binary))
        self.assertEqual(codex.read_text(), source.replace('"node"', json.dumps(str(self.binary)), 1).replace(f"'{BIN}',", ""))
        self.assertEqual(tomllib.loads(codex.read_text())["mcp_servers"]["gmax"]["args"], ["mcp", "--extra"])

    def test_droid_template_and_custom_script(self):
        folder = self.root / "hooks" / "gmax"
        folder.mkdir(parents=True)
        start = folder / "gmax_start.js"
        stop = folder / "gmax_stop.js"
        start.write_text('const BIN = "/my/edited/gmax";\nconsole.log("custom")')
        stop.write_text('const { execFileSync } = require("child_process");\n'
                        'try { execFileSync("gmax", ["watch", "stop", "--all"], { stdio: "ignore", timeout: 5000 }); } catch {}')
        data = {"hooks": {
            "SessionStart": [{"matcher": "startup|resume", "hooks": [{"command": f'node "{start}"'}]}],
            "SessionEnd": [{"hooks": [{"command": f'node "{stop}"', "timeout": 10}]}],
        }}
        file = self.root / "settings.json"
        file.write_text(json.dumps(data))
        self.invoke(file, apply=True)
        data["hooks"]["SessionEnd"][0]["hooks"][0]["command"] = shlex.join([str(self.binary), "hook", "droid-stop"])
        self.assertEqual(json.loads(file.read_text()), data)
        self.assertTrue(start.exists() and stop.exists())

    def test_preflight_refuses_unsafe_batch(self):
        first = self.root / ".mcp.json"
        original = json.dumps({"mcpServers": {"gmax": {"command": "node", "args": [BIN, "mcp"]}}})
        first.write_text(original)
        other = self.root / "bad.json"
        other.write_text('{"hooks":{}, "hooks":{}}')
        self.invoke(first, other, apply=True, success=False)
        other.unlink()
        other.symlink_to(first)
        self.invoke(first, other, apply=True, success=False)
        self.invoke(first, apply=True, success=False, binary=self.root / "missing/gmax")
        self.assertFalse(list(self.root.glob("*.gmax-*")))
        self.assertEqual(first.read_text(), original)

    def test_duplicate_hook_and_stale_launcher_refused(self):
        hooks = [{"command": f'node "{NPM}/plugins/grepmax/hooks/start.js"'}]
        file = self.root / "hooks.json"
        config = {"hooks": {"SessionStart": [{"hooks": hooks}, {"hooks": [{"command": "gmax hook start"}]}]}}
        file.write_text(json.dumps(config))
        self.invoke(file, apply=True, success=False)
        self.assertEqual(json.loads(file.read_text()), config)

        config["hooks"]["SessionStart"].pop()
        file.write_text(json.dumps(config))
        legacy = self.root / "node_modules/grepmax/dist/bin.js"
        legacy.parent.mkdir(parents=True)
        self.binary.rename(legacy)
        self.binary.symlink_to(legacy)
        self.invoke(file, apply=True, success=False)
        self.assertEqual(json.loads(file.read_text()), config)
        self.assertFalse(list(self.root.glob("*.gmax-*")))
