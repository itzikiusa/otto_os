"""Sanic's own spelling with everything inside a placeholder but its name and a plain type taken away."""
import re


def plain(path):
    out, at = "", 0
    while at < len(path):
        if path[at] != "<":
            out += path[at]
            at += 1
            continue
        depth, end = 0, at
        while True:
            depth += {"<": 1, ">": -1}.get(path[end], 0)
            end += 1
            if depth == 0:
                break
        inside = path[at + 1:end - 1]
        at = end
        name, _, kind = inside.partition(":")
        name, _, cast = name.partition("=")
        if kind.startswith("ext"):
            # The handler gets the name and "ext" as two values.
            out += f"<{name}:{cast}>.<ext>" if cast else f"<{name}>.<ext>"
        elif kind.startswith("("):
            # The group is the value, what follows belongs to the address.
            tail = re.sub(r"\\(.)", r"\1", kind[kind.rindex(")") + 1:])
            out += f"<{name}>{tail}"
        else:
            out += f"<{name}:{kind}>" if re.fullmatch(r"\w+", kind) else f"<{name}>"
    return out
