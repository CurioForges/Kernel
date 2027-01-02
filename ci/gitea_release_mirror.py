"""Mirror an already published GitHub release to Gitea without rebuilding."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

from github_distribution import verify_files, payload_names
from kernel_release import find, request, upload

UPSTREAM = "https://github.com/CurioForges/Kernel"


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def download(url, destination, token=None):
    headers = {"Accept": "application/octet-stream", "User-Agent": "Atelier-Kernel-release-mirror"}
    if token:
        if urlsplit(url).netloc != urlsplit(os.environ["GITEA_URL"]).netloc:
            raise ValueError("refusing to send Gitea credentials to a different host")
        headers["Authorization"] = f"token {token}"
    with urlopen(Request(url, headers=headers), timeout=900) as response, destination.open("wb") as output:
        import shutil
        shutil.copyfileobj(response, output)


def published_github(tag):
    # Anonymous REST API calls on shared runners are rate limited. The names
    # are already defined by the distribution contract, and unauthenticated
    # release-download URLs only expose published assets; verify all five
    # before creating a tag or release in Gitea.
    runtime_names = set(payload_names(tag[1:]))
    names = runtime_names | {name + ".sha256" for name in runtime_names} | {"SHA256SUMS.txt"}
    return {
        "name": f"Atelier Kernel {tag}",
        "body": git("show", f"{tag}:docs/releases/RELEASE_{tag[1:]}.md")
                + f"\n\n[GitHub release and changes]({UPSTREAM}/releases/tag/{tag})\n",
        "assets": [{"name": name, "browser_download_url": f"{UPSTREAM}/releases/download/{tag}/{name}"}
                   for name in sorted(names)],
    }

def mirror(tag):
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag):
        raise ValueError("invalid release tag")
    # Require source synchronization before authorizing any Gitea release.
    git("fetch", UPSTREAM + ".git", "tag", tag)
    commit = git("rev-parse", f"{tag}^{{commit}}")
    subprocess.run(["git", "merge-base", "--is-ancestor", commit, "HEAD"], check=True)
    tag_ref = f"refs/tags/{tag}"
    upstream_tag = git("ls-remote", UPSTREAM + ".git", tag_ref).split()[0]
    if git("rev-parse", tag_ref) != upstream_tag:
        raise ValueError("local tag differs from published GitHub tag")
    release = published_github(tag)
    with tempfile.TemporaryDirectory(prefix="release-mirror-") as temp:
        packages = Path(temp) / "packages"
        packages.mkdir()
        runtime_names = set(payload_names(tag[1:]))
        expected_names = runtime_names | {name + ".sha256" for name in runtime_names} | {"SHA256SUMS.txt"}
        actual_names = [asset["name"] for asset in release["assets"]]
        if len(actual_names) != len(expected_names) or set(actual_names) != expected_names:
            raise ValueError("unexpected GitHub release asset inventory")
        for asset in release["assets"]:
            name = asset["name"]
            if Path(name).name != name:
                raise ValueError("invalid asset name")
            download(asset["browser_download_url"], packages / name)
        verify_files(tag[1:], packages)

        git("push", "origin", tag_ref)
        target = find(f"/tags/{tag}")
        if target is None or target["commit"]["sha"] != commit:
            raise ValueError("Gitea tag differs from GitHub")
        existing = find(f"/releases/tags/{tag}")
        if existing is None:
            existing = request("POST", "/releases", {
                "tag_name": tag, "name": release["name"],
                "body": release["body"], "draft": True,
            })
        assets = {asset["name"]: asset for asset in existing["assets"]}
        expected = {path.name for path in packages.iterdir()}
        if set(assets) - expected:
            raise ValueError("existing Gitea release contains unexpected assets")
        if existing["draft"]:
            upload(existing, [packages / name for name in sorted(expected - assets.keys())])
        checked = request("GET", f"/releases/{existing['id']}")
        downloaded = Path(temp) / "checked"
        downloaded.mkdir()
        for asset in checked["assets"]:
            if asset["name"] not in expected:
                raise ValueError("unexpected mirrored asset")
            download(asset["browser_download_url"], downloaded / asset["name"], os.environ["GITEA_TOKEN"])
        verify_files(tag[1:], downloaded)
        # Compare verified checksums too; never replace a previously published package.
        for file in packages.iterdir():
            if file.name.endswith(".txt") or file.name.endswith(".sha256"):
                if file.read_bytes() != (downloaded / file.name).read_bytes():
                    raise ValueError("mirrored checksum differs from GitHub")
        if checked["draft"]:
            request("PATCH", f"/releases/{existing['id']}", {"draft": False})
        print(f"Gitea release {tag} mirrors the verified GitHub bytes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag")
    mirror(parser.parse_args().tag)
