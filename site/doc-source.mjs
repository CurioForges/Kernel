import fs from 'node:fs';
import path from 'node:path';
import {execFileSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import MarkdownIt from 'markdown-it';
import GithubSlugger from 'github-slugger';

export const root=fileURLToPath(new URL('.',import.meta.url));
export const repoRoot=fileURLToPath(new URL('..',import.meta.url));
export const repo='https://github.com/CurioForges/Kernel';
export const md=MarkdownIt({html:false});
const readJSON=(file)=>JSON.parse(fs.readFileSync(path.join(repoRoot,file),'utf8'));
const archiveRoot='docs/versions';
const versionPattern=/^v(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/;
export const revision=execFileSync('git',['rev-parse','HEAD'],{cwd:repoRoot,encoding:'utf8'}).trim();
const groups=new Set(['Start','Guides','Reference','Internals','Examples','Version']);

function edition(id,dir,sourceRoot,sourceRevision,label) {
 const slugs=new Set(),sources=new Set();
 const pages=readJSON((id==='current'?dir:path.posix.dirname(dir))+'/pages.json').map(([group,slug,title,source])=>{
   if(!groups.has(group)||!/^[a-z0-9][a-z0-9-]*$/.test(slug)||!title||
      !/^(?:[\w.-]+\/)*[\w.-]+\.md$/.test(source)||source.split('/').some(x=>x==='..'||x==='.')||
      slugs.has(slug)||sources.has(source))
     throw Error('Invalid or duplicate documentation entry: '+id+'/'+slug);
   slugs.add(slug);sources.add(source);
   return [group,slug,title,source];
 });
 return {id,dir,sourceRoot,sourceRevision,label,pages};
}
export const current=edition('current','docs/current','docs/current',revision,'Current development');
export const archives=fs.readdirSync(path.join(repoRoot,archiveRoot),{withFileTypes:true})
 .filter(e=>e.isDirectory()&&versionPattern.test(e.name))
 .sort((a,b)=>b.name.localeCompare(a.name,'en',{numeric:true}))
 .flatMap(({name})=>{
   // A prepared version commit can exist before the formal tag is available.
   let tagged;
   try{tagged=execFileSync('git',['rev-parse','--verify','refs/tags/'+name+'^{commit}'],
     {cwd:repoRoot,encoding:'utf8',stdio:['ignore','pipe','ignore']}).trim();}
   catch{return [];}
   const dir=archiveRoot+'/'+name;
   const meta=readJSON(dir+'/snapshot.json');
   if(!['docs','docs/current'].includes(meta.source_root)|| (meta.source_commit&&meta.source_commit!==tagged))
     throw Error('Documentation snapshot does not match tag: '+name);
   return [edition(name,dir+'/source',meta.source_root,tagged,'Frozen '+name)];
 });
export const editions=[current,...archives];
export const readPage=(source)=>fs.readFileSync(path.join(repoRoot,source),'utf8').replace(/^\uFEFF/,'').replace(/\r\n/g,'\n');
export const tokenText=(tok)=>tok.children?.map(t=>t.type==='html_inline'?'':t.content).join('')||tok.content;

export function addHeadingIds(tokens){
 const ids=new GithubSlugger(),headings=[];
 for(let i=0;i<tokens.length;i++){
  if(tokens[i].type!=='heading_open')continue;
  const name=tokenText(tokens[i+1]),id=ids.slug(name);
  tokens[i].attrSet('id',id);
  headings.push({name,id,level:tokens[i].tag});
 }
 return headings;
}
