"""Sample the kernel and its two SDK peers during sdk_payload_matrix."""
import ctypes
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import threading
import time


if os.name == "nt":
    from ctypes import wintypes as w

    class Memory(ctypes.Structure):
        _fields_ = [("cb", w.DWORD), ("faults", w.DWORD), ("counters", ctypes.c_size_t * 9)]

    kernel = ctypes.WinDLL("kernel32")
    kernel.OpenProcess.restype = w.HANDLE
    kernel.CloseHandle.argtypes = [w.HANDLE]
    info = ctypes.WinDLL("psapi").GetProcessMemoryInfo
    info.argtypes = [w.HANDLE, ctypes.POINTER(Memory), w.DWORD]

    def memory(pid):
        handle = kernel.OpenProcess(0x410, False, pid)
        if handle:
            try:
                counters = Memory()
                if info(handle, ctypes.byref(counters), ctypes.sizeof(counters)):
                    return counters.counters[8] / 2**20
            finally:
                kernel.CloseHandle(handle)
else:
    def memory(pid):
        try:
            lines = Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines()
        except OSError:
            return None
        return sum(int(l.split()[1]) for l in lines if l.startswith(("Private_Dirty:", "Private_Clean:"))) / 1024


def sample(pids, samples, done):
    while not done.is_set():
        row = [memory(pid) for pid in pids]
        if None not in row:
            samples.append((time.monotonic(), row))
        done.wait(0.025)


def finish():
    done.set()
    sampler.join()
    settled = [row for t, row in samples if t > end + 0.2]
    assert settled, "no idle samples"
    active = [row for t, row in samples if t <= end]
    peaks = [max(column) for column in zip(*active)]
    idle = [statistics.median(column) for column in zip(*settled)]
    print("MEASURE88", label, wall, len(active), *(round(m, 2) for m in peaks + idle),
          ",".join(str(round(r["admit_ms"], 1)) for r in results),
          ",".join(str(round(r["total_ms"], 1)) for r in results), flush=True)


process = subprocess.Popen(sys.argv[1:], env=dict(os.environ, ATELIER_LARGE_MATRIX="1"),
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           encoding="utf8", errors="replace")
sampler = None
for line in process.stdout:
    print(line, end="", flush=True)
    if "BEGIN88 " in line:
        if sampler:
            finish()
        parts = line.split("BEGIN88 ")[1].split()
        label = " ".join(parts[:5])
        samples, done = [], threading.Event()
        sampler = threading.Thread(target=sample, daemon=True,
                                   args=(list(map(int, parts[5:])), samples, done))
        sampler.start()
    if "END88 " in line:
        end = time.monotonic()
        *_, wall, body = line.split("END88 ")[1].split(maxsplit=6)
        results = json.loads(body)
if process.wait():
    sys.exit(process.returncode)
assert sampler
finish()
