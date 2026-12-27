"""Build both macOS layouts in a temporary checkout. Never run an installer or signer."""
import json
import os
from pathlib import Path
import plistlib
import runpy
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
DESKTOP = Path("apps/desktop/src-tauri")


class DesktopBundle(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="otto-rune-bundle-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.desktop = self.root / DESKTOP
        (self.desktop / "icons").mkdir(parents=True)
        for name in ["Info.plist", "desktop.json", "icons/icon.icns"]:
            shutil.copyfile(ROOT / DESKTOP / name, self.desktop / name)
        self.config = json.loads((self.desktop / "desktop.json").read_text())
        self.config["version"] = "1.2.3-rc.4"
        (self.desktop / "desktop.json").write_text(json.dumps(self.config))
        self.dist = self.root / "ui/dist"
        (self.dist / "assets").mkdir(parents=True)
        (self.dist / "assets/entry.js").write_text("console.log('shell')")
        (self.dist / "index.html").write_text("<title>Otto</title>")
        (self.dist / ".vite").mkdir()
        (self.dist / ".vite/manifest.json").write_text("internal")
        (self.root / "packaging").mkdir()
        self.script = self.root / "packaging/build-desktop.py"
        shutil.copyfile(ROOT / "packaging/build-desktop.py", self.script)
        (self.root / "target/release").mkdir(parents=True)
        (self.root / "target/release/ottod").write_text("daemon")
        cargo = self.root / "cargo"
        cargo.write_text("""#!/bin/sh
set -eu
[ "$1 $2 $3 $4 $5 $6" = "build --locked --profile $4 --bin otto-desktop" ]
[ "$MACOSX_DEPLOYMENT_TARGET" = 12.0 ]
printf '%s' "${OTTO_UPDATE_CHANNEL:-local}" > channel
mkdir -p "target/$4"
printf 'rune %s' "$4" > "target/$4/otto-desktop"
""")
        cargo.chmod(0o755)

    def build(self, *args, success=True):
        env = dict(os.environ, PATH=f"{self.root}:/usr/bin:/bin", OTTO_UPDATE_CHANNEL="release")
        result = subprocess.run([sys.executable, "-I", str(self.script), *args], cwd=self.root,
                                env=env, capture_output=True, text=True)
        if not success:
            self.assertNotEqual(result.returncode, 0, result.stdout)
            return result.stderr
        self.assertEqual(result.returncode, 0, result.stderr)
        return Path(result.stdout.strip()) / "Contents"

    def test_local_bundle_contains_both_executables_assets_and_metadata(self):
        contents = self.build()
        self.assertEqual((self.desktop / "channel").read_text(), "local")
        self.assertEqual((contents / "MacOS/otto-desktop").read_text(), "rune release")
        self.assertEqual((contents / "MacOS/ottod").read_text(), "daemon")
        for name in ["otto-desktop", "ottod"]:
            self.assertEqual(stat.S_IMODE((contents / "MacOS" / name).stat().st_mode), 0o755)
        resources = contents / "Resources"
        for name in ["assets/entry.js", "index.html"]:
            self.assertEqual((resources / "ui" / name).read_bytes(), (self.dist / name).read_bytes())
        self.assertFalse((resources / "ui/.vite").exists())
        info = plistlib.loads((contents / "Info.plist").read_bytes())
        self.assertEqual(info["CFBundleIdentifier"], "com.otto.app")
        self.assertEqual(info["CFBundleExecutable"], "otto-desktop")
        self.assertEqual(info["CFBundleShortVersionString"], "1.2.3-rc.4")
        self.assertEqual(info["CFBundleVersion"], "1.2.3")
        self.assertEqual(info["LSMinimumSystemVersion"], "12.0")
        self.assertEqual(info["CFBundlePackageType"], "APPL")
        self.assertTrue(info["NSMicrophoneUsageDescription"])
        self.assertTrue(info["NSSpeechRecognitionUsageDescription"])
        self.assertTrue(info["NSLocalNetworkUsageDescription"])
        self.assertIn("otto", info["CFBundleURLTypes"][0]["CFBundleURLSchemes"])
        self.assertEqual((resources / info["CFBundleIconFile"]).read_bytes(), (self.desktop / "icons/icon.icns").read_bytes())

    def test_release_shell_does_not_need_a_placeholder_daemon(self):
        contents = self.build("--profile", "dist", "--shell-only")
        self.assertEqual((self.desktop / "channel").read_text(), "release")
        self.assertEqual((contents / "MacOS/otto-desktop").read_text(), "rune dist")
        self.assertTrue((contents / "Resources/ui/index.html").exists())
        self.assertFalse((contents / "MacOS/ottod").exists())
        self.assertIn("ottod", self.build("--profile", "dist", success=False))

    def test_failed_assembly_retains_previous_complete_bundle_and_retry_drops_stale_files(self):
        contents = self.build()
        marker = contents / "Resources/ui/old.js"
        marker.write_text("old")
        link = self.dist / "linked"
        link.symlink_to(self.desktop / "desktop.json")
        self.assertIn("unsupported UI entry", self.build(success=False))
        self.assertEqual(marker.read_text(), "old")
        link.unlink()
        (self.dist / "index.html").unlink()
        self.assertIn("missing frontend", self.build(success=False))
        self.assertEqual(marker.read_text(), "old")
        (self.dist / "index.html").write_text("latest")
        self.build()
        self.assertFalse(marker.exists())
        self.assertEqual((contents / "Resources/ui/index.html").read_text(), "latest")

    def test_workflow_uses_real_ui_and_daemon_and_keeps_signing_separate(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        job = workflow.split("\n  build-app:\n")[1].split("\n  build:\n")[0]
        self.assertIn("build-desktop.py --profile dist --shell-only", job)
        self.assertIn("Otto.app/Contents/Resources/ui", job)
        self.assertNotIn("packaging/signer", job)
        self.assertNotIn("placeholder", job)
        self.assertIn("install -m 0755", workflow)
        assembly = workflow.split("\n  build:\n")[1].split("\n  sign:\n")[0]
        self.assertIn("/apps/desktop/src-tauri/Info.plist", assembly)
        self.assertLess(assembly.index("install -m 0755"), assembly.index("--check-assembly"))
        self.assertLess(assembly.index("--check-assembly"), assembly.index("tar -czf"))
        self.assertNotIn("plutil", assembly)
        self.assertNotIn("file \"", assembly)
        self.assertNotIn("tauri.conf.json", workflow)

    @staticmethod
    def executable(magic=0xFEEDFACF, cpu=0x0100000C, kind=2):
        # One synthetic LC_MAIN command. Never executed or signed.
        main = struct.pack("<IIQQ", 0x80000028, 24, 0, 0)
        return struct.pack("<8I", magic, cpu, 0, kind, 1, len(main), 0, 0) + main

    def unsigned_app(self):
        code = runpy.run_path(str(self.script))
        info = code["bundle_info"](self.desktop, self.config)
        for path in (self.desktop / "target/dist/otto-desktop", self.root / "target/dist/ottod"):
            path.parent.mkdir(parents=True)
            path.write_bytes(self.executable())
        return code["assemble"](self.root, "dist", self.config, info, False)

    def check_assembly(self, app, error=None):
        # No compiler, platform utilities or build tools on this PATH.
        result = subprocess.run(
            [sys.executable, "-I", str(self.script), "--check-assembly", str(app)],
            cwd=self.root, env={"PATH": str(self.root / "empty")}, capture_output=True, text=True,
        )
        if error is None:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
            self.assertNotIn("Traceback", result.stderr)

    def test_portable_assembly_checks_both_arm64_executables(self):
        app = self.unsigned_app()
        self.check_assembly(app)
        for name in ("otto-desktop", "ottod"):
            binary = app / "Contents/MacOS" / name
            for invalid in (
                self.executable(cpu=0x01000007),  # x86_64
                self.executable(kind=6),  # dylib
                self.executable(magic=0xCAFEBABE),
                self.executable()[:16],
                self.executable()[:-1],
            ):
                with self.subTest(name=name, header=invalid[:16]):
                    binary.write_bytes(invalid)
                    self.check_assembly(app, name)
            binary.write_bytes(self.executable())
            binary.chmod(0o644)
            self.check_assembly(app, name)
            binary.chmod(0o755)
        self.check_assembly(app)

    def test_portable_assembly_rejects_invalid_plist_and_missing_resources(self):
        app = self.unsigned_app()
        plist = app / "Contents/Info.plist"
        info = plistlib.loads(plist.read_bytes())
        for invalid in (b"bad plist", b"<?xml version='1.0'?><plist>", plistlib.dumps([])):
            plist.write_bytes(invalid)
            self.check_assembly(app, "Info.plist")
        for key in ("CFBundleExecutable", "CFBundleIdentifier", "CFBundleShortVersionString",
                    "CFBundleURLTypes", "NSMicrophoneUsageDescription"):
            with self.subTest(key=key):
                plist.write_bytes(plistlib.dumps({**info, key: "incorrect"}))
                self.check_assembly(app, key)
        plist.write_bytes(plistlib.dumps(info, fmt=plistlib.FMT_BINARY))
        self.check_assembly(app)
        for name in ("ui/index.html", info["CFBundleIconFile"]):
            path = app / "Contents/Resources" / name
            contents = path.read_bytes()
            path.write_bytes(b"")
            self.check_assembly(app, name)
            path.unlink()
            self.check_assembly(app, name)
            path.write_bytes(contents)

    def test_rename_and_recovery_failure_preserves_last_complete_bundle(self):
        contents = self.build()
        code = runpy.run_path(str(self.script))
        info = code["bundle_info"](self.desktop, self.config)
        original = Path.rename

        def fail_install(path, target):
            if target.resolve() == contents.parent.resolve():
                raise OSError("temporary filesystem failure")
            return original(path, target)

        with patch.object(Path, "rename", fail_install):
            with self.assertRaisesRegex(OSError, "retained at"):
                code["assemble"](self.root, "release", self.config, info, False)
        [saved] = contents.parent.parent.glob(".otto-stage-*.previous.app")
        self.assertEqual((saved / "Contents/MacOS/ottod").read_text(), "daemon")
        self.assertEqual((saved / "Contents/Resources/ui/index.html").read_text(), "<title>Otto</title>")
