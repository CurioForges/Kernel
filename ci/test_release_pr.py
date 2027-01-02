"""Local release orchestration tests: no network, publishing, or real tags."""
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import release_pr as release
import gitea_release_mirror as gitea
from github_distribution import PLATFORMS, runtime_name, verify_files

TAG = "v0.1.2"
HEAD = "a" * 40
TREE = "b" * 40
MERGE = "c" * 40


class ReleaseCandidateTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.candidate = self.root / "candidate"
        packages = self.candidate / "packages"
        packages.mkdir(parents=True)
        self.evidence = self.root / "evidence"
        for platform in PLATFORMS:
            name = runtime_name(TAG[1:], platform)
            (packages / name).write_bytes(platform.encode())
            report = self.evidence / f"native-{platform}" / "report.json"
            report.parent.mkdir(parents=True)
            report.write_text(json.dumps({"revision": HEAD, "platform": platform, "profile": "full",
                                          "artifacts": {name: release.digest(packages / name)}}))
        self.gate = self.root / "gate.json"
        self.gate.write_text(json.dumps({"revision": HEAD, "passed": True}))
        self.args = SimpleNamespace(tag=TAG, pr=166, run=100, attempt=1, directory=self.candidate,
                                    gate=self.gate, evidence=self.evidence)
        self.expected = release.identity(TAG, HEAD, 166, 100, 1)

    def build(self):
        with patch.object(release, "validate_version", return_value=TAG[1:]), patch.object(
                release, "git", side_effect=[HEAD, TREE]):
            release.candidate(self.args)

    def test_release_branch(self):
        self.assertEqual(release.tag_from_branch("release/v0.1.2"), TAG)
        for invalid in ("master", "release/v0.1.2-extra", "release/0.1.2", "feature/v0.1.2"):
            with self.assertRaises(ValueError):
                release.tag_from_branch(invalid)

    def test_exact_tested_archive_and_identity(self):
        self.build()
        proof = release.verified_manifest(self.candidate, self.expected, TREE)
        self.assertEqual(set(proof["files"]), {p.name for p in (self.candidate / "packages").iterdir()})
        verify_files(TAG[1:], self.candidate / "packages")
        with self.assertRaisesRegex(ValueError, "merged tree"):
            release.verified_manifest(self.candidate, self.expected, MERGE)
        with self.assertRaisesRegex(ValueError, "identity"):
            release.verified_manifest(self.candidate, self.expected | {"pr": 999}, TREE)

    def test_unaccepted_gate_and_modified_native_archive(self):
        self.gate.write_text(json.dumps({"revision": HEAD, "passed": False}))
        with self.assertRaisesRegex(ValueError, "full native gate"):
            self.build()
        self.gate.write_text(json.dumps({"revision": HEAD, "passed": True}))
        (self.candidate / "packages" / runtime_name(TAG[1:], "linux-x86_64")).write_bytes(b"wrong")
        with self.assertRaisesRegex(ValueError, "tested archive"):
            self.build()
        self.assertFalse((self.candidate / "manifest.json").exists())

    def test_refuse_repacked_candidate_even_with_rewritten_sidecar(self):
        self.build()
        packages = self.candidate / "packages"
        name = runtime_name(TAG[1:], "windows-x86_64")
        (packages / name).write_bytes(b"replacement")
        for path in packages.iterdir():
            if path.name.endswith(".sha256") or path.name == "SHA256SUMS.txt":
                path.unlink()
        verify_files(TAG[1:], packages, write=True)
        with self.assertRaisesRegex(ValueError, "bytes changed"):
            release.verified_manifest(self.candidate, self.expected, TREE)

    def test_resolve_only_merged_release_pr_and_retained_gate(self):
        pr = {"merged": True, "base": {"ref": "master", "repo": {"full_name": release.REPO}},
              "head": {"ref": "release/" + TAG, "sha": HEAD, "repo": {"full_name": release.REPO}},
              "merge_commit_sha": MERGE}
        run = {"id": 100, "head_sha": HEAD, "head_branch": "release/" + TAG, "event": "pull_request",
               "head_repository": {"full_name": release.REPO}, "status": "completed", "conclusion": "success",
               "run_attempt": 1}
        artifact = {"name": f"release-candidate-{HEAD}-1", "expired": False}
        output = self.root / "outputs"
        with patch.dict(os.environ, {"GITHUB_OUTPUT": str(output)}), patch.object(
                release, "gh", side_effect=[pr, {"workflow_runs": [run]}, {"artifacts": [artifact]}]):
            release.resolve(166)
        self.assertIn(f"merge={MERGE}", output.read_text())
        with patch.object(release, "gh", return_value=pr | {"merged": False}):
            with self.assertRaisesRegex(ValueError, "not a merged"):
                release.resolve(166)
        with patch.object(release, "gh", side_effect=[pr, {"workflow_runs": [run]},
                          {"artifacts": [artifact | {"expired": True}]}]):
            with self.assertRaisesRegex(ValueError, "no successful"):
                release.resolve(166)


class MirrorTests(unittest.TestCase):
    def test_public_download_inventory_does_not_require_api_credentials(self):
        with patch.object(gitea, "git", return_value="release notes"):
            release = gitea.published_github(TAG)
        expected = {runtime_name(TAG[1:], p) for p in PLATFORMS}
        expected |= {n + ".sha256" for n in expected} | {"SHA256SUMS.txt"}
        self.assertEqual({a["name"] for a in release["assets"]}, expected)
        self.assertTrue(all(a["browser_download_url"] == f"{gitea.UPSTREAM}/releases/download/{TAG}/{a['name']}" for a in release["assets"]))

    def test_mirror_uses_only_exact_published_archive_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp)
            for platform in PLATFORMS:
                (source / runtime_name(TAG[1:], platform)).write_bytes(platform.encode())
            verify_files(TAG[1:], source, write=True)
            assets = [{"name": p.name, "browser_download_url": p.name} for p in source.iterdir()]
            info = {"draft": True, "id": 5, "assets": []}
            publication = {"name": "release", "body": "notes", "assets": assets}
            uploaded = []
            def download(url, destination, token=None):
                destination.write_bytes((source / url).read_bytes())
            def upload(existing, files):
                self.assertEqual(existing, info)
                uploaded.extend(path.name for path in files)
                self.assertEqual({path.name: path.read_bytes() for path in files},
                                 {p.name: p.read_bytes() for p in source.iterdir()})
            def request(method, path, payload=None):
                if method == "POST":
                    return info
                if method == "GET":
                    return {**info, "assets": assets}
                self.assertEqual((method, path, payload), ("PATCH", "/releases/5", {"draft": False}))
                return {**info, "draft": False}
            with patch.object(gitea, "published_github", return_value=publication), patch.object(
                    gitea, "git", side_effect=["", HEAD, HEAD + " refs/tags/" + TAG, HEAD, ""]), patch.object(
                    gitea.subprocess, "run"), patch.object(gitea, "download", side_effect=download), patch.object(
                    gitea, "find", side_effect=[{"commit": {"sha": HEAD}}, None]), patch.object(
                    gitea, "request", side_effect=request) as api, patch.object(gitea, "upload", side_effect=upload), patch.dict(
                    os.environ, {"GITEA_TOKEN": "fixture-only-token"}):
                gitea.mirror(TAG)
                self.assertEqual(set(uploaded), {p.name for p in source.iterdir()})
                self.assertEqual(api.call_count, 3)

    def test_mirror_rejects_unexpected_inventory_before_publication(self):
        with patch.object(gitea, "published_github", return_value={"assets": [{"name": "../bad"}]}), patch.object(
                gitea, "git", side_effect=["", HEAD, HEAD + " refs/tags/" + TAG, HEAD]), patch.object(
                gitea.subprocess, "run"), patch.object(gitea, "request") as api:
            with self.assertRaisesRegex(ValueError, "unexpected GitHub"):
                gitea.mirror(TAG)
            api.assert_not_called()


if __name__ == "__main__":
    unittest.main()
