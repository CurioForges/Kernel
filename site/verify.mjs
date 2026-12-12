import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {root,release,repo,md,readTagged,addHeadingIds,errata} from './doc-source.mjs';

const dist=path.join(root,'dist'),base=process.env.SITE_BASE||'/Kernel/';
const files=(dir)=>fs.readdirSync(dir,{withFileTypes:true}).flatMap(d=>d.isDirectory()?files(path.join(dir,d.name)):path.join(dir,d.name));
const html=new Map(files(dist).filter(f=>f.endsWith('.html')).map(f=>[f,fs.readFileSync(f,'utf8')]));
const objects=new Map(execFileSync('git',['ls-tree','-rt','--full-tree',release],{cwd:root,encoding:'utf8'}).trim().split(/\r?\n/).map(s=>{
 const [,kind,file]=s.match(/^\d+ (blob|tree|commit) [a-f0-9]+\t(.+)$/);
 return [file,kind];
}));
const anchors=new Map([...html].map(([f,t])=>[f,new Set([...t.matchAll(/\bid="([^"]+)"/g)].map(m=>m[1]))]));
const getFragment=s=>decodeURIComponent(s.slice(1));
const tagged=new Map(), live=new Set(), problems=new Set();
let paths=0,fragments=0,cross=0,tagChecks=0,tagFragments=0;
const fail=(file,ref,why)=>problems.add(path.relative(dist,file)+' → '+ref+' ('+why+')');
for(const [file,content] of html){
 const rel=path.relative(dist,file).split(path.sep).join('/');
 const route=base+rel.replace(/index\.html$/,'');
 for(const [,encoded] of content.matchAll(/\b(?:href|src|data-search)="([^"]+)"/g)){
  const ref=md.utils.unescapeAll(encoded);
  const url=new URL(ref,'http://localhost'+route);
  if(url.origin==='http://localhost'){
   if(!url.pathname.startsWith(base)){fail(file,ref,'outside site base');continue;}
   const target=path.join(dist,decodeURIComponent(url.pathname.slice(base.length)),url.pathname.endsWith('/')?'index.html':'');
   if(!fs.existsSync(target)){fail(file,ref,'missing local target');continue;}
   paths++;
   if(url.hash){
    if(!anchors.get(target)?.has(getFragment(url.hash))){fail(file,ref,'missing local anchor');continue;}
    fragments++;if(file!==target)cross++;
   }
   continue;
  }
  const prefix=url.origin+url.pathname;
  const taggedLink=prefix.match(new RegExp('^'+repo.replaceAll('.','\\.')+'/(blob|tree)/'+release.replaceAll('.','\\.')+'/(.+)$','i'));
  if(!taggedLink){live.add(url.href);continue;}
  const [,kind,rawFile]=taggedLink,source=decodeURIComponent(rawFile).replace(/\/$/,'');
  if(objects.get(source)!==kind){fail(file,ref,'not a '+kind+' in '+release);continue;}
  tagChecks++;
  if(!url.hash)continue;
  if(!tagged.has(source))tagged.set(source,readTagged(source));
  const text=tagged.get(source),fragment=getFragment(url.hash);
  const lineRange=fragment.match(/^L(\d+)(?:-L(\d+))?$/);
  if(lineRange&&Number(lineRange[1])>0&&Number(lineRange[2]??lineRange[1])>=Number(lineRange[1])&&Number(lineRange[2]??lineRange[1])<=text.trimEnd().split('\n').length){tagFragments++;continue;}
  if(source.toLowerCase().endsWith('.md')){
   const ids=addHeadingIds(md.parse(text,{})).map(h=>h.id);
   const custom=[...text.matchAll(/<(?:a|span)\b[^>]*\b(?:name|id)=["']([^"']+)["'][^>]*>/gi)].map(m=>m[1]);
   if(ids.includes(fragment)||custom.includes(fragment)){tagFragments++;continue;}
  }
  fail(file,ref,'missing tagged source anchor');
 }
}
const docs=JSON.parse(fs.readFileSync(path.join(dist,'search.json'),'utf8'));
assert.equal(docs.length,25);
assert.equal(docs.length,html.size-2);
for(const [slug,term] of [['storage','cursor pagination'],['ports','managed port'],['transport','named pipes'],['process-cleanup','process'],['process-diagnostics','diagnostics'],['backpressure','outbox'],['progress','progress'],['log-paging','logs'],['domain-state','supervision'],['message-identity','idempotency']]){
 const entry=docs.find(d=>d.url.endsWith('/'+slug+'/'));
 assert(entry&&[entry.title,entry.text].join(' ').toLowerCase().includes(term),slug+' missing from search');
}
const corrected=['python','node','rust','release-007','storage','domains'].map(s=>html.get(path.join(dist,'docs',s,'index.html')));
assert.equal(corrected.length,Object.keys(errata).length);
for(const [i,content] of corrected.entries()){
 assert(content.includes('v0.0.7 documentation erratum.'));
 if(i<3)assert(!/releases\/tag\/v0\.0\.6|(?:atelier[-_]sdk[-_])0\.0\.6/.test(content),'stale install version');
}
console.log(html.size+' HTML pages; '+paths+' local paths; '+fragments+' local anchors ('+cross+' cross-page); '+tagChecks+' tagged GitHub paths; '+tagFragments+' tagged source anchors');
console.log(live.size+' distinct other external URLs inventoried (not HTTP-probed by this offline check)');
if(process.argv.includes('--list-external'))console.log([...live].sort().join('\n'));
if(problems.size){console.error([...problems].sort().join('\n'));process.exitCode=1;}else console.log('Search coverage and versioned errata passed.');
