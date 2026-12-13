const output=document.querySelector('#events');
if(output){
 const state=document.querySelector('#worker-state');
 let generation=0, attached=false, messages=0, records=0;
 const write=(value)=>{const entry=document.createElement('li');entry.textContent=value;output.prepend(entry);if(output.children.length>14)output.lastElementChild.remove();};
 const sync=()=>{state.textContent=attached?'Attached · generation '+generation:'Detached';for(const el of document.querySelectorAll('[data-action]')) el.disabled=el.dataset.action==='attach'?attached:['send','persist','roll','detach'].includes(el.dataset.action)?!attached:false;};
 const actions={
  attach(){attached=true;generation++;write('Kernel attached Worker g'+generation+'.');},
  send(){messages++;write('Demo receipt: Worker g'+generation+' returned Completed for message #'+messages+'. The simulated ledger does not model crash replay.');},
  persist(){records++;write('A Worker-owned record #'+records+' was written through the simulated storage interface.');},
  roll(){generation++;write('Worker replaced by generation '+generation+'. Simulated stored records: '+records+'. Availability during a real roll depends on lifecycle conditions.');},
  detach(){attached=false;write('Worker detached. Simulated stored records retained: '+records+'.');},
  reset(){generation=messages=records=0;attached=false;output.replaceChildren();write('Ready. Attach a worker to begin.');},
 };
 for(const button of document.querySelectorAll('[data-action]'))button.addEventListener('click',()=>{actions[button.dataset.action]();sync();});sync();
}
for(const code of document.querySelectorAll('pre > code')){
 const pre=code.parentElement,box=document.createElement('div'),btn=document.createElement('button');
 box.className='codebox';btn.className='copy';btn.textContent='Copy';btn.setAttribute('aria-label','Copy code');
 pre.before(box);box.append(pre,btn);
 btn.addEventListener('click',async()=>{try{await navigator.clipboard.writeText(code.textContent);btn.textContent='Copied';}catch{const selection=getSelection(),range=document.createRange();range.selectNodeContents(code);selection.removeAllRanges();selection.addRange(range);btn.textContent='Selected';}setTimeout(()=>btn.textContent='Copy',1800);});
}
const sidebar=document.querySelector('[data-doc-nav]');
if(sidebar&&matchMedia('(max-width:680px)').matches)sidebar.open=false;
const input=document.querySelector('[data-search]');
if(input){
 const output=document.querySelector('#search-results');let load,request=0;
 input.addEventListener('input',async()=>{
  const query=input.value.toLowerCase().trim(),current=++request;output.replaceChildren();
  if(!query)return;
  try{
   load??=fetch(input.dataset.search).then(r=>{if(!r.ok)throw Error(r.status);return r.json();}).catch(e=>{load=undefined;throw e;});
   const docs=await load;if(request!==current)return;
   const terms=query.split(/\s+/);const results=docs.map(d=>{const lead=[d.title,...d.headings].join(' ').toLowerCase(),text=d.text.toLowerCase();return [d,terms.every(t=>lead.includes(t)||text.includes(t))?1+terms.filter(t=>lead.includes(t)).length:-1];}).filter(([,score])=>score>0).sort((a,b)=>b[1]-a[1]).slice(0,8);
   if(!results.length)output.textContent='No matching pages.';
   for(const [d] of results){const a=document.createElement('a');a.href=d.url;a.textContent=d.title;output.append(a);}
  }catch{if(request===current)output.textContent='Search unavailable. Browse the categories below.';}
 });
}
