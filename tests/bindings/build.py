"""Build actual generated Rust and Go peers against a matching native library."""
from pathlib import Path
import os
import shutil
import subprocess
import sys

root=Path(__file__).resolve().parents[2]
os.chdir(root)
lib=Path(sys.argv[1]).resolve()
dll=lib/("atelier_client.dll" if os.name=="nt" else "libatelier_client.dylib" if sys.platform=="darwin" else "libatelier_client.so")
generated=root/"target/generated-bindings"
subprocess.run([sys.executable,"client/bindings/generate.py",str(generated)],check=True)
out=root/"target/ffi";out.mkdir(parents=True,exist_ok=True)
exe=".exe" if os.name=="nt" else ""
rust=generated/"rust"
(rust/"examples").mkdir(exist_ok=True)
shutil.copyfile(root/"tests/bindings/rust.rs",rust/"examples/probe.rs")
env=dict(os.environ,ATELIER_CLIENT=str(dll),CARGO_TARGET_DIR=str(root/"target/binding-rust"))
subprocess.run(["cargo","build","--manifest-path",str(rust/"Cargo.toml"),"--example","probe"],env=env,check=True)
shutil.copy2(root/"target/binding-rust/debug/examples"/("probe"+exe),out/("binding_rust"+exe))
go=generated/"go"
(go/"cmd/probe").mkdir(parents=True,exist_ok=True)
shutil.copyfile(root/"tests/bindings/go.go",go/"cmd/probe/main.go")
env=dict(os.environ,CGO_ENABLED="1",CGO_LDFLAGS=os.environ.get("CGO_LDFLAGS","")+f' "-L{lib.as_posix()}"')
subprocess.run(["go","build","-o",str(out/("binding_go"+exe)),"./cmd/probe"],cwd=go,env=env,check=True)
