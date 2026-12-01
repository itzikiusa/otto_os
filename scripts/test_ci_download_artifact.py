import hashlib
import importlib.util
import os
import stat
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock


SCRIPT_PATH = Path(__file__).with_name("ci-download-artifact.py")
SPEC = importlib.util.spec_from_file_location("ci_download_artifact", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


def _make_zip(path: Path, files: dict[str, tuple[bytes, int]]) -> str:
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for name, (data, mode) in files.items():
            info = zipfile.ZipInfo(name)
            info.external_attr = (mode & 0xFFFF) << 16
            zf.writestr(info, data)
    return "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()


class TestCiDownloadArtifact(unittest.TestCase):
    def test_select_artifacts_exact_and_pattern_keeps_newest(self) -> None:
        items = [
            {"id": 1, "name": "nextest-a"},
            {"id": 5, "name": "nextest-a"},
            {"id": 2, "name": "e2e-gate-json-2"},
            {"id": 3, "name": "e2e-gate-json-1"},
        ]
        exact = MOD.select_artifacts(items, name="nextest-a", pattern=None)
        self.assertEqual([a["id"] for a in exact], [5])
        pat = MOD.select_artifacts(items, name=None, pattern="e2e-gate-json-*")
        self.assertEqual([a["name"] for a in pat], ["e2e-gate-json-1", "e2e-gate-json-2"])

    def test_extract_zip_preserves_exec_bit_and_blocks_traversal(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            good_zip = root / "good.zip"
            digest = _make_zip(
                good_zip,
                {
                    "bin/tool": (b"#!/bin/sh\necho hi\n", stat.S_IFREG | 0o755),
                    "data.txt": (b"hello", stat.S_IFREG | 0o644),
                },
            )
            MOD.verify_digest(good_zip, digest)
            out = root / "out"
            MOD.extract_zip_safe(good_zip, out)
            tool = out / "bin" / "tool"
            self.assertEqual(tool.read_bytes(), b"#!/bin/sh\necho hi\n")
            self.assertEqual(stat.S_IMODE(tool.stat().st_mode) & 0o111, 0o111)
            self.assertEqual((out / "data.txt").read_bytes(), b"hello")

            bad_zip = root / "bad.zip"
            _make_zip(bad_zip, {"../escape.txt": (b"nope", stat.S_IFREG | 0o644)})
            with self.assertRaises(RuntimeError):
                MOD.extract_zip_safe(bad_zip, root / "out2")

    def test_retries_on_stall_and_digest_mismatch(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            good_zip = root / "src.zip"
            good_digest = _make_zip(
                good_zip,
                {"archive.tar.zst": (b"payload", stat.S_IFREG | 0o644)},
            )
            good_bytes = good_zip.read_bytes()

            calls = {"n": 0}

            def fake_curl(url, out_path, **kwargs):
                calls["n"] += 1
                if calls["n"] == 1:
                    raise RuntimeError("curl exited 28: Operation timed out")
                if calls["n"] == 2:
                    out_path.write_bytes(b"corrupt")
                    return
                out_path.write_bytes(good_bytes)

            artifact = {
                "name": "nextest-crates-heavy",
                "archive_download_url": "https://api.github.com/repos/o/r/actions/artifacts/1/zip",
                "digest": good_digest,
            }
            dest = root / "dest"
            with (
                mock.patch.object(MOD, "resolve_download_url", return_value="https://blob.invalid/a.zip"),
                mock.patch.object(MOD, "curl_download", side_effect=fake_curl),
                mock.patch.object(MOD.time, "sleep", return_value=None),
            ):
                MOD.download_single_artifact(
                    artifact,
                    dest,
                    "tok",
                    attempts=4,
                    connect_timeout=5,
                    speed_time=5,
                    speed_limit=1024,
                    max_time=10,
                    backoff_base=0.0,
                )
            self.assertEqual(calls["n"], 3)
            self.assertEqual((dest / "archive.tar.zst").read_bytes(), b"payload")


if __name__ == "__main__":
    unittest.main()
