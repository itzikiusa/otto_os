#!/usr/bin/env python3
"""Prune superseded GitHub Actions caches for a given key prefix.

GitHub Actions enforces a hard 10 GiB per-repository cache cap. Because Cargo
caches include a source hash in their key, every push to `main` writes a brand
new cache (~1–3 GiB each) without overwriting the previous commit's cache. After
2–3 pushes, total cache usage crosses 10 GiB and GitHub's LRU evictor silently
deletes active Linux/macOS caches — forcing every PR and main build to start
100% cold (15–25 min).

Run this immediately after `actions/cache/save` on `main` / scheduled runs (with
`actions: write` permission) to delete older caches matching `--prefix` while
keeping the newest `--keep` entries (and always keeping `--keep-key` if given).
Best-effort: network/API errors warn and exit 0 so cache cleanup never fails CI.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from typing import Any


def select_to_delete(
    caches: list[dict[str, Any]],
    prefix: str,
    keep: int = 1,
    keep_key: str | None = None,
    ref: str | None = None,
) -> list[dict[str, Any]]:
    matched = [
        c
        for c in caches
        if isinstance(c.get("key"), str)
        and c["key"].startswith(prefix)
        and (ref is None or c.get("ref") == ref)
    ]
    # Sort newest first by created_at (ISO-8601 UTC strings compare chronologically).
    matched.sort(key=lambda c: str(c.get("created_at") or ""), reverse=True)
    if keep_key:
        pinned = [c for c in matched if c.get("key") == keep_key]
        others = [c for c in matched if c.get("key") != keep_key]
        matched = pinned + others
    return matched[keep:]


def list_caches(repo: str, prefix: str) -> list[dict[str, Any]]:
    out = subprocess.check_output(
        [
            "gh",
            "api",
            "--paginate",
            f"repos/{repo}/actions/caches?key={prefix}&per_page=100",
            "--jq",
            ".actions_caches",
        ],
        text=True,
    )
    # `--paginate` with `--jq .actions_caches` emits one JSON array per page.
    caches: list[dict[str, Any]] = []
    for line in out.splitlines():
        line = line.strip()
        if not line:
            continue
        chunk = json.loads(line)
        if isinstance(chunk, list):
            caches.extend(chunk)
    return caches


def delete_cache(repo: str, cache_id: int) -> bool:
    proc = subprocess.run(
        ["gh", "api", "--method", "DELETE", f"repos/{repo}/actions/caches/{cache_id}"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
    )
    if proc.returncode != 0:
        print(f"::warning::failed to delete cache {cache_id}: {proc.stderr.strip()}")
        return False
    return True


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--prefix", required=True, help="Cache key prefix to prune")
    ap.add_argument("--keep", type=int, default=1, help="How many newest caches to keep")
    ap.add_argument("--keep-key", default=None, help="Exact cache key that must be kept")
    ap.add_argument("--ref", default=None, help="Optional git ref filter (e.g. refs/heads/main)")
    ap.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    args = ap.parse_args(argv)

    if not args.repo:
        print("::warning::ci-prune-caches: GITHUB_REPOSITORY not set; skipping")
        return 0

    try:
        caches = list_caches(args.repo, args.prefix)
    except Exception as exc:
        print(f"::warning::ci-prune-caches: failed to list caches for {args.prefix}: {exc}")
        return 0

    victims = select_to_delete(
        caches, prefix=args.prefix, keep=max(args.keep, 0), keep_key=args.keep_key, ref=args.ref
    )
    if not victims:
        print(f"ci-prune-caches: nothing to prune for {args.prefix} ({len(caches)} active)")
        return 0

    freed = 0
    deleted = 0
    for c in victims:
        cid = c.get("id")
        if cid is None:
            continue
        if delete_cache(args.repo, int(cid)):
            deleted += 1
            freed += int(c.get("size_in_bytes") or 0)

    print(
        f"ci-prune-caches: deleted {deleted}/{len(victims)} stale cache(s) for {args.prefix} "
        f"(freed {freed / (1024 * 1024):.1f} MiB)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
