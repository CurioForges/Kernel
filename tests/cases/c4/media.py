"""Run from mounted_media. Compare the exact same ObjectHub inputs."""
import ctypes
import hashlib
import json
import mmap
import os
from pathlib import Path
import platform
import random
import statistics
import subprocess
import sys
import time

root, stage, objects, *extra, video, payload = map(Path, sys.argv[1:])
modes = {"native": (root, video, payload)}
if extra:
    modes["ordinary"] = (extra[0], extra[1]/"producer/source.mp4", extra[1]/"producer/payload.bin")
mode = os.getenv("C4_TEST_MODE", "winfsp" if os.name == "nt" else "passthrough")
modes[mode] = (stage, objects/"producer/source.mp4", objects/"producer/payload.bin")
block = bytes([95]) * (1024**2)
size = 96 * len(block)
samples = []
digests = {}
print(platform.platform(), subprocess.check_output(["ffmpeg", "-version"]).splitlines()[0], flush=True)


if os.name == "nt":
    import _winapi
    host = _winapi.OpenProcess(0x1000 | 0x10, False, os.getppid())
    child_cpu, child_peak = 0.0, 0


def windows_usage(handle, peak):
    handle = ctypes.c_void_p(int(handle))
    times = [ctypes.c_ulonglong() for _ in range(4)]
    assert ctypes.windll.kernel32.GetProcessTimes(handle, *(ctypes.byref(t) for t in times))
    info = (ctypes.c_ulonglong * 16)()
    assert ctypes.windll.psapi.GetProcessMemoryInfo(handle, info, ctypes.sizeof(info))
    return (times[2].value + times[3].value) / 10_000_000, info[1 if peak else 2] // 1024


def media_command(args):
    global child_cpu, child_peak
    with subprocess.Popen(args, stdout=subprocess.PIPE) as proc:
        output, _ = proc.communicate()
        if proc.returncode:
            raise subprocess.CalledProcessError(proc.returncode, args)
        if os.name == "nt":
            seconds, peak = windows_usage(proc._handle, True)
            child_cpu += seconds
            child_peak = max(child_peak, peak)
        return output


def usage():
    if os.name == "nt":
        seconds, peak = windows_usage(-1, True)
        return seconds + child_cpu, max(peak, child_peak)
    import resource
    me = resource.getrusage(resource.RUSAGE_SELF)
    kids = resource.getrusage(resource.RUSAGE_CHILDREN)
    return me.ru_utime + me.ru_stime + kids.ru_utime + kids.ru_stime, max(me.ru_maxrss, kids.ru_maxrss)


def hub_usage():
    if os.name == "nt":
        return windows_usage(host, False)
    fields = Path(f"/proc/{os.getppid()}/stat").read_text().rsplit(")", 1)[1].split()
    return (int(fields[11])+int(fields[12])) / os.sysconf("SC_CLK_TCK"), int(fields[21])*4096//1024


def evict():
    with payload.open("rb") as f:
        os.posix_fadvise(f.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
        with mmap.mmap(f.fileno(), size, access=mmap.ACCESS_COPY) as mm:
            anchor = ctypes.c_char.from_buffer(mm)
            vec = (ctypes.c_ubyte * (size//mmap.PAGESIZE))()
            rc = ctypes.CDLL(None).mincore(ctypes.c_void_p(ctypes.addressof(anchor)), size, vec)
            del anchor
            assert rc == 0
            return sum(v & 1 for v in vec)


def sequential(path):
    with path.open("rb", buffering=0) as f:
        buf = bytearray(len(block))
        total = 0
        while n := f.readinto(buf):
            total += n
        assert total == size
        return total


def run(test, out, source, data):
    if test in ("cold", "warm"):
        return sequential(data)
    if test == "write":
        name = out/"write.bin"
        with name.open("wb", buffering=0) as f:
            for _ in range(96):
                assert f.write(block) == len(block)
            os.fsync(f.fileno())
        assert name.stat().st_size == size
        name.unlink()
        return size
    if test == "seek":
        offsets = random.Random(99)
        digest = hashlib.sha256()
        with data.open("rb", buffering=0) as f:
            for _ in range(3000):
                f.seek(offsets.randrange(size//4096)*4096)
                digest.update(f.read(4096))
        return digest.hexdigest()
    if test == "stat":
        for _ in range(600):
            assert data.stat().st_size == size
        return 600
    name = out/"result.mp4"
    media_command(["ffmpeg","-hide_banner","-nostdin","-loglevel","error","-y","-i",source,
                    "-c:v","libx264","-preset","medium","-threads","2","-an","-movflags","+faststart",name])
    stream = json.loads(media_command(["ffprobe","-v","error","-of","json","-show_entries",
                        "stream=width,height,nb_frames,duration",name]))["streams"][0]
    assert (stream["width"],stream["height"],int(stream["nb_frames"]),float(stream["duration"])) == (1280,720,240,8)
    digest = hashlib.sha256(name.read_bytes()).hexdigest()
    name.unlink()
    return digest


for test in ["cold", "warm", "write", "seek", "stat", "transcode"]:
    if test == "cold" and os.name == "nt":
        continue
    for i in range(6):
        names = list(modes)
        k = i % len(names)
        for name in names[k:] + names[:k]:
            if test == "warm":
                sequential(modes[name][2])
            pages = evict() if test == "cold" else None
            cpu, _ = usage()
            hub, _ = hub_usage()
            start = time.perf_counter()
            result = run(test, *modes[name])
            elapsed = time.perf_counter() - start
            end, peak = usage()
            done, rss = hub_usage()
            row = dict(test=test, mode=name, round=i, seconds=elapsed, cpu=end-cpu, peak_kib=peak,
                       hub_cpu=None if hub is None else done-hub, hub_rss_kib=rss,
                       resident_before=pages, result=result)
            print(json.dumps(row), flush=True)
            assert digests.setdefault(test, result) == result
            samples.append(row)
    med = {m: statistics.median(r["seconds"] for r in samples if r["mode"]==m and r["test"]==test) for m in modes}
    print(test, med, {m: round((sec/med["native"]-1 if test=="transcode" else med["native"]/sec)*100,2)
                      for m,sec in med.items()}, flush=True)

if os.name == "nt":
    _winapi.CloseHandle(host)
