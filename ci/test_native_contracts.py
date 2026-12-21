import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

import native_contracts as native
import native_linux_libraries as loader


class NativeGateTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.output = Path(directory.name)
        self.lane = "linux-x64"
        self.revision = "f" * 40
        self.record = {
            "schema": 1, "lane": self.lane, "profile": "basic", "native": True,
            "revision": self.revision, "binary_sha256": "a" * 64,
            "checks": {name: {"status": "passed"} for name in native.checks(self.lane, "basic")},
        }
        self.file = self.output / "native-linux-x64" / "result.json"
        self.file.parent.mkdir()

    def gate(self, *, write=True, jobs="success", lanes=None):
        if write:
            self.file.write_text(json.dumps(self.record), encoding="utf-8")
        with contextlib.redirect_stdout(io.StringIO()):
            return native.gate(SimpleNamespace(
                lanes=json.dumps(lanes if lanes is not None else [self.lane]),
                revision=self.revision, profile="basic", output=self.output, jobs=jobs))

    def test_same_revision_and_every_check_passed(self):
        self.assertEqual(self.gate(), 0)

    def test_missing_or_cancelled_runner(self):
        self.assertEqual(self.gate(write=False), 1)
        self.assertEqual(self.gate(jobs="cancelled"), 1)
        self.assertEqual(self.gate(lanes=[self.lane, "macos-arm64"]), 1)
        self.assertEqual(self.gate(lanes=[]), 1)

    def test_timeout_failure_skip_and_not_run(self):
        for status in ("failed", "timeout", "skipped", "not-run", "unavailable"):
            with self.subTest(status=status):
                self.record["checks"]["runtime-smoke"]["status"] = status
                self.assertEqual(self.gate(), 1)

    def test_incomplete_evidence(self):
        del self.record["checks"]["check-config"]
        self.assertEqual(self.gate(), 1)

    def test_revision_mismatch(self):
        self.record["revision"] = "bad"
        self.assertEqual(self.gate(), 1)

    def test_wrong_architecture(self):
        self.record["native"] = False
        self.assertEqual(self.gate(), 1)

    def test_full_requires_real_npm_package_check_on_every_lane(self):
        for lane in native.LANES:
            with self.subTest(lane=lane):
                self.assertIn("npm-package", native.checks(lane, "full"))
                self.assertNotIn("npm-package", native.checks(lane, "basic"))

    def test_full_requires_offline_python_wheel_on_every_lane(self):
        for lane in native.LANES:
            with self.subTest(lane=lane):
                self.assertIn("python-wheel", native.checks(lane, "full"))
                self.assertNotIn("python-wheel", native.checks(lane, "basic"))

    def test_distribution_bundle_runs_only_where_a_release_archive_exists(self):
        expected = {"linux-x64", "linux-arm64", "windows-x64", "macos-arm64"}
        self.assertEqual({lane for lane in native.LANES if "runtime-bundle" in native.checks(lane, "full")}, expected)
        self.assertTrue(all("runtime-bundle" not in native.checks(lane, "basic") for lane in native.LANES))

    def test_c4_permission_probe_is_mandatory_on_unix_full_lanes_only(self):
        expected = {"linux-x64", "linux-arm64", "macos-x64", "macos-arm64"}
        self.assertEqual({lane for lane in native.LANES if "c4-directory-permissions" in native.checks(lane, "full")},
                         expected)
        self.assertTrue(all("c4-directory-permissions" not in native.checks(lane, "basic")
                            for lane in native.LANES))

    def test_linux_loader_observation_is_required_only_on_linux_full_lanes(self):
        seen = {lane for lane in native.LANES if "linux-native-libraries" in native.checks(lane, "full")}
        self.assertEqual(seen, {"linux-x64", "linux-arm64"})
        self.assertTrue(all("linux-native-libraries" not in native.checks(lane, "basic")
                            for lane in native.LANES))

    def test_linux_loader_observation_requires_real_resolution(self):
        with self.assertRaisesRegex(ValueError, "did not resolve"):
            loader.loaded_paths("libexample.so => not found", lambda path: True)
        with self.assertRaisesRegex(ValueError, "did not resolve"):
            loader.loaded_paths("libexample.so => /tmp/absent.so (0x123)", lambda path: False)
        self.assertEqual(loader.loaded_paths(
            "linux-vdso.so.1 (0x123)\nlibexample.so => /lib/libexample.so (0x456)\n"
            "/lib/ld-linux.so (0x789)",
            lambda path: path in {"/lib/libexample.so", "/lib/ld-linux.so"}),
            {"libexample.so": "/lib/libexample.so", "ld-linux.so": "/lib/ld-linux.so"})

    def test_no_built_artifact_hash(self):
        del self.record["binary_sha256"]
        self.assertEqual(self.gate(), 1)

class CoverageInventoryTests(unittest.TestCase):
    def test_bare_python_path_witness_checks_identity_and_is_required_on_each_lane(self):
        for lane in native.LANES:
            self.assertIn("python-path-launch", native.checks(lane, "basic"))
            self.assertIn("python-path-launch", native.checks(lane, "full"))
        with tempfile.TemporaryDirectory() as directory:
            cwd = Path(directory)
            expected = cwd / "expected"
            other = cwd / "other"
            expected.touch()
            other.touch()
            observed = {"executable": str(expected), "cwd": str(cwd), "args": ["a b"]}
            self.assertTrue(native.python_path_matches(observed, expected, cwd, ["a b"]))
            self.assertFalse(native.python_path_matches(dict(observed, executable=str(other)), expected, cwd, ["a b"]))
            self.assertFalse(native.python_path_matches({}, expected, cwd, ["a b"]))

    def test_preflight_oracle_observes_product_residue_before_harness_cleanup(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            scratch = root / (".atelier-preflight-" + "a" * 32)
            scratch.mkdir()
            record = {"check_id": "E20", "status": "passed", "phase": "services", "path": str(scratch)}
            line = "[KernelPreflight] " + json.dumps(record)
            self.assertFalse(native.preflight_cleanup(line, root)[0]["removed"])
            scratch.rmdir()
            self.assertTrue(native.preflight_cleanup(line, root)[0]["removed"])
            self.assertEqual(native.preflight_cleanup("no scratch evidence", root), [])

    def test_sdk_evidence_requires_named_successes_not_just_successful_harness_exit(self):
        unrelated = "test unrelated ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored\n"
        self.assertTrue(set(native.SDK_CONTRACT_CASES).isdisjoint(native.cargo_passed(unrelated)))
        output = "\n".join(f"test {case} ... ok" for case in native.SDK_CONTRACT_CASES)
        self.assertEqual(native.cargo_passed(output), set(native.SDK_CONTRACT_CASES))
        self.assertEqual(native.cargo_outcomes(
            'test first ... {"fixture":"diagnostic"}\nok\ntest second ... FAILED\n'
            'test third ... ignored, requires fixture\n'),
            {"first": "ok", "second": "FAILED", "third": "ignored, requires fixture"})

    def test_issue_inventory_is_complete_and_keeps_open_items_visible(self):
        cases = native.inventory()
        self.assertEqual(len(cases), 72)
        self.assertEqual(len({item[0] for item in cases}), 72)
        self.assertTrue(all(refs or note for _, _, refs, note in cases))
        with tempfile.TemporaryDirectory() as directory:
            coverage = native.coverage(Path(directory), {"checks": {}})
        self.assertEqual(coverage["M02"]["status"], "not-implemented")
        self.assertEqual(coverage["M01"]["status"], "not-run")
        self.assertEqual(coverage["P03"]["status"], "not-run")

    def test_shared_publish_needs_named_primitive_and_runtime_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            log = out / "kernel-suite.log"
            evidence = {"checks": {"kernel-suite": {"status": "passed", "log": log.name}}}
            refs = next(refs for key, _, refs, _ in native.inventory() if key == "M06")
            self.assertTrue(any(ref.startswith("transactions::tests::") for ref in refs))
            self.assertTrue(any(ref.startswith("supervisor::transaction_cutover::") for ref in refs))

            log.write_text("\n".join(f"test {case} ... ok" for case in refs[:-1]), encoding="utf-8")
            self.assertEqual(native.coverage(out, evidence)["M06"]["status"], "not-run")

            log.write_text("\n".join(f"test {case} ... ok" for case in refs), encoding="utf-8")
            self.assertEqual(native.coverage(out, evidence)["M06"]["status"], "observed")
