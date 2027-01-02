"""Shared Gitea release operations for the Kernel workflow."""

import json
import os
import subprocess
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
            raise ValueError(f"Refusing to overwrite release asset {file.name}")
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
