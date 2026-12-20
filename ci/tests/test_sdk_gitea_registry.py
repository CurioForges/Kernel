import hashlib
import io
import json
from pathlib import Path
import struct
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import publish_sdk_gitea as gitea


class GiteaRegistryTests(unittest.TestCase):
    version = "0.1.0"
    tag = "v0.1.0"

    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.directory = Path(work.name)
        self.paths = {k: self.directory / v for k, v in gitea.names(self.version).items()}
        self.tar(self.paths["npm"], {"package/package.json":
                                    b'{"name":"atelier-sdk","version":"0.1.0"}'})
        self.tar(self.paths["cargo"], {
            "atelier-sdk-0.1.0/Cargo.toml": b"""
[package]
name = "atelier-sdk"
version = "0.1.0"
readme = "README.md"
[dependencies]
serde = { version = "1", features = ["derive"] }
[features]
default = []
""",
            "atelier-sdk-0.1.0/README.md": b"Released README",
        })
        with zipfile.ZipFile(self.paths["pypi"], "w") as wheel:
            wheel.writestr("atelier_sdk-0.1.0.dist-info/METADATA",
                           "Metadata-Version: 2.1\nName: atelier-sdk\nVersion: 0.1.0\n")
        for path in self.paths.values():
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            path.with_name(path.name + ".sha256").write_bytes(f"{digest}  {path.name}\n".encode("ascii"))

    @staticmethod
    def tar(path, files):
        with tarfile.open(path, "w:gz") as tar:
            for name, content in files.items():
                entry = tarfile.TarInfo(name)
                entry.size = len(content)
                tar.addfile(entry, io.BytesIO(content))

    def record(self, kind):
        path = self.paths[kind]
        return json.dumps([{"name": path.name, "size": path.stat().st_size,
                            "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}]).encode()

    def test_publish_uses_release_token_account(self):
        with patch.dict(gitea.os.environ, {"GITEA_PACKAGE_TOKEN": "test"}, clear=True), \
             patch.object(sys, "argv", ["publish_sdk_gitea.py", "publish", self.tag, str(self.directory)]), \
             patch.object(gitea, "check_tag"), \
             patch.object(gitea, "request", return_value=b'{"login":"publisher"}') as req, \
             patch.object(gitea, "publish") as publish:
            gitea.main()
            req.assert_called_once_with("/api/v1/user", "test")
            publish.assert_called_once_with(self.tag, self.directory, "test", "publisher")
            req.return_value = b'{}'
            with self.assertRaisesRegex(ValueError, "account login"):
                gitea.main()
            self.assertEqual(publish.call_count, 1)

    def test_cargo_metadata_and_unchanged_bytes(self):
        original = self.paths["cargo"].read_bytes()
        body = gitea.cargo_body(original, self.version)
        header, = struct.unpack("<I", body[:4])
        meta = json.loads(body[4:4 + header])
        self.assertEqual((meta["name"], meta["vers"], meta["readme"]),
                         ("atelier-sdk", self.version, "Released README"))
        self.assertEqual(meta["deps"][0]["registry"], gitea.CRATES_IO)
        self.assertEqual(meta["deps"][0]["features"], ["derive"])
        self.assertEqual(struct.unpack("<I", body[4 + header:8 + header]), (len(original),))
        self.assertEqual(body[8 + header:], original)
        with self.assertRaises(ValueError):
            gitea.cargo_body(original, "0.1.1")

    def test_asset_sidecar_and_canonical_download(self):
        root = f"/{gitea.REPO}/releases/download/{self.tag}/"
        files = {p.name: p.read_bytes() for p in self.directory.iterdir()}
        assets = [{"name": n, "browser_download_url": gitea.HOST + root + n, "size": len(data)}
                  for n, data in files.items()]
        release = dict(tag_name=self.tag, draft=False, prerelease=False, assets=assets)

        def route(path, _token):
            return files[path.removeprefix(root)] if path.startswith(root) else json.dumps(release).encode()

        with patch.object(gitea, "request", side_effect=route):
            dest = self.directory / "download"
            gitea.download(self.tag, dest, "test")
            self.assertEqual({p.name: p.read_bytes() for p in dest.iterdir()}, files)
            asset = next(a for a in assets if a["name"] == self.paths["pypi"].name)
            asset["browser_download_url"] = "https://example.invalid/wrong"
            with self.assertRaisesRegex(ValueError, "canonical asset"):
                gitea.download(self.tag, self.directory / "wrong", "test")

    def test_three_targets_read_after_write_and_no_duplicate_write(self):
        writes = set()

        def route(path, _token, *, upload=None, missing_ok=False):
            if upload is not None:
                self.assertEqual(path, gitea.PACKAGES + "/cargo/api/v1/crates/new")
                self.assertTrue(upload.endswith(self.paths["cargo"].read_bytes()))
                writes.add("cargo")
                return b'{"ok":true}'
            if path.endswith("?limit=1"):
                return b"[]"
            self.assertTrue(missing_ok)
            kind = path.split("/")[-4]
            return self.record(kind) if kind in writes else None

        with patch.object(gitea, "request", side_effect=route) as req, \
             patch.object(gitea, "publish_npm", side_effect=lambda *args: writes.add("npm")) as npm, \
             patch.object(gitea, "run_tool", side_effect=lambda *args: writes.add("pypi")) as twine:
            gitea.publish(self.tag, self.directory, "test", "tester")
            gitea.publish(self.tag, self.directory, "test", "tester")
            self.assertEqual(writes, set(self.paths))
            self.assertEqual(sum(a.kwargs.get("upload") is not None for a in req.call_args_list), 1)
            npm.assert_called_once()
            twine.assert_called_once()

    def test_conflicting_existing_asset_blocks_all_writes(self):
        def route(path, _token, *, upload=None, missing_ok=False):
            self.assertIsNone(upload)
            return b"[]" if path.endswith("?limit=1") or "/cargo/" in path else None

        with patch.object(gitea, "request", side_effect=route), \
             patch.object(gitea, "publish_npm") as npm, patch.object(gitea, "run_tool") as twine:
            with self.assertRaisesRegex(RuntimeError, "refusing replacement"):
                gitea.publish(self.tag, self.directory, "test", "tester")
            npm.assert_not_called()
            twine.assert_not_called()


if __name__ == "__main__":
    unittest.main()
