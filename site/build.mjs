import {root,repoRoot,current,editions,archives,repo,md,tokenText,addHeadingIds,readPage} from './doc-source.mjs';
import fs from 'node:fs';
import path from 'node:path';
import {execFileSync} from 'node:child_process';

const out=path.resolve(root,'dist');
// Clear only the known generated directory so a new release cannot publish an old page left by a local build.
if(path.relative(root,out)!=='dist')throw Error('Unexpected documentation output directory');
fs.rmSync(out,{recursive:true,force:true});
const base=process.env.SITE_BASE || '/Kernel/';
if (!/^\/(?:[A-Za-z0-9_-]+\/)*$/.test(base)) throw Error('SITE_BASE must be an absolute directory URL');
const esc=md.utils.escapeHtml;
const docsRoot=(edition)=>'docs/'+edition.id+'/';
const dest=(slug,edition=current)=>base+docsRoot(edition)+slug+'/';
const oldLink=md.renderer.rules.link_open ?? ((t,i,o,e,self)=>self.renderToken(t,i,o));
const oldImage=md.renderer.rules.image;
function href(href,edition,source){
 if (!href||href[0]==='#'||/^(?:https?:|mailto:)/i.test(href)) return href;
 const [p,hash]=href.split('#');
 const target=path.posix.normalize(path.posix.join(edition.sourceRoot,path.posix.dirname(source),p));
 const within=target.startsWith(edition.sourceRoot+'/')&&target.slice(edition.sourceRoot.length+1);
 const found=within&&edition.pages.find(([, , ,s])=>s===within);
 if(found) return dest(found[1],edition)+(hash?'#'+hash:'');
 if(target==='docs/kernel.svg')return base+'assets/kernel.svg';
 if(edition===current&&/^docs\/current\/figures\/[a-z0-9-]+\.svg$/.test(target))return base+'assets/figures/'+path.posix.basename(target);
 if(edition===current&&target==='docs/versions/README.md')return base+'docs/versions/';
 let kind='blob';
 if(edition===current){
   if(fs.statSync(path.join(repoRoot,target),{throwIfNoEntry:false})?.isDirectory())kind='tree';
 }else{
   try{kind=execFileSync('git',['cat-file','-t',edition.sourceRevision+':'+target],
       {cwd:repoRoot,encoding:'utf8',stdio:['ignore','pipe','ignore']}).trim()==='tree'?'tree':'blob';}
   catch{/* Preserve the historical repository reference instead of pointing to current. */}
 }
 return repo+'/'+kind+'/'+edition.sourceRevision+'/'+target+(hash?'#'+hash:'');
}
md.renderer.rules.link_open=(t,i,o,e,self)=>{t[i].attrSet('href',href(t[i].attrGet('href'),e.edition,e.source));return oldLink(t,i,o,e,self)};
md.renderer.rules.image=(t,i,o,e,self)=>{t[i].attrSet('src',href(t[i].attrGet('src'),e.edition,e.source));return oldImage(t,i,o,e,self)};
const nav='<a class="brand" href="'+base+'"><img src="'+base+'assets/kernel.svg" alt="" width="32" height="32"> Atelier <b>Kernel</b></a><div class="navlinks"><a href="'+dest('getting-started')+'">Current docs</a><a href="'+base+'docs/versions/">Versions</a><a href="'+repo+'/releases/latest">Latest download</a><a href="'+repo+'">GitHub ↗</a></div>';
function frame(title,body,desc='Unified runtime for independently developed software domains.',extraHead=''){
 return '<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="description" content="'+esc(desc)+'"><link rel="icon" href="'+base+'assets/kernel.svg" type="image/svg+xml"><title>'+esc(title)+'</title><link rel="stylesheet" href="'+base+'assets/theme.css">'+extraHead+'<script type="module" src="'+base+'assets/ui.mjs"></script><body><a class="skip" href="#main">Skip to content</a><header class="nav">'+nav+'</header>'+body+'<footer><span>CurioForges / Atelier Kernel</span><a href="'+repo+'/blob/'+current.sourceRevision+'/LICENSE">MIT license</a><a href="'+repo+'/releases">Releases</a><a href="'+repo+'">Source ↗</a></footer></body></html>';
}
function save(name,value){const target=path.join(out,name);fs.mkdirSync(path.dirname(target),{recursive:true});fs.writeFileSync(target,value)}
const keywords={storage:'cursor pagination keyset query storage sort',lifecycle:'attach detach rolling update restart control plane',contract:'envelope receipt status message IPC file objects SDK',architecture:'runtime supervision IPC recovery durability ledger',observation:'logs observe subscriptions tracing progress',transport:'ipc endpoints named pipes Unix sockets',ports:'tcp managed port socket bindings',progress:'progress event', 'log-paging':'logs cursor pagination', 'domain-state':'supervision observation lifecycle', 'message-identity':'idempotency message identity deduplication'};

const legacyAnchors=(slug)=>slug==='contract'
 ? '<span id="sdk-responsibility-boundary-python--node"></span><span id="api-semantics-and-naming-both-sdks"></span><span id="rust-sdk-candidate-c4-and-language-specific-api-boundary"></span>'
 : slug==='getting-started'
 ? '<span id="start-with-atelier-kernel-v007"></span><span id="windows-powershell"></span><span id="linux-and-macos"></span>'
 : slug==='boundaries'
 ? '<span id="rust-sdk-c4-语言适配候选"></span>' : '';

for(const edition of editions){
const manifest=edition.pages, search=[], searchPath=docsRoot(edition)+'search.json';
const banner=edition===current?'':('<p><strong>Frozen history.</strong> These pages reflect the tagged source, not current development. For current receipt semantics, see the <a href="'+dest('contract')+'#completed-and-producer-authority">current receipt contract</a>. Use the <a href="'+repo+'/releases/tag/'+edition.id+'">matching release assets and checksums</a>.</p>');
for(const [i,[group,slug,title,source]] of manifest.entries()){
 const env={source,edition};
 const tokens=md.parse(readPage(edition.dir+'/'+source),env);
 const headings=addHeadingIds(tokens).filter(h=>h.level!=='h1');
 const groups=[...new Set(manifest.map(([g])=>g))].map(g=>'<h3>'+g+'</h3>'+manifest.filter(([x])=>x===g).map(([,s,t])=>'<a '+(s===slug?'aria-current="page" ':'')+'href="'+dest(s,edition)+'">'+esc(t)+'</a>').join('')).join('');
 const step=(j,label)=>manifest[j]?'<a href="'+dest(manifest[j][1],edition)+'"><small>'+label+'</small>'+esc(manifest[j][2])+'</a>':'<span></span>';
 const origin='<div class="source"><a href="'+repo+'/blob/'+edition.sourceRevision+'/'+edition.sourceRoot+'/'+source+'">View source at this documentation revision ↗</a></div>';
 const body='<div class="docs-layout"><aside class="sidebar"><details open data-doc-nav><summary>Documentation</summary><label for="doc-search">Search documentation</label><input id="doc-search" type="search" autocomplete="off" placeholder="Search this version…" data-search="'+base+'search.json"><div id="search-results" aria-live="polite"></div><nav aria-label="Documentation">'+groups+'</nav></details></aside><main id="main" class="doc"><div class="eyebrow">'+esc(edition.label)+' / '+group+'</div><article>'+banner+legacyAnchors(slug)+md.renderer.render(tokens,md.options,env)+'</article>'+origin+'<div class="pager">'+step(i-1,'Previous')+step(i+1,'Next')+'</div></main><aside class="toc" aria-label="On this page"><h3>On this page</h3>'+headings.map(({name,id})=>'<a href="#'+encodeURIComponent(id)+'">'+esc(name)+'</a>').join('')+'</aside></div>';
 const rendered=frame(title+' · Atelier Kernel',body);
 save(docsRoot(edition)+slug+'/index.html',rendered);
 if(edition===current)save('docs/'+slug+'/index.html',rendered.replace('</title>','</title><link rel="canonical" href="'+dest(slug,edition)+'">'));
 search.push({title,group,url:dest(slug,edition),text:(keywords[slug]||'')+' '+tokens.filter(t=>t.type==='inline'||t.type==='fence').map(tokenText).join(' ').slice(0,90000),headings:headings.map(h=>h.name)});
}
const docs='<main id="main" class="section"><div class="eyebrow">Atelier Kernel '+esc(edition.label)+'</div><h1>Developer documentation</h1>'+banner+'<div class="cards">'+manifest.map(([g,s,t])=>'<a class="panel" href="'+dest(s,edition)+'"><small>'+g+'</small><h2>'+esc(t)+'</h2></a>').join('')+'</div></main>';
save(docsRoot(edition)+'index.html',frame('Documentation · Atelier Kernel',docs));
save(searchPath,JSON.stringify(search));
if(edition===current){
 save('docs/index.html',frame('Documentation · Atelier Kernel',docs).replace('</title>','</title><link rel="canonical" href="'+base+docsRoot(current)+'">'));
 save('search.json',JSON.stringify(search));
}
}
// Preserve the old release landing route without mixing historical and current content.
const versions='<main id="main" class="section"><h1>Documentation versions</h1><p><a href="'+base+docsRoot(current)+'">Current development</a></p><ul>'+archives.map(e=>'<li><a href="'+base+docsRoot(e)+'">'+esc(e.id)+'</a> (<a href="'+repo+'/releases/tag/'+e.id+'">release</a>)</li>').join('')+'</ul><p>Older versions: <a href="'+repo+'/releases">GitHub Releases</a>.</p></main>';
save('docs/versions/index.html',frame('Documentation versions · Atelier Kernel',versions));
for(const edition of archives) if(!edition.pages.some(([,slug])=>slug==='release'))
 save(docsRoot(edition)+'release/index.html',frame('Release · Atelier Kernel','<main id="main" class="section"><h1>'+edition.id+' release</h1><p><a href="'+repo+'/releases/tag/'+edition.id+'">Release assets and checksums</a></p><p><a href="'+base+docsRoot(edition)+'">Frozen documentation</a></p></main>'));
const home=fs.readFileSync(path.join(root,'home.html'),'utf8').replaceAll('{{base}}docs/',base+docsRoot(current)).replaceAll('{{base}}',base).replaceAll('{{repo}}',repo).replaceAll('{{release}}','CURRENT DEVELOPMENT').replaceAll(' hot-swapping ', ' updating ');
save('index.html',frame('Atelier Kernel · Build business logic, not infrastructure',home,'A single-machine application kernel that helps developers and AI coding agents work within one domain and its public contracts.','<link rel="stylesheet" href="'+base+'assets/home.css">'));
save('docs/release-007/index.html',frame('Historical release · Atelier Kernel','<main id="main" class="section"><h1 id="atelier-kernel-007-正式发布">Historical release</h1><span id="doc-search"></span><span id="search-results"></span><p><a href="'+repo+'/releases/tag/v0.0.7">GitHub release v0.0.7</a></p><p><a href="'+dest('release')+'">Current documentation: '+current.label+'</a></p></main>'));
save('.nojekyll','');
fs.cpSync(path.join(root,'assets'),path.join(out,'assets'),{recursive:true});
save('assets/kernel.svg',fs.readFileSync(path.join(repoRoot,'docs','kernel.svg')));
for(const name of fs.readdirSync(path.join(repoRoot,'docs','current','figures')).filter(name=>/^[a-z0-9-]+\.svg$/.test(name)))
 save('assets/figures/'+name,fs.readFileSync(path.join(repoRoot,'docs','current','figures',name)));
console.log('Built homepage and '+editions.reduce((n,e)=>n+e.pages.length,0)+' docs pages under '+base);
