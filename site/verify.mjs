import fs from 'node:fs';
import path from 'node:path';
import {execFileSync} from 'node:child_process';
import assert from 'node:assert/strict';
import {root,repoRoot,current,editions,revision,repo,md,readPage,addHeadingIds} from './doc-source.mjs';

const dist=path.join(root,'dist'),base=process.env.SITE_BASE||'/Kernel/';
const files=(dir)=>fs.readdirSync(dir,{withFileTypes:true}).flatMap(d=>d.isDirectory()?files(path.join(dir,d.name)):path.join(dir,d.name));
const html=new Map(files(dist).filter(f=>f.endsWith('.html')).map(f=>[f,fs.readFileSync(f,'utf8')]));
const anchors=new Map([...html].map(([f,t])=>[f,new Set([...t.matchAll(/\bid="([^"]+)"/g)].map(m=>m[1]))]));
const getFragment=s=>decodeURIComponent(s.slice(1));
const sourceCache=new Map(), live=new Set(), problems=new Set();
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
  const sourceLink=prefix.match(new RegExp('^'+repo.replaceAll('.','\\.')+'/(blob|tree)/([a-f0-9]{40})/(.+)$','i'));
  if(!sourceLink||!editions.some(e=>e.sourceRevision===sourceLink[2])){live.add(url.href);continue;}
  const [,kind,sourceRev,rawFile]=sourceLink,source=decodeURIComponent(rawFile).replace(/\/$/,'');
  const key=sourceRev+':'+source;
  let content;
  try{
    if(sourceRev===revision){
      const stat=fs.statSync(path.join(repoRoot,source),{throwIfNoEntry:false});
      if(!stat||(kind==='tree'?!stat.isDirectory():!stat.isFile()))throw Error('missing '+kind);
      if(url.hash&&!sourceCache.has(key))sourceCache.set(key,readPage(source));
    }else if(!sourceCache.has(key)){
      if(kind==='tree'){
        const type=execFileSync('git',['cat-file','-t',key],{cwd:repoRoot,encoding:'utf8',stdio:['ignore','pipe','ignore']}).trim();
        if(type!=='tree')throw Error('not a tree');
        sourceCache.set(key,'');
      }else sourceCache.set(key,execFileSync('git',['show',key],{cwd:repoRoot,encoding:'utf8',stdio:['ignore','pipe','ignore']}));
    }
    content=sourceCache.get(key);
  }catch{fail(file,ref,'missing '+kind+' in documentation revision');continue;}
  tagChecks++;
  if(!url.hash)continue;
  const text=content??'',fragment=getFragment(url.hash);
  const lineRange=fragment.match(/^L(\d+)(?:-L(\d+))?$/);
  if(lineRange&&Number(lineRange[1])>0&&Number(lineRange[2]??lineRange[1])>=Number(lineRange[1])&&Number(lineRange[2]??lineRange[1])<=text.trimEnd().split('\n').length){tagFragments++;continue;}
  if(source.toLowerCase().endsWith('.md')){
   const ids=addHeadingIds(md.parse(text,{})).map(h=>h.id);
   const custom=[...text.matchAll(/<(?:a|span)\b[^>]*\b(?:name|id)=["']([^"']+)["'][^>]*>/gi)].map(m=>m[1]);
   if(ids.includes(fragment)||custom.includes(fragment)){tagFragments++;continue;}
  }
  fail(file,ref,'missing source anchor');
 }
}
const homepage=html.get(path.join(dist,'index.html'));
assert(homepage?.includes('ATELIER KERNEL DOCS / CURRENT DEVELOPMENT'),'homepage documentation edition mismatch');
assert(homepage.includes('href="'+base+'docs/current/getting-started/"'),'homepage is not linked to current docs');
assert(homepage.includes('href="'+repo+'/releases/latest">Latest download</a>'),'latest download must follow GitHub Releases independently');
assert(fs.existsSync(path.join(repoRoot,'docs','INDEX.md')),'missing bundled documentation entry');
for(const edition of editions){
 const versionDir=path.join(dist,'docs',edition.id);
 const search=JSON.parse(fs.readFileSync(path.join(versionDir,'search.json'),'utf8'));
 assert.equal(search.length,edition.pages.length);
 for(const [,slug,,source] of edition.pages){
  const content=html.get(path.join(versionDir,slug,'index.html'));
  const url=base+'docs/'+edition.id+'/'+slug+'/';
  assert(content&&search.some(d=>d.url===url),'missing page in edition '+edition.id+': '+slug);
  assert(content.includes(repo+'/blob/'+edition.sourceRevision+'/'+edition.sourceRoot+'/'+source),'missing pinned page source: '+slug);
  if(edition===current){
   const alias=html.get(path.join(dist,'docs',slug,'index.html'));
   assert(alias?.includes('rel="canonical" href="'+url+'"'),'bad current alias: '+slug);
  }else{
   assert(content.includes('Frozen history.'),'missing historical warning: '+slug);
   assert(!content.includes('data-search="'+base+'docs/current/search.json"'),'historical search points to current');
  }
 }
}
assert(!html.get(path.join(dist,'docs','v0.0.9','index.html'))?.includes('atomic-data-associations'));
const docs=JSON.parse(fs.readFileSync(path.join(dist,'docs','current','search.json'),'utf8'));
for(const [slug,term] of [['storage','cursor pagination'],['ports','managed port'],['transport','named pipes'],['process-cleanup','process'],['process-diagnostics','diagnostics'],['backpressure','outbox'],['progress','progress'],['log-paging','logs'],['domain-state','supervision'],['message-identity','idempotency']]){
 const entry=docs.find(d=>d.url.endsWith('/'+slug+'/'));
 assert(entry&&[entry.title,entry.text].join(' ').toLowerCase().includes(term),slug+' missing from search');
}
for(const [slug,ids] of Object.entries({
 contract:['sdk-responsibility-boundary-python--node','api-semantics-and-naming-both-sdks'],
 'getting-started':['start-with-atelier-kernel-v007','windows-powershell','linux-and-macos'],
 'release-007':['atelier-kernel-007-正式发布'],
})){
 const index=anchors.get(path.join(dist,'docs',slug,'index.html'));
 assert(index&&ids.every(id=>index.has(id)),'old public anchor missing: '+slug);
}
console.log(html.size+' HTML pages; '+paths+' local paths; '+fragments+' local anchors ('+cross+' cross-page); '+tagChecks+' revision-bound GitHub paths; '+tagFragments+' revision-bound source anchors');
console.log(live.size+' distinct other external URLs inventoried (not HTTP-probed by this offline check)');
if(process.argv.includes('--list-external'))console.log([...live].sort().join('\n'));
if(problems.size){console.error([...problems].sort().join('\n'));process.exitCode=1;}else console.log('Search, documentation editions, aliases and pinned source references passed.');
