import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from check_sdk_release import check_asset, check_tag, release_version
from publish_sdk_npm import TARGETS, ensure, integrity


class PackageRegistryTests(unittest.TestCase):
    def setUp(self):
        self.work = tempfile.TemporaryDirectory()
        self.addCleanup(self.work.cleanup)
        self.file = Path(self.work.name) / "package.tgz"
        self.registry, self.name = TARGETS["github"]
        self.version = "0.1.0"
        raw = json.dumps({"name": self.name, "version": self.version,
                          "publishConfig": {"registry": self.registry}}).encode("utf-8")
        with tarfile.open(self.file, "w:gz") as tar:
            info = tarfile.TarInfo("package/package.json")
            info.size = len(raw)
            tar.addfile(info, io.BytesIO(raw))
        self.expected = integrity(self.file.read_bytes())

    def apply(self, *replies):
        calls = []
        pending = iter(replies)

        def run(args):
            self.assertIn("--registry=" + self.registry, args)
            calls.append(args[0])
            status, reply = next(pending)
            return subprocess.CompletedProcess(args, status, json.dumps(reply), "")

        ensure(run, self.registry, self.name, self.version, self.file)
        self.assertIsNone(next(pending, None))
        return calls

    def test_same_bytes_retry_skips_write(self):
        self.assertEqual(self.apply((0, self.expected)), ["view"])

    def test_absent_then_post_checks_exact_bytes(self):
        absent = (1, {"error": {"code": "E404"}})
        self.assertEqual(self.apply(absent, (0, {}), (0, self.expected)),
                         ["view", "publish", "view"])
        self.assertEqual(self.apply(absent, (1, {}), (0, self.expected)),
                         ["view", "publish", "view"])

    def test_mismatch_and_auth_fail_closed(self):
        with self.assertRaisesRegex(RuntimeError, "refusing replacement"):
            self.apply((0, integrity(b"different")))
        with self.assertRaisesRegex(RuntimeError, "E401"):
            self.apply((1, {"error": {"code": "E401"}}))

    def test_tag_requires_registry_rollout_in_released_tree(self):
        repo = Path(self.work.name)
        def git(*args):
            return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()

        def release(version):
            (repo / "Cargo.toml").write_text(f'[package]\nversion = "{version}"\n', encoding="utf-8")
            git("add", "Cargo.toml")
            git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "-qm", version)
            git("-c", "tag.gpgSign=false", "tag", "v" + version)

        git("init", "-q")
        release("0.0.9")
        marker = repo / "ci" / "check_sdk_release.py"
        marker.parent.mkdir()
        marker.write_text("# rollout fixture\n", encoding="utf-8")
        git("add", "ci/check_sdk_release.py")
        release("0.1.0")
        approved = git("rev-parse", "HEAD")
        previous = Path.cwd()
        try:
            os.chdir(repo)
            with self.assertRaisesRegex(ValueError, "historical backfill is disabled"):
                check_tag("v0.0.9", "HEAD")
            self.assertEqual(check_tag("v0.1.0", "HEAD"), approved)
        finally:
            os.chdir(previous)

    def test_tag_and_asset_sidecar_fail_closed(self):
        self.assertEqual(release_version("v0.1.0"), "0.1.0")
        for value in ("v0.01.0", "v0.1.0-rc1", "master", "v0.1.0/path"):
            with self.assertRaises(ValueError):
                release_version(value)
        data = self.file.read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        sidecar = self.file.with_name(self.file.name + ".sha256")
        sidecar.write_text(f"{digest}  {self.file.name}\n", encoding="ascii")
        self.assertEqual(check_asset(self.file), digest)
        self.file.write_bytes(data + b"modified")
        with self.assertRaisesRegex(SystemExit, "checksum mismatch"):
            check_asset(self.file)


if __name__ == "__main__":
    unittest.main()
