"""Exercise branch policy against real Git changes."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


CHECK = Path(__file__).with_name("check-branch.py").resolve()


class BranchCheckTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.git("init", "-q")
        self.git("config", "user.name", "Test Author")
        self.git("config", "user.email", "test@example.org")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "core.hooksPath", str(self.root / "no-hooks"))
        self.migrations = self.root / "crates/otto-state/migrations"
        self.migrations.mkdir(parents=True)
        self.published = self.migrations / "0002_previous.sql"
        self.published.write_text("SELECT 1;\n")
        self.git("add", ".")
        self.git("commit", "-qm", "Published")
        self.base = self.git("rev-parse", "HEAD")

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, text=True).strip()

    def check(self):
        return subprocess.run(
            [sys.executable, str(CHECK), self.base],
            cwd=self.root, capture_output=True, text=True,
        )

    def test_edit_or_rename_published_migration_fails(self):
        self.published.write_text("SELECT 2;\n")
        result = self.check()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("published migration changed", result.stderr)
        renamed = self.published.with_name("0003_renamed.sql")
        self.published.rename(renamed)
        result = self.check()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("0002_previous.sql", result.stderr)
        renamed.unlink()
        self.published.write_text("SELECT 1;\n")
        self.assertEqual(self.check().returncode, 0)

    def test_new_migrations_must_have_unique_versions_after_the_base(self):
        backdated = self.migrations / "0001_backfilled.sql"
        backdated.touch()
        self.assertIn("greater than 2", self.check().stderr)
        backdated.unlink()
        latest = self.migrations / "0003_new.sql"
        latest.touch()
        self.assertEqual(self.check().returncode, 0)
        duplicate = self.migrations / "0003_duplicate.sql"
        duplicate.touch()
        self.assertIn("migration version 3 is reused", self.check().stderr)

    def test_flags_ai_attribution_but_allows_provider_names_and_human_credits(self):
        self.git("commit", "--allow-empty", "-qm", "fix(sessions): restore Codex titles",
                 "-m", "Co-authored-by: Claude Monet <reviewer@example.org>")
        self.assertEqual(self.check().returncode, 0)
        self.git("commit", "--allow-empty", "-qm", "chore: verify attribution",
                 "-m", "Co-Authored-By: Claude <noreply@anthropic.com>")
        result = self.check()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("remove AI attribution", result.stderr)
        self.git("commit", "--allow-empty", "-qm", "chore: verify generated footer",
                 "-m", "🤖 Generated with [OpenAI Codex](https://example.org)")
        result = self.check()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(result.stderr.count("remove AI attribution"), 2)


if __name__ == "__main__":
    unittest.main()
