#!/usr/bin/env python3
"""Unit tests for scripts/ci-cargo-cache.py."""

from __future__ import annotations

import importlib.util
import json
import os
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

MOD_PATH = Path(__file__).resolve().parent / "ci-cargo-cache.py"
SPEC = importlib.util.spec_from_file_location("ci_cargo_cache", MOD_PATH)
assert SPEC and SPEC.loader
ci_cargo_cache = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ci_cargo_cache)


class CiCargoCacheTests(unittest.TestCase):
    def _init_repo(self, root: Path) -> None:
        subprocess.run(["git", "init", "-q"], cwd=root, check=True)
        (root / "crates" / "foo" / "src").mkdir(parents=True)
        (root / "crates" / "foo" / "migrations").mkdir(parents=True)
        (root / "crates" / "foo" / "src" / "lib.rs").write_text("pub fn x() {}\n")
        (root / "crates" / "foo" / "migrations" / "001.sql").write_text("SELECT 1;\n")
        subprocess.run(["git", "add", "."], cwd=root, check=True)

    def test_cold_restore_stamps_baseline_and_warm_restore_preserves_exact_mtime_ns(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._init_repo(root)

            # Cold cache: no manifest yet -> stamps deterministic baseline mtime_ns.
            self.assertEqual(ci_cargo_cache.cmd_restore(root), 0)
            self.assertTrue((root / "target" / "tmp").is_dir())
            lib_rs = root / "crates" / "foo" / "src" / "lib.rs"
            mig_sql = root / "crates" / "foo" / "migrations" / "001.sql"
            self.assertEqual(lib_rs.stat().st_mtime_ns, ci_cargo_cache.STABLE_MTIME_NS)
            self.assertEqual(mig_sql.stat().st_mtime_ns, ci_cargo_cache.STABLE_MTIME_NS)
            self.assertEqual(mig_sql.parent.stat().st_mtime_ns, ci_cargo_cache.STABLE_MTIME_NS)

            # Give lib.rs a custom mtime_ns (as after an incremental edit) and save manifest.
            custom_ns = 1700000123_456789000
            os.utime(lib_rs, ns=(custom_ns, custom_ns))
            self.assertEqual(ci_cargo_cache.cmd_prepare_save(root), 0)

            # Simulate a fresh checkout stamping everything with future mtime.
            future = time.time() + 10
            os.utime(lib_rs, (future, future))
            os.utime(mig_sql, (future, future))
            os.utime(mig_sql.parent, (future, future))

            self.assertEqual(ci_cargo_cache.cmd_restore(root), 0)
            self.assertEqual(lib_rs.stat().st_mtime_ns, custom_ns)
            self.assertEqual(mig_sql.stat().st_mtime_ns, ci_cargo_cache.STABLE_MTIME_NS)
            self.assertEqual(mig_sql.parent.stat().st_mtime_ns, ci_cargo_cache.STABLE_MTIME_NS)

            # Adding a new migration updates both the file and the watched directory mtime.
            mig2 = root / "crates" / "foo" / "migrations" / "002.sql"
            mig2.write_text("SELECT 2;\n")
            subprocess.run(["git", "add", "."], cwd=root, check=True)
            before = time.time() - 2
            self.assertEqual(ci_cargo_cache.cmd_restore(root), 0)
            self.assertEqual(lib_rs.stat().st_mtime_ns, custom_ns)
            self.assertGreaterEqual(mig2.stat().st_mtime, before)
            self.assertGreaterEqual(mig2.parent.stat().st_mtime, before)

    def test_v1_manifest_backwards_compatibility(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._init_repo(root)
            cur_files, cur_dirs = ci_cargo_cache.snapshot(root)
            manifest = root / ci_cargo_cache.MANIFEST_REL
            manifest.parent.mkdir(parents=True, exist_ok=True)
            manifest.write_text(json.dumps({"version": 1, "files": cur_files, "dirs": cur_dirs}))

            lib_rs = root / "crates" / "foo" / "src" / "lib.rs"
            os.utime(lib_rs, (time.time() + 20, time.time() + 20))
            self.assertEqual(ci_cargo_cache.cmd_restore(root), 0)
            self.assertEqual(lib_rs.stat().st_mtime_ns, ci_cargo_cache.STABLE_MTIME_NS)

    def test_prepare_save_prunes_incremental_and_expired_deps_but_keeps_examples(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._init_repo(root)
            debug = root / "target" / "debug"
            (debug / "incremental" / "foo").mkdir(parents=True)
            (debug / "examples").mkdir(parents=True)
            example_bin = debug / "examples" / "fold_bench"
            example_bin.write_text("bin")
            (debug / "deps").mkdir(parents=True)
            fresh_dep = debug / "deps" / "libfoo-111.rlib"
            fresh_dep.write_text("fresh")
            old_dep = debug / "deps" / "libfoo-000.rlib"
            old_dep.write_text("old")
            expired = time.time() - (8 * 24 * 3600)
            os.utime(old_dep, (expired, expired))

            self.assertEqual(ci_cargo_cache.cmd_prepare_save(root), 0)
            self.assertFalse((debug / "incremental").exists())
            self.assertTrue(example_bin.exists())
            self.assertTrue(fresh_dep.exists())
            self.assertFalse(old_dep.exists())

    def test_prepare_save_prunes_superseded_workspace_hashes_keeping_newest_two(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._init_repo(root)
            deps = root / "target" / "debug" / "deps"
            deps.mkdir(parents=True)
            now = time.time()
            h1 = deps / "libotto_server-0000000000000001.rlib"
            h2 = deps / "libotto_server-0000000000000002.rlib"
            h3 = deps / "libotto_server-0000000000000003.rlib"
            for i, p in enumerate((h1, h2, h3)):
                p.write_text(f"rlib-{i}")
                os.utime(p, (now - 100 + i * 10, now - 100 + i * 10))
            ext = deps / "libtokio-0000000000000001.rlib"
            ext.write_text("ext")

            self.assertEqual(ci_cargo_cache.cmd_prepare_save(root), 0)
            self.assertFalse(h1.exists())
            self.assertTrue(h2.exists())
            self.assertTrue(h3.exists())
            self.assertTrue(ext.exists())

    def test_prepare_save_detects_clean_fingerprints_and_skips_save(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._init_repo(root)
            fp = root / "target" / "debug" / ".fingerprint" / "otto-core-111"
            fp.mkdir(parents=True)
            self.assertEqual(ci_cargo_cache.cmd_prepare_save(root), 0)
            self.assertEqual(ci_cargo_cache.cmd_restore(root), 0)

            gh_out = root / "gh_out.txt"
            old_env = os.environ.get("GITHUB_OUTPUT")
            os.environ["GITHUB_OUTPUT"] = str(gh_out)
            try:
                self.assertEqual(ci_cargo_cache.cmd_prepare_save(root), 0)
                self.assertIn("dirty=false", gh_out.read_text())

                # Now simulate Cargo rebuilding an existing crate hash in-place.
                self.assertEqual(ci_cargo_cache.cmd_restore(root), 0)
                ts = fp / "invoked.timestamp"
                ts.write_text("1")
                future_ns = time.time_ns() + 5_000_000_000
                os.utime(ts, ns=(future_ns, future_ns))
                gh_out.write_text("")
                self.assertEqual(ci_cargo_cache.cmd_prepare_save(root), 0)
                self.assertIn("dirty=true", gh_out.read_text())
            finally:
                if old_env is None:
                    os.environ.pop("GITHUB_OUTPUT", None)
                else:
                    os.environ["GITHUB_OUTPUT"] = old_env

    def test_keep_incremental_prunes_other_crates_and_old_sessions(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._init_repo(root)
            inc = root / "target" / "debug" / "incremental"
            other = inc / "otto_core-aaa" / "s-old-1"
            s_old = inc / "otto_server-bbb" / "s-001-aaa-hash1"
            s_new = inc / "otto_server-bbb" / "s-002-bbb-hash2"
            for d in (other, s_old, s_new):
                d.mkdir(parents=True)
            lock_old = inc / "otto_server-bbb" / "s-001-aaa.lock"
            lock_new = inc / "otto_server-bbb" / "s-002-bbb.lock"
            lock_old.write_text("")
            lock_new.write_text("")
            now = time.time()
            os.utime(s_old, (now - 60, now - 60))
            os.utime(s_new, (now, now))

            self.assertEqual(
                ci_cargo_cache.cmd_prepare_save(root, keep_incremental=("otto_server",)),
                0,
            )
            self.assertFalse((inc / "otto_core-aaa").exists())
            self.assertFalse(s_old.exists())
            self.assertFalse(lock_old.exists())
            self.assertTrue(s_new.exists())
            self.assertTrue(lock_new.exists())

    def test_keep_incremental_keeps_only_newest_hash_dir_and_prunes_rlibs_and_bins(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._init_repo(root)
            inc = root / "target" / "debug" / "incremental"
            old_hash = inc / "otto_server-oldhash" / "s-001"
            new_hash = inc / "otto_server-newhash" / "s-002"
            old_hash.mkdir(parents=True)
            new_hash.mkdir(parents=True)
            now = time.time()
            os.utime(old_hash, (now - 120, now - 120))
            os.utime(old_hash.parent, (now - 120, now - 120))
            os.utime(new_hash, (now, now))
            os.utime(new_hash.parent, (now, now))

            deps = root / "target" / "debug" / "deps"
            deps.mkdir(parents=True)
            srv_rlib = deps / "libotto_server-0000000000000001.rlib"
            srv_bin = deps / "otto_server-0000000000000001"
            media_bin = deps / "otto_media-0000000000000002"
            media_rlib = deps / "libotto_media-0000000000000002.rlib"
            for f in (srv_rlib, srv_bin, media_bin, media_rlib):
                f.write_text("x")

            self.assertEqual(
                ci_cargo_cache.cmd_prepare_save(
                    root,
                    keep_incremental=("otto_server",),
                    drop_rlibs=("otto_server",),
                    keep_bins=frozenset({"otto_server"}),
                ),
                0,
            )
            self.assertFalse(old_hash.parent.exists())
            self.assertTrue(new_hash.exists())
            self.assertFalse(srv_rlib.exists())
            self.assertTrue(srv_bin.exists())
            self.assertFalse(media_bin.exists())
            self.assertTrue(media_rlib.exists())


if __name__ == "__main__":
    unittest.main()
