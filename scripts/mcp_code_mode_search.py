"""Request-level discovery checks. Search only, across real permission-filtered catalogs."""

import json
import re
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

# Session spellings for the four built-in tools that differ beyond the prefix.
ALIASES = {
    "usage_summary": "get_usage_summary",
    "product_story": "get_product_story",
    "db_query": "query_db_readonly",
    "git_pr_review": "list_pr_reviews",
}


def read_cases(filename):
    cases = {}
    for line in (
        (Path(__file__).parent / "fixtures" / filename).read_text().splitlines()
    ):
        name, request = line.split("\t")
        assert name not in cases and name not in request
        cases[name] = request
    return cases


def requests_for(filename, tools, session):
    cases = read_cases(filename)
    sessions = {}
    used = set(tools)
    for name in session:
        short = name.removeprefix("otto_")
        key = name if name in cases else "otto." + ALIASES.get(short, short)
        sessions[name] = cases[key]
        used.add(key)
    assert used == set(cases), used.symmetric_difference(cases)

    return {name: cases[name] for name in tools}, sessions


def route_requests(rest):
    # Distinct from hand-written tasks. Use the route's resources and a verb,
    # replacing every parameter with a sample value and omitting the method.
    verbs = {
        "GET": "show me",
        "PATCH": "change",
        "PUT": "replace",
        "POST": "create",
        "DELETE": "remove",
    }
    routes = {}
    for t in rest:
        method, path = t["description"].split()[:2]
        parts = [
            word.replace("-", " ") if not word.startswith("{") else f"sample{i + 17}"
            for i, word in enumerate(path.split("/"))
            if word
        ]
        routes[t["name"]] = f"Could you {verbs[method]} {' '.join(parts)} please?"
    return routes


def typo(request):
    """Swap two distinct adjacent letters in the longest eligible word."""
    for match in sorted(
        re.finditer(r"[a-zA-Z]{3,}", request), key=lambda m: -len(m.group())
    ):
        for i in range(match.start() + 1, match.end()):
            if request[i - 1].lower() != request[i].lower():
                return request[: i - 1] + request[i] + request[i - 1] + request[i + 1 :]
    raise AssertionError(request)


def collect(requests, pages, *, expected=None):
    rows = []
    ranks = Counter()
    for (key, query), page in zip(requests.items(), pages):
        key = expected or key
        names = [t["name"] for t in page["tools"]]
        rank = names.index(key) + 1 if key in names else None
        ranks[rank] += 1
        rows.append(
            {
                "target": key,
                "query": query,
                "rank": rank,
                "total": page["total"],
                "first": names[:3],
            }
        )
    assert len(rows) == len(requests)
    return {
        "tested": len(rows),
        **{
            f"top_{k}": sum(n for rank, n in ranks.items() if rank and rank <= k)
            for k in (1, 3, 10, 50)
        },
        "empty": sum(r["total"] == 0 for r in rows),
        "rows": rows,
    }


def example_variants(searches, *, granted):
    """Compare plain and alternative wording. Keep this separate from validation."""
    fixture = Path(__file__).parent / "fixtures" / "otto-example-queries.json"
    results = {}
    for topic, case in json.loads(fixture.read_text()).items():
        target = case["target"]
        if topic == "screen" and not granted:
            target = "otto_ui_request_control"
        for suffix, extra in [("", []), ("_multi", [case["alternative"]])]:
            queries = [[q, *extra] for q in case["phrases"]]
            results[topic + suffix] = collect(
                {i: " | ".join(q) for i, q in enumerate(queries)},
                searches(queries),
                expected=target,
            )
    return results


def exclusions():
    """Additional exceptions to the initial role and route-class filter."""
    path = (
        Path(__file__).resolve().parents[1]
        / "crates/otto-mcp/src/code_mode/excluded.tsv"
    )
    excluded = {}
    for line in path.read_text().splitlines():
        route, reason = line.split("\t")
        verb, template = route.split(" ")
        suffix = (
            template.replace("/", "_")
            .replace("-", "_")
            .replace("{", "by_")
            .replace("}", "")
        )
        excluded[f"otto.rest_{verb.lower()}{suffix}"] = reason
    return excluded


def evaluate_settings(api):
    """Exercise the human settings finder with the switches at fresh defaults."""
    endpoint = "/mcp/otto-server"
    keys = {"builtins": "tools", "rest": "code_apis", "native": "code_native"}

    def switches():
        status = api("GET", endpoint)
        return {
            source: {t["name"]: t["enabled"] for t in status[key]}
            for source, key in keys.items()
        }

    before = switches()
    cases = read_cases("mcp-validation.tsv")
    cases.pop(
        "otto_ui_request_control"
    )  # ephemeral consent request, no standalone switch
    cases.update(read_cases("mcp-rest-validation.tsv"))
    assert set(cases) == set().union(*before.values())
    groups = {
        "all": cases,
        **before,
        "ui": [n for n in before["builtins"] if n.startswith("otto.ui_")],
    }
    runs = {}
    for source, expected in groups.items():

        def lookup(item, source=source, group=frozenset(expected)):
            name, query = item
            names = []
            while True:
                page = api(
                    "POST",
                    endpoint + "/search",
                    {
                        "queries": [query] if query else [],
                        "source": source,
                        "offset": len(names),
                    },
                )
                names.extend(page["names"])
                assert len(names) == len(set(names)) and set(names) <= group
                if page["next_offset"] is None:
                    assert page["total"] == len(names)
                    break
                assert page["next_offset"] == len(names) and page["names"]
                if name and (name in names or len(names) >= 50):
                    break
            return {"tools": [{"name": n} for n in names], "total": page["total"]}

        assert lookup((None, None))["total"] == len(expected)
        tasks = {n: cases[n] for n in expected}
        with ThreadPoolExecutor(max_workers=3) as workers:
            runs["switch_" + source] = collect(
                tasks, workers.map(lookup, tasks.items())
            )
    assert before == switches()
    return runs, {
        "enumerated": {k: len(v) for k, v in groups.items()},
        "unchanged": True,
        "disabled": sum(
            not enabled for group in before.values() for enabled in group.values()
        ),
    }


# "unseen" and "holdout" are the original names of rounds three and four.
# Both were subsequently used for tuning. Validation is a new round written
# after freezing the revised scorer. No fixture is linked into the daemon.
ROUNDS = {
    "task": "mcp-requests.tsv",
    "paraphrase": "mcp-paraphrases.tsv",
    "unseen": "mcp-unseen.tsv",
    "holdout": "mcp-holdout.tsv",
    "validation": "mcp-validation.tsv",
}


def evaluate(tools, session, rest, http, stdio):
    variants = {}
    for label, filename in ROUNDS.items():
        variants[label] = requests_for(filename, tools, session)
    for change, transform in [
        ("typo", typo),
        (
            "context",
            lambda q: (
                f"Hey, can you use Otto to help with this in project Bluebird-47? {q}"
            ),
        ),
    ]:
        variants[change] = [
            {k: transform(q) for k, q in cases.items()} for cases in variants["task"]
        ]
    routes = route_requests(rest)
    # Exercise every old candidate. Ineligible operations are negative
    # tests, excluded from recall denominators. Fail on any inventory drift.
    excluded = exclusions()
    assert not (routes.keys() & excluded.keys())

    def allowed(filename):
        prompts = read_cases(filename)
        assert prompts.keys() == (routes.keys() | excluded.keys()), prompts.keys() ^ (
            routes.keys() | excluded.keys()
        )
        return {k: v for k, v in prompts.items() if k in routes}

    natural = allowed("mcp-rest-requests.tsv")
    unseen = allowed("mcp-rest-unseen.tsv")
    holdout = allowed("mcp-rest-holdout.tsv")
    validation = read_cases("mcp-rest-validation.tsv")
    assert validation.keys() == routes.keys(), validation.keys() ^ routes.keys()
    held = ("mcp-validation.tsv", "mcp-rest-validation.tsv")
    earlier = {
        q.casefold()
        for f in (
            "mcp-requests.tsv",
            "mcp-paraphrases.tsv",
            "mcp-unseen.tsv",
            "mcp-rest-requests.tsv",
            "mcp-rest-unseen.tsv",
            "mcp-holdout.tsv",
            "mcp-rest-holdout.tsv",
        )
        for q in read_cases(f).values()
    }
    fresh = [q.casefold() for f in held for q in read_cases(f).values()]
    assert len(set(fresh)) == len(fresh) and earlier.isdisjoint(fresh)
    results = {}
    with ThreadPoolExecutor(max_workers=3) as pool:

        def external(cases, expanded, **filters):
            return collect(
                cases, pool.map(lambda q: http(q, expanded, **filters), cases.values())
            )

        for label, (outward, sessions) in variants.items():
            results["external_" + label] = external(outward, False)
            results["session_plus_" + label] = collect(
                sessions, stdio(list(sessions.values()))
            )
            results["expanded_" + label] = external(outward, True)
        for label, cases in (
            ("unseen", unseen),
            ("holdout", holdout),
            ("validation", validation),
        ):
            results["routes_" + label] = external(cases, True)
            results["routes_" + label + "_filtered"] = external(
                cases, True, groups=["rest"]
            )
            results["session_routes_" + label] = collect(
                cases, stdio(list(cases.values()))
            )
        results["routes_task"] = external(routes, True)
        results["routes_paraphrase"] = external(natural, True)
        results["routes_filtered"] = external(natural, True, groups=["rest"])
        results["routes_natural_typo"] = external(
            {k: typo(q) for k, q in natural.items()}, True
        )
        results["routes_natural_context"] = external(
            {k: "For the Bluebird-47 project, " + q for k, q in natural.items()}, True
        )
        results["session_routes"] = collect(natural, stdio(list(natural.values())))
        results["routes_typo"] = external({k: typo(q) for k, q in routes.items()}, True)
        results["routes_context"] = external(
            {k: "In the sandbox for team 73, " + q for k, q in routes.items()}, True
        )
    return results


def managed_only(results, stdio):
    """Repeat identical requests with REST disabled on the same workspace."""
    for label in (*ROUNDS, "typo", "context"):
        paired = results["session_plus_" + label]
        cases = {r["target"]: r["query"] for r in paired["rows"]}
        results["session_" + label] = collect(cases, stdio(list(cases.values())))


def ui_requests(ui_names, before, fetch):
    """Same permission boundary as a user-started session, never send a UI action."""
    rows = {}
    for label, filename in ROUNDS.items():
        cases = {
            "otto_" + n[5:]: query
            for n, query in read_cases(filename).items()
            if n.startswith("otto.ui_")
        }
        assert set(cases) == ui_names, set(cases) ^ ui_names
        if before:
            if label in ("unseen", "holdout", "validation"):
                prefix = "ui" if label == "unseen" else "ui_" + label
                # Some plain requests are ambiguous. Compare them
                # with the same prompts making window intent explicit.
                rows[prefix + "_implicit"] = collect(
                    cases,
                    fetch(list(cases.values())),
                    expected="otto_ui_request_control",
                )
                explicit = {n: "In the Otto window, " + q for n, q in cases.items()}
                rows[prefix + "_explicit"] = collect(
                    explicit,
                    fetch(list(explicit.values())),
                    expected="otto_ui_request_control",
                )
                assert rows[prefix + "_explicit"]["top_1"] == len(cases)
            if label != "task":
                continue
            cases = {name: "In the Otto window, " + q for name, q in cases.items()}
            rows["ui_consent"] = collect(
                cases, fetch(list(cases.values())), expected="otto_ui_request_control"
            )
            assert rows["ui_consent"]["top_1"] == len(cases)
        else:
            rows["ui_" + label] = collect(cases, fetch(list(cases.values())))
            if label == "task":
                perturbed = {name: typo(q) for name, q in cases.items()}
                rows["ui_typo"] = collect(perturbed, fetch(list(perturbed.values())))
    return rows
