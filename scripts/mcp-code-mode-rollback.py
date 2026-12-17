#!/usr/bin/env python3
"""Exercise original → new → original → new on one disposable database.

Requires two ottod builds. Verifies classic catalogs against the pre-v2
snapshot and reuses the exact same owner, workspace and MCP credential.
The temporary data directory never points to an installed Otto instance.
"""

import argparse
import hashlib
import json
import os
import socket
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def message(method, **params):
    return {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}


def boot_once(tmp, binary, step, state):
    # Reboot with the same files and credentials, using a new ephemeral port.
    root = state.get("root", "")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    base = f"http://127.0.0.1:{port}"
    env = {
        "PATH": os.environ["PATH"],
        "HOME": tmp,
        "OTTO_PORT": str(port),
        "OTTO_DATA_DIR": tmp + "/data",
        "SHELL": "/bin/zsh",
        "OTTO_SELF_IMPROVE": "0",
        "OTTO_CLI_UPDATE": "0",
        "OTTO_E2E": "1",
        "OTTO_SECRETS": "file",
        "OTTO_SECRETS_ALLOW_PLAINTEXT": "1",
        "OTTO_PLUGINS_HOME": tmp + "/plugins",
        "OTTO_CONTEXT_ROOT": tmp + "/context",
        "OTTO_TAILSCALE_CLI": tmp + "/no-tailscale",
        "CLAUDE_BIN": tmp + "/no-claude",
    }
    daemon = subprocess.Popen(
        [binary], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )
    try:

        def api(method, path, data=None, token=None):
            req = urllib.request.Request(
                base + "/api/v1" + path,
                method=method,
                data=compact(data).encode() if data is not None else None,
                headers={
                    "Authorization": "Bearer " + (token or root),
                    "Content-Type": "application/json",
                },
            )
            try:
                with urllib.request.urlopen(req, timeout=35) as res:
                    body = res.read()
                    return json.loads(body) if body else None
            except urllib.error.HTTPError as exc:
                raise RuntimeError(
                    f"{method} {path}: {exc.code} {exc.read()[:450]}"
                ) from exc

        for _ in range(180):
            try:
                api("GET", "/health")
                break
            except OSError:
                if daemon.poll() is not None:
                    raise RuntimeError("test daemon exited")
                time.sleep(0.25)
        else:
            raise RuntimeError("Temporary daemon did not start")

        if step == 0:
            root = state["root"] = api(
                "POST",
                "/onboarding/root",
                {"password": "temporary-proof-password", "display_name": "Test"},
            )["token"]
            w = Path(tmp) / "workspace"
            w.mkdir()
            state["ws"] = api(
                "POST", "/workspaces", {"name": "Rollback fixture", "root_path": str(w)}
            )["id"]
            api("PATCH", "/mcp/otto-server", {"enabled": True})
            state["client"] = api(
                "POST",
                "/mcp/tokens",
                {"label": "before", "scope": {"allow_writes": True}},
            )["token"]
        ws, client = state["ws"], state["client"]
        path = f"/workspaces/{ws}/mcp/session-attach"
        status = api("GET", "/mcp/otto-server")
        attach = api("GET", path)
        assert attach["workspace_id"] == ws
        classic = step in [0, 2]
        assert ("code_apis" in status) == (not classic)
        assert ("code_mode" in attach) == (not classic)
        name = "otto.rest_get_design_projects"
        native = "canvas_create_scene"
        # Change v2-only settings before reverting to the old binary.
        if step == 1:
            assert attach["code_mode"] is False
            attach = api("PATCH", path, {"enabled": True, "code_mode": True})
            assert attach["code_mode"]
            status = api(
                "PATCH",
                "/mcp/otto-server",
                {
                    "code_apis": [name],
                    "code_native": [
                        t["name"] for t in status["code_native"] if t["name"] != native
                    ],
                },
            )
        if step >= 1:
            assert attach["attached"] is True
        if not classic:
            assert [t["name"] for t in status["code_apis"] if t["enabled"]] == [name]
            assert [t["name"] for t in status["code_native"] if not t["enabled"]] == [
                native
            ]
            assert attach["code_mode"] is True

        # Classic HTTP, external stdio and session stdio must all survive.
        def rpc(query, m):
            return api("POST", "/mcp/http" + query, m, client)["result"]

        def stdio(cmd):
            env2 = dict(
                env,
                OTTO_MCP_BASE=base,
                OTTO_API_TOKEN=client,
                OTTO_MCP_TOKEN=root,
                OTTO_MCP_PROFILES="default",
            )
            resp = subprocess.run(
                [binary, cmd],
                env=env2,
                text=True,
                capture_output=True,
                check=True,
                input=compact(message("tools/list")) + "\n",
                timeout=25,
            )
            return next(
                json.loads(l)["result"]["tools"]
                for l in resp.stdout.splitlines()
                if "result" in json.loads(l)
            )

        types = {
            "http": rpc("", message("tools/list"))["tools"],
            "external": stdio("mcp-server"),
            "session": stdio("mcp-tools"),
        }
        result = {
            "build": "original" if classic else "new",
            "classic": {},
            "code_mode": attach.get("code_mode"),
        }
        for transport, tools in types.items():
            baseline = state["baseline"]["default_" + transport]
            digest = hashlib.sha256(compact(tools).encode()).hexdigest()
            assert digest == baseline["sha256"], (step, transport, len(tools), digest)
            result["classic"][transport] = len(tools)
        req = message("tools/call", name="otto.list_workspaces", arguments={})
        one = json.loads(rpc("", req)["content"][0]["text"])
        assert one["executed"] and [w["id"] for w in one["content"]["items"]] == [ws], (
            step
        )
        result["classic_read"] = True
        if not classic:
            assert [
                t["name"] for t in rpc("?mode=code", message("tools/list"))["tools"]
            ] == ["otto_search", "otto_execute"]
            assert name not in [t["name"] for t in types["http"]]
            result.update(enabled_rest=1, disabled_native=1)
        return result
    finally:
        if daemon.poll() is None:
            daemon.terminate()
            daemon.wait(timeout=30)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("original", type=Path, help="path to the pre-v2 ottod build")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/ottod"))
    parser.add_argument(
        "--baseline",
        type=Path,
        default=Path("docs/reviews/mcp-code-mode/baseline.json"),
    )
    args = parser.parse_args()
    if not __debug__:
        parser.error("Run without -O to enable verification assertions")
    original, new = args.original.resolve(strict=True), args.binary.resolve(strict=True)
    if original.samefile(new):
        parser.error("Provide two separate builds")
    with tempfile.TemporaryDirectory(prefix="otto-code-mode-rollback-") as tmp:
        state = {"baseline": json.loads(args.baseline.read_text())}
        results = []
        for i, binary in enumerate([original, new, original, new]):
            results.append(boot_once(tmp, binary, i, state))
        print(
            json.dumps(
                {
                    "same_database": True,
                    "original_credential": True,
                    "same_workspace": True,
                    "hashes_verified": 12,
                    "boots": results,
                },
                indent=2,
            )
        )
