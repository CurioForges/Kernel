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
    if host == "windows":
        import json
        spec = json.loads(Path("ci/winfsp.json").read_text(encoding="utf-8"))
        assert hashlib.sha256((stage / spec["url"].rsplit("/", 1)[1]).read_bytes()).hexdigest() == spec["sha256"]
    assert not (stage / "sdk").exists()
    assert (stage/"include/atelier.h").read_text() == Path("client/include/atelier.h").read_text()
    run(sys.executable, "tests/ffi/ownership.py", lib)
    run(sys.executable, "scripts/smoke_runtime.py", binary)
    compiler = {"CC":os.environ["ATELIER_FFI_CC"]} if os.environ.get("ATELIER_FFI_CC") else {}
    run(sys.executable, "tests/ffi/build.py", stage, stage / "include", **compiler)
    run(sys.executable, "tests/bindings/build.py", stage, "--package")
    run("cargo","test","--locked","--test","sdk_e2e","--","--include-ignored","--test-threads=1","--nocapture",
        PROBE_LIB=str(stage), ATELIER_CLIENT=str(lib))
    run("cargo","test","--locked","--test","rust_sdk_e2e","--","--ignored","--test-threads=1",
        ATELIER_CLIENT=str(lib))
