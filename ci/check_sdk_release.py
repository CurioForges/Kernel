"""Require an exact version from a stable published Kernel release."""
import argparse
from pathlib import Path
import re
import subprocess
import tomllib

from github_distribution import check_ascii
import hashlib


def release_version(tag):
    if not re.fullmatch(r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", tag):
        raise ValueError("expected a stable vMAJOR.MINOR.PATCH tag")
    return tag[1:]


def check_tag(tag, main):
    version = release_version(tag)
    ref = f"refs/tags/{tag}"
    sha = subprocess.check_output(["git", "rev-parse", "--verify", f"{ref}^{{commit}}"], text=True).strip()
    subprocess.run(["git", "merge-base", "--is-ancestor", sha, main], check=True)
    manifest = subprocess.check_output(["git", "show", f"{sha}:Cargo.toml"])
    if tomllib.loads(manifest.decode("utf-8"))["package"]["version"] != version:
        raise ValueError("release tag and kernel manifest version differ")
    # This file was introduced with the native registry workflows. Checking the
    # tagged tree, not today's checkout, excludes pre-rollout Releases without
    # guessing the first release version or relying on publish timestamps.
    if not subprocess.check_output(["git", "ls-tree", "--name-only", sha, "--", "ci/check_sdk_release.py"]):
        raise ValueError("release predates native SDK registry rollout; historical backfill is disabled")
    return sha


def check_asset(path):
    with path.open("rb") as stream:
        value = hashlib.file_digest(stream, "sha256").hexdigest()
    check_ascii(path.with_name(path.name + ".sha256"), f"{value}  {path.name}\n", False)
    return value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    tag = actions.add_parser("tag")
    tag.add_argument("tag")
    tag.add_argument("main")
    assets = actions.add_parser("assets")
    assets.add_argument("paths", type=Path, nargs="+")
    args = parser.parse_args()
    if args.action == "tag":
        print(check_tag(args.tag, args.main))
    else:
        for path in args.paths:
            print(f"{check_asset(path)}  {path.name}")


if __name__ == "__main__":
    main()
