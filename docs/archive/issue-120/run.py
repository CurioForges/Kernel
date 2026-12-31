import ctypes, json, os, pathlib, shutil, signal, subprocess, sys, time, uuid
from ctypes import wintypes
kernel=pathlib.Path(sys.argv[1]).resolve(); library=pathlib.Path(sys.argv[2]).resolve(); binding=pathlib.Path(sys.argv[3]).resolve()
root=pathlib.Path(sys.argv[4]).resolve(); root.mkdir(); count=int(sys.argv[5]); node=shutil.which('node'); assert node
spec=pathlib.Path(__file__).with_name('lifetime.cjs').resolve()
pipe='issue120-'+uuid.uuid4().hex[:12]; token=uuid.uuid4().hex
env={**os.environ,'ATELIER_CONTROL_TOKEN':token,'ATELIER_C4_MOUNT_ROOT':str(root/'mounts'),'PYTHONUTF8':'1'}
db=root/'kernel.db'; flags=subprocess.CREATE_NO_WINDOW if os.name=='nt' else 0
def run(*args,check=True):
    proc=subprocess.run([str(kernel),*map(str,args)],env=env,cwd=root,capture_output=True,creationflags=flags)
    if check and proc.returncode: raise RuntimeError(proc.stderr.decode(errors='replace')+proc.stdout.decode(errors='replace'))
    return json.loads(proc.stdout) if proc.stdout else None
def ctl(*args):return run('control',*args,'--pipe',pipe)
def until(fn,what):
    start=time.monotonic()
    while time.monotonic()-start<60:
        assert host.poll() is None,'kernel exited'
        try:
            v=fn()
            if v:return v
        except Exception:pass
        time.sleep(.2)
    raise RuntimeError('no progress: '+what)
with (root/'kernel.log').open('wb') as f:
    host=subprocess.Popen([str(kernel),'--db',str(db),'--root',str(root/'data'),'--control-pipe',pipe,'--control-token',token],env=env,cwd=root,stdout=f,stderr=f,creationflags=flags)
    try:
        until(lambda:ctl('ping').get('ok'),'kernel ready')
        config=root/'domain.json';config.write_text(json.dumps({'domain_id':'binding_lifetime','command':node,'args':[str(spec)],'auto_restart':False,'env':{'ATELIER_CLIENT':str(library),'BINDING_JS':str(binding),'PROBE_ROOT':str(root)}}),encoding='utf-8')
        assert ctl('attach','--spec',config)['ok']
        until(lambda:any(d['domain_id']=='binding_lifetime' and d['status'].lower()=='active' for d in ctl('list')['data']['domains']),'domain active')
        args=[str(kernel),'call','binding_lifetime.verify',json.dumps({'message_type':'Ephemeral','data':{'count':count},'params':{}}),'--envelope','--db',str(db)]
        with (root/'receipt.json').open('wb') as output:
            call=subprocess.Popen(args,env=env,cwd=root,stdout=output,stderr=f,creationflags=flags)
            latest=0; last_activity=time.monotonic()
            while call.poll() is None:
                progress=root/'progress'
                if progress.exists() and progress.stat().st_mtime_ns!=latest:
                    latest=progress.stat().st_mtime_ns;last_activity=time.monotonic()
                if time.monotonic()-last_activity>90:
                    call.terminate();raise RuntimeError('no progress from native verification: '+(progress.read_text() if progress.exists() else 'not started'))
                time.sleep(.25)
            assert call.returncode==0
        print((root/'result.json').read_text(),flush=True)
        run('call','binding_lifetime.finish','{"message_type":"Ephemeral","data":{},"params":{}}','--envelope','--db',db,check=False)
        until(lambda:(root/'closed.json').exists(),'native client close')
        print((root/'closed.json').read_text(),flush=True)
    finally:
        if host.poll() is None:
            if os.name=='nt':
                api=ctypes.WinDLL('kernel32',use_last_error=True);api.OpenEventW.argtypes=[wintypes.DWORD,wintypes.BOOL,wintypes.LPCWSTR];api.OpenEventW.restype=wintypes.HANDLE
                api.SetEvent.argtypes=[wintypes.HANDLE];api.CloseHandle.argtypes=[wintypes.HANDLE]
                handle=api.OpenEventW(2,False,f'Local\\AtelierKernelShutdown-{host.pid}')
                if handle:api.SetEvent(handle);api.CloseHandle(handle)
                else:host.terminate()
            else:host.send_signal(signal.SIGTERM)
            host.wait(60)
