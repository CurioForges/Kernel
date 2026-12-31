"use strict";
const ffi = require("koffi");
const path = require("node:path");
// @GENERATED_SIGNATURES@
const parse = text => JSON.parse(text, (_, value, context) =>
  typeof value === "number" && Number.isInteger(value) && !Number.isSafeInteger(value) &&
  /^-?\d+$/.test(context?.source || "") ? BigInt(context.source) : value);
const encode = value => JSON.stringify(value, (_, v) => {
  if (typeof v==="bigint") return JSON.rawJSON(v.toString());
  if (typeof v==="number" && (!Number.isFinite(v) || (Number.isInteger(v) && !Number.isSafeInteger(v)))) throw RangeError("use BigInt for exact large integers");
  return v;
});
class Owned {
  constructor(api, ptr) { if (!ptr) throw Error("NULL native output"); this.api=api; this.ptr=ptr; }
  transfer(api) { if (this.api!==api || !this.ptr) throw Error("invalid or consumed result"); const p=this.ptr; this.ptr=null; return p; }
  free() { if (this.ptr) this.api.raw.atelier_free(this.transfer(this.api)); }
}
class Binding {
  constructor(library) {
    if(typeof JSON.rawJSON!=="function" ||
       JSON.parse("9007199254740993", (_,v,c)=>c?.source)!=="9007199254740993")
       throw Error("Node runtime must support JSON.rawJSON and reviver source (exact 64-bit integers)");
    const name = process.platform==="win32" ? "atelier_client.dll" : process.platform==="darwin" ? "libatelier_client.dylib" : "libatelier_client.so";
    const lib=ffi.load(library || process.env.ATELIER_CLIENT || path.resolve(__dirname,"../..",name));
    this.callbackType=ffi.pointer(ffi.proto("void *AtelierAction(uint64_t, const char *)"));
    this.raw={}; this.pins=new Map(); this.completions=new Set(); this.handles=new Set(); this.active=0; this.pending=0; this.closedHandle=false;
    const type = t => t==="char *" ? "void *" : t==="atelier_callback" ? this.callbackType : t;
    for (const [n,s] of Object.entries(signatures)) this.raw[n]=lib.func(n,type(s.return),s.params.map(p=>type(p.type)));
    if (this.raw.atelier_version() >>> 16 !== ABI_MAJOR) throw Error("Atelier ABI major version mismatch");
  }
  _take(ptr) { if (!ptr) throw Error("NULL native output"); try { return parse(ffi.decode(ptr,"char",-1)); } finally { this.raw.atelier_free(ptr); } }
  _failure(e) { return this.raw.atelier_fail(encode({error:"handler_exception",reason:String(e)})); }
  _result(value) { return value instanceof Owned ? value.transfer(this) : value===undefined ? null : this.raw.atelier_ok(encode(value)); }
  reply(envelope) {
    if(Object.hasOwn(envelope,"ok")) return this.ok(envelope.ok);
    if(Object.hasOwn(envelope,"error")) return this.fail(envelope.error);
    throw TypeError("not a native result envelope");
  }
  _callbackHandler(fn, returned) {
    return (scope,data)=>{
      try {
        const value=fn(BigInt(scope),parse(data));
        if (value && typeof value.then==="function") {
          this.pending++;
          Promise.resolve(value).then(v=>this._result(v)).catch(e=>this._failure(e))
            .then(ptr=>this._take(this.raw.atelier_finish(scope,ptr)))
            .catch(e=>process.emitWarning(String(e)))
            .finally(()=>{this.pending--;this._releaseIfQuiescent();});
          return this.raw.atelier_defer();
        }
        return this._result(value);
      } catch(e) { return this._failure(e); }
      finally { if(returned) returned(); }
    };
  }
  callback(fn) {
    if (typeof fn!=="function") throw TypeError("expected callback");
    if (this.pins.has(fn)) return this.pins.get(fn);
    const native=ffi.register(this._callbackHandler(fn),this.callbackType);
    this.pins.set(fn,native);
    return native;
  }
  // Native begin invokes done once. Its token belongs to one operation, even
  // when the caller uses the same JavaScript function for concurrent begins.
  _completion(fn) {
    if(typeof fn!=="function") throw TypeError("expected completion callback");
    const native=ffi.register(this._callbackHandler(fn,
      ()=>setImmediate(()=>this._retireCompletion(native))),this.callbackType);
    this.completions.add(native);
    return native;
  }
  _retireCompletion(native) {
    if(this.completions.delete(native)) ffi.unregister(native);
  }
  // Do not consume a libuv worker for the whole native request or period.
  // Both operations have matching native begin variants; the completion
  // envelope, not the local operation ID, settles the Promise.
  _awaitCompletion(begin,values) {
    return new Promise(resolve=>{
      const started=this._call(begin,[...values,(_,envelope)=>{resolve(envelope);}]);
      if(Object.hasOwn(started,"error")) resolve(started);
    });
  }
  _arg(p,v) {
    if (v==null && p.nullable) return null;
    switch(p.encoding) {
      case "json": return encode(v);
      case "text": if(typeof v!=="string" || v.includes("\0")) throw TypeError("expected NUL-free text"); return v;
      case "integer": { if(typeof v==="number"&&!Number.isSafeInteger(v)) throw RangeError("use BigInt for uint64"); const n=BigInt(v); if(n<0n||n>=(1n<<BigInt(p.type==='uint32_t'?32:64))) throw RangeError("uint64"); return n; }
      case "callback": return this.callback(v);
      case "owned": if(!(v instanceof Owned)) throw TypeError("expected owned native output"); return v.transfer(this);
      default: throw Error("unknown ABI type");
    }
  }
  _call(n,values,async=false) {
    this.active++;
    const ended=()=>{this.active--;this._releaseIfQuiescent();};
    try {
      const result=this._invoke(n,values,async);
      if(async) return result.finally(ended);
      ended(); return result;
    } catch(e) { ended(); throw e; }
  }
  _releaseIfQuiescent() {
    if(this.closedHandle && !this.active && !this.pending && !this.handles.size) {
      for(const cb of this.pins.values()) ffi.unregister(cb);
      this.pins.clear();
      for(const cb of this.completions) this._retireCompletion(cb);
      this.closedHandle=false;
    }
  }
  _invoke(n,values,async=false) {
    if(async && n==="atelier_request")return this._awaitCompletion("atelier_begin",values);
    if(async && n==="atelier_period")return this._awaitCompletion("atelier_begin_period",values);
    const starts=n==="atelier_begin" || n==="atelier_begin_period";
    // Starting the native operation is local and non-blocking; the asynchronous
    // spelling need not consume a host worker either.
    if(async && starts)return Promise.resolve(this._invoke(n,values,false));
    let completion;
    const s=signatures[n], args=s.params.map((p,i)=>
      starts && p.name==="done" && values[i]!=null
        ? (completion=this._completion(values[i])) : this._arg(p,values[i]));
    const finish = result => {
      if(s.ownership==="callback_result") return new Owned(this,result);
      if(s.ownership!=="owned_envelope") return result;
      const envelope=this._take(result);
      // An explicit start rejection means native never retained done. A terminal
      // failure after successful begin is still delivered by done.
      if(completion && Object.hasOwn(envelope,"error"))this._retireCompletion(completion);
      if(Object.hasOwn(envelope,"ok")){
        if(n==="atelier_open") this.handles.add(BigInt(envelope.ok));
        if(n==="atelier_close") {
          this.handles.delete(BigInt(values[0]));
          this.closedHandle=true;
        }
      }
      return envelope;
    };
    return async ? new Promise((resolve,reject)=>this.raw[n].async(...args,(err,result)=>{
      if(err) reject(err); else try{resolve(finish(result));}catch(e){reject(e);}
    })) : finish(this.raw[n](...args));
  }
// @GENERATED_METHODS@
}
module.exports={Binding,Owned,signatures};
