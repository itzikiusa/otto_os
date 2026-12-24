#!/usr/bin/env python3
"""Turns the route table a framework printed itself into truth.json, and calls every route once
without and once with a login when the server is running.

usage: routes_to_truth.py ROUTES.tsv TRUTH.json FRAMEWORK VERSION HOW
         [--style brace|colon|angle|angle-name-first] [--base http://127.0.0.1:PORT]
         [--openapi DOC.json] [--notes TEXT] [--not-run]

ROUTES.tsv: METHOD <tab> path in the framework's own form [<tab> kind [<tab> host]]
kind: static, implicit (added by the framework), websocket (listed with the implicit ones), regex (no OpenAPI form), groups (a regular expression that is plain text and groups without a name, each inside one segment: "/a/([0-9]+)"), tail (last segment takes the rest)
"""
import argparse
import http.client
import json
import os
import re
import subprocess
import sys
import tempfile
import urllib.parse


def param(name, wildcard=False, pattern=None):
    p = {"name": name or "path", "in": "path", "required": True}
    if wildcard:
        p["wildcard"] = True
    if not name or name.isdigit():
        p["unnamed"] = True
    if pattern:
        p["pattern"] = pattern
    return p


def split_braces(raw):
    """Cuts "/a/{x:[0-9]{2}}/b" into text and placeholders, minding nested braces."""
    parts, depth, start = [], 0, 0
    for i, c in enumerate(raw):
        if c == "{":
            if depth == 0:
                parts.append((False, raw[start:i]))
                start = i + 1
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                parts.append((True, raw[start:i]))
                start = i + 1
    parts.append((False, raw[start:]))
    return parts


def convert(raw, style):
    """Returns a list of (path, parameters, optional)."""
    params, out, optional = [], "", []

    def add(name, wildcard=False, pattern=None, opt=False):
        p = param(name, wildcard, pattern)
        while any(q["name"] == p["name"] for q in params):
            p["name"] += "2"
        params.append(p)
        if opt:
            optional.append(p["name"])
        return "{" + p["name"] + "}"

    if style == "groups":
        out = re.sub(r"\(([^()/]+)\)", lambda m: add("", pattern=m[1]), raw)
    elif style == "brace":
        for inside, text in split_braces(raw):
            if not inside:
                out += re.sub(r"\*+", lambda m: add("", m[0] == "**" or raw.endswith("*")), text)
                continue
            m = re.match(r"^(\*{0,2})([\w.\-]*?)(\*|\.\.\.)?(\?)?(?:[:=](.*?))?(\?)?$", text, re.S)
            star, name, many, q1, rule, q2 = m.groups()
            wild = bool(star or many) or rule in ("**", "*", ".*", ".+", "path")
            out += add(name, wild, rule, bool(q1 or q2) or bool("=" in text and style == "brace" and rule and not wild and ":" not in text))
    elif style == "colon":
        pattern = r":(\w+)(\((?:[^()]|\([^()]*\))*\)|<[^>]*>)?([?*+])?|\*{1,2}(\w*)|\{([^{}]*)\}"

        def one(m):
            if m[5] is not None:
                return add(m[5])
            if m[1]:
                return add(m[1], m[3] in ("*", "+"), m[2][1:-1] if m[2] else None, m[3] == "?")
            return add(m[4], bool(m[4]) or m[0] == "**" or m.end() == len(raw))
        out = re.sub(pattern, one, raw)
    else:
        def one(m):
            text = m[1]
            many = text.endswith("..") or text.endswith("...")
            text = text.rstrip(".")
            kind = None
            if ":" in text:
                a, b = text.split(":", 1)
                name, kind = (a, b) if style == "angle-name-first" else (b, a)
            else:
                name = text
            return add(name.lstrip("_") if name == "_" else name, many or (kind or "").startswith("path"), kind)
        out = re.sub(r"<([^<>]+)>", one, raw)
    rows = [(out, params, bool(optional))]
    for name in reversed(optional):
        out = re.sub(r"[/.]?\{" + re.escape(name) + r"\}", "", out)
        rows.append((out or "/", [p for p in rows[-1][1] if p["name"] != name], True))
    return rows


# Converters whose name states a type, given as --types int=integer,uuid=uuid
TYPES = {}


def typed(params):
    for p in params:
        kind = TYPES.get(re.split(r"\W", p.get("pattern") or "")[0])
        if kind:
            p["schema"] = {"type": "string", "format": kind} if kind in ("uuid", "date", "date-time") else {"type": kind}
    return params


SAMPLES = [os.environ.get("SAMPLE", "7"), "1", "2", "abc", "2024", "150", "3f2504e0-4f89-41d3-9a0c-0305e82c3301", "0123456789abcdef01234567", "2024-05-06"]


def call(base, op, login, value):
    u = urllib.parse.urlsplit(base)
    conn = http.client.HTTPConnection(u.hostname, u.port, timeout=15)
    path = u.path.rstrip("/") + re.sub(r"\{[^{}]+\}", value, op["path"])
    headers = {"Host": re.sub(r"\{[^{}]+\}", "abc", op.get("host") or "") or u.netloc, "Connection": "close"}
    if login:
        headers.update({"Authorization": os.environ.get("LOGIN", "Bearer letmein"), "X-Api-Key": "letmein"})
    if os.environ.get("ACCEPT"):
        headers["Accept"] = os.environ["ACCEPT"]
    body = None
    if op["method"] in ("POST", "PUT", "PATCH"):
        body = "{}"
        headers["Content-Type"] = "application/json"
    try:
        conn.request("GET" if op["method"] == "ANY" else op["method"], path, body=body, headers=headers)
        r = conn.getresponse()
        try:
            empty = r.read(1) == b""  # a content type without a body says nothing
        except OSError:
            empty = False
        return r.status, r.getheader("WWW-Authenticate"), None if empty else r.getheader("Content-Type")
    except (http.client.HTTPException, OSError) as e:
        return 0, None, None
    finally:
        conn.close()


def collapse(ops):
    """Some frameworks list a route for any method once per method; that is one ANY operation."""
    usual = {"GET", "POST", "PUT", "DELETE", "PATCH", "OPTIONS"}
    groups = {}
    for o in ops:
        groups.setdefault((o["path"], o.get("host")), []).append(o)
    out = []
    for same in groups.values():
        methods = [o["method"] for o in same]
        if usual <= set(methods):
            get = same[methods.index("GET")]
            same = [{**get, "method": "ANY", "any_methods": sorted(methods)}]
        out += same
    return out


def observe(a):
    """Full requests from truth_calls.json while the server is up; $OBSERVE is tools/observe.py."""
    if a.base and os.environ.get("OBSERVE") and os.path.exists("truth_calls.json"):
        subprocess.check_call([sys.executable, os.environ["OBSERVE"], a.truth, "truth_calls.json", a.base])


def main():
    a = argparse.ArgumentParser()
    for name in ("routes", "truth", "framework", "version", "how"):
        a.add_argument(name)
    a.add_argument("--style", default="brace", choices=["brace", "colon", "angle", "angle-name-first"])
    a.add_argument("--types", default="", help="int=integer,float=number,uuid=uuid")
    a.add_argument("--base")
    a.add_argument("--openapi")
    a.add_argument("--notes", default="")
    a.add_argument("--not-run", action="store_true")
    a = a.parse_args()
    TYPES.update(t.split("=") for t in a.types.split(",") if t)
    rows = {"operations": [], "runtime_only": [], "implicit": []}
    seen = set()
    for line in open(a.routes, encoding="utf-8"):
        cells = line.rstrip("\n").split("\t")
        if len(cells) < 2:
            continue
        method, raw = cells[0].upper(), cells[1]
        kind, host = (cells + ["", ""])[2:4]
        raw = raw if raw.startswith("/") or kind == "regex" else "/" + raw
        if kind == "regex":
            rows["runtime_only"].append({"method": method, "path": raw, "raw_path": raw, "kind": kind, "parameters": []})
            continue
        plain, _, query = raw.partition("?") if "={" in raw else (raw, "", "")
        for path, params, optional in convert(plain, "groups" if kind == "groups" else a.style):
            for pair in filter(None, query.split("&")):
                params.append({"name": pair.split("=")[0], "in": "query", "required": False})
            if kind == "static" and params:
                params[-1].update(unnamed=True, wildcard=True)
            if kind == "tail" and params:
                params[-1]["wildcard"] = True
            op = {"method": method, "path": path, "raw_path": raw, "parameters": typed(params)}
            if (method, path, host) in seen:
                continue
            seen.add((method, path, host))
            if kind and kind not in ("tail", "groups"):
                op["kind"] = kind
            if host:
                op["host"] = host
            if optional:
                op["optional"] = True
            if a.base:
                # A placeholder may only take some values, so a few are tried until the route answers.
                for value in SAMPLES if "{" in path else SAMPLES[:1]:
                    status, challenge, _ = call(a.base, op, False, value)
                    with_login, _, mime = call(a.base, op, True, value)
                    if status == 401 or with_login not in (0, 400, 404, 405):
                        break
                op["status_without_login"] = status
                op["status_with_login"] = with_login
                op["content_type"] = mime
                op["auth"] = {"required": status == 401, **({"challenge": challenge} if challenge else {})}
            where = "implicit" if kind in ("implicit", "websocket") else "runtime_only" if "/from-env" in path else "operations"
            rows[where].append(op)
    for name, ops in rows.items():
        rows[name] = ops = collapse(ops)
        ops.sort(key=lambda o: (o["path"], o["method"]))
    if a.openapi:
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as f:
            if any(o.get("auth") for o in rows["operations"]):
                for o in rows["operations"]:
                    o.get("auth", {}).get("required") or o.pop("auth", None)
            json.dump({**rows, "notes": a.notes}, f)
        here = os.path.dirname(os.path.abspath(__file__))
        subprocess.check_call([sys.executable, os.path.join(here, "openapi_to_truth.py"), a.openapi, a.truth, a.framework, a.version, a.how, "--extra", f.name])
        os.unlink(f.name)
        observe(a)
        return
    result = {"framework": a.framework, "version": a.version, "how_obtained": a.how, "verified_by_running": not a.not_run, "notes": a.notes, **rows}
    with open(a.truth, "w", encoding="utf-8") as f:
        json.dump(result, f, indent=1, ensure_ascii=False)
        f.write("\n")
    observe(a)


main()
