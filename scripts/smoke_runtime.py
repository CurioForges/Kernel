"""Verify initialization, live attachment, and recovery with a packaged runtime."""

import ctypes
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import uuid


def stop(host):
    if os.name == "nt":
        from ctypes import wintypes

        win = ctypes.WinDLL("kernel32", use_last_error=True)
        win.OpenEventW.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.LPCWSTR)
        win.OpenEventW.restype = wintypes.HANDLE
        win.SetEvent.argtypes = (wintypes.HANDLE,)
        win.CloseHandle.argtypes = (wintypes.HANDLE,)
        event = win.OpenEventW(2, False, f"Local\\AtelierKernelShutdown-{host.pid}")
        if not event:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            if not win.SetEvent(event):
                raise ctypes.WinError(ctypes.get_last_error())
        finally:
            win.CloseHandle(event)
    else:
        host.terminate()
    if host.wait(timeout=20) != 0:
        raise RuntimeError("Kernel did not shut down cleanly")


def smoke(binary):
    binary = str(Path(binary).resolve())
    env = os.environ.copy()
    with tempfile.TemporaryDirectory(prefix="atelier-smoke-") as temp:
        root = Path(temp)
        db = root / "kernel.db"
        spec = root / "sample_py.json"
        instance = ["--db", str(db), "--root", str(root / "files")]
        if not (sys.platform.startswith("linux") or os.name == "nt"):
            rejected = subprocess.run([binary, "--init", temp], env=env, capture_output=True, timeout=60)
            if rejected.returncode == 0 or b"C4 native filesystem unsupported" not in rejected.stderr or spec.exists():
                raise RuntimeError(f"Expected C4 initialization to reject this platform: {rejected.stderr!r}")
            print(f"{sys.platform}: C4 initialization rejection verified")
            return
        subprocess.run([binary, "--init", temp], env=env, check=True, timeout=60)
        generated_spec = json.loads(spec.read_text(encoding="utf-8"))
        binding_dir = Path(generated_spec["env"]["PYTHONPATH"])
        assert binding_dir == Path(binary).parent / "bindings" / "python"
        assert (binding_dir / "atelier.py").is_file(), "missing official generated Python binding"
        assert not (root / "domains" / "demo.py").exists(), "duplicate hand-written FFI"
        subprocess.run([binary, "--check", str(spec)], env=env, check=True, timeout=60)
        pipe = f"atelier-smoke-{uuid.uuid4().hex}"
        control = [binary, "control"]
        with subprocess.Popen([binary, *instance, "--control-pipe", pipe], env=env) as host:
            try:
                deadline = time.monotonic() + 30
                while True:
                    ping = subprocess.run(
                        [*control, "ping", "--pipe", pipe], capture_output=True, timeout=10
                    )
                    if ping.returncode == 0:
                        break
                    if host.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError(f"Control host unavailable: {ping.stderr!r}")
                    time.sleep(0.05)

                subprocess.run(
                    [*control, "attach", "--pipe", pipe, "--spec", str(spec)],
                    check=True, timeout=20,
                )
                while True:
                    reply = subprocess.check_output(
                        [*control, "snapshot", "sample_py", "--pipe", pipe], timeout=10
                    )
                    status = json.loads(reply)["data"]["status"]
                    if status == "active":
                        break
                    if status == "faulted" or host.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError(f"Sample did not become ready: {reply!r}")
                    time.sleep(0.05)
                stop(host)
            finally:
                if host.poll() is None:
                    host.kill()
        subprocess.run(
            [binary, *instance, "--smoke-test", "--smoke-probe", "sample_py.ping", "ping", "Received ping"],
            check=True, env=env, timeout=120,
        )


if __name__ == "__main__":
    smoke(*sys.argv[1:])
