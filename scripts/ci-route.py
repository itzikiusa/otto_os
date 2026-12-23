#!/usr/bin/env python3
"""Decide which CI jobs a change needs ("Route (what changed)").

Reads changed paths (one per line) on stdin and writes `key=true|false`
lines for $GITHUB_OUTPUT. Only pull requests are routed; every other event
(push to main, schedule, dispatch) passes `--all` and runs everything, so
a scoped-out job still runs on the merge commit.

Outputs:
  rust    Rust lint / nextest shards / doctests / cargo deny + audit / daemon
          perf budget. True unless EVERY path is UI-, docs- or desktop-only.
  code    The UI job, the test daemon build and the E2E smoke gate. False
          only when every path is documentation / marketing.
  plugin  The Team Performance plugin suites (examples/plugins/
          team-performance), which also read ui/src/lib/tokens.css.
  daemon  macOS daemon crates (macos.yml): anything outside apps/desktop/.
  desktop macOS Rune app, its embedded UI inputs, or macos.yml itself.
  db_ui   The route-mocked DB Explorer specs in the E2E gate (ui/e2e/gate-specs.ts
          DB_PR_SPECS): the DB module, its stores and helpers, or a DB spec.

Unknown paths count as Rust + code (fail open: a new top-level directory
runs the full gate until it is classified here).

    git diff --name-only BASE...HEAD | scripts/ci-route.py
    scripts/ci-route.py --all
"""

from __future__ import annotations

import re
import sys

# Paths that can never change what the Rust jobs build or test.
# UI page ids and commands are mirrored by otto-mcp and otto-telemetry
# guard tests (mirroring GUARD_INPUTS in scripts/check.sh), so edits
# there MUST still run the Rust jobs on PRs.
NOT_RUST = re.compile(
    r"^(?:"
    r"ui/(?!src/plugins/|src/lib/(?:sidebar\.ts|sidePane\.ts|uiCommands(?:/|\.|$)|api/scriptCryptoVectors\.json$)"
    r"|src/modules/api/saved/scriptExamples\.ts$)"
    r"|examples/|marketing/|apps/desktop/|dev/|packaging/|forge/"
    r"|docs/(?!contracts/)"  # docs/contracts/ui-commands.json is include_str!'d
    r"|\.github/(?!workflows/ci\.yml$)"
    r"|[^/]+\.md$"
    r")"
)
# Pure documentation / assets, and forge/ (the standalone Python/shell asset
# pipeline Otto launches as an external CLI): nothing in the build or the
# tests reads them.
DOCS_ONLY = re.compile(r"^(?:marketing/|forge/|docs/(?!contracts/)|[^/]+\.md$|LICENSE)")
PLUGIN = re.compile(
    r"^(?:examples/plugins/team-performance/|ui/src/lib/tokens\.css$"
    r"|ui/package(?:-lock)?\.json$|\.github/workflows/ci\.yml$)"
)
DESKTOP = re.compile(
    r"^(?:apps/desktop/|ui/public/(?:file-preview\.html|room-recap-worklet\.js)$|\.github/workflows/macos\.yml$)"
)
DB_UI = re.compile(
    r"^ui/(?:src/modules/database/|src/lib/database/|src/lib/stores/database/"
    r"|e2e/(?:desktop-)?db-|e2e/gate-specs\.ts$)"
)

KEYS = ("rust", "code", "plugin", "daemon", "desktop", "db_ui")


def route(paths: list[str]) -> dict[str, bool]:
    paths = [p.strip() for p in paths if p.strip()]
    if not paths:
        # An empty diff (e.g. a revert of a revert) still deserves a gate.
        return {k: True for k in KEYS}
    return {
        "rust": any(not NOT_RUST.match(p) for p in paths),
        "code": any(not DOCS_ONLY.match(p) for p in paths),
        "plugin": any(PLUGIN.match(p) for p in paths),
        "daemon": any(not p.startswith("apps/desktop/") for p in paths),
        "desktop": any(DESKTOP.match(p) for p in paths),
        "db_ui": any(DB_UI.match(p) for p in paths),
    }


def main(argv: list[str]) -> int:
    result = {k: True for k in KEYS} if "--all" in argv else route(sys.stdin.read().splitlines())
    for k in KEYS:
        print(f"{k}={'true' if result[k] else 'false'}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
