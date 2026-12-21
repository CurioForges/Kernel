"""Probe OS loader dependencies and bundled SQLite in a clean release process."""
import argparse
import ctypes
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from native_linux_libraries import check as linux_loader


def windows_modules(process):
    from ctypes import wintypes

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    open_process = kernel.OpenProcess
    open_process.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    open_process.restype = wintypes.HANDLE
    enum = kernel.K32EnumProcessModules
    enum.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.HMODULE),
                     wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
    enum.restype = wintypes.BOOL
    filename = kernel.K32GetModuleFileNameExW
    filename.argtypes = [wintypes.HANDLE, wintypes.HMODULE, wintypes.LPWSTR, wintypes.DWORD]
    filename.restype = wintypes.DWORD
    close = kernel.CloseHandle
    close.argtypes = [wintypes.HANDLE]
    close.restype = wintypes.BOOL
    query_and_read = 0x0400 | 0x0010
    handle = open_process(query_and_read, False, process.pid)
    if not handle:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        capacity = 128
        for _ in range(4):
            modules = (wintypes.HMODULE * capacity)()
            used = wintypes.DWORD()
            if not enum(handle, modules, ctypes.sizeof(modules), ctypes.byref(used)):
                raise ctypes.WinError(ctypes.get_last_error())
            if used.value <= ctypes.sizeof(modules):
                break
            capacity = used.value // ctypes.sizeof(wintypes.HMODULE) + 32
        else:
            raise ValueError("Windows module list did not stabilize")
        output = []
        for module in modules[:used.value // ctypes.sizeof(wintypes.HMODULE)]:
            path = ctypes.create_unicode_buffer(32768)
            size = filename(handle, module, path, len(path))
            if not size or size >= len(path):
                raise ValueError(f"Cannot identify a loaded module: Win32 error {ctypes.get_last_error()}")
            output.append(path.value)
        return output
    finally:
        close(handle)


def macho_install_names(output):
    # Pass -L only for the same-revision executable, not arbitrary dylibs.
    # Names may refer to dyld shared-cache entries, not stand-alone files.
    names = re.findall(r"^\s+(.+) \(compatibility version [^\n]+\)$", output, re.MULTILINE)
    if not names:
        raise ValueError("otool did not report any Mach-O install names")
    return names


def check_no_external_sqlite(names):
    sqlite = [name for name in names if re.search(
        r"^(?:lib)?(?:winsqlite3|sqlite3|sqlite)(?:[.\-_]|$)", Path(name).name, re.IGNORECASE)]
    if sqlite:
        raise ValueError(f"Bundled SQLite must not depend on a separate SQLite library: {sqlite}")


def wait_for_database(process, db):
    deadline = time.monotonic() + 12
    last_error = None
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise ValueError(f"Release kernel exited before the SQLite probe: {process.returncode}")
        if db.is_file():
            try:
                # Read-only observation of the kernel's new, isolated file.
                conn = sqlite3.connect(db.as_uri() + "?mode=ro", uri=True, timeout=0.2)
                try:
                    schema = {name for name, in conn.execute(
                        "SELECT name FROM sqlite_schema WHERE type='table'")}
                    if {"messages", "audit"} <= schema:
                        if conn.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
                            raise ValueError("Kernel-created SQLite database failed integrity_check")
                        return sorted(schema)
                finally:
                    conn.close()
            except sqlite3.OperationalError as exc:
                last_error = str(exc)
        time.sleep(0.1)
    raise ValueError(f"Kernel did not initialize its SQLite schema: {last_error}")


def check(exe):
    exe = exe.resolve(strict=True)
    env = {key: value for key, value in os.environ.items()
           if not key.upper().startswith(("LD_", "DYLD_", "ATELIER_"))}
    with exe.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    with tempfile.TemporaryDirectory(prefix="atelier-native-loader-") as tmp:
        root = Path(tmp)
        db = root / "probe.db"
        config = root / "kernel_boot.json"
        config.write_text(json.dumps({"db_path": str(db), "web_ui_enabled": False, "domains": []}),
                          encoding="utf-8")
        log = root / "runtime.log"
        with log.open("wb") as output:
            proc = subprocess.Popen([exe, "--config", config, "--headless"], cwd=root, env=env,
                                    stdout=output, stderr=subprocess.STDOUT)
            try:
                tables = wait_for_database(proc, db)
                if sys.platform == "win32":
                    modules = windows_modules(proc)
                    if not modules or not any(Path(p).samefile(exe) for p in modules):
                        raise ValueError("Windows did not enumerate the release process image")
                    libraries = [p for p in modules if p.lower().endswith(".dll")]
                    if not libraries or not all(Path(p).is_file() for p in libraries):
                        raise ValueError("Windows did not report usable loaded DLLs")
                    report = {"method": "live Windows module enumeration", "loaded": libraries}
                elif sys.platform == "darwin":
                    output = subprocess.check_output(
                        ["/usr/bin/otool", "-L", exe], env=env, timeout=10, encoding="utf-8")
                    libraries = macho_install_names(output)
                    report = {"method": "Mach-O install names and live native startup",
                              "install_names": libraries}
                elif sys.platform.startswith("linux"):
                    report = linux_loader(exe)
                    libraries = list(report["resolved"])
                    report["method"] = "ELF interpreter resolution and live native startup"
                else:
                    raise ValueError(f"Unsupported test platform: {sys.platform}")
                check_no_external_sqlite(libraries)
                if proc.poll() is not None:
                    raise ValueError(f"Release process quit during probe: {proc.returncode}")
            finally:
                if proc.poll() is None:
                    proc.terminate()
                try:
                    proc.wait(timeout=6)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=4)
                print(log.read_text(encoding="utf-8", errors="replace"), file=sys.stderr)
    return {**report, "binary_sha256": digest, "sqlite_tables": tables,
            "sqlite_integrity_check": "ok", "external_sqlite_library": False}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    print(json.dumps(check(parser.parse_args().exe), sort_keys=True))
