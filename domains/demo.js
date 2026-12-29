// Local event loop for inventory and risk.
const koffi = require("koffi");
const path = require("node:path");
const name = {win32: "atelier_client.dll", darwin: "libatelier_client.dylib"}[process.platform] || "libatelier_client.so";
const abi = koffi.load(process.env.ATELIER_CLIENT || path.resolve(__dirname, "../target/debug/deps", name));
if (abi.func("uint32_t atelier_version()")() >>> 16 !== 1) throw Error("Expected Atelier ABI 1");
const open = abi.func("void *atelier_open(const char *)");
const call = abi.func("void *atelier_call(uint64_t,const char *)");
const next = abi.func("void *atelier_next(uint64_t)");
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

const contracts = [], handlers = new Map();
function handler(name, fn, contract) {
  contracts.push({name, ...contract});
  handlers.set(name, fn);
}

async function run(domain, tick) {
  const client = take(open(JSON.stringify({abi:1, domain, handlers:contracts})));
  const invoke = input => take(call(client, JSON.stringify(input)));
  const release = () => take(close(client));
  process.once("exit", release);
  let timer;
  try {
    invoke({op:"run", async:true, start:!!tick});
    for (;;) {
      const {event,id,data} = take(await new Promise((resolve,reject) =>
        next.async(client,(err,p)=>err ? reject(err) : resolve(p))));
      if (event === "result") {
        if (data.error) throw Error(JSON.stringify(data.error));
        break;
      }
      if (event === "start") {
        timer = setInterval(() => tick(invoke).catch(error =>
          invoke({op:"log",level:"error",message:String(error)})), 3400);
        invoke({op:"reply",id});
      } else {
        Promise.resolve().then(() => handlers.get(data.target.split(".")[1])(data))
          .then(value => invoke({op:"reply",id,data:value}),
                error => invoke({op:"reply",id,failure:{error:String(error)}}));
      }
    }
  } finally {
    clearInterval(timer);
    process.off("exit",release);
    release();
  }
}
module.exports = {handler, run};
