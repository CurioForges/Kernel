"""Promote only the exact distribution accepted by the native release matrix."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
from urllib.request import urlopen

from github_distribution import payload_names, runtime_name, sdk_names, verify_files
from native_runtime_bundle import RELEASE_LANES

RECEIPT = "qualified-release.json"
REPOSITORY = "https://github.com/CurioForges/Kernel"


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read_receipt(folder, version, tree, run=None, attempt=None):
    receipt = json.loads((folder / RECEIPT).read_text(encoding="utf-8"))
    if (receipt.get("schema") != 1 or receipt.get("version") != version
            or receipt.get("tree") != tree or not re.fullmatch(r"[0-9a-f]{40}", tree)
            or not re.fullmatch(r"[1-9][0-9]*", str(receipt.get("run")))
            or not re.fullmatch(r"[1-9][0-9]*", str(receipt.get("attempt")))
            or (run is not None and receipt.get("run") != run)
            or (attempt is not None and receipt.get("attempt") != attempt)):
        raise ValueError("Qualification receipt does not identify this source tree and run")
    if set(receipt["sha256"]) != set(payload_names(version)):
        raise ValueError("Qualification receipt has the wrong asset inventory")
    return receipt


def verify(folder, version, tree, run=None, attempt=None):
    receipt = read_receipt(folder, version, tree, run, attempt)
    verify_files(version, folder)
    for name, expected in receipt["sha256"].items():
        if sha256(folder / name) != expected:
            raise ValueError(f"Asset differs from the tested candidate: {name}")


def collect(evidence, out, version, tree, run, attempt):
    out.mkdir()
    for lane, platform in RELEASE_LANES.items():
        report_dir = evidence / f"native-{lane}"
        report = json.loads((report_dir / "result.json").read_text(encoding="utf-8"))
        if report["checks"]["runtime-bundle"]["status"] != "passed":
            raise ValueError(f"{lane}: no accepted runtime bundle")
        bundle_log = report_dir / "runtime-bundle.log"
        lines = bundle_log.read_text(encoding="utf-8", errors="replace").splitlines()
        bundle = json.loads(lines[-1])
        name = runtime_name(version, platform)
        if bundle["archive"] != name or bundle["binary_sha256"] != report["binary_sha256"]:
            raise ValueError(f"{lane}: bundle did not contain the tested binary")
        files = {name: bundle["sha256"]}
        if lane == "linux-x64":
            files.update({sdk: bundle["sdk_sha256"][sdk] for sdk in sdk_names(version)})
        for name, expected in files.items():
            source = report_dir / "candidate" / name
            if sha256(source) != expected:
                raise ValueError(f"{lane}: retained asset differs from the test output: {name}")
            shutil.copyfile(source, out / name)
    verify_files(version, out, write=True)
    receipt = dict(schema=1, version=version, tree=tree, run=run, attempt=attempt,
                   sha256={name: sha256(out / name) for name in payload_names(version)})
    (out / RECEIPT).write_text(json.dumps(receipt, sort_keys=True) + "\n", encoding="utf-8")


def fetch(folder, version, tree):
    # Consume the public, already qualified GitHub Release; Gitea does not rebuild it.
    base = f"{REPOSITORY}/releases/download/v{version}"
    folder.mkdir()
    def download(name):
        with urlopen(f"{base}/{name}", timeout=180) as source, (folder / name).open("xb") as target:
            shutil.copyfileobj(source, target)
    download(RECEIPT)
    receipt = read_receipt(folder, version, tree)
    for name in receipt["sha256"]:
        download(name)
        download(name + ".sha256")
    download("SHA256SUMS.txt")
    verify(folder, version, tree)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    command = commands.add_parser("collect")
    command.add_argument("evidence", type=Path)
    command.add_argument("folder", type=Path)
    command.add_argument("tree")
    command.add_argument("run", type=int)
    command.add_argument("attempt", type=int)
    for name in ("verify", "fetch"):
        command = commands.add_parser(name)
        command.add_argument("folder", type=Path)
        command.add_argument("version")
        command.add_argument("tree")
        if name == "verify":
            command.add_argument("run", type=int)
            command.add_argument("attempt", type=int)
    args = parser.parse_args()
    if args.command == "collect":
        import tomllib
        version = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
        collect(args.evidence, args.folder, version, args.tree, args.run, args.attempt)
    else:
        if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", args.version):
            parser.error("expected a three-part numeric version")
        if args.command == "verify":
            verify(args.folder, args.version, args.tree, args.run, args.attempt)
        else:
            fetch(args.folder, args.version, args.tree)


if __name__ == "__main__":
    main()
