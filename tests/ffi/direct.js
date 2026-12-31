// Independent Node consumer. Koffi dispatches native callbacks to the JS thread.
const ffi = require("koffi");
const lib = ffi.load(process.env.ATELIER_CLIENT);
if (lib.func("uint32_t atelier_version()")() < 0x20000) throw Error("ABI");
const cb = ffi.pointer(ffi.proto("void *Action(uint64_t, const char *)"));
const retain = fn => ffi.register(fn, cb);
const free = lib.func("void atelier_free(void *)");
function take(pointer) {
  try {
    const reply = JSON.parse(ffi.decode(pointer,"char",-1));
    if (reply.error) throw Error(JSON.stringify(reply.error));
    return reply.ok;
  } finally { free(pointer); }
}
const request = lib.func("void *atelier_request(uint64_t,const char *,const char *,const char *,Action *)");
const log = lib.func("void *atelier_log(uint64_t,const char *,const char *,const char *)");
const emit = lib.func("void *atelier_emit(uint64_t,const char *)");
const describe = lib.func("void *atelier_describe(uint64_t)");
const fail = lib.func("void *atelier_fail(const char *)");
let snapshot = false, closed = false;
const shutdown = lib.func("void *atelier_shutdown(uint64_t)");
const finish = retain(() => { closed = true; return null; });
const changed = retain((s,json) => {
  if (JSON.parse(json).kind === "snapshot_complete") snapshot = true;
  return null;
});
const start = retain(scope => {
  try {
    for (const [key,op] of Object.entries({
      registry:"QueryHandlers", storage:"StorageQuery", logger:"QueryProgress",
      telemetry:"SubscribeTelemetry", notify:"SubscribeNotify", runtime:"QueryRuntime",
      observer:"SubscribeObserver", events:"SubscribeDomainEvents", supervisor:"StopDomain"
    })) {
      const method = lib.func("void *atelier_"+key+"(uint64_t,const char *,const char *)");
      take(method(scope,op,key==="supervisor"?'{"params":{"domain":"absent_direct_test"}}':null));
    }
    return null;
  } catch (e) { return fail(JSON.stringify(String(e))); }
});
const exercise = retain((scope,json) => {
  try {
    const msg = JSON.parse(json);
    if (msg.message_type === "Catalog") return describe(scope);
    if (msg.message_type === "Finish") return shutdown(scope);
    if (!snapshot) throw Error("missing event");
    if (msg.result_mode === "stream") take(emit(scope,"7"));
    if (msg.message_type === "Plain") take(log(scope,"info","plain",null));
    return request(scope,"order.echo","echo",null,null);
  } catch (e) { return fail(JSON.stringify(String(e))); }
});
const h = take(lib.func("void *atelier_open(const char *)")(process.env.DIRECT_OPEN));
take(lib.func("void *atelier_handler(uint64_t,const char *,Action *)")(h,process.env.DIRECT_HANDLER,exercise));
take(lib.func("void *atelier_on(uint64_t,const char *,Action *)")(h,"domain_event",changed));
const close = lib.func("void *atelier_close(uint64_t)");
lib.func("void *atelier_run(uint64_t,const char *,Action *,Action *)").async(h,null,start,finish,(err,p)=>{
  if (err) throw err;
  take(p);
  close.async(h,(err,reply) => {
    if (err) throw err;
    take(reply);
    if (!closed) throw Error("missing close hook");
    require("node:fs").writeFileSync(process.env.DIRECT_FINISHED,"");
  });
});
