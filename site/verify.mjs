import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
const root=fileURLToPath(new URL('dist/',import.meta.url)),base=process.env.SITE_BASE||'/Kernel/';
const files=(dir)=>fs.readdirSync(dir,{withFileTypes:true}).flatMap(d=>d.isDirectory()?files(path.join(dir,d.name)):path.join(dir,d.name));
const html=files(root).filter(f=>f.endsWith('.html'));
assert(html.length>=17);
let count=0;
for(const file of html){
 const content=fs.readFileSync(file,'utf8');
 const route=base+path.relative(root,file).split(path.sep).join('/');
 for(const [,ref] of content.matchAll(/(?:href|src|data-search)="([^"]+)"/g)){
  const url=new URL(ref,'http://localhost'+route);
  if(url.hostname!=='localhost')continue;
  assert(url.pathname.startsWith(base),file+': URL outside base '+ref);
  const target=path.join(root,decodeURIComponent(url.pathname.slice(base.length)),url.pathname.endsWith('/')?'index.html':'');
  assert(fs.existsSync(target),file+': missing '+ref);
  count++;
 }
}
const docs=JSON.parse(fs.readFileSync(path.join(root,'search.json'),'utf8'));
assert.equal(docs.length,html.length-2);
assert(docs.some(d=>d.url.endsWith('/storage/')&&d.text.includes('cursor pagination')));
assert(docs.some(d=>d.title==='Python SDK'&&d.text.includes('request')));
console.log(html.length+' pages; '+count+' local URL checks and search index passed');
