"""Round-trip a native runtime archive with the production GitHub bundler."""
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path

from github_distribution import PLATFORMS, runtime_name, sdk_names

ROOT = Path(__file__).resolve().parents[1]
RELEASE_LANES = {
    "linux-x64": "linux-x86_64",
    "linux-arm64": "linux-aarch64",
    "windows-x64": "windows-x86_64",
    "macos-arm64": "darwin-arm64",
}
assert set(RELEASE_LANES.values()) == set(PLATFORMS)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def run(lane, binary, candidate=None):
    platform = RELEASE_LANES[lane]
    exe = "atelier-kernel.exe" if platform.startswith("windows") else "atelier-kernel"
    with (ROOT / "Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["package"]["version"]
    with tempfile.TemporaryDirectory(prefix="atelier-bundle-") as directory:
        root = Path(directory)
        snapshot = root / "sources.zip"
        bundle = root / "bundle"
        bundle.mkdir()
        subprocess.run(["git", "archive", "--format=zip", "-o", snapshot, "HEAD"], cwd=ROOT, check=True)
        with zipfile.ZipFile(snapshot) as raw:
            raw.extractall(bundle)
        release = bundle / "target/release"
        release.mkdir(parents=True)
        shutil.copy2(binary, release / exe)
        sdk = bundle / "dist/sdk"
        sdk.mkdir(parents=True)
        wheel, node, crate = sdk_names(version)
        subprocess.run([sys.executable, "sdk/python/build_wheel.py", sdk], cwd=bundle, check=True)
        npm = shutil.which("npm.cmd" if os.name == "nt" else "npm")
        if npm is None:
            raise FileNotFoundError("npm entry point not found")
        subprocess.run([npm, "pack", "--offline", "--ignore-scripts", "--pack-destination", sdk],
                       cwd=bundle / "sdk/nodejs", check=True)
        # Build the SDK crate with the release packaging command, including
        # Cargo's own verification; write only into this checkout's ignored target.
        target = ROOT / "sdk/rust/target"
        env = dict(os.environ, CARGO_TARGET_DIR=str(target))
        subprocess.run(["cargo", "package", "--manifest-path", "sdk/rust/Cargo.toml"],
                       cwd=ROOT, env=env, check=True)
        shutil.copy2(target / "package" / crate, sdk / crate)
        subprocess.run([sys.executable, "ci/github_distribution.py", "bundle", platform], cwd=bundle, check=True)
        archive = bundle / "dist/packages" / runtime_name(version, platform)
        install = root / "unpacked"
        install.mkdir()
        expected = {exe: binary, **{f"sdk/{name}": sdk / name for name in (wheel, node, crate)},
                    "kernel_boot.template.json": bundle / "kernel_boot.json"}
        if PLATFORMS[platform] == "zip":
            with zipfile.ZipFile(archive) as packed:
                packed.extractall(install, members=expected)
        else:
            with tarfile.open(archive) as packed:
                members = [packed.getmember(name) for name in expected]
                if not all(member.isfile() for member in members):
                    raise ValueError("Unexpected non-file release member")
                if not members[0].mode & stat.S_IXUSR:
                    raise ValueError("Packaged runtime lacks owner execute mode")
                # Only the exact names above, all verified regular files,
                # in a new directory. The stdlib extractor preserves mode.
                packed.extractall(install, members=members)
            if not (install / exe).stat().st_mode & stat.S_IXUSR:
                raise ValueError("Extracted runtime lacks owner execute mode")
        for name, source in expected.items():
            if digest(install / name) != digest(source):
                raise ValueError(f"Packaged member differs from the same-revision input: {name}")
        # Run the extracted archive member; not the build or staging binary.
        output = subprocess.check_output([install / exe, "--version"], cwd=install, text=True, timeout=20).strip()
        if output != f"atelier-kernel {version}":
            raise ValueError(f"Unexpected extracted runtime version: {output}")
        if candidate is not None:
            candidate.mkdir(parents=True)
            shutil.copy2(archive, candidate / archive.name)
            if lane == "linux-x64":
                for name in (wheel, node, crate):
                    shutil.copy2(sdk / name, candidate / name)
        print(json.dumps({"archive": archive.name, "sha256": digest(archive), "version": output,
                          "binary_sha256": digest(install / exe), "members_verified": list(expected),
                          "sdk_sha256": {name: digest(sdk / name) for name in (wheel, node, crate)},
                          "unix_exec_mode": PLATFORMS[platform] != "zip"}))


if __name__ == "__main__":
    run(sys.argv[1], Path(sys.argv[2]).resolve(strict=True),
        Path(sys.argv[3]).resolve() if len(sys.argv) == 4 else None)
