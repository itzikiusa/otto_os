"""db-drivers.yml must start on every change that can break the live driver suites (C-726).

The suites in crates/otto-dbviewer/tests/*_e2e.rs build otto-dbviewer and every
local crate it resolves to through Cargo.lock: workspace crates and the vendored
drivers under vendor/ (sqlx-mysql, mongodb, klickhouse are reached through a
registry crate, so only the lockfile shows them). A pull request touching one of
those directories, Cargo.lock or the root Cargo.toml must run the workflow, and
the prebuilt test archive's cache key must hash the same directories so a cache
hit never runs stale binaries. Reads Cargo.lock, so it needs no cargo or network.
"""

import re
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "db-drivers.yml"


def driver_dirs(root: Path = ROOT, crate: str = "otto-dbviewer") -> set[str]:
    """Repo-relative directories of the local crates `crate` resolves to."""
    dirs = {}
    for manifest in [*root.glob("crates/*/Cargo.toml"), *root.glob("vendor/*/Cargo.toml")]:
        dirs[tomllib.loads(manifest.read_text())["package"]["name"]] = manifest.parent.relative_to(root).as_posix()
    packages = tomllib.loads((root / "Cargo.lock").read_text())["package"]
    by_name: dict[str, list[dict]] = {}
    for p in packages:
        by_name.setdefault(p["name"], []).append(p)

    def resolve(dep: str) -> dict:
        name, *rest = dep.split()
        cands = by_name[name]
        return next(p for p in cands if not rest or p["version"] == rest[0]) if rest else cands[0]

    seen, todo, out = set(), [by_name[crate][0]], set()
    while todo:
        p = todo.pop()
        if (p["name"], p["version"]) in seen:
            continue
        seen.add((p["name"], p["version"]))
        if "source" not in p:
            out.add(dirs[p["name"]])
        todo += [resolve(d) for d in p.get("dependencies", [])]
    return out


def trigger_paths(text: str, event: str) -> set[str]:
    on = text[text.index("\non:") : text.index("\npermissions:")]
    section = on[on.index("pull_request:") : on.index("push:")] if event == "pull_request" else on[on.index("push:") :]
    return set(re.findall(r"- '([^']+)'", section))


def check(text: str, dirs: set[str]) -> list[str]:
    errors = []
    want = {f"{d}/**" for d in dirs} | {"Cargo.lock", "Cargo.toml"}
    for event in ("pull_request", "push"):
        if missing := sorted(want - trigger_paths(text, event)):
            errors.append(f"db-drivers.yml {event} paths miss: {', '.join(missing)}")
    keys = [line for line in text.splitlines() if "dbviewer-pr-v1-${{" in line]
    if not keys:
        errors.append("db-drivers.yml has no dbviewer archive cache key")
    for key in keys:
        hashed = set(re.findall(r"'([^']+)'", key.rsplit("hashFiles(", 1)[1]))
        if missing := sorted({f"{d}/**" for d in dirs} - hashed):
            errors.append(f"db-drivers.yml archive cache key does not hash: {', '.join(missing)}")
    return errors


class DbDriversPathsTest(unittest.TestCase):
    def test_repo_workflow_covers_the_driver_closure(self):
        dirs = driver_dirs()
        # The dbx-pass2 #205 regression guard: vendored drivers and the SSH tunnel.
        self.assertTrue({"vendor/sqlx-mysql", "vendor/klickhouse", "crates/otto-ssh"} <= dirs, dirs)
        self.assertEqual(check(WORKFLOW.read_text(), dirs), [])

    def test_a_missing_path_fails(self):
        text = WORKFLOW.read_text()
        errs = check(text.replace("      - 'vendor/klickhouse/**'\n", "", 1), driver_dirs())
        self.assertTrue(any("pull_request paths miss: vendor/klickhouse/**" in e for e in errs), errs)
        self.assertFalse(any("push paths" in e for e in errs), errs)

    def test_a_cache_key_without_a_crate_fails(self):
        text = WORKFLOW.read_text().replace(", 'crates/otto-ssh/**'", "")
        errs = check(text, driver_dirs())
        self.assertTrue(any("does not hash: crates/otto-ssh/**" in e for e in errs), errs)


if __name__ == "__main__":
    unittest.main()
