#!/usr/bin/env python3
"""Unit tests for scripts/ci-prune-caches.py and scripts/ci-affected-crates.py."""

from __future__ import annotations

import importlib.util
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent


def _load(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / filename)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


prune = _load("ci_prune_caches", "ci-prune-caches.py")
affected = _load("ci_affected_crates", "ci-affected-crates.py")


class PruneCachesTests(unittest.TestCase):
    def test_keeps_newest_and_prunes_older_with_same_prefix(self) -> None:
        caches = [
            {"id": 1, "key": "cargo-Linux-build-v2-aaa", "created_at": "2026-11-28T00:00:00Z", "ref": "refs/heads/main"},
            {"id": 2, "key": "cargo-Linux-build-v2-bbb", "created_at": "2026-11-30T00:00:00Z", "ref": "refs/heads/main"},
            {"id": 3, "key": "cargo-Linux-build-v2-ccc", "created_at": "2026-11-29T00:00:00Z", "ref": "refs/heads/main"},
            {"id": 4, "key": "cargo-Linux-lint-v2-zzz", "created_at": "2026-11-27T00:00:00Z", "ref": "refs/heads/main"},
        ]
        victims = prune.select_to_delete(caches, prefix="cargo-Linux-build-v2-", keep=1)
        self.assertEqual([v["id"] for v in victims], [3, 1])

    def test_keep_key_always_preserved(self) -> None:
        caches = [
            {"id": 1, "key": "k-old", "created_at": "2026-11-28T00:00:00Z"},
            {"id": 2, "key": "k-new", "created_at": "2026-11-30T00:00:00Z"},
        ]
        victims = prune.select_to_delete(caches, prefix="k-", keep=1, keep_key="k-old")
        self.assertEqual([v["id"] for v in victims], [2])


class AffectedCratesTests(unittest.TestCase):
    def setUp(self) -> None:
        self.dirs = {
            "otto-core": "crates/otto-core/",
            "otto-pty": "crates/otto-pty/",
            "otto-git": "crates/otto-git/",
            "otto-usage": "crates/otto-usage/",
            "otto-mcp": "crates/otto-mcp/",
            "otto-server": "crates/otto-server/",
            "ottod": "crates/ottod/",
            "otto-vault": "crates/otto-vault/",
            "otto-ide": "crates/otto-ide/",
            "otto-jenkins": "crates/otto-jenkins/",
        }
        self.rdeps = {
            "otto-core": {"otto-git", "otto-usage", "otto-mcp", "otto-server", "ottod", "otto-vault", "otto-ide", "otto-jenkins"},
            "otto-pty": {"otto-server", "ottod"},
            "otto-git": {"otto-server"},
            "otto-usage": {"otto-server", "ottod"},
            "otto-mcp": {"otto-server", "ottod"},
            "otto-server": {"ottod"},
            "ottod": set(),
            "otto-vault": {"otto-server"},
            "otto-ide": {"otto-server"},
            "otto-jenkins": {"otto-server", "ottod"},
        }

    def test_single_leaf_crate_scopes_to_closure(self) -> None:
        s = affected.compute_scope(["crates/otto-git/src/http.rs"], self.dirs, self.rdeps)
        self.assertFalse(s["rust_all"])
        self.assertEqual(s["rust_packages"], ["otto-git", "otto-server", "ottod"])
        self.assertEqual(s["rust_cargo_args"], "-p otto-git -p otto-server -p ottod")
        self.assertEqual(s["rust_crates_args"], "-p otto-git")
        self.assertTrue(s["rust_has_crates"])
        self.assertEqual(s["rust_server_args"], "-p otto-server -p ottod")
        self.assertTrue(s["rust_has_server_tests"])
        self.assertTrue(s["rust_has_clickhouse"])
        self.assertFalse(s["rust_has_usage_ch"])
        self.assertTrue(s["rust_has_server_ch"])
        self.assertFalse(s["rust_has_otto_pty"])
        self.assertTrue(s["rust_has_otto_server"])

    def test_server_only_change_skips_crates_builder(self) -> None:
        s = affected.compute_scope(["crates/otto-server/src/lib.rs"], self.dirs, self.rdeps)
        self.assertFalse(s["rust_all"])
        self.assertFalse(s["rust_has_crates"])
        self.assertEqual(s["rust_crates_args"], "")
        self.assertTrue(s["rust_has_server_tests"])
        self.assertEqual(s["rust_server_args"], "-p otto-server -p ottod")

    def test_core_crate_falls_back_to_all(self) -> None:
        s = affected.compute_scope(["crates/otto-core/src/lib.rs"], self.dirs, self.rdeps)
        self.assertTrue(s["rust_all"])
        self.assertEqual(s["rust_cargo_args"], "--workspace")

    def test_root_cargo_toml_forces_all(self) -> None:
        s = affected.compute_scope(["Cargo.toml"], self.dirs, self.rdeps)
        self.assertTrue(s["rust_all"])

    def test_guard_input_sidebar_selects_mcp_closure(self) -> None:
        s = affected.compute_scope(["ui/src/lib/sidebar.ts"], self.dirs, self.rdeps)
        self.assertFalse(s["rust_all"])
        self.assertEqual(s["rust_packages"], ["otto-mcp", "otto-server", "ottod"])

    def test_builtin_projection_selects_both_consumers(self) -> None:
        dirs = {**self.dirs, "otto-telemetry": "crates/otto-telemetry/"}
        s = affected.compute_scope(["ui/src/plugins/builtins.ts"], dirs, self.rdeps)
        self.assertFalse(s["rust_all"])
        self.assertEqual(s["rust_packages"], ["otto-mcp", "otto-server", "otto-telemetry", "ottod"])

    def test_all_buckets_partition_workspace_disjointly(self) -> None:
        dirs, rdeps = affected.load_workspace_graph()
        s = affected.compute_scope([], dirs, rdeps, force_all=True)
        buckets = [
            set(s["rust_crates_core_packages"]),
            set(s["rust_crates_agents_packages"]),
            set(s["rust_crates_product_packages"]),
            set(s["rust_crates_data_packages"]),
            set(s["rust_crates_dev_packages"]),
        ]
        # Disjoint and exact cover of every non-server workspace crate.
        self.assertEqual(sum(len(b) for b in buckets), len(s["rust_crates_packages"]))
        self.assertEqual(set().union(*buckets), set(s["rust_crates_packages"]))
        # Heavy crates never leak into fast buckets.
        self.assertNotIn("otto-dbviewer", s["rust_crates_fast_packages"])
        self.assertNotIn("otto-brokers", s["rust_crates_fast_packages"])
        self.assertNotIn("otto-apiclient", s["rust_crates_fast_packages"])
        self.assertIn("otto-dbviewer", s["rust_crates_data_packages"])
        self.assertIn("otto-brokers", s["rust_crates_dev_packages"])
        self.assertIn("otto-ide", s["rust_crates_dev_packages"])


if __name__ == "__main__":
    unittest.main()
