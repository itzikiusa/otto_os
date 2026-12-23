#!/usr/bin/env python3
"""usage: observe.py TRUTH.json CALLS.json http://127.0.0.1:PORT

For frameworks that do not declare bodies: calls the routes of the running project and writes what
came back into "observed" of every operation (the format is described in finish.py).

CALLS.json: { "METHOD /path/{param}": { "json": {..} | "form": {..} | "files": {"name": "a.txt"} + "form",
                                        "query": {..}, "headers": {..}, "cookies": {..}, "path": {..}, "answer": 404 (when the route never answers with success) } }
holds one full valid request for the routes that take something ("more": [..] for further ones). Routes without an entry are called plainly.
"untyped": ["field"] beside "json" (or "form", when the program takes JSON there as well) names fields that the program only hands back and states no type for: no check, no declaration,
no default ("a.0.b" for one inside others). This is proven by sending a value of another type; the answer's field is then marked "echo".
"""
import copy
import http.client
import json
import os
import re
import sys
import urllib.parse

SAMPLES = {"string": "sample", "integer": 3, "number": 2.5, "boolean": True, "array": [], "object": {}}
LOGIN = {"Authorization": os.environ.get("LOGIN", "Bearer letmein"), "X-Api-Key": "letmein"}


def send(base, op, call, body=None, raw=None, login=True):
    u = urllib.parse.urlsplit(base)
    values = call.get("path", {})
    path = re.sub(r"\{([^{}]+)\}", lambda m: urllib.parse.quote(str(values.get(m[1], op.get("sample_value", "7")))), op["path"])
    query = call.get("query")
    if query:
        path += "?" + urllib.parse.urlencode(query, doseq=True)
    headers = {"Host": re.sub(r"\{[^{}]+\}", "abc", op.get("host") or "") or u.netloc, "Connection": "close", **LOGIN, **call.get("headers", {})}
    if os.environ.get("ACCEPT"):
        headers.setdefault("Accept", os.environ["ACCEPT"])
    if not login:
        headers = {k: v for k, v in headers.items() if k not in LOGIN}
    if call.get("cookies"):
        headers["Cookie"] = "; ".join(f"{k}={v}" for k, v in call["cookies"].items())
    data = None
    if raw is not None:
        data, headers["Content-Type"] = raw, "application/json"
    elif "files" in call or call.get("multipart"):
        edge, parts = "edge7", []
        for k, v in (call.get("form") or {}).items():
            v = str(v).lower() if isinstance(v, bool) else v
            parts.append(f'--{edge}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n')
        for k, v in call.get("files", {}).items():
            v, kind = v if isinstance(v, list) else (v, "text/plain")
            parts.append(f'--{edge}\r\nContent-Disposition: form-data; name="{k}"; filename="{v}"\r\nContent-Type: {kind}\r\n\r\nhello\r\n')
        data, headers["Content-Type"] = "".join(parts) + f"--{edge}--\r\n", f"multipart/form-data; boundary={edge}"
    elif "form" in call:
        data, headers["Content-Type"] = urllib.parse.urlencode({k: str(v).lower() if isinstance(v, bool) else v for k, v in call["form"].items()}, doseq=True), "application/x-www-form-urlencoded"
    elif "json" in call:
        data, headers["Content-Type"] = json.dumps(call["json"] if body is None else body), call.get("mime", "application/json")
    conn = http.client.HTTPConnection(u.hostname, u.port, timeout=15)
    try:
        conn.request("GET" if op["method"] == "ANY" else op["method"], path, body=data, headers=headers)
        r = conn.getresponse()
        text = r.read(1 << 20)
        seen = {k.lower(): v for k, v in r.getheaders() if k.lower() not in ("date", "x-request-id", "etag", "content-length", "x-response-time")}
        # A content type without a body says nothing, except for a stream that has not sent anything yet.
        mime = (r.getheader("Content-Type") or "").split(";")[0].strip()
        return r.status, mime if text or mime == "text/event-stream" else "", text, seen
    except (http.client.HTTPException, OSError):
        return 0, "", b"", {}
    finally:
        conn.close()


def shape(value):
    if isinstance(value, bool):
        return {"type": "boolean"}
    if isinstance(value, int):
        return {"type": "integer"}
    if isinstance(value, float):
        return {"type": "number"}
    if isinstance(value, str):
        return {"type": "string"}
    if isinstance(value, list):
        out = {}
        for v in value:
            out = merge(out, shape(v))
        return {"type": "array", "items": out}
    if isinstance(value, dict):
        return {"type": "object", "properties": {k: shape(v) for k, v in value.items()}}
    return {"nullable": True}


def merge(a, b):
    if a.get("nullable") or b.get("nullable"):
        one, two = ({k: v for k, v in s.items() if k != "nullable"} for s in (a, b))
        return {**merge(one, two), "nullable": True}
    if not a or not b:
        return a or b
    if a.get("type") != b.get("type"):
        return {"type": "number"} if {a.get("type"), b.get("type")} == {"integer", "number"} else {}
    if a["type"] == "object":
        keys = list(a["properties"]) + [k for k in b["properties"] if k not in a["properties"]]
        return {"type": "object", "properties": {k: merge(a["properties"].get(k, {}), b["properties"].get(k, {})) for k in keys}}
    if a["type"] == "array":
        return {"type": "array", "items": merge(a["items"], b["items"])}
    return a


def fields(value, at=()):
    """Every place in a JSON value: object fields and the first element of lists."""
    if isinstance(value, dict):
        for k, v in value.items():
            yield at + (k,)
            yield from fields(v, at + (k,))
    elif isinstance(value, list) and value:
        yield at + (0,)
        yield from fields(value[0], at + (0,))


def put(value, at, new=None, drop=False):
    value = copy.deepcopy(value)
    node = value
    for k in at[:-1]:
        node = node[k]
    if drop:
        del node[at[-1]]
    else:
        node[at[-1]] = new
    return value


def other(value):
    if isinstance(value, bool):
        return not value
    if isinstance(value, (int, float)):
        return value + 1
    if isinstance(value, str):
        if re.match(r"^\d{4}-\d\d-\d\d", value):
            return value.replace("-01", "-02", 1)
        return value[:-1] + ("b" if value[-1:] == "a" else "a")
    return None


def accepted(base, op, call):
    """The part of the JSON body that the handler really reads, with the types it takes."""
    body = call["json"]
    good = send(base, op, call)
    if not 200 <= good[0] < 400:
        sys.exit(f"{op['method']} {op['path']}: the full body is refused with {good[0]} {good[2][:200]!r}")

    # A handler that hands the whole body on also hands on a field that nobody knows; then only fields
    # that it refuses with a wrong type are its own.
    loose = b"made_up_7" in send(base, op, call, {**body, "made_up_7": "x"})[2] if isinstance(body, dict) else False

    def types(at, value):
        ok = []
        for name, sample in SAMPLES.items():
            if name == "string" and isinstance(value, str):
                sample = value
            if name == "object" and isinstance(value, dict) or name == "array" and isinstance(value, list):
                sample = value
            if name == "integer" and isinstance(value, int) and not isinstance(value, bool):
                sample = value
            if name == "number" and isinstance(value, float):
                sample = value
            if 200 <= send(base, op, call, put(body, at, sample))[0] < 400:
                ok.append(name)
        return ok

    def fraction(at):
        """2.5 was taken for a whole number: a real fraction, or cut off by the framework?"""
        kept = send(base, op, call, put(body, at, 71.25))[2]
        if b"71.25" in kept:
            return "number"
        return "integer" if kept == send(base, op, call, put(body, at, 71))[2] else None

    def own_type(value, ok, at):
        """Lenient frameworks convert: a text field takes a number too, but a number field no word."""
        kind = shape(value)["type"]
        if kind not in ok or len(ok) == len(SAMPLES) or kind != "string" and "string" in ok:
            return {}
        if kind == "integer" and "number" in ok:
            kind = fraction(at)
        return {"type": kind} if kind else {}

    def look(value, at):
        if isinstance(value, dict):
            out = {}
            for k, v in value.items():
                here = at + (k,)
                ok = types(here, v)
                changed = other(v)
                reads = send(base, op, call, put(body, here, drop=True))[::2] != good[::2]
                if changed is not None and not reads:
                    reads = send(base, op, call, put(body, here, changed))[::2] != good[::2]
                refuses = len(ok) < len(SAMPLES)
                if not refuses and (not reads or loose and not at):
                    continue  # ignored by the handler, or only handed on
                if isinstance(v, (dict, list)):
                    out[k] = look(v, here)
                elif refuses:
                    out[k] = own_type(v, ok, here)
                else:
                    out[k] = {}  # read, but any type is taken
            return {"type": "object", "properties": out}
        if isinstance(value, list):
            return {"type": "array", "items": look(value[0], at + (0,)) if value else {}}
        return own_type(value, types(at, value), at) if at else {}

    found = look(body, ())
    return found, {k for k in body if k not in found["properties"]} if loose else set()


def echoed(base, op, call):
    """Where in the answer the sent body comes back unchanged, whatever it holds; None when it does not."""
    odd = [{"made_up_7": "x", "list_7": [1, {"k": True}]}, {"other_8": 4.5, "deep_8": {"a": "b"}}]

    def places(sent):
        status, mime, text, _ = send(base, op, call, sent)
        if not 200 <= status < 400:
            return None
        try:
            value = json.loads(text)
        except ValueError:
            return set()
        return {at for at in [(), *fields(value)] if inside(value, at) == sent}

    for bodies in (odd, [{**call["json"], **o} for o in odd] if isinstance(call["json"], dict) else []):
        found = [places(b) for b in bodies]
        if found and None not in found:
            return next(iter(sorted(found[0] & found[1], key=len)), None)
    return None


def handed_back(base, op, call, name, only_ask=False):
    """Where the answer repeats this field of the body with a value of another type."""
    if "json" not in call:
        # The parser takes a form or JSON; a form holds only text, so JSON shows what the program does.
        call = {**{k: v for k, v in call.items() if k != "form"}, "json": call["form"]}
    at = tuple(int(k) if k.isdigit() else k for k in name.split("."))
    for odd in ({"k_7": "x"}, [7, "x"], "x7", 7.25):
        status, _, text, _ = send(base, op, call, put(call["json"], at, odd))
        if type(odd) is type(inside(call["json"], at)) or not 200 <= status < 400:
            continue
        try:
            value = json.loads(text)
        except ValueError:
            continue
        if found := [at for at in fields(value) if inside(value, at) == odd]:
            return found
    if only_ask:
        return []
    sys.exit(f"{op['method']} {op['path']}: {name} is called untyped, but another type does not come back")


def inside(value, at):
    for k in at:
        value = value[k]
    return value


def reads(base, op, call, good):
    """What the handler takes from one full request: the body per content type, the named values, and fields it only hands on."""
    request, handed_on = {}, set()
    if "json" in call:
        shape_, handed_on = accepted(base, op, call)
        request = {call.get("mime", "application/json"): shape_}
    elif "form" in call or "files" in call:
        props = {}
        for part, kind in (("form", {"type": "string"}), ("files", {"type": "string", "format": "binary"})):
            for name in call.get(part, {}):
                less = copy.deepcopy(call)
                del less[part][name]
                if part == "files":
                    less["multipart"] = True
                if send(base, op, less) != good:
                    props[name] = kind
                value = call[part][name]
                if part == "form" and not isinstance(value, str):
                    # A form carries text; the handler's own type shows in what it refuses.
                    def takes(text):
                        return 200 <= send(base, op, {**call, "form": {**call["form"], name: text}})[0] < 400

                    if takes("x"):
                        props[name] = {} if name in props else None
                    else:
                        props[name] = {"type": "boolean" if isinstance(value, bool) else "number" if takes("2.5") else "integer"}
        props = {k: v for k, v in props.items() if v is not None}
        mime = "multipart/form-data" if "files" in call else "application/x-www-form-urlencoded"
        request = {mime: {"type": "object", "properties": props}}
    params = []
    for part, place in (("query", "query"), ("headers", "header"), ("cookies", "cookie")):
        for name in call.get(part, {}):
            if name.lower() in ("authorization", "x-api-key", "accept", "content-type"):  # the last two are no parameters in OpenAPI
                continue
            less = copy.deepcopy(call)
            del less[part][name]
            if send(base, op, less) != good:
                params.append({"name": name, "in": place})
    return request, params, handed_on


def main():
    file, calls_file, base = sys.argv[1:]
    truth = json.load(open(file))
    calls = json.load(open(calls_file)) if os.path.exists(calls_file) else {}
    used = set()
    for op in truth["operations"]:
        key = f"{op['method']} {op['path']}"
        call = calls.get(key, {})
        used.add(key)
        seen = {}

        def record(answer):
            status, mime, text, _ = answer
            if not status or status in (405, 501):
                return
            body = {}
            if mime.endswith("json") and text.strip():
                try:
                    body = shape(json.loads(text))
                except ValueError:
                    pass
            at = seen.setdefault(str(status), {})
            if mime:
                at[mime] = merge(at.get(mime, {}), body)

        op["status_full"] = 0
        good = send(base, op, call)
        if good[0] == 404 and not call and op["parameters"]:
            for value in ("1", "abc", "2024"):
                op["sample_value"] = value
                good = send(base, op, call)
                if good[0] != 404:
                    break
            else:
                op.pop("sample_value")
        record(good)
        op["status_full"], op["content_type_full"] = good[:2]
        op["status_full_without_login"] = send(base, op, call, login=False)[0]
        if op.get("kind") == "static" or good[0] == 0:
            op.pop("sample_value", None)
            continue
        observed = {}
        if op["method"] in ("POST", "PUT", "PATCH"):
            broken = send(base, op, {k: v for k, v in call.items() if k not in ("json", "form", "files")}, raw="{")
            if broken[0] >= 400:  # an answer to rubbish that is no error shows nothing about the values the route returns
                record(broken)
        for name in re.findall(r"\{([^{}]+)\}", op["path"]):
            zero = send(base, op, {**call, "path": {**call.get("path", {}), name: "0"}})
            word = send(base, op, {**call, "path": {**call.get("path", {}), name: "a7b"}})
            if good[1] and zero[0] == word[0] and zero[2] == b"0" and word[2] == b"a7b":
                # The value comes back as raw text, which only looks like a JSON number.
                seen.get(str(good[0]), {}).update({good[1]: {}})
                continue
            record(zero)
        wanted = op.get("request_schema")
        if (wanted is None or isinstance(wanted, dict) and wanted.get("required") is False) and 200 <= good[0] < 400 and {"json", "form", "files"} & set(call):
            # A document that does not call its body required, though the program refuses to work without it.
            bare = {k: v for k, v in call.items() if k not in ("json", "form", "files")}
            if send(base, op, bare)[0] >= 400:
                if wanted:
                    wanted["required"] = True
                else:
                    op["body_needed"] = True  # openapi_to_truth.py, which may follow, uses it
        for p in op["parameters"]:
            # A listed query parameter does not say whether the route can do without it.
            if p["in"] == "query" and "schema" not in p and p["name"] in call.get("query", {}):
                without = {**call, "query": {k: v for k, v in call["query"].items() if k != p["name"]}}
                p["required"] = send(base, op, without)[0] >= 400
        for p in op["parameters"]:
            # A document may call a value required that has a default or may be null.
            place = {"query": "query", "header": "headers", "cookie": "cookies"}.get(p["in"])
            if p.get("required") and "schema" in p and p["name"] in call.get(place, {}) and 200 <= good[0] < 400:
                without = {**call, place: {k: v for k, v in call[place].items() if k != p["name"]}}
                p["required"] = not 200 <= send(base, op, without)[0] < 400
        request, params = {}, []
        for one in [call, *call.get("more", [])]:
            answer = send(base, op, one)
            if one and not 200 <= answer[0] < 400 and answer[0] != one.get("answer"):
                sys.exit(f"{key}: the full request is refused with {answer[0]} {answer[2][:200]!r}")
            if one is not call:
                record(answer)
            body, named, handed_on = reads(base, op, one, answer)
            back = echoed(base, op, one) if "json" in one else None
            for content in seen.get(str(answer[0]), {}).values():
                if back is not None and content:
                    node = content
                    for k in back:
                        node = node["items"] if k == 0 else node["properties"][k]
                    node["echo"] = True
                    continue
                for name in handed_on:
                    content.get("properties", {}).pop(name, None)
            if os.environ.get("FIND_UNTYPED"):
                # For the author of truth_calls.json: which fields come back with a value of another type?
                for name in [".".join(map(str, at)) for at in fields(one.get("json") or one.get("form") or {})]:
                    if name not in one.get("untyped", []) and handed_back(base, op, one, name, only_ask=True):
                        with open(os.environ["FIND_UNTYPED"], "a") as out:
                            print(key, name, file=out)
            for name in one.get("untyped", []):
                for at in handed_back(base, op, one, name):
                    for content in seen.get(str(answer[0]), {}).values():
                        node = content
                        if not content:
                            continue  # an answer of another type, which has no fields
                        for k in at:
                            node = node["items"] if k == 0 else node["properties"][k]
                        node["echo"] = True
            request.update(body)
            params += [p for p in named if p not in params]
        if request:
            observed["request"] = request
        if params:
            observed["parameters"] = params
        if op["method"] == "ANY":
            # Only what holds for each method counts.
            for method in ("POST", "PUT", "PATCH", "DELETE"):
                if send(base, {**op, "method": method}, call)[:2] != good[:2]:
                    seen = {}
        if seen:
            observed["responses"] = dict(sorted(seen.items()))
        op.pop("sample_value", None)
        if observed:
            op["observed"] = observed
    missing = set(calls) - used
    if missing:
        sys.exit(f"calls for routes that do not exist: {sorted(missing)}")
    with open(file, "w") as f:
        json.dump(truth, f, indent=1, ensure_ascii=False)
        f.write("\n")


main()
