"""Verify write-denied database and C4 roots using native permissions."""
import argparse
import contextlib
import csv
import re
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


@contextlib.contextmanager
def denied_directory(path):
    if os.name == "nt":
        output = subprocess.check_output(["whoami.exe", "/user", "/fo", "csv", "/nh"],
                                         timeout=10).decode("ascii", errors="replace")
        sid = next((row[1] for row in csv.reader(output.splitlines())
                    if len(row) == 2 and re.fullmatch(r"S-1-[0-9-]+", row[1])), None)
        require(sid is not None, "Cannot identify current Windows account SID")

        def acl(*args):
            subprocess.run(["icacls.exe", path, *args], check=True, timeout=10)

        # Explicitly deny adding files and subdirectories for this test identity.
        # Never modify inheritance or touch a directory outside the temporary fixture.
        acl("/deny", f"*{sid}:(WD,AD)")
        try:
            yield "Windows DACL: deny add-file/add-directory"
        finally:
            acl("/remove:d", f"*{sid}")
    else:
        require(os.geteuid() != 0, "Use an ordinary Unix user for mode-bit denial")
        mode = path.stat().st_mode & 0o777
        path.chmod(0o500)
        try:
            yield "Unix directory mode 0500"
        finally:
            path.chmod(mode)


def check(exe):
    for key in ("project_root", "database_parent"):
        check_resource(exe, key)


def check_resource(exe, denied):
    with tempfile.TemporaryDirectory(prefix="atelier-c4-mode-") as temp:
        root = Path(temp).resolve()
        files = root / "files"
        files.mkdir()
        database = root / "db"
        database.mkdir()
        ledger = database / "kernel.db"
        denied_path = files if denied == "project_root" else database
        keep = files / "unrelated.fixture"
        keep.write_bytes(b"preserve")
        conf = root / "kernel_boot.json"
        conf.write_text(json.dumps({"db_path": "./db/kernel.db", "project_root": "./files", "domains": []}),
                        encoding="utf-8")
        args = [str(exe.resolve(strict=True)), "--config", str(conf), "--headless"]

        def resource_results(stderr, resource):
            rows = [json.loads(line.removeprefix("[KernelPreflight] "))
                    for line in stderr.splitlines() if line.startswith("[KernelPreflight] ")]
            return [r for r in rows if r["check_id"] == "E02" and Path(r["path"]).samefile(resource)]

        ready = "Microkernel runtime active"

        with denied_directory(denied_path) as method:
            for attempt in ((denied_path / "write-probe").mkdir,
                            lambda: (denied_path / "file-probe").write_bytes(b"no")):
                try:
                    attempt()
                except PermissionError as err:
                    print(json.dumps({"resource": denied, "method": method,
                                      "access_errno": err.errno, "winerror": getattr(err, "winerror", None)}),
                          flush=True)
                else:
                    raise ValueError("OS permitted a fixture write; no denial was tested")
            failed = subprocess.run(args, cwd=root, capture_output=True, text=True,
                                    encoding="utf-8", errors="replace", timeout=25)
            print("DENIED", failed.returncode, failed.stdout, failed.stderr, flush=True)
            rows = resource_results(failed.stderr, denied_path)
            require(failed.returncode > 0 and ready not in failed.stdout,
                    "denied boot must not become ready")
            require(len(rows) == 1 and rows[0]["status"] == "failed" and
                    rows[0]["reason"] == "required_directory_not_writable",
                    "expected a precise E02 denial for " + denied)
            require(not ledger.exists() and not list(database.iterdir()),
                    "denied prerequisites created a ledger or left database residue")
            require(list(files.iterdir()) == [keep] and keep.read_bytes() == b"preserve",
                    "denied boot changed the fixture")

        def contents(path):
            return path.read_text(encoding="utf-8", errors="replace")

        stdout, stderr = root / "boot.out", root / "boot.err"
        with stdout.open("wb") as out, stderr.open("wb") as err:
            host = subprocess.Popen(args, cwd=root, stdin=subprocess.DEVNULL, stdout=out, stderr=err)
            try:
                deadline = time.monotonic() + 20
                while ready not in contents(stdout):
                    require(host.poll() is None and time.monotonic() < deadline,
                            "restored permissions did not allow boot")
                    time.sleep(0.025)
                require(host.poll() is None, "recovered host is not active")
                for resource in (files, database):
                    rows = resource_results(contents(stderr), resource)
                    require(len(rows) == 1 and rows[0]["status"] == "passed",
                            f"Directory probe did not succeed after restoration: {resource.name}")
                require(ledger.is_file(), "recovered boot did not open the ledger")
                require(list(files.iterdir()) == [keep] and keep.read_bytes() == b"preserve",
                        "recovered boot left C4 residue or changed the fixture")
            finally:
                if host.poll() is None:
                    host.terminate()
                    try:
                        host.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        host.kill()
                        host.wait(timeout=3)
                print("RECOVERY OUTPUT", contents(stdout), contents(stderr), flush=True)
        print(json.dumps({"resource": denied, "method": method, "denial": True, "recovered": True}), flush=True)



if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    check(parser.parse_args().exe)
