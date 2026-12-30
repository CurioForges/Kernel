"""Assemble and validate GitHub distributions using the Gitea asset layout."""
import argparse
import hashlib
import json
import os
import subprocess
from urllib.request import urlopen
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tomllib
import zipfile


PLATFORMS = {
    "linux-x86_64": "tar.gz",
    "linux-aarch64": "tar.gz",
    "windows-x86_64": "zip",
    "darwin-arm64": "tar.gz",
}


# Validation-only targets are not added to the configured release inventory.
FORMATS = {**PLATFORMS, "windows-aarch64": "zip", "darwin-x86_64": "tar.gz"}


def stage_winfsp(stage):
    """Stage the pinned, unmodified upstream installer alongside the host."""
    spec = json.loads(Path("ci/winfsp.json").read_text(encoding="utf-8"))
    msi = stage / spec["url"].rsplit("/", 1)[1]
    with urlopen(spec["url"], timeout=90) as response:
        data = response.read()
    if hashlib.sha256(data).hexdigest() != spec["sha256"]:
        raise ValueError("WinFsp MSI differs from pinned release")
    msi.write_bytes(data)
    # Windows PowerShell needs its own Security module when launched by pwsh.
    env = {k: v for k, v in os.environ.items() if k.upper() != "PSMODULEPATH"}
    subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
                    "if ((Get-AuthenticodeSignature -LiteralPath $env:WINFSP_MSI).Status -ne 'Valid') { exit 1 }"],
                   env=dict(env, WINFSP_MSI=str(msi.resolve())), check=True)


def stage_client(stage, platform):
    windows = platform.startswith("windows")
    lib = "atelier_client.dll" if windows else ("libatelier_client.dylib" if platform.startswith("darwin") else "libatelier_client.so")
    shutil.copy2(Path("target/release") / lib, stage / lib)
    if windows:
        shutil.copy2("target/release/atelier_client.dll.lib", stage / "atelier_client.dll.lib")
        stage_winfsp(stage)
    shutil.copytree("client/include", stage / "include")
    for name in ("atelier.h", "atelier-abi.json"):
        declaration = stage / "include" / name
        declaration.write_text(declaration.read_text(encoding="utf-8"), encoding="utf-8", newline="\n")
    shutil.copytree("domains", stage / "domains", ignore=shutil.ignore_patterns("__pycache__"))
    # Generate language bindings from the exact packaged native ABI.
    subprocess.run([sys.executable, "client/bindings/generate.py", str(stage / "bindings")], check=True)
    return lib


def runtime_name(version, platform):
    return f"Atelier-Kernel-runtime-{platform}-v{version}.{FORMATS[platform]}"


def payload_names(version):
    return sorted(runtime_name(version, p) for p in PLATFORMS)


def bundle(version, platform):
    dist = Path("dist")
    out = dist / "packages"
    stage = dist / f"kernel-runtime-{platform}"
    stage.mkdir(parents=True)
    out.mkdir(exist_ok=True)
    exe = "atelier-kernel.exe" if platform.startswith("windows") else "atelier-kernel"
    shutil.copy2(Path("target/release") / exe, stage / exe)
    for name in ("README.md", "README.zh-CN.md", "SHOWCASE.md", "CONTRIBUTING.md", "SECURITY.md",
                 "CODE_OF_CONDUCT.md", "CHANGELOG.md", "LICENSE", "THIRD_PARTY_NOTICES.md", "THIRD_PARTY_LICENSES.txt"):
        shutil.copy2(name, stage / name)
    shutil.copytree("docs", stage / "docs")
    stage_client(stage, platform)
    files = sorted(p for p in stage.rglob("*") if p.is_file())
    archive = out / runtime_name(version, platform)
    if FORMATS[platform] == "zip":
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as packed:
            for file in files:
                packed.write(file, file.relative_to(stage).as_posix())
    else:
        with tarfile.open(archive, "w:gz") as packed:
            for file in files:
                packed.add(file, file.relative_to(stage).as_posix())


def verify_files(version, directory, write=False):
    names = payload_names(version)
    expected = set(names)
    if not write:
        expected |= {name + ".sha256" for name in names} | {"SHA256SUMS.txt"}
    found = {p.name for p in directory.iterdir()}
    if found != expected:
        raise SystemExit(f"unexpected package inventory: missing {expected - found}, extra {found - expected}")
    rows = []
    for name in names:
        with (directory / name).open("rb") as stream:
            value = hashlib.file_digest(stream, "sha256").hexdigest()
        row = f"{value}  {name}\n"
        rows.append(row)
        check_ascii(directory / (name + ".sha256"), row, write)
    check_ascii(directory / "SHA256SUMS.txt", "".join(rows), write)


def check_ascii(path, expected, write):
    if write:
        path.write_bytes(expected.encode("ascii"))
    elif path.read_text(encoding="ascii") != expected:
        raise SystemExit(f"checksum mismatch: {path.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", help="Version without the leading v; defaults to Cargo.toml")
    actions = parser.add_subparsers(dest="action", required=True)
    actions.add_parser("bundle").add_argument("platform", choices=FORMATS)
    for name in ("checksums", "verify"):
        actions.add_parser(name).add_argument("directory", type=Path)
    args = parser.parse_args()
    version = args.version
    if version is None:
        with open("Cargo.toml", "rb") as manifest:
            version = tomllib.load(manifest)["package"]["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        parser.error("expected a three-part numeric version")
    if args.action == "bundle":
        bundle(version, args.platform)
    else:
        verify_files(version, args.directory, write=args.action == "checksums")


if __name__ == "__main__":
    main()
