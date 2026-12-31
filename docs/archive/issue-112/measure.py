"""Isolated receipt open-loop comparison using release host and native C ABI peers."""

import argparse
import concurrent.futures
import ctypes
from ctypes import wintypes
import json
import math
import os
from pathlib import Path
import re
import sqlite3
import statistics
import subprocess
import sys
import threading
import time
import uuid

import psutil


WINDOWS = sys.platform == "win32"
FLAGS = subprocess.CREATE_NO_WINDOW if WINDOWS else 0


def graceful_stop(process):
    if WINDOWS:
        api = ctypes.WinDLL("kernel32", use_last_error=True)
        api.OpenEventW.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.LPCWSTR]
        api.OpenEventW.restype = wintypes.HANDLE
        api.SetEvent.argtypes = [wintypes.HANDLE]
        api.CloseHandle.argtypes = [wintypes.HANDLE]
        event = api.OpenEventW(2, False, f"Local\\AtelierKernelShutdown-{process.pid}")
        if not event:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            if not api.SetEvent(event):
                raise ctypes.WinError(ctypes.get_last_error())
        finally:
            api.CloseHandle(event)
    else:
        process.terminate()
    if process.wait(30):
        raise RuntimeError("kernel exited with a failure status")


def wait_ready(function, host):
    deadline = time.monotonic() + 25
    while True:
        try:
            if function():
                return
        except RuntimeError:
            if host.poll() is not None or time.monotonic() > deadline:
                raise
        if time.monotonic() > deadline:
            raise RuntimeError("kernel or peers never became ready")
        time.sleep(0.1)


def percentile(series, quantile):
    return sorted(series)[math.ceil(len(series) * quantile) - 1] if series else None


def measure(kernel, peer, run, rate, seconds):
    run.mkdir(parents=True)
    data = run / "data"
    data.mkdir()
    db_path = run / "kernel.db"
    log_path = run / "kernel.log"
    pipe = "receipt-" + uuid.uuid4().hex[:12]
    token = uuid.uuid4().hex
    environment = {**os.environ, "ATELIER_CONTROL_TOKEN": token}

    def invoke(*args):
        done = subprocess.run(
            [kernel, *map(str, args)], cwd=run, env=environment, capture_output=True,
            timeout=35, creationflags=FLAGS,
        )
        if done.returncode:
            output = (done.stderr + done.stdout).decode(errors="replace").replace(token, "[redacted]")
            raise RuntimeError(f"{args[0]} exited {done.returncode}: {output}")
        return json.loads(done.stdout)

    def control(*args):
        return invoke("control", *args, "--pipe", pipe)

    with log_path.open("wb") as log:
        host = subprocess.Popen(
            [kernel, "--control-pipe", pipe, "--control-token", token,
             "--db", db_path, "--root", data],
            cwd=run, env=environment, stdout=log, stderr=log, creationflags=FLAGS,
        )
        try:
            wait_ready(lambda: control("ping"), host)
            for index in range(8):
                name = f"bench_{index}"
                path = run / f"{name}.json"
                path.write_text(json.dumps({
                    "domain_id": name, "command": str(peer), "args": [],
                    "auto_restart": False,
                    "env": {"BENCH_DOMAIN": name, "BENCH_ROOT": str(run)},
                }), encoding="utf-8")
                control("attach", "--spec", path)

            def peers_ready():
                domains = control("list")["data"]["domains"]
                return len(domains) == 8 and all(d["status"].lower() == "active" for d in domains)

            wait_ready(peers_ready, host)
            preflight_counts = commit_counts(log_path)
            start_ms = time.time_ns() // 1_000_000 + 2500
            start = start_ms * 1000
            stop = start + seconds * 1_000_000

            def lane(index):
                target = f"bench_{index + 4}.echo"
                request = {
                    "round": "load", "rate": rate // 4, "duration_ms": seconds * 1000,
                    "start_ms": start_ms, "kind": "Durable", "target": target,
                }
                return invoke("call", f"bench_{index}.load", json.dumps({
                    "message_type": "Ephemeral", "data": request,
                }, separators=(",", ":")), "--envelope", "--db", db_path)

            host_process = psutil.Process(host.pid)
            samples = []
            stop_sampling = threading.Event()

            def sample():
                host_process.cpu_percent()
                psutil.cpu_percent()
                while not stop_sampling.wait(0.25):
                    now = time.time_ns() // 1000
                    sample = {
                        "at_us": now, "cpu": host_process.cpu_percent(),
                        "system_cpu": psutil.cpu_percent(),
                        "rss": host_process.memory_info().rss,
                    }
                    if start <= now <= stop:
                        samples.append(sample)

            sampler = threading.Thread(target=sample)
            sampler.start()
            try:
                with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
                    list(pool.map(lane, range(4)))
            finally:
                stop_sampling.set()
                sampler.join()
            graceful_stop(host)
        finally:
            if host.poll() is None:
                try:
                    graceful_stop(host)
                finally:
                    if host.poll() is None:
                        host.kill()
                        host.wait()

    source_rows = [
        json.loads((run / f"load-bench_{index}.json").read_text(encoding="utf-8"))
        for index in range(4)
    ]
    rows = [row for source in source_rows for row in source["rows"]]
    accepted = [row for row in rows if row[2]]
    completed = [row for row in accepted if row[4]]
    latencies = [(row[3] - row[1]) / 1000 for row in completed]
    planned_latencies = [(row[3] - row[0]) / 1000 for row in completed]
    summary = {
        "rate": rate, "seconds": seconds, "planned": rate * seconds,
        "accepted": len(accepted), "completed": len(completed),
        "accepted_per_s": sum(start <= row[2] < stop for row in accepted) / seconds,
        "completed_per_s": sum(start <= row[3] < stop for row in completed) / seconds,
        "end_backlog": sum(row[2] < stop for row in accepted) - sum(row[3] < stop for row in completed),
        "tail": sum(row[3] >= stop for row in completed),
        "peak_inflight_upper_bound": sum(source["max_pending"] for source in source_rows),
        "capped": any(source["capped"] for source in source_rows),
        "errors": [error for source in source_rows for error in source["errors"]],
        "p50_ms": percentile(latencies, 0.50), "p95_ms": percentile(latencies, 0.95),
        "p99_ms": percentile(latencies, 0.99), "max_ms": max(latencies, default=None),
        "planned_p95_ms": percentile(planned_latencies, 0.95),
        "submit_lag_p95_ms": percentile([(row[1] - row[0]) / 1000 for row in rows], 0.95),
        "rss_mib": max(sample["rss"] for sample in samples) / 2**20,
        "cpu_pct": statistics.mean(sample["cpu"] for sample in samples),
        "system_cpu_pct": statistics.mean(sample["system_cpu"] for sample in samples),
        "db_bytes": db_path.stat().st_size,
        "wal_bytes_after_shutdown": file_size(run / "kernel.db-wal"),
        "log_spool_db_bytes": file_size(run / "kernel.db.log-spool.sqlite"),
    }
    with sqlite3.connect(db_path) as db:
        integrity = db.execute("PRAGMA integrity_check").fetchall()
        audit = db.execute("SELECT message_id,target,status,data FROM audit").fetchall()
        live = db.execute("SELECT count(*) FROM messages").fetchone()[0]
        outbox = db.execute("SELECT count(*) FROM kernel_outbox").fetchone()[0]
    expected = {(f"bench_{i}", seq, f"bench_{i + 4}.echo") for i in range(4)
                for seq in range(rate * seconds // 4)}
    observed = set()
    for _, target, status, raw in audit:
        assert status == "completed", (target, status, raw)
        payload = json.loads(raw)
        assert payload["round"] == "load", payload
        observed.add((payload["domain"], payload["seq"], target))
    assert integrity == [("ok",)] and live == outbox == 0, (integrity, live, outbox)
    assert observed == expected and len(audit) == len(expected) == len({r[0] for r in audit})
    assert len(completed) == len(expected) and not summary["errors"] and not summary["capped"], summary
    commits = commit_counts(log_path)
    assert len(commits) == len(preflight_counts) + 1, f"missing host transaction count in {log_path}"
    summary.update(
        receipt_commits=commits[-1] - (preflight_counts[-1] if preflight_counts else 0),
        preflight_counts=preflight_counts, audited=len(audit), integrity="ok",
    )
    (run / "samples.json").write_text(json.dumps(samples, indent=2), encoding="utf-8")
    (run / "summary.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
    print(json.dumps(summary), flush=True)


def commit_counts(log_path):
    return [int(count) for count in re.findall(
        r"issue112 receipt commits=(\d+)", log_path.read_text(encoding="utf-8", errors="replace"),
    )]


def file_size(path):
    return path.stat().st_size if path.exists() else 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--peer", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rates", nargs="+", type=int, default=[160, 320, 480, 640])
    parser.add_argument("--seconds", type=int, default=5, choices=range(2, 7))
    args = parser.parse_args()
    for rate in args.rates:
        if rate < 4 or rate > 16000 or rate % 4:
            parser.error("rates must be positive multiples of four and at most 16000")
        measure(args.kernel.resolve(), args.peer.resolve(), args.output.resolve() / str(rate), rate, args.seconds)
