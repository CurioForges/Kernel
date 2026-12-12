import {createServer} from 'node:http';
import {createReadStream,statSync} from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
const root=fileURLToPath(new URL('dist/',import.meta.url));
const base=process.env.SITE_BASE||'/Kernel/';
const mime={'.html':'text/html; charset=utf-8','.svg':'image/svg+xml','.css':'text/css; charset=utf-8','.mjs':'text/javascript; charset=utf-8','.json':'application/json'};
const server=createServer((req,res)=>{
 try{
  const url=new URL(req.url,'http://127.0.0.1');
  if(url.pathname==='/'&&base!=='/'){res.writeHead(302,{Location:base});res.end();return;}
  if(!url.pathname.startsWith(base))throw Error('outside base');
  let file=path.resolve(root,decodeURIComponent(url.pathname.slice(base.length)));
  if(!file.startsWith(path.resolve(root)+path.sep)&&file!==path.resolve(root))throw Error('outside root');
  if(statSync(file).isDirectory()){
   if(!url.pathname.endsWith('/')){res.writeHead(308,{Location:url.pathname+'/'+url.search});res.end();return;}
   file=path.join(file,'index.html');
  }
  if(!statSync(file).isFile())throw Error('not a file');
  res.setHeader('Content-Type',mime[path.extname(file)]||'application/octet-stream');
  createReadStream(file).pipe(res);
 }catch{res.writeHead(404);res.end('Not found');}
});
server.listen(Number(process.env.PORT||4173),'127.0.0.1',()=>console.log('http://127.0.0.1:'+server.address().port+base));
