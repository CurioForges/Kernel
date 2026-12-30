// Koffi conversions for legacy business test inputs. Rust owns dispatch and receipts.
const { AsyncLocalStorage } = require("node:async_hooks");
const path = require("node:path");
const koffi = require("koffi");
class DomainRequestError extends Error {
  constructor(status, data = null, messageId = null) {
    super(status);
    this.status = status;
    this.data = data;
    this.message_id = messageId;
  }
}

class DomainExecutionFailed extends Error {
  constructor(payload) {
    super(JSON.stringify(payload));
    this.payload = payload;
  }
}

function handlerException(error) {
  let reason;
  try {
    reason = String(error?.message || error);
  } catch {
    reason = "could not format exception";
  }
  return { error: "handler_exception", reason };
}

const name = { win32: "atelier_client.dll", darwin: "libatelier_client.dylib" }[process.platform] || "libatelier_client.so";
const lib = koffi.load(process.env.ATELIER_CLIENT || path.resolve(__dirname,"../../../target/debug",name));
if (lib.func("uint32_t atelier_version()")() >>> 16 !== 2) throw Error("ABI mismatch");
const cb = koffi.pointer(koffi.proto("void *Action(uint64_t,const char *)"));
const free = lib.func("void atelier_free(void *)");
const api = {};
for (const [fn,args] of Object.entries({
  open:"s", handler:"usc", on:"usc", run:"uscc", shutdown:"u", close:"u",
  ok:"s",fail:"s",defer:"",finish:"up",capture:"u",release:"u",stats:"u",bindings:"u",
  begin:"ussscc",cancel:"uu",begin_period:"uscc",fanout:"usss",emit:"us",log:"usss",
  registry:"uss",storage:"uss",logger:"uss",telemetry:"uss",notify:"uss",runtime:"uss",
  observer:"uss",events:"uss",supervisor:"uss"
})) {
  api[fn] = lib.func("atelier_"+fn,"void *",Array.from(args,k=>({u:"uint64_t",s:"const char *",c:cb,p:"void *"})[k]));
}

function unwrap({ok,error}) {
  if (error) throw new DomainRequestError(error.status === "local_timeout" ? "timeout" : error.status, error.data, error.message_id);
  return ok;
}
function take(p) {
  if (!p) throw Error("ABI panic");
  try { return unwrap(JSON.parse(koffi.decode(p, "char", -1))); }
  finally { free(p); }
}
function invoke(fn,...args) {
  return new Promise((resolve,reject) => fn.async(...args,(error,p) => {
    try { if(error) throw error; resolve(take(p)); } catch (e) { reject(e); }
  }));
}
function failed(error) {
  try {
    if (error instanceof DomainExecutionFailed) return api.fail(JSON.stringify(error.payload));
  } catch (e) { error = e; }
  return api.fail(JSON.stringify(handlerException(error)));
}

class AtelierDomain {
  constructor(domain) {
    this.domain = domain;
    this.handle = take(api.open(JSON.stringify({abi:2,domain})));
    this.scope = new AsyncLocalStorage();
    this.pins = [];
    this.logger = {};
    for (const level of ["debug","info","warn","error"])
      this.logger[level] = (msg,fields) => take(api.log(this.current,level,String(msg),JSON.stringify(fields||{})));
    for (const [suffix,event] of Object.entries({Log:"log",Receipt:"receipt",Observation:"observation",
       Notify:"notify",DomainEvent:"domain_event",ReadyResult:"ready_result",Telemetry:"telemetry"}))
      this["on"+suffix] = fn => this.on(event,fn);
    for (const [suffix,method] of Object.entries({Logs:"logger",Notify:"notify",Observer:"observer",DomainEvents:"events",Telemetry:"telemetry"}))
      for (const prefix of ["subscribe","unsubscribe"])
        this[prefix+suffix] = () => this.facility(method,prefix[0].toUpperCase()+prefix.slice(1)+suffix);
    for (const [op,method] of Object.entries({QueryRuntime:"runtime",QueryProgress:"logger",QueryLogs:"logger",
      QueryObserver:"observer",QueryHandlers:"registry",StorageQuery:"storage"}))
      this[op[0].toLowerCase()+op.slice(1)] = (params={}) => this.facility(method,op,params);
  }
  get current() { return this.scope.getStore() ?? this.handle; }
  pin(fn) {
    const ptr = koffi.register(fn,cb);
    this.pins.push(ptr);
    return ptr;
  }
  callback(fn) {
    if (!fn) return null;
    return this.pin((scope,json) => {
      this.scope.run(scope,async () => {
        let output;
        try {
          const value = await fn(JSON.parse(json));
          output = api.ok(JSON.stringify(value ?? null));
        } catch(e) { output = failed(e); }
        take(api.finish(scope,output));
      });
      return api.defer();
    });
  }
  handler(name,fn,contract) {
    take(api.handler(this.handle,JSON.stringify({...contract,name}),this.callback(async msg => fn(msg))));
  }
  async getObject(virtual_path,owner) {
    return (await this.request("kernel.storage","StorageObjectGet",{virtual_path,owner})).data;
  }
  async deleteObject(virtual_path,owner) {
    return (await this.request("kernel.storage","StorageObjectDelete",{virtual_path,owner})).data;
  }
  async listObjects(owner) {
    return (await this.request("kernel.storage","StorageObjectList",{owner})).data;
  }
  on(event,fn) { take(api.on(this.handle,event,this.callback(fn))); }
  run(opts) { return this.runAsync(opts); }
  async runAsync({onStart,onClose,storageAssociations}={}) {
    try {
      return await invoke(api.run,this.handle,JSON.stringify({storage_associations:storageAssociations}),
                          this.callback(onStart),this.callback(onClose));
    } finally {
      await invoke(api.close,this.handle);
      for (const ptr of this.pins) koffi.unregister(ptr);
    }
  }
  shutdown() { take(api.shutdown(this.handle)); }
  stats() { return take(api.stats(this.handle)); }
  get bindings() { return take(api.bindings(this.handle)); }
  captureContext() {
    const key = take(api.capture(this.current));
    return async fn => {
      try { return await this.scope.run(key,fn); }
      finally { take(api.release(key)); }
    };
  }
  completion(resolve,reject) {
    return this.pin((_,data) => {
      try { resolve(unwrap(JSON.parse(data))); } catch (e) { reject(e); }
      return null;
    });
  }
  period(name,fn) {
    const scope = this.current;
    return new Promise((resolve,reject) => {
      const work = this.pin(s => {
        this.scope.run(s,async () => {
          try {
            const result = await fn();
            take(api.finish(s,api.ok(JSON.stringify(result ?? null))));
          } catch (e) {
            reject(e);
            if (e.name === "AbortError") take(api.cancel(scope,id));
            else take(api.finish(s,failed(e)));
          }
        });
        return api.defer();
      });
      const id = take(api.begin_period(scope,name,work,this.completion(resolve,reject)));
    });
  }
  async request(target,kind,params={},data={},options={}) {
    const {signal,timeout,onChunk,session} = options;
    if (signal?.aborted) throw new DomainRequestError("invocation_abandoned",{submitted:false});
    const scope = this.current;
    const body = JSON.stringify({params,data:data,session,timeout_ms:timeout==null?undefined:Math.round(timeout*1000)});
    let id;
    const cancel = () => take(api.cancel(scope,id));
    try {
      return await new Promise((resolve,reject) => {
        id = take(api.begin(scope,target,kind,body,this.callback(onChunk),this.completion(resolve,reject)));
        signal?.addEventListener("abort",cancel,{once:true});
      });
    } finally { signal?.removeEventListener("abort",cancel); }
  }
  async fanout(targets,kind,params,data,timeout) {
    const items = await invoke(api.fanout,this.current,JSON.stringify(targets),kind,JSON.stringify({params,data:data,timeout_ms:timeout?timeout*1000:undefined}));
    return items;
  }
  openSession(target,kind,params={},data={}) {return this.request(target,kind,params,data,{session:{operation:"open"}});}
  closeSession(target,session_id) {return this.request(target,"SessionClose",{},{},{session:{operation:"close",session_id}});}
  async emitStream(message_id,data) {
    try { await invoke(api.emit,this.current,JSON.stringify(data)); }
    catch (e) { throw new DomainExecutionFailed(e.data); }
  }
  facility(method,kind,params={},data={}) {return invoke(api[method],this.current,kind,JSON.stringify({params,data}));}
  notify(level,message,title="",details={}) {return this.facility("notify",title||"Notification",{level,severity:level},{title,message,details});}
  supervisorStart(domain,spec) {return this.facility("supervisor","StartDomain",{domain,spec});}
  supervisorStop(domain) {return this.facility("supervisor","StopDomain",{domain});}
  supervisorRestart(domain) {return this.facility("supervisor","RestartDomain",{domain});}
  supervisorUpdate(domain,spec) {return this.facility("supervisor","UpdateDomain",{domain,spec});}
  storageInsert(record_id,category,data,upsert=true,options={}) {
    return this.facility("storage","StorageInsert",{record_id,category,upsert,...options},data);
  }
  storageUpdate(record_id,data,patch=true,options={}) {
    return this.facility("storage","StorageUpdate",{record_id,patch,...options},data);
  }
  storageAssociationQuery(group_id) {return this.facility("storage","StorageAssociationQuery",{group_id});}
  storageDelete(record_id,category) {return this.facility("storage","StorageDelete",{record_id,category});}
}
module.exports = { AtelierDomain, DomainExecutionFailed, DomainRequestError };
