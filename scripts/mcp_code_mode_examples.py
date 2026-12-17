"""Optional, isolated MCP exercises with no live provider or cloud credentials."""

import json
import os
import socket
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit


@contextmanager
def local_jira():
    """Record writes and echo stored values for Otto's post-create verification."""
    # Same endpoints as fake_jira_site in the server's mcp_auto_approve tests.
    issues = []
    reads = []
    endpoint = "/rest/api/3/issue"
    meta = endpoint + "/createmeta/BLUE42/issuetypes"

    class Jira(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reply(self, body, status=200):
            payload = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def do_GET(self):
            path = urlsplit(self.path).path
            if path == meta:
                self.reply(
                    {"issueTypes": [{"id": "10001", "name": "Story"}], "total": 1}
                )
            elif path == meta + "/10001":
                fields = [
                    {
                        "fieldId": f,
                        "name": f,
                        "required": f != "description",
                        "hasDefaultValue": False,
                    }
                    for f in ("summary", "issuetype", "project", "description")
                ]
                self.reply({"fields": fields, "total": len(fields)})
            elif path == endpoint + "/BLUE42-7" and issues:
                reads.append("BLUE42-7")
                fields = dict(
                    issues[0], issuetype=dict(issues[0]["issuetype"], name="Story")
                )
                self.reply({"key": "BLUE42-7", "fields": fields})
            else:
                self.reply({}, 404)

        def do_POST(self):
            if urlsplit(self.path).path != endpoint:
                self.reply({}, 404)
                return
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            issues.append(body["fields"])
            self.reply({"id": "10050", "key": "BLUE42-7"}, 201)

    with ThreadingHTTPServer(("127.0.0.1", 0), Jira) as server:
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}", issues, reads
        finally:
            server.shutdown()
            worker.join()


@contextmanager
def local_redis(root):
    # Never connect to an existing server. Verify the Redis PID before seeding.
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    env = {"PATH": os.environ["PATH"], "HOME": str(root)}
    with subprocess.Popen(
        [
            "redis-server",
            "--bind",
            "127.0.0.1",
            "--port",
            str(port),
            "--save",
            "",
            "--appendonly",
            "no",
            "--dir",
            str(root),
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        env=env,
    ) as server:
        try:

            def cli(*args):
                return subprocess.check_output(
                    ["redis-cli", "-h", "127.0.0.1", "-p", str(port), "--raw", *args],
                    timeout=3,
                    text=True,
                    stderr=subprocess.DEVNULL,
                    env=env,
                ).strip()

            for _ in range(100):
                if server.poll() is not None:
                    raise RuntimeError("Isolated Redis could not start")
                try:
                    if f"process_id:{server.pid}" in cli("INFO", "server").splitlines():
                        break
                except subprocess.CalledProcessError:
                    pass
                time.sleep(0.05)
            else:
                raise RuntimeError("Isolated Redis not ready")
            yield port, cli
        finally:
            if server.poll() is None:
                server.terminate()


def exercise(api, session, ws, root: Path, request):
    """Deny both writes, then approve one Story on the local test server only."""

    def execute(name, args):
        return request(
            "otto_execute", {"code": f'return call("{name}",{json.dumps(args)});'}
        )

    def find(q, expected):
        page = request("otto_search", {"query": q, "schemas": True})["content"]
        assert page["tools"][0]["name"] == expected, page
        return page["tools"][0]["name"]

    def decide(op, args, label, *, approve_local=None):
        with ThreadPoolExecutor(max_workers=1) as executor:
            pending = executor.submit(execute, op, args)
            for _ in range(100):
                approvals = api("GET", "/mcp/approvals?status=pending")
                card = next(
                    (
                        a
                        for a in approvals
                        if a["tool"] == op.replace("otto_", "otto.", 1)
                    ),
                    None,
                )
                if card:
                    break
                if pending.done():
                    raise AssertionError(pending.result())
                time.sleep(0.1)
            assert card and card["requested_by_session_id"] == session, approvals
            assert label in json.dumps(card), card
            approved = approve_local is not None
            if approved:
                assert op == "otto_create_issue" and not approve_local
            api(
                "POST",
                "/mcp/approvals/" + card["id"] + "/decide",
                {"approved": approved},
            )
            result = pending.result()
            if approved:
                if result["decision"] == "pending_approval":
                    result = execute(op, args)
                assert result["completed"] == [op], result
                return result["content"]
            assert result["decision"] == "denied", result
            assert result["completed"] == [] and result.get("is_error"), result
            return {
                "name": op,
                "approval": card["tool"],
                "same_session": True,
                "decision": result["decision"],
                "completed": result["completed"],
            }

    # The repository has no remotes and the issue account is a fixture ID.
    repo_dir = root / "repo"
    subprocess.run(
        ["git", "init", "--quiet", str(repo_dir)],
        env={"HOME": str(root), "PATH": os.environ["PATH"], "GIT_CONFIG_NOSYSTEM": "1"},
        check=True,
    )
    base = f"/workspaces/{ws}"
    repo = api("POST", base + "/repos", {"path": str(repo_dir), "name": "demo"})
    pr = find("ussing otto create pr", "otto_create_pr")
    issue = find("create a Jira story under BLUE42 board", "otto_create_issue")
    read = find("query AWS STG database", "otto_db_query")
    report = {}
    report["pull_request"] = decide(
        pr,
        {
            "repo_id": repo["id"],
            "title": "Approval fixture",
            "source_branch": "feature",
            "target_branch": "main",
            "description": "Test only",
        },
        "Approval fixture",
    )
    missing = execute(
        issue,
        {"project_key": "BLUE42", "issue_type": "Story", "summary": "Story fixture"},
    )
    assert (
        missing["is_error"]
        and not missing["completed"]
        and "account" in json.dumps(missing).lower()
    ), missing
    report["jira_without_account_refused"] = True
    with local_jira() as (site, issues, reads):
        account = api(
            "POST",
            "/issue/accounts",
            {
                "provider": "jira",
                "label": "Loopback fixture",
                "email": "test@example.invalid",
                "base_url": site,
                "token": "fixture-only",
            },
        )
        args = {
            "account_id": account["id"],
            "project_key": "BLUE42",
            "issue_type": "Story",
            "summary": "Story fixture",
        }
        report["jira"] = decide(issue, args, args["summary"])
        assert not issues and not reads
        args["summary"] = "Approved fixture"
        created = decide(issue, args, args["summary"], approve_local=issues)
        assert len(issues) == 1 and reads == ["BLUE42-7"], (issues, reads)
        assert issues[0]["project"]["key"] == args["project_key"], issues
        assert issues[0]["issuetype"]["id"] == "10001", issues
        assert issues[0]["summary"] == args["summary"], issues
        assert created["url"] == site + "/browse/BLUE42-7", created
        assert created["key"] == reads[0] and created["verification"]["ok"], created
        report["jira_loopback"] = {
            "after_deny_posts": 0,
            "after_approval_posts": len(issues),
            "project": args["project_key"],
            "issue_type": args["issue_type"],
            "read_back": reads,
            "verified": True,
        }
    with local_redis(root) as (port, cli):
        assert cli("SET", "sample:fixture", "read verified") == "OK"
        connection = "AWS STG"
        api(
            "POST",
            base + "/connections",
            {
                "name": connection,
                "kind": "redis",
                "params": {"host": "127.0.0.1", "port": port, "db": 0},
                "environment": "dev",
                "read_only": False,
            },
        )
        result = execute(
            read, {"connection_id": connection, "statement": "GET sample:fixture"}
        )
        assert result["completed"] == [read] and "read verified" in json.dumps(
            result["content"]
        ), result
        write = execute(
            read,
            {"connection_id": connection, "statement": "SET sample:fixture changed"},
        )
        assert (
            write.get("is_error") and cli("GET", "sample:fixture") == "read verified"
        ), write
        report["database"] = {
            "name": read,
            "connection_label": connection,
            "engine": "Redis on loopback",
            "read": "read verified",
            "write_refused": True,
            "unchanged": True,
        }
    return report
