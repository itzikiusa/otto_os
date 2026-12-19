"""Loopback-only model fixture for the opt-in installed_offline Rust tests.

The installed CLI sees its genuine protocol, a disposable configuration and
one local model. No subprocess inherits a provider profile or the caller's
environment. Never echo or persist request bodies or authentication headers.
"""

import asyncio
import gzip
import http.server
import io
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
from pathlib import Path


def completions(text, model):
    row = {
        "id": "chatcmpl-local",
        "model": model,
        "object": "chat.completion.chunk",
        "created": 1,
    }
    for delta, finish in [({"role": "assistant", "content": text}, None), ({}, "stop")]:
        yield dict(row, choices=[{"index": 0, "delta": delta, "finish_reason": finish}])
    yield "[DONE]"


def responses(text, model):
    resp = {
        "id": "resp_local",
        "object": "response",
        "status": "in_progress",
        "model": model,
        "created_at": 1,
        "output": [],
    }
    part = {"type": "output_text", "text": text, "annotations": []}
    msg = {
        "type": "message",
        "role": "assistant",
        "id": "msg_local",
        "status": "completed",
        "content": [part],
    }
    yield {"type": "response.created", "response": resp}
    yield {
        "type": "response.output_item.added",
        "output_index": 0,
        "item": dict(msg, status="in_progress", content=[]),
    }
    yield {
        "type": "response.content_part.added",
        "output_index": 0,
        "content_index": 0,
        "item_id": msg["id"],
        "part": dict(part, text=""),
    }
    yield {
        "type": "response.output_text.delta",
        "output_index": 0,
        "content_index": 0,
        "item_id": msg["id"],
        "delta": text,
    }
    yield {
        "type": "response.output_text.done",
        "output_index": 0,
        "content_index": 0,
        "item_id": msg["id"],
        "text": text,
    }
    yield {
        "type": "response.content_part.done",
        "output_index": 0,
        "content_index": 0,
        "item_id": msg["id"],
        "part": part,
    }
    yield {"type": "response.output_item.done", "output_index": 0, "item": msg}
    yield {
        "type": "response.completed",
        "response": dict(
            resp,
            status="completed",
            output=[msg],
            usage={"input_tokens": 12, "output_tokens": 4, "total_tokens": 16},
        ),
    }


def messages(text, model):
    msg = {
        "type": "message",
        "id": "msg_local",
        "role": "assistant",
        "model": model,
        "content": [],
        "stop_reason": None,
        "stop_sequence": None,
        "usage": {"input_tokens": 12, "output_tokens": 0},
    }
    yield {"type": "message_start", "message": msg}
    yield {
        "type": "content_block_start",
        "index": 0,
        "content_block": {"type": "text", "text": ""},
    }
    yield {
        "type": "content_block_delta",
        "index": 0,
        "delta": {"type": "text_delta", "text": text},
    }
    yield {"type": "content_block_stop", "index": 0}
    yield {
        "type": "message_delta",
        "delta": {"stop_reason": "end_turn", "stop_sequence": None},
        "usage": {"output_tokens": 4},
    }
    yield {"type": "message_stop"}


def gemini(text, model):
    yield {
        "candidates": [
            {
                "index": 0,
                "content": {"role": "model", "parts": [{"text": text}]},
                "finishReason": "STOP",
            }
        ],
        "usageMetadata": {
            "promptTokenCount": 12,
            "candidatesTokenCount": 4,
            "totalTokenCount": 16,
        },
    }


BODY_LIMIT = 2_000_000
MODELS = {
    "claude": "claude-sonnet-4-6",
    "codex": "gpt-5.4",
    "gemini": "gemini-2.5-flash",
    "opencode": "local",
    "pi": "local",
}


def reply(payload):
    # Check the model-facing roles and sequence. A stray marker in a
    # system prompt or tool schema cannot stand in for a missing turn.
    history = (
        payload.get("messages") or payload.get("input") or payload.get("contents") or []
    )
    seen = []
    for msg in history:
        if not isinstance(msg, dict):
            continue
        role = msg.get("role")
        if role not in ("user", "assistant", "model"):
            continue
        body = json.dumps(msg.get("content", msg.get("parts")), ensure_ascii=False)
        for marker in (
            "otto_first_λ",
            "echo_one",
            "otto_follow_π",
            "echo_two",
            "otto_third_δ",
        ):
            if marker in body:
                seen.append(("assistant" if role == "model" else role, marker))
    expected = [
        ("user", "otto_first_λ"),
        ("assistant", "echo_one"),
        ("user", "otto_follow_π"),
        ("assistant", "echo_two"),
        ("user", "otto_third_δ"),
    ]
    for count, answer in [(1, "echo_one"), (3, "echo_two"), (5, "echo_three")]:
        if seen == expected[:count]:
            return answer
    return "missing_context"


class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def emit(self, data, content_type="application/json"):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.emit(b'{"object":"list","data":[]}')

    def do_POST(self):
        path = self.path.split("?")[0]
        size = int(self.headers.get("content-length", "0"))
        if not 0 < size <= BODY_LIMIT:
            return self.send_error(413)
        body = self.rfile.read(size)
        if self.headers.get("content-encoding") == "gzip":
            with gzip.GzipFile(fileobj=io.BytesIO(body)) as compressed:
                body = compressed.read(BODY_LIMIT + 1)
            if len(body) > BODY_LIMIT:
                return self.send_error(413)
        if not body.startswith(b"{"):
            return self.send_error(400)
        j = json.loads(body)
        model = j.get("model")
        if not model and "/models/" in path:
            model = path.rsplit("/models/", 1)[1].split(":")[0]
        result = reply(j) if model == self.server.model else "unexpected_model"
        if path.endswith("count_tokens"):
            return self.emit(b'{"input_tokens":12,"totalTokens":12}')
        if path.endswith("/messages") and not j.get("stream"):
            return self.emit(
                json.dumps(
                    {
                        "type": "message",
                        "id": "msg_local",
                        "role": "assistant",
                        "model": model,
                        "content": [{"type": "text", "text": result}],
                        "stop_reason": "end_turn",
                        "stop_sequence": None,
                        "usage": {"input_tokens": 12, "output_tokens": 4},
                    }
                ).encode()
            )
        kind = (
            messages
            if path.endswith("/messages")
            else responses
            if path.endswith("/responses")
            else gemini
            if "GenerateContent" in path
            else completions
        )
        lines = []
        for i, event in enumerate(kind(result, model)):
            if kind == responses:
                event["sequence_number"] = i
            if kind in [messages, responses]:
                lines.append("event: " + event["type"] + "\n")
            lines.append(
                "data: "
                + (event if isinstance(event, str) else json.dumps(event))
                + "\n\n"
            )
        self.emit("".join(lines).encode(), "text/event-stream")


def serve(provider):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model)
    server.model = MODELS[provider]
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port


def isolated(k, home, port, argv):
    # Only grant read access to the selected executable in a user's home.
    # The npm launcher would need access to a wider tree. Resolve the native
    # Codex binary directly and keep the rest of the profile inaccessible.
    program = shutil.which(k)
    if not program:
        raise FileNotFoundError(f"{k} must be installed on PATH")
    path = Path(program).resolve()
    if k == "codex" and path.name == "codex.js":
        path = next(path.parents[2].glob("codex-darwin-*/vendor/*/bin/codex"))
    for value in (path, home):
        if any(char in str(value) for char in ['"', "\\", "\n", "\r"]):
            raise ValueError("unsupported path character in local fixture")
    home = Path(home).resolve()

    profile = f'''(version 1)
(allow default)
(deny network*)
(deny file-read* (subpath "/Users"))
(deny file-write*)
(allow file-write* (subpath "{home.parent}") (literal "/dev/null"))
(allow file-read* (subpath "{home}") (literal "{path}"))
(deny mach-lookup (global-name "com.apple.securityd") (global-name "com.apple.securityd.xpc") (global-name "com.apple.secd") (global-name "com.apple.SecurityServer"))
'''
    if port is not None:
        profile += f'(allow network-outbound (remote tcp "localhost:{port}"))\n'
    elif k == "agy":
        # Even a signed-out client binds its language server before it
        # answers session/new. Keep all outbound connections disabled.
        profile += '(allow network-bind (local tcp "localhost:*"))\n'
        profile += '(allow network-inbound (local tcp "localhost:*"))\n'
    if k == "opencode" and argv[:1] == ["acp"]:
        # ACP also connects to its own HTTP server. Restrict it to a
        # dedicated loopback port alongside the synthetic model endpoint.
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            service = sock.getsockname()[1]
        profile += f'(allow network-bind (local tcp "localhost:{service}"))\n'
        profile += f'(allow network-inbound (local tcp "localhost:{service}"))\n'
        profile += f'(allow network-outbound (remote tcp "localhost:{service}"))\n'
        argv = [*argv, "--hostname", "127.0.0.1", "--port", str(service)]
    env = {
        "PATH": "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        "HOME": str(home),
        "TMPDIR": str(home) + "/",
        "LANG": "en_US.UTF-8",
        "USER": "otto-fixture",
        "LOGNAME": "otto-fixture",
        "TERM": "dumb",
        "XDG_CONFIG_HOME": str(home / ".config"),
        "XDG_DATA_HOME": str(home / ".local/share"),
        "XDG_STATE_HOME": str(home / ".local/state"),
        "XDG_CACHE_HOME": str(home / ".cache"),
        "DISABLE_TELEMETRY": "1",
        "DISABLE_AUTOUPDATER": "1",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        "OPENCODE_DISABLE_AUTOUPDATE": "true",
        "OPENCODE_DISABLE_MODELS_FETCH": "true",
        "OPENCODE_DISABLE_DEFAULT_PLUGINS": "true",
        "PI_SKIP_VERSION_CHECK": "1",
        "NO_COLOR": "1",
    }
    return ["/usr/bin/sandbox-exec", "-p", profile, str(path), *argv], env


async def signed_out(provider, argv):
    """Probe the installed ACP startup contract without ever sending authenticate."""
    with tempfile.TemporaryDirectory(prefix="otto-offline-", dir="/private/tmp") as d:
        home, cwd = Path(d) / "home", Path(d) / "workspace"
        home.mkdir()
        cwd.mkdir()
        cmd, env = isolated(provider, home, None, argv)
        proc = await asyncio.create_subprocess_exec(
            *cmd,
            cwd=cwd,
            env=env,
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL,
        )

        async def request(number, method, params):
            msg = {"jsonrpc": "2.0", "id": number, "method": method, "params": params}
            proc.stdin.write(json.dumps(msg).encode() + b"\n")
            await proc.stdin.drain()
            while line := await proc.stdout.readline():
                row = json.loads(line)
                if "method" not in row and row.get("id") == number:
                    return row
            raise RuntimeError(f"{provider} closed before answering {method}")

        try:
            init = {"protocolVersion": 1, "clientCapabilities": {}}
            first = await asyncio.wait_for(request(1, "initialize", init), 10)
            result = first.get("result", {})
            if result.get("protocolVersion") != 1 or not result.get("authMethods"):
                raise RuntimeError(f"{provider} did not advertise ACP v1 with sign-in")
            start = {"cwd": str(cwd), "mcpServers": []}
            second = await asyncio.wait_for(request(2, "session/new", start), 10)
            if second.get("error", {}).get("code") != -32000:
                raise RuntimeError(f"{provider} did not report authentication required")
            print(f"{provider} ACP v1 signed-out handshake passed")
        finally:
            proc.stdin.close()
            try:
                await asyncio.wait_for(proc.wait(), 3)
            except asyncio.TimeoutError:
                proc.kill()
                await proc.wait()


def profile(k, home, argv):
    port = serve(k)
    cmd, env = isolated(k, home, port, argv)
    base = "http://127.0.0.1:" + str(port)

    def config(name, data):
        dest = home / name
        dest.parent.mkdir(exist_ok=True, parents=True)
        dest.write_text(json.dumps(data) if isinstance(data, dict) else data)
        return str(dest)

    if k == "opencode":
        env["OPENCODE_CONFIG"] = config(
            ".config/opencode/opencode.json",
            {
                "provider": {
                    "fixture": {
                        "npm": "@ai-sdk/openai-compatible",
                        "name": "Local",
                        "options": {"baseURL": base + "/v1", "apiKey": "local"},
                        "models": {"local": {"name": "Local"}},
                    }
                },
                "model": "fixture/local",
                "small_model": "fixture/local",
                "enabled_providers": ["fixture"],
                "autoupdate": False,
            },
        )
    elif k == "pi":
        config(
            ".pi/agent/models.json",
            {
                "providers": {
                    "fixture": {
                        "baseUrl": base + "/v1",
                        "api": "openai-completions",
                        "apiKey": "local",
                        "models": [
                            {
                                "id": "local",
                                "name": "Local",
                                "reasoning": True,
                                "contextWindow": 32000,
                                "maxTokens": 2000,
                            }
                        ],
                    }
                }
            },
        )
        config(
            ".pi/agent/settings.json",
            {
                "defaultProvider": "fixture",
                "defaultModel": "local",
                "enableSkillCommands": False,
            },
        )
    elif k == "claude":
        env.update(
            {
                "ANTHROPIC_BASE_URL": base,
                "ANTHROPIC_API_KEY": "local",
                "CLAUDE_CONFIG_DIR": str(home / ".claude"),
                "CLAUDE_CODE_ENABLE_TELEMETRY": "0",
                "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS": "1",
            }
        )
    elif k == "codex":
        config(
            ".codex/config.toml",
            'model = "gpt-5.4"\nmodel_provider = "fixture"\ncheck_for_update_on_startup = false\ncli_auth_credentials_store = "file"\n[analytics]\nenabled = false\n[model_providers.fixture]\nname = "Local"\nbase_url = "'
            + base
            + '/v1"\nwire_api = "responses"\nsupports_websockets = false\n',
        )
        env["CODEX_HOME"] = str(home / ".codex")
    elif k == "gemini":
        env.update(
            {
                "GOOGLE_GEMINI_BASE_URL": base,
                "GEMINI_API_KEY": "local",
                "GEMINI_CLI_NO_RELAUNCH": "true",
            }
        )
        config(
            ".gemini/trustedFolders.json", {str(Path.cwd().resolve()): "TRUST_FOLDER"}
        )
        config(
            ".gemini/settings.json",
            {
                "security": {"auth": {"selectedType": "gemini-api-key"}},
                "general": {
                    "enableAutoUpdate": False,
                    "enableAutoUpdateNotification": False,
                },
            },
        )
    return cmd, env


def direct(k):
    """Control run with the same synthetic endpoint in noninteractive CLI mode."""
    opts = {
        "claude": ["-p", "--model", MODELS["claude"]],
        "codex": ["exec", "--skip-git-repo-check", "--model", MODELS["codex"]],
        "gemini": ["-m", MODELS["gemini"], "-p"],
        "pi": ["--model", "fixture/local", "-p"],
        "opencode": ["run", "--model", "fixture/local"],
    }
    with tempfile.TemporaryDirectory(
        prefix="otto-offline-", dir="/private/tmp"
    ) as base:
        with tempfile.TemporaryDirectory(dir=base) as home:
            cwd = Path(base) / "workspace"
            cwd.mkdir()
            os.chdir(cwd)
            try:
                cmd, env = profile(k, Path(home), [*opts[k], "otto_first_λ"])
                result = subprocess.run(
                    cmd,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=30,
                )
            finally:
                os.chdir("/private/tmp")
            if result.returncode or b"echo_one" not in result.stdout:
                raise RuntimeError(f"{k} failed the direct CLI control")
            print(f"{k} direct CLI passed")


if __name__ == "__main__":
    if sys.platform != "darwin":
        raise ValueError("requires macOS sandbox-exec")
    if sys.argv[1:] == ["--signed-out"]:
        asyncio.run(signed_out("grok", ["--permission-mode", "default", "agent", "stdio"]))
        asyncio.run(signed_out("agy", ["acp"]))
        sys.exit(0)
    if sys.argv[1:] == ["--direct"]:
        for k in MODELS:
            direct(k)
        sys.exit(0)
    k = sys.argv[1]
    if k not in MODELS:
        raise ValueError("expected a supported local fixture")
    workspace = Path.cwd().resolve()
    if (
        workspace.name != "workspace"
        or workspace.parent.parent != Path("/private/tmp")
        or not workspace.parent.name.startswith("otto-offline-")
    ):
        raise ValueError("requires the disposable test checkout on macOS")
    with tempfile.TemporaryDirectory(dir=workspace.parent) as scratch:
        home = Path(scratch)
        args, env = profile(k, home, sys.argv[2:])
        for name in ("OPENCODE_CONFIG_CONTENT", "CLAUDE_CODE_ENTRYPOINT"):
            if name in os.environ:
                env[name] = os.environ[name]
        sys.exit(subprocess.call(args, env=env))
