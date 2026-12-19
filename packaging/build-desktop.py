#!/usr/bin/env python3
"""Build and assemble the unsigned Rune app from a completed frontend and daemon build."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import stat
import struct
import subprocess
import tempfile
from xml.parsers.expat import ExpatError

ROOT = Path(__file__).resolve().parent.parent
DESKTOP = Path("apps/desktop/src-tauri")
EXECUTABLE = "otto-desktop"


def bundle_info(desktop, config):
    """Preserve the checked-in privacy descriptions, URL handlers and any future platform keys."""
    with (desktop / "Info.plist").open("rb") as stream:
        info = plistlib.load(stream)
    version = config["version"]
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?", version):
        raise ValueError(f"invalid desktop version {version!r}")
    icon = Path(config["bundle"]["icon"])
    if icon.is_absolute() or ".." in icon.parts or icon.suffix != ".icns":
        raise ValueError("expected a relative .icns app icon")
    info.update(
        CFBundleDevelopmentRegion="en",
        CFBundleDisplayName=config["productName"],
        CFBundleExecutable=EXECUTABLE,
        CFBundleIconFile=icon.name,
        CFBundleIdentifier=config["identifier"],
        CFBundleInfoDictionaryVersion="6.0",
        CFBundleName=config["productName"],
        CFBundlePackageType="APPL",
        # The updater verifies the complete tag, including release candidates.
        CFBundleShortVersionString=version,
        CFBundleVersion=version.split("-")[0],
        LSMinimumSystemVersion=config["bundle"]["minimumSystemVersion"],
        NSHighResolutionCapable=True,
        NSPrincipalClass="NSApplication",
    )
    return info


def copy_file(src, dest, mode=0o644):
    if src.is_symlink() or not src.is_file() or src.stat().st_size == 0:
        raise ValueError(f"missing or invalid desktop input {src}")
    shutil.copyfile(src, dest)
    dest.chmod(mode)


def copy_ui(dist, out):
    """Ship exactly the frontend tree, omitting Vite's private build manifest."""
    if dist.is_symlink() or not (dist / "index.html").is_file() or not (dist / "index.html").stat().st_size:
        raise ValueError(f"missing frontend entry point: build {dist}/index.html first")
    out.mkdir()
    for src in sorted(dist.rglob("*")):
        name = src.relative_to(dist)
        if name.parts[0] == ".vite":
            continue
        if src.is_symlink() or not (src.is_file() or src.is_dir()):
            raise ValueError(f"unsupported UI entry {src}")
        dest = out / name
        if src.is_dir():
            dest.mkdir()
        else:
            shutil.copyfile(src, dest)
            dest.chmod(0o644)


def assemble(root, profile, config, info, shell_only):
    desktop = root / DESKTOP
    artifacts = desktop / "target" / profile
    parent = artifacts / "bundle/macos"
    parent.mkdir(parents=True, exist_ok=True)
    app = parent / "Otto.app"
    if app.is_symlink() or (app.exists() and not app.is_dir()):
        raise ValueError(f"refusing to replace non-bundle {app}")
    # A partial build must never leave mixed-version assets or a stale sidecar.
    # Only replace the generated product after every input has been copied.
    with tempfile.TemporaryDirectory(prefix=".otto-stage-", dir=parent) as tmp:
        staged = Path(tmp) / app.name
        binaries = staged / "Contents/MacOS"
        resources = staged / "Contents/Resources"
        binaries.mkdir(parents=True)
        resources.mkdir()
        copy_file(artifacts / EXECUTABLE, binaries / EXECUTABLE, 0o755)
        if not shell_only:
            copy_file(root / "target" / profile / "ottod", binaries / "ottod", 0o755)
        copy_file(desktop / config["bundle"]["icon"], resources / info["CFBundleIconFile"])
        copy_ui(root / "ui/dist", resources / "ui")
        (staged / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
        # Keep the prior bundle outside the automatically cleaned staging
        # tree. Even a failed rollback must leave a recoverable copy.
        old = None
        if app.exists():
            old = app.rename(parent / (Path(tmp).name + ".previous.app"))
        try:
            staged.rename(app)
        except OSError:
            if old:
                try:
                    old.rename(app)
                except OSError as error:
                    raise OSError(f"failed to restore previous bundle, retained at {old}") from error
            raise
        if old:
            shutil.rmtree(old)
    return app


def check_assembly(app, expected):
    """Validate the unsigned arm64 release on the Linux assembly runner."""
    contents = app / "Contents"
    try:
        with (contents / "Info.plist").open("rb") as stream:
            info = plistlib.load(stream)
    except (plistlib.InvalidFileException, ExpatError, ValueError) as error:
        raise ValueError(f"invalid Info.plist: {error}") from error
    if not isinstance(info, dict):
        raise ValueError("expected a dictionary in Info.plist")
    for key, value in expected.items():
        if info.get(key) != value:
            raise ValueError(f"Info.plist {key} does not match the release configuration")
    for name in ("ui/index.html", expected["CFBundleIconFile"]):
        asset = contents / "Resources" / name
        if asset.is_symlink() or not asset.is_file() or not asset.stat().st_size:
            raise ValueError(f"missing or invalid app resource {name}")

    # mach_header_64 from mach-o/loader.h. Check the thin little-endian
    # arm64 executable format directly, independent of the host's libmagic.
    header = struct.Struct("<8I")
    mh_magic_64, cpu_type_arm64, mh_execute = 0xFEEDFACF, 0x0100000C, 2
    for name in (EXECUTABLE, "ottod"):
        binary = contents / "MacOS" / name
        if binary.is_symlink() or not binary.is_file() or not binary.stat().st_mode & stat.S_IXUSR:
            raise ValueError(f"missing or non-executable {name}")
        with binary.open("rb") as stream:
            data = stream.read(header.size)
        if len(data) != header.size:
            raise ValueError(f"truncated Mach-O header in {name}")
        magic, cpu, _, kind, commands, size, _, _ = header.unpack(data)
        if (magic, cpu, kind) != (mh_magic_64, cpu_type_arm64, mh_execute):
            raise ValueError(f"{name} must be an arm64 Mach-O executable")
        if not commands or size < commands * 8 or header.size + size > binary.stat().st_size:
            raise ValueError(f"invalid Mach-O load command sizes in {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", choices=["release", "dist"], default="release")
    parser.add_argument("--shell-only", action="store_true", help="CI assembles the separate ottod artifact later")
    parser.add_argument("--check-assembly", type=Path, metavar="APP", help="only check an assembled arm64 release")
    args = parser.parse_args()
    desktop = ROOT / DESKTOP
    config = json.loads((desktop / "desktop.json").read_text())
    info = bundle_info(desktop, config)
    if args.check_assembly:
        check_assembly(args.check_assembly, info)
        return
    env = {**os.environ, "MACOSX_DEPLOYMENT_TARGET": info["LSMinimumSystemVersion"]}
    if args.profile != "dist":
        env.pop("OTTO_UPDATE_CHANNEL", None)
    subprocess.run(
        ["cargo", "build", "--locked", "--profile", args.profile, "--bin", EXECUTABLE, "--target-dir", "target"],
        cwd=desktop, env=env, check=True,
    )
    print(assemble(ROOT, args.profile, config, info, args.shell_only))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"build-desktop: {error}")
