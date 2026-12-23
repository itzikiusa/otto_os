#!/usr/bin/env python3
"""Unit tests for scripts/ci-route.py (which PR jobs a change needs)."""

from __future__ import annotations

import importlib.util
import re
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("ci_route", Path(__file__).resolve().parent / "ci-route.py")
assert SPEC and SPEC.loader
ci_route = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ci_route)
route = ci_route.route


class CiRouteTests(unittest.TestCase):
    def test_ui_only_change_skips_rust_but_keeps_code_gates(self) -> None:
        r = route(["ui/src/modules/git/GitTabs.svelte", "ui/e2e/x.spec.ts"])
        self.assertFalse(r["rust"])
        self.assertTrue(r["code"])
        self.assertFalse(r["plugin"])
        self.assertTrue(r["daemon"])

    def test_rust_change_runs_rust(self) -> None:
        for p in ["crates/otto-git/src/lib.rs", "Cargo.lock", "vendor/vt100/src/lib.rs", ".config/nextest.toml",
                  ".github/workflows/ci.yml", "docs/contracts/ui-commands.json", "scripts/loc-ratchet.py"]:
            self.assertTrue(route([p])["rust"], p)

    def test_docs_only_change_skips_everything_but_routing(self) -> None:
        r = route(["docs/testing/build-performance.md", "README.md", "marketing/videos/out/Git.mp4"])
        self.assertEqual((r["rust"], r["code"], r["plugin"], r["desktop"]), (False, False, False, False))

    def test_ui_files_mirrored_by_rust_guards_run_rust(self) -> None:
        for p in [
            "ui/src/plugins/builtins.ts",
            "ui/src/plugins/telemetry.ts",
            "ui/src/lib/sidebar.ts",
            "ui/src/lib/sidePane.ts",
            "ui/src/lib/uiCommands.ts",
            "ui/src/lib/uiCommands/catalog.ts",
            "ui/src/lib/api/scriptCryptoVectors.json",
            "ui/src/modules/api/saved/scriptExamples.ts",
        ]:
            r = route([p])
            self.assertTrue(r["rust"], p)
            self.assertTrue(r["code"], p)

    def test_files_rust_embeds_are_in_the_partial_checkouts(self) -> None:
        root = Path(__file__).resolve().parents[1]
        embedded = set()
        for source in (root / "crates").rglob("*.rs"):
            for name in re.findall(r'include_(?:str|bytes)!\(\s*"([^"]+)"', source.read_text(errors="ignore")):
                target = (source.parent / name).resolve()
                if target.is_file() and not target.is_relative_to(root / "crates"):
                    embedded.add("/" + str(target.relative_to(root)))
        self.assertIn("/ui/src/lib/api/scriptCryptoVectors.json", embedded)
        lint = (root / ".github/workflows/ci.yml").read_text().split("\n  rust-lint:\n", 1)[1]
        entries = lint.split("sparse-checkout: |\n", 1)[1].split("\n\n", 1)[0].split()
        for path in sorted(embedded):
            self.assertTrue(any(path == e or (e.endswith("/") and path.startswith(e)) for e in entries),
                            f"the lint job does not check out {path}")

    def test_contracts_are_code_and_rust(self) -> None:
        r = route(["docs/contracts/api.md"])
        self.assertTrue(r["rust"] and r["code"])

    def test_forge_toolchain_runs_no_otto_gates(self) -> None:
        r = route(["forge/forge/cli.py", "forge/bin/forge-voice", "forge/docs/voice.md"])
        self.assertEqual((r["rust"], r["code"], r["plugin"], r["desktop"]), (False, False, False, False))

    def test_unknown_top_level_paths_fail_open(self) -> None:
        r = route(["newdir/thing.toml"])
        self.assertTrue(r["rust"] and r["code"])

    def test_desktop_embedded_inputs_route_and_invalidate_both_mac_caches(self) -> None:
        workflow = (Path(__file__).resolve().parents[1] / ".github/workflows/macos.yml").read_text()
        pull, push = workflow.split("\n  push:\n", 1)
        push = push.split("\n  schedule:\n", 1)[0]
        sparse = workflow.split("sparse-checkout: |\n", 1)[1].split("\n\n", 1)[0].split()
        keys = re.findall(r"^ +key: ((?:nextest-mac-desktop-|cargo-full-.*?-desktop-).*)$", workflow, re.M)
        self.assertEqual(len(keys), 4, "restore and save keys for desktop nextest and Cargo")
        for path in ("ui/public/file-preview.html", "ui/public/room-recap-worklet.js",
                     "apps/desktop/src-tauri/release-identity.json"):
            with self.subTest(path=path):
                r = route([path])
                self.assertTrue(r["desktop"] and r["code"])
                trigger = "apps/desktop/**" if path.startswith("apps/desktop/") else path
                for event in (pull, push):
                    self.assertIn(f"- '{trigger}'", event)
                self.assertTrue(any("/" + path == entry or (entry.endswith("/") and ("/" + path).startswith(entry))
                                    for entry in sparse), f"missing checkout input {path}")
                for key in keys:
                    self.assertIn(f"'{path}'", key)
        self.assertFalse(route(["ui/public/unrelated.js"])["desktop"])

    def test_plugin_and_desktop_routes(self) -> None:
        self.assertTrue(route(["examples/plugins/team-performance/server.js"])["plugin"])
        self.assertTrue(route(["ui/src/lib/tokens.css"])["plugin"])
        r = route(["apps/desktop/src-tauri/src/main.rs"])
        self.assertTrue(r["desktop"])
        self.assertFalse(r["daemon"])
        self.assertFalse(r["rust"])

    def test_db_ui_route_adds_the_db_specs_only_for_db_paths(self) -> None:
        for p in ["ui/src/modules/database/ErrorPanel.svelte", "ui/src/lib/database/sql-util.ts",
                  "ui/src/lib/stores/database/queryRuns.svelte.ts", "ui/e2e/desktop-db-error-panel.spec.ts",
                  "ui/e2e/db-mock.ts", "ui/e2e/gate-specs.ts"]:
            self.assertTrue(route([p])["db_ui"], p)
        for p in ["ui/src/modules/git/GitTabs.svelte", "crates/otto-dbviewer/src/lib.rs", "ui/e2e/desktop-shell.spec.ts"]:
            self.assertFalse(route([p])["db_ui"], p)

    def test_empty_diff_runs_everything(self) -> None:
        self.assertTrue(all(route([]).values()))


if __name__ == "__main__":
    unittest.main()
