"""Native kernel contract check, runnable in CI or on a developer machine."""
import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib
from pathlib import Path

from native_runtime_bundle import RELEASE_LANES
from native_pid_reuse import CASE as PID_REUSE_CASE

ROOT = Path(__file__).resolve().parents[1]
LANES = {
    "linux-x64": ("Linux", "x64", "x86_64-unknown-linux-gnu", "ubuntu-22.04"),
    "linux-arm64": ("Linux", "arm64", "aarch64-unknown-linux-gnu", "ubuntu-22.04-arm"),
    "windows-x64": ("Windows", "x64", "x86_64-pc-windows-msvc", "windows-2022"),
    "windows-arm64": ("Windows", "arm64", "aarch64-pc-windows-msvc", "windows-11-arm"),
    "macos-x64": ("Darwin", "x64", "x86_64-apple-darwin", "macos-15-intel"),
    "macos-arm64": ("Darwin", "arm64", "aarch64-apple-darwin", "macos-15"),
}
BASE = ("linux-x64", "windows-x64")
FAULTS = {
    "candidate-rejected": ("lifecycle", "environment::successful_update_and_failed_candidate_keep_correct_environment"),
    "ledger-recovery": ("reliability", "ledger::process_recovery_closes_every_old_nonterminal_and_clears_old_terminal_rows"),
    "database-owner-exit": ("reliability", "regressions::exclusive_database_owner_releases_after_exit_and_clears_old_terminal_rows"),
    "sqlite-write-contention": ("lifecycle", "preflight::live_sqlite_contention_reports_pending_initialization_and_recovers"),
    "tcp-candidate-failure": ("lifecycle", "ports::python_ports_survive_updates_and_failed_startup"),
}
LINUX_FAULTS = {
    "parent-death": ("lifecycle", "parent_death::sigkill_of_running_kernel_reclaims_its_domain_group_without_sdk"),
}
COMMON = ("kernel-suite", "release-build", "check-config", "runtime-smoke", "python-path-launch")
SDK_INSTALL_CASES = tuple(f"sdk-install-{language}" for language in ("python", "node", "rust"))
FULL = ("native-compiler-cfg", "rust-sdk-suite", "rust-sdk-fixture", "rust-sdk-interop", "sdk-contracts", "python-wheel", "npm-package",
        *SDK_INSTALL_CASES)
SDK_INTEROP_CASES = ("rust_python_node_roundtrip", "rust_managed_ports_ready_and_failed_update")
SDK_CONTRACT_CASES = tuple("strict_contracts::" + name for name in (
    "strict_contracts_across_three_sdk_processes", "sdk_handler_terminal_receipts",
    "system_event_names_also_work_as_business_messages_in_all_sdks",
))

def cargo_outcomes(log):
    # Ordered libtest output (--test-threads=1): child process logs can be printed
    # between the case name and its outcome, including on the same line.
    outcomes, active = {}, None
    for line in log.splitlines():
        match = re.fullmatch(r"test (\S+) \.\.\. (.*)", line)
        if match:
            active, line = match.groups()
        elif line.startswith(("test result:", "running ", "failures:")):
            active = None
        outcome = line.strip()
        if active and (outcome in {"ok", "FAILED"} or re.match(r"^ignored(?:,|$)", outcome)):
            outcomes[active] = outcome
            active = None
    return outcomes

def cargo_passed(log):
    return {case for case, state in cargo_outcomes(log).items() if state == "ok"}

def inventory():
    rows = []
    for line in (ROOT / "ci/native_contract_coverage.tsv").read_text(encoding="utf-8").splitlines()[1:]:
        key, contract, refs, note = line.split("\t")
        rows.append((key, contract, refs.split(",") if refs else [], "" if note == "-" else note))
    return rows

def coverage(out, evidence):
    available = {name for name, row in evidence["checks"].items() if row["status"] == "passed"}
    # Cargo's overall exit status is not proof a particular case ran.
    for filename in ("kernel-suite.log", "rust-sdk-interop.log", "sdk-contracts.log"):
        path = out / filename
        row = evidence["checks"].get(path.stem, {})
        if row.get("log") == filename and row.get("status") in {"passed", "failed", "timeout"} and path.exists():
            result = path.read_text(encoding="utf-8", errors="replace")
            available.update(cargo_passed(result))
    lane_os = evidence["lane"].split("-", 1)[0]
    rows = {}
    for key, label, refs, note in inventory():
        applicable = refs
        if key == "A03" and evidence["lane"] != "linux-x64":
            rows[key] = {"contract": label, "status": "not-implemented", "evidence": [], "remaining": note}
            continue
        if key == "P06":
            selectors = {"linux": "native-pid-reuse", "macos": "native-macos-pid-reuse",
                         "windows": "supervisor::job::imp::native_pid_reuse::stale_windows_job_cannot_signal_a_reused_pid"}
            applicable = [selectors[lane_os]]
        if key == "A02" and lane_os != "linux":
            rows[key] = {"contract": label, "status": "not-implemented", "evidence": [], "remaining": note}
            continue
        if key == "R01":
            applicable = ["native-windows-roles" if lane_os == "windows" else "native-unix-roles"]
        if key == "C01":
            prefixes = {"linux": "native_thread_limit::", "windows": "native_windows_limits::",
                        "macos": "native_macos_limits::"}
            applicable = [ref for ref in refs if ref.startswith("control_detach::") or
                          (lane_os in prefixes and ref.startswith(prefixes[lane_os]))]
        if key == "R04":
            prefix = {"linux": ("endpoint::", "native_resource_limit::"),
                      "macos": ("native_resource_limit::",), "windows": ("native_windows_limits::",)}
            applicable = [ref for ref in refs if ref.startswith(prefix[lane_os])]
        if key == "R03" and lane_os != "linux":
            applicable = [ref for ref in refs if not ref.startswith("regressions::")]
        if key == "B01":
            applicable = [ref for ref in refs if "::" not in ref or ref in CFG_CASES[lane_os]]
        if key == "P02":
            if lane_os == "macos":
                rows[key] = {"contract": label, "status": "not-applicable", "evidence": [],
                             "remaining": "",
                             "reason": "macOS uses normal process-group shutdown, not Linux parent-death "
                                       "supervision or Windows Job kill-on-close"}
                continue
            prefix = "parent_death::" if lane_os == "linux" else "shutdown::"
            applicable = [ref for ref in refs if ref.startswith(prefix)]
        if key == "P04":
            windows_only = {
                "shutdown::headless_stop_signal_reclaims_domain_before_host_exits",
                "shutdown::forced_host_exit_reclaims_windows_job_tree",
            }
            posix_only = {
                "control_detach::control_host_sigint_closes_sessions_and_reaps_attached_domain",
                "diagnostics::killed_child_reports_sigkill_not_an_exit_code",
            }
            excluded = posix_only if lane_os == "windows" else windows_only
            applicable = [ref for ref in refs if ref not in excluded]
        if key == "P05" and lane_os == "windows":
            applicable = [ref for ref in refs if ref not in (
                "diagnostics::natural_child_signal_is_observed_before_cleanup",
                "diagnostics::killed_child_reports_sigkill_not_an_exit_code",
            )]
        observed = [ref for ref in applicable if ref in available]
        status = ("partial" if note else "observed") if applicable and observed == applicable else (
            "not-run" if refs else "not-implemented")
        rows[key] = {"contract": label, "status": status, "evidence": observed, "remaining": note}
    if evidence["lane"] not in RELEASE_LANES:
        rows["B03"].update(status="not-applicable", evidence=[],
                           reason="The production bundler defines no archive for this lane")
    return rows

def checks(lane, profile):
    return COMMON + (FULL + tuple(FAULTS) + (tuple(LINUX_FAULTS) if lane.startswith("linux-") else ())
                     + (("native-pid-reuse",) if lane.startswith("linux-") else ())
                     + (("native-macos-pid-reuse",) if lane.startswith("macos-") else ())
                     + (("native-time-guest",) if lane.startswith("linux-") else ())
                     + ("native-libraries",)
                      + ("native-resource-permissions", "native-cross-volume")
                     + (("native-windows-roles",) if lane.startswith("windows-") else ("native-unix-roles",))
                     + (("runtime-bundle",) if lane in RELEASE_LANES else ())
                     if profile == "full" else ())

def read(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()

def got_native(lane, rust):
    system, arch, host, _ = LANES[lane]
    machine = platform.machine().lower()
    hardware = os.environ.get("PROCESSOR_ARCHITEW6432", machine).lower()
    normalize = {"amd64": "x64", "x86_64": "x64", "arm64": "arm64", "aarch64": "arm64"}
    return (platform.system() == system and normalize.get(machine) == arch
            and normalize.get(hardware) == arch and f"host: {host}" in rust.splitlines())

def compiler_cfg_matches(lane, output):
    system, arch, _, _ = LANES[lane]
    target_os = {"Linux": "linux", "Windows": "windows", "Darwin": "macos"}[system]
    target_family = "windows" if system == "Windows" else "unix"
    target_arch = "aarch64" if arch == "arm64" else "x86_64"
    values = {}
    flags = set()
    for line in output.splitlines():
        if match := re.fullmatch(r'(target_[a-z_]+)="([^"]+)"', line):
            key, value = match.groups()
            values.setdefault(key, set()).add(value)
        elif line in {"unix", "windows"}:
            flags.add(line)
    expected = {"target_os": target_os, "target_family": target_family,
                "target_arch": target_arch, "target_pointer_width": "64"}
    return flags == {target_family} and all(values.get(key) == {value}
                                            for key, value in expected.items())


CFG_CASES = {
    "linux": ("parent_death::sigkill_of_running_kernel_reclaims_its_domain_group_without_sdk",
              "control_detach::control_host_sigint_closes_sessions_and_reaps_attached_domain"),
    "windows": ("shutdown::forced_host_exit_reclaims_windows_job_tree",
                "control_detach::control_host_stop_closes_sessions_and_reaps_attached_domain"),
    "macos": ("process_tree::stopping_a_domain_takes_the_whole_tree_and_does_not_hang",
              "control_detach::control_host_sigint_closes_sessions_and_reaps_attached_domain"),
}


def preflight_cleanup(log, sample):
    prefix = "[KernelPreflight] "
    rows = []
    for line in log.splitlines():
        if not line.startswith(prefix):
            continue
        row = json.loads(line[len(prefix):])
        path = Path(row.get("path") or "")
        if row.get("check_id") != "E20" or not re.fullmatch(r"\.atelier-preflight-[0-9a-f]{32}", path.name):
            continue
        # Compare filesystem identities: Windows diagnostics may use an extended
        # drive path while Python's fixture path was supplied through a sandbox alias.
        parent = path.parent.resolve(strict=True)
        boundary = next((p for p in (parent, *parent.parents) if p.samefile(sample)), None)
        if boundary is None:
            raise ValueError("Preflight reported a scratch path outside the fixture")
        resolved = parent / path.name
        try:
            resolved.lstat()
        except FileNotFoundError:
            removed = True
        else:
            removed = False
        rows.append({"path": resolved.relative_to(boundary).as_posix(),
                     "phase": row.get("phase"), "status": row.get("status"), "removed": removed})
    return rows

def run_smoke(step, env, out, exe, evidence):
    with tempfile.TemporaryDirectory(prefix="atelier-native-") as directory:
        sample = Path(directory) / "sample 実例"
        with (out / "init.log").open("wb") as log:
            subprocess.run([exe, "--init", str(sample)], cwd=ROOT, check=True, timeout=60,
                           stdout=log, stderr=subprocess.STDOUT)
        config = sample / "kernel_boot.json"
        data = json.loads(config.read_text(encoding="utf-8"))
        for domain in data["domains"]:
            if domain["command"] in ("python3", "python"):
                domain["command"] = sys.executable
        # Explicit LF for --check on all OSes; running the fixture below uses CRLF.
        config.write_bytes((json.dumps(data, ensure_ascii=False, indent=2) + "\n").encode("utf-8"))
        smoke_env = dict(env, PYTHONPATH=str(ROOT / "sdk/python"))
        step("check-config", [exe, "--config", config, "--check"], 60, env=smoke_env)
        # Public boot spec: verify what the child actually received, not
        # what a fixture infers from the spec. The real generated SDK
        # handler still runs and must return the expected terminal result.
        case_argv = ["", "two words", 'say "hello"', "反斜線\\", "$literal & value"]
        child_cwd = sample / "child work 実例"
        child_cwd.mkdir()
        tracer = sample / "argv_oracle.py"
        tracer.write_text(
            "import json, os, runpy, sys\n"
            "from pathlib import Path\n"
            "Path('launch.json').write_text(json.dumps(dict(cwd=os.getcwd(), args=sys.argv[2:], executable=sys.executable)), encoding='utf-8')\n"
            "runpy.run_path(sys.argv[1], run_name='__main__')\n",
            encoding="utf-8",
        )
        domain = data["domains"][0]
        domain["working_dir"] = str(child_cwd)
        domain["args"] = ["-u", str(tracer), str(sample / "domains/sample_domain.py"), *case_argv]
        crlf = (json.dumps(data, ensure_ascii=False, indent=2) + "\n").replace("\n", "\r\n").encode("utf-8")
        config.write_bytes(crlf)
        if step("runtime-smoke", [exe, "--config", config, "--smoke-test",
                                  "--smoke-probe", "sample_py.ping", "ping", "Received ping"], 120, env=smoke_env):
            observed = json.loads((child_cwd / "launch.json").read_text(encoding="utf-8"))
            correct = observed["args"] == case_argv and Path(observed["cwd"]).samefile(child_cwd)
            cleanup = preflight_cleanup((out / "runtime-smoke.log").read_text(encoding="utf-8"), sample)
            cleanup_ok = bool(cleanup) and all(row["status"] == "passed" and row["removed"] for row in cleanup)
            config_unchanged = config.read_bytes() == crlf
            (out / "launch-oracle.json").write_text(
                json.dumps({"observed": observed, "expected_args": case_argv, "matches": correct,
                            "config_crlf_unchanged": config_unchanged, "preflight_cleanup": cleanup}, indent=2),
                encoding="utf-8",
            )
            if not (correct and config_unchanged and cleanup_ok):
                evidence["checks"]["runtime-smoke"].update(
                    status="failed", error="Child launch, UTF-8 boot config, or preflight cleanup oracle failed")

        # A fresh launch marker prevents the absolute-path boot from
        # satisfying this independent bare-command check.
        marker = child_cwd / "launch.json"
        marker.unlink(missing_ok=True)
        domain["command"] = "python3"
        config.write_bytes((json.dumps(data, ensure_ascii=False, indent=2) + "\n").encode("utf-8"))
        expected = Path(sys.executable).resolve(strict=True)
        path = os.pathsep.join(filter(None, (str(Path(sys.executable).absolute().parent), smoke_env.get("PATH"))))
        name = "python.exe" if os.name == "nt" else "python3"
        selected = shutil.which(name, path=path)
        if not selected or not expected.samefile(selected):
            raise ValueError(f"The fixture PATH does not resolve {name} to the provisioned interpreter")
        if step("python-path-launch", [exe, "--config", config, "--smoke-test",
                                       "--smoke-probe", "sample_py.ping", "ping", "Received ping"], 120,
                env=dict(smoke_env, PATH=path)):
            observed = json.loads(marker.read_text(encoding="utf-8")) if marker.is_file() else {}
            correct = python_path_matches(observed, expected, child_cwd, case_argv)
            (out / "python-path-oracle.json").write_text(
                json.dumps({"boot_command": domain["command"], "expected": str(expected),
                            "observed": observed, "matches": correct}, indent=2), encoding="utf-8",
            )
            if not correct:
                evidence["checks"]["python-path-launch"].update(
                    status="failed", error="Bare python3 launched the wrong interpreter or changed its arguments")


def python_path_matches(observed, expected, cwd, arguments):
    try:
        return (Path(observed["executable"]).samefile(expected)
                and Path(observed["cwd"]).samefile(cwd)
                and observed["args"] == arguments)
    except (KeyError, OSError, TypeError, ValueError):
        return False


def npm_package():
    """Pack the checked-out SDK and import it from a fresh offline consumer."""
    npm = shutil.which("npm.cmd" if os.name == "nt" else "npm")
    if npm is None:
        raise FileNotFoundError("npm entry point not found")
    source = ROOT / "sdk/nodejs"
    metadata = json.loads((source / "package.json").read_text(encoding="utf-8"))
    with (ROOT / "Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["package"]["version"]
    if (metadata["name"], metadata["version"]) != ("atelier-sdk", version):
        raise ValueError("Node SDK identity differs from the kernel release version")
    with tempfile.TemporaryDirectory(prefix="atelier-npm-") as directory:
        root = Path(directory)
        env = dict(os.environ)
        env.pop("NODE_PATH", None)
        user_config = root / "npmrc"
        user_config.touch()
        opts = ["--offline", "--ignore-scripts", "--no-audit", "--no-fund", "--global=false",
                "--cache", str(root / "cache"), "--userconfig", str(user_config)]
        files = [source / name for name in metadata["files"]]
        consumer = root / "consumer"
        consumer.mkdir()
        (consumer / "package.json").write_text('{"name":"kernel-ci-consumer","private":true}', encoding="utf-8")
        subprocess.run([npm, "pack", *opts, "--pack-destination", str(root)],
                       cwd=source, env=env, timeout=30, check=True)
        archive = root / f"atelier-sdk-{version}.tgz"
        with archive.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        subprocess.run([npm, "install", *opts, "--prefix", str(consumer), str(archive)],
                       cwd=consumer, env=env, timeout=30, check=True)
        installed = consumer / "node_modules/atelier-sdk"
        for expected in files:
            if expected.read_bytes() != (installed / expected.name).read_bytes():
                raise ValueError(f"Installed Node SDK file differs: {expected.name}")
        subprocess.run(["node", "-e", """
const assert = require('node:assert/strict');
const path = require('node:path');
assert.equal(require.resolve('atelier-sdk'), path.resolve('node_modules', 'atelier-sdk', 'index.js'));
assert.equal(require('atelier-sdk/package.json').version, process.argv[1]);
assert.equal(typeof require('atelier-sdk').AtelierDomain, 'function');
""", version], cwd=consumer, env=env, timeout=15, check=True)
        print(json.dumps({"package": archive.name, "sha256": digest, "files_verified": len(files),
                          "offline_install": True, "installed_import": True}))


def run_lane(args):
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    names = checks(args.lane, args.profile)
    evidence = {"schema": 1, "lane": args.lane, "profile": args.profile,
                "checks": {name: {"status": "not-run"} for name in names}}
    result = out / "result.json"

    def save():
        result.write_text(json.dumps(evidence, indent=2) + "\n", encoding="utf-8")

    def step(name, command, limit, expected=None, env=None):
        log = out / (name + ".log")
        row = {"status": "failed", "command": list(map(str, command)), "log": log.name}
        start = time.monotonic()
        try:
            with log.open("wb") as stream:
                process = subprocess.run(command, cwd=ROOT, stdout=stream, stderr=subprocess.STDOUT,
                                         timeout=limit, env=env)
            row["exit_code"] = process.returncode
            if not process.returncode:
                row["status"] = "passed"
                if isinstance(expected, tuple):
                    row["missing_tests"] = sorted(set(expected) - cargo_passed(
                        log.read_text(encoding="utf-8", errors="replace")))
                    if row["missing_tests"]:
                        row["status"] = "not-run"
                elif expected is not None:
                    counts = re.findall(r"test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored",
                                        log.read_text(encoding="utf-8", errors="replace"))
                    row["passed_tests"] = sum(int(passed) for passed, _, _ in counts)
                    row["ignored_tests"] = sum(int(skipped) for _, _, skipped in counts)
                    if row["passed_tests"] < expected:
                        row["status"] = "not-run"
        except subprocess.TimeoutExpired:
            row["status"] = "timeout"
        except OSError as exc:
            row["status"], row["error"] = "unavailable", str(exc)
        row["seconds"] = round(time.monotonic() - start, 3)
        evidence["checks"][name] = row
        print(f"{name}: {row['status']}", flush=True)
        if row['status'] != "passed" and log.is_file():
            for case, state in cargo_outcomes(log.read_text(encoding="utf-8", errors="replace")).items():
                if state == "FAILED":
                    print(f"  failed test: {case}", flush=True)
            if row.get("missing_tests"):
                print("  missing expected tests: " + ", ".join(row["missing_tests"]), flush=True)
        save()
        return row["status"] == "passed"

    save()
    try:
        rust = read("rustc", "-vV")
        revision = read("git", "rev-parse", "HEAD")
        runner_revision = os.environ.get("GITHUB_SHA", revision)
        dirty_tracked = read("git", "status", "--porcelain", "--untracked-files=no")
        evidence.update(revision=revision, expected_revision=runner_revision,
                        os=platform.platform(), cpu=platform.machine(), python=sys.version,
                        node=read("node", "--version"), node_arch=read("node", "-p", "process.arch"),
                        rustc=rust, native=got_native(args.lane, rust))
        evidence["native"] = evidence["native"] and evidence["node_arch"] == LANES[args.lane][1]
        save()
        if not evidence["native"] or revision != runner_revision or dirty_tracked:
            evidence["error"] = "Native OS/CPU, checkout SHA or tracked working copy does not match"
            return 1
        env = dict(os.environ)
        for name in ("CARGO_BUILD_TARGET", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"):
            env.pop(name, None)
        env["CARGO_TARGET_DIR"] = str((ROOT / "target").resolve())
        built = step("release-build", ["cargo", "build", "--release", "--locked"], 1200, env=env)
        # The SDK integration fixtures look for the SDK example in sdk/rust/target.
        base = ["cargo", "test", "--locked"]
        native_cases = 1
        if args.profile == "full":
            step("native-compiler-cfg", [sys.executable, ROOT / "ci/native_contracts.py",
                                         "compiler-cfg", "--lane", args.lane], 30, env=env)
            native_cases = (*CFG_CASES[args.lane.split("-", 1)[0]],
                            "transactions::tests::native_read_only_mapping_cannot_be_promoted_to_shared_write",
                            "services::ledger::tests::native_inheritance::database_owner_is_not_inherited_across_native_spawn")
            if args.lane.startswith("windows-"):
                native_cases += ("supervisor::job::imp::native_pid_reuse::stale_windows_job_cannot_signal_a_reused_pid",
                                 "native_windows_limits::job_process_limit_preserves_domain_fault_and_allows_retry",
                                 "native_windows_limits::reserved_address_space_refuses_a_control_listener_thread_then_recovers")
            else:
                native_cases += ("native_resource_limit::descriptor_limit_preserves_spawn_fault_and_allows_retry",)
            if args.lane.startswith("macos-"):
                native_cases += ("native_macos_limits::reserved_address_space_refuses_a_control_listener_thread_then_recovers",)
            native_cases += ("control_detach::authorized_control_sessions_reuse_bounded_capacity_and_close",)
            if args.lane.startswith("linux-"):
                native_cases += ("regressions::database_owner_reopens_while_forked_child_holds_inherited_descriptor",
                                 "native_thread_limit::control_listener_reports_native_thread_limit_and_recovers",
                                 "services::outbox::native_outbox_wait_tests::elapsed_outbox_deadline_survives_process_realtime_jumps")
        step("kernel-suite", [*base, "--no-fail-fast", "--", "--test-threads=1"], 1500,
             native_cases, env)
        if args.profile == "full":
            step("native-cross-volume", [sys.executable, ROOT / "ci/native_c4_cross_volume.py"],
                 320, ("objects::native_cross_volume_put_refuses_without_publishing_or_replacing",), env)
            for name, (suite, test) in (FAULTS | (LINUX_FAULTS if args.lane.startswith("linux-") else {})).items():
                step(name, [*base, "--test", suite, "--", "--exact", test, "--test-threads=1"], 180, 1, env)
            if args.lane.startswith("linux-"):
                step("native-pid-reuse", [sys.executable, ROOT / "ci/native_pid_reuse.py"],
                     225, (PID_REUSE_CASE,), env)
            if args.lane.startswith("macos-"):
                case = "supervisor::native_macos_pid_reuse::reaped_macos_domain_cleanup_does_not_signal_reused_group"
                step("native-macos-pid-reuse",
                     [*base, "--lib", "--", "--ignored", "--exact", case, "--nocapture"],
                     420, (case,), env)
            if args.lane.startswith("linux-"):
                guest_kernel = env.get("ATELIER_NATIVE_TIME_GUEST_KERNEL", "")
                step("native-time-guest", [sys.executable, ROOT / "ci/native_time_guest.py",
                                           "--kernel", guest_kernel], 340, env=env)
            sdk_env = dict(env, CARGO_TARGET_DIR=str(ROOT / "sdk/rust/target"))
            sdk = ["--manifest-path", "sdk/rust/Cargo.toml"]
            step("rust-sdk-suite", ["cargo", "test", *sdk, "--all-targets"], 600, 1, sdk_env)
            if step("rust-sdk-fixture", ["cargo", "build", *sdk, "--example", "domain"], 600, env=sdk_env):
                sdk_cases = [*base, "--test", "rust_sdk_e2e", "--", "--ignored", "--test-threads=1"]
                step("rust-sdk-interop", [*sdk_cases, "--skip", "strict_contracts::"], 300, SDK_INTEROP_CASES, env)
                step("sdk-contracts", [*sdk_cases, "strict_contracts::"], 300, SDK_CONTRACT_CASES, env)
            step("python-wheel", [sys.executable, ROOT / "ci/native_python_wheel.py"], 120, env=env)
            step("npm-package", [sys.executable, __file__, "npm-package"], 100, env=env)
        if built:
            exe = ROOT / "target/release" / ("atelier-kernel.exe" if os.name == "nt" else "atelier-kernel")
            with exe.open("rb") as stream:
                evidence["binary_sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
            run_smoke(step, env, out, exe, evidence)
            if args.profile == "full":
                for check in SDK_INSTALL_CASES:
                    language = check.removeprefix("sdk-install-")
                    step(check, [sys.executable, ROOT / "ci/native_sdk_install.py", exe, language], 720, env=env)
            if args.profile == "full":
                step("native-libraries", [sys.executable, ROOT / "ci/native_release_dependencies.py", exe],
                     45, env=env)
            if args.profile == "full":
                step("native-resource-permissions", [sys.executable, ROOT / "ci/native_c4_permissions.py", exe],
                     120, env=env)
                if args.lane.startswith("windows-"):
                    step("native-windows-roles", ["powershell.exe", "-NoProfile", "-NonInteractive",
                                                  "-ExecutionPolicy", "Bypass", "-File",
                                                  ROOT / "ci/native_windows_roles.ps1", "-Executable", exe],
                         120, env=env)
                else:
                    step("native-unix-roles", ["sudo", "-n", sys.executable,
                                               ROOT / "ci/native_unix_roles.py", exe],
                         120, env=env)
            if args.profile == "full" and args.lane in RELEASE_LANES:
                command = [sys.executable, ROOT / "ci/native_runtime_bundle.py", args.lane, exe]
                if args.candidate:
                    command += [args.candidate.resolve()]
                step("runtime-bundle", command,
                     480, env=env)
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        evidence["error"] = str(exc)
    finally:
        evidence["coverage"] = coverage(out, evidence)
        save()
    return int("error" in evidence or any(row["status"] != "passed" for row in evidence["checks"].values()))

def plan(args):
    lanes = list(LANES) if args.platform == "all" else list(BASE) if args.platform == "base" else [args.platform]
    matrix = {"include": [{"lane": lane, "runner": LANES[lane][3], "host": LANES[lane][2]} for lane in lanes]}
    value = {"lanes": lanes, "profile": args.profile, "matrix": matrix}
    print(json.dumps(value))
    if os.environ.get("GITHUB_OUTPUT"):
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            for key, data in value.items():
                print(f"{key}={data if key == 'profile' else json.dumps(data, separators=(',', ':'))}", file=output)

def gate(args):
    rows = []
    lanes = list(LANES) if args.lanes == "all" else json.loads(args.lanes)
    for lane in lanes:
        path = args.output / f"native-{lane}" / "result.json"
        reason = "missing / runner unavailable"
        try:
            record = json.loads(path.read_text(encoding="utf-8"))
            detail = record["checks"]
            if (record["schema"], record["lane"], record["profile"], record["revision"], record["native"]) != (
                    1, lane, args.profile, args.revision, True):
                reason = "evidence metadata mismatch"
            elif record.get("error"):
                reason = "runner or fixture error"
            elif set(detail) != set(checks(lane, args.profile)):
                reason = "check set mismatch"
            elif failures := [f"{name}: {detail[name]['status']}" for name in checks(lane, args.profile)
                              if detail[name]["status"] != "passed"]:
                reason = ", ".join(failures)
            elif not re.fullmatch("[0-9a-f]{64}", record.get("binary_sha256", "")):
                reason = "missing runtime SHA-256"
            else:
                reason = "passed"
        except FileNotFoundError:
            pass
        except (KeyError, TypeError, ValueError):
            reason = "invalid result"
        rows.append((lane, reason))
    table = "## Native kernel contracts\n\n| Lane | Result |\n|---|---|\n" + "".join(
        f"| {lane} | {reason} |\n" for lane, reason in rows)
    print(table, end="")
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as output:
            output.write(table)
    return int(not rows or args.jobs != "success" or any(reason != "passed" for _, reason in rows))

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("npm-package")
    cfg = sub.add_parser("compiler-cfg")
    cfg.add_argument("--lane", choices=LANES, required=True)
    spec = sub.add_parser("plan")
    spec.add_argument("--platform", choices=["all", "base", *LANES], required=True)
    lane = sub.add_parser("run")
    lane.add_argument("--lane", choices=LANES, required=True)
    lane.add_argument("--candidate", type=Path, help="Retain the tested release archive and SDK packages")
    summary = sub.add_parser("gate")
    summary.add_argument("--lanes", required=True, help="all native lanes or a JSON list for local checks")
    summary.add_argument("--revision", required=True)
    summary.add_argument("--jobs", default="success")
    for command in (spec, lane, summary):
        command.add_argument("--profile", choices=["basic", "full"], required=True)
    for command in (lane, summary):
        command.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.command == "npm-package":
        npm_package()
        return 0
    if args.command == "compiler-cfg":
        output = read("rustc", "--print", "cfg")
        print(output)
        if not compiler_cfg_matches(args.lane, output):
            sys.exit(f"Unexpected native Rust cfg for {args.lane}")
        return 0
    return {"run": run_lane, "plan": plan, "gate": gate}[args.command](args)

if __name__ == "__main__":
    sys.exit(main())
