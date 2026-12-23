"""Shared by the Django projects: writes the URL patterns of a running project as routes.tsv.

Django lists patterns, not methods. The methods of a class-based view are its own _allowed_methods();
a function is called with every method, and those that are not answered with 405 are its methods.
"""
import re
import sys
import uuid

from django.contrib.admindocs.views import simplify_regex
from django.test import Client
from django.urls import get_resolver
from django.urls.resolvers import LocalePrefixPattern, RegexPattern, RoutePattern, URLResolver
from django.utils import translation

ALL = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE"]
LOGIN = {"HTTP_AUTHORIZATION": "Bearer letmein", "HTTP_X_API_KEY": "letmein"}


def forms(regex):
    """A regular expression with and without its optional groups; Django's own simplify_regex does the rest."""
    found = re.search(r"\(\?:((?:[^()]|\((?:[^()])*\))*)\)\?", regex)
    if not found:
        return [regex]
    return forms(regex.replace(found[0], found[1])) + forms(regex.replace(found[0], ""))


def text(pattern):
    """[(path piece in the angle form, is optional)]"""
    if isinstance(pattern, LocalePrefixPattern):
        return [(pattern.language_prefix, False)]
    if isinstance(pattern, RoutePattern):
        return [(str(pattern), False)]
    if isinstance(pattern, RegexPattern):
        every = forms(str(pattern))
        # A group without a name is <var> there and a number here.
        return [(simplify_regex(one).lstrip("/").replace("<var>", "<0>"), len(every) > 1) for one in every]
    raise TypeError(pattern)


def patterns(resolver, before=(("", False),), names=()):
    for one in resolver.url_patterns:
        here = [(a + b, x or y) for a, x in before for b, y in text(one.pattern)]
        if isinstance(one, URLResolver):
            yield from patterns(one, here, (*names, one.app_name))
        else:
            yield from ((path, optional, one, names) for path, optional in here)


def samples(path):
    """Addresses that may fit the pattern: groups of a regular expression and own converters take not every value."""
    kinds = {"int": "7", "uuid": str(uuid.UUID(int=7)), "uuidstr": str(uuid.UUID(int=7)), "path": "a/b", "slug": "abc", "str": "abc"}
    for value in ("7", "2024", "abc", "ABC123", "1a", "2024-05-06"):
        yield "/" + re.sub(r"<(?:(\w+):)?(\w+)>", lambda m: kinds.get(m[1], value), path)


def methods(callback, path):
    """[(method, added by the framework)]"""
    cls = getattr(callback, "view_class", None) or getattr(callback, "cls", None)
    if cls:
        actions = getattr(callback, "actions", None)
        if actions:
            own = [m.upper() for m in actions]
        else:
            own = [m.upper() for m in cls.http_method_names if hasattr(cls, m)]
        head = "head" in vars(cls)
        extra = [m for m in own if m == "OPTIONS" or m == "HEAD" and not head and "GET" in own]
        return [(m, m in extra) for m in own] + ([("HEAD", True)] if "GET" in own and "HEAD" not in own else [])
    client = Client(raise_request_exception=False)
    for url in samples(path):
        seen = {m: client.generic(m, url, b"", "application/json", **LOGIN).status_code for m in ALL}
        if set(seen.values()) != {404}:
            break
    else:
        sys.exit(f"no address fits {path}")
    own = [m for m in ALL if seen[m] != 405]
    return [(m, m == "HEAD" and "GET" in own and "POST" not in own or m in ("OPTIONS", "TRACE") and len(own) < 6) for m in own]


def grouped(found):
    whole = {"GET", "POST", "PUT", "PATCH", "DELETE"} <= {m for m, extra in found if not extra}
    return [("ANY", False)] if whole else found


def rows(own_docs=lambda path, one, names: False, static=lambda one: False, languages=("en",)):
    for language in languages:
        with translation.override(language):
            # A list, because a request made below changes the language.
            for path, optional, one, names in list(patterns(get_resolver())):
                if own_docs(path, one, names):
                    yield "ANY", path, "implicit", optional
                    continue
                if static(one):
                    yield "GET", path, "static", optional
                    continue
                for method, extra in grouped(methods(one.callback, path)):
                    yield method, path, "implicit" if extra else "", optional


def write(file="routes.tsv", **more):
    seen = set()
    with open(file, "w") as out:
        for method, path, kind, _ in rows(**more):
            if (method, path) not in seen:
                seen.add((method, path))
                out.write(f"{method}\t/{path}\t{kind}\n")
