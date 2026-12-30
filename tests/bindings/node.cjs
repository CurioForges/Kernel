const {Binding,signatures}=require("../../target/generated-bindings/node/index.cjs");
const api=new Binding();
const fs=require("node:fs");
let snapshot=false, closed=false;
const take=e=>{if(!Object.hasOwn(e,"ok"))throw Error(JSON.stringify(e));return e.ok;};
const result=e=>Object.hasOwn(e,"ok")?api.ok(e.ok):api.fail(e.error);
async function start(s){
  for(const [name,op] of Object.entries({registry:"QueryHandlers",storage:"StorageQuery",logger:"QueryProgress",
      telemetry:"SubscribeTelemetry",notify:"SubscribeNotify",runtime:"QueryRuntime",observer:"SubscribeObserver",
      events:"SubscribeDomainEvents",supervisor:"StopDomain"})) {
    take(await api[name+"Async"](s,op,name==="supervisor"?{params:{domain:"absent_direct_test"}}:null));
  }
}
async function exercise(s,msg){
  if(msg.message_type==="Catalog")return result(await api.describeAsync(s));
  if(msg.message_type==="Finish")return result(await api.shutdownAsync(s));
  if(!snapshot)throw Error("missing snapshot");
  if(msg.result_mode==="stream")take(await api.emitAsync(s,7));
  return result(await api.requestAsync(s,"order.echo","echo",null,null));
}
(async()=>{
  for(const n of Object.keys(signatures))if(typeof api[n.slice(8)]!=="function")throw Error(n);
  const h=take(api.open(JSON.parse(process.env.DIRECT_OPEN)));
  take(api.handler(h,JSON.parse(process.env.DIRECT_HANDLER),exercise));
  take(api.on(h,"domain_event",(_,msg)=>{if(msg.kind==="snapshot_complete")snapshot=true;}));
  const e=await api.runAsync(h,null,start,()=>{closed=true;});
  take(await api.closeAsync(h));
  if(e.error?.status==="transport_closed")return;
  take(e);if(!closed)throw Error("close hook");fs.writeFileSync(process.env.DIRECT_FINISHED,"");
})().catch(e=>{console.error(e);process.exitCode=1;});
