"""Local fixture: no network, worktree writes, real tag, or release workflow."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("docs_snapshot.py").resolve()


class SnapshotTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.env = os.environ | {"GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
        # Fixture repository owns its branch; do not inherit the outer PR branch.
        self.env.pop("GITHUB_HEAD_REF", None)
        self.git("init", "-q")
        self.git("config", "user.email", "docs-fixture@example.invalid")
        self.git("config", "user.name", "Docs fixture")
        self.git("config", "core.autocrlf", "false")
        self.write("Cargo.toml", '[package]\nname = "fixture"\nversion = "0.1.0"\n')
        self.write("docs/current/README.md", "# Fixture reference\n")
        self.write("docs/current/pages.json", '[["Start","index","Index","README.md"]]\n')
        (self.root / "docs/versions").mkdir()
        self.git("add", ".")
        self.git("commit", "-qm", "Fixture base")

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.root, env=self.env,
                              capture_output=True, text=True, check=True).stdout

    def write(self, path, text):
        p = self.root / path
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8", newline="\n")

    def snap(self, *args, fail=False, reason=None):
        result = subprocess.run([sys.executable, str(SCRIPT), *args], cwd=self.root,
                                env=self.env, capture_output=True, text=True)
        if fail:
            self.assertNotEqual(result.returncode, 0, result.stdout)
            if reason:
                self.assertIn(reason, result.stderr)
        else:
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def prepare_release(self):
        self.write("docs/current/untracked.md", "# Must not leak into release\n")
        self.snap("create", "v0.1.0")
        self.git("add", "docs/versions")
        self.git("commit", "-qm", "Fixture release")
        self.git("tag", "-a", "v0.1.0", "-m", "Fixture tag")

    def test_release_copies_original_and_cannot_overwrite(self):
        self.prepare_release()
        self.write("docs/current/README.md", "# Unreleased update\n")
        self.snap("verify", "v0.1.0")
        self.snap("create", "v0.1.0", fail=True, reason="Refusing to overwrite")
        self.snap("create", "v0.1.1", fail=True, reason="match the kernel release version")
        self.snap("guard", "HEAD")
        self.assertEqual((self.root / "docs/versions/v0.1.0/source/README.md").read_bytes(),
                         b"# Fixture reference\n")

    def test_guard_rejects_new_deleted_or_modified_archive(self):
        self.prepare_release()
        archive = "docs/versions/v0.1.0/source/README.md"
        self.write(archive, "# Changed history\n")
        self.snap("guard", "HEAD", fail=True, reason=archive)
        self.snap("verify", "v0.1.0", fail=True, reason="Snapshot differs")
        self.git("restore", archive)
        (self.root / archive).rename(self.root / "docs/current/renamed.md")
        self.snap("guard", "HEAD", fail=True, reason=archive)
        self.git("restore", archive)
        self.write("docs/versions/v0.1.1/README.md", "# Unexpected archive\n")
        self.snap("guard", "HEAD", fail=True, reason="docs/versions/v0.1.1/README.md")

    def test_new_release_snapshot_before_public_tag(self):
        self.prepare_release()
        base = self.git("rev-parse", "HEAD").strip()
        self.write("Cargo.toml", '[package]\nname = "fixture"\nversion = "0.1.1"\n')
        self.write("docs/current/README.md", "# Updated reference\n")
        self.git("add", "Cargo.toml", "docs/current/README.md")
        self.git("commit", "-qm", "Prepare release documentation")
        self.snap("create", "v0.1.1")
        self.git("add", "docs/versions/v0.1.1")
        self.git("commit", "-qm", "Release snapshot")
        self.snap("guard", base)
        self.write("docs/versions/v0.1.1/source/README.md", "# Inaccurate\n")
        self.snap("guard", base, fail=True, reason="Snapshot differs")
        self.git("restore", "docs/versions/v0.1.1/source/README.md")
        self.write("docs/versions/v0.1.0/source/README.md", "# Altered old snapshot\n")
        self.snap("guard", base, fail=True, reason="Normal pull requests cannot modify frozen docs")

    def test_only_untagged_release_branch_can_refresh_prepared_snapshot(self):
        self.snap("create", "v0.1.0")
        self.git("add", "docs/versions")
        self.git("commit", "-qm", "Prepare candidate")
        base = self.git("rev-parse", "HEAD").strip()
        self.write("docs/current/README.md", "# Changed candidate docs\n")
        self.git("add", "docs/current")
        self.git("commit", "-qm", "Revise documentation")
        self.snap("refresh", "v0.1.0", fail=True, reason="Refusing to overwrite")
        self.git("checkout", "-qb", "release/v0.1.0")
        self.snap("refresh", "v0.1.0")
        self.git("add", "docs/versions")
        self.git("commit", "-qm", "Refresh untagged snapshot")
        self.snap("guard", base)
        self.git("tag", "v0.1.0")
        self.snap("refresh", "v0.1.0", fail=True, reason="Refusing to overwrite")
        self.snap("guard", base, fail=True, reason="Normal pull requests cannot modify frozen docs")

    def test_manifest_is_checked_against_tag(self):
        self.prepare_release()
        self.write("docs/versions/v0.1.0/pages.json", '[["Start","index","Renamed","README.md"]]\n')
        self.snap("verify", "v0.1.0", fail=True, reason="Changed page manifest")


if __name__ == "__main__":
    unittest.main()
