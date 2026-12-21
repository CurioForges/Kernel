"""Check actual denied C4 directory writes and recovery with the release binary (Unix)."""
import argparse
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check(exe):
    if os.geteuid() == 0:
        raise ValueError("Use an ordinary Unix user; root does not witness mode-bit denial")
    with tempfile.TemporaryDirectory(prefix="atelier-c4-mode-") as temp:
        root = Path(temp).resolve()
        files = root / "files"
        files.mkdir()
        keep = files / "unrelated.fixture"
        keep.write_bytes(b"preserve")
        conf = root / "kernel_boot.json"
        conf.write_text(json.dumps({"db_path": "./kernel.db", "project_root": "./files", "domains": []}),
                        encoding="utf-8")
        args = [str(exe.resolve(strict=True)), "--config", str(conf), "--headless"]

        def c4_results(stderr):
            rows = [json.loads(line.removeprefix("[KernelPreflight] "))
                    for line in stderr.splitlines() if line.startswith("[KernelPreflight] ")]
            return [r for r in rows if r["check_id"] == "E02" and Path(r["path"]) == files]

        ready = "Microkernel runtime active"

        mode = files.stat().st_mode & 0o777
        try:
            files.chmod(0o500)
            try:
                (files / "write-probe").mkdir()
            except PermissionError as err:
                print(json.dumps({"uid": os.geteuid(), "mode": "0500", "access_errno": err.errno}), flush=True)
            else:
                raise ValueError("OS permitted the fixture write; no denial was tested")
            failed = subprocess.run(args, cwd=root, capture_output=True, text=True,
                                    encoding="utf-8", errors="replace", timeout=25)
            print("DENIED", failed.returncode, failed.stdout, failed.stderr, flush=True)
            rows = c4_results(failed.stderr)
            require(failed.returncode > 0 and ready not in failed.stdout,
                    "denied boot must not become ready")
            require(len(rows) == 1 and rows[0]["status"] == "failed" and
                    rows[0]["reason"] == "required_directory_not_writable",
                    "expected a precise C4 E02 denial")
            require(not (root / "kernel.db").exists(), "denied prerequisites created a ledger")
            require(list(files.iterdir()) == [keep] and keep.read_bytes() == b"preserve",
                    "denied boot changed the fixture")
        finally:
            files.chmod(mode)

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
                rows = c4_results(contents(stderr))
                require(len(rows) == 1 and rows[0]["status"] == "passed",
                        "C4 directory probe did not succeed after restoration")
                require((root / "kernel.db").is_file(), "recovered boot did not open the ledger")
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
        print("RESULT: OS denial, preflight refusal and recovery verified", flush=True)



if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    check(parser.parse_args().exe)
