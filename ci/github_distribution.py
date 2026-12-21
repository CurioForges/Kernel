"""Assemble and validate GitHub distributions using the Gitea asset layout."""
import argparse
import hashlib
from pathlib import Path
import re
import shutil
import tarfile
import tomllib
import zipfile


PLATFORMS = {
    "linux-x86_64": "tar.gz",
    "linux-aarch64": "tar.gz",
    "windows-x86_64": "zip",
    "darwin-arm64": "tar.gz",
}


def sdk_names(version):
    return (
        f"atelier_sdk-{version}-py3-none-any.whl",
        f"atelier-sdk-{version}.tgz",
        f"atelier-sdk-{version}.crate",
    )


def runtime_name(version, platform):
    return f"Atelier-Kernel-runtime-{platform}-v{version}.{PLATFORMS[platform]}"


def payload_names(version):
    return sorted((*sdk_names(version), *(runtime_name(version, p) for p in PLATFORMS)))


def bundle(version, platform):
    dist = Path("dist")
    out = dist / "packages"
    stage = dist / f"kernel-runtime-{platform}"
    stage.mkdir(parents=True)
    out.mkdir(exist_ok=True)
    exe = "atelier-kernel.exe" if platform.startswith("windows") else "atelier-kernel"
    shutil.copy2(Path("target/release") / exe, stage / exe)
    shutil.copy2("kernel_boot.json", stage / "kernel_boot.template.json")
    for name in ("README.md", "README.zh-CN.md", "SHOWCASE.md", "CONTRIBUTING.md", "SECURITY.md",
                 "CODE_OF_CONDUCT.md", "CHANGELOG.md", "LICENSE", "THIRD_PARTY_NOTICES.md", "THIRD_PARTY_LICENSES.txt"):
        shutil.copy2(name, stage / name)
    shutil.copytree("docs", stage / "docs")
    sdk = stage / "sdk"
    sdk.mkdir()
    for name in sdk_names(version):
        shutil.copy2(dist / "sdk" / name, sdk / name)
    for lang in ("python", "nodejs", "rust"):
        (sdk / lang).mkdir()
        shutil.copy2(Path("sdk") / lang / "README.md", sdk / lang / "README.md")
    files = sorted(p for p in stage.rglob("*") if p.is_file())
    archive = out / runtime_name(version, platform)
    if PLATFORMS[platform] == "zip":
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
    if not write and "qualified-release.json" in found:
        expected.add("qualified-release.json")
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
    actions.add_parser("bundle").add_argument("platform", choices=PLATFORMS)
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
