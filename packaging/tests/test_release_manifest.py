"""release-manifest.py: version gate, CHANGELOG notes, latest.json (no network, no signing)."""
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "packaging/release-manifest.py"

CHANGELOG = """# Changelog

### What's new in 0.5.4

- **Updates.** Otto checks for a new release.

### What's new in 0.5.5

#### 0.5.5-rc.2

- **Badges.** The sidebar counts what runs.

#### 0.5.5-rc.1

- **Tabs.** Detail panes underline their tabs.

### What's new in 0.5.3

- Older notes.
"""


def run(*args, cwd):
    return subprocess.run(["python3", "-I", str(SCRIPT), *args], cwd=cwd, capture_output=True, text=True)


class ReleaseManifest(unittest.TestCase):
    def tree(self, root, version="0.5.4", desktop=None, conf=None):
        (root / "crates/ottod").mkdir(parents=True)
        (root / "apps/desktop/src-tauri").mkdir(parents=True)
        (root / "crates/ottod/Cargo.toml").write_text(f'[package]\nname = "ottod"\nversion = "{version}"\n')
        (root / "apps/desktop/src-tauri/Cargo.toml").write_text(f'[package]\nname = "otto-desktop"\nversion = "{desktop or version}"\n')
        (root / "apps/desktop/src-tauri/desktop.json").write_text(json.dumps({"version": conf or version}))
        (root / "CHANGELOG.md").write_text(CHANGELOG)

    def test_version_gate_accepts_matching_tag_and_prints_version(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d))
            r = run("check-version", "v0.5.4", cwd=d)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), "0.5.4")

    def test_version_gate_names_every_file_that_disagrees(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d), desktop="0.5.3", conf="0.5.2")
            r = run("check-version", "v0.5.4", cwd=d)
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("apps/desktop/src-tauri/Cargo.toml has 0.5.3", r.stderr)
            self.assertIn("apps/desktop/src-tauri/desktop.json has 0.5.2", r.stderr)

    def test_version_gate_rejects_a_tag_that_is_not_semver(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d))
            for tag in ("0.5.4", "v0.5", "latest", "v2026.11.1-6x"):
                self.assertNotEqual(run("check-version", tag, cwd=d).returncode, 0, tag)

    def test_prerelease_tag_matches_its_full_version(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d), version="0.5.4-rc.1")
            r = run("check-version", "v0.5.4-rc.1", cwd=d)
            self.assertEqual((r.returncode, r.stdout.strip()), (0, "0.5.4-rc.1"), r.stderr)

    def test_notes_are_the_readme_section_of_that_version_only(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d))
            r = run("notes", "0.5.4", cwd=d)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout, "- **Updates.** Otto checks for a new release.\n")

    def test_candidate_notes_are_only_its_own_part(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d))
            r = run("notes", "0.5.5-rc.2", cwd=d)
            self.assertEqual((r.returncode, r.stdout), (0, "- **Badges.** The sidebar counts what runs.\n"), r.stderr)
            r = run("notes", "0.5.5-rc.1", cwd=d)
            self.assertEqual((r.returncode, r.stdout), (0, "- **Tabs.** Detail panes underline their tabs.\n"), r.stderr)

    def test_final_notes_are_every_candidate_part_of_the_section(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d))
            r = run("notes", "0.5.5", cwd=d)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertIn("Badges", r.stdout)
            self.assertIn("Tabs", r.stdout)
            self.assertNotIn("Older notes", r.stdout)

    def test_a_candidate_without_its_own_part_fails(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d))
            for v in ("0.5.5-rc.3", "0.5.4-rc.2"):
                r = run("notes", v, cwd=d)
                self.assertNotEqual(r.returncode, 0, v)
                self.assertIn(f"#### {v}", r.stderr)
                self.assertEqual(r.stdout, "")

    def test_missing_notes_fail(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d))
            r = run("notes", "0.9.0", cwd=d)
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("What's new in 0.9.0", r.stderr)

    def test_latest_json_has_the_updater_schema(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.tree(root)
            (root / "a.sig").write_text("dW50cnVzdGVk\n")
            r = run("latest-json", "0.5.4", "a.sig",
                    "https://github.com/o/r/releases/download/v0.5.4/Otto_0.5.4_aarch64.app.tar.gz", cwd=d)
            self.assertEqual(r.returncode, 0, r.stderr)
            m = json.loads(r.stdout)
            self.assertEqual(sorted(m), ["notes", "platforms", "pub_date", "version"])
            self.assertEqual(m["version"], "0.5.4")
            self.assertEqual(m["notes"], "- **Updates.** Otto checks for a new release.")
            self.assertRegex(m["pub_date"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
            self.assertEqual(m["platforms"], {"darwin-aarch64": {
                "signature": "dW50cnVzdGVk",
                "url": "https://github.com/o/r/releases/download/v0.5.4/Otto_0.5.4_aarch64.app.tar.gz"}})

    def test_latest_json_refuses_a_non_github_https_url(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.tree(root)
            (root / "a.sig").write_text("x")
            for url in ("http://github.com/o/r/a.tar.gz", "https://example.com/a.tar.gz"):
                self.assertNotEqual(run("latest-json", "0.5.4", "a.sig", url, cwd=d).returncode, 0, url)

    def test_requirement_per_binary_from_the_identity_file(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.tree(root)
            (root / "apps/desktop/src-tauri/release-identity.json").write_text(json.dumps(
                {"signingIdentity": "Otto Release Signing", "acceptedLeaves": ["aa11", "bb22"]}))
            r = run("requirement", "ottod", cwd=d)
            self.assertEqual(r.stdout.strip(),
                             'identifier "ottod" and (certificate leaf = H"aa11" or certificate leaf = H"bb22")')
            self.assertEqual(run("identity", cwd=d).stdout.strip(), "Otto Release Signing")
            (root / "apps/desktop/src-tauri/release-identity.json").write_text(json.dumps(
                {"signingIdentity": "Developer ID Application: A (ABCDE12345)", "acceptedTeams": ["ABCDE12345"]}))
            self.assertEqual(run("requirement", "ottod", cwd=d).stdout.strip(),
                             'identifier "ottod" and ((anchor apple generic'
                             ' and certificate 1[field.1.2.840.113635.100.6.2.6] exists'
                             ' and certificate leaf[field.1.2.840.113635.100.6.1.13] exists'
                             ' and certificate leaf[subject.OU] = "ABCDE12345"))')

    def jobs(self):
        """release.yml's jobs by name (the text of each job block)."""
        wf = (REPO / ".github/workflows/release.yml").read_text()
        parts = re.split(r"^  ([a-z][a-z-]*):\n", wf.split("\njobs:\n", 1)[1], flags=re.M)
        return wf, dict(zip(parts[1::2], parts[2::2]))

    def test_sign_job_runs_no_fetched_code_and_pins_actions(self):
        wf, jobs = self.jobs()
        sign = jobs["sign"]
        self.assertNotIn("npx", sign)
        self.assertNotIn("setup-node", sign)
        self.assertNotIn("npx", (REPO / "packaging/release-artifacts.sh").read_text())
        self.assertNotIn("npm ", sign)
        self.assertIn("working-directory: packaging/signer", sign)
        self.assertIn("cargo test --locked --release", sign)
        self.assertLess(sign.index("cargo build --locked --release"), sign.index("secrets."))
        self.assertNotIn("cargo ", sign[sign.index("secrets."):])
        for uses in re.findall(r"uses: (\S+)", wf):
            self.assertRegex(uses, r"@[0-9a-f]{40}$", uses)
        # The signer comes from a committed lockfile, pinned to one version.
        lock = (REPO / "packaging/signer/Cargo.lock").read_text().split("[[package]]")[1:]
        self.assertGreater(len(lock), 1)
        for package in lock:
            if 'name = "otto-release-signer"' not in package:
                self.assertIn('source = "registry+', package)
                self.assertRegex(package, r'checksum = "[a-f0-9]{64}"')

    def test_release_workflow_gates_tag_ci_and_cleans_secrets(self):
        _, jobs = self.jobs()
        gate, build, sign = jobs["ci-gate"], jobs["build"], jobs["sign"]
        self.assertIn("--branch main --event push", gate)
        self.assertIn("git/ref/tags/$TAG", gate)
        self.assertIn(r"^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$", gate)
        self.assertIn("check-release-config", build)
        self.assertIn("check-release-config", sign)
        self.assertIn("umask 077", sign)
        cleanup = sign.split("if: always()")[1]
        self.assertIn("release.p12", cleanup.split("- name:")[0])
        self.assertIn("notary.p8", cleanup.split("- name:")[0])
        # The keychain is gone before the update key is used.
        self.assertLess(sign.index("delete-keychain"), sign.index("TAURI_SIGNING_PRIVATE_KEY"))

    def test_release_workflow_keeps_secrets_in_the_approved_sign_job(self):
        wf, jobs = self.jobs()
        for name, job in jobs.items():
            if name != "sign":
                self.assertNotIn("secrets.", job, f"{name}: secrets only in the sign job")
                self.assertNotIn("environment:", job, name)
        self.assertIn("environment: release", jobs["sign"])
        self.assertNotIn("@tauri-apps", wf)
        pkg = (REPO / "packaging/signer/Cargo.toml").read_text()
        self.assertRegex(pkg, r'minisign = "=[0-9]+\.[0-9]+\.[0-9]+"')
        script = (REPO / "packaging/release-artifacts.sh").read_text()
        self.assertIn('/signer/target/release/otto-release-signer" sign "$VERSION" "$TAR"', script)
        self.assertIn("OTTO_UPDATE_KEY_PASSWORD:", jobs["sign"])

    def test_release_workflow_builds_only_the_pushed_tag_and_writes_no_cache(self):
        # CodeQL actions/cache-poisoning: a run on a chosen ref must not be able
        # to run that ref's code where it could write a cache trusted runs read.
        wf, jobs = self.jobs()
        on = wf.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        self.assertEqual(re.findall(r"^  (\w+):", on, flags=re.M), ["push"], "tag push is the only trigger")
        self.assertNotIn("inputs.", wf)
        for cache in ("actions/cache", "rust-cache", "cache:", "cache-dependency-path"):
            self.assertNotIn(cache, wf, cache)
        checkouts = re.findall(r"uses: actions/checkout@\S+.*\n((?:        .*\n)*)", wf)
        self.assertEqual(len(checkouts), len(re.findall(r"uses: actions/checkout@", wf)))
        for block in checkouts:
            self.assertIn("persist-credentials: false", block)
            self.assertNotIn("ref:", block, "check out the pushed tag itself, never a chosen ref")

    def test_release_workflow_permissions_are_minimal(self):
        wf, jobs = self.jobs()
        self.assertIn("\npermissions:\n  contents: read\n", wf)
        writers = [n for n, j in jobs.items() if "contents: write" in j]
        self.assertEqual(writers, ["publish"])
        self.assertIn("contents: read", jobs["build"])
        self.assertIn("contents: read", jobs["sign"])
        self.assertNotIn("actions/checkout", jobs["publish"], "the publishing job runs no repo code")

    def release_config(self, root, test=False, pubkey_id="0123456789ABCDEF"):
        import base64
        pub = base64.b64encode(f"untrusted comment: minisign public key: {pubkey_id}\nRWQ=\n".encode()).decode()
        (root / "apps/desktop/src-tauri/desktop.json").write_text(json.dumps(
            {"version": "0.5.4", "plugins": {"updater": {"pubkey": pub}}}))
        (root / "apps/desktop/src-tauri/release-identity.json").write_text(json.dumps(
            {"test": test, "signingIdentity": "Otto Release Signing", "acceptedLeaves": ["aa" * 20]}))

    def test_release_config_with_real_values_passes(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d))
            self.release_config(Path(d))
            r = run("check-release-config", cwd=d)
            self.assertEqual(r.returncode, 0, r.stderr)

    def test_a_test_identity_can_never_be_released(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d))
            self.release_config(Path(d), test=True)
            r = run("check-release-config", cwd=d)
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("TEST", r.stderr)

    def test_the_test_update_key_can_never_be_released(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d))
            self.release_config(Path(d), pubkey_id="287DEA2ED05D88F2")
            r = run("check-release-config", cwd=d)
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("TEST update key", r.stderr)

    def test_the_test_update_key_payload_is_refused_under_any_comment(self):
        import base64
        payload = "RWTyiF3QLup9KFyJGN8hznaMtX/zcuCEU/GZgVSIqZ5XDDir1/SNLm8G"
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.tree(root)
            for text in (f"untrusted comment: minisign public key: 0123456789ABCDEF\n{payload}\n",
                         f"untrusted comment: my release key\r\n {payload} \r\n"):
                self.release_config(root)
                conf = root / "apps/desktop/src-tauri/desktop.json"
                c = json.loads(conf.read_text())
                c["plugins"]["updater"]["pubkey"] = base64.b64encode(text.encode()).decode()
                conf.write_text(json.dumps(c))
                r = run("check-release-config", cwd=d)
                self.assertNotEqual(r.returncode, 0, text)
                self.assertIn("TEST update key", r.stderr)

    def test_the_test_key_id_is_refused_with_stray_whitespace(self):
        with tempfile.TemporaryDirectory() as d:
            self.tree(Path(d))
            self.release_config(Path(d), pubkey_id="287DEA2ED05D88F2 \r")
            self.assertNotEqual(run("check-release-config", cwd=d).returncode, 0)

    def test_the_test_leaf_is_refused_even_when_marked_not_test(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.tree(root)
            self.release_config(root)
            (root / "apps/desktop/src-tauri/release-identity.json").write_text(json.dumps(
                {"test": False, "signingIdentity": "Otto Release Signing",
                 "acceptedLeaves": ["aa" * 20, "E2FD4736E55446F39C4151E258A6F260B1AE40CC"]}))
            r = run("check-release-config", cwd=d)
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("TEST certificate", r.stderr)

    def test_signers_the_installed_app_would_drop_are_refused(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.tree(root)
            self.release_config(root)
            ident = root / "apps/desktop/src-tauri/release-identity.json"
            for signers in ({}, {"acceptedTeams": []}, {"acceptedTeams": ["abcde12345"]},
                            {"acceptedTeams": ["ABCDE1234"]}, {"acceptedLeaves": ["aa11"]},
                            {"acceptedTeams": ["ABCDE12345"], "acceptedLeaves": ["zz" * 20]}):
                ident.write_text(json.dumps({"test": False, "signingIdentity": "x", **signers}))
                r = run("check-release-config", cwd=d)
                self.assertNotEqual(r.returncode, 0, signers)
                self.assertIn("acceptedTeams", r.stderr)
            ident.write_text(json.dumps({"test": False, "signingIdentity": "x", "acceptedTeams": ["ABCDE12345"]}))
            self.assertEqual(run("check-release-config", cwd=d).returncode, 0)

    def test_the_repo_config_is_releasable(self):
        r = run("check-release-config", cwd=REPO)
        self.assertEqual(r.returncode, 0, r.stderr)

    def test_release_artifacts_refuses_a_test_config_before_signing_anything(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.tree(root)
            self.release_config(root, test=True)
            (root / "packaging").mkdir()
            for name in ("release-artifacts.sh", "release-manifest.py"):
                shutil.copy(REPO / "packaging" / name, root / "packaging" / name)
            r = subprocess.run(["bash", str(root / "packaging/release-artifacts.sh"), "bundle",
                                "/nonexistent/Otto.app", "0.5.4", "/nonexistent/out"],
                               capture_output=True, text=True)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("release-manifest:", r.stderr)
        self.assertNotIn("codesign", r.stderr)

    def test_the_repo_identity_file_is_well_formed(self):
        ident = json.loads((REPO / "apps/desktop/src-tauri/release-identity.json").read_text())
        self.assertTrue(ident["signingIdentity"])
        self.assertTrue(ident.get("acceptedLeaves") or ident.get("acceptedTeams"))
        for leaf in ident.get("acceptedLeaves", []):
            self.assertRegex(leaf, r"^[0-9a-f]{40}$")
        for team in ident.get("acceptedTeams", []):
            self.assertRegex(team, r"^[0-9A-Z]{10}$")


if __name__ == "__main__":
    unittest.main()
