import MarkdownIt from 'markdown-it';
import fs from 'node:fs';
import path from 'node:path';
import {execFileSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
const root=fileURLToPath(new URL('.',import.meta.url)), out=path.join(root,'dist');
const release='v0.0.7', repo='https://github.com/CurioForges/Kernel';
const base=process.env.SITE_BASE || '/Kernel/';
if (!/^\/(?:[A-Za-z0-9_-]+\/)*$/.test(base)) throw Error('SITE_BASE must be an absolute directory URL');
const md=MarkdownIt({html:false});
const esc=md.utils.escapeHtml;
const manifest=[
 ['Start','getting-started','Getting started','@getting-started.md'],
 ['Start','concepts','Core concepts','@concepts.md'],
 ['Guides','domains','Build a domain','docs/VARIANT_GUIDE.md'],
 ['Guides','storage','Storage queries and paging','docs/capabilities/storage-query-pagination.md'],
 ['Guides','indexes','Storage indexes','docs/capabilities/storage-indexes.md'],
 ['Guides','observation','Observation and logs','docs/capabilities/observation.md'],
 ['Guides','lifecycle','Domain lifecycle and control','docs/capabilities/control-plane.md'],
 ['Reference','python','Python SDK','docs/sdk/python.md'],
 ['Reference','node','Node.js SDK','docs/sdk/nodejs.md'],
 ['Reference','rust','Rust SDK','docs/sdk/rust.md'],
 ['Reference','contract','SDK and message contract','docs/SDK_CONTRACT.md'],
 ['Reference','cli','CLI and error handling','@cli.md'],
 ['Internals','architecture','Architecture','docs/ARCHITECTURE.md'],
 ['Internals','boundaries','Architectural boundaries','docs/CONSTITUTION.md'],
 ['Examples','examples','Examples','@examples.md'],
 ['Versions','release-007','Release v0.0.7','docs/releases/RELEASE_0.0.7.md'],
];
const dest=(slug)=>base+'docs/'+slug+'/';
const slugify=(s)=>s.toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu,'').trim().replace(/\s+/g,'-')||'section';
const tokenText=(tok)=>tok.children?.map(t=>t.content).join('')||tok.content;
const oldLink=md.renderer.rules.link_open ?? ((t,i,o,e,self)=>self.renderToken(t,i,o));
const oldImage=md.renderer.rules.image;
function href(href,source){
 if (!href||href[0]==='#'||/^(?:https?:|mailto:)/i.test(href)) return href;
 const [p,hash]=href.split('#');
 if (source.startsWith('@')) return href;
 const resolved=path.posix.normalize(path.posix.join(path.posix.dirname(source),p));
 const found=manifest.find(([, , ,s])=>s===resolved);
 if(found) return dest(found[1])+(hash?'#'+hash:'');
 if(resolved==='docs/kernel.svg')return base+'assets/kernel.svg';
 let kind='blob';
 try{if(execFileSync('git',['cat-file','-t',release+':'+resolved],{cwd:root,stdio:['ignore','pipe','ignore']}).toString().trim()==='tree')kind='tree';}catch{}
 return repo+'/'+kind+'/'+release+'/'+resolved+(hash?'#'+hash:'');
}
md.renderer.rules.link_open=(t,i,o,e,self)=>{t[i].attrSet('href',href(t[i].attrGet('href'),e.source));return oldLink(t,i,o,e,self)};
md.renderer.rules.image=(t,i,o,e,self)=>{t[i].attrSet('src',href(t[i].attrGet('src'),e.source));return oldImage(t,i,o,e,self)};
const nav='<a class="brand" href="'+base+'"><img src="'+base+'assets/kernel.svg" alt="" width="32" height="32"> Atelier <b>Kernel</b></a><div class="navlinks"><a href="'+dest('getting-started')+'">Docs</a><a href="'+repo+'/releases/tag/'+release+'">Release</a><a href="'+repo+'">GitHub ↗</a></div>';
function frame(title,body,desc='Unified runtime for independently developed software domains.'){
 return '<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="description" content="'+esc(desc)+'"><link rel="icon" href="'+base+'assets/kernel.svg" type="image/svg+xml"><title>'+esc(title)+'</title><link rel="stylesheet" href="'+base+'assets/theme.css"><script type="module" src="'+base+'assets/ui.mjs"></script><body><a class="skip" href="#main">Skip to content</a><header class="nav">'+nav+'</header>'+body+'<footer><span>CurioForges / Atelier Kernel</span><a href="'+repo+'/blob/'+release+'/LICENSE">MIT license</a><a href="'+repo+'/releases">Releases</a><a href="'+repo+'">Source ↗</a></footer></body></html>';
}
function read(source){
 return source.startsWith('@')?fs.readFileSync(path.join(root,'content',source.slice(1)),'utf8'):execFileSync('git',['show',release+':'+source],{cwd:root,encoding:'utf8',maxBuffer:8e6});
}
function save(name,value){const target=path.join(out,name);fs.mkdirSync(path.dirname(target),{recursive:true});fs.writeFileSync(target,value)}
const keywords={storage:'cursor pagination keyset query storage sort',lifecycle:'attach detach rolling update restart control plane',contract:'envelope receipt status message IPC file objects SDK',architecture:'runtime supervision IPC recovery durability ledger',observation:'logs observe subscriptions tracing progress'};
const search=[];
for(const [i,[group,slug,title,source]] of manifest.entries()){
 const markdown=read(source).replace(/^\uFEFF/,'');
 const env={source};const tokens=md.parse(markdown,env);const headings=[];const taken=new Set();
 for(let k=0;k<tokens.length;k++){
  if(tokens[k].type!=='heading_open')continue;
  const name=tokenText(tokens[k+1]),key=slugify(name);let id=key;
  for(let n=1;taken.has(id);n++)id=key+'-'+n;
  taken.add(id);tokens[k].attrSet('id',id);
  if(tokens[k].tag!=='h1')headings.push({name,id});
 }
 const groups=[...new Set(manifest.map(([g])=>g))].map(g=>'<h3>'+g+'</h3>'+manifest.filter(([x])=>x===g).map(([,s,t])=>'<a '+(s===slug?'aria-current="page" ':'')+'href="'+dest(s)+'">'+esc(t)+'</a>').join('')).join('');
 const step=(j,label)=>manifest[j]?'<a href="'+dest(manifest[j][1])+'"><small>'+label+'</small>'+esc(manifest[j][2])+'</a>':'<span></span>';
 const origin=source.startsWith('@')?'': '<div class="source"><a href="'+repo+'/blob/'+release+'/'+source+'">View versioned source ↗</a></div>';
 const body='<div class="docs-layout"><aside class="sidebar"><details open data-doc-nav><summary>Documentation</summary><label for="doc-search">Search documentation</label><input id="doc-search" type="search" autocomplete="off" placeholder="Search this version…" data-search="'+base+'search.json"><div id="search-results" aria-live="polite"></div><nav aria-label="Documentation">'+groups+'</nav></details></aside><main id="main" class="doc"><div class="eyebrow">'+release+' / '+group+'</div><article>'+md.renderer.render(tokens,md.options,env)+'</article>'+origin+'<div class="pager">'+step(i-1,'Previous')+step(i+1,'Next')+'</div></main><aside class="toc" aria-label="On this page"><h3>On this page</h3>'+headings.map(({name,id})=>'<a href="#'+encodeURIComponent(id)+'">'+esc(name)+'</a>').join('')+'</aside></div>';
 save('docs/'+slug+'/index.html',frame(title+' · Atelier Kernel',body));
 search.push({title,group,url:dest(slug),text:(keywords[slug]||'')+' '+tokens.filter(t=>t.type==='inline'||t.type==='fence').map(tokenText).join(' ').slice(0,90000),headings:headings.map(h=>h.name)});
}
const docs='<main id="main" class="section"><div class="eyebrow">Atelier Kernel '+release+'</div><h1>Developer documentation</h1><div class="cards">'+manifest.map(([g,s,t])=>'<a class="panel" href="'+dest(s)+'"><small>'+g+'</small><h2>'+esc(t)+'</h2></a>').join('')+'</div></main>';
const home=fs.readFileSync(path.join(root,'home.html'),'utf8').replaceAll('{{base}}',base).replaceAll('{{repo}}',repo).replaceAll(' hot-swapping ', ' updating ');
save('index.html',frame('Atelier Kernel · Modular Application Infrastructure',home));
save('docs/index.html',frame('Documentation · Atelier Kernel',docs));
save('search.json',JSON.stringify(search));save('.nojekyll','');
fs.cpSync(path.join(root,'assets'),path.join(out,'assets'),{recursive:true});
save('assets/kernel.svg',execFileSync('git',['show',release+':docs/kernel.svg'],{cwd:root}));
console.log('Built homepage and '+manifest.length+' docs pages under '+base);
