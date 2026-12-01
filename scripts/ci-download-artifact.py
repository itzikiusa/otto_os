#!/usr/bin/env python3
"""Download GitHub Actions workflow artifacts with stall detection and retries.

Why not `actions/download-artifact@v8`?
Its Node HTTP client can hang indefinitely on a stalled Azure Blob Storage TCP
stream (observed: 5m45s+ stuck on a 200 MB archive that normally finishes in
3s, with zero stall detection or retry).

This script resolves the signed Azure Blob URL via the GitHub REST API,
downloads the zip using `curl --speed-time 15 --speed-limit 65536 --max-time 75`
(immediately aborting and retrying stalled transfers with a fresh signed URL),
verifies the GitHub API sha256 digest when present, and extracts safely while
preserving Unix file modes.
"""

from __future__ import annotations

import argparse
import fnmatch
import hashlib
import json
import os
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from pathlib import Path
from typing import Any


API_BASE = "https://api.github.com"


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):  # type: ignore[override]
        return None


def _api_headers(token: str) -> dict[str, str]:
    return {
        "Authorization": f"Bearer {token}",
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "otto-ci-download-artifact",
    }


def list_run_artifacts(
    repo: str,
    run_id: str,
    token: str,
    timeout: float = 20.0,
) -> list[dict[str, Any]]:
    artifacts: list[dict[str, Any]] = []
    page = 1
    while True:
        url = (
            f"{API_BASE}/repos/{repo}/actions/runs/{run_id}/artifacts"
            f"?per_page=100&page={page}"
        )
        req = urllib.request.Request(url, headers=_api_headers(token))
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            payload = json.loads(resp.read().decode("utf-8"))
        batch = payload.get("artifacts") or []
        artifacts.extend(a for a in batch if not a.get("expired"))
        if len(batch) < 100:
            break
        page += 1
    return artifacts


def resolve_download_url(
    archive_download_url: str,
    token: str,
    timeout: float = 20.0,
) -> str:
    opener = urllib.request.build_opener(_NoRedirect())
    req = urllib.request.Request(archive_download_url, headers=_api_headers(token))
    try:
        with opener.open(req, timeout=timeout) as resp:
            loc = resp.headers.get("Location")
            if loc:
                return loc
            raise RuntimeError(
                f"Expected redirect for {archive_download_url}, got HTTP {resp.status}"
            )
    except urllib.error.HTTPError as err:
        if err.code in (301, 302, 303, 307, 308):
            loc = err.headers.get("Location")
            if loc:
                return loc
        raise


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def verify_digest(zip_path: Path, expected_digest: str | None) -> None:
    if not expected_digest:
        return
    if not expected_digest.startswith("sha256:"):
        return
    expected = expected_digest.split(":", 1)[1].strip().lower()
    if not expected:
        return
    actual = sha256_file(zip_path)
    if actual != expected:
        raise RuntimeError(
            f"SHA-256 mismatch for {zip_path.name}: expected {expected}, got {actual}"
        )


def extract_zip_safe(zip_path: Path, dest_dir: Path) -> None:
    dest_dir.mkdir(parents=True, exist_ok=True)
    dest_resolved = dest_dir.resolve()
    with zipfile.ZipFile(zip_path, "r") as zf:
        for info in zf.infolist():
            member = Path(info.filename)
            if member.is_absolute() or ".." in member.parts:
                raise RuntimeError(f"Refusing unsafe zip member path: {info.filename}")
            target = (dest_resolved / member).resolve()
            if target != dest_resolved and dest_resolved not in target.parents:
                raise RuntimeError(f"Zip member escapes target dir: {info.filename}")
            mode = info.external_attr >> 16
            if info.is_dir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            if stat.S_ISLNK(mode):
                raise RuntimeError(f"Refusing symlink in artifact zip: {info.filename}")
            target.parent.mkdir(parents=True, exist_ok=True)
            with zf.open(info, "r") as src, target.open("wb") as dst:
                while True:
                    buf = src.read(1024 * 1024)
                    if not buf:
                        break
                    dst.write(buf)
            perm = stat.S_IMODE(mode)
            if perm:
                os.chmod(target, perm)


def curl_download(
    url: str,
    out_path: Path,
    *,
    connect_timeout: int,
    speed_time: int,
    speed_limit: int,
    max_time: int,
) -> None:
    cmd = [
        "curl",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--connect-timeout",
        str(connect_timeout),
        "--speed-time",
        str(speed_time),
        "--speed-limit",
        str(speed_limit),
        "--max-time",
        str(max_time),
        "--output",
        str(out_path),
        url,
    ]
    res = subprocess.run(cmd, capture_output=True, text=True)
    if res.returncode != 0:
        err = (res.stderr or res.stdout or "").strip()
        raise RuntimeError(f"curl exited {res.returncode}: {err}")


def download_single_artifact(
    artifact: dict[str, Any],
    dest_dir: Path,
    token: str,
    *,
    attempts: int,
    connect_timeout: int,
    speed_time: int,
    speed_limit: int,
    max_time: int,
    backoff_base: float = 2.0,
) -> None:
    name = artifact["name"]
    archive_url = artifact["archive_download_url"]
    expected_digest = artifact.get("digest")
    last_err: Exception | None = None

    for attempt in range(1, attempts + 1):
        started = time.monotonic()
        tmp_fd, tmp_name = tempfile.mkstemp(prefix=f"artifact-{name}-", suffix=".zip")
        os.close(tmp_fd)
        tmp_zip = Path(tmp_name)
        try:
            blob_url = resolve_download_url(archive_url, token)
            curl_download(
                blob_url,
                tmp_zip,
                connect_timeout=connect_timeout,
                speed_time=speed_time,
                speed_limit=speed_limit,
                max_time=max_time,
            )
            verify_digest(tmp_zip, expected_digest)
            size_mb = tmp_zip.stat().st_size / (1024 * 1024)
            extract_zip_safe(tmp_zip, dest_dir)
            elapsed = time.monotonic() - started
            print(
                f"Downloaded {name} ({size_mb:.1f} MiB) in {elapsed:.1f}s "
                f"(attempt {attempt}/{attempts})",
                flush=True,
            )
            return
        except Exception as err:  # noqa: BLE001
            last_err = err
            elapsed = time.monotonic() - started
            print(
                f"::warning::Artifact download {name} attempt {attempt}/{attempts} "
                f"failed after {elapsed:.1f}s: {err}",
                file=sys.stderr,
                flush=True,
            )
            if attempt < attempts:
                time.sleep(backoff_base * attempt)
        finally:
            try:
                tmp_zip.unlink()
            except FileNotFoundError:
                pass

    raise RuntimeError(
        f"Failed to download artifact {name} after {attempts} attempts: {last_err}"
    )


def select_artifacts(
    artifacts: list[dict[str, Any]],
    *,
    name: str | None,
    pattern: str | None,
) -> list[dict[str, Any]]:
    if name is not None:
        matches = [a for a in artifacts if a.get("name") == name]
    else:
        assert pattern is not None
        matches = [a for a in artifacts if fnmatch.fnmatchcase(a.get("name", ""), pattern)]
    # Keep newest entry per artifact name if a re-run uploaded duplicates.
    by_name: dict[str, dict[str, Any]] = {}
    for a in sorted(matches, key=lambda item: item.get("id", 0)):
        by_name[a["name"]] = a
    return [by_name[k] for k in sorted(by_name)]


def parse_args(argv: list[str]) -> argparse.Namespace:
    p = argparse.ArgumentParser(description="Stall-proof GitHub Actions artifact downloader")
    group = p.add_mutually_exclusive_group(required=True)
    group.add_argument("--name", help="Exact artifact name to download")
    group.add_argument("--pattern", help="Glob pattern of artifacts to download")
    p.add_argument("--path", required=True, help="Destination directory")
    p.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    p.add_argument("--run-id", default=os.environ.get("GITHUB_RUN_ID", ""))
    p.add_argument("--attempts", type=int, default=4)
    p.add_argument("--connect-timeout", type=int, default=15)
    p.add_argument("--speed-time", type=int, default=15)
    p.add_argument("--speed-limit", type=int, default=65536)
    p.add_argument("--max-time", type=int, default=75)
    return p.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv if argv is not None else sys.argv[1:])
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN") or ""
    if not token:
        print("::error::GITHUB_TOKEN is required to download artifacts", file=sys.stderr)
        return 1
    if not args.repo or not args.run_id:
        print(
            "::error::--repo (or GITHUB_REPOSITORY) and --run-id (or GITHUB_RUN_ID) are required",
            file=sys.stderr,
        )
        return 1

    matched: list[dict[str, Any]] = []
    last_list_err: Exception | None = None
    for attempt in range(1, args.attempts + 1):
        try:
            all_artifacts = list_run_artifacts(args.repo, str(args.run_id), token)
            matched = select_artifacts(all_artifacts, name=args.name, pattern=args.pattern)
            if matched:
                break
            last_list_err = RuntimeError(
                f"No artifact matched {args.name or args.pattern!r} in run {args.run_id}"
            )
        except Exception as err:  # noqa: BLE001
            last_list_err = err
        if attempt < args.attempts:
            print(
                f"::warning::Listing artifacts attempt {attempt}/{args.attempts}: {last_list_err}",
                file=sys.stderr,
                flush=True,
            )
            time.sleep(2.0 * attempt)

    if not matched:
        print(f"::error::{last_list_err}", file=sys.stderr)
        return 1

    base_dest = Path(args.path)
    for artifact in matched:
        # Match actions/download-artifact layout: --name extracts directly into
        # --path; --pattern extracts each artifact into --path/<artifact_name>/.
        dest = base_dest if args.name is not None else base_dest / artifact["name"]
        download_single_artifact(
            artifact,
            dest,
            token,
            attempts=args.attempts,
            connect_timeout=args.connect_timeout,
            speed_time=args.speed_time,
            speed_limit=args.speed_limit,
            max_time=args.max_time,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
