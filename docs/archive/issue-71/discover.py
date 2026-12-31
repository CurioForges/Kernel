import json, subprocess, sys, queue, threading, pathlib
cwd=str(pathlib.Path(sys.argv[1]).resolve())
p=subprocess.Popen([sys.argv[2],"app-server"],cwd=cwd,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,text=True,encoding="utf-8")
q=queue.Queue()
def reader():
    for line in p.stdout:
        try:q.put(json.loads(line))
        except ValueError:pass
threading.Thread(target=reader,daemon=True).start()
def send(obj):
    p.stdin.write(json.dumps(obj)+"\n");p.stdin.flush()
def recv(id):
    while True:
        v=q.get(timeout=30)
        if v.get("id")==id: return v
try:
    send({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"skill-validation","version":"1"}}})
    v=recv(1);print(v.get("result",{}).get("userAgent"),flush=True)
    send({"jsonrpc":"2.0","method":"initialized"})
    send({"jsonrpc":"2.0","id":2,"method":"skills/list","params":{"cwds":[cwd]}})
    v=recv(2)
    def walk(x):
        if isinstance(x,dict):
            if x.get("name")=="atelier-kernel": yield x
            for y in x.values(): yield from walk(y)
        elif isinstance(x,list):
            for y in x: yield from walk(y)
    items=list(walk(v))
    assert items, v
    assert any(x.get("enabled",False) for x in items),items
    for x in items: print(json.dumps({k:x.get(k) for k in ("name","description","path","enabled")},ensure_ascii=False),flush=True)
finally:
    p.terminate();p.wait(timeout=10)
