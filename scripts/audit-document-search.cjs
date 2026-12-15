// Packaged contract fixture: the installed launcher and its platform binary,
// synthetic IPC, no real home/model/service.
const fs=require('node:fs'),path=require('node:path'),os=require('node:os'),net=require('node:net'),cp=require('node:child_process'),assert=require('node:assert/strict'),readline=require('node:readline');
const packageRoot=path.resolve(process.argv[2]??path.join(__dirname,'..'));
for(const file of ['DOCUMENT-SEARCH.md','dist/launcher.js'])assert.ok(fs.existsSync(path.join(packageRoot,file)),`Package missing ${file}`);
const entry=path.join(packageRoot,'dist/launcher.js');
const dir=fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(),'gmax-doc-consumer-'))),home=path.join(dir,'home'),root=path.join(dir,'repo');fs.mkdirSync(home);fs.mkdirSync(root);
const file=path.join(root,'plan.md'),hash='a'.repeat(64),store=path.join(home,'lancedb'),socket=path.join(home,'daemon.sock');fs.writeFileSync(file,'# Fixture\n');fs.writeFileSync(path.join(home,'projects.json'),JSON.stringify([{root,status:'indexed'}]));
let child;const requests=[];
const server=net.createServer(conn=>{let buffer='';conn.on('data',chunk=>{buffer+=chunk;const nl=buffer.indexOf('\n');if(nl<0)return;const cmd=JSON.parse(buffer.slice(0,nl));requests.push(cmd);const base={ok:true,root,store,generation:1};let result;if(cmd.cmd==='ping')result={ok:true,ready:true,resourceGeneration:1,capabilities:{existingIndexOnlySearch:1}};else if(cmd.cmd==='documents.status')result={...base,embeddingReady:true,queryState:"ready",indexState:{indexing:false},covered:[{path:file,hash,hashAlgorithm:'sha256-bytes'}]};else if(cmd.cmd==='documents.search')result={...base,matches:[{path:file,startLine:1,endLine:1,score:0.8,hash,hashAlgorithm:'sha256-bytes',text:'CACHED_SOURCE_CANARY'}]};else result={ok:false};conn.end(JSON.stringify(result)+'\n');});});
(async()=>{
 await new Promise((resolve,reject)=>{server.once('error',reject);server.listen(socket,resolve);});
 child=cp.spawn(process.execPath,[entry,'mcp','--existing-index-only'],{cwd:root,env:{...process.env,HOME:dir,GMAX_HOME:home,GMAX_SECONDARY_STORE:'0'},stdio:['pipe','pipe','pipe']});
 let id=1;const pending=new Map();child.stderr.resume();child.on('error',error=>{for(const p of pending.values())p.reject(error);});child.on('exit',()=>{for(const p of pending.values())p.reject(Error('Bridge exited'));});
 readline.createInterface({input:child.stdout}).on('line',line=>{const message=JSON.parse(line),p=pending.get(message.id);if(p){pending.delete(message.id);message.error?p.reject(Error('MCP error')):p.resolve(message.result);}});
 const call=(method,params)=>new Promise((resolve,reject)=>{const key=id++,timer=setTimeout(()=>reject(Error('Fixture deadline')),10000);pending.set(key,{resolve:v=>{clearTimeout(timer);resolve(v);},reject:e=>{clearTimeout(timer);reject(e);}});child.stdin.write(JSON.stringify({jsonrpc:'2.0',id:key,method,params})+'\n');});
 const hello=await call('initialize',{protocolVersion:'2025-06-18',capabilities:{},clientInfo:{name:'package-fixture',version:'1'}});assert.equal(hello.serverInfo.name,'gmax-document-search');assert.equal(hello.protocolVersion,'2025-06-18');
 child.stdin.write(JSON.stringify({jsonrpc:'2.0',method:'notifications/initialized'})+'\n');
 const catalog=await call('tools/list',{});assert.deepEqual(catalog.tools.map(t=>t.name).sort(),['document_search_status','semantic_search']);
 const status=(await call('tools/call',{name:'document_search_status',arguments:{paths:[file]}})).structuredContent;assert.equal(status.state,'ready');assert.equal(status.embeddingReady,true);assert.equal(status.queryState,'ready');assert.equal(status.coverage.partial,false);assert.equal(status.capabilities.runtimeStartup,false);
 const result=(await call('tools/call',{name:'semantic_search',arguments:{query:'PRIVATE_QUERY_CANARY',prefixes:[root]}})).structuredContent;assert.equal(result.state,'ready');assert.deepEqual(result.matches,[{path:file,startLine:1,endLine:1,score:0.8,hash,hashAlgorithm:'sha256-bytes'}]);assert.ok(!JSON.stringify(result).includes('CACHED_SOURCE_CANARY'));
 assert.ok(requests.every(cmd=>['ping','documents.status','documents.search'].includes(cmd.cmd)));assert.deepEqual(fs.readdirSync(home).sort(),['daemon.sock','projects.json']);
 console.log('Packaged existing-index-only document contract/import boundary: pass');
})().catch(error=>{console.error(error.message);process.exitCode=1;}).finally(async()=>{if(child&&child.exitCode===null){const exited=new Promise(resolve=>child.once('exit',resolve));child.kill();await exited;}await new Promise(resolve=>server.close(resolve));fs.rmSync(dir,{recursive:true,force:true});});
