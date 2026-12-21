"""Exercise the native kernel CLI with real local SDK artifacts in disposable projects."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]


def test_install(exe, language, root):
    artifacts = root / "artifacts"
    project = root / "consumer-case"
    artifacts.mkdir()
    project.mkdir()
    npmrc = root / "npmrc"
    npmrc.touch()
    env = dict(os.environ, ATELIER_SDK_HOME=str(root / "tools"),
               PIP_CONFIG_FILE=os.devnull, NPM_CONFIG_USERCONFIG=str(npmrc),
               NPM_CONFIG_CACHE=str(root / "npm-cache"),
               CARGO_NET_OFFLINE="true")
    env["PATH"] = os.pathsep.join([str(Path(sys.executable).parent), env.get("PATH", "")])
    if language == "rust":
        # Give the CLI the native Cargo itself, not a rustup shim that might
        # select the host default after the CLI clears RUSTUP_TOOLCHAIN.
        cargo = Path(os.fsdecode(subprocess.check_output(
            ["rustup", "which", "cargo"], cwd=project, env=env, timeout=30,
        ).strip())).resolve(strict=True)
        env["PATH"] = os.pathsep.join([str(cargo.parent), env["PATH"]])
    for key in ("VIRTUAL_ENV", "CONDA_PREFIX", "PYTHONPATH", "PYTHONHOME", "NODE_PATH", "NODE_OPTIONS"):
        env.pop(key, None)

    def run(*args, cwd=project, command_env=env, capture=False):
        result = subprocess.run(args, cwd=cwd, env=command_env, timeout=240,
                                stdout=subprocess.PIPE if capture else None, check=False)
        if result.returncode:
            raise RuntimeError(f"{args} exited {result.returncode}: {result.stdout!r}")
        return json.loads(result.stdout) if capture else None

    def sdk(action, *args):
        return run(exe, "sdk", action, language, "--project", project, "--json", *args, capture=True)

    def installed(state, prefix):
        assert state["state"] == "ready" and state["version"] == VERSION, state
        assert state["help_available"] is True, state
        assert Path(state["location"]).resolve().is_relative_to(prefix.resolve()), state

    if language == "python":
        run(sys.executable, "-I", ROOT / "sdk/python/build_wheel.py", artifacts)
        package = artifacts / f"atelier_sdk-{VERSION}-py3-none-any.whl"
        prefix = project / ".venv"
    elif language == "node":
        npm = shutil.which("npm.cmd" if os.name == "nt" else "npm")
        if not npm:
            raise FileNotFoundError("npm")
        run(npm, "pack", "--offline", "--ignore-scripts", "--pack-destination", artifacts,
            cwd=ROOT / "sdk/nodejs")
        package = artifacts / f"atelier-sdk-{VERSION}.tgz"
        prefix = project / "node_modules"
    else:
        target = root / "cargo-package"
        # Provision registry dependencies before the offline CLI exercise. Cargo
        # metadata needs the full graph (including non-host target crates).
        online = dict(env)
        online.pop("CARGO_NET_OFFLINE")
        run("cargo", "fetch", "--manifest-path", ROOT / "sdk/rust/Cargo.toml", command_env=online)
        run("cargo", "package", "--manifest-path", ROOT / "sdk/rust/Cargo.toml",
            "--no-verify", "--allow-dirty", "--offline",
            command_env=dict(env, CARGO_TARGET_DIR=str(target)))
        package = artifacts / f"atelier-sdk-{VERSION}.crate"
        shutil.copyfile(target / "package" / package.name, package)
        prefix = project / ".atelier/sdk"

    digest = hashlib.sha256(package.read_bytes()).hexdigest()
    package.with_name(package.name + ".sha256").write_text(f"{digest}  {package.name}\n", encoding="ascii")
    before = sdk("status")["sdks"][0]
    assert before["state"] == ("tool_missing" if language == "python" else "sdk_missing"), before
    args = ("--artifacts", artifacts, "--offline")
    if language == "python":
        runtime = ".".join(map(str, sys.version_info[:3]))
        installed(sdk("install", *args, "--runtime", runtime), prefix)
        venv_python = prefix / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        run(venv_python, "-I", "-c",
            "import pathlib, sys, atelier_sdk; "
            "assert pathlib.Path(sys.prefix).samefile(sys.argv[1]); "
            "assert pathlib.Path(sys.base_prefix).samefile(sys.argv[2]); "
            "assert atelier_sdk.__version__ == sys.argv[3]",
            prefix, sys.base_prefix, VERSION)

        # An explicit alternate venv overrides the now-ready default.
        alternate = root / "explicit-venv"
        run(sys.executable, "-I", "-m", "venv", "--without-pip", alternate)
        selected = sdk("status", "--env", alternate)["sdks"][0]
        assert selected["state"] == "sdk_missing", selected
        installed(sdk("install", *args, "--env", alternate), alternate)
        installed(sdk("status", "--env", alternate)["sdks"][0], alternate)
    else:
        installed(sdk("install", *args), prefix)
        if language == "node":
            run("node", "-e", "const a=require('node:assert/strict');"
                "a.equal(require('atelier-sdk/package.json').version,process.argv[1]);"
                "a.equal(typeof require('atelier-sdk').AtelierDomain,'function')", VERSION)
        else:
            (project / "src/main.rs").write_text(
                "fn main() { assert!(atelier_sdk::describe(None).is_ok()); }\n", encoding="ascii")
            run("cargo", "run", "--offline", "--locked")
    installed(sdk("status")["sdks"][0], prefix)
    print(json.dumps({"language": language, "version": VERSION, "package": package.name,
                      "artifact_sha256": digest, "offline_sdk_install": True}))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("exe", type=Path)
    p.add_argument("language", choices=("python", "node", "rust"))
    args = p.parse_args()
    with tempfile.TemporaryDirectory(prefix="atelier-sdk-cli-") as temporary:
        test_install(args.exe.resolve(strict=True), args.language, Path(temporary))


if __name__ == "__main__":
    main()

