import {root,release,repo,md,tokenText,addHeadingIds,readPage} from './doc-source.mjs';
import fs from 'node:fs';
import path from 'node:path';
import {execFileSync} from 'node:child_process';

const out=path.join(root,'dist');
const base=process.env.SITE_BASE || '/Kernel/';
if (!/^\/(?:[A-Za-z0-9_-]+\/)*$/.test(base)) throw Error('SITE_BASE must be an absolute directory URL');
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
 ['Guides','transport','IPC transport','docs/capabilities/transport.md'],
 ['Guides','ports','Managed port bindings','docs/capabilities/port-bindings.md'],
 ['Guides','process-cleanup','Process-tree cleanup','docs/capabilities/process-reaping.md'],
 ['Guides','process-diagnostics','Process diagnostics','docs/capabilities/process-diagnostics.md'],
 ['Guides','backpressure','Outbox backpressure','docs/capabilities/outbox-overflow.md'],
 ['Guides','progress','Task progress','docs/capabilities/progress.md'],
 ['Guides','log-paging','Log queries and pagination','docs/capabilities/log-query-pagination.md'],
 ['Guides','domain-state','Domain state observation','docs/capabilities/domain-state-observation.md'],
 ['Reference','message-identity','Message identity','docs/MESSAGE_IDENTITY.md'],
 ['Versions','release-007','Release v0.0.7','docs/releases/RELEASE_0.0.7.md'],
];
const dest=(slug)=>base+'docs/'+slug+'/';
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
function frame(title,body,desc='Unified runtime for independently developed software domains.',extraHead=''){
 return '<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="description" content="'+esc(desc)+'"><link rel="icon" href="'+base+'assets/kernel.svg" type="image/svg+xml"><title>'+esc(title)+'</title><link rel="stylesheet" href="'+base+'assets/theme.css">'+extraHead+'<script type="module" src="'+base+'assets/ui.mjs"></script><body><a class="skip" href="#main">Skip to content</a><header class="nav">'+nav+'</header>'+body+'<footer><span>CurioForges / Atelier Kernel</span><a href="'+repo+'/blob/'+release+'/LICENSE">MIT license</a><a href="'+repo+'/releases">Releases</a><a href="'+repo+'">Source ↗</a></footer></body></html>';
}
function save(name,value){const target=path.join(out,name);fs.mkdirSync(path.dirname(target),{recursive:true});fs.writeFileSync(target,value)}
const keywords={storage:'cursor pagination keyset query storage sort',lifecycle:'attach detach rolling update restart control plane',contract:'envelope receipt status message IPC file objects SDK',architecture:'runtime supervision IPC recovery durability ledger',observation:'logs observe subscriptions tracing progress',transport:'ipc endpoints named pipes Unix sockets',ports:'tcp managed port socket bindings',progress:'progress event', 'log-paging':'logs cursor pagination', 'domain-state':'supervision observation lifecycle', 'message-identity':'idempotency message identity deduplication'};
const search=[];
for(const [i,[group,slug,title,source]] of manifest.entries()){
 const env={source};
 const tokens=md.parse(readPage(source),env);
 const headings=addHeadingIds(tokens).filter(h=>h.level!=='h1');
 const groups=[...new Set(manifest.map(([g])=>g))].map(g=>'<h3>'+g+'</h3>'+manifest.filter(([x])=>x===g).map(([,s,t])=>'<a '+(s===slug?'aria-current="page" ':'')+'href="'+dest(s)+'">'+esc(t)+'</a>').join('')).join('');
 const step=(j,label)=>manifest[j]?'<a href="'+dest(manifest[j][1])+'"><small>'+label+'</small>'+esc(manifest[j][2])+'</a>':'<span></span>';
 const origin=source.startsWith('@')?'': '<div class="source"><a href="'+repo+'/blob/'+release+'/'+source+'">View versioned source ↗</a></div>';
 const body='<div class="docs-layout"><aside class="sidebar"><details open data-doc-nav><summary>Documentation</summary><label for="doc-search">Search documentation</label><input id="doc-search" type="search" autocomplete="off" placeholder="Search this version…" data-search="'+base+'search.json"><div id="search-results" aria-live="polite"></div><nav aria-label="Documentation">'+groups+'</nav></details></aside><main id="main" class="doc"><div class="eyebrow">'+release+' / '+group+'</div><article>'+md.renderer.render(tokens,md.options,env)+'</article>'+origin+'<div class="pager">'+step(i-1,'Previous')+step(i+1,'Next')+'</div></main><aside class="toc" aria-label="On this page"><h3>On this page</h3>'+headings.map(({name,id})=>'<a href="#'+encodeURIComponent(id)+'">'+esc(name)+'</a>').join('')+'</aside></div>';
 save('docs/'+slug+'/index.html',frame(title+' · Atelier Kernel',body));
 search.push({title,group,url:dest(slug),text:(keywords[slug]||'')+' '+tokens.filter(t=>t.type==='inline'||t.type==='fence').map(tokenText).join(' ').slice(0,90000),headings:headings.map(h=>h.name)});
}
const docs='<main id="main" class="section"><div class="eyebrow">Atelier Kernel '+release+'</div><h1>Developer documentation</h1><div class="cards">'+manifest.map(([g,s,t])=>'<a class="panel" href="'+dest(s)+'"><small>'+g+'</small><h2>'+esc(t)+'</h2></a>').join('')+'</div></main>';
const home=fs.readFileSync(path.join(root,'home.html'),'utf8').replaceAll('{{base}}',base).replaceAll('{{repo}}',repo).replaceAll(' hot-swapping ', ' updating ');
save('index.html',frame('Atelier Kernel · Build business logic, not infrastructure',home,'A single-machine application kernel that helps developers and AI coding agents work within one domain and its public contracts.','<link rel="stylesheet" href="'+base+'assets/home.css">'));
save('docs/index.html',frame('Documentation · Atelier Kernel',docs));
save('search.json',JSON.stringify(search));save('.nojekyll','');
fs.cpSync(path.join(root,'assets'),path.join(out,'assets'),{recursive:true});
save('assets/kernel.svg',execFileSync('git',['show',release+':docs/kernel.svg'],{cwd:root}));
console.log('Built homepage and '+manifest.length+' docs pages under '+base);
