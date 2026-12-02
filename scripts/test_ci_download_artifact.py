import hashlib
import importlib.util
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

    def test_compute_ranges_covers_file_contiguously(self) -> None:
        total = 100 * 1024 * 1024 + 13
        ranges = MOD.compute_ranges(total, 16)
        self.assertEqual(len(ranges), 16)
        self.assertEqual(ranges[0][0], 0)
        self.assertEqual(ranges[-1][1], total - 1)
        for (_, prev_end), (next_start, _) in zip(ranges, ranges[1:]):
            self.assertEqual(next_start, prev_end + 1)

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
                mock.patch.object(MOD, "probe_blob", return_value=(len(good_bytes), True)),
                mock.patch.object(MOD, "curl_download", side_effect=fake_curl),
                mock.patch.object(MOD.time, "sleep", return_value=None),
            ):
                MOD.download_single_artifact(
                    artifact,
                    dest,
                    "tok",
                    attempts=4,
                    workers=16,
                    connect_timeout=5,
                    speed_time=5,
                    speed_limit=1024,
                    max_time=10,
                    backoff_base=0.0,
                )
            self.assertEqual(calls["n"], 3)
            self.assertEqual((dest / "archive.tar.zst").read_bytes(), b"payload")

    def test_parallel_range_download_reassembles_and_retries_single_chunk(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src_zip = root / "big.zip"
            payload = (b"0123456789abcdef" * 512)  # 8 KiB
            digest = _make_zip(src_zip, {"bin.dat": (payload, stat.S_IFREG | 0o644)})
            raw = src_zip.read_bytes()
            failed_once = {"done": False}

            def fake_curl(url, out_path, byte_range=None, **kwargs):
                assert byte_range is not None
                start, end = byte_range
                if start == 0 and not failed_once["done"]:
                    failed_once["done"] = True
                    raise RuntimeError("transient chunk timeout")
                out_path.write_bytes(raw[start : end + 1])

            artifact = {
                "name": "nextest-crates-core",
                "archive_download_url": "https://api.github.com/repos/o/r/actions/artifacts/2/zip",
                "digest": digest,
            }
            dest = root / "out"
            with (
                mock.patch.object(MOD, "PARALLEL_THRESHOLD_BYTES", 1),
                mock.patch.object(MOD, "MIN_CHUNK_BYTES", 64),
                mock.patch.object(MOD, "resolve_download_url", return_value="https://blob.invalid/b.zip"),
                mock.patch.object(MOD, "probe_blob", return_value=(len(raw), True)),
                mock.patch.object(MOD, "curl_download", side_effect=fake_curl),
                mock.patch.object(MOD.time, "sleep", return_value=None),
            ):
                MOD.download_single_artifact(
                    artifact,
                    dest,
                    "tok",
                    attempts=2,
                    workers=4,
                    connect_timeout=5,
                    speed_time=5,
                    speed_limit=1024,
                    max_time=10,
                    backoff_base=0.0,
                )
            self.assertTrue(failed_once["done"])
            self.assertEqual((dest / "bin.dat").read_bytes(), payload)

    def test_pattern_downloads_artifacts_in_parallel(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            artifacts = [
                {"id": i, "name": f"e2e-gate-json-{i}", "archive_download_url": f"https://api.invalid/{i}"}
                for i in range(1, 5)
            ]
            seen: list[tuple[str, Path]] = []

            def fake_dl(artifact, dest, token, **kwargs):
                dest.mkdir(parents=True, exist_ok=True)
                (dest / "ok.json").write_text(artifact["name"])
                seen.append((artifact["name"], dest))

            with (
                mock.patch.dict(MOD.os.environ, {"GITHUB_TOKEN": "tok", "GITHUB_REPOSITORY": "o/r", "GITHUB_RUN_ID": "1"}),
                mock.patch.object(MOD, "list_run_artifacts", return_value=artifacts),
                mock.patch.object(MOD, "download_single_artifact", side_effect=fake_dl),
            ):
                rc = MOD.main(["--pattern", "e2e-gate-json-*", "--path", str(root / "out")])
            self.assertEqual(rc, 0)
            self.assertEqual(sorted(n for n, _ in seen), [f"e2e-gate-json-{i}" for i in range(1, 5)])
            for i in range(1, 5):
                self.assertEqual((root / "out" / f"e2e-gate-json-{i}" / "ok.json").read_text(), f"e2e-gate-json-{i}")


if __name__ == "__main__":
    unittest.main()
