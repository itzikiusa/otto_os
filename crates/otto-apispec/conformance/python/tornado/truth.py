"""Prints the rules and serves the router."""
import asyncio
import os
import re

from tornado.routing import AnyMatches, HostMatches, PathMatches, RuleRouter
from tornado.web import ErrorHandler, FallbackHandler, RedirectHandler, RequestHandler, StaticFileHandler
from tornado.websocket import WebSocketHandler

from quarry.server import make_server


def path_of(matcher):
    pattern, count = matcher._path, matcher._group_count
    if pattern is None:
        raise SystemExit(f"no address for {matcher.regex.pattern}")
    names = {at: name for name, at in matcher.regex.groupindex.items()}
    return pattern.replace("%%", "%") % tuple("{" + names.get(i + 1, str(i)) + "}" for i in range(count))


def rows(router, host=""):
    for rule in router.rules:
        matcher, target = rule.matcher, rule.target
        inner = getattr(target, "default_router", target)
        if isinstance(inner, RuleRouter):
            found = matcher.host_pattern.pattern.rstrip("$").replace("\\.", ".") if isinstance(matcher, HostMatches) else host
            yield from rows(inner, found)
            wildcard = getattr(target, "wildcard_router", None)
            if wildcard:
                yield from rows(wildcard, found)
            continue
        if not isinstance(matcher, PathMatches):
            assert isinstance(matcher, AnyMatches), matcher
            continue
        path = path_of(matcher)
        if issubclass(target, WebSocketHandler):
            yield "GET", path, "websocket", host
        elif issubclass(target, StaticFileHandler):
            own = path.startswith("/static/") or re.search(r"favicon|robots", matcher.regex.pattern)
            yield "GET", path, "implicit" if own else "static" if "{" in path else "", host
        elif issubclass(target, (ErrorHandler, FallbackHandler)):
            yield "ANY", path, "", host
        else:
            for method in RequestHandler.SUPPORTED_METHODS:
                if getattr(target, method.lower()) is not getattr(RequestHandler, method.lower()):
                    yield method, path, "", host


async def main():
    server, router = make_server()
    with open("routes.tsv", "w") as out:
        for row in rows(router):
            out.write("\t".join(row) + "\n")
    server.listen(int(os.environ["PORT"]), address="127.0.0.1")
    await asyncio.Event().wait()


asyncio.run(main())
