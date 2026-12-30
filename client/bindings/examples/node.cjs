const {Binding}=require("./index.cjs");
const fs=require("node:fs"), path=require("node:path");
const api=new Binding();
function take(reply){if(reply.error)throw Error(String(reply.error.status));return reply.ok;}
(async()=>{
  const handle=take(api.open({abi:2,domain:"example_node"}));
  const contract=JSON.parse(fs.readFileSync(path.join(__dirname,"../example-contract.json"),"utf8"));
  take(api.handler(handle,contract,(_,message)=>message.data));
  try{take(await api.runAsync(handle,null,null,null));}
  finally{take(await api.closeAsync(handle));}
})().catch(e=>{console.error(e);process.exitCode=1;});
