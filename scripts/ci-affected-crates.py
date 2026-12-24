#!/usr/bin/env python3
"""Compute the affected Rust workspace crates (reverse-dependency closure) for CI.

Mirrors `scripts/check.sh`'s exact crate-scoping rules so PRs that edit 1–3
crates lint, build, and test ONLY the changed crates and every workspace crate
that depends on them, while pushes to `main` (and any PR touching root build
files, `vendor/`, `.config/nextest.toml`, or `.github/workflows/ci.yml`) pass
`--all` and test the full workspace.

Reads changed repo-relative paths on stdin (or `--all`) and prints
`$GITHUB_OUTPUT`-compatible `key=value` lines:
  rust_all=true|false
  rust_packages=<space-separated package names, or empty when rust_all=true>
  rust_cargo_args=<--workspace OR -p a -p b ...>
  rust_has_clickhouse=true|false
  rust_has_otto_pty=true|false
  rust_has_otto_server=true|false
"""

from __future__ import annotations

import hashlib
import os
import sys
import tomllib
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent

# Root build / CI / shared files that invalidate the full workspace.
FULL_WORKSPACE_PREFIXES = (
    "Cargo.toml",
    "Cargo.lock",
    ".cargo/",
    ".config/",
    "rust-toolchain",
    "vendor/",
    ".github/workflows/ci.yml",
    "scripts/check-nextest-filters.py",
    "scripts/macos-ci-crates.py",
)

# Non-crate inputs read or mirrored by specific Rust crates' tests.
GUARD_INPUTS: dict[str, tuple[str, ...]] = {
    "docs/contracts/": ("otto-server", "otto-mcp"),
    "ui/src/plugins/": ("otto-mcp", "otto-telemetry"),
    "ui/src/lib/sidebar.ts": ("otto-mcp",),
    "ui/src/lib/sidePane.ts": ("otto-mcp",),
    "ui/src/lib/uiCommands": ("otto-mcp",),
    "ui/src/lib/api/scriptCryptoVectors.json": ("otto-apiclient",),
    "ui/src/modules/api/saved/scriptExamples.ts": ("otto-apiclient",),
    "examples/ide-plugins/": ("otto-ide",),
    "dev/jenkins-sandbox/": ("otto-jenkins",),
}

# Paths outside `crates/` that do NOT affect any Rust crate (matches ci-route.py).
NON_RUST_PREFIXES = (
    "ui/",
    "examples/",
    "marketing/",
    "apps/desktop/",
    "dev/",
    "packaging/",
    "forge/",
    "docs/",
    ".github/",
    "scripts/",
)

CLICKHOUSE_CRATES = frozenset({"otto-usage", "otto-server"})
SERVER_CRATES = frozenset({"otto-server", "ottod"})
# Disjoint buckets for non-server workspace crates so 100% cold CI splits
# compilation across 4 parallel builders and isolates the 6 heaviest crates
# (mongodb/sqlparser/klickhouse in `data`; boa_engine/tonic/rdkafka/ide in
# `dev`) from the ~43 lightweight crates (`core` + `agents`). Any newly added
# workspace crate automatically lands in `core` so nothing is ever skipped.
CRATES_DATA = frozenset({"otto-dbviewer", "otto-connections", "otto-usage"})
CRATES_DEV = frozenset({"otto-ide", "otto-apiclient", "otto-brokers"})
CRATES_AGENTS = frozenset({
    "otto-sessions",
    "otto-agent-run",
    "otto-agent-protocol",
    "otto-orchestrator",
    "otto-git",
    "otto-issues",
    "otto-channels",
    "otto-mcp",
    "otto-review",
})
CRATES_PRODUCT = frozenset({
    "otto-product",
    "otto-design",
    "otto-design-assist",
    "otto-canvas",
    "otto-media",
    "otto-vault",
    "otto-workflows",
    "otto-rooms",
    "otto-assistant",
    "otto-automation",
})


def _collect_dep_names(table: dict[str, Any], known: set[str]) -> set[str]:
    out: set[str] = set()
    for key, spec in table.items():
        pkg = spec.get("package", key) if isinstance(spec, dict) else key
        if pkg in known:
            out.add(pkg)
    return out


def load_workspace_graph(root: Path = ROOT) -> tuple[dict[str, str], dict[str, set[str]]]:
    """Return `(pkg_name -> rel_dir_with_slash, pkg_name -> direct_reverse_dependents)`.

    Pure-Python `tomllib` implementation: needs only root `Cargo.toml` and
    `crates/*/Cargo.toml` (no `src/` checkout, no `cargo` binary, <5 ms).
    """
    ws = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    members = ws.get("workspace", {}).get("members", [])
    manifests: dict[str, dict[str, Any]] = {}
    dirs: dict[str, str] = {}
    for rel in members:
        mpath = root / rel / "Cargo.toml"
        if not mpath.is_file():
            continue
        data = tomllib.loads(mpath.read_text(encoding="utf-8"))
        name = data.get("package", {}).get("name")
        if not name:
            continue
        manifests[name] = data
        dirs[name] = rel.strip("/") + "/"

    known = set(dirs)
    rdeps: dict[str, set[str]] = {n: set() for n in dirs}
    for name, data in manifests.items():
        deps: set[str] = set()
        for sec in ("dependencies", "dev-dependencies", "build-dependencies"):
            if isinstance(data.get(sec), dict):
                deps |= _collect_dep_names(data[sec], known)
        for target_cfg in (data.get("target") or {}).values():
            if not isinstance(target_cfg, dict):
                continue
            for sec in ("dependencies", "dev-dependencies", "build-dependencies"):
                if isinstance(target_cfg.get(sec), dict):
                    deps |= _collect_dep_names(target_cfg[sec], known)
        deps.discard(name)
        for dep in deps:
            rdeps[dep].add(name)
    return dirs, rdeps


def _bucket_outputs(crates_pkgs: list[str]) -> dict[str, Any]:
    data = [p for p in crates_pkgs if p in CRATES_DATA]
    dev = [p for p in crates_pkgs if p in CRATES_DEV]
    agents = [p for p in crates_pkgs if p in CRATES_AGENTS]
    product = [p for p in crates_pkgs if p in CRATES_PRODUCT]
    assigned = CRATES_DATA | CRATES_DEV | CRATES_AGENTS | CRATES_PRODUCT
    core = [p for p in crates_pkgs if p not in assigned]
    fast = core + agents + product
    heavy = data + dev
    return {
        "rust_crates_core_packages": core,
        "rust_crates_core_args": " ".join(f"-p {p}" for p in core),
        "rust_has_crates_core": bool(core),
        "rust_crates_agents_packages": agents,
        "rust_crates_agents_args": " ".join(f"-p {p}" for p in agents),
        "rust_has_crates_agents": bool(agents),
        "rust_crates_product_packages": product,
        "rust_crates_product_args": " ".join(f"-p {p}" for p in product),
        "rust_has_crates_product": bool(product),
        "rust_crates_data_packages": data,
        "rust_crates_data_args": " ".join(f"-p {p}" for p in data),
        "rust_has_crates_data": bool(data),
        "rust_crates_dev_packages": dev,
        "rust_crates_dev_args": " ".join(f"-p {p}" for p in dev),
        "rust_has_crates_dev": bool(dev),
        "rust_crates_fast_packages": fast,
        "rust_crates_fast_args": " ".join(f"-p {p}" for p in fast),
        "rust_has_crates_fast": bool(fast),
        "rust_crates_heavy_packages": heavy,
        "rust_crates_heavy_args": " ".join(f"-p {p}" for p in heavy),
        "rust_has_crates_heavy": bool(heavy),
    }


def _split_outputs(
    rust_all: bool,
    pkgs_sorted: list[str],
    all_crate_names: list[str],
) -> dict[str, Any]:
    if rust_all:
        crates_pkgs = [p for p in all_crate_names if p not in SERVER_CRATES]
        server_pkgs = [p for p in all_crate_names if p in SERVER_CRATES]
        out = {
            "rust_all": True,
            "rust_packages": [],
            "rust_cargo_args": "--workspace",
            "rust_crates_packages": crates_pkgs,
            "rust_crates_args": "--workspace --exclude otto-server --exclude ottod",
            "rust_has_crates": True,
            "rust_server_packages": server_pkgs,
            "rust_server_args": " ".join(f"-p {p}" for p in server_pkgs) or "-p otto-server -p ottod",
            "rust_has_server_tests": True,
            "rust_has_clickhouse": True,
            "rust_has_usage_ch": True,
            "rust_has_server_ch": True,
            "rust_has_otto_pty": True,
            "rust_has_otto_server": True,
        }
        out.update(_bucket_outputs(crates_pkgs))
        return out
    crates_pkgs = [p for p in pkgs_sorted if p not in SERVER_CRATES]
    server_pkgs = [p for p in pkgs_sorted if p in SERVER_CRATES]
    closure = set(pkgs_sorted)
    out = {
        "rust_all": False,
        "rust_packages": pkgs_sorted,
        "rust_cargo_args": " ".join(f"-p {p}" for p in pkgs_sorted),
        "rust_crates_packages": crates_pkgs,
        "rust_crates_args": " ".join(f"-p {p}" for p in crates_pkgs),
        "rust_has_crates": bool(crates_pkgs),
        "rust_server_packages": server_pkgs,
        "rust_server_args": " ".join(f"-p {p}" for p in server_pkgs),
        "rust_has_server_tests": bool(server_pkgs),
        "rust_has_clickhouse": bool(closure & CLICKHOUSE_CRATES),
        "rust_has_usage_ch": "otto-usage" in closure,
        "rust_has_server_ch": "otto-server" in closure,
        "rust_has_otto_pty": "otto-pty" in closure,
        "rust_has_otto_server": "otto-server" in closure,
    }
    out.update(_bucket_outputs(crates_pkgs))
    return out


def compute_scope(
    changed_paths: list[str],
    dirs: dict[str, str],
    rdeps: dict[str, set[str]],
    force_all: bool = False,
) -> dict[str, Any]:
    all_names = sorted(dirs)
    paths = [p.strip() for p in changed_paths if p.strip()]
    if force_all or not paths or any(p.startswith(FULL_WORKSPACE_PREFIXES) for p in paths):
        return _split_outputs(True, [], all_names)

    seeds: set[str] = set()
    for p in paths:
        # Check explicit guard inputs first (including specific ui/ and docs/ paths).
        matched_guard = False
        for pre, crates in GUARD_INPUTS.items():
            if p.startswith(pre):
                seeds.update(c for c in crates if c in dirs)
                matched_guard = True
        if matched_guard:
            continue

        matched_crate = False
        for name, rel_dir in dirs.items():
            if p.startswith(rel_dir):
                seeds.add(name)
                matched_crate = True
                break
        if matched_crate:
            continue

        # Known non-Rust paths (markdown at root, ui/, docs/, etc.)
        if p.startswith(NON_RUST_PREFIXES) or ("/" not in p and p.endswith(".md")) or p == "LICENSE":
            continue

        # Unknown path outside known non-Rust prefixes: fail open to full workspace.
        return _split_outputs(True, [], all_names)

    if not seeds:
        return _split_outputs(True, [], all_names)

    closure: set[str] = set(seeds)
    todo = sorted(seeds)
    while todo:
        cur = todo.pop()
        for rev in rdeps.get(cur, ()):
            if rev not in closure:
                closure.add(rev)
                todo.append(rev)

    # If the closure already covers almost the whole workspace (>= 80%), just use --workspace.
    if len(closure) >= max(1, int(len(dirs) * 0.8)):
        return _split_outputs(True, [], all_names)

    return _split_outputs(False, sorted(closure), all_names)


def main(argv: list[str]) -> int:
    force_all = "--all" in argv
    paths = [] if force_all else sys.stdin.read().splitlines()
    dirs, rdeps = load_workspace_graph()
    scope = compute_scope(paths, dirs, rdeps, force_all=force_all)

    print(f"rust_all={'true' if scope['rust_all'] else 'false'}")
    print(f"rust_packages={' '.join(scope['rust_packages'])}")
    print(f"rust_cargo_args={scope['rust_cargo_args']}")
    print(f"rust_crates_packages={' '.join(scope['rust_crates_packages'])}")
    print(f"rust_crates_args={scope['rust_crates_args']}")
    print(f"rust_has_crates={'true' if scope['rust_has_crates'] else 'false'}")
    for b in ("core", "agents", "product", "data", "dev", "fast", "heavy"):
        pkgs_str = " ".join(scope[f"rust_crates_{b}_packages"])
        pkgs_hash = hashlib.sha256(pkgs_str.encode("utf-8")).hexdigest()[:8]
        print(f"rust_crates_{b}_packages={pkgs_str}")
        print(f"rust_crates_{b}_args={scope[f'rust_crates_{b}_args']}")
        print(f"rust_crates_{b}_hash={pkgs_hash}")
        print(f"rust_has_crates_{b}={'true' if scope[f'rust_has_crates_{b}'] else 'false'}")
    print(f"rust_server_packages={' '.join(scope['rust_server_packages'])}")
    print(f"rust_server_args={scope['rust_server_args']}")
    print(f"rust_has_server_tests={'true' if scope['rust_has_server_tests'] else 'false'}")
    print(f"rust_has_clickhouse={'true' if scope['rust_has_clickhouse'] else 'false'}")
    print(f"rust_has_usage_ch={'true' if scope['rust_has_usage_ch'] else 'false'}")
    print(f"rust_has_server_ch={'true' if scope['rust_has_server_ch'] else 'false'}")
    print(f"rust_has_otto_pty={'true' if scope['rust_has_otto_pty'] else 'false'}")
    print(f"rust_has_otto_server={'true' if scope['rust_has_otto_server'] else 'false'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
