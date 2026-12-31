"""Native qualification with exact test witnesses and verified same-revision gate."""
import argparse, csv, hashlib, json, os, platform, re, subprocess, sys, time, shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REQUIRED = {"linux-x86_64", "windows-x86_64"}
OPTIONAL = {"linux-aarch64"}
MAP = ROOT / "ci/native_contract_coverage.tsv"
PHASES = {"client-build","workspace","native-c4","native-pid","bindings-generation","client-example","release-build","bundle","package"}
ANSI = re.compile(r"\x1b\[[0-9;]*m")
RESULT = re.compile(r"^test (.+) \.\.\. (ok|FAILED|ignored)(?:,.*)?$")

def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f,"sha256").hexdigest()

def rows():
    with MAP.open(encoding="utf-8",newline="") as f:
        result=list(csv.DictReader(f,delimiter="\t"))
    if len(result)!=72 or len({r["id"] for r in result})!=72:
        raise ValueError("expected 72 unique original candidate IDs")
    return result

def native_platform():
    system={"Linux":"linux","Windows":"windows"}.get(platform.system())
    cpu={"amd64":"x86_64","x86_64":"x86_64","aarch64":"aarch64","arm64":"aarch64"}.get(platform.machine().lower())
    return f"{system}-{cpu}"

def parse_tests(text, tests):
    for line in text.splitlines():
        m=RESULT.fullmatch(ANSI.sub("",line.strip()))
        if m:
            name, verdict=m.groups()
            old=tests.get(name)
            if old!="FAILED" and not (old=="ok" and verdict=="ignored"):
                tests[name]=verdict

def evaluate(target, phases, tests):
    result=[]
    for r in rows():
        checks=r["windows" if target.startswith("windows") else "linux"].split(";")
        if checks==["NA"]:
            status="not_applicable"
        elif checks==["GAP"]:
            status="not_implemented"
        else:
            actual=[phases.get(c[6:],{}).get("status") if c.startswith("phase:") else
                    {"ok":"passed","FAILED":"failed","ignored":"skipped"}.get(tests.get(c)) for c in checks]
            status="failed" if "failed" in actual else "passed" if all(x=="passed" for x in actual) else "not_executed"
        result.append({"id":r["id"],"contract":r["contract"],"status":status,"required_evidence":checks,"scope":r["scope"]})
    return result

def run(target,out,profile):
    os.chdir(ROOT)
    out.mkdir(parents=True,exist_ok=True)
    if subprocess.check_output(["git","status","--porcelain","--untracked-files=no"],text=True).strip():
        raise SystemExit("qualify a committed source revision, not a dirty tree")
    report={"format":1,"revision":subprocess.check_output(["git","rev-parse","HEAD"],text=True).strip(),
            "platform":target,"native_platform":native_platform(),"host":platform.platform(),"profile":profile,
            "coverage_sha256":sha(MAP),"phases":{},"tests":{},"artifacts":{}}
    def save():
        report["coverage"]=evaluate(target,report["phases"],report["tests"])
        (out/"report.json").write_text(json.dumps(report,indent=2)+"\n",encoding="utf-8")
    def phase(name,command,env=None,tests=False):
        log=out/(name+".log")
        start=time.monotonic()
        rc=None
        try:
            with log.open("w",encoding="utf-8") as f:
                f.write("command: "+json.dumps([str(x) for x in command])+"\n")
                with subprocess.Popen(command,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,
                                      env=env,text=True,encoding="utf-8",errors="replace") as child:
                    for line in child.stdout:
                        f.write(line); f.flush()
                        print(line,end="",flush=True)
                    rc=child.wait()
            status="passed" if rc==0 else "failed"
        except OSError as e:
            log.write_text(str(e),encoding="utf-8")
            status="unavailable"
        if name == "native-pid" and status == "failed":
            detail=log.read_text(encoding="utf-8")
            if "P06 was not exercised" in detail or "unshare failed: Operation not permitted" in detail:
                status="not_executed"
        report["phases"][name]={"status":status,"exit_code":rc,"elapsed_seconds":round(time.monotonic()-start,3),"log_sha256":sha(log)}
        if tests:
            parse_tests(log.read_text(encoding="utf-8"),report["tests"])
            if status == "not_executed":
                for test_name in list(report["tests"]):
                    if "stale_windows_job_cannot_signal_a_reused_pid" in test_name or "released_domain_guard_cannot_signal_a_reused_process_group" in test_name:
                        report["tests"][test_name]="ignored"
        save()
        return status=="passed"
    save()
    if target.startswith("linux") and "microsoft" in platform.release().lower():
        raise SystemExit("WSL is not a native Linux acceptance lane")
    if target!=native_platform():
        raise SystemExit("requested platform is not native")
    rust=subprocess.check_output(["rustc","-vV"],text=True)
    report["rustc"]=rust
    arch=target.split("-")[1]
    if not re.search(r"^host: "+arch+r"-.*"+("windows" if target.startswith("windows") else "linux"),rust,re.M):
        save()
        raise SystemExit("Rust toolchain architecture/OS differs from native lane")
    if not phase("client-build",["cargo","build","--locked","-p","atelier-client"]):
        raise SystemExit(1)
    env=dict(os.environ)
    target_dir=Path(env.get("CARGO_TARGET_DIR",ROOT/"target")).resolve()
    lib="atelier_client.dll" if os.name=="nt" else "libatelier_client.so"
    env["ATELIER_CLIENT"]=str(target_dir/"debug"/lib)
    report["artifacts"]["debug_client"]=sha(Path(env["ATELIER_CLIENT"]))
    if profile in ("full","core"):
        phase("workspace",["cargo","test","--locked","--no-fail-fast","--","--test-threads=4"],env,True)
        if os.name == "nt":
            phase("native-pid",["cargo","test","--locked","-p","atelier_kernel","--lib","supervisor::job::imp::native_pid_reuse::stale_windows_job_cannot_signal_a_reused_pid","--","--exact","--ignored"],env,True)
        else:
            phase("native-pid",[sys.executable,"ci/native_pid_reuse.py"],env,True)
        phase("native-c4",["cargo","test","--locked","-p","atelier_kernel","--lib","services::objects::native::tests::","--","--include-ignored","--skip","mounted_media","--test-threads=1"],env,True)
    if profile in ("full","package"):
        phase("bindings-generation",[sys.executable,"tests/bindings/generation.py"])
        if phase("client-example",["cargo","build","--locked","-p","atelier-client","--example","domain"],env):
            example = "domain.exe" if os.name == "nt" else "domain"
            src = target_dir/"debug/examples"/example
            dst = ROOT/"target/debug/examples"/example
            dst.parent.mkdir(parents=True, exist_ok=True)
            if src.resolve()!=dst.resolve(): shutil.copy2(src,dst)
        if phase("release-build",["cargo","build","--release","--locked"],env):
            destination=ROOT/"target/release"
            destination.mkdir(parents=True,exist_ok=True)
            names=["atelier-kernel.exe",lib,"atelier_client.dll.lib"] if os.name=="nt" else ["atelier-kernel",lib]
            for n in names:
                src=target_dir/"release"/n
                report["artifacts"][n]=sha(src)
                if src.resolve()!=(destination/n).resolve():
                    shutil.copy2(src,destination/n)
            if phase("bundle",[sys.executable,"ci/github_distribution.py","bundle",target]):
                packages=list((ROOT/"dist/packages").glob(f"*-runtime-{target}-v*.*"))
                if len(packages)==1:
                    report["artifacts"][packages[0].name]=sha(packages[0])
                    phase("package",[sys.executable,"tests/ffi/distribution.py",target],env,True)
    save()
    missed=[r["id"]+":"+r["status"] for r in report["coverage"] if r["status"] not in ("passed","not_applicable")]
    if any(p["status"]!="passed" for p in report["phases"].values()) or (profile=="full" and (missed or PHASES-set(report["phases"]))):
        print("Unfulfilled candidates:",missed)
        raise SystemExit(1)

def gate(paths,revision,out):
    received={}
    errors=[]
    for p in paths:
        r=json.loads(p.read_text(encoding="utf-8"))
        target=r.get("platform")
        if target in received or target not in REQUIRED|OPTIONAL:
            errors.append(f"unexpected or duplicate platform: {target}"); continue
        received[target]=r
        if target not in REQUIRED:
            continue
        if r.get("revision")!=revision or r.get("coverage_sha256")!=sha(MAP) or r.get("profile")!="full" or r.get("native_platform")!=target:
            errors.append(f"{target}: wrong revision, coverage identity, profile or native host")
        phases=r.get("phases",{})
        tests={}
        for name in PHASES:
            v=phases.get(name,{})
            log=p.parent/(name+".log")
            if v.get("status")!="passed" or v.get("exit_code")!=0 or not log.is_file() or sha(log)!=v.get("log_sha256"):
                errors.append(f"{target}: missing/failed/unverifiable phase {name}")
        for name in ("workspace","native-pid","native-c4","package"):
            log=p.parent/(name+".log")
            if log.is_file():
                parse_tests(log.read_text(encoding="utf-8"),tests)
        if phases.get("native-pid", {}).get("status") == "not_executed":
            for test_name in list(tests):
                if "stale_windows_job_cannot_signal_a_reused_pid" in test_name or "released_domain_guard_cannot_signal_a_reused_process_group" in test_name:
                    tests[test_name]="ignored"
        actual=evaluate(target,phases,tests)
        if r.get("coverage")!=actual:
            errors.append(f"{target}: coverage report differs from log evidence")
        errors.extend(f"{target}: {x['id']} {x['status']}" for x in actual if x["status"] not in ("passed","not_applicable"))
        if not any("runtime-" in x for x in r.get("artifacts",{})):
            errors.append(f"{target}: package digest missing")
    errors.extend("missing required platform: "+x for x in sorted(REQUIRED-received.keys()))
    verdict={"revision":revision,"required":sorted(REQUIRED),"received":sorted(received),"passed":not errors,"errors":errors}
    out.parent.mkdir(parents=True,exist_ok=True)
    out.write_text(json.dumps(verdict,indent=2)+"\n",encoding="utf-8")
    print(json.dumps(verdict,indent=2))
    if errors: raise SystemExit(1)

def main():
    p=argparse.ArgumentParser(description=__doc__)
    subs=p.add_subparsers(dest="command",required=True)
    r=subs.add_parser("run")
    r.add_argument("target",choices=sorted(REQUIRED|OPTIONAL))
    r.add_argument("--out",required=True,type=Path)
    r.add_argument("--profile",choices=["full","core","package"],default="full")
    g=subs.add_parser("gate")
    g.add_argument("--revision",required=True)
    g.add_argument("--out",required=True,type=Path)
    g.add_argument("reports",nargs="*",type=Path)
    a=p.parse_args()
    if a.command=="run": run(a.target,a.out.resolve(),a.profile)
    else: gate(a.reports,a.revision,a.out)

if __name__=="__main__": main()
