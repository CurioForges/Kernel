import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';
import {root,repoRoot,release,revision,repo,md,readPage,addHeadingIds,manifest} from './doc-source.mjs';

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
  const sourceLink=prefix.match(new RegExp('^'+repo.replaceAll('.','\\.')+'/(blob|tree)/'+revision+'/(.+)$','i'));
  if(!sourceLink){live.add(url.href);continue;}
  const [,kind,rawFile]=sourceLink,source=decodeURIComponent(rawFile).replace(/\/$/,'');
  const stat=fs.statSync(path.join(repoRoot,source),{throwIfNoEntry:false});
  if(!stat||(kind==='tree'?!stat.isDirectory():!stat.isFile())){fail(file,ref,'missing '+kind+' in documentation revision');continue;}
  tagChecks++;
  if(!url.hash)continue;
  if(!sourceCache.has(source))sourceCache.set(source,readPage(source));
  const text=sourceCache.get(source),fragment=getFragment(url.hash);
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
const docs=JSON.parse(fs.readFileSync(path.join(dist,'search.json'),'utf8'));
assert.equal(docs.length,manifest.length);
const homepage=html.get(path.join(dist,'index.html'));
assert(homepage?.includes('ATELIER KERNEL DOCS / '+release),'homepage documentation version mismatch');
assert(homepage.includes('href="'+base+'docs/'+release+'/getting-started/"'),'homepage quickstart is not pinned to the documentation version');
assert(homepage.includes('href="'+repo+'/releases/latest">Latest download</a>'),'latest download must follow GitHub Releases independently of the docs version');
assert(!html.get(path.join(dist,'index.html')).includes('{{release}}'),'unexpanded homepage release');
assert(fs.existsSync(path.join(repoRoot,'docs','INDEX.md')),'missing bundled documentation entry');
const versionDir=path.join(dist,'docs',release);
assert.equal(fs.readdirSync(versionDir,{withFileTypes:true}).filter(x=>x.isDirectory()).length,docs.length);
for(const [,slug,,source] of manifest){
 const content=html.get(path.join(versionDir,slug,'index.html'));
 const alias=html.get(path.join(dist,'docs',slug,'index.html'));
 const url=base+'docs/'+release+'/'+slug+'/';
 assert(content&&alias&&docs.some(d=>d.url===url), 'missing versioned docs or alias: '+slug);
 assert(alias.includes('rel="canonical" href="'+url+'"'), 'bad alias: '+slug);
 assert(content.includes(repo+'/blob/'+revision+'/'+source), 'unbound page source: '+slug);
}
for(const slug of ['getting-started','python','node','rust']){
 const content=html.get(path.join(versionDir,slug,'index.html'));
 assert(content.includes(release)&&!/(?:atelier[-_]sdk[-_])0\.0\.[6-8]/.test(content),'inconsistent install version: '+slug);
}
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
if(problems.size){console.error([...problems].sort().join('\n'));process.exitCode=1;}else console.log('Search, release versions, canonical paths and live-source references passed.');
