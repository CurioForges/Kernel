"""Native-only package acceptance. No cross-built or missing row counts as a pass."""
import hashlib
import os
import platform
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

target = sys.argv[1]
host = {"linux":"linux", "darwin":"darwin", "win32":"windows"}[sys.platform]
arch = {"amd64":"x86_64","x86_64":"x86_64","arm64":"aarch64","aarch64":"aarch64"}
cpu = arch[platform.machine().lower()]
assert target == host + "-" + ("arm64" if host == "darwin" and cpu == "aarch64" else cpu)
assert subprocess.check_output(["go","env","GOARCH"],text=True).strip() == {"aarch64":"arm64","x86_64":"amd64"}[cpu]
assert "host: " + cpu + "-" in subprocess.check_output(["rustc","-vV"],text=True)
assert subprocess.check_output(["node","-p","process.arch"],text=True).strip() == {"aarch64":"arm64","x86_64":"x64"}[cpu]
archive, = Path("dist/packages").glob(f"*-runtime-{target}-v*.*")
print(platform.platform(), platform.machine(), archive.name, hashlib.sha256(archive.read_bytes()).hexdigest(), flush=True)


def run(*args, **env):
    subprocess.run(args, check=True, env=dict(os.environ, **env), timeout=600)


with tempfile.TemporaryDirectory(prefix="native-",dir="target") as tmp:
    stage = Path(tmp).resolve()
    shutil.unpack_archive(archive, stage)
    lib = stage / {"linux":"libatelier_client.so", "darwin":"libatelier_client.dylib", "windows":"atelier_client.dll"}[host]
    binary = stage / ("atelier-kernel.exe" if host=="windows" else "atelier-kernel")
    assert not (stage / "sdk").exists()
    assert (stage/"include/atelier.h").read_bytes() == Path("client/include/atelier.h").read_bytes()
    run(sys.executable, "tests/ffi/ownership.py", lib)
    run(sys.executable, "scripts/smoke_runtime.py", binary)
    run(sys.executable, "tests/ffi/build.py", stage, stage / "include")
    run("cargo","test","--locked","--test","sdk_e2e","--","--include-ignored","--test-threads=1","--nocapture",
        PROBE_LIB=str(stage), ATELIER_CLIENT=str(lib))
    run("cargo","test","--locked","--test","rust_sdk_e2e","--","--ignored","--test-threads=1",
        ATELIER_CLIENT=str(lib))

    # Reuse the actual regression inputs, with Python driving each standalone
    # consumer instead of loading the DLL. The managed-port case is Rust-only.
    for lang in ("go", "c", "rust"):
        exe = Path("target/ffi") / ("probe_" + lang + (".exe" if host == "windows" else ""))
        print(f"Standalone {lang} ABI vectors", flush=True)
        report = stage / f"{lang}.operations"
        options = dict(ATELIER_CLIENT=str(lib), NATIVE_VECTOR=str(exe.resolve()),
                       NATIVE_REPORT=str(report))
        run("cargo", "test", "--locked", "--test", "sdk_e2e", "python::",
            "--", "--test-threads=1", **options)
        run("cargo", "test", "--locked", "--test", "rust_sdk_e2e", "--", "--ignored",
            "--skip", "rust_managed_ports", "--test-threads=1", **options)
        ops = sorted(set(report.read_text().splitlines()))
        print(f"{lang} operations with ABI responses ({len(ops)}):", *ops, flush=True)
