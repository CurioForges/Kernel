import sys, os, json, time, threading, pathlib, socket
from atelier import Binding
api=Binding()
domain,label=sys.argv[1:3]
def take(x):
    if "ok" not in x: raise RuntimeError(str(x))
    return x["ok"]
def request(s,target,kind,data=None,session=None,chunk=None,delivery="durable"):
    body={"data":data or {},"delivery":delivery}
    if session: body["session"]=session
    return take(api.request(s,target,kind,body,chunk))
def facility(s,n,op,params=None,data=None):
    return take(getattr(api,n)(s,op,{"params":params or {},"data":data or {}}))
seen={k:[] for k in ("domain_event","notify","telemetry","observation","log","ready_result")}
lock=threading.Lock()
def listener(k):
    def f(s,d):
        with lock: seen[k].append(d)
    return f
def record(s):
    field="x" if domain=="integ_a" else "y"
    return facility(s,"storage","StorageInsert",{"category":"jobs","record_id":"job","permanent":True},{field:"waiting"})
def start(s,_):
    if label=="broken": raise RuntimeError("intentional startup error")
    if domain in ("integ_a","integ_b"): record(s)
    facility(s,"events","SubscribeDomainEvents")
    if domain=="integ_a":
        for f,op in [("notify","SubscribeNotify"),("telemetry","SubscribeTelemetry"),("observer","SubscribeObserver"),("logger","SubscribeLogs")]: facility(s,f,op)
    if domain=="integ_c":
        mapping=take(api.bindings(s))
        if mapping:
            addr=mapping["service"]
            srv=socket.socket(socket.AF_INET,socket.SOCK_STREAM)
            srv.bind((addr["host"],addr["port"]));srv.listen()
            def serve():
                while True:
                    conn,_=srv.accept()
                    with conn: conn.sendall(label.encode())
            threading.Thread(target=serve,daemon=True).start()
def work(s,m):
    d=m["data"]; kind=m["message_type"]
    if kind=="Inspect":
        with lock: return {k:list(v) for k,v in seen.items()}
    if kind=="Stage":
        return request(s,"integ_c.work","Plain",{"task":d["task"]})
    if kind=="Flow":
        if domain!="integ_a": raise RuntimeError("wrong caller")
        catalog=take(api.describe(s))
        reg=facility(s,"registry","QueryHandlers",{"scope":"all","view":"directory"})
        runtime=facility(s,"runtime","QueryRuntime",{"domain":"integ_b"})
        associations=facility(s,"storage","StorageAssociationQuery",{"group_id":"integration-job"})
        assert len(associations["members"])==2,associations
        facility(s,"storage","StorageUpdate",{"record_id":"job"},{"x":"running"})
        facility(s,"storage","StorageInsert",{"category":"tmp","record_id":"scratch"},{"value":7})
        tmp=facility(s,"storage","StorageQuery",{"record_id":"scratch"})
        assert any(x["data"]["value"]==7 for x in tmp["items"]),tmp
        take(api.log(s,"info","A task start",{"case":"flow"}))
        st=take(api.new_staging_file(s))
        pathlib.Path(st).write_bytes(b"integration-object")
        obj=take(api.put_object(s,"result.bin",st))
        assert not pathlib.Path(obj["access_path"]).is_absolute()
        results={}
        for typ,session,stream in [("Plain",False,False),("Stream",False,True),("Session",True,False),("SessionStream",True,True)]:
            chunks=[]
            def cb(_,v): chunks.append(v)
            payload={"task":typ,"object":obj}
            a=request(s,"integ_b.work",typ,payload,{"operation":"open"} if session else None,cb if stream else None,"volatile" if typ=="Plain" else "durable")
            b=None
            if session:
                sid=a["data"]["session_id"]
                b=request(s,"integ_b.work",typ,payload,{"operation":"call","session_id":sid},cb if stream else None)
                c=request(s,"integ_b.work","SessionClose",{},{"operation":"close","session_id":sid})
                assert c["data"]["closed"] is True,c
            assert chunks==([1,2]*(2 if session else 1) if stream else []),chunks
            results[typ]={"open":a,"call":b,"chunks":chunks}
        q=facility(s,"storage","StorageQuery",{"domain":"integ_b","record_id":"job"})
        assert any(x["data"]["y"]=="running" for x in q["items"]),q
        facility(s,"notify","IntegrationNotice",data={"message":"integration task done"})
        facility(s,"telemetry","IntegrationMetric",data={"value":42})
        take(api.log(s,"info","A task complete",{"case":"flow"}))
        return {"catalog":sorted(catalog["facilities"].keys()) if isinstance(catalog["facilities"],dict) else catalog["facilities"],"registry":reg["count"],"runtime":runtime["count"],"association":associations,"results":results,"object":obj}
    if domain=="integ_b":
        take(api.log(s,"info","B "+kind,{"case":d.get("task")}))
        r=request(s,"integ_c.work","Plain",d)
        if m.get("result_mode")=="stream":
            take(api.emit(s,1));take(api.emit(s,2))
        return {"child":r["data"],"session":m.get("session"),"child_id":r["message_id"]}
    if domain=="integ_c":
        take(api.log(s,"info","C task",{"case":d.get("task")}))
        if "object" in d:
            obj=d["object"]; assert pathlib.Path(obj["access_path"]).read_bytes()==b"integration-object"
        return {"version":label,"task":d.get("task"),"file_read":"object" in d}
    raise RuntimeError("unhandled")
def contract(k,inter="ordinary",mode="single"):
    v={"message_type":k,"interaction_mode":inter,"result_mode":mode,"params_schema":{"const":{}},"data_schema":{"type":"object"},"result_schema":{"type":"object"},"example":{"params":{},"data":{},"result":{}}}
    if k in ("Plain","Stream","Session","SessionStream"): v["data_schema"]["properties"]={"object":{"x-atelier-c4":True}}
    if mode=="stream": v.update(chunk_schema={"type":"integer"});v["example"]["chunk"]=1
    return v
h=take(api.open({"abi":2,"domain":domain}))
messages=[contract("Inspect")]
if domain=="integ_a":messages += [contract("Flow"),contract("Stage")]
if domain=="integ_b":messages += [contract("Plain"),contract("Stream",mode="stream"),contract("Session","session"),contract("SessionStream","session","stream")]
if domain=="integ_c":messages += [contract("Plain")]
take(api.handler(h,{"name":"work","purpose":"Actual kernel integration fixture","version":1,"messages":messages},work))
for k in seen: take(api.on(h,k,listener(k)))
opts={"storage_associations":[{"group_id":"integration-job","record_id":"job","path":"/"+("x" if domain=="integ_a" else "y")}]} if domain in ("integ_a","integ_b") else None
try: take(api.run(h,opts,start,None))
finally: take(api.close(h))
