"""Build independent C, Go and Rust executables against the staged C ABI."""
import os
import platform
import subprocess
import sys
from pathlib import Path

lib = Path(sys.argv[1]).resolve()
include = Path(sys.argv[2]).resolve()
out = Path("target/ffi").resolve()
out.mkdir(parents=True, exist_ok=True)
ext = ".exe" if os.name == "nt" else ""
cc = os.environ.get("CC", "gcc" if os.name == "nt" else "cc")
print(platform.platform(), platform.machine(), lib, flush=True)


def build(*args, **env):
    subprocess.run(args, check=True, env=dict(os.environ, **env))


build(cc, *([] if os.name == "nt" else ["-pthread"]), "-Wall", "-Werror", "-I", include, "tests/ffi/direct.c", "-L", lib, "-latelier_client",
      "-o", out / ("direct_c" + ext))
build("go", "build", "-o", out / ("direct_go" + ext), "tests/ffi/direct.go",
      CC=cc, CGO_ENABLED="1", CGO_CFLAGS=f'"-I{include.as_posix()}"', CGO_LDFLAGS=f'"-L{lib.as_posix()}" -latelier_client')
build("rustc", "--edition=2021", "tests/ffi/direct.rs", "-L", lib, "-l",
      "dylib=atelier_client.dll" if os.name == "nt" else "dylib=atelier_client",
      "-o", out / ("direct_rust" + ext))
