"""Publish an already-built SDK tarball and check the registry's content digest."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys

from stage_github_npm import ORIGINAL, SCOPED, members

TARGETS = {
    "github": ("https://npm.pkg.github.com", SCOPED),
    "gitea": ("https://git.curioforge.top/api/packages/Atelier/npm/", ORIGINAL),
}


def integrity(data):
    return "sha512-" + base64.b64encode(hashlib.sha512(data).digest()).decode("ascii")


def lookup(run, registry, name, version):
    result = run(["view", f"{name}@{version}", "dist.integrity", "--json",
                  f"--registry={registry}", "--fetch-retries=0", "--prefer-online"])
    if result.returncode:
        try:
            code = json.loads(result.stdout)["error"]["code"]
        except (KeyError, ValueError, TypeError):
            code = None
        if code == "E404":
            return None
        raise RuntimeError(f"npm registry lookup failed ({code or result.returncode})")
    value = json.loads(result.stdout)
    if not isinstance(value, str) or not value.startswith("sha512-"):
        raise RuntimeError("registry returned no SHA-512 integrity for this exact version")
    return value


def ensure(run, registry, name, version, archive):
    manifest = json.loads(members(archive)["package/package.json"])
    if (manifest.get("name"), manifest.get("version")) != (name, version):
        raise ValueError("npm archive identity differs from the authorized target/version")
    publishing = manifest.get("publishConfig", {})
    if publishing != ({"registry": registry} if name == SCOPED else {}):
        raise ValueError("unexpected npm publishConfig")
    expected = integrity(archive.read_bytes())
    found = lookup(run, registry, name, version)
    if found is None:
        result = run(["publish", str(archive.resolve()), f"--registry={registry}",
                      "--ignore-scripts", "--fetch-retries=0", "--json"])
        # If a competing attempt already registered it, only accept matching content.
        for _ in range(5 if result.returncode == 0 else 1):
            found = lookup(run, registry, name, version)
            if found is not None:
                break
            if result.returncode == 0:
                from time import sleep
                sleep(2)
        if found is None:
            raise RuntimeError(f"npm publish did not yield a readable version (exit {result.returncode})")
    if found != expected:
        raise RuntimeError("existing registry content differs; refusing replacement")
    print(f"{registry} {name}@{version} {expected}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("version")
    parser.add_argument("archive", type=Path)
    args = parser.parse_args()
    npm = shutil.which("npm.cmd" if sys.platform == "win32" else "npm")
    if not npm:
        parser.error("npm is required")

    def run(argv):
        return subprocess.run([npm, *argv], capture_output=True, text=True, timeout=120)

    ensure(run, *TARGETS[args.target], args.version, args.archive)


if __name__ == "__main__":
    main()
