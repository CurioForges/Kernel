"""Stage the GitHub Packages npm uploads without changing the tracked SDK."""
from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

ORIGINAL = "atelier-sdk"
SCOPED = "@curioforges/atelier-sdk"
REPOSITORY = {"type": "git", "url": "git+https://github.com/CurioForges/Kernel.git", "directory": "sdk/nodejs"}
REGISTRY = "https://npm.pkg.github.com"


def members(archive):
    with tarfile.open(archive, "r:gz") as tar:
        rows = {}
        for item in tar:
            if not item.isfile() or not item.name.startswith("package/") or item.name in rows:
                raise ValueError(f"unexpected npm archive entry: {item.name}")
            rows[item.name] = tar.extractfile(item).read()
        return rows


def pack(archive, version, output):
    original = members(archive)
    manifest = json.loads(original["package/package.json"])
    if (manifest.get("name"), manifest.get("version")) != (ORIGINAL, version):
        raise ValueError("npm package identity does not match the kernel release")
    scoped = {**manifest, "name": SCOPED, "repository": REPOSITORY,
              "publishConfig": {"registry": REGISTRY}}
    output.mkdir(parents=True, exist_ok=True)
    target = output / f"curioforges-atelier-sdk-{version}.tgz"
    if target.exists():
        raise FileExistsError(target)
    with tempfile.TemporaryDirectory() as temp:
        repo = Path(temp)
        for key, data in original.items():
            relative = Path(key.removeprefix("package/"))
            destination = (repo / relative).resolve()
            if not destination.is_relative_to(repo.resolve()) or not relative.parts:
                raise ValueError("npm archive contains an invalid path")
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_bytes(data)
        (repo / "package.json").write_text(json.dumps(scoped) + "\n", encoding="utf-8")
        npm = shutil.which("npm.cmd" if sys.platform == "win32" else "npm")
        if not npm:
            raise RuntimeError("npm is required to stage the scoped artifact")
        subprocess.run([npm, "pack", "--ignore-scripts", "--silent"], cwd=repo,
                       check=True, capture_output=True, timeout=60)
        packed = repo / target.name
        built = members(packed)
        if json.loads(built.pop("package/package.json")) != scoped:
            raise ValueError("scoped npm metadata changed unexpectedly")
        original.pop("package/package.json")
        if built != original:
            raise ValueError("scoped npm archive does not contain the same SDK")
        shutil.copyfile(packed, target)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("version")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    pack(args.archive, args.version, args.output)


if __name__ == "__main__":
    main()

