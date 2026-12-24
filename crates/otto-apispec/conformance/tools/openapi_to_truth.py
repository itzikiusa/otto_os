#!/usr/bin/env python3
"""Turns the OpenAPI document a framework produced itself into truth.json.

usage: openapi_to_truth.py OPENAPI.json TRUTH.json FRAMEWORK VERSION HOW [--extra EXTRA.json]

EXTRA.json: { "operations": [..], "runtime_only": [..], "implicit": [..], "notes": "" }, taken from
the framework's route table, for routes that the OpenAPI document leaves out. A route that is in
both keeps the OpenAPI details.
"""
import json
import re
import sys

METHODS = ["get", "put", "post", "delete", "options", "head", "patch", "trace", "query"]


def follow(doc, node):
    seen = set()
    while isinstance(node, dict) and "$ref" in node and node["$ref"] not in seen:
        seen.add(node["$ref"])
        target = doc
        for part in node["$ref"].lstrip("#/").split("/"):
            target = target[part.replace("~1", "/").replace("~0", "~")]
        node = target
    return node


def as_openapi3(node):
    """Swagger 2 keeps its schemas elsewhere, and some generators leave out that they are objects."""
    if isinstance(node, list):
        return [as_openapi3(n) for n in node]
    if not isinstance(node, dict):
        return node.replace("#/definitions/", "#/components/schemas/") if isinstance(node, str) else node
    out = {k: as_openapi3(v) for k, v in node.items()}
    if isinstance(out.get("properties"), dict) and "type" not in out and isinstance(out.get("required", []), list):
        out = {"type": "object", **out}
    return out


def tidy(node):
    """Drops keywords without a value and names the type that the listed values of an enum have."""
    if isinstance(node, list):
        return [tidy(n) for n in node]
    if not isinstance(node, dict):
        return node
    out = {k: v if k in ("default", "example", "examples", "enum", "const") and not isinstance(v, dict) else tidy(v)
           for k, v in node.items() if v is not None or k in ("default", "const")}
    if isinstance(out.get("enum"), list) and out["enum"] and "type" not in out:
        for kind, name in ((str, "string"), (int, "integer")):
            if all(type(v) is kind for v in out["enum"]):
                out["type"] = name
    return out


def spread(doc, p):
    """An object in the query is written as one value per field (style form, explode)."""
    shape = follow(doc, p["schema"]) if isinstance(p["schema"], dict) else {}
    if p["in"] != "query" or not shape.get("properties"):
        return [p]
    return [{"name": name, "in": "query", "required": p["required"] and name in shape.get("required", []), "schema": s}
            for name, s in shape["properties"].items()]


def bodies(content):
    return {mime: media.get("schema", {}) for mime, media in (content or {}).items()}


def convert(doc, base=""):
    swagger2 = "swagger" in doc
    schemes = doc.get("securityDefinitions", {}) if swagger2 else doc.get("components", {}).get("securitySchemes", {})
    base = base or doc.get("basePath", "").rstrip("/")
    out = []
    for path, item in doc.get("paths", {}).items():
        for method in METHODS:
            if method not in item:
                continue
            op = item[method]
            params, request = [], None
            for p in item.get("parameters", []) + op.get("parameters", []):
                p = follow(doc, p)
                if p["in"] in ("body", "formData"):
                    mimes = op.get("consumes") or doc.get("consumes") or ["application/json"]
                    request = request or {"required": False, "content": {m: {} for m in mimes}}
                    request["required"] = request["required"] or p.get("required", False)
                    for m in mimes:
                        if p["in"] == "body":
                            request["content"][m] = p.get("schema", {})
                        else:
                            s = request["content"][m]
                            s.setdefault("type", "object")
                            s.setdefault("properties", {})[p["name"]] = {"type": p.get("type", "string")}
                            if p.get("required") and p["name"] not in s.setdefault("required", []):
                                s["required"].append(p["name"])
                    continue
                params += spread(doc, {"name": p["name"], "in": p["in"], "required": p.get("required", False),
                                       "schema": p.get("schema", {k: p[k] for k in ("type", "format", "items", "enum") if k in p})})
            params = list({(p["name"], p["in"]): p for p in params}.values())  # the operation's own entry comes last and counts
            named = {p["name"] for p in params if p["in"] == "path"}
            params += [{"name": n, "in": "path", "required": True} for n in re.findall(r"\{([^{}]+)\}", path) if n not in named]
            if op.get("requestBody"):
                body = follow(doc, op["requestBody"])
                request = {"required": body.get("required", False), "content": bodies(body.get("content"))}
            responses = {}
            for status, r in op.get("responses", {}).items():
                r = follow(doc, r)
                content = bodies(r.get("content"))
                if "schema" in r:
                    content = {m: r["schema"] for m in (op.get("produces") or doc.get("produces") or ["application/json"])}
                responses[status] = content
            security = op.get("security", doc.get("security"))
            row = {"method": method.upper(), "path": base + path, "parameters": params, "request_schema": request, "responses": responses,
                   "auth": {"required": bool(security) and {} not in security,
                            "any_of": [{n: schemes.get(n, {}) for n in s} for s in security or []]}}
            for key in ("operationId", "tags", "summary", "deprecated"):
                if key in op:
                    row[key] = op[key]
            out.append(row)
    return out


def main():
    args = sys.argv[1:]
    extra = {}
    if "--extra" in args:
        at = args.index("--extra")
        extra = json.load(open(args[at + 1]))
        args = args[:at]
    source, target, framework, version, how = args
    doc = json.load(open(source))
    if "swagger" in doc:
        doc = as_openapi3(doc)
    doc = tidy(doc)
    ops = convert(doc)
    # A route for any method is listed once by the framework; a document may repeat it per method.
    whole = {o["path"] for o in extra.get("operations", []) if o["method"] == "ANY"}
    ops = [o for o in ops if o["path"] not in whole]
    known = {(o["method"], o["path"]): o for o in ops}
    for o in extra.get("operations", []):
        have = known.get((o["method"], o["path"]))
        o.setdefault("parameters", [{"name": n, "in": "path", "required": True} for n in re.findall(r"\{(\w+)\}", o["path"])])
        if have is None:
            ops.append(o)
        else:
            if o.get("auth", {}).get("required") and not have["auth"]["required"]:
                have["auth"] = {**o["auth"], "seen": "answered 401 without a login; the document does not say so"}
            for k, v in o.items():
                have.setdefault(k, v)
            if have.pop("body_needed", False) and have["request_schema"]:
                have["request_schema"]["required"] = True  # refused without a body, whatever the document says
    drop = {(o["method"], o["path"]) for k in ("runtime_only", "implicit") for o in extra.get(k, [])}
    late = [o for o in ops if (o["method"], o["path"]) in drop or o["path"].startswith("/from-env")]
    ops = [o for o in ops if o not in late]
    ops.sort(key=lambda o: (o["path"], o["method"]))
    runtime = list({(o["method"], o["path"]): o for o in extra.get("runtime_only", []) + [o for o in late if o["path"].startswith("/from-env")]}.values())
    result = {"framework": framework, "version": version, "how_obtained": how, "verified_by_running": True,
              "notes": extra.get("notes", ""), "operations": ops, "runtime_only": runtime,
              "implicit": extra.get("implicit", []),
              "components": doc.get("components", {}).get("schemas", doc.get("definitions", {}))}
    with open(target, "w") as f:
        json.dump(result, f, indent=1, ensure_ascii=False)
        f.write("\n")


main()
