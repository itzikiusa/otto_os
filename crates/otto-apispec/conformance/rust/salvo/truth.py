"""Turns the tree that Salvo's router prints through Debug (router.txt) into routes.tsv."""
import re

rows, stack = [], []
for line in open("router.txt"):
    m = re.match(r"^([│ ]*)[├└]──(.*?)(?:\[(.*)\])?( -> .*)?$", line.rstrip("\n"))
    depth = len(m[1]) // 4
    path = "" if m[2] == "!NULL!" else m[2].strip("/")
    # A child without a path of its own holds a method of its parent.
    methods = re.findall(r"\b(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\b", m[3] or "")
    del stack[depth:]
    stack.append((path, methods))
    if m[4]:
        full = "/" + "/".join(p for p, _ in stack if p)
        found = [x for _, ms in stack for x in ms] or ["ANY"]
        kind = "static" if full.startswith("/assets/") else "implicit" if full == "/openapi.json" else ""
        full = re.sub(r"\{\*[*+?]?(\w+)\}", r"{\1...}", full)
        full = re.sub(r"\{(\w+)[:|][^}]*\}", r"{\1}", full)
        rows += [f"{x}\t{full}\t{kind}\n" for x in found]
open("routes.tsv", "w").writelines(rows)
