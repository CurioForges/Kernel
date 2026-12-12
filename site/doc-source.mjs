import fs from 'node:fs';
import path from 'node:path';
import {execFileSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import MarkdownIt from 'markdown-it';
import GithubSlugger from 'github-slugger';

export const root=fileURLToPath(new URL('.',import.meta.url));
export const release='v0.0.7';
export const repo='https://github.com/CurioForges/Kernel';
export const md=MarkdownIt({html:false});
export const readTagged=(source)=>execFileSync('git',['show',release+':'+source],{cwd:root,encoding:'utf8',maxBuffer:8e6}).replace(/\r\n/g,'\n');
export const tokenText=(tok)=>tok.children?.map(t=>t.type==='html_inline'?'':t.content).join('')||tok.content;

const upstream='https://github.com/CurioForges/Kernel/releases/tag/';
const sdkCorrections=(artifact,extra=[])=>[
 [upstream+'v0.0.6',upstream+'v0.0.7'],
 [artifact.replace('0.0.7','0.0.6'),artifact],
 ...extra
];
// Only listed strings in the listed v0.0.7 files are amended. Both the tagged
// originals and the public release are linked from each rendered erratum.
export const errata={
 'docs/VARIANT_GUIDE.md':{note:'The release workflow was renamed; the link below points to the workflow included in v0.0.7.',edits:[
  ['.github/workflows/build-and-release.yml','.github/workflows/build-kernel.yml'],
 ]},
 'docs/sdk/python.md':{note:'Use the wheel from the formal v0.0.7 release; the tagged guide still named v0.0.6.',edits:sdkCorrections('atelier_sdk-0.0.7-py3-none-any.whl')},
 'docs/sdk/nodejs.md':{note:'Use the tgz from the formal v0.0.7 release; the tagged guide still named v0.0.6.',edits:sdkCorrections('atelier-sdk-0.0.7.tgz')},
 'docs/sdk/rust.md':{note:'Use the crate from the formal v0.0.7 release; the tagged guide still named v0.0.6.',edits:sdkCorrections('atelier-sdk-0.0.7.crate',[
  ['[v0.0.6','[v0.0.7'],
  ['path = "atelier-sdk-0.0.6"','path = "atelier-sdk-0.0.7"'],
 ])},
 'docs/releases/RELEASE_0.0.7.md':{note:'v0.0.7 is a formal release, not a prerelease. The source was written at the release-candidate stage; deployment guidance below is retained.',edits:[
  ['# Atelier Kernel 0.0.7 发布候选','# Atelier Kernel 0.0.7 正式发布'],
  ['发布候选的内核和三套 SDK 版本均为 0.0.7。正式发布沿用仓库已有的内核压缩包、Python wheel、Node.js tgz、Rust crate 和 SHA-256 校验清单流程。','正式发布的内核和三套 SDK 版本均为 0.0.7。发行页提供内核压缩包、Python wheel、Node.js tgz、Rust crate 和 SHA-256 校验文件。'],
 ]},
 'docs/capabilities/storage-query-pagination.md':{note:'This feature shipped in v0.0.7. The tagged source uses release-candidate language because it predates publication.',edits:[
  ['（发布候选版本 0.0.7）','（正式发布版本 0.0.7）'],
 ]},
};
export function readPage(source){
 if(source.startsWith('@'))return fs.readFileSync(path.join(root,'content',source.slice(1)),'utf8').replace(/^\uFEFF/,'');
 let content=readTagged(source);
 const amendment=errata[source];
 if(!amendment)return content;
 for(const [before,after] of amendment.edits){
  if(!content.includes(before))throw Error('Stale erratum: '+source+' — '+before);
  content=content.replaceAll(before,after);
 }
 return content.replace(/^([^\n]+)\n/,'$1\n\n> **v0.0.7 documentation erratum.** '+amendment.note+' [Release and checksums]('+upstream+release+').\n');
}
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
