#!/usr/bin/env python3
"""usage: finish.py TRUTH.json PROJECT_DIR

Last step of every run.sh. It keeps only what the framework declared or what calling the route
showed, says "unknown" for everything else, and adds file and line to the runtime_only entries.

After it every operation has:
  parameters         path parameters always; other places only when other_parameters is "declared"
  other_parameters   "declared" (the framework lists query, header and cookie parameters) or "unknown"
  request_schema     { required, content } | null (the framework says: no body) | "unknown"
  responses          { status: { mime: schema | "unknown" } | "unknown" } | "unknown"; never a claim to be complete
  success_body       { mime: schema } of the successful answer when its status could not be established
  auth               { required, ... } | "unknown"; without "any_of" or "challenge" the kind of login is unknown
  observed           what tools/observe.py saw when it called the route with a full request (truth_calls.json):
                     { request: { mime: SHAPE }, parameters: [{ name, in }], responses: { status: { mime: SHAPE } } }.
                     SHAPE is { type, properties | items | format: binary, nullable, echo }; {} = seen, type not known.
                     "echo": true (responses only) = this part is the sent body, unchanged, whatever was sent.
                     Every field listed there exists; fields that are missing there prove nothing.
                     An error answer that lacks a field which the operation requires for that status is not listed: it
                     came from elsewhere (a parse error of the framework, a handler for exceptions), and the statement counts.
An empty schema ({}) or a parameter schema "unknown" says nothing about the type.
"""
import json
import os
import re
import sys

SKIP_DIRS = {"node_modules", "target", "build", "bin", "obj", ".git", "truth", ".build", ".dart_tool", "vendor"}


def sources(root):
    for folder, dirs, files in os.walk(root):
        dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS)
        for name in sorted(files):
            if name.startswith("truth") or name.lower().startswith("truth") or name in ("run.sh", ".gitignore") or "Truth" in name:
                continue
            path = os.path.join(folder, name)
            try:
                yield os.path.relpath(path, root), open(path, encoding="utf-8").read().splitlines()
            except (UnicodeDecodeError, OSError):
                continue


def place(op, root):
    raw = op.get("raw_path", op["path"])
    if "/from-env" in op["path"]:
        # HOOK_PLACE: a piece of the line of the registration, where the path itself is read elsewhere.
        wanted = [os.environ.get("HOOK_PLACE", "APP_HOOK_PATH")]
    else:
        core = raw.strip("/^$")
        wanted = [raw, core, core.replace("\\", "\\\\"), core.replace("/", "\\/")]
        wanted += [core.rsplit("/", n)[-1] for n in (1,)] if len(core.rsplit("/", 1)[-1]) > 3 else []
        literal = re.split(r"[(\[\\{]", core)[0].strip("/")
        wanted += [literal] if len(literal) > 3 else []
    for text in wanted:
        hits = [(f, i + 1) for f, lines in sources(root) for i, line in enumerate(lines) if text in line]
        if len(hits) == 1:
            return hits[0]
        if len(hits) > 1 and "/from-env" in op["path"]:
            sys.exit(f"APP_HOOK_PATH is read in several places: {hits}")
    sys.exit(f"cannot find where {op['method']} {raw} is registered: {wanted}")


def settle(op, documented):
    if op.get("status_full"):
        # The full request of tools/observe.py says more than the plain one.
        op["status_without_login"], op["status_with_login"] = op.pop("status_full_without_login"), op.pop("status_full")
        op["content_type"] = op.pop("content_type_full")
    plain, login = op.get("status_without_login"), op.get("status_with_login")
    declared = "responses" in op or "request_schema" in op
    for p in op["parameters"]:
        if not p.get("schema"):
            p["schema"] = "unknown"
    # TRUTH_PATH_ONLY: this framework's document leaves out the query parameters it knows.
    op["other_parameters"] = "declared" if declared and not os.environ.get("TRUTH_PATH_ONLY") else "unknown"
    if "request_schema" not in op:
        op["request_schema"] = "unknown"

    # Login: a real 401/403 counts most, then the framework's own declaration, then an answer that got through.
    auth = op.get("auth") if isinstance(op.get("auth"), dict) else None
    through = plain is not None and (200 <= plain < 400 or plain in (400, 415, 422, 500))
    refused = plain == 401 or (plain in (400, 403) and login is not None and 200 <= login < 400)
    refused = refused or (plain in (302, 303) and login is not None and 200 <= login < 300)  # sent to a login page
    if refused:
        op["auth"] = {**(auth or {}), "required": True}
    elif auth and auth.get("any_of"):
        if plain is not None and plain < 400 and auth.get("required"):
            op["auth"] = "unknown"
            op["auth_note"] = "declared, but the route answers without a login"
    elif through or (declared and auth):
        op["auth"] = {"required": False}
    else:
        op["auth"] = "unknown"

    # Responses: an empty 2xx body in a document only means that nobody described it.
    responses = op.get("responses")
    seen, mime = login, (op.get("content_type") or "").split(";")[0].strip()
    if not isinstance(responses, dict):
        responses = {}
    out = {}
    for status, content in responses.items():
        if not content and re.match(r"2", str(status)) and str(status) not in ("204", "205"):
            content = "unknown"
        out[str(status)] = content
    if seen and 200 <= seen < 400:
        have = out.get(str(seen))
        if have is None:
            # The generator guessed another success status than the one that the route really sends.
            out = {s: c for s, c in out.items() if not s.startswith("2")}
            out[str(seen)] = {mime: "unknown"} if mime else "unknown"
        elif isinstance(have, dict) and mime and have and mime not in have and "*/*" not in have:
            out[str(seen)] = {mime: "unknown"}
        elif isinstance(have, dict) and have and not mime and not any(have.values()):
            out[str(seen)] = "unknown"  # a content type without a schema, and the answer had no body
        elif have == "unknown" and mime:
            out[str(seen)] = {mime: "unknown"}
    if os.environ.get("TRUTH_GUESSED_200") and not (seen and 200 <= seen < 400) and "200" in out:
        # This generator writes 200 for every handler whose status it cannot see, and no call succeeded.
        body = out.pop("200")
        if isinstance(body, dict) and any(body.values()):
            op["success_body"] = body
    op["responses"] = out or "unknown"


def drop_foreign_errors(op, components):
    """Leaves out seen error answers that cannot be the ones the operation states for the same status."""
    def follow(schema):
        for _ in range(9):
            if not isinstance(schema, dict) or "$ref" not in schema:
                break
            schema = (components.get("schemas") or components).get(schema["$ref"].rsplit("/", 1)[-1])
        return schema if isinstance(schema, dict) else {}

    seen, stated = op.get("observed", {}).get("responses", {}), op["responses"]
    for status in [s for s in seen if s[0] in "45" and isinstance(stated, dict) and isinstance(stated.get(s), dict)]:
        for mime, shape in list(seen[status].items()):
            if shape.get("type") == "object" and set(follow(stated[status].get(mime)).get("required") or []) - set(shape.get("properties", {})):
                del seen[status][mime]
                if not seen[status]:
                    del seen[status]


def main():
    file, root = sys.argv[1:]
    truth = json.load(open(file))
    if os.path.exists("observed.json"):
        # Written by projects whose truth.json is made after the server has stopped.
        seen = {(o["method"], o["path"]): o.get("observed") for o in json.load(open("observed.json"))["operations"]}
        for op in truth["operations"]:
            if seen.get((op["method"], op["path"])):
                op["observed"] = seen[op["method"], op["path"]]
    for kind in ("operations", "runtime_only", "implicit"):
        for op in truth[kind]:
            op.setdefault("parameters", [])
            if op.pop("body_needed", False) and op.get("request_schema", "unknown") is None:
                op["request_schema"] = "unknown"  # the document cannot say it, but the route refuses to work without a body
            if op.get("request_schema", "unknown") != "unknown":
                op.get("observed", {}).pop("request", None)  # the declaration says more
            settle(op, truth.get("components"))
            drop_foreign_errors(op, truth.get("components") or {})
    # An operationId names one operation; a generator that repeats it for several methods picks any of them.
    ids = [o.get("operationId") for o in truth["operations"]]
    for op in truth["operations"]:
        if ids.count(op.get("operationId")) > 1:
            op.pop("operationId", None)
    # A static folder is one operation; its HEAD twin is added by the framework.
    twins = [o for o in truth["operations"] if o.get("kind") == "static" and o["method"] == "HEAD"]
    truth["operations"] = [o for o in truth["operations"] if o not in twins]
    truth["implicit"] += twins
    for op in truth["runtime_only"]:
        if "file" not in op:
            op["file"], op["line"] = place(op, root)
    with open(file, "w") as f:
        json.dump(truth, f, indent=1, ensure_ascii=False)
        f.write("\n")


main()
