"""Register the exact published SDK assets in the canonical Gitea namespaces."""
import argparse
from email.parser import BytesParser
import io
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
import urllib.error
import urllib.request
import zipfile

from check_sdk_release import check_asset, check_tag, release_version
from stage_github_npm import members

HOST = "https://git.curioforge.top"
REPO = "Atelier/core-kernel"
OWNER = "Atelier"
NAME = "atelier-sdk"
PACKAGES = f"/api/packages/{OWNER}"
FILES = f"/api/v1/packages/{OWNER}"
CRATES_IO = "https://github.com/rust-lang/crates.io-index"


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def request(path, token, *, upload=None, missing_ok=False):
    headers = {"Authorization": f"token {token}"}
    if upload is not None:
        headers = {"Authorization": f"Bearer {token}", "Content-Type": "application/octet-stream",
                   "Accept": "application/json"}
    req = urllib.request.Request(HOST + path, data=upload, headers=headers,
                                 method="PUT" if upload is not None else "GET")
    try:
        with urllib.request.build_opener(NoRedirect()).open(req, timeout=60) as reply:
            return reply.read()
    except urllib.error.HTTPError as error:
        if missing_ok and error.code == 404:
            return None
        raise RuntimeError(f"Gitea {req.method} {path} returned HTTP {error.code}") from None


def names(version):
    return {"pypi": f"atelier_sdk-{version}-py3-none-any.whl", "npm": f"{NAME}-{version}.tgz",
            "cargo": f"{NAME}-{version}.crate"}


def download(tag, out, token):
    version = release_version(tag)
    release = json.loads(request(f"/api/v1/repos/{REPO}/releases/tags/{tag}", token))
    if (release.get("tag_name"), release.get("draft"), release.get("prerelease")) != (tag, False, False):
        raise ValueError("not the specified stable published Gitea Release")
    out.mkdir()
    for filename in names(version).values():
        for name in (filename, filename + ".sha256"):
            path = f"/{REPO}/releases/download/{tag}/{name}"
            assets = [item for item in release["assets"] if item["name"] == name]
            if len(assets) != 1 or assets[0]["browser_download_url"] != HOST + path:
                raise ValueError(f"Release lacks a unique canonical asset: {name}")
            body = request(path, token)
            if not body or len(body) != assets[0]["size"]:
                raise ValueError(f"incomplete asset: {name}")
            (out / name).write_bytes(body)
        check_asset(out / filename)


def cargo_body(payload, version):
    """Use Cargo's publish Web API rather than repackaging a released .crate."""
    with tarfile.open(fileobj=io.BytesIO(payload), mode="r:gz") as archive:
        def read(name):
            path = f"{NAME}-{version}/{name}"
            entries = [item for item in archive.getmembers() if item.name == path]
            if len(entries) != 1 or not entries[0].isfile():
                raise ValueError(f"expected a single regular crate member: {name}")
            with archive.extractfile(entries[0]) as stream:
                return stream.read().decode("utf-8")

        manifest = tomllib.loads(read("Cargo.toml"))
        package = manifest["package"]
        if (package["name"], package["version"]) != (NAME, version):
            raise ValueError("crate identity differs from the authorized release")
        if "publish" in package or "workspace" in manifest:
            raise ValueError("crate publishing constraints/workspace must be reviewed")
        deps = []

        def dependencies(tables, target=None):
            for key, kind in (("dependencies", "normal"), ("dev-dependencies", "dev"),
                              ("build-dependencies", "build")):
                for alias, dep in tables.get(key, {}).items():
                    if isinstance(dep, str):
                        dep = {"version": dep}
                    if dep.keys() - {"version", "package", "features", "optional", "default-features"}:
                        raise ValueError(f"unsupported crate dependency source or option: {alias}")
                    deps.append(dict(name=dep.get("package", alias), version_req=dep["version"],
                                     features=dep.get("features", []), optional=dep.get("optional", False),
                                     default_features=dep.get("default-features", True), target=target,
                                     kind=kind, registry=CRATES_IO,
                                     explicit_name_in_toml=alias if "package" in dep else None))

        dependencies(manifest)
        for target, tables in manifest.get("target", {}).items():
            dependencies(tables, target)
        meta = dict(name=NAME, vers=version, deps=deps, features=manifest.get("features", {}),
                    badges={}, readme_file=package.get("readme"), license_file=package.get("license-file"),
                    rust_version=package.get("rust-version"))
        for key in ("authors", "keywords", "categories"):
            meta[key] = package.get(key, [])
        for key in ("description", "documentation", "homepage", "license", "repository", "links"):
            meta[key] = package.get(key)
        meta["readme"] = read(meta["readme_file"]) if meta["readme_file"] else None

    encoded = json.dumps(meta, separators=(",", ":")).encode("utf-8")
    return struct.pack("<I", len(encoded)) + encoded + struct.pack("<I", len(payload)) + payload


def identical(kind, version, path, digest, token):
    data = request(f"{FILES}/{kind}/{NAME}/{version}/files", token, missing_ok=True)
    if data is None:
        return False
    files = json.loads(data)
    # We release one immutable file per language per version.
    if (len(files) != 1 or files[0].get("name") != path.name
            or files[0].get("sha256") != digest or files[0].get("size") != path.stat().st_size):
        raise RuntimeError(f"{kind} {NAME}@{version} differs; refusing replacement")
    return True


def run_tool(command, env):
    result = subprocess.run(command, env=env, capture_output=True, timeout=120)
    if result.returncode:
        raise RuntimeError(f"{command[0]} publish failed with exit {result.returncode}")


def publish_npm(path, version, token, temp):
    npm = shutil.which("npm.cmd" if os.name == "nt" else "npm")
    if not npm:
        raise ValueError("npm is required")
    registry = HOST + PACKAGES + "/npm/"
    config = temp / "npmrc"
    # npm expands the reference; the config file never contains the token.
    config.write_text(f"registry={registry}\n//{registry.split('://', 1)[1]}:_authToken=${{GITEA_PACKAGE_TOKEN}}\n",
                      encoding="ascii")
    run_tool([npm, "publish", str(path.resolve()), f"--userconfig={config}", f"--registry={registry}",
              f"--tag=release-{version}", "--ignore-scripts", "--fetch-retries=0", "--json"], dict(os.environ, GITEA_PACKAGE_TOKEN=token))


def publish(tag, directory, token, username):
    version = release_version(tag)
    assets = {kind: directory / filename for kind, filename in names(version).items()}
    digests = {kind: check_asset(path) for kind, path in assets.items()}
    npm = json.loads(members(assets["npm"])["package/package.json"])
    if (npm.get("name"), npm.get("version"), npm.get("publishConfig", {})) != (NAME, version, {}):
        raise ValueError("unexpected Gitea npm identity or publishConfig")
    with zipfile.ZipFile(assets["pypi"]) as wheel:
        member = f"atelier_sdk-{version}.dist-info/METADATA"
        if wheel.namelist().count(member) != 1:
            raise ValueError("expected one Python SDK METADATA record")
        meta = BytesParser().parsebytes(wheel.read(member))
        if (meta.get_all("Name"), meta.get_all("Version")) != ([NAME], [version]):
            raise ValueError("wheel identity differs from the authorized release")
    cargo = cargo_body(assets["cargo"].read_bytes(), version)
    packages = json.loads(request(f"{FILES}?limit=1", token))
    if not isinstance(packages, list):
        raise ValueError("Gitea organization packages endpoint did not return a list")

    # Check all destinations before making the first write.
    exists = {kind: identical(kind, version, path, digests[kind], token) for kind, path in assets.items()}
    for kind, path in assets.items():
        if not exists[kind]:
            error = None
            try:
                if kind == "cargo":
                    reply = json.loads(request(f"{PACKAGES}/cargo/api/v1/crates/new", token, upload=cargo))
                    if reply.get("errors"):
                        raise RuntimeError("Cargo registry returned errors")
                elif kind == "npm":
                    with tempfile.TemporaryDirectory() as temp:
                        publish_npm(path, version, token, Path(temp))
                else:
                    run_tool([sys.executable, "-m", "twine", "upload", "--non-interactive",
                              "--repository-url", HOST + PACKAGES + "/pypi", str(path.resolve())],
                             dict(os.environ, TWINE_USERNAME=username, TWINE_PASSWORD=token))
            except (RuntimeError, subprocess.TimeoutExpired, urllib.error.URLError) as exc:
                error = exc
            for attempt in range(5):
                if identical(kind, version, path, digests[kind], token):
                    break
                if attempt < 4:
                    time.sleep(2)
            else:
                raise RuntimeError(f"{kind} publish did not yield an identical readable version") from error
        print(f"{kind} {NAME}@{version} {digests[kind]}", flush=True)


def account_name(token):
    account = json.loads(request("/api/v1/user", token))
    login = account.get("login") if isinstance(account, dict) else None
    if not isinstance(login, str) or not login.strip():
        raise ValueError("Gitea did not return the release token account login")
    return login


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("download", "publish"))
    parser.add_argument("tag")
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    check_tag(args.tag, "HEAD")
    if args.action == "download":
        download(args.tag, args.directory, os.environ["GITEA_RELEASE_READ_TOKEN"])
    else:
        token = os.environ["GITEA_PACKAGE_TOKEN"]
        publish(args.tag, args.directory, token, account_name(token))


if __name__ == "__main__":
    main()
