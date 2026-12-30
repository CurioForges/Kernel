"""Generate official native language bindings from the Rust-derived ABI metadata."""
import argparse
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent
T = ROOT / "templates"
META = ROOT.parent / "include" / "atelier-abi.json"

def write(out, name, content):
    p = out / name
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(content, encoding="utf-8", newline="\n")

def camel(s):
    return "".join(x.capitalize() for x in s.split("_"))

def generate(out, metadata=META):
    out = Path(out)
    spec = json.loads(Path(metadata).read_text(encoding="utf-8"))
    fs = spec["exports"]
    by_name = {f["name"]: f for f in fs}
    assert len(by_name) == len(fs)
    assert spec["callback"]["params"] == ["uint64_t", "const char *"]
    assert spec["callback"]["return"] == "char *"
    assert spec["abi_major"] == 2, "review ABI adapter compatibility"
    # Every function is generated; refuse an unsupported ABI change rather than silently omit it.
    py, js, rs, go, raw = [], [], [], [], []
    rust_type = {"uint64_t":"u64", "uint32_t":"u32", "char *":"*mut c_char",
                 "const char *":"*const c_char", "atelier_callback":"Option<Callback>", "void":"()"}
    for f in fs:
        name = f["name"]
        n = name.removeprefix("atelier_")
        ps = f["params"]
        args = [p["name"] for p in ps]
        decl = ", ".join(args)
        trailing = len(ps)
        while trailing and ps[trailing-1]["nullable"]:
            trailing -= 1
        py_decl = ", ".join(a + ("=None" if i >= trailing else "") for i,a in enumerate(args))
        values = ", ".join(args) + ("," if len(args)==1 else "")
        py.append(f"    def {n}(self{', ' if args else ''}{py_decl}):\n        return self._call({name!r}, ({values}))\n")
        js.append(f"  {n}({decl}) {{ return this._call({name!r}, [{decl}]); }}")
        if f["ownership"] == "owned_envelope":
            py.append(f"    async def {n}_async(self{', ' if args else ''}{py_decl}):\n        return await self._async({name!r}, ({values}))\n")
            js.append(f"  {n}Async({decl}) {{ return this._call({name!r}, [{decl}], true); }}")
        raw.append(f"    pub fn {name}({', '.join(p['name']+': '+rust_type[p['type']] for p in ps)}) -> {rust_type[f['return']]};")
        # The generated wrappers convert only FFI values, never business contracts.
        rparams, rprep, rargs = [], [], []
        gparams, gprep, gargs = [], [], []
        for p in ps:
            a, enc, nullable = p["name"], p["encoding"], p["nullable"]
            if enc == "integer":
                rparams.append(a+': '+rust_type[p["type"]]); rargs.append(a)
                gparams.append(a+' '+rust_type[p['type']].replace('u','uint',1)); gargs.append('C.'+p['type']+'('+a+')')
            elif enc == "callback":
                rparams.append(a+": Option<Callback>"); rargs.append(a)
                gparams.append(a+" *Callback"); gargs.append("callbackPtr("+a+")")
            elif enc == "owned":
                rparams.append(a+": Option<Owned>"); rargs.append(a+".map_or(std::ptr::null_mut(), Owned::transfer)")
                gparams.append(a+" *Owned"); gargs.append("consume("+a+")")
            else:
                rt = "&Value" if enc == "json" else "&str"
                rparams.append(a+": "+("Option<"+rt+">" if nullable else rt))
                rprep.append(f"    let {a} = {('optional_json' if nullable else 'required_json') if enc=='json' else ('optional_text' if nullable else 'required_text')}({a})?;")
                rargs.append(a+".as_ref().map_or(std::ptr::null(), |s| s.as_ptr())")
                gparams.append(a+(" any" if enc=="json" else " *string" if nullable else " string"))
                if enc=="json":
                    gprep.append(f"    c_{a}, err := jsonArg({a}, {str(nullable).lower()}); if err != nil {{ return nil, err }}; defer C.free(unsafe.Pointer(c_{a}))")
                else:
                    gprep.append(f"    c_{a}, err := textArg({a}, {str(nullable).lower()}); if err != nil {{ return nil, err }}; defer C.free(unsafe.Pointer(c_{a}))")
                gargs.append("c_"+a)
        rcall=f"unsafe {{ raw::{name}({', '.join(rargs)}) }}"
        gcall=f"C.{name}({', '.join(gargs)})"
        own=f["ownership"]
        if own=="value":
            rs.append(f"pub fn {n}({', '.join(rparams)}) -> {rust_type[f['return']]} {{ {rcall} }}")
            if f["return"] == "void":
                go.append(f"func {camel(n)}({', '.join(gparams)}) {{ {gcall} }}")
            else:
                go_type = {"uint32_t":"uint32", "uint64_t":"uint64"}[f["return"]]
                go.append(f"func {camel(n)}({', '.join(gparams)}) {go_type} {{ return {go_type}({gcall}) }}")
        else:
            rs.append(f"pub fn {n}({', '.join(rparams)}) -> Result<{('Owned' if own=='callback_result' else 'Value')}, Error> {{\n"+ "\n".join(rprep)+f"\n    {('Owned::new' if own=='callback_result' else 'take')}({rcall})\n}}")
            go.append(f"func {camel(n)}({', '.join(gparams)}) ({('*Owned' if own=='callback_result' else 'Envelope')}, error) {{\n"+ "\n".join(gprep)+f"\n    return {('newOwned' if own=='callback_result' else 'take')}({gcall})\n}}")
    write(out, "python/atelier.py", (T/"python.py").read_text(encoding="utf-8").replace("# @GENERATED_SIGNATURES@", f"ABI_MAJOR = {spec['abi_major']}\nSIGNATURES = {by_name!r}").replace("# @GENERATED_METHODS@", "\n".join(py)))
    write(out, "node/index.cjs", (T/"node.cjs").read_text(encoding="utf-8").replace("// @GENERATED_SIGNATURES@", f"const ABI_MAJOR = {spec['abi_major']};\nconst signatures = {json.dumps(by_name,ensure_ascii=False)};").replace("// @GENERATED_METHODS@", "\n".join(js)))
    write(out, "node/package.json", json.dumps({"name":"@atelier/native","version":spec["package_version"],"private":True,"main":"index.cjs","dependencies":{"koffi":"2.16.4"}},indent=2)+"\n")
    write(out, "rust/src/lib.rs", (T/"rust.rs").read_text(encoding="utf-8").replace("// @RAW@", "\n".join(raw)).replace("// @METHODS@", "\n\n".join(rs)))
    for file in ("Cargo.toml","build.rs"):
        write(out, f"rust/{file}", (T/f"rust-{file}").read_text(encoding="utf-8").replace("@VERSION@",spec["package_version"]))
    write(out, "go/atelier.go", (T/"go.go").read_text(encoding="utf-8").replace("// @METHODS@", "\n\n".join(go)))
    for file in ("go.mod", "bridge.h", "bridge.c"):
        write(out, f"go/{file}", (T/file).read_text(encoding="utf-8"))
    # Canonical newlines keep the same commit reproducible across checkout platforms.
    write(out,"go/atelier.h",Path(metadata).with_name("atelier.h").read_text(encoding="utf-8"))
    write(out,"atelier-abi.json",Path(metadata).read_text(encoding="utf-8"))
    write(out,"README.md",(T/"README.md").read_text(encoding="utf-8"))
    for source, destination in {
        "contract.json":"example-contract.json", "python.py":"python/example.py",
        "node.cjs":"node/example.cjs", "rust.rs":"rust/examples/echo.rs",
        "go.go":"go/cmd/echo/main.go",
    }.items():
        write(out,destination,(ROOT/"examples"/source).read_text(encoding="utf-8"))
    return out

if __name__ == "__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("output",type=Path)
    p.add_argument("--metadata",type=Path,default=META)
    a=p.parse_args()
    generate(a.output,a.metadata)
