import json, os, pathlib, shutil, signal, subprocess, sys, time, hashlib
package = pathlib.Path(sys.argv[1]).resolve()
repo = pathlib.Path(sys.argv[2]).resolve()
root = pathlib.Path(sys.argv[3]).resolve()
root.mkdir(parents=True, exist_ok=False)
os.chdir(root)
exe = package / ("atelier-kernel.exe" if os.name == "nt" else "atelier-kernel")
library = package / ("atelier_client.dll" if os.name == "nt" else "libatelier_client.so")
env = dict(os.environ, PATH=str(pathlib.Path(sys.executable).parent) + os.pathsep + os.environ.get("PATH",""))
pipe = "skill-71-" + str(os.getpid())
db = root / "demo" / "kernel.db"
data = root / "demo" / "data"
skill = root / ".agents" / "skills" / "atelier-kernel"
shutil.copytree(repo / "skills" / "atelier-kernel", skill)
def fingerprint():
    return {str(p.relative_to(skill)): hashlib.sha256(p.read_bytes()).hexdigest() for p in skill.rglob("*") if p.is_file()}
original = fingerprint()
def run(*args, expect=0, verbose=True):
    args = [str(exe), *map(str,args)]
    p = subprocess.run(args, cwd=root, env=env, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120)
    if verbose or p.returncode != expect:
        print("CMD", json.dumps(args,ensure_ascii=False), "EXIT", p.returncode, "\n",p.stdout,p.stderr,flush=True)
    if isinstance(expect,int):
        assert p.returncode == expect, (args,p.returncode)
    else:
        assert p.returncode != 0, args
    return p
def control(*a, expect=0, verbose=True):
    return run("control",*a,"--pipe",pipe,expect=expect,verbose=verbose)
def jsonline(p):
    # The CLI emits one JSON object for control and terminal receipts.
    return json.loads(p.stdout.strip())
def call(target, body, expect=0):
    return jsonline(run("call",target,json.dumps(body),"--envelope","--db",db,expect=expect))
def wait_active(domain):
    last=None
    for i in range(240):
        try:
            last=jsonline(control("snapshot",domain,verbose=False))
            if last.get("ok") and last.get("data",{}).get("status","").lower()=="active":
                print("ACTIVE",json.dumps(last),flush=True); return last["data"]
        except (AssertionError,ValueError): pass
        if proc.poll() is not None: break
        time.sleep(.25)
    raise RuntimeError(("readiness not observed",domain,last,proc.poll()))
def spec(label):
    f=root/"demo"/("skill_demo_"+label+".json")
    f.write_text(json.dumps({"domain_id":"skill_demo","command":sys.executable,
        "args":["-u",str(root/"demo"/"agent_skill_domain.py"),label],
        "env":{"ATELIER_CLIENT":str(library)}}),encoding="utf-8")
    return f
run("--version");run("--help");run("handlers","--runtime-trust","--json",verbose=False)
run("--init",root/"demo")
run("--check",root/"demo"/"sample_py.json")
log=open(root/"host.log","wb")
proc=subprocess.Popen([str(exe),"--db",str(db),"--root",str(data),"--control-pipe",pipe],cwd=root,env=env,stdout=log,stderr=subprocess.STDOUT,start_new_session=os.name!="nt",creationflags=subprocess.CREATE_NEW_PROCESS_GROUP if os.name=="nt" else 0)
try:
    for i in range(240):
        p=subprocess.run([str(exe),"control","hello","--pipe",pipe],capture_output=True,text=True,env=env)
        if p.returncode==0:
            print("HELLO",p.stdout,flush=True);break
        if proc.poll() is not None: raise RuntimeError("host exited")
        time.sleep(.25)
    else: raise RuntimeError("host readiness not observed")
    control("snapshot")
    control("handlers","--scope","all","--view","directory","--json",verbose=False)
    control("attach","--spec",root/"demo"/"sample_py.json")
    wait_active("sample_py")
    control("handlers","--target","sample_py.ping","--view","full","--json")
    r=call("sample_py.ping",{"message_type":"ping","data":{"text":"hello"}})
    assert r["status"]=="completed" and r["data"]["received"]["text"]=="hello",r
    r=call("sample_py.ping",{"message_type":"ping","data":[]},expect=None)
    assert r["status"]=="contract_invalid",r
    shutil.copy2(repo/"docs/current/examples/agent_skill_domain.py",root/"demo"/"agent_skill_domain.py")
    shutil.copy2(package/"bindings/python/atelier.py",root/"demo"/"atelier.py")
    s=spec("v1"); run("--check",s)
    control("attach","--spec",s)
    v1=wait_active("skill_demo")
    control("handlers","--scope","all","--view","directory","--json",verbose=False)
    control("handlers","--target","skill_demo.relay","--view","full","--json")
    r=call("skill_demo.relay",{"message_type":"relay","data":{"text":"hello"}})
    assert r["status"]=="completed" and r["data"]=={"echo":"hello","version":"v1"},r
    mid=r["message_id"]
    # Logs are journaled then imported asynchronously, with no fixed performance threshold.
    for i in range(240):
        p=call("kernel.logger",{"message_type":"QueryLogs","params":{"message_id":mid}})
        rows=p["data"]["logs"]
        if rows: break
        time.sleep(.25)
    assert any(row.get("causal",{}).get("message_id")==mid for row in rows),rows
    print("LOG VERIFIED",json.dumps(rows),flush=True)
    s=spec("v2"); run("--check",s)
    control("update","skill_demo","--spec",s)
    v2=wait_active("skill_demo")
    assert v2["pid"]!=v1["pid"],(v1,v2)
    r=call("skill_demo.relay",{"message_type":"relay","data":{"text":"hello"}})
    assert r["data"]=={"echo":"hello","version":"v2"},r
    s=spec("broken")
    failure=jsonline(control("update","skill_demo","--spec",s,expect=None))
    assert failure["error"]=="update_failed" and failure["diagnostics"]["stage"]=="application_startup",failure
    operation=failure["diagnostics"]["operation_id"]
    for i in range(240):
        page=call("kernel.logger",{"message_type":"QueryLogs","params":{"operation_id":operation}})
        if page["data"]["logs"]: break
        time.sleep(.25)
    assert any(log.get("lifecycle",{}).get("operation_id")==operation for log in page["data"]["logs"]),page
    print("FAILED CANDIDATE DIAGNOSTIC VERIFIED",operation,flush=True)
    v2after=wait_active("skill_demo")
    assert v2after["pid"]==v2["pid"],(v2,v2after)
    r=call("skill_demo.relay",{"message_type":"relay","data":{"text":"hello"}})
    assert r["data"]=={"echo":"hello","version":"v2"},r
    assert original==fingerprint()
    print("PASS: install, discovery, accepted/rejected call, dynamic extension, real causal log, rolling update and failed-candidate retention; no Skill change.",flush=True)
finally:
    if proc.poll() is None:
        for d in ("skill_demo","sample_py"):
            try: control("detach",d,expect=0)
            except Exception as e: print("cleanup",d,str(e),flush=True)
        if os.name!="nt": proc.send_signal(signal.SIGINT)
        else: proc.terminate()
        try: proc.wait(30)
        except subprocess.TimeoutExpired: proc.kill();proc.wait()
    log.close()
