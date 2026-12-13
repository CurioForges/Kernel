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
export const {version:release}=readJSON('docs/versions/current.json');
if(!/^v\d+\.\d+\.\d+$/.test(release))throw Error('Invalid documentation release');
export const revision=execFileSync('git',['rev-parse','HEAD'],{cwd:repoRoot,encoding:'utf8'}).trim();
export const manifest=readJSON('docs/versions/'+release+'/pages.json');
const groups=new Set(['Start','Guides','Reference','Internals','Examples','Version']);
const slugs=new Set(),sources=new Set();
for(const [group,slug,title,source] of manifest){
 if(!groups.has(group)||!/^\w[\w-]*$/.test(slug)||!title||!source.startsWith('docs/versions/'+release+'/')||path.posix.normalize(source)!==source||slugs.has(slug)||sources.has(source))
   throw Error('Invalid or duplicate documentation entry: '+slug);
 slugs.add(slug);sources.add(source);
}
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
