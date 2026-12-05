#!/usr/bin/env python3
"""Check branch commits and SQLite migrations against the supplied base commit."""
import re
import subprocess
import sys
from pathlib import PurePosixPath


MIGRATIONS = "crates/otto-state/migrations/"
SQL = f":(glob){MIGRATIONS}*.sql"
VERSION = re.compile(r"([0-9]+)_.+\.sql\Z")
AGENT = r"claude|codex|chatgpt|copilot|cursor|gemini"
AGENT_CREDIT = (
    rf"(?:{AGENT}|claude code|claude (?:opus|sonnet|haiku)[0-9. ]*|"
    rf"openai codex|github copilot|copilot-swe-agent(?:\[bot\])?)"
)
ATTRIBUTION = re.compile(
    rf"^[ \t]*(?:(?:🤖[ \t]*)?generated (?:with|by)\b[^\n]*\b(?:{AGENT})\b|"
    rf"(?:co-authored-by|assisted-by):[ \t]*(?:"
    rf"{AGENT_CREDIT}[ \t]*(?:<|$)|[^\n]*<noreply@(?:anthropic|openai)\.com>))",
    re.IGNORECASE | re.MULTILINE,
)


def git(*args):
    return subprocess.check_output(["git", *args], encoding="utf-8", errors="replace")


def migration_violations(base):
    published = git("ls-tree", "-r", "--name-only", "-z", base, "--", MIGRATIONS).split("\0")
    versions = [VERSION.fullmatch(PurePosixPath(path).name) for path in published]
    latest = max((int(match[1]) for match in versions if match), default=0)
    changed = git("diff", "--no-renames", "--name-status", "-z", base, "--", SQL).split("\0")
    added = git("ls-files", "--others", "--exclude-standard", "-z", "--", SQL).split("\0")

    for status, path in zip(changed[::2], changed[1::2]):
        if status == "A":
            added.append(path)
        else:
            yield f"{path}: published migration changed ({status}); add a new migration instead"

    seen = {}
    for path in sorted(set(added) - {""}):
        match = VERSION.fullmatch(PurePosixPath(path).name)
        if not match:
            yield f"{path}: name migrations <version>_<description>.sql"
            continue
        version = int(match[1])
        if version <= latest:
            yield f"{path}: migration version must be greater than {latest}"
        if version in seen:
            yield f"{path}: migration version {version} is reused by {seen[version]}"
        seen[version] = path


def attribution_violations(base):
    commits = git("log", "-z", "--format=%h%x00%B", f"{base}..HEAD").split("\0")
    for sha, message in zip(commits[::2], commits[1::2]):
        # A conventional subject can legitimately mention an agent provider.
        if ATTRIBUTION.search(message.partition("\n")[2]):
            yield f"{sha}: remove AI attribution from the commit message"


def main(base):
    errors = [*migration_violations(base), *attribution_violations(base)]
    for error in errors:
        print(f"check-branch: {error}", file=sys.stderr)
    if not errors:
        print("check-branch: migrations and commit messages ok")
    return int(bool(errors))


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: python3 scripts/check-branch.py <base-commit>")
    sys.exit(main(sys.argv[1]))
