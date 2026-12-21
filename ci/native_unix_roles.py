"""Exercise real non-root and root kernel startup on a disposable Unix runner."""
import argparse
import json
import os
import pwd
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

from native_c4_permissions import require


READY = "Microkernel runtime active"


def ordinary_role():
    sudo_uid, sudo_gid = os.environ.get("SUDO_UID"), os.environ.get("SUDO_GID")
    if sudo_uid and sudo_gid and int(sudo_uid) != 0:
        return int(sudo_uid), int(sudo_gid)
    nobody = pwd.getpwnam("nobody")
    require(nobody.pw_uid != 0, "Fixture needs an actual non-root Unix account")
    return nobody.pw_uid, nobody.pw_gid


def create_fixture(root, name, uid, gid):
    fixture = root / name
    fixture.mkdir(mode=0o755)
    for resource in ("db", "files"):
        directory = fixture / resource
        directory.mkdir(mode=0o700)
        os.chown(directory, uid, gid)
    config = fixture / "boot.json"
    config.write_text(json.dumps({"db_path": "./db/kernel.db", "project_root": "./files",
                                  "domains": []}), encoding="utf-8")
    return fixture


def diagnostics(stderr):
    return [json.loads(line.removeprefix("[KernelPreflight] "))
            for line in stderr.splitlines() if line.startswith("[KernelPreflight] ")]


def read(path):
    return path.read_text(encoding="utf-8", errors="replace")


def boot(exe, fixture, uid, gid, expect_ready):
    args = [str(exe), "--config", str(fixture / "boot.json"), "--headless"]
    stdout = fixture / "stdout.txt"
    stderr = fixture / "stderr.txt"
    db = fixture / "db" / "kernel.db"
    actual_uid = None
    with stdout.open("wb") as out, stderr.open("wb") as err:
        proc = subprocess.Popen(args, cwd=fixture, stdin=subprocess.DEVNULL,
                                stdout=out, stderr=err, user=uid, group=gid, extra_groups=[])
        try:
            end = time.monotonic() + 20
            if not expect_ready:
                code = proc.wait(timeout=20)
                rows = diagnostics(read(stderr))
                require(code > 0 and READY not in read(stdout),
                        "ordinary identity became ready with privileged-only resources")
                require(any(row["check_id"] == "E02" and row["status"] == "failed"
                            and Path(row["path"]) in (fixture / "db", fixture / "files")
                            and row["reason"] == "required_directory_not_writable" for row in rows),
                        "privileged-only directory did not produce its E02 diagnosis")
                require(not list((fixture / "db").iterdir()) and not list((fixture / "files").iterdir()),
                        "denied boot left resource residue")
            else:
                while READY not in read(stdout):
                    require(proc.poll() is None and time.monotonic() < end,
                            "kernel did not become ready: " + read(stderr))
                    time.sleep(.025)
                actual_uid = int(subprocess.check_output(
                    ["ps", "-o", "uid=", "-p", str(proc.pid)], text=True, timeout=3).strip())
                require(proc.poll() is None and actual_uid == uid,
                        f"kernel identity mismatch: expected effective uid {uid}, saw {actual_uid}")
                require(db.is_file() and db.stat().st_uid == uid,
                        "ready kernel did not create a ledger owned by its actual identity")
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=3)
    print(json.dumps({"requested_uid": uid, "effective_uid": actual_uid, "expected_ready": expect_ready,
                      "fixture": fixture.name, "returncode": proc.returncode}), flush=True)


def check(exe):
    require(os.geteuid() == 0, "Run this test as root only in an authorized disposable test environment")
    uid, gid = ordinary_role()
    # A private random fixture is readable to both identities; neither touches any runtime instance.
    with tempfile.TemporaryDirectory(prefix="atelier-native-roles-") as directory:
        root = Path(directory).resolve()
        root.chmod(0o755)
        executable = root / "atelier-kernel"
        shutil.copyfile(exe.resolve(strict=True), executable)
        executable.chmod(0o755)
        ordinary = create_fixture(root, "ordinary", uid, gid)
        privileged = create_fixture(root, "privileged", 0, 0)
        boot(executable, ordinary, uid, gid, expect_ready=True)
        boot(executable, privileged, uid, gid, expect_ready=False)
        boot(executable, privileged, 0, 0, expect_ready=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    check(parser.parse_args().exe)
