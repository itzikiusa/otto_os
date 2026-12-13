"""Offline release workflow replays. No GitHub API calls, signing credentials or installed app."""
from contextlib import redirect_stdout
from datetime import datetime, timezone
import importlib.util
import io
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import unittest
from unittest.mock import patch

PACKAGING = Path(__file__).resolve().parents[1]
WORKFLOW = (PACKAGING.parent / ".github/workflows/release.yml").read_text()


def module(name):
    spec = importlib.util.spec_from_file_location(name, PACKAGING / f"release-{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


monitor, profile, ui, update = map(module, ("monitor", "profile", "ui", "update-probe"))


class ReleaseOperations(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def test_preflight_blocks_both_cold_builds_before_compilation(self):
        for path in ("apps/desktop/src-tauri/Cargo.toml", "crates/ottod/Cargo.toml"):
            file = self.root / path
            file.parent.mkdir(parents=True)
            file.write_text('[package]\nversion = "1.2.3"\n')
        (self.root / "apps/desktop/src-tauri/tauri.conf.json").write_text('{"version":"1.2.3"}')
        (self.root / "packaging").mkdir()
        shutil.copy(PACKAGING / "release-manifest.py", self.root / "packaging")
        for job in ("build-app", "build-ottod"):
            block = WORKFLOW.split(f"\n  {job}:\n")[1].split("\n  build")[0]
            marker = "- name: Validate the tag and release notes before compilation"
            self.assertLess(block.index(marker), block.index("Install stable toolchain"))
            self.assertLess(block.index(marker), block.index("npm ci"))
            snippet = textwrap.dedent(block.split(marker + "\n        run: |\n")[1].split("\n\n")[0])
            for tag, notes, ok in [("v1.2.4", True, False), ("v1.2.3", False, False), ("v1.2.3", True, True)]:
                (self.root / "CHANGELOG.md").write_text("### What's new in 1.2.3\n\nReady\n" if notes else "none")
                result = subprocess.run(["bash", "-ec", snippet.replace("python3 ", '"$PYTHON" ') + "\ntouch compiled"],
                                        env={**os.environ, "PYTHON": sys.executable, "TAG": tag},
                                        cwd=self.root, capture_output=True)
                self.assertEqual(result.returncode == 0, ok, result.stderr)
                marker_path = self.root / "compiled"
                self.assertEqual(marker_path.exists(), ok)
                marker_path.unlink(missing_ok=True)

    def test_assembly_names_missing_and_changed_assets(self):
        self.assertEqual(WORKFLOW.count("release-ui.py record"), 2)
        self.assertLess(WORKFLOW.index("release-ui.py compare"), WORKFLOW.index("Assemble and pack"))
        dist = self.root / "dist"
        dist.mkdir()
        (dist / "index.html").write_text("otto")
        (dist / "main.js").write_text("one")
        (dist / "font.woff").write_bytes(b"font")
        for job in ("app", "ottod"):
            (self.root / f"{job}.json").write_text(json.dumps(ui.fingerprint(dist)))
        ui.compare(self.root)
        (dist / "main.js").write_text("two")
        (dist / "font.woff").unlink()
        (self.root / "app.json").write_text(json.dumps(ui.fingerprint(dist)))
        result = subprocess.run([sys.executable, ui.__file__, "compare", str(self.root)], capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"main.js", result.stderr)
        self.assertIn(b"font.woff", result.stderr)

    def test_draft_requires_the_tag_to_still_resolve_to_the_built_commit(self):
        publish = WORKFLOW.split("\n  publish:\n")[1]
        self.assertIn("permissions:\n      contents: write", publish)
        draft = textwrap.dedent(publish.split("- name: Create the draft release")[1].split("run: |\n")[1])
        (self.root / "dist").mkdir()
        # Use shell builtins only. The real GitHub CLI cannot be reached.
        stub = r"""
        gh() {
          if [[ "$*" == 'api repos/owner/repo/commits/v1.2.3 --jq .sha' ]]; then
            [[ "$RESULT" != unavailable ]] || return 1
            echo "$RESULT"
          elif [[ "$*" == 'release create v1.2.3 --repo owner/repo --draft --verify-tag '* ]]; then
            echo draft
          else
            return 2
          fi
        }
        """
        for result in ("built", "moved", "", "unavailable"):
            with self.subTest(result=result):
                env = dict(PATH="", RUNNER_TEMP=str(self.root), GITHUB_REPOSITORY="owner/repo",
                           TAG="v1.2.3", VERSION="1.2.3", GITHUB_SHA="built", RESULT=result)
                proc = subprocess.run(["/bin/bash", "-ec", stub + draft], env=env, capture_output=True)
                self.assertEqual(proc.returncode == 0, result == "built", proc.stderr)
                self.assertEqual(b"draft" in proc.stdout.splitlines(), result == "built")

    def test_same_source_and_runner_only_profile_excludes_arguments(self):
        units = [{"name": f"dep{i}", "version": "2", "duration": i, "features": ["not-public"]} for i in range(7)]
        units.append({"name": "ottod", "version": "1", "duration": 999})
        timing = self.root / "cargo-timing.html"
        timing.write_text("const UNIT_DATA = " + json.dumps(units) + ";")
        deps = profile.expensive_crates(timing)
        self.assertEqual(deps, [(f"dep{i} 2", i) for i in [6, 5, 4, 3, 2]])
        reports = []
        for attempt in range(3):
            report = dict(run=attempt, runner=["Darwin", "arm64", "macos", "1"], commit="a",
                          dependencies_seconds=deps, wall_seconds=1234, peak_child_mib=345, link_seconds=5)
            path = self.root / f"{attempt}.json"
            path.write_text(json.dumps(report))
            reports.append(path)
            self.assertNotIn("not-public", profile.render(report))
        with redirect_stdout(io.StringIO()) as rendered:
            profile.compare(reports)
        self.assertEqual(rendered.getvalue().count("Cold daemon build"), 3)
        with self.assertRaises(SystemExit):
            profile.compare([reports[0]] * 3)
        for key in ("commit", "runner"):
            path.write_text(json.dumps({**report, key: "other"}))
            with self.assertRaises(SystemExit):
                profile.compare(reports)
        self.assertIn("cargo rustc --timings --profile dist", WORKFLOW)
        self.assertIn("otto-daemon-profile", WORKFLOW)

    def test_disposable_update_recovers_from_partial_and_bad_signature(self):
        # Ephemeral key generated in memory. Only the public half ever leaves node.
        bundle = self.root / "Otto.app/Contents"
        bundle.mkdir(parents=True)
        (bundle / "Info.plist").write_bytes(plistlib.dumps({"CFBundleShortVersionString": "1.2.3"}))
        name = "Otto_1.2.3_aarch64.app.tar.gz"
        with tarfile.open(self.root / name, "w:gz") as archive:
            archive.add(bundle.parent, arcname="Otto.app")
        public, signature = json.loads(subprocess.check_output(["node", "-e", r"""
            const crypto = require("node:crypto");
            const {publicKey,privateKey} = crypto.generateKeyPairSync('ed25519');
            const enc = x => Buffer.from(x).toString('base64');
            const pk = Buffer.from(publicKey.export({format:'jwk'}).x, 'base64url');
            const id = crypto.randomBytes(8);
            const header = (kind, bytes) => enc(Buffer.concat([Buffer.from(kind), id, bytes]));
            const dig = crypto.createHash('blake2b512').update(require('fs').readFileSync(process.argv[1])).digest();
            const sig = crypto.sign(null,dig,privateKey);
            const trusted = 'timestamp:123\tversion:1.2.3';
            const globalSig = crypto.sign(null,Buffer.concat([sig,Buffer.from(trusted)]),privateKey);
            console.log(JSON.stringify([
              enc('untrusted comment: fixture\n'+header('Ed',pk)+'\n'),
              enc('untrusted comment: fixture\n'+header('ED',sig)+'\ntrusted comment: '+trusted+'\n'+enc(globalSig)+'\n')
            ]));
        """, str(self.root / name)]))
        url = f"https://github.com/example/otto/releases/download/v1.2.3/{name}"
        platform = {"url": url, "signature": signature}
        (self.root / "latest.json").write_text(json.dumps({"version": "1.2.3", "platforms": {"darwin-aarch64": platform}}))
        args = self.root, "example/otto", "1.2.3", "1.2.2", public
        update.probe(*args)
        with self.assertRaises(ValueError):
            update.probe(self.root, "other/otto", *args[2:])
        with (self.root / name).open("ab") as stream:
            stream.write(b"corruption")
        with self.assertRaisesRegex(ValueError, "recovery failed"):
            update.probe(*args)


class ReleaseMonitor(unittest.TestCase):
    def setUp(self):
        self.run_record = dict(id=123, run_attempt=1, event="push", status="completed", conclusion="failure",
                               path=".github/workflows/release.yml", head_sha="abc", head_branch="v1.2.3")
        names = re.findall(r"^    name: (.*)$", WORKFLOW, re.M)
        self.jobs = [dict(id=i+1, name=name, run_id=123, run_attempt=1, head_sha="abc", status="completed",
                          conclusion="skipped", steps=[]) for i, name in enumerate(names)]
        self.jobs[0]["conclusion"] = self.jobs[2]["conclusion"] = "success"
        self.failed = self.jobs[1]
        self.failed.update(conclusion="failure", check_run_url="https://api.github.com/repos/a/b/check-runs/97")
        self.reason = "The job was not acquired by a hosted runner."
        self.posts = []
        self.sha = "abc"

    def api(self, path, post=False):
        if post:
            self.posts.append(path)
            return
        return {
            "check-runs/97": {"head_sha": "abc", "conclusion": "failure", "output": {"annotations_count": 1}},
            "check-runs/97/annotations": [{"message": self.reason}],
            "git/ref/tags/v1.2.3": {"object": {"type": "commit", "sha": self.sha}},
            "actions/runs/123": self.run_record,
            "actions/runs/123/attempts/1/jobs?per_page=100": {"jobs": self.jobs, "total_count": len(self.jobs)},
        }[path]

    def test_only_one_same_commit_runner_retry(self):
        self.assertTrue(monitor.retry(self.api, self.run_record, self.jobs))
        self.run_record["run_attempt"] = 2
        self.assertFalse(monitor.retry(self.api, self.run_record, self.jobs))
        self.assertEqual(self.posts, ["actions/jobs/2/rerun"])

    def test_watch_signals_failure_after_printing_the_final_report(self):
        for conclusion in ("success", "failure", "timed_out", "cancelled", None):
            run = dict(self.run_record, conclusion=conclusion)
            with self.subTest(conclusion=conclusion), patch.object(sys, "argv", ["monitor", "owner/repo", "123", "--watch"]), \
                    patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": ""}), \
                    patch.object(monitor, "snapshot", return_value=(run, [])), \
                    redirect_stdout(io.StringIO()) as text:
                if conclusion == "success":
                    monitor.main()
                else:
                    with self.assertRaises(SystemExit) as exit_status:
                        monitor.main()
                    self.assertEqual(exit_status.exception.code, 1)
                self.assertIn(conclusion or "completed", text.getvalue())

    def test_no_automatic_replay_of_build_failures_approvals_or_publication(self):
        for index, changes in [(1, {"steps": [{"name": "Test", "conclusion": "failure"}]}),
                               (1, {"runner_id": 7}), (4, {"status": "waiting"}), (4, {"conclusion": "failure"}),
                               (5, {"conclusion": "success"}), (0, {"conclusion": "failure"})]:
            jobs = [dict(j) for j in self.jobs]
            jobs[index].update(changes)
            self.assertFalse(monitor.retry(self.api, self.run_record, jobs))
        self.sha = "moved"
        self.assertFalse(monitor.retry(self.api, self.run_record, self.jobs))
        self.sha = "abc"
        self.reason = "The build timed out"
        self.assertFalse(monitor.retry(self.api, self.run_record, self.jobs))
        self.assertFalse(self.posts)

    def test_new_attempt_or_changed_job_during_preflight_blocks_post(self):
        def changed_job(path, post=False):
            result = self.api(path, post)
            if "/jobs?" in path:
                result["jobs"] = [dict(j, id=j["id"] + 10) for j in result["jobs"]]
            return result

        self.assertFalse(monitor.retry(changed_job, self.run_record, self.jobs))
        self.assertFalse(self.posts)

    def test_queue_and_build_and_notarization_have_separate_clocks(self):
        now = datetime(2026, 12, 12, 2, 0, 0, tzinfo=timezone.utc)
        created = "2026-12-12T01:20:00Z"
        queued = dict(name="Busy", status="queued", created_at=created)
        working = dict(name="Build", status="in_progress", created_at=created, started_at="2026-12-12T01:22:00Z",
                       steps=[dict(name="Build ottod", status="in_progress", started_at="2026-12-12T01:23:00Z")])
        text = monitor.summary(self.run_record, [queued, working], now)
        self.assertEqual(text.count("runner wait"), 1)
        self.assertNotIn("build ≥", text)
        self.assertIn("2m 0s | 01:22:00 | Build ottod | 01:23:00", text)
        working["steps"][0].update(started_at="2026-12-12T01:10:00Z")
        self.assertIn("build ≥", monitor.summary(self.run_record, [working], now))
        working["steps"][0].update(name="Sign and notarize")
        self.assertNotIn("notarization ≥", monitor.summary(self.run_record, [working], now))
        working["steps"][0].update(started_at="2026-12-12T00:30:00Z")
        self.assertIn("notarization ≥", monitor.summary(self.run_record, [working], now))
