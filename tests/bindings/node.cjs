const {Binding,signatures}=require("../../target/generated-bindings/node/index.cjs");
const api=new Binding();
const fs=require("node:fs");
let snapshot=false, closed=false;
const take=e=>{if(!Object.hasOwn(e,"ok"))throw Error(JSON.stringify(e));return e.ok;};
async function start(s){
  for(const [name,op] of Object.entries({registry:"QueryHandlers",storage:"StorageQuery",logger:"QueryProgress",
      telemetry:"SubscribeTelemetry",notify:"SubscribeNotify",runtime:"QueryRuntime",observer:"SubscribeObserver",
      events:"SubscribeDomainEvents",supervisor:"StopDomain"})) {
    take(await api[name+"Async"](s,op,name==="supervisor"?{params:{domain:"absent_direct_test"}}:null));
  }
}
async function exercise(s,msg){
  if(msg.message_type==="Catalog")return api.reply(await api.describeAsync(s));
  if(msg.message_type==="Finish")return api.reply(await api.shutdownAsync(s));
  if(msg.message_type==="Large")return msg.data;
  if(msg.message_type==="Fault")throw Error("binding exception test");
  if(msg.message_type==="Ops"){
    // The generated client must not retain one completion callback per request.
    const initialPins=api.pins.size;
    for(let i=0;i<64;i++)take(await api.requestAsync(s,"order.echo","echo",null,null));
    const sharedResults=[];
    let allDone;
    const sharedDone=new Promise(resolve=>{allDone=resolve;});
    const completion=(_,value)=>{sharedResults.push(value);if(sharedResults.length===8)allDone();};
    const operationIds=await Promise.all(Array.from({length:8},()=>api.beginAsync(s,"order.echo","echo",null,null,completion)));
    if(new Set(operationIds.map(take)).size!==8)throw Error("operation IDs");
    await sharedDone;
    sharedResults.forEach(take);
    const failure=await api.requestAsync(s,"order.missing","echo",null,null);
    if(failure.error?.status!=="target_invalid")throw Error("terminal failure");
    const rejected=await api.beginAsync(0n,"order.echo","echo",null,null,()=>{throw Error("rejected completion");});
    if(!rejected.error)throw Error("missing start rejection");
    await new Promise(setImmediate);
    if(api.completions.size||api.pins.size!==initialPins)throw Error("completion callback retained");

    // Four requests are deliberately held at their first real stream chunk.
    // The native run loop and the unrelated logger/ordinary request must still
    // progress; release the held chunks only after these calls return.
    let heldArrived=0,allArrived,releaseFlow;
    const ready=new Promise(resolve=>{allArrived=resolve;});
    const gate=new Promise(resolve=>{releaseFlow=resolve;});
    const chunk=async (_,value)=>{if(value!==7)throw Error("held chunk");if(++heldArrived===4)allArrived();await gate;};
    const held=Array.from({length:4},()=>api.requestAsync(s,"direct_python.exercise","Flow",null,chunk));
    try {
      await ready;
      take(await api.loggerAsync(s,"QueryProgress",null));
      take(await api.requestAsync(s,"order.echo","echo",null,null));
    } finally {releaseFlow();}
    (await Promise.all(held)).forEach(take);
    await new Promise(setImmediate);
    if(api.completions.size)throw Error("held completion callback retained");
    const path=require("node:path");
    const staging=take(await api.new_staging_fileAsync(s));
    if(path.isAbsolute(staging))throw Error("absolute TMP");
    fs.writeFileSync(staging,"binding-c4");
    const obj=take(await api.put_objectAsync(s,"binding-c4.bin",staging));
    const ref=take(await api.file_referenceAsync(s,"binding-c4.bin",null));
    if(ref.access_path!==obj.access_path || Object.hasOwn(ref,"physical_path") || path.isAbsolute(ref.access_path) || fs.readFileSync(ref.access_path,"utf8")!=="binding-c4")throw Error("C4 reference");
    take(await api.storageAsync(s,"StorageObjectDelete",{params:{virtual_path:"binding-c4.bin"}}));
    if(fs.existsSync(ref.access_path))throw Error("C4 delete");
    const work=async t=>api.reply(await api.logAsync(t,"info","generated period",null));
    take(await api.periodAsync(s,"binding-period",work));
    let complete;
    let done=new Promise(resolve=>{complete=resolve;});
    take(await api.begin_periodAsync(s,"binding-async-period",work,(_,v)=>{complete(v);}));
    take(await done);
    let arrived, release;
    const first=new Promise(resolve=>{arrived=resolve;});
    const wait=new Promise(resolve=>{release=resolve;});
    done=new Promise(resolve=>{complete=resolve;});
    const op=take(await api.beginAsync(s,"direct_python.exercise","Flow",null,async (_,v)=>{
      if(v!==7)throw Error("chunk");arrived();await wait;
    },(_,v)=>{complete(v);}));
    try {
      await first;
      if(!take(await api.cancelAsync(s,op)))throw Error("cancel");
      const terminal=await done;
      if(terminal.error?.status!=="invocation_abandoned")throw Error("missing cancelled terminal");
    }finally{release();}
    await new Promise(setImmediate);
    if(api.completions.size)throw Error("cancelled completion callback retained");
    return {verified:true};
  }
  if(!snapshot)throw Error("missing snapshot");
  if(msg.result_mode==="stream")take(await api.emitAsync(s,7));
  if(msg.message_type==="Plain")take(await api.logAsync(s,"info","plain",null));
  return api.reply(await api.requestAsync(s,"order.echo","echo",null,null));
}
(async()=>{
  for(const n of Object.keys(signatures))if(typeof api[n.slice(8)]!=="function")throw Error(n);
  for(let i=0;i<16;i++){
    api.ok({id:18446744073709551615n}).free();
    const h0=take(api.open({abi:2,domain:"binding_close_test"}));
    take(api.handler(h0,JSON.parse(process.env.DIRECT_HANDLER),exercise));
    const answers=await Promise.all([api.closeAsync(h0),api.closeAsync(h0)]);
    if(answers.filter(e=>Object.hasOwn(e,"ok")).length!==1 || api.pins.size || api.completions.size || api.handles.size)throw Error("close/ownership");
  }
  const h=take(api.open(JSON.parse(process.env.DIRECT_OPEN)));
  take(api.handler(h,JSON.parse(process.env.DIRECT_HANDLER),exercise));
  take(api.on(h,"domain_event",(_,msg)=>{if(msg.kind==="snapshot_complete")snapshot=true;}));
  const e=await api.runAsync(h,null,start,()=>{closed=true;});
  take(await api.closeAsync(h));
  if(e.error?.status==="transport_closed")return;
  take(e);if(!closed)throw Error("close hook");fs.writeFileSync(process.env.DIRECT_FINISHED,"");
})().catch(e=>{console.error(e);process.exitCode=1;});
