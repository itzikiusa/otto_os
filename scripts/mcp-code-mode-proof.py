#!/usr/bin/env python3
"""Measure real tools/list responses on a fresh throwaway daemon. Requires tiktoken."""

import argparse
import hashlib
import json
import os
import shlex
import socket
import subprocess
import tempfile
import time
import urllib.request
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path

import tiktoken


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def per_tool_counts(client_tools, session):
    """Measure each serialized object on its own. Whole arrays are tokenized separately."""
    counts = {}
    encoders = {
        key: tiktoken.get_encoding(key) for key in ("o200k_base", "cl100k_base")
    }
    for tool in client_tools:
        name = tool["name"].removeprefix("mcp__otto__")
        pair = compact(session[name]), compact(tool)
        counts[name] = {
            key: [len(encoder.encode_ordinary(obj)) for obj in pair]
            for key, encoder in encoders.items()
        }
    return counts


def measure(tools):
    data = compact(tools)
    return dict(
        tools=len(tools),
        bytes=len(data.encode()),
        sha256=hashlib.sha256(data.encode()).hexdigest(),
        **{
            enc: len(tiktoken.get_encoding(enc).encode_ordinary(data))
            for enc in ("o200k_base", "cl100k_base")
        },
    )


def message(method, **params):
    return {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}


def sweep_catalog(tools, search):
    """Transpose one distinct pair in the longest word of every operation."""
    names = sorted(tools)
    for start in range(0, len(names), 16):
        batch = names[start : start + 16]
        response = search(names=batch, limit=16)
        assert sorted(t["name"] for t in response["tools"]) == batch

    ranks = Counter()
    misses = []
    for name in names:
        words = name.removeprefix("otto.").split("_")
        # Preserve method and prefix for REST operations. Prefer an actual
        # path segment, not the HTTP verb, when one can be perturbed.
        candidates = sorted(
            range(len(words)),
            key=lambda i: (i >= 2 or words[0] != "rest", len(words[i])),
            reverse=True,
        )
        for i in candidates:
            word = words[i]
            at = next((j for j in range(1, len(word)) if word[j - 1] != word[j]), None)
            if at and len(word) > 2:
                words[i] = word[: at - 1] + word[at] + word[at - 1] + word[at + 1 :]
                break
        else:
            raise AssertionError(name)
        query = " ".join(words)
        result = search(query=query, limit=50)
        found = [t["name"] for t in result["tools"]]
        if name in found:
            ranks[found.index(name) + 1] += 1
        else:
            misses.append({"name": name, "query": query, "total": result["total"]})
    return {
        "exact_verified": len(names),
        "tested": len(names),
        "top_1": ranks[1],
        "top_10": sum(n for rank, n in ranks.items() if rank <= 10),
        "top_50": sum(ranks.values()),
        "misses": misses,
        "rank_counts": dict(sorted(ranks.items())),
    }


def verify_startup(
    api, binary, ws, root, expected, status, cleanup, rankings, examples_enabled
):
    """Start real shell sessions. No token is read, copied or passed on argv."""
    endpoint = f"/workspaces/{ws}/mcp/session-attach"
    sessions = f"/workspaces/{ws}/sessions"

    def spawn(mode):
        updated = api("PATCH", endpoint, {"enabled": True, "code_mode": mode})
        assert updated["attached"] and updated["code_mode"] == mode
        sid = api(
            "POST",
            sessions,
            {
                "kind": "agent",
                "provider": "shell",
                "title": "Bridge probe",
                "cwd": str(root),
                "meta": {},
            },
        )["id"]
        # PTY holders intentionally outlive a stopped daemon. Release only
        # our two temporary sessions while this daemon is still available.
        cleanup.callback(api, "POST", f"/sessions/{sid}/kill")
        return sid

    def exchange(sid, batch):
        # The managed shell supplies the identity. Files contain only public
        # requests and fixture responses. Never extract a session credential.
        seq = next(sequence)
        src = root / f"requests-{seq}.jsonl"
        dst = root / f"results-{seq}.jsonl"
        tmp = root / f"writing-{seq}.jsonl"
        src.write_text(
            "".join(compact(dict(m, id=i)) + "\n" for i, m in enumerate(batch, 1))
        )
        cmd = (
            shlex.join([str(binary), "mcp-tools"])
            + " < "
            + shlex.quote(str(src))
            + " > "
            + shlex.quote(str(tmp))
        )
        cmd += " && " + shlex.join(["mv", str(tmp), str(dst)])
        api("POST", f"/sessions/{sid}/input", {"text": cmd, "submit": True})
        for _ in range(1200 if len(batch) > 1 else 250):
            if dst.is_file():
                responses = {
                    obj["id"]: obj["result"]
                    for obj in map(json.loads, dst.read_text().splitlines())
                    if "result" in obj
                }
                assert len(responses) == len(batch)
                return [responses[i] for i in range(1, len(batch) + 1)]
            time.sleep(0.05)
        raise AssertionError(f"Bridge did not respond for step {seq}")

    def send(sid, msg):
        return exchange(sid, [msg])[0]

    sequence = iter(range(1, 1000))
    code = spawn(True)
    assert send(code, message("tools/list"))["tools"] == expected
    classic = spawn(False)
    count = len(send(classic, message("tools/list"))["tools"])
    assert count > 2
    assert send(code, message("tools/list"))["tools"] == expected
    read = message(
        "tools/call",
        name="otto_execute",
        arguments={"code": 'return call("otto_list_workspaces", {});'},
    )
    reply = send(code, read)
    assert not reply["isError"] and ws in compact(reply)

    def decode(reply):
        return json.loads(reply["content"][0]["text"])

    native_tools = [t["name"] for t in status["code_native"]]
    create = "canvas_create_scene"
    native_write = message(
        "tools/call",
        name="otto_execute",
        arguments={"code": 'return call("canvas_create_scene",{title:"Proof"});'},
    )
    api(
        "PATCH",
        "/mcp/otto-server",
        {"code_native": [n for n in native_tools if n != create]},
    )
    assert decode(send(code, native_write))["is_error"]
    api("PATCH", "/mcp/otto-server", {"code_native": native_tools})
    scenes = "/workspaces/" + ws + "/canvas/scenes"

    def approved_call(target, request, before=lambda: True):
        with ThreadPoolExecutor(max_workers=1) as pool:
            pending = pool.submit(send, code, request)
            for _ in range(80):
                queue = api("GET", "/mcp/approvals?status=pending")
                item = next((a for a in queue if a["tool"] == target), None)
                if item:
                    break
                if pending.done():
                    raise AssertionError(pending.result())
                time.sleep(0.1)
            assert item and item["requested_by_session_id"] == code and before(), queue
            api("POST", "/mcp/approvals/" + item["id"] + "/decide", {"approved": True})
            result = decode(pending.result())
            if result["decision"] == "pending_approval":
                result = decode(send(code, request))
            assert result["completed"] == [target], result
            return result["content"]

    scene = approved_call(create, native_write, lambda: not api("GET", scenes))
    assert scene.get("scene_id") and len(api("GET", scenes)) == 1, scene

    def ui_page(offset):
        request = message(
            "tools/call",
            name="otto_search",
            arguments={
                "groups": ["ui"],
                "schemas": True,
                "limit": 50,
                "offset": offset,
            },
        )
        return decode(send(code, request))["content"]

    def searches(queries, **filters):
        batch = [
            message(
                "tools/call",
                name="otto_search",
                arguments={
                    "queries" if isinstance(q, list) else "query": q,
                    "limit": 50,
                    **filters,
                },
            )
            for q in queries
        ]
        return [decode(reply)["content"] for reply in exchange(code, batch)]

    stub = "otto_ui_request_control"
    ui_names = {
        "otto_" + t["name"][5:]
        for t in status["tools"]
        if t["name"].startswith("otto.ui_")
    }
    assert [t["name"] for t in ui_page(0)["tools"]] == [stub]
    variants = {}
    if examples_enabled:
        from mcp_code_mode_search import example_variants

        variants["before"] = example_variants(searches, granted=False)
    if rankings is not None:
        from mcp_code_mode_search import ui_requests

        rankings.update(ui_requests(ui_names, True, searches))
    for sid in (classic, code):
        api("POST", f"/sessions/{sid}/ui-control", {"enabled": True})
    granted = send(classic, message("tools/list"))["tools"]
    classic_ui = {
        t["name"]: t["inputSchema"] for t in granted if t["name"].startswith("otto_ui_")
    }
    assert classic_ui.keys() == ui_names
    assert len(granted) == count - 1 + len(ui_names)
    assert send(code, message("tools/list"))["tools"] == expected
    current = {}
    offset = 0
    while offset is not None:
        page = ui_page(offset)
        for tool in page["tools"]:
            assert tool["name"] not in current
            current[tool["name"]] = tool["inputSchema"]
        offset = page["next_offset"]
    assert current == classic_ui
    if rankings is not None:
        rankings.update(ui_requests(ui_names, False, searches))
    # Exercise the manager-supplied identity with both grant systems on.
    # Keep UI authority separate from the REST approval, even for a read.
    rest = [t["name"] for t in status["code_apis"]]
    api("PATCH", "/mcp/otto-server", {"code_apis": rest})
    browse = message("tools/call", name="otto_search", arguments={"limit": 1})
    expanded_total = decode(send(code, browse))["content"]["total"]
    assert expanded_total == len(granted) + len(rest), expanded_total
    if examples_enabled:
        variants["after"] = example_variants(searches, granted=True)
    if rankings is not None:
        from mcp_code_mode_search import collect

        for sample, prefix in (
            ("ui_paraphrase", "ui"),
            ("ui_unseen", "ui_unseen"),
            ("ui_holdout", "ui_holdout"),
            ("ui_validation", "ui_validation"),
        ):
            cases = {r["target"]: r["query"] for r in rankings[sample]["rows"]}
            for label, filters in (("plus", {}), ("filtered", {"groups": ["ui"]})):
                rankings[prefix + "_" + label] = collect(
                    cases, searches(list(cases.values()), **filters)
                )
    examples = [
        "ussing otto create pr",
        "create Jira story, under BLUE42 board",
        "query AWS STG database",
        "open the pull request screen",
    ]
    combined = decode(
        send(
            code,
            message(
                "tools/call",
                name="otto_search",
                arguments={"queries": examples, "limit": 4},
            ),
        )
    )["content"]
    top = [t["name"] for t in combined["tools"]]
    assert top == [
        "otto_create_pr",
        "otto_create_issue",
        "otto_db_query",
        "otto_ui_git_tab",
    ], top
    target = "otto.rest_get_design_projects"
    read_projects = message(
        "tools/call",
        name="otto_execute",
        arguments={
            "code": f'return call("{target}",{{query:{{workspace_id:"{ws}"}}}});'
        },
    )
    approved_call(target, read_projects)
    api("PATCH", "/mcp/otto-server", {"code_apis": []})
    assert decode(send(code, read_projects))["is_error"]
    api("POST", f"/sessions/{code}/ui-control", {"enabled": False})
    assert [t["name"] for t in ui_page(0)["tools"]] == [stub]
    blocked = decode(
        send(
            code,
            message(
                "tools/call",
                name="otto_execute",
                arguments={"code": 'return call("otto_ui_state",{});'},
            ),
        )
    )
    assert blocked["is_error"] and not blocked["completed"]
    exercises = {}
    if examples_enabled:
        from mcp_code_mode_examples import exercise

        def request(name, args):
            return decode(send(code, message("tools/call", name=name, arguments=args)))

        exercises = exercise(api, code, ws, root, request)
    return {
        "examples": exercises,
        "variants": variants,
        "ui_schemas": len(current),
        "managed_expanded": expanded_total,
        "combined_requests": examples,
        "combined_matches": top,
        "managed_rest_read": target,
        "rest_disabled_refused": True,
        "ui_request_before_and_after": stub,
        "ui_revoked_call_blocked": True,
        "classic_granted": measure(granted),
        "code_granted": measure(expected),
        "switches": len(native_tools),
        "disabled_refused": True,
        "requires_approval": create,
        "scenes_before": 0,
        "scenes_after": 1,
        "code_tools": len(expected),
        "classic_tools": count,
        "existing_code_session_unchanged": True,
        "native_read": True,
    }


def time_http(http, decode, call, program):
    """Warm local round trips, rotating the case order between trials."""
    v2 = "?mode=code"

    def workflow(version):
        if version == "v1":
            workspace = decode(http(call("otto.list_workspaces")))["content"]["items"][
                0
            ]
            repos = decode(http(call("otto.list_repos", workspace_id=workspace["id"])))[
                "content"
            ]["repos"]
            return {"name": workspace["name"], "repos": len(repos)}
        if version == "discovery":
            page = decode(
                http(
                    call(
                        "otto_search",
                        names=["otto.list_workspaces", "otto.list_repos"],
                        schemas=True,
                    ),
                    v2,
                )
            )
            assert page["content"]["total"] == 2
        return decode(http(program, v2))["content"]

    def measure_case(name):
        start = time.perf_counter()
        if name.startswith("list_"):
            tools = http(message("tools/list"), v2 if name == "list_v2" else "")[
                "tools"
            ]
            assert len(tools) == 2 if name == "list_v2" else len(tools) > 2
        else:
            assert workflow(name) == {"name": "Proof", "repos": 0}
        return round((time.perf_counter() - start) * 1000, 3)

    order = ["list_v1", "list_v2", "v1", "discovery", "known"]
    samples = {key: [] for key in order}
    for key in order:
        measure_case(key)
    for _ in range(25):
        for key in order:
            samples[key].append(measure_case(key))
        order.append(order.pop(0))
    return samples


def time_fuzzy_search(api, tokens, phrases):
    """Real searches over HTTP. Keep tokenizer work outside the timed interval."""
    cases = {
        "summaries": {"query": phrases[0]},
        "schemas": {"query": phrases[0], "schemas": True},
        "first": {"query": phrases[0], "schemas": True, "limit": 1},
        "three_tasks": {"queries": phrases, "schemas": True},
    }
    order = [(size, key) for size in tokens for key in cases]
    samples = {size: {} for size in tokens}
    for run in range(26):
        for size, key in order:
            req = message("tools/call", name="otto_search", arguments=cases[key])
            start = time.perf_counter()
            res = api("POST", "/mcp/http?mode=code", req, tokens[size])["result"]
            page = json.loads(res["content"][0]["text"])["content"]
            ms = round((time.perf_counter() - start) * 1000, 3)
            names = [t["name"] for t in page["tools"]]
            if run == 0:
                assert names[0] == "otto.create_pr", names
                samples[size][key] = {
                    "arguments": cases[key],
                    "matches": page["total"],
                    "returned": names,
                    "tokens": {
                        enc: [
                            len(tiktoken.get_encoding(enc).encode_ordinary(compact(v)))
                            for v in (req, res)
                        ]
                        for enc in ("o200k_base", "cl100k_base")
                    },
                    "ms": [],
                }
            else:
                assert samples[size][key]["returned"] == names
                samples[size][key]["ms"].append(ms)
        order.append(order.pop(0))
    return samples


def run(
    binary,
    tmp,
    baseline,
    compare,
    declarations,
    inventory,
    sweep,
    timing,
    requests=None,
    examples_enabled=False,
    settings=None,
):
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
        root = ""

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
        root = api(
            "POST",
            "/onboarding/root",
            {"password": "temporary-proof-password", "display_name": "Test"},
        )["token"]
        report = {}
        if settings:
            from mcp_code_mode_search import evaluate_settings

            rows, report["settings"] = evaluate_settings(api)
            settings.write_text(compact(rows) + "\n")
            report["settings"]["requests"] = {
                key: {k: v for k, v in run.items() if k != "rows"}
                for key, run in rows.items()
            }
        status = api("PATCH", "/mcp/otto-server", {"enabled": True})
        client = api(
            "POST", "/mcp/tokens", {"label": "proof", "scope": {"allow_writes": True}}
        )["token"]

        def http(msg, query=""):
            return api("POST", "/mcp/http" + query, msg, client)["result"]

        def stdio(command, *flags, msg=None):
            child_env = dict(
                env,
                OTTO_MCP_BASE=base,
                OTTO_API_TOKEN=client,
                OTTO_MCP_TOKEN=root,
                OTTO_MCP_PROFILES="default",
            )
            reply = subprocess.run(
                [binary, command, *flags],
                env=child_env,
                check=True,
                input=compact(msg or message("tools/list")) + "\n",
                text=True,
                capture_output=True,
                timeout=25,
            )
            return next(
                json.loads(line)["result"]
                for line in reply.stdout.splitlines()
                if "result" in json.loads(line)
            )

        for case in ["default", "all"]:
            if case == "all":
                api(
                    "PATCH",
                    "/mcp/otto-server",
                    {"tools": [t["name"] for t in status["tools"]]},
                )
            for name, tools in [
                ("http", http(message("tools/list"))["tools"]),
                ("session", stdio("mcp-tools")["tools"]),
                ("external", stdio("mcp-server")["tools"]),
            ]:
                report[case + "_" + name] = measure(tools)
            if not baseline:
                v2 = http(message("tools/list"), "?mode=code")["tools"]
                assert [t["name"] for t in v2] == ["otto_search", "otto_execute"]
                for cmd in ["mcp-tools", "mcp-server"]:
                    assert stdio(cmd, "--code-mode")["tools"] == v2
                report[case + "_v2"] = measure(v2)
                # Walk the actual session catalog too. Native twins can be
                # more restricted in v2 when a global switch is off.
                session = {t["name"]: t for t in stdio("mcp-tools")["tools"]}
                if declarations and case == "all":
                    client_tools = json.loads(declarations.read_text())
                    prefix = "mcp__otto__"
                    described = {
                        t["name"][len(prefix) :]: t["description"].split(
                            "\n\nexec tool declaration:"
                        )[0]
                        for t in client_tools
                        if t["name"].startswith(prefix)
                    }
                    assert len(described) == len(client_tools)
                    assert all(
                        session[n]["description"] == d for n, d in described.items()
                    )
                    report["client_declarations"] = measure(client_tools)
                    report["matched_session_schemas"] = measure(
                        [t for n, t in session.items() if n in described]
                    )
                    report["standalone_schema_and_declaration"] = per_tool_counts(
                        client_tools, session
                    )
                    report["absent_from_client"] = sorted(
                        session.keys() - described.keys()
                    )
                found = set()
                offset = 0
                while offset is not None:
                    msg = message(
                        "tools/call",
                        name="otto_search",
                        arguments={"schemas": True, "offset": offset, "limit": 50},
                    )
                    result = stdio("mcp-tools", "--code-mode", msg=msg)
                    page = json.loads(result["content"][0]["text"])["content"]
                    for spec in page["tools"]:
                        key = spec["name"]
                        assert (
                            key not in found
                            and spec["inputSchema"] == session[key]["inputSchema"]
                        ), key
                        found.add(key)
                    offset = page["next_offset"]
                report[case + "_session_search"] = {
                    "verified": len(found),
                    "hidden": sorted(session.keys() - found),
                }
                if case == "all":
                    assert len(found) == len(session)
                examples = [
                    "ussing otto create pr",
                    "create Jira story, under BLUE42 board",
                    "query AWS STG database",
                ]
                for transport, targets in [
                    (
                        "session",
                        ["otto_create_pr", "otto_create_issue", "otto_db_query"],
                    ),
                    (
                        "external",
                        [
                            "otto.create_pr",
                            "otto.create_issue",
                            "otto.query_db_readonly",
                        ],
                    ),
                ]:

                    def top(transport=transport, **params):
                        probe = message(
                            "tools/call",
                            name="otto_search",
                            arguments={"schemas": True, **params},
                        )
                        result = (
                            stdio("mcp-tools", "--code-mode", msg=probe)
                            if transport == "session"
                            else http(probe, "?mode=code")
                        )
                        return [
                            t["name"]
                            for t in json.loads(result["content"][0]["text"])[
                                "content"
                            ]["tools"]
                        ]

                    examples_seen = [top(query=q) for q in examples]
                    combined = top(queries=examples)
                    if case == "all":
                        assert [row[0] for row in examples_seen] == targets, (
                            examples_seen
                        )
                        assert combined == targets, combined
                    else:
                        assert (
                            not set(targets).intersection(found)
                            if transport == "session"
                            else not set(targets).intersection(
                                t["name"] for t in http(message("tools/list"))["tools"]
                            )
                        )
                        assert not set(targets).intersection(combined)
                        assert not any(
                            set(targets).intersection(names) for names in examples_seen
                        )
                    report[case + "_" + transport + "_examples"] = {
                        "requests": examples,
                        "top_three": examples_seen,
                        "together": combined,
                    }

        if not baseline:
            wsdir = Path(tmp) / "workspace"
            wsdir.mkdir()
            ws = api("POST", "/workspaces", {"name": "Proof", "root_path": str(wsdir)})

            def call(name, **args):
                return message("tools/call", name=name, arguments=args)

            def decode(result):
                return json.loads(result["content"][0]["text"])

            def v2call(msg, suffix="", token=client):
                return decode(
                    api("POST", "/mcp/http?mode=code" + suffix, msg, token)["result"]
                )

            # Every exposed v1 name and schema, discovered through pagination.
            original = {t["name"]: t for t in http(message("tools/list"))["tools"]}
            seen = {}
            offset = 0
            while offset is not None:
                page = v2call(
                    call("otto_search", schemas=True, limit=50, offset=offset)
                )["content"]
                for tool in page["tools"]:
                    name = tool["name"]
                    assert name not in seen
                    seen[name] = tool
                    for field in ("description", "inputSchema"):
                        assert tool[field] == original[name][field]
                offset = page["next_offset"]
            assert set(seen) == set(original)
            report["schemas_verified"] = len(seen)
            if sweep:
                report["outward_sweep"] = sweep_catalog(
                    original,
                    lambda **params: v2call(call("otto_search", **params))["content"],
                )
            test_queries = {
                "gti stats": "otto.git_status",
                "jira ticket": "otto.search_issues",
                "kubernets logs": "otto.k8s_logs",
                "list wrkspaces": "otto.list_workspaces",
                "pr diff": "otto.get_pr_diff",
                "lstwrksps": "otto.list_workspaces",
                "create isuse": "otto.create_issue",
                "confluenc page": "otto.get_confluence_page",
                "kafka topics": "otto.list_broker_topics",
                "repo_id": "otto.git_status",
            }
            report["search"] = {}
            for q, expected in test_queries.items():
                result = v2call(call("otto_search", query=q, limit=50))["content"]
                names = [t["name"] for t in result["tools"]]
                rank = names.index(expected) + 1 if expected in names else None
                report["search"][q] = {
                    "expected": expected,
                    "rank": rank,
                    "total": result["total"],
                }
            assert all(r["rank"] for r in report["search"].values()), report["search"]
            multi = v2call(
                call(
                    "otto_search",
                    queries=["otto.git_status", "otto.list_workspaces"],
                    match="exact",
                    schemas=True,
                )
            )
            assert {s["name"] for s in multi["content"]["tools"]} == {
                "otto.list_workspaces",
                "otto.git_status",
            }, multi
            # One call's live workspace id becomes the next call's argument.
            code = 'let w = call("otto.list_workspaces", {}); let r = call("otto.list_repos", {workspace_id:w.items[0].id}); return {name:w.items[0].name, repos:len(r.repos)};'
            msg = call("otto_execute", code=code)
            for channel, out in [
                ("http", v2call(msg)),
                ("external", decode(stdio("mcp-server", "--code-mode", msg=msg))),
            ]:
                assert out["content"] == {"name": "Proof", "repos": 0}, out
                report[channel + "_chain"] = out

            # Count a complete two-read exchange separately from the catalog.
            # Include compact JSON request + JSON-RPC result, no HTTP headers.
            def exchange(messages, suffix):
                wire = []
                for req in messages:
                    wire.extend([req, http(req, suffix)])
                return {
                    enc: sum(
                        len(tiktoken.get_encoding(enc).encode_ordinary(compact(v)))
                        for v in wire
                    )
                    for enc in ("o200k_base", "cl100k_base")
                }

            report["extra_exchange_tokens"] = {
                "v1": exchange(
                    [
                        call("otto.list_workspaces"),
                        call("otto.list_repos", workspace_id=ws["id"]),
                    ],
                    "",
                ),
                "v2": exchange(
                    [
                        call(
                            "otto_search",
                            names=["otto.list_workspaces", "otto.list_repos"],
                            schemas=True,
                        ),
                        msg,
                    ],
                    "?mode=code",
                ),
                "v2_known_names": exchange([msg], "?mode=code"),
            }
            if timing:
                report["http_timing_ms"] = time_http(http, decode, call, msg)
            native = call(
                "otto_execute", code='return call("otto_list_workspaces", {});'
            )
            session_read = decode(stdio("mcp-tools", "--code-mode", msg=native))
            assert session_read["decision"] == "allowed" and ws["id"] in compact(
                session_read
            ), session_read
            report["session_read"] = session_read["completed"]
            # Check the native bridge itself on a fresh test workspace.
            env["OTTO_WORKSPACE_ID"] = ws["id"]
            env["OTTO_MCP_CODE_MODE"] = "1"
            assert measure(stdio("mcp-tools")["tools"]) == report["all_v2"]
            env.pop("OTTO_MCP_CODE_MODE")
            ui_findings = {} if requests else None
            with ExitStack() as cleanup:
                report["managed_spawn"] = verify_startup(
                    api,
                    binary,
                    ws["id"],
                    wsdir,
                    v2,
                    status,
                    cleanup,
                    ui_findings,
                    examples_enabled,
                )
            report["granted_session"] = report["managed_spawn"]["classic_granted"]
            denied_ui = v2call(
                call("otto_execute", code='return call("otto.ui_state",{});')
            )
            assert denied_ui["is_error"] and not denied_ui["completed"], denied_ui
            report["unbound_ui_refused"] = True
            limited = api(
                "POST",
                "/mcp/tokens",
                {
                    "label": "limited",
                    "scope": {"tools": ["list_workspaces"], "allow_writes": False},
                },
            )["token"]
            assert v2call(call("otto_search"), token=limited)["content"]["total"] == 1
            assert v2call(msg, token=limited)["completed"] == []
            assert v2call(msg, "&profile=git")["is_error"]
            assert v2call(call("otto.list_workspaces"))["is_error"]
            assert v2call(call("otto_execute", code='return std::fs::read("x");'))[
                "is_error"
            ]
            assert v2call(
                call("otto_execute", code='return call("otto_execute", {});')
            )["is_error"]
            rest = [t["name"] for t in status["code_apis"]]
            assert rest and not any(t["enabled"] for t in status["code_apis"])
            api("PATCH", "/mcp/otto-server", {"code_apis": rest})

            def scoped(**scope):
                return api("POST", "/mcp/tokens", {"label": "rest", "scope": scope})[
                    "token"
                ]

            read = "otto.rest_get_design_projects"
            write = "otto.rest_post_design_projects"
            query = call("otto_search", groups=["rest"])
            assert v2call(query)["content"]["total"] == 0  # wildcard credential
            pinned = scoped(tools=[read], workspace_id=ws["id"])
            assert v2call(query, token=pinned)["content"]["total"] == 0
            reader = scoped(tools=[read, write], allow_writes=False)
            assert [
                t["name"] for t in v2call(query, token=reader)["content"]["tools"]
            ] == [read]
            assert v2call(query, "&profile=git", token=reader)["content"]["total"] == 0
            assert v2call(
                call("otto_execute", code=f'return call("{write}",{{}});'), token=reader
            )["is_error"]
            assert (
                decode(api("POST", "/mcp/http", call(read), reader)["result"])[
                    "decision"
                ]
                == "denied"
            )
            # Approval authorizes this operation. It does not turn a client
            # into a human credential at the target route. An ordinary edit
            # is allowed, but the same route refuses graph edits by agents.
            wf = api(
                "POST", f"/workspaces/{ws['id']}/workflows", {"name": "Proof only"}
            )
            path = f"/workflows/{wf['id']}"
            operation = "otto.rest_patch_workflows_by_id"
            editor = scoped(tools=[operation], allow_writes=True)

            def approve_edit(body):
                args = compact({"path": {"id": wf["id"]}, "body": body})
                request = call(
                    "otto_execute", code=f'return call("{operation}",{args});'
                )
                pending = v2call(request, token=editor)
                assert pending["decision"] == "pending_approval", pending
                card = pending["content"]["approval_id"]
                api("POST", f"/mcp/approvals/{card}/decide", {"approved": True})
                return v2call(request, token=editor)

            edit = approve_edit(
                {"name": "Approved rename", "expected_version": wf["version"]}
            )
            assert edit["completed"] == [operation], edit
            renamed = api("GET", path)
            assert renamed["name"] == "Approved rename"
            patch = {
                "graph": {"nodes": [], "edges": []},
                "expected_version": renamed["version"],
            }
            refused = approve_edit(patch)
            assert refused["is_error"] and "403" in compact(refused), refused
            assert api("GET", path)["version"] == renamed["version"]
            # Positive control on this disposable workflow only.
            human = api("PATCH", path, patch)
            assert human["version"] > renamed["version"]
            report["forwarding"] = {
                "operation": operation,
                "approved_rename": True,
                "approved_graph_edit": "403",
                "unchanged_after_refusal": True,
                "human_control": "accepted",
            }
            rest_token = scoped(tools=rest, allow_writes=True)
            offset = 0
            visited = set()
            hints = 0
            while offset is not None:
                page = v2call(
                    call("otto_search", schemas=True, limit=50, offset=offset),
                    token=rest_token,
                )["content"]
                for t in page["tools"]:
                    assert (
                        t["name"] not in visited
                        and t["group"] == "rest"
                        and "inputSchema" in t
                    )
                    visited.add(t["name"])
                    hints += "approval · " in t["description"]
                offset = page["next_offset"]
            assert visited == set(rest)
            from mcp_code_mode_search import exclusions, read_cases

            disallowed = exclusions()
            assert not (visited & disallowed.keys())
            if requests:
                asks = read_cases("mcp-rest-holdout.tsv")
                for name in disallowed:
                    assert (
                        v2call(
                            call("otto_search", query=asks[name], names=[name]),
                            token=rest_token,
                        )["content"]["total"]
                        == 0
                    ), name
                report["excluded_probes"] = dict(Counter(disallowed.values()))
            if sweep:
                report["rest_sweep"] = sweep_catalog(
                    rest,
                    lambda **params: v2call(
                        call("otto_search", **params), token=rest_token
                    )["content"],
                )
            if requests or timing:
                expanded = scoped(tools=list(original) + rest, allow_writes=True)
                assert v2call(call("otto_search"), token=expanded)["content"][
                    "total"
                ] == len(original) + len(rest)
            if timing:
                report["fuzzy_search"] = time_fuzzy_search(
                    api,
                    {len(original): client, len(original) + len(rest): expanded},
                    report["all_external_examples"]["requests"],
                )
            if requests:
                from mcp_code_mode_search import evaluate, managed_only

                def ask(q, combined, **filters):
                    msg = call("otto_search", query=q, limit=50, **filters)
                    return v2call(msg, token=expanded if combined else client)[
                        "content"
                    ]

                def check_session(expected):
                    names = set()
                    offset = 0
                    while offset is not None:
                        page = decode(
                            stdio(
                                "mcp-tools",
                                "--code-mode",
                                msg=call("otto_search", limit=50, offset=offset),
                            )
                        )["content"]
                        assert page["total"] == len(expected), (
                            page["total"],
                            len(expected),
                        )
                        for t in page["tools"]:
                            assert t["name"] not in names
                            names.add(t["name"])
                        offset = page["next_offset"]
                    assert names == expected, names ^ expected
                    return len(names)

                def session_batch(qs):
                    # The bridge handles calls concurrently and can reply out of order.
                    batch = [
                        dict(call("otto_search", query=q, limit=50), id=i)
                        for i, q in enumerate(qs, 1)
                    ]
                    responses = subprocess.run(
                        [binary, "mcp-tools", "--code-mode"],
                        input="".join(compact(m) + "\n" for m in batch),
                        env=dict(
                            env,
                            OTTO_MCP_BASE=base,
                            OTTO_API_TOKEN=client,
                            OTTO_MCP_TOKEN=root,
                            OTTO_MCP_PROFILES="default",
                        ),
                        check=True,
                        capture_output=True,
                        text=True,
                        timeout=240,
                    )
                    indexed = {
                        obj["id"]: decode(obj["result"])["content"]
                        for obj in map(json.loads, responses.stdout.splitlines())
                        if "result" in obj
                    }
                    assert len(indexed) == len(qs)
                    return [indexed[m["id"]] for m in batch]

                def session_pages(qs):
                    for start in range(0, len(qs), 150):
                        yield from session_batch(qs[start : start + 150])

                report["search_pools"] = {
                    "session_plus": check_session(set(session) | set(rest)),
                    "external": len(original),
                    "expanded": len(original) + len(rest),
                }
                findings = evaluate(
                    original, session, status["code_apis"], ask, session_pages
                )
            report["rest_inventory"] = {
                "verified": len(visited),
                "contract_hints": hints,
                "methods": dict(
                    Counter(t["description"].split()[0] for t in status["code_apis"])
                ),
            }
            assert (
                measure(http(message("tools/list"), "?mode=code")["tools"])
                == report["all_v2"]
            )
            assert measure(http(message("tools/list"))["tools"]) == report["all_http"]
            read_code = call(
                "otto_execute",
                code=f'return call("{read}",{{query:{{workspace_id:"{ws["id"]}"}}}});',
            )
            assert v2call(read_code, token=reader)["decision"] == "pending_approval"
            api("PATCH", "/mcp/otto-server", {"code_apis": []})
            assert v2call(read_code, token=reader)["is_error"]
            if requests:
                report["search_pools"]["session"] = check_session(set(session))
                managed_only(findings, session_pages)
                findings.update(ui_findings)
                report["search_pools"]["ui_granted_session"] = report[
                    "granted_session"
                ]["tools"]
                # Count spurious control requests separately. Always putting
                # consent first would make the positive UI tests meaningless.
                report["ui_false_positives"] = {}
                for key in ("session_validation", "session_plus_validation"):
                    background = [
                        r
                        for r in findings[key]["rows"]
                        if r["target"] != "otto_ui_request_control"
                    ]
                    report["ui_false_positives"][key] = {
                        "tested": len(background),
                        "control_first": sum(
                            r["first"][:1] == ["otto_ui_request_control"]
                            for r in background
                        ),
                    }
                requests.write_text(compact(findings) + "\n")
                report["requests"] = {
                    key: {k: v for k, v in result.items() if k != "rows"}
                    for key, result in findings.items()
                }
            report["rest_checks"] = [
                "off by default",
                "wildcard excluded",
                "pinned excluded",
                "read only",
                "profile",
                "v1 refusal",
                "read requires approval",
                "revocation",
                "fixed v2 size",
                "approved calls keep agent identity",
            ]
            api("PATCH", "/mcp/otto-server", {"tools": ["list_workspaces"]})
            assert v2call(msg)["is_error"]
            api("PATCH", "/mcp/otto-server", {"enabled": False})
            # Like v1, the master pause gates dispatch, while the same
            # scope-filtered catalog remains inspectable.
            paused = v2call(
                call("otto_search", names=["otto.list_workspaces", "otto.list_repos"])
            )
            visible = [t["name"] for t in paused["content"]["tools"]]
            assert visible == ["otto.list_workspaces"], paused
            denied = v2call(
                call("otto_execute", code='return call("otto.list_workspaces", {});')
            )
            assert denied["decision"] == "denied", denied
            report["off_state"] = {"catalog": visible, "execution": denied["decision"]}
            report["denials"] = [
                "token",
                "profile",
                "direct call",
                "host access",
                "recursive execution",
                "disabled tool",
                "master off",
            ]
            audit = api("GET", "/mcp/audit?limit=100")
            report["audit"] = [[a["tool"], a["decision"]] for a in audit]
            assert any(a["tool"] == "otto.list_repos" and a["ok"] for a in audit)
            assert any(a["decision"] == "denied" for a in audit)
            report["eligible_rest"] = len(status["code_apis"])
            if inventory:
                # Only public catalog metadata, never request or response payloads.
                rows = []
                for kind, key in [
                    ("Outward", "tools"),
                    ("Session only", "code_native"),
                    ("REST", "code_apis"),
                ]:
                    for t in status[key]:
                        rows.append(
                            [
                                kind,
                                t["name"],
                                t["description"],
                                t["enabled"],
                                t["mutating"],
                                t.get("person_only", False),
                            ]
                        )
                inventory.write_text(compact(rows) + "\n")
        if compare:
            before = json.loads(compare.read_text())
            for key in [
                "default_http",
                "default_session",
                "default_external",
                "all_http",
                "all_session",
                "all_external",
            ]:
                assert report[key] == before[key], key
            report["baseline_matches"] = 6
        report["tiktoken"] = tiktoken.__version__
        print(json.dumps(report, indent=2))
    finally:
        if daemon.poll() is None:
            daemon.terminate()
            daemon.wait(timeout=30)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="target/debug/ottod", type=Path)
    parser.add_argument(
        "--baseline", action="store_true", help="measure v1 only on a pre-v2 build"
    )
    parser.add_argument(
        "--compare",
        type=Path,
        help="require identical v1 hashes and counts against a baseline JSON file",
    )
    parser.add_argument(
        "--declarations",
        type=Path,
        help="optional JSON array of Otto client name and description pairs, including tool declarations",
    )
    parser.add_argument(
        "--inventory", type=Path, help="save the public catalog for the HTML report"
    )
    parser.add_argument(
        "--sweep",
        action="store_true",
        help="test exact lookup and an adjacent transposition for every outward and REST tool",
    )
    parser.add_argument(
        "--timing",
        action="store_true",
        help="time 25 warm loopback requests per scenario, including HTTP serialization",
    )
    parser.add_argument(
        "--requests",
        type=Path,
        help="exercise task descriptions and save rankings, including misses",
    )
    parser.add_argument(
        "--settings",
        type=Path,
        help="enumerate human-facing switches at defaults and save ranked searches for each",
    )
    parser.add_argument(
        "--examples",
        action="store_true",
        help="test PR denial, loopback Jira approval and disposable Redis reads and write refusal (requires redis-server and redis-cli)",
    )
    args = parser.parse_args()
    if not __debug__:
        parser.error("Run without -O to enable verification assertions")
    if args.baseline and args.settings:
        parser.error("The settings finder requires the v2 build")
    with tempfile.TemporaryDirectory(prefix="otto-code-mode-") as tmp:
        run(
            args.binary.resolve(),
            tmp,
            args.baseline,
            args.compare,
            args.declarations,
            args.inventory,
            args.sweep,
            args.timing,
            args.requests,
            args.examples,
            args.settings,
        )
