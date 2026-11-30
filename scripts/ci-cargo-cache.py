#!/usr/bin/env python3
"""Preserve Cargo target freshness across GitHub Actions checkouts.

`Swatinem/rust-cache` intentionally strips all workspace crates (`crates/*`),
in-repo `[patch.crates-io]` crates (`vendor/*`), and compiled test binaries
before saving its cache, which forced every warm PR run to recompile ~280k LOC
of workspace Rust (`otto-server` lib + unit tests + `it` + `ottod` = 6–8 min).

Meanwhile `actions/checkout` stamps every checked-out file and directory
(including `crates/otto-state/migrations`, watched via `cargo:rerun-if-changed`,
and any crate without explicit `rerun-if-changed` whose `Precalculated`
fingerprint records exact nanosecond mtimes) with `mtime = now`.

Subcommands:
  restore       On cold cache, stamp tracked files & directories to a fixed
                pre-build epoch (`STABLE_MTIME_NS`) before Cargo runs so
                recorded mtimes are deterministic. On warm cache, compare
                tracked files & directories against `target/.ci-source-hashes.json`,
                restoring the exact saved `mtime_ns` for unchanged entries and
                stamping changed/new entries with `now` so Cargo rebuilds *only*
                affected crates.
  prepare-save  Write `target/.ci-source-hashes.json` (recording `[sha256, mtime_ns]`)
                for the current checkout and prune transient/outdated files
                under `target/` before `actions/cache/save` archives it.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

STABLE_MTIME = 1577836800  # 2020-01-01T00:00:00Z — older than any CI artifact
STABLE_MTIME_NS = STABLE_MTIME * 1_000_000_000
MAX_ARTIFACT_AGE_SECS = 7 * 24 * 3600
MANIFEST_REL = Path("target") / ".ci-source-hashes.json"
FP_SNAP_REL = Path("target") / ".ci-fp-snap.json"
WORKSPACE_DEP_RE = re.compile(
    r"^(?P<prefix>(?:lib)?otto_[a-z0-9_]+|it|snips)-(?P<hash>[0-9a-f]{16})(?P<ext>(?:\.[a-z0-9]+)?)$"
)
# Keep at most 2 hashes per workspace `(prefix, ext)` (e.g. lib + test harness)
# so iterative PR commits never accumulate gigabytes of superseded rlibs/bins.
MAX_WORKSPACE_HASHES_PER_ARTIFACT = 2


def _fingerprint_snapshot(root: Path) -> dict[str, int]:
    """Return `{name: max_mtime_ns}` for each entry under `target/debug/.fingerprint`.

    Checking direct children inside each fingerprint directory catches in-place
    rebuilds of an existing crate hash (where Cargo rewrites `invoked.timestamp`
    without changing the parent directory mtime).
    """
    fp_dir = root / "target" / "debug" / ".fingerprint"
    if not fp_dir.is_dir():
        return {}
    out: dict[str, int] = {}
    for entry in fp_dir.iterdir():
        try:
            best = entry.stat().st_mtime_ns
            if entry.is_dir():
                for child in entry.iterdir():
                    try:
                        mt = child.stat().st_mtime_ns
                        if mt > best:
                            best = mt
                    except OSError:
                        pass
            out[entry.name] = best
        except OSError:
            pass
    return out


def _write_github_output(key: str, value: str) -> None:
    gh_out = os.environ.get("GITHUB_OUTPUT")
    if gh_out:
        with open(gh_out, "a", encoding="utf-8") as f:
            f.write(f"{key}={value}\n")


def tracked_files(root: Path) -> list[str]:
    out = subprocess.check_output(["git", "ls-files", "-z"], cwd=root)
    return sorted(p for p in out.decode("utf-8", errors="surrogateescape").split("\0") if p)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1 << 16):
            h.update(chunk)
    return h.hexdigest()


def snapshot(root: Path) -> tuple[dict[str, str], dict[str, str]]:
    """Return `(file_hashes, dir_hashes)` for all existing tracked paths."""
    files: dict[str, str] = {}
    dir_entries: dict[str, list[str]] = {}
    for rel in tracked_files(root):
        full = root / rel
        if not full.is_file() or full.is_symlink():
            continue
        digest = sha256_file(full)
        files[rel] = digest
        cur = Path(rel)
        child_token = f"F:{cur.name}:{digest}"
        parent = cur.parent
        while str(parent) != ".":
            dir_entries.setdefault(parent.as_posix(), []).append(child_token)
            child_token = f"D:{parent.name}"
            parent = parent.parent

    dirs: dict[str, str] = {}
    # Compute bottom-up so nested directory additions/deletions propagate up.
    for d in sorted(dir_entries, key=lambda p: (-p.count("/"), p)):
        h = hashlib.sha256()
        for entry in sorted(dir_entries[d]):
            if entry.startswith("D:"):
                sub_name = entry[2:]
                sub_rel = f"{d}/{sub_name}"
                h.update(f"D:{sub_name}:{dirs.get(sub_rel, '')}\n".encode())
            else:
                h.update(f"{entry}\n".encode())
        dirs[d] = h.hexdigest()
    return files, dirs


def _unpack_saved_entry(entry: Any) -> tuple[str | None, int]:
    """Decode either v1 (`"sha256"`) or v2 (`["sha256", mtime_ns]`)."""
    if isinstance(entry, str):
        return entry, STABLE_MTIME_NS
    if isinstance(entry, list) and len(entry) == 2 and isinstance(entry[0], str):
        try:
            return entry[0], int(entry[1])
        except (TypeError, ValueError):
            return entry[0], STABLE_MTIME_NS
    return None, STABLE_MTIME_NS


def _stamp_cold_baseline(root: Path, cur_files: dict[str, str], cur_dirs: dict[str, str]) -> None:
    for rel in cur_files:
        full = root / rel
        os.utime(full, ns=(STABLE_MTIME_NS, STABLE_MTIME_NS))
    for d in sorted(cur_dirs, key=lambda p: (-p.count("/"), p)):
        full = root / d
        if full.is_dir():
            os.utime(full, ns=(STABLE_MTIME_NS, STABLE_MTIME_NS))


def cmd_restore(root: Path) -> int:
    # Integration tests using `env!("CARGO_TARGET_TMPDIR")` expect `target/tmp`
    # to exist even when Cargo skips compilation on a warm cache hit.
    (root / "target" / "tmp").mkdir(parents=True, exist_ok=True)
    cur_files, cur_dirs = snapshot(root)
    manifest_path = root / MANIFEST_REL
    if not manifest_path.is_file():
        _stamp_cold_baseline(root, cur_files, cur_dirs)
        print(
            f"ci-cargo-cache: stamped cold baseline mtimes "
            f"({len(cur_files)} files, {len(cur_dirs)} dirs)"
        )
        return 0

    try:
        saved = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        _stamp_cold_baseline(root, cur_files, cur_dirs)
        print(f"ci-cargo-cache: ignoring unreadable manifest ({exc}); stamped cold baseline")
        return 0

    saved_files: dict[str, Any] = saved.get("files", {})
    saved_dirs: dict[str, Any] = saved.get("dirs", {})
    now_ns = time.time_ns()

    unchanged_files = 0
    changed_files = 0
    for rel, digest in cur_files.items():
        full = root / rel
        saved_digest, saved_ns = _unpack_saved_entry(saved_files.get(rel))
        if saved_digest == digest:
            os.utime(full, ns=(saved_ns, saved_ns))
            unchanged_files += 1
        else:
            os.utime(full, ns=(now_ns, now_ns))
            changed_files += 1

    # Set directory mtimes deepest-first after file mtimes are settled.
    unchanged_dirs = 0
    changed_dirs = 0
    for d in sorted(cur_dirs, key=lambda p: (-p.count("/"), p)):
        full = root / d
        if not full.is_dir():
            continue
        saved_digest, saved_ns = _unpack_saved_entry(saved_dirs.get(d))
        if saved_digest == cur_dirs[d]:
            os.utime(full, ns=(saved_ns, saved_ns))
            unchanged_dirs += 1
        else:
            os.utime(full, ns=(now_ns, now_ns))
            changed_dirs += 1

    # Snapshot pre-build fingerprint dir so `prepare-save` can detect when Cargo
    # compiled zero crates and skip redundant cache upload/pruning.
    fp_snap_path = root / FP_SNAP_REL
    fp_snap_path.write_text(
        json.dumps(_fingerprint_snapshot(root), sort_keys=True),
        encoding="utf-8",
    )
    print(
        f"ci-cargo-cache: restored mtimes ({unchanged_files} unchanged files, "
        f"{changed_files} changed; {unchanged_dirs} unchanged dirs, {changed_dirs} changed)"
    )
    return 0


def _prune_duplicate_workspace_deps(deps_dir: Path, max_hashes: int = MAX_WORKSPACE_HASHES_PER_ARTIFACT) -> int:
    """Drop superseded workspace crate hashes (`otto_*`, `it`, `snips`) in `deps/`."""
    if not deps_dir.is_dir():
        return 0
    groups: dict[tuple[str, str], dict[str, tuple[float, list[Path]]]] = {}
    for item in deps_dir.iterdir():
        m = WORKSPACE_DEP_RE.match(item.name)
        if not m or item.is_dir():
            continue
        try:
            mtime = item.stat().st_mtime
        except OSError:
            continue
        key = (m.group("prefix"), m.group("ext"))
        h = m.group("hash")
        bucket = groups.setdefault(key, {})
        prev = bucket.get(h)
        if prev is None:
            bucket[h] = (mtime, [item])
        else:
            prev[1].append(item)
            if mtime > prev[0]:
                bucket[h] = (mtime, prev[1])

    removed = 0
    for bucket in groups.values():
        if len(bucket) <= max_hashes:
            continue
        ranked = sorted(bucket.items(), key=lambda kv: kv[1][0], reverse=True)
        for _hash, (_mtime, paths) in ranked[max_hashes:]:
            for p in paths:
                try:
                    p.unlink(missing_ok=True)
                    removed += 1
                except OSError:
                    pass
    return removed


def _prune_incremental_dir(inc_dir: Path, keep_prefixes: tuple[str, ...]) -> int:
    """Remove all incremental dirs except newest 1 hash dir & newest 1 session per prefix."""
    if not inc_dir.exists():
        return 0
    if not keep_prefixes:
        shutil.rmtree(inc_dir, ignore_errors=True)
        return 1
    removed = 0
    matched: dict[str, list[tuple[int, Path]]] = {}
    for crate_dir in list(inc_dir.iterdir()):
        prefix = next((p for p in keep_prefixes if crate_dir.name.startswith(f"{p}-")), None)
        if prefix is None or not crate_dir.is_dir():
            if crate_dir.is_dir() and not crate_dir.is_symlink():
                shutil.rmtree(crate_dir, ignore_errors=True)
            else:
                crate_dir.unlink(missing_ok=True)
            removed += 1
            continue
        best_mt = 0
        try:
            best_mt = crate_dir.stat().st_mtime_ns
            for child in crate_dir.iterdir():
                try:
                    mt = child.stat().st_mtime_ns
                    if mt > best_mt:
                        best_mt = mt
                except OSError:
                    pass
        except OSError:
            pass
        matched.setdefault(prefix, []).append((best_mt, crate_dir))

    for dirs in matched.values():
        dirs.sort(key=lambda kv: kv[0], reverse=True)
        for _mt, stale_dir in dirs[1:]:
            shutil.rmtree(stale_dir, ignore_errors=True)
            removed += 1
        crate_dir = dirs[0][1]
        # Keep only the single newest `s-*` session dir + its `.lock` file.
        sessions: list[tuple[float, Path]] = []
        for child in crate_dir.iterdir():
            if child.is_dir() and child.name.startswith("s-"):
                try:
                    sessions.append((child.stat().st_mtime, child))
                except OSError:
                    pass
        sessions.sort(key=lambda kv: kv[0], reverse=True)
        keep_session = sessions[0][1].name if sessions else None
        keep_lock = f"{keep_session.rsplit('-', 1)[0]}.lock" if keep_session else None
        for child in list(crate_dir.iterdir()):
            if child.name in (keep_session, keep_lock):
                continue
            if child.is_dir() and not child.is_symlink():
                shutil.rmtree(child, ignore_errors=True)
            else:
                child.unlink(missing_ok=True)
            removed += 1
    return removed


def _prune_dropped_rlibs(deps_dir: Path, drop_rlibs: tuple[str, ...]) -> int:
    """Drop stale workspace `.rlib`/`.rmeta`/`.d` files for crates that only need a test bin."""
    if not drop_rlibs or not deps_dir.is_dir():
        return 0
    prefixes = tuple(f"lib{p.replace('-', '_')}-" for p in drop_rlibs)
    removed = 0
    for item in list(deps_dir.iterdir()):
        if not item.is_file():
            continue
        if any(item.name.startswith(pref) for pref in prefixes):
            try:
                item.unlink(missing_ok=True)
                removed += 1
            except OSError:
                pass
    return removed


def _prune_non_bucket_test_bins(deps_dir: Path, keep_bins: frozenset[str]) -> int:
    """Drop extensionless workspace test binaries not belonging to this cache bucket."""
    if not keep_bins or not deps_dir.is_dir():
        return 0
    removed = 0
    for item in list(deps_dir.iterdir()):
        if not item.is_file():
            continue
        m = WORKSPACE_DEP_RE.match(item.name)
        if not m or m.group("ext") != "" or m.group("prefix").startswith("lib"):
            continue
        if m.group("prefix") not in keep_bins:
            try:
                item.unlink(missing_ok=True)
                removed += 1
            except OSError:
                pass
    return removed


def prune_profile_dir(
    profile_dir: Path,
    cutoff: float,
    keep_incremental: tuple[str, ...] = (),
    max_workspace_hashes: int = MAX_WORKSPACE_HASHES_PER_ARTIFACT,
    drop_rlibs: tuple[str, ...] = (),
    keep_bins: frozenset[str] = frozenset(),
) -> int:
    removed = 0
    if not profile_dir.is_dir():
        return 0
    removed += _prune_incremental_dir(profile_dir / "incremental", keep_incremental)
    removed += _prune_dropped_rlibs(profile_dir / "deps", drop_rlibs)
    removed += _prune_non_bucket_test_bins(profile_dir / "deps", keep_bins)
    removed += _prune_duplicate_workspace_deps(profile_dir / "deps", max_workspace_hashes)
    for sub in ("deps", ".fingerprint", "build"):
        subdir = profile_dir / sub
        if not subdir.is_dir():
            continue
        for item in list(subdir.iterdir()):
            try:
                if item.stat().st_mtime < cutoff:
                    if item.is_dir() and not item.is_symlink():
                        shutil.rmtree(item, ignore_errors=True)
                    else:
                        item.unlink(missing_ok=True)
                    removed += 1
            except OSError:
                pass
    return removed


def cmd_prepare_save(
    root: Path,
    keep_incremental: tuple[str, ...] = (),
    max_workspace_hashes: int = MAX_WORKSPACE_HASHES_PER_ARTIFACT,
    drop_rlibs: tuple[str, ...] = (),
    keep_bins: frozenset[str] = frozenset(),
) -> int:
    target = root / "target"
    target.mkdir(parents=True, exist_ok=True)
    fp_snap_path = root / FP_SNAP_REL
    manifest_path = root / MANIFEST_REL
    if fp_snap_path.is_file() and manifest_path.is_file():
        try:
            before_fp = json.loads(fp_snap_path.read_text(encoding="utf-8"))
            after_fp = _fingerprint_snapshot(root)
            if before_fp and before_fp == after_fp:
                fp_snap_path.unlink(missing_ok=True)
                _write_github_output("dirty", "false")
                print("ci-cargo-cache: target fingerprints unchanged (dirty=false); skipping cache save")
                return 0
        except (OSError, json.JSONDecodeError):
            pass
    fp_snap_path.unlink(missing_ok=True)
    _write_github_output("dirty", "true")
    cur_files, cur_dirs = snapshot(root)
    files_v2 = {
        rel: [digest, (root / rel).stat().st_mtime_ns]
        for rel, digest in cur_files.items()
    }
    dirs_v2 = {
        d: [digest, (root / d).stat().st_mtime_ns]
        for d, digest in cur_dirs.items()
        if (root / d).is_dir()
    }
    manifest_path.write_text(
        json.dumps({"version": 2, "files": files_v2, "dirs": dirs_v2}, sort_keys=True),
        encoding="utf-8",
    )
    cutoff = time.time() - MAX_ARTIFACT_AGE_SECS
    removed = 0
    for profile in ("debug", "release"):
        removed += prune_profile_dir(
            target / profile,
            cutoff,
            keep_incremental=keep_incremental if profile == "debug" else (),
            max_workspace_hashes=max_workspace_hashes,
            drop_rlibs=drop_rlibs if profile == "debug" else (),
            keep_bins=keep_bins if profile == "debug" else frozenset(),
        )
    print(
        f"ci-cargo-cache: saved manifest ({len(files_v2)} files, {len(dirs_v2)} dirs), "
        f"pruned {removed} transient/stale target entries"
    )
    return 0


def main(argv: list[str]) -> int:
    if len(argv) < 1 or argv[0] not in ("restore", "prepare-save"):
        print(
            "usage: ci-cargo-cache.py <restore|prepare-save> [repo_root] "
            "[--keep-incremental CRATE] [--max-workspace-hashes N] [--drop-rlib CRATE] [--keep-bins CSV]",
            file=sys.stderr,
        )
        return 2
    cmd = argv[0]
    keep_inc: list[str] = []
    drop_rlibs: list[str] = []
    keep_bins: set[str] = set()
    max_hashes = MAX_WORKSPACE_HASHES_PER_ARTIFACT
    pos: list[str] = []
    i = 1
    while i < len(argv):
        if argv[i] == "--keep-incremental" and i + 1 < len(argv):
            keep_inc.append(argv[i + 1])
            i += 2
        elif argv[i] == "--max-workspace-hashes" and i + 1 < len(argv):
            max_hashes = max(1, int(argv[i + 1]))
            i += 2
        elif argv[i] == "--drop-rlib" and i + 1 < len(argv):
            drop_rlibs.append(argv[i + 1])
            i += 2
        elif argv[i] == "--keep-bins" and i + 1 < len(argv):
            for tok in re.split(r"[,\s]+", argv[i + 1].strip()):
                if tok:
                    keep_bins.add(tok.replace("-", "_"))
            i += 2
        else:
            pos.append(argv[i])
            i += 1
    root = Path(pos[0]).resolve() if pos else Path.cwd().resolve()
    if cmd == "restore":
        return cmd_restore(root)
    return cmd_prepare_save(
        root,
        keep_incremental=tuple(keep_inc),
        max_workspace_hashes=max_hashes,
        drop_rlibs=tuple(drop_rlibs),
        keep_bins=frozenset(keep_bins),
    )


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
