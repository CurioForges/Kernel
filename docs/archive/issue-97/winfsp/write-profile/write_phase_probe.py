import ctypes as C, ctypes.wintypes as W, msvcrt, os, sys, time, json, statistics, hashlib, random
from pathlib import Path
root,stage,objects,*rest,video,payload=map(Path,sys.argv[1:]); assert not rest
pub=objects/'producer'/'payload.bin'
size=96*1024*1024
now=time.perf_counter_ns
K=C.WinDLL('kernel32',use_last_error=True)
K.SetFileTime.argtypes=[W.HANDLE,C.c_void_p,C.c_void_p,C.POINTER(W.FILETIME)]; K.SetFileTime.restype=W.BOOL
K.GetFileInformationByHandle.argtypes=[W.HANDLE,C.c_void_p]; K.GetFileInformationByHandle.restype=W.BOOL

def meta(f):
 h=msvcrt.get_osfhandle(f.fileno()); stamp=time.time_ns()//100+116444736000000000
 ft=W.FILETIME(stamp&0xffffffff,stamp>>32); buf=(C.c_uint32*13)()
 a=now(); assert K.SetFileTime(h,None,None,C.byref(ft)),C.get_last_error(); b=now(); assert K.GetFileInformationByHandle(h,C.byref(buf)),C.get_last_error(); c=now(); return b-a,c-b
rows=[]; modes=['native','winfsp','native-meta','native-published','winfsp-published']
for chunk in (1048576,65536,4194304):
 block=bytes([95])*chunk
 for rnd in range(6):
  order=modes[rnd%len(modes):]+modes[:rnd%len(modes)]
  for m in order:
   published=m.endswith('published'); p=(pub if m=='winfsp-published' else payload) if published else (stage if m=='winfsp' else root)/('dot-profile-write-'+m+'.bin')
   a=now(); f=p.open('r+b' if published else 'wb', buffering=0); b=now(); raw=touch=info=0
   for i in range(size//chunk):
    st=now(); n=f.write(block); raw+=now()-st; assert n==chunk
    if m=='native-meta':
     t,v=meta(f); touch+=t; info+=v
   c=now(); os.fsync(f.fileno()); e=now(); f.close(); g=now(); assert p.stat().st_size==size; h=now()
   if not published:p.unlink()
   j=now(); rows.append(dict(mode=m,chunk=chunk,round=rnd,bytes=size,open_ms=(b-a)/1e6,write_ms=(c-b)/1e6,syswrite_ms=raw/1e6,touch_ms=touch/1e6,info_ms=info/1e6,fsync_ms=(e-c)/1e6,close_ms=(g-e)/1e6,stat_ms=(h-g)/1e6,unlink_ms=(j-h)/1e6,total_ms=(j-a)/1e6)); print(json.dumps(rows[-1]),flush=True)
print('DIGEST',hashlib.sha256(payload.read_bytes()).hexdigest(),hashlib.sha256(pub.read_bytes()).hexdigest(),flush=True)
assert hashlib.sha256(payload.read_bytes()).digest()==hashlib.sha256(pub.read_bytes()).digest()