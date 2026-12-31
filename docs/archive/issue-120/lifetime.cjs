const {Binding}=require(process.env.BINDING_JS);
const fs=require('node:fs'), path=require('node:path'), assert=require('node:assert/strict');
const api=new Binding(),dir=process.env.PROBE_ROOT,domain='binding_lifetime';
const take=e=>{assert.ok(Object.hasOwn(e,'ok'),JSON.stringify(e));return e.ok};
const h=take(api.open({abi:2,domain}));
const def=name=>({name,purpose:'Independent native binding lifetime verification',version:1,messages:[{message_type:'Ephemeral',params_schema:{const:{}},data_schema:{type:'object'},result_schema:{type:'object'},example:{params:{},data:{},result:{}}}]});
const idle=()=>new Promise(setImmediate), mark=stage=>fs.writeFileSync(path.join(dir,'progress'),stage);
let gate,releaseGate,entered,enteredResolve,expected,returned,returnedResolve;
function reset(n){entered=0;returned=0;expected=n;gate=new Promise(r=>{releaseGate=r});const all=new Promise(r=>{enteredResolve=r});const settled=new Promise(r=>{returnedResolve=r});return {all,settled};}
take(api.handler(h,def('ping'),(_,m)=>m.data));
take(api.handler(h,def('hold'),async(_,m)=>{if(++entered===expected)enteredResolve();await gate;if(++returned===expected)returnedResolve();return m.data;}));
take(api.handler(h,def('finish'),s=>api.reply(api.shutdown(s))));
take(api.handler(h,def('verify'),async(s,m)=>{
 const start=Date.now(),count=Number(m.data.count),basePins=api.pins.size;let peak=0;
 mark('repeated begin');
 for(let i=0;i<count;i++){
  const v=await new Promise((resolve,reject)=>{
    try{take(api.begin(s,domain+'.ping','Ephemeral',{data:{i}},null,(_,e)=>{try{resolve(take(e));}catch(err){reject(err);}}));}catch(e){reject(e);}
  });
  assert.equal(v.status,'completed');assert.equal(v.data.i,i);peak=Math.max(peak,api.completions.size);
  if(i%128===0)mark('completed '+(i+1));
 }
 await idle();assert.equal(api.completions.size,0);assert.equal(api.pins.size,basePins);
 mark('concurrent begin reused callback');
 const received=[];let finish;const complete=new Promise(r=>finish=r);
 const same=(_,e)=>{received.push(take(e).data.i);if(received.length===8)finish();};
 const operations=await Promise.all(Array.from({length:8},(_,i)=>api.beginAsync(s,domain+'.ping','Ephemeral',{data:{i}},null,same)));
 assert.equal(new Set(operations.map(take)).size,8);await complete;assert.deepEqual(received.sort((a,b)=>a-b),[0,1,2,3,4,5,6,7]);await idle();assert.equal(api.completions.size,0);
 mark('started hold group');
 const group=reset(4),held=Array.from({length:4},(_,i)=>api.requestAsync(s,domain+'.hold','Ephemeral',{data:{i}},null));
 let independent;
 try{await group.all;mark('all 4 held');const progress=take(await api.loggerAsync(s,'QueryProgress',null));const ping=take(await api.requestAsync(s,domain+'.ping','Ephemeral',{data:{independent:true}},null));assert.equal(ping.data.independent,true);independent={allEntered:entered,returnedBeforeRelease:returned,queryOk:!!progress,pingOk:true};assert.equal(returned,0);mark('independent requests completed before release');}
 finally{releaseGate();}
 const released=await Promise.all(held);assert.ok(released.every(x=>take(x).status==='completed'));await group.settled;await idle();assert.equal(api.completions.size,0);
 mark('cancel');
 const cancelled=reset(1);let completeCancel;const done=new Promise(r=>completeCancel=r);
 const operation=take(await api.beginAsync(s,domain+'.hold','Ephemeral',{data:{i:9}},null,(_,e)=>completeCancel(e)));
 await cancelled.all;assert.equal(take(await api.cancelAsync(s,operation)),true);const answer=await done;assert.equal(answer.error.status,'invocation_abandoned');releaseGate();await cancelled.settled;await idle();assert.equal(api.completions.size,0);
 mark('failure and period');
 const failure=await api.requestAsync(s,domain+'.missing','Ephemeral',null,null);assert.equal(failure.error.status,'target_invalid');
 const bad=await api.beginAsync(0n,domain+'.ping','Ephemeral',null,null,()=>{throw Error('unexpected callback');});assert.ok(bad.error);
 take(await api.periodAsync(s,'lifetime-period',()=>({ok:true})));await idle();assert.equal(api.completions.size,0);
 const result={repeated:count,peakCompletionSlots:peak,completionSlotsAfter:api.completions.size,reusedCallbackCompleted:received.length,independent,cancel:answer.error.status,failure:failure.error.status,startRejected:!!bad.error,elapsedMs:Date.now()-start};
 fs.writeFileSync(path.join(dir,'result.json'),JSON.stringify(result));mark('verified');return result;
}));
(async()=>{try{await api.runAsync(h,null,null,null);}finally{take(await api.closeAsync(h));await idle();assert.equal(api.completions.size,0);assert.equal(api.pins.size,0);assert.equal(api.handles.size,0);fs.writeFileSync(path.join(dir,'closed.json'),JSON.stringify({completionSlots:api.completions.size,pins:api.pins.size,handles:api.handles.size}));}})().catch(e=>{console.error(e);process.exitCode=1;});
