"""Check repeatable generation and exact method coverage without native dependencies."""
import ast
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

root=Path(__file__).resolve().parents[2]
metadata=json.loads((root/"client/include/atelier-abi.json").read_text())
expected={f["name"] for f in metadata["exports"]}
header=(root/"client/include/atelier.h").read_text()
assert expected==set(re.findall(r"\b(atelier_\w+)\(",header))
short={n.removeprefix("atelier_") for n in expected}
with tempfile.TemporaryDirectory() as t:
    a,b=Path(t)/"a",Path(t)/"b"
    for p in (a,b):
        subprocess.run([sys.executable,str(root/"client/bindings/generate.py"),str(p)],check=True)
    manifest=lambda d:{p.relative_to(d):p.read_bytes() for p in d.rglob("*") if p.is_file()}
    assert manifest(a)==manifest(b)
    py=ast.parse((a/"python/atelier.py").read_text())
    cls=next(c for c in py.body if isinstance(c,ast.ClassDef) and c.name=="Binding")
    assert short <= {f.name for f in cls.body if isinstance(f,ast.FunctionDef)}
    node=(a/"node/index.cjs").read_text()
    assert short <= set(re.findall(r"^  (\w+)\(",node,re.M))
    rust=(a/"rust/src/lib.rs").read_text()
    assert short <= set(re.findall(r"^pub fn (\w+)\(",rust,re.M))
    go=(a/"go/atelier.go").read_text()
    assert {"".join(part.capitalize() for part in n.split("_")) for n in short} <= set(re.findall(r"^func (\w+)\(",go,re.M))
    assert (a/"go/atelier.h").read_bytes()==(root/"client/include/atelier.h").read_bytes()
    assert (a/"atelier-abi.json").read_bytes()==(root/"client/include/atelier-abi.json").read_bytes()
print(f"{len(expected)} exports x four bindings: exact coverage and deterministic generation")
