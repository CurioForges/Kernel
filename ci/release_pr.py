"""Bind a release PR to the exact full-gate runtime archives; never rebuild at publish."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib

from github_distribution import PLATFORMS, runtime_name, verify_files

REPO = "CurioForges/Kernel"
VERSION = re.compile(r"v[0-9]+\.[0-9]+\.[0-9]+")
SHA = re.compile(r"[0-9a-f]{40}")


def command(*args):
    return subprocess.check_output(args, text=True).strip()


def git(*args):
    return command("git", *args)


def gh(*args):
    return json.loads(command("gh", "api", *args))


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def tag_from_branch(branch):
    tag = branch.removeprefix("release/")
    if branch == tag or not VERSION.fullmatch(tag):
        raise ValueError("release branch must be release/vMAJOR.MINOR.PATCH")
    return tag


def validate_version(tag):
    if not VERSION.fullmatch(tag):
        raise ValueError("invalid release version")
    version = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    if tag != "v" + version:
        raise ValueError("release branch and Cargo version mismatch")
    return version


def source(tag):
    validate_version(tag)
    subprocess.run(["python", "scripts/check_release.py"], check=True)
    # There is intentionally no tag on the candidate yet.
    from sys import path
    path.insert(0, str(Path.cwd() / "scripts"))
    from docs_snapshot import verify_snapshot
    verify_snapshot(Path("docs/versions") / tag, "HEAD")


def identity(tag, head, pr, run, attempt):
    if not SHA.fullmatch(head) or min(pr, run, attempt) <= 0:
        raise ValueError("invalid source or workflow identity")
    return {"tag": tag, "head": head, "pr": pr, "run": run, "attempt": attempt}


def candidate(args):
    version = validate_version(args.tag)
    head = git("rev-parse", "HEAD")
    expected = identity(args.tag, head, args.pr, args.run, args.attempt)
    gate = json.loads(args.gate.read_text(encoding="utf-8"))
    if gate.get("revision") != head or gate.get("passed") is not True:
        raise ValueError("full native gate not passed for candidate")
    packages = args.directory / "packages"
    for platform in PLATFORMS:
        name = runtime_name(version, platform)
        report = json.loads((args.evidence / f"native-{platform}" / "report.json").read_text(encoding="utf-8"))
        if report.get("revision") != head or report.get("platform") != platform or report.get("profile") != "full":
            raise ValueError(f"{platform}: wrong acceptance identity")
        if report.get("artifacts", {}).get(name) != digest(packages / name):
            raise ValueError(f"{platform}: archive differs from the tested archive")
    verify_files(version, packages, write=True)
    manifest = {**expected, "tree": git("rev-parse", "HEAD^{tree}"),
                "files": {path.name: digest(path) for path in sorted(packages.iterdir())}}
    (args.directory / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


def verified_manifest(directory, expected, source_tree):
    manifest = json.loads((directory / "manifest.json").read_text(encoding="utf-8"))
    if any(manifest.get(key) != value for key, value in expected.items()):
        raise ValueError("candidate identity mismatch")
    if manifest.get("tree") != source_tree:
        raise ValueError("merged tree differs from full-gate source")
    version = expected["tag"][1:]
    packages = directory / "packages"
    verify_files(version, packages)
    actual = {path.name: digest(path) for path in sorted(packages.iterdir())}
    if manifest.get("files") != actual:
        raise ValueError("candidate archive or checksum bytes changed")
    return manifest


def verify(args):
    validate_version(args.tag)
    if git("rev-parse", "HEAD") != args.merge:
        raise ValueError("checkout is not the authorized merge commit")
    head_tree = git("rev-parse", args.head + "^{tree}")
    if git("rev-parse", "HEAD^{tree}") != head_tree:
        raise ValueError("merged tree differs from full-gate source")
    subprocess.run(["git", "merge-base", "--is-ancestor", args.merge, "origin/master"], check=True)
    verified_manifest(args.directory, identity(args.tag, args.head, args.pr, args.run, args.attempt), head_tree)


def resolve(pr_number):
    pr = gh(f"repos/{REPO}/pulls/{pr_number}")
    if (pr.get("merged") is not True or pr["base"]["ref"] != "master"
            or pr["head"]["repo"]["full_name"] != REPO
            or pr["base"]["repo"]["full_name"] != REPO):
        raise ValueError("not a merged same-repository release PR")
    branch = pr["head"]["ref"]
    tag = tag_from_branch(branch)
    head = pr["head"]["sha"]
    merge = pr["merge_commit_sha"]
    if not SHA.fullmatch(head) or not SHA.fullmatch(merge):
        raise ValueError("invalid PR revisions")
    runs = gh(f"repos/{REPO}/actions/workflows/native-client.yml/runs?head_sha={head}&event=pull_request&per_page=100")["workflow_runs"]
    # GitHub can omit pull_requests; the immutable candidate manifest also binds the PR and run attempt.
    for run in runs:
        if (run["event"] == "pull_request" and run["head_sha"] == head and run["head_branch"] == branch
                and run["head_repository"]["full_name"] == REPO and run["status"] == "completed"
                and run["conclusion"] == "success"):
            name = f"release-candidate-{head}-{run['run_attempt']}"
            artifacts = gh(f"repos/{REPO}/actions/runs/{run['id']}/artifacts?per_page=100")["artifacts"]
            if sum(a["name"] == name and not a["expired"] for a in artifacts) == 1:
                result = {**identity(tag, head, pr_number, run["id"], run["run_attempt"]), "merge": merge, "artifact": name}
                with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
                    for key, value in result.items():
                        output.write(f"{key}={value}\n")
                return
    raise ValueError("no successful full-gate run with matching retained candidate artifact")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    for name in ("candidate", "verify"):
        p = commands.add_parser(name)
        p.add_argument("--tag", required=True)
        p.add_argument("--pr", required=True, type=int)
        p.add_argument("--run", required=True, type=int)
        p.add_argument("--attempt", required=True, type=int)
        p.add_argument("--directory", required=True, type=Path)
        if name == "candidate":
            p.add_argument("--gate", required=True, type=Path)
            p.add_argument("--evidence", required=True, type=Path)
        else:
            p.add_argument("--head", required=True)
            p.add_argument("--merge", required=True)
    p = commands.add_parser("source")
    p.add_argument("--tag", required=True)
    p = commands.add_parser("resolve")
    p.add_argument("--pr", required=True, type=int)
    args = parser.parse_args()
    if args.action == "resolve":
        resolve(args.pr)
    elif args.action == "source":
        source(args.tag)
    else:
        {"candidate": candidate, "verify": verify}[args.action](args)


if __name__ == "__main__":
    main()

