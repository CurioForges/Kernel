import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

import native_contracts as native
import native_linux_libraries as loader
import native_release_dependencies as native_loader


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

    def test_full_requires_native_sdk_cli_installs_on_every_lane(self):
        expected = {"sdk-install-python", "sdk-install-node", "sdk-install-rust"}
        for lane in native.LANES:
            with self.subTest(lane=lane):
                self.assertTrue(expected.issubset(native.checks(lane, "full")))
                self.assertTrue(expected.isdisjoint(native.checks(lane, "basic")))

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

    def test_resource_permission_probe_is_mandatory_on_all_full_lanes(self):
        for lane in native.LANES:
            with self.subTest(lane=lane):
                self.assertIn("native-resource-permissions", native.checks(lane, "full"))
                self.assertNotIn("native-resource-permissions", native.checks(lane, "basic"))

    def test_cross_volume_probe_is_mandatory_on_all_full_lanes(self):
        for lane in native.LANES:
            with self.subTest(lane=lane):
                self.assertIn("native-cross-volume", native.checks(lane, "full"))
                self.assertNotIn("native-cross-volume", native.checks(lane, "basic"))

    def test_loader_and_sqlite_probe_required_on_all_six_full_lanes(self):
        for lane in native.LANES:
            with self.subTest(lane=lane):
                self.assertIn("native-libraries", native.checks(lane, "full"))
                self.assertNotIn("native-libraries", native.checks(lane, "basic"))

    def test_native_cfg_rejects_wrong_os_family_arch_width_and_missing_keys(self):
        samples = (("linux", "linux", "unix"), ("windows", "windows", "windows"),
                   ("macos", "macos", "unix"))
        for prefix, system, family in samples:
            for suffix, arch in (("x64", "x86_64"), ("arm64", "aarch64")):
                lane = f"{prefix}-{suffix}"
                lines = [family, f'target_os="{system}"', f'target_family="{family}"',
                         f'target_arch="{arch}"', 'target_pointer_width="64"']
                with self.subTest(lane=lane):
                    self.assertIn("native-compiler-cfg", native.checks(lane, "full"))
                    self.assertTrue(native.compiler_cfg_matches(lane, "\n".join(lines)))
                    for i in range(len(lines)):
                        self.assertFalse(native.compiler_cfg_matches(lane, "\n".join(
                            lines[:i] + lines[i + 1:])))
                    self.assertFalse(native.compiler_cfg_matches(
                        lane, "\n".join([*lines, 'target_pointer_width="32"'])))
                    self.assertFalse(native.compiler_cfg_matches(
                        lane, "\n".join(lines).replace(arch, "wasm32")))

    def test_b01_needs_the_correct_platform_tests_and_profile_checks(self):
        for lane in native.LANES:
            cases = native.CFG_CASES[lane.split("-", 1)[0]]
            self.assertEqual(len(cases), 2)
            checks = {name: {"status": "passed"} for name in (
                "native-compiler-cfg", "release-build", "kernel-suite")}
            checks["kernel-suite"]["log"] = "kernel-suite.log"
            log = self.output / "kernel-suite.log"
            other = set(sum(native.CFG_CASES.values(), ())) - set(cases)
            def record(found):
                log.write_text("".join(f"test {name} ... {outcome}\n" for name, outcome in found),
                               encoding="utf-8")
                return native.coverage(self.output, {"lane": lane, "checks": checks})["B01"]
            with self.subTest(lane=lane):
                self.assertEqual(record([(c, "ok") for c in other])["status"], "not-run")
                self.assertEqual(record([(cases[0], "ok"), (cases[1], "ignored")])["status"],
                                 "not-run")
                self.assertEqual(record([(c, "ok") for c in cases])["status"], "observed")
                checks["native-compiler-cfg"]["status"] = "failed"
                self.assertEqual(record([(c, "ok") for c in cases])["status"], "not-run")

    def test_system_install_name_extraction_and_separate_sqlite_rejection(self):
        names = native_loader.macho_install_names(
            "atelier-kernel:\n"
            "\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0, current version 1356.0.0)\n")
        self.assertEqual(names, ["/usr/lib/libSystem.B.dylib"])
        native_loader.check_no_external_sqlite(names)
        with self.assertRaises(ValueError):
            native_loader.macho_install_names("atelier-kernel:\n")
        for name in ("WINSQLITE3.DLL", "libsqlite3.so.0", "/usr/lib/libsqlite3.0.dylib"):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "separate SQLite"):
                native_loader.check_no_external_sqlite([name])

    def test_bundle_evidence_distinguishes_no_archive_from_unrun_archive(self):
        for lane in native.LANES:
            with self.subTest(lane=lane):
                row = native.coverage(self.output, {"lane": lane, "checks": {}})["B03"]
                self.assertEqual(row["status"], "not-applicable" if lane not in native.RELEASE_LANES else "not-run")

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

class ReleaseWorkflowTests(unittest.TestCase):
    def test_release_plan_and_gate_require_six_full_results_from_one_revision(self):
        expected = {
            "linux-x64": ("ubuntu-24.04", "x86_64-unknown-linux-gnu"),
            "linux-arm64": ("ubuntu-24.04-arm", "aarch64-unknown-linux-gnu"),
            "windows-x64": ("windows-2025", "x86_64-pc-windows-msvc"),
            "windows-arm64": ("windows-11-arm", "aarch64-pc-windows-msvc"),
            "macos-x64": ("macos-15-intel", "x86_64-apple-darwin"),
            "macos-arm64": ("macos-15", "aarch64-apple-darwin"),
        }
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            env = os.environ.copy()
            env.pop("GITHUB_STEP_SUMMARY", None)
            env["GITHUB_OUTPUT"] = str(root / "plan.outputs")
            cli = [sys.executable, str(native.ROOT / "ci/native_contracts.py")]
            plan = subprocess.run(
                [*cli, "plan", "--platform", "all", "--profile", "full"],
                cwd=native.ROOT, env=env, capture_output=True, text=True, check=True,
            )
            outputs = dict(line.split("=", 1) for line in
                           (root / "plan.outputs").read_text(encoding="utf-8").splitlines())
            lanes = json.loads(outputs["lanes"])
            matrix = json.loads(outputs["matrix"])["include"]
            self.assertEqual(len(lanes), 6)
            self.assertEqual(set(lanes), set(expected))
            self.assertEqual(len(matrix), 6)
            self.assertEqual({r["lane"]: (r["runner"], r["host"]) for r in matrix}, expected)
            self.assertEqual(outputs["profile"], "full")
            self.assertEqual(json.loads(plan.stdout)["matrix"]["include"], matrix)

            revision = "f" * 40
            evidence = root / "download"
            files = {}
            full_checks = {}
            for lane in lanes:
                file = evidence / f"native-{lane}" / "result.json"
                file.parent.mkdir(parents=True)
                files[lane] = file
                full_checks[lane] = {
                    "schema": 1, "lane": lane, "profile": "full", "native": True,
                    "revision": revision, "binary_sha256": "a" * 64,
                    "checks": {key: {"status": "passed"} for key in native.checks(lane, "full")},
                }
                file.write_text(json.dumps(full_checks[lane]), encoding="utf-8")

            def check_gate(jobs="success"):
                return subprocess.run(
                    [*cli, "gate", "--lanes", "all", "--profile", "full",
                     "--revision", revision, "--jobs", jobs, "--output", str(evidence)],
                    cwd=native.ROOT, env=env, capture_output=True, text=True,
                )

            self.assertEqual(check_gate().returncode, 0)
            self.assertEqual(check_gate("cancelled").returncode, 1)
            missing = files["windows-arm64"]
            missing.unlink()
            result = check_gate()
            self.assertEqual(result.returncode, 1)
            self.assertIn("| windows-arm64 | missing / runner unavailable |", result.stdout)
            for mismatch in ({"revision": "e" * 40}, {"profile": "basic"}):
                missing.write_text(json.dumps(dict(full_checks["windows-arm64"], **mismatch)),
                                   encoding="utf-8")
                self.assertEqual(check_gate().returncode, 1)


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
            coverage = native.coverage(Path(directory), {"lane": "linux-x64", "checks": {}})
        self.assertEqual(coverage["P06"]["status"], "not-run")
        self.assertEqual(coverage["M02"]["status"], "not-run")
        self.assertEqual(coverage["M01"]["status"], "not-run")
        self.assertEqual(coverage["P03"]["status"], "not-run")

    def test_pid_reuse_requires_the_actual_platform_witness(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            log = root / "kernel-suite.log"
            win = "supervisor::job::imp::native_pid_reuse::stale_windows_job_cannot_signal_a_reused_pid"
            for lane in native.LANES:
                with self.subTest(lane=lane):
                    linux, windows = lane.startswith("linux-"), lane.startswith("windows-")
                    macos = lane.startswith("macos-")
                    self.assertEqual("native-macos-pid-reuse" in native.checks(lane, "full"), macos)
                    self.assertNotIn("native-macos-pid-reuse", native.checks(lane, "basic"))
                    self.assertEqual("native-pid-reuse" in native.checks(lane, "full"), linux)
                    self.assertNotIn("native-pid-reuse", native.checks(lane, "basic"))
                    evidence = {"lane": lane, "checks": {"native-pid-reuse": {"status": "passed"}}}
                    self.assertEqual(native.coverage(root, evidence)["P06"]["status"],
                                     "observed" if linux else "not-run")
                    evidence["checks"]["native-macos-pid-reuse"] = {"status": "passed"}
                    evidence["checks"]["kernel-suite"] = {"status": "passed", "log": log.name}
                    log.write_text(f"test {win} ... ok\n", encoding="utf-8")
                    row = native.coverage(root, evidence)["P06"]
                    self.assertEqual(row["evidence"], ["native-pid-reuse"] if linux else [win] if windows else ["native-macos-pid-reuse"])

    def test_realtime_jump_evidence_does_not_substitute_for_suspend_resume(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            log = root / "kernel-suite.log"
            case = next(refs[0] for key, _, refs, _ in native.inventory() if key == "A02")
            log.write_text(f"test {case} ... ok\n", encoding="utf-8")
            for lane in native.LANES:
                with self.subTest(lane=lane):
                    evidence = {"lane": lane, "checks": {"kernel-suite": {
                        "status": "passed", "log": log.name}}}
                    rows = native.coverage(root, evidence)
                    self.assertEqual("native-time-guest" in native.checks(lane, "full"),
                                     lane.startswith("linux-"))
                    self.assertNotIn("native-time-guest", native.checks(lane, "basic"))
                    self.assertEqual(rows["A02"]["status"],
                                     "not-run" if lane.startswith("linux-") else "not-implemented")
                    self.assertEqual(rows["A03"]["status"],
                                     "not-run" if lane == "linux-x64" else "not-implemented")
                    evidence["checks"]["native-time-guest"] = {"status": "passed"}
                    guest = native.coverage(root, evidence)
                    if lane == "linux-x64":
                        self.assertEqual(guest["A02"]["status"], "partial")
                        self.assertEqual(guest["A03"]["status"], "partial")
                    elif lane == "linux-arm64":
                        self.assertEqual(guest["A02"]["status"], "partial")
                        self.assertIn("native-time-guest", guest["A02"]["evidence"])
                        self.assertNotIn("native-time-guest", guest["A03"]["evidence"])
                    else:
                        self.assertNotIn("native-time-guest", guest["A02"]["evidence"])
                        self.assertNotIn("native-time-guest", guest["A03"]["evidence"])

    def test_time_guest_profiles_match_the_native_arch_and_power_fixture(self):
        import native_time_guest
        self.assertEqual(native_time_guest.guest_profile("x86_64", "tcg"),
                         ("qemu-system-x86_64", "q35,accel=tcg", "ttyS0", [], True))
        self.assertEqual(native_time_guest.guest_profile("aarch64", "tcg"),
                         ("qemu-system-aarch64", "virt,accel=tcg", "ttyAMA0", ["-cpu", "cortex-a57"], False))
        with self.assertRaises(ValueError):
            native_time_guest.guest_profile("i686", "tcg")

    def test_identity_evidence_requires_a_real_lane_specific_role_step(self):
        with tempfile.TemporaryDirectory() as directory:
            for lane in native.LANES:
                with self.subTest(lane=lane):
                    roles = "native-windows-roles" if lane.startswith("windows-") else "native-unix-roles"
                    self.assertIn(roles, native.checks(lane, "full"))
                    self.assertNotIn(roles, native.checks(lane, "basic"))
                    evidence = {"lane": lane, "checks": {
                        "native-resource-permissions": {"status": "passed"}}}
                    self.assertEqual(native.coverage(Path(directory), evidence)["R01"]["status"], "not-run")
                    evidence["checks"][roles] = {"status": "passed"}
                    self.assertEqual(native.coverage(Path(directory), evidence)["R01"]["status"], "observed")

    def test_thread_and_process_limits_use_lane_specific_cases(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            log = root / "kernel-suite.log"
            refs = {key: cases for key, _, cases, _ in native.inventory()}
            for lane in native.LANES:
                with self.subTest(lane=lane):
                    evidence = {"lane": lane, "checks": {"kernel-suite": {
                        "status": "passed", "log": log.name}}}
                    powers = {"linux": ("native_thread_limit::", ("endpoint::", "native_resource_limit::")),
                              "windows": ("native_windows_limits::", ("native_windows_limits::",)),
                              "macos": ("native_macos_limits::", ("native_resource_limit::",))}
                    thread_prefix, process_prefixes = powers[lane.split("-", 1)[0]]
                    cap = refs["C01"][0]
                    log.write_text(f"test {cap} ... ok\n", encoding="utf-8")
                    rows = native.coverage(root, evidence)
                    self.assertEqual(rows["C01"]["status"], "not-run" if thread_prefix else "partial")
                    self.assertEqual(rows["R04"]["status"], "not-run")
                    names = refs["C01"] + refs["R04"]
                    log.write_text("".join(f"test {case} ... ok\n" for case in names), encoding="utf-8")
                    rows = native.coverage(root, evidence)
                    threads = [name for name in refs["C01"][1:] if thread_prefix and name.startswith(thread_prefix)]
                    self.assertEqual(rows["C01"]["evidence"], [cap, *threads])
                    self.assertEqual(rows["C01"]["status"], "observed")
                    self.assertEqual(rows["R04"]["evidence"], [name for name in refs["R04"] if name.startswith(process_prefixes)])
                    self.assertEqual(rows["R04"]["status"], "observed")

    def test_process_evidence_uses_only_applicable_platform_cases(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            log = out / "kernel-suite.log"
            refs = {key: refs for key, _, refs, _ in native.inventory()}
            for lane in native.LANES:
                with self.subTest(lane=lane):
                    evidence = {"lane": lane, "checks": {
                        "kernel-suite": {"status": "passed", "log": log.name}}}
                    p02 = [ref for ref in refs["P02"] if ref.startswith(
                        "shutdown::" if lane.startswith("windows") else "parent_death::")]
                    posix_only = {
                        "diagnostics::natural_child_signal_is_observed_before_cleanup",
                        "diagnostics::killed_child_reports_sigkill_not_an_exit_code",
                    }
                    p05 = [ref for ref in refs["P05"] if
                           not lane.startswith("windows") or ref not in posix_only]

                    def outcomes(cases):
                        log.write_text("\n".join(f"test {case} ... ok" for case in cases), encoding="utf-8")
                        return native.coverage(out, evidence)

                    rows = outcomes(p02 + p05[:-1])
                    self.assertEqual(rows["P05"]["status"], "not-run")
                    self.assertEqual(outcomes(p02 + p05)["P05"]["status"], "observed")
                    if lane.startswith("macos"):
                        self.assertEqual(rows["P02"]["status"], "not-applicable")
                        self.assertIn("process-group", rows["P02"]["reason"])
                        self.assertEqual(rows["P02"]["evidence"], [])
                    else:
                        self.assertEqual(rows["P02"]["status"], "observed")
                        self.assertEqual(outcomes(p02[:-1] + p05)["P02"]["status"], "not-run")

    def test_shutdown_evidence_requires_both_normal_and_forced_cases_for_each_lane(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            log = out / "kernel-suite.log"
            refs = next(refs for key, _, refs, _ in native.inventory() if key == "P04")
            for lane in native.LANES:
                with self.subTest(lane=lane):
                    evidence = {"lane": lane, "checks": {
                        "kernel-suite": {"status": "passed", "log": log.name}}}
                    win = lane.startswith("windows-")
                    expected = [ref for ref in refs if (
                        not ref.startswith("shutdown::") and not ref.startswith("diagnostics::")
                        and "sigint" not in ref
                    ) or (ref.startswith("shutdown::") if win else
                          ref.startswith("diagnostics::") or "sigint" in ref)]
                    forced = ("shutdown::forced_host_exit_reclaims_windows_job_tree" if win else
                              "diagnostics::killed_child_reports_sigkill_not_an_exit_code")
                    for observed, result in [(expected, "observed"),
                                             ([case for case in expected if case != forced], "not-run")]:
                        log.write_text("\n".join(f"test {case} ... ok" for case in observed), encoding="utf-8")
                        row = native.coverage(out, evidence)["P04"]
                        self.assertEqual(row["status"], result)
                        self.assertEqual(row["evidence"], observed)

    def test_shared_publish_needs_named_primitive_and_runtime_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            log = out / "kernel-suite.log"
            evidence = {"lane": "linux-x64", "checks": {"kernel-suite": {"status": "passed", "log": log.name}}}
            refs = next(refs for key, _, refs, _ in native.inventory() if key == "M06")
            self.assertTrue(any(ref.startswith("transactions::tests::") for ref in refs))
            self.assertTrue(any(ref.startswith("supervisor::transaction_cutover::") for ref in refs))

            log.write_text("\n".join(f"test {case} ... ok" for case in refs[:-1]), encoding="utf-8")
            self.assertEqual(native.coverage(out, evidence)["M06"]["status"], "not-run")

            log.write_text("\n".join(f"test {case} ... ok" for case in refs), encoding="utf-8")
            self.assertEqual(native.coverage(out, evidence)["M06"]["status"], "observed")
