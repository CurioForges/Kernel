"""Shared Gitea release operations for the Kernel workflow."""

import json
import os
from pathlib import Path
import subprocess
import sys
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen


def request(method, path, payload=None):
    server = os.environ["GITEA_URL"].rstrip("/")
    repo = os.environ["GITHUB_REPOSITORY"]
    data = json.dumps(payload).encode("utf-8") if payload is not None else None
    headers = {"Authorization": f"token {os.environ['GITEA_TOKEN']}", "Accept": "application/json"}
    if data is not None:
        headers["Content-Type"] = "application/json"
    req = Request(f"{server}/api/v1/repos/{repo}{path}", data=data, headers=headers, method=method)
    with urlopen(req, timeout=60) as response:
        raw = response.read()
        return json.loads(raw) if raw else None


def find(path):
    try:
        return request("GET", path)
    except HTTPError as error:
        if error.code != 404:
            raise
        return None


def upload(release, files):
    existing = {asset["name"]: asset["id"] for asset in release["assets"]}
    path = f"/releases/{release['id']}/assets"
    server = os.environ["GITEA_URL"].rstrip("/")
    repo = os.environ["GITHUB_REPOSITORY"]
    for file in files:
        if file.name in existing:
            request("DELETE", f"{path}/{existing[file.name]}")
        query = urlencode({"name": file.name})
        subprocess.run(
            [
                "curl", "--fail", "--silent", "--show-error", "--max-time", "900",
                "--config", "-", "--form", f"attachment=@{file}", "--output", os.devnull,
                f"{server}/api/v1/repos/{repo}{path}?{query}",
            ],
            input=f'header = "Authorization: token {os.environ["GITEA_TOKEN"]}"\n',
            text=True,
            check=True,
        )
        print(f"  uploaded {file.name} ({file.stat().st_size} bytes)", flush=True)


def prepare():
    tag = os.environ["TAG"]
    sha = os.environ["COMMIT_SHA"]
    tag_info = find(f"/tags/{tag}")
    if tag_info is None:
        request("POST", "/tags", {"tag_name": tag, "target": sha, "message": f"release {tag}"})
    elif tag_info["commit"]["sha"] != sha:
        raise SystemExit(f"{tag} points to a different commit")

    release = find(f"/releases/tags/{tag}")
    if release is None:
        release = request("POST", "/releases", {
            "tag_name": tag,
            "name": f"Atelier Kernel {tag}",
            "body": Path("release-notes.md").read_text(encoding="utf-8"),
            "draft": True,
        })
    if not release["draft"]:
        raise SystemExit(f"{tag} is already published")
    upload(release, sorted(Path("qualified").iterdir()))
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        output.write(f"release_id={release['id']}\n")


def publish():
    release_id = os.environ["RELEASE_ID"]
    tag = os.environ["TAG"]
    version = tag[1:]
    # This inventory must come from the already verified distribution, not a Gitea build.
    expected = {
        f"atelier_sdk-{version}-py3-none-any.whl",
        f"atelier-sdk-{version}.tgz",
        f"atelier-sdk-{version}.crate",
        f"Atelier-Kernel-runtime-linux-x86_64-{tag}.tar.gz",
        f"Atelier-Kernel-runtime-linux-aarch64-{tag}.tar.gz",
        f"Atelier-Kernel-runtime-windows-x86_64-{tag}.zip",
        f"Atelier-Kernel-runtime-darwin-arm64-{tag}.tar.gz",
    }
    expected |= {name + ".sha256" for name in expected} | {"qualified-release.json", "SHA256SUMS.txt"}
    release = request("GET", f"/releases/{release_id}")
    missing = expected - {asset["name"] for asset in release["assets"]}
    if missing:
        raise SystemExit("Missing release assets: " + ", ".join(sorted(missing)))
    release = request("PATCH", f"/releases/{release_id}", {"draft": False})
    print(f"Published {release['html_url']}")


if __name__ == "__main__":
    {"prepare": prepare, "publish": publish}[sys.argv[1]]()
