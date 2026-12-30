// Koffi declarations for inventory and risk.
const koffi = require("koffi");
const path = require("node:path");
const name = {win32: "atelier_client.dll", darwin: "libatelier_client.dylib"}[process.platform] || "libatelier_client.so";
const abi = koffi.load(process.env.ATELIER_CLIENT || path.resolve(__dirname, "../target/debug", name));
if (abi.func("uint32_t atelier_version()")() >>> 16 !== 2) throw Error("Expected Atelier ABI 2");
const open = abi.func("void *atelier_open(const char *)");
const callback = koffi.proto("void *Callback(uint64_t, const char *)");
const register = abi.func("void *atelier_handler(uint64_t, const char *, Callback *)");
const run = abi.func("void *atelier_run(uint64_t, const char *, Callback *, Callback *)");
const ok = abi.func("void *atelier_ok(const char *)");
const fail = abi.func("void *atelier_fail(const char *)");
const fanout = abi.func("void *atelier_fanout(uint64_t,const char *,const char *,const char *)");
const storage = abi.func("void *atelier_storage(uint64_t,const char *,const char *)");
const log = abi.func("void *atelier_log(uint64_t,const char *,const char *,const char *)");
const retain = fn => koffi.register(fn, koffi.pointer(callback));
const close = abi.func("void *atelier_close(uint64_t)");
const free = abi.func("void atelier_free(void *)");

function take(p) {
  if (!p) throw Error("Native panic");
  try {
    const result = JSON.parse(koffi.decode(p, "char", -1));
    if (result.error) throw Error(JSON.stringify(result.error));
    return result.ok;
  } finally { free(p); }
}

function handler(client, name, fn, contract) {
  const pointer = retain((scope, json) => {
    try { return ok(JSON.stringify(fn(JSON.parse(json), scope))); }
    catch (e) { return fail(JSON.stringify({error:"handler_exception", reason:String(e)})); }
  });
  take(register(client, JSON.stringify({name, ...contract}), pointer));
}
module.exports = {open, handler, run, take, close, storage, fanout, log, retain};
