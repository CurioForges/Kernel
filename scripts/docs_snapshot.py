#!/usr/bin/env python3
"""Freeze docs in the authoritative release commit; never overwrite an archive."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

CURRENT = Path("docs/current")
VERSIONS = Path("docs/versions")
TAG = re.compile(r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)")
LEGACY = "v0.0.9"


def git(*args):
    return subprocess.check_output(["git", *args])


def read_json(path):
    return json.loads(path.read_bytes())


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8", newline="\n")


def untagged_release_candidate(tag):
    branch = os.environ.get("GITHUB_HEAD_REF") or git("branch", "--show-current").decode().strip()
    if branch != "release/" + tag:
        return False
    # A released tag is immutable; only a cancelled, never-tagged candidate
    # may refresh its prepared snapshot from the new committed current docs.
    return subprocess.run(["git", "show-ref", "--verify", "--quiet", "refs/tags/" + tag]).returncode == 1


def create(tag, refresh=False):
    if not TAG.fullmatch(tag):
        raise ValueError("Expected a stable release tag: vMAJOR.MINOR.PATCH")
    manifest = Path("Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version = "([^"]+)"$', manifest, re.MULTILINE)
    if match is None:
        raise ValueError("Kernel package version was not found")
    version = match[1]
    if "v" + version != tag:
        raise ValueError("Document snapshot tag must match the kernel release version")
    dest = VERSIONS / tag
    if dest.is_symlink() or (dest.exists() and not (refresh and untagged_release_candidate(tag))):
        raise ValueError(f"Refusing to overwrite frozen documentation: {dest}")
    if refresh and (not dest.is_dir() or not untagged_release_candidate(tag)):
        raise ValueError("Refresh requires an existing untagged snapshot on its release branch")
    prefix = CURRENT.as_posix() + "/"
    entries = git("ls-tree", "-r", "-z", "HEAD", "--", CURRENT.as_posix()).decode().split("\0")
    tracked = {}
    for row in filter(None, entries):
        info, filename = row.split("\t", 1)
        mode, kind, object_id = info.split()
        if mode not in ("100644", "100755") or kind != "blob":
            raise ValueError(f"Non-regular documentation source: {filename}")
        tracked[filename.removeprefix(prefix)] = object_id
    if "pages.json" not in tracked:
        raise ValueError("Missing tracked current documentation manifest")
    with tempfile.TemporaryDirectory(dir=VERSIONS) as tmp:
        prepared = Path(tmp) / "snapshot"
        for name, obj in sorted(tracked.items()):
            path = prepared / name if name == "pages.json" else prepared / "source" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(git("cat-file", "blob", obj))
        write_json(prepared / "snapshot.json", {"source_root": CURRENT.as_posix()})
        (prepared / "README.md").write_text(
            f"# Atelier Kernel {tag} documentation snapshot\n\n"
            f"[Documentation website](https://curioforges.github.io/Kernel/docs/{tag}/) · "
            f"[Release assets](https://github.com/CurioForges/Kernel/releases/tag/{tag})\n",
            encoding="utf-8", newline="\n")
        if refresh:
            previous = Path(tmp) / "previous"
            dest.rename(previous)
            try:
                prepared.rename(dest)
            except OSError:
                previous.rename(dest)
                raise
        else:
            prepared.rename(dest)
    print(f"Prepared immutable documentation snapshot for {tag}")


def archive_paths(root):
    return {p.relative_to(root).as_posix() for p in root.rglob("*") if p.is_file()}


def verify_snapshot(folder, ref=None):
    tag = folder.name
    meta = read_json(folder / "snapshot.json")
    is_legacy = tag == LEGACY
    source_root = "docs" if is_legacy else CURRENT.as_posix()
    if meta.get("source_root") != source_root:
        raise ValueError(f"Unexpected source directory for {tag}")
    rev = git("rev-parse", "--verify", ref or f"refs/tags/{tag}^{{commit}}").decode().strip()
    if is_legacy and meta.get("source_commit") != rev:
        raise ValueError("v0.0.9 must be restored from the verified release tag")
    origin = git("ls-tree", "-r", "--name-only", rev, "--", source_root).decode().splitlines()
    names = {f.removeprefix(source_root + "/") for f in origin}
    if is_legacy:
        names = {n for n in names if n in {
            "INDEX.md", "ARCHITECTURE.md", "CONSTITUTION.md", "GITHUB_DISTRIBUTION.md",
            "MESSAGE_IDENTITY.md", "QUICKSTART.md", "SDK_CONTRACT.md", "VARIANT_GUIDE.md",
        } or n.startswith(("sdk/", "capabilities/"))}
    else:
        if "pages.json" not in names:
            raise ValueError(f"{tag} has no current documentation manifest")
        names.remove("pages.json")
        if (folder / "pages.json").read_bytes().replace(b"\r\n", b"\n") != git(
                "show", f"{rev}:{source_root}/pages.json"):
            raise ValueError(f"Changed page manifest in {tag}")
    actual = archive_paths(folder / "source")
    if actual != names:
        raise ValueError(f"Snapshot file set differs from {tag}: {sorted(actual ^ names)}")
    for filename in sorted(names):
        content = (folder / "source" / filename).read_bytes()
        if content.replace(b"\r\n", b"\n") != git("show", f"{rev}:{source_root}/{filename}"):
            raise ValueError(f"Snapshot differs from {tag}: {filename}")
    for group, slug, title, filename in read_json(folder / "pages.json"):
        if filename not in actual:
            raise ValueError(f"Snapshot manifest points outside frozen sources: {filename}")
    print(f"{tag}: {len(names)} frozen source files match {rev}")


def guard(base):
    # Compare the proposed tree to the target branch, including uncommitted changes
    # when invoked locally. The only exception is the one-time, tag-verified bootstrap.
    baseline = git("ls-tree", "--name-only", base, "--", CURRENT.as_posix()).strip()
    changed = set(git("diff", "--no-renames", "--name-only", "-z", base, "--", VERSIONS.as_posix()).decode().split("\0"))
    changed.discard("")
    untracked = git("ls-files", "--others", "--exclude-standard", "-z", "--", VERSIONS.as_posix())
    changed.update(n for n in untracked.decode().split("\0") if n)
    changed.discard("docs/versions/README.md")
    if not baseline:
        changed.discard("docs/versions/current.json")
        prefix = VERSIONS / LEGACY
        migration = {n for n in changed if n.startswith(prefix.as_posix() + "/")}
        if migration:
            verify_snapshot(prefix)
            allowed = {prefix / f for f in ("README.md", "pages.json", "snapshot.json")}
            allowed.update(prefix / "source" / f for f in archive_paths(prefix / "source"))
            # The old curated tree is being removed; no additional historical
            # files may survive the migration outside the verified layout.
            extra = {prefix / f for f in archive_paths(prefix)} - allowed
            if extra:
                raise ValueError(f"Unexpected legacy archive files: {sorted(map(str, extra))}")
            changed -= migration
    # A release PR may add exactly one new snapshot, bound to its committed
    # version transition and current documentation tree. Existing snapshots
    # remain immutable. No public tag is needed before the release is merged.
    if changed and baseline:
        version_pattern = re.compile(r'^version = "([^"]+)"$', re.MULTILINE)
        before = version_pattern.search(git("show", f"{base}:Cargo.toml").decode())
        after = version_pattern.search(git("show", "HEAD:Cargo.toml").decode())
        if before and after and before[1] != after[1]:
            tag = "v" + after[1]
            prefix = VERSIONS / tag
            if TAG.fullmatch(tag) and not git("ls-tree", base, "--", prefix.as_posix()).strip():
                new_files = {prefix / f for f in archive_paths(prefix)}
                allowed = {prefix / f for f in ("README.md", "pages.json", "snapshot.json")}
                allowed.update(prefix / "source" / f for f in archive_paths(prefix / "source"))
                if new_files == allowed and {Path(n) for n in changed} == allowed:
                    verify_snapshot(prefix, "HEAD")
                    print(f"Verified new release snapshot {tag}; existing snapshots unchanged")
                    changed.clear()
    if changed and baseline:
        # The only existing-snapshot exception is a new release PR for an
        # unpublished current version (e.g. a cancelled pre-publication run).
        after = re.search(r'^version = "([^"]+)"$', git("show", "HEAD:Cargo.toml").decode(), re.MULTILINE)
        if after:
            tag = "v" + after[1]
            prefix = VERSIONS / tag
            if TAG.fullmatch(tag) and untagged_release_candidate(tag) and all(
                    n.startswith(prefix.as_posix() + "/") for n in changed):
                allowed = {prefix / f for f in ("README.md", "pages.json", "snapshot.json")}
                allowed.update(prefix / "source" / f for f in archive_paths(prefix / "source"))
                if {prefix / f for f in archive_paths(prefix)} == allowed:
                    verify_snapshot(prefix, "HEAD")
                    changed.clear()
    if changed:
        raise ValueError("Normal pull requests cannot modify frozen docs: " + ", ".join(sorted(changed)))
    print("Frozen documentation guard passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["create", "refresh", "verify", "guard"])
    parser.add_argument("ref")
    args = parser.parse_args()
    if args.action in ("create", "refresh", "verify") and not TAG.fullmatch(args.ref):
        parser.error("Expected a stable release tag")
    try:
        if args.action in ("create", "refresh"):
            create(args.ref, refresh=args.action == "refresh")
        elif args.action == "verify":
            verify_snapshot(VERSIONS / args.ref)
        else:
            guard(args.ref)
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        parser.exit(1, f"{exc}\n")


if __name__ == "__main__":
    main()
