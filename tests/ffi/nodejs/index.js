// Test-only driver for the existing Node regression vectors.
const { AsyncLocalStorage } = require("node:async_hooks");
const path = require("node:path");
const koffi = require("koffi");
const { Files, DomainExecutionFailed, DomainRequestError, handlerException } = require(process.env.ATELIER_CLIENT ? path.join(path.dirname(process.env.ATELIER_CLIENT), "c4/files.cjs") : "../../../client/c4/files.cjs");
const name = { win32: "atelier_client.dll", darwin: "libatelier_client.dylib" }[process.platform] || "libatelier_client.so";
const lib = koffi.load(process.env.ATELIER_CLIENT || path.resolve(__dirname,"../../../target/debug/deps",name));
if ((lib.func("uint32_t atelier_version()")() >>> 16) !== 1) throw new Error("ABI mismatch");
const open = lib.func("void *atelier_open(const char *)");
const call = lib.func("void *atelier_call(uint64_t, const char *)");
const next = lib.func("void *atelier_next(uint64_t)");
const close = lib.func("void *atelier_close(uint64_t)");
const free = lib.func("void atelier_free(void *)");

function unwrap({ok,error}) {
  if (error) throw new DomainRequestError(error.status === "local_timeout" ? "timeout" : error.status, error.data, error.message_id);
  return ok;
}
function take(p) {
  if (!p) throw Error("ABI panic");
  try { return unwrap(JSON.parse(koffi.decode(p, "char", -1))); }
  finally { free(p); }
}
const snake = key => key.replace(/[A-Z]/g, c => "_" + c.toLowerCase());

class AtelierDomain extends Files {
  constructor(domain) {
    super();
    this.domain = domain;
    this.scope = new AsyncLocalStorage();
    this.jobs = new Map();
    this.listeners = {};
    this.handlers = {};
    this.contracts = [];
    this.logger = {};
    for (const level of ["debug", "info", "warn", "error"])
      this.logger[level] = (message, fields) => this.call("log",{message,level,fields});
    for (const key of ["Log","Receipt","Observation","Notify","DomainEvent","ReadyResult","Telemetry"])
      this["on"+key] = fn => this.on(snake(key).slice(1),fn);
    for (const key of ["Logs","Notify","Observer","DomainEvents","Telemetry"])
      for (const prefix of ["subscribe","unsubscribe"])
        this[prefix+key] = () => this.submit(snake(prefix+key));
    for (const key of ["queryRuntime","queryProgress","queryLogs","queryObserver","queryHandlers","storageQuery"])
      this[key] = (params={}) => this.submit(snake(key),{params});
  }
  handler(name,fn,contract) { this.contracts.push({...contract,name}); this.handlers[name] = {fn}; }
  on(kind,fn) { (this.listeners[kind] ??= []).push(fn); }
  call(op, args={}) { return take(call(this.handle,JSON.stringify({context:this.scope.getStore(),op,...args}))); }
  async submit(op,args={},options={}) {
    const {signal,timeout,onChunk} = options;
    if (signal?.aborted) throw new DomainRequestError("invocation_abandoned",{submitted:false});
    const id = this.call(op,{...args, async:true, timeout_ms:timeout == null ? undefined : Math.round(timeout*1000)});
    const cancel = () => this.call("cancel",{id});
    signal?.addEventListener("abort",cancel,{once:true});
    try {
      return await new Promise((resolve,reject) => this.jobs.set(id,{resolve,reject,onChunk}));
    } finally {
      signal?.removeEventListener("abort",cancel);
      this.jobs.delete(id);
    }
  }
  async dispatch({event,id,data,operation}) {
    if (!id) {
      for (const fn of this.listeners[event] || []) await fn(data);
      return;
    }
    const job = this.jobs.get(operation);
    if (event === "result") {
      const pending = this.jobs.get(id);
      if (pending) {
        try { pending.resolve(unwrap(data)); }
        catch (error) { pending.reject(error); }
      }
      return;
    }
    await this.scope.run(["handler","period","chunk"].includes(event) ? id : undefined, async () => {
      try {
        let value;
        if (event === "handler") {
          data.data = await this._decodeFiles(data.data);
          if (data.result_mode === "stream") {
            const controller = new AbortController();
            data.signal = controller.signal;
            this.submit("wait_cancelled",{id}).then(info => { if(info) controller.abort(info); });
          }
          value = await this.handlers[data.target.split(".").slice(1).join(".")].fn(data);
        } else if (event === "chunk" || event === "period") {
          value = await job.onChunk(data);
        } else { value = await this.hooks[event](); }
        this.call("reply",{id,data:value});
      } catch (error) {
        if (event === "period") {
          job.reject(error);
          if (error.name === "AbortError") { this.call("cancel",{id:operation}); return; }
        }
        try { this.call("reply",{id,failure:error instanceof DomainExecutionFailed ? error.payload : handlerException(error)}); }
        catch (encoding) {
          if (encoding instanceof DomainRequestError) return;
          this.call("reply",{id,failure:handlerException(encoding)});
        }
      }
    });
  }
  run(opts) { return this.runAsync(opts); }
  async runAsync({onStart,onClose,storageAssociations}={}) {
    this.handle = take(open(JSON.stringify({abi:1,domain:this.domain,
      handlers:this.contracts,
      events:["receipt","domain_event","ready_result","log","notify","observation","telemetry"]})));
    const release = () => take(close(this.handle));
    process.once("exit", release);
    this.hooks = {start:onStart,close:onClose};
    const run = this.call("run",{async:true,start:!!onStart,close:!!onClose,storage_associations:storageAssociations});
    try {
      for (;;) {
        const e = take(await new Promise((resolve,reject)=>next.async(this.handle,(err,p)=>err?reject(err):resolve(p))));
        if (e.event === "result" && e.id === run) return unwrap(e.data);
        this.dispatch(e).catch(console.error);
      }
    } finally { process.off("exit",release); release(); }
  }
  shutdown() { this.call("shutdown"); }
  stats() { return this.call("stats"); }
  get bindings() { return this.call("bindings"); }
  captureContext() {
    const key = this.call("capture_context");
    return fn => this.scope.run(key,fn);
  }
  period(name,fn) { return this.submit("period",{name},{onChunk:fn}); }
  reportReceipt(message_id,target,status,data={}) { this.call("report_receipt",{message_id,target,status,data}); }
  async send(targets,message_type,params={},data={},options={}) {
    const single = typeof targets === "string";
    const ids = await this.submit("send",{targets:single?[targets]:targets,message_type,params,data:this._encodeFiles(data)},options);
    return single ? ids[0] : ids;
  }
  request(target,message_type,params={},data={},options={}) {
    return this.submit("request",{target,message_type,params,data:this._encodeFiles(data),
      stream:!!options.onChunk,session_id:options.session?.session_id},options);
  }
  openSession(target,message_type,params={},data={}) {return this.submit("open_session",{target,message_type,params,data});}
  closeSession(target,session_id) {return this.submit("close_session",{target,session_id});}
  async emitStream(message_id,data) {
    try {await this.submit("emit_stream",{message_id,data});}
    catch (e) {throw new DomainExecutionFailed(e.data);}
  }
  forgetResult(message_id) {return this.call("forget_result",{message_id});}
  waitResult(message_id,opts) {return this.submit("wait_result",{message_id},opts);}
  async waitResults(message_ids,opts) {
    return Promise.allSettled((await this.submit("wait_results",{message_ids},opts)).map(async r=>unwrap(r)));
  }
  notify(level,message,title="",details={}) {return this.submit("notify",{level,message,title,details});}
  supervisorStart(domain,spec) {return this.submit("supervisor_start",{params:{domain,spec}});}
  supervisorStop(domain) {return this.submit("supervisor_stop",{domain});}
  supervisorRestart(domain) {return this.submit("supervisor_restart",{domain});}
  supervisorUpdate(domain,spec) {return this.submit("supervisor_update",{params:{domain,spec}});}
  storageInsert(record_id,category,data,upsert=true,options={}) {
    return this.submit("storage_insert",{record_id,category,data:this._encodeFiles(data),upsert,...options});
  }
  storageUpdate(record_id,data,patch=true,options={}) {
    return this.submit("storage_update",{record_id,data:this._encodeFiles(data),patch,...options});
  }
  storageAssociationQuery(group_id) {return this.submit("storage_association_query",{group_id});}
  storageDelete(record_id,category) {return this.submit("storage_delete",{params:{record_id,category}});}
}
module.exports = { AtelierDomain, DomainExecutionFailed, DomainRequestError };
