import os,sys,json,pathlib,subprocess,time,shutil,signal,socket,sqlite3
package=pathlib.Path(sys.argv[1]).resolve()
root=pathlib.Path(sys.argv[2]).resolve()
root.mkdir(parents=True,exist_ok=False)
dir=pathlib.Path(__file__).resolve().parent
exe=package/("atelier-kernel.exe" if os.name=="nt" else "atelier-kernel")
lib=package/("atelier_client.dll" if os.name=="nt" else "libatelier_client.so")
env=dict(os.environ,PATH=str(pathlib.Path(sys.executable).parent)+os.pathsep+os.environ.get("PATH",""))
pipe="integration-010-"+str(os.getpid())
db=root/"demo"/"kernel.db"
data=root/"demo"/"data"
with socket.socket() as sock:
    sock.bind(("127.0.0.1",0));port=sock.getsockname()[1]
def run(*args,expect=0):
    p=subprocess.run([str(exe),*map(str,args)],cwd=root,env=env,capture_output=True,text=True,encoding="utf-8",errors="replace",timeout=120)
    print("CMD",args,"EXIT",p.returncode,p.stdout,p.stderr,flush=True)
    assert p.returncode==expect if expect is not None else p.returncode!=0
    return p
def control(*args,expect=0):
    return json.loads(run("control",*args,"--pipe",pipe,expect=expect).stdout)
def cmd_call(target,kind,params=None,data=None):
    return [str(exe),"call",target,json.dumps({"message_type":kind,"params":params or {},"data":data or {}}),"--envelope","--db",str(db)]
def call(target,kind,params=None,data=None,expect=0):
    r=json.loads(run(*cmd_call(target,kind,params,data)[1:],expect=expect).stdout)
    assert r["status"]=="completed" if expect==0 else r["status"]!="completed",r
    return r
def ready(d):
    end=time.monotonic()+60
    while time.monotonic()<end:
        r=control("snapshot",d)
        if r.get("data",{}).get("status","").lower()=="active":return r["data"]
        if host.poll()!=None:raise RuntimeError("kernel exited")
        time.sleep(.2)
    raise RuntimeError("readiness guard: "+d)
def spec(d,label):
    f=root/"demo"/(d+"-"+label+".json")
    s={"domain_id":d,"command":sys.executable,"args":["-u",str(root/"demo"/"domain.py"),d,label],"env":{"ATELIER_CLIENT":str(lib)}}
    if d=="integ_c": s["ports"]=[{"name":"service","listen":"127.0.0.1:"+str(port)}]
    f.write_text(json.dumps(s),encoding="utf8");return f
def launch():
    log=open(root/"host.log","ab")
    p=subprocess.Popen([str(exe),"--db",str(db),"--root",str(data),"--control-pipe",pipe],cwd=root,env=env,stdout=log,stderr=subprocess.STDOUT,start_new_session=os.name!="nt",creationflags=subprocess.CREATE_NEW_PROCESS_GROUP if os.name=="nt" else 0)
    log.close()
    end=time.monotonic()+60
    while time.monotonic()<end:
        r=subprocess.run([str(exe),"control","hello","--pipe",pipe],capture_output=True,env=env)
        if r.returncode==0:return p
        if p.poll()!=None:raise RuntimeError("host exited")
        time.sleep(.2)
    raise RuntimeError("host readiness guard")
def port_value():
    with socket.create_connection(("127.0.0.1",port),timeout=10) as c:return c.recv(128).decode()
run("--init",root/"demo")
for s in ("domain.py",):shutil.copy2(dir/s,root/"demo"/s)
shutil.copy2(package/"bindings/python/atelier.py",root/"demo"/"atelier.py")
host=launch()
try:
    for d in ("integ_a","integ_b","integ_c"):
        f=spec(d,"v1");run("--check",f);control("attach","--spec",f);ready(d)
    assert port_value()=="v1"
    flow=call("integ_a.work","Flow")
    assert len(flow["data"]["results"])==4
    mid=flow["message_id"]
    for item in flow["data"]["results"].values():
        for receipt in (item["open"],item["call"]):
            if receipt:
                value=receipt["data"]
                if "result" in value:value=value["result"]
                assert value["child"]["file_read"] and value["child"]["version"]=="v1"
    end=time.monotonic()+60
    while time.monotonic()<end:
        observed=call("integ_a.work","Inspect")["data"]
        if all(observed[k] for k in ("notify","telemetry","observation","log","domain_event")):break
        time.sleep(.2)
    else:raise RuntimeError("event delivery guard")
    assert any(x.get("notification_type")=="IntegrationNotice" for x in observed["notify"])
    assert any(x.get("metric_name")=="IntegrationMetric" for x in observed["telemetry"])
    print("EVENTS VERIFIED",json.dumps({k:len(v) for k,v in observed.items()}),flush=True)
    logs=call("kernel.logger","QueryLogs",{"limit":200})["data"]["logs"]
    relevant=[x for x in logs if x.get("message","").startswith(("A task","B ","C task"))]
    print("CAUSAL RAW",json.dumps(relevant),flush=True)
    assert len(relevant)>=14,relevant
    assert any(x.get("causal",{}).get("message_id")==mid for x in relevant)
    a=[x for x in relevant if x.get("message")=="A task start"][0]
    b=[x for x in relevant if x.get("message","").startswith("B ")]
    c=[x for x in relevant if x.get("message")=="C task"]
    print("CAUSAL COUNTS",len(b),len(c),flush=True)
    assert len(b)==6 and len(c)==6
    # Use only real Logger fields, not a separate causal query.
    root_c=a["causal"]
    assert root_c["parent_group_id"] is None and root_c["message_id"]==mid
    by_msg={x["causal"]["message_id"]:x["causal"] for x in b}
    assert len(by_msg)==6 and all(x["parent_group_id"]==root_c["group_id"] and x["source_message_id"]==mid for x in by_msg.values())
    for row in c:
        child=row["causal"];parent=by_msg[child["source_message_id"]]
        assert child["parent_group_id"]==parent["group_id"]
        assert child["period_id"] and child["period_id"]!=parent["period_id"]
    assert len({x["causal"]["group_id"] for x in relevant})==13
    print("CAUSAL TREE VERIFIED",13,flush=True)
    old=ready("integ_c")
    control("update","integ_c","--spec",spec("integ_c","v2"));new=ready("integ_c")
    assert old["pid"]!=new["pid"] and port_value()=="v2"
    control("update","integ_c","--spec",spec("integ_c","broken"),expect=None)
    assert ready("integ_c")["pid"]==new["pid"] and port_value()=="v2"
    call("kernel.supervisor","StopDomain",{"domain":"integ_c"})
    staged=subprocess.Popen(cmd_call("integ_a.work","Stage",data={"task":"offline-wait"}),cwd=root,env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
    # Inspect the isolated real Ledger, read-only, for the pre-Sent waiting state.
    until=time.monotonic()+60
    staged_id=None
    while time.monotonic()<until:
        with sqlite3.connect(db.as_uri()+"?mode=ro",uri=True) as connection:
            rows=connection.execute("SELECT message_id FROM messages WHERE source_domain=? AND target=? AND status='awaiting_target'",("integ_a","integ_c.work")).fetchall()
        if staged.poll() is not None:raise RuntimeError(staged.communicate())
        if rows:
            assert len(rows)==1
            staged_id=rows[0][0];break
        time.sleep(.05)
    assert staged_id is not None and staged.poll() is None
    print("LEDGER WAITING VERIFIED",staged_id,flush=True)
    call("kernel.supervisor","StartDomain",{"domain":"integ_c"})
    stdout,stderr=staged.communicate(timeout=90)
    print("STAGED RESULT",stdout,stderr,flush=True)
    assert staged.returncode==0 and json.loads(stdout)["data"]["data"]["task"]=="offline-wait" and json.loads(stdout)["data"]["message_id"]==staged_id
    assert port_value()=="v2"
    print("PASS COMBINED CYCLIC WORKFLOW",flush=True)
finally:
    for d in ("integ_c","integ_b","integ_a"):
        try:control("detach",d)
        except Exception as e:print("cleanup",d,e,flush=True)
    if host.poll() is None:
        if os.name=="nt":host.terminate()
        else:host.send_signal(signal.SIGINT)
        try:host.wait(30)
        except subprocess.TimeoutExpired:host.kill();host.wait()
