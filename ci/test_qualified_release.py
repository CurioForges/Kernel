import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import qualified_release as release
from github_distribution import payload_names, runtime_name, sdk_names

VERSION = "1.2.3"
TREE = "a" * 40


class PromotionTest(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.evidence = self.root / "evidence"
        self.out = self.root / "out"
        for lane, platform in release.RELEASE_LANES.items():
            report = self.evidence / f"native-{lane}"
            candidate = report / "candidate"
            candidate.mkdir(parents=True)
            name = runtime_name(VERSION, platform)
            archive = candidate / name
            archive.write_text(lane)
            sdk_hashes = {}
            if lane == "linux-x64":
                for sdk in sdk_names(VERSION):
                    (candidate / sdk).write_text(sdk)
                    sdk_hashes[sdk] = release.sha256(candidate / sdk)
            (report / "result.json").write_text(json.dumps({
                "binary_sha256": lane, "checks": {"runtime-bundle": {"status": "passed"}},
            }))
            (report / "runtime-bundle.log").write_text("cargo fixture\n" + json.dumps({
                "binary_sha256": lane, "archive": name, "sha256": release.sha256(archive),
                "sdk_sha256": sdk_hashes,
            }) + "\n")

    def collect(self):
        release.collect(self.evidence, self.out, VERSION, TREE, 20, 2)

    def test_promotion_keeps_every_archive_byte(self):
        self.collect()
        release.verify(self.out, VERSION, TREE, 20, 2)
        with patch.object(release, "urlopen", side_effect=lambda url, **_: io.BytesIO(
                (self.out / url.rsplit("/", 1)[-1]).read_bytes())):
            mirrored = self.root / "mirrored"
            release.fetch(mirrored, VERSION, TREE)
        for file in self.out.iterdir():
            self.assertEqual(file.read_bytes(), (mirrored / file.name).read_bytes())

    def test_refuses_changed_tree_run_attempt_and_asset(self):
        self.collect()
        for args in (("b" * 40, 20, 2), (TREE, 21, 2), (TREE, 20, 3)):
            with self.assertRaisesRegex(ValueError, "Qualification receipt"):
                release.verify(self.out, VERSION, *args)
        name = payload_names(VERSION)[0]
        (self.out / name).write_text("changed")
        with self.assertRaisesRegex(SystemExit, "checksum mismatch"):
            release.verify(self.out, VERSION, TREE)

    def test_collect_refuses_failed_report(self):
        report = self.evidence / "native-linux-x64" / "result.json"
        data = json.loads(report.read_text())
        data["checks"]["runtime-bundle"]["status"] = "failed"
        report.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "no accepted runtime"):
            self.collect()

    def test_collect_refuses_changed_archive(self):
        item = next((self.evidence / "native-windows-x64" / "candidate").iterdir())
        item.write_text("changed")
        with self.assertRaisesRegex(ValueError, "retained asset differs"):
            self.collect()
