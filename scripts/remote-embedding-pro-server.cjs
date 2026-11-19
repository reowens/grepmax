#!/usr/bin/env node
// Bounded, private two-request experiment. Launch only under the Mac host supervisor.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
const { createHash, randomUUID, timingSafeEqual } = require('node:crypto');
const { createRequire } = require('node:module');
const { spawn } = require('node:child_process');
const { setTimeout: delay } = require('node:timers/promises');

const sha = value => createHash('sha256').update(value).digest('hex');
const json = file => JSON.parse(fs.readFileSync(file, 'utf8'));
async function fileDigest(file) {
  const hash = createHash('sha256');
  for await (const bytes of fs.createReadStream(file)) hash.update(bytes);
  return hash.digest('hex');
}

function mlxRequest(socketPath, endpoint, payload) {
  return new Promise((resolve, reject) => {
    const req = http.request({socketPath, path:endpoint, method:payload ? 'POST' : 'GET',
      headers:{'Content-Type':'application/json'}, agent:false}, res => {
      const chunks = [];
      let size = 0;
      res.on('data', chunk => {
        size += chunk.length;
        if (size > 1024 * 1024) req.destroy(new Error('Oversized MLX reply'));
        else chunks.push(chunk);
      });
      res.on('error', reject);
      res.on('end', () => {
        try {
          if (res.statusCode !== 200) throw Error('MLX HTTP ' + res.statusCode);
          resolve(JSON.parse(Buffer.concat(chunks).toString('utf8')));
        } catch (err) { reject(err); }
      });
    });
    const timer = setTimeout(() => req.destroy(new Error('MLX response deadline')), 30000);
    req.on('close', () => clearTimeout(timer)); req.on('error', reject);
    req.end(payload && JSON.stringify(payload));
  });
}

async function main() {
  const config = json(process.argv[2]);
  const {backend, port, runtimeRoot, modelRoot, tokenFile} = config;
  if (process.platform !== 'darwin' || process.arch !== 'arm64' || !['onnx','mlx'].includes(backend) ||
      !Number.isInteger(port) || port < 1024 || port > 65535 || !path.isAbsolute(runtimeRoot) || !path.isAbsolute(modelRoot))
    throw Error('Expected an admitted native arm64 Mac runtime and explicit local cache');
  const tokenStat = fs.lstatSync(tokenFile);
  if (!tokenStat.isFile() || tokenStat.mode & 0o077 || tokenStat.size > 128) throw Error('Private token file required');
  const token = fs.readFileSync(tokenFile, 'utf8').trim();
  if (!/^[0-9a-f]{64}$/.test(token)) throw Error('Expected 32-byte operation token');
  const authorization = Buffer.from('Bearer ' + token);
  const layout = config.runtimeLayout || 'dist';
  if (!['dist','src'].includes(layout)) throw Error('Unsupported runtime layout');
  const load = createRequire(path.join(runtimeRoot,'package.json'));
  const ext = layout === 'dist' ? '.js' : '.ts';
  const moduleName = name => './' + layout + '/' + name + ext;
  const source = name => load(moduleName(name));
  const spec = json(config.assetsFile).spec;
  const gen = source('lib/index/embedding-generation').resolveEmbeddingGeneration({modelTier:'small'});
  if (spec.generationFingerprint !== gen.fingerprint || spec.generation?.fingerprint !== gen.fingerprint)
    throw Error('The staged generation differs from the runtime');
  const expectedFiles = [
    ...['config.json','tokenizer.json','tokenizer_config.json','onnx/model_quantized.onnx','onnx/model_quantized.onnx_data'].map(f => gen.onnxModel + '/' + f),
    ...['config.json','tokenizer.json','tokenizer_config.json','skiplist.json','onnx/model_int8.onnx'].map(f => gen.colbertModel + '/' + f),
  ].sort();
  if (JSON.stringify(spec.models.map(f => f.path).sort()) !== JSON.stringify(expectedFiles))
    throw Error('Staged inventory differs from the selected Granite/ColBERT pair');
  // Load from a fresh directory containing exactly the audited files. Tokenizers
  // may otherwise discover optional, unlisted special-token/normalization files.
  const scratch = fs.mkdtempSync('/tmp/gmax-pro-');
  const privateModels = path.join(scratch,'models');
  let child, childExit, granite, colbert, server, active, closing = false, metal;
  let completed = 0, admitted = 0, mlxInfo;
  const socketPath = path.join(scratch,'mlx.sock');
  const instanceId = randomUUID();
  let stopping;
  function stop() {
    if (!stopping) {
      closing = true;
      stopping = (async () => {
        if (server?.listening) {
          await new Promise(resolve => { server.close(resolve); server.closeIdleConnections(); });
        }
        try {
          if (active) await active.catch(() => {});
          await Promise.all([granite?.dispose(), colbert?.dispose()]);
        } finally {
          if (child) {child.kill('SIGTERM'); await childExit;}
          fs.rmSync(scratch,{recursive:true,force:true});
        }
      })();
    }
    return stopping;
  }
  const onStop = () => {
    closing = true;
    if (server?.listening) {
      void stop().catch(e=>{console.error(e.message); process.exitCode=1;});
    } else if (child) {
      child.kill('SIGTERM');
    }
  };
  process.once('SIGTERM',onStop);process.once('SIGINT',onStop);
  // The external supervisor enforces the enclosing window including startup.
  const deadline = setTimeout(onStop, 180000);
  try {
    for (const f of spec.models) {
      if (closing) throw Error('Server stopped during asset preparation');
      const file=path.join(modelRoot,f.path), to=path.join(privateModels,f.path);
      if (!Number.isSafeInteger(f.bytes) || f.bytes < 1 || f.bytes > 128*1024**2 || fs.statSync(file).size !== f.bytes)
        throw Error('Unexpected model size: '+f.path);
      fs.mkdirSync(path.dirname(to),{recursive:true,mode:0o700});
      // On APFS FICLONE uses copy-on-write. A private copy avoids modifying shared cache files.
      fs.copyFileSync(file,to,fs.constants.COPYFILE_FICLONE);
      if (await fileDigest(to) !== f.sha256) throw Error('Model bytes differ: '+f.path);
      fs.chmodSync(to,0o400);
    }
    process.env.HF_HUB_OFFLINE='1'; process.env.TRANSFORMERS_OFFLINE='1'; process.env.GMAX_ONNX_THREADS='1';
    const {env} = load('@huggingface/transformers');
    env.allowRemoteModels=false; env.allowLocalModels=true; env.useFSCache=false; env.localModelPath=privateModels;
    const {validatePreparedEmbeddingIdentity,validateRemoteEmbeddingRequest,REMOTE_EMBEDDING_LIMITS} = source('lib/workers/remote-embedding/protocol');
    const {executeRemoteEmbeddingBatch} = source('lib/workers/remote-embedding-executor');
    const {validateMlxEmbeddingResponse} = source('lib/workers/embeddings/mlx-client');
    const runtimeFiles = [
      __filename,
      ...['config','lib/index/embedding-generation','lib/workers/remote-embedding-executor','lib/workers/remote-embedding/protocol',
          'lib/workers/embeddings/mlx-client','lib/workers/embeddings/granite','lib/workers/embeddings/colbert',
          'lib/workers/colbert-tokenizer','lib/workers/embeddings/onnx-options'].map(n => load.resolve(moduleName(n))),
      load.resolve('onnxruntime-node'), load.resolve('@huggingface/transformers'),
    ];
    const ortRoot = path.resolve(path.dirname(load.resolve('onnxruntime-node')), '..');
    const native = path.join(ortRoot, 'bin','napi-v6','darwin','arm64');
    for (const file of fs.readdirSync(native).sort()) {
      if (file.endsWith('.node') || file.endsWith('.dylib')) runtimeFiles.push(path.join(native,file));
    }
    if (backend==='mlx') {
      const helper = path.join(__dirname,'remote-embedding-pro-mlx.py');
      runtimeFiles.push(helper,path.join(config.mlxServerRoot,'server.py'));
      child = spawn(config.mlxPython,['-u',helper,config.mlxServerRoot,config.mlxSnapshot,config.mlxRevision,socketPath,config.mlxSnapshotDigest || ''],
        {stdio:['ignore','inherit','inherit'],env:{...process.env, PYTHONNOUSERSITE:'1', PYTHONDONTWRITEBYTECODE:'1'}});
      let exited = false;
      childExit = new Promise(resolve => child.once('close',()=>{exited=true; resolve();}));
      let launchError; child.on('error',err=>{launchError=err;});
      while (!fs.existsSync(socketPath)) {
        if (launchError || exited || closing) throw Error('MLX endpoint did not reach readiness');
        await delay(100);
      }
      mlxInfo = await mlxRequest(socketPath,'/comparison');
      if (mlxInfo.pid !== child.pid || mlxInfo.model !== gen.mlxModel || mlxInfo.device !== 'gpu' || mlxInfo.revision !== config.mlxRevision ||
          !/^[a-f0-9]{64}$/.test(mlxInfo.snapshotDigest) || (config.mlxSnapshotDigest && mlxInfo.snapshotDigest!==config.mlxSnapshotDigest))
        throw Error('MLX owned model/device mismatch');
      metal = mlxInfo.metal;
    } else {
      if (closing) throw Error('Server window ended before Granite load');
      granite = new (source('lib/workers/embeddings/granite').GraniteModel)(gen.vectorDim,gen.onnxModel,privateModels);
      await granite.load();
    }
    if (closing) throw Error('Server window ended before ColBERT load');
    colbert = new (source('lib/workers/embeddings/colbert').ColbertModel)(gen.colbertModel,privateModels);
    await colbert.load();
    const hashes = [];
    for (const file of runtimeFiles) hashes.push([path.basename(file),await fileDigest(file)]);
    const runtimeDigest=sha(JSON.stringify([process.version,process.platform,process.arch,backend,hashes]));
    const artifactDigest=sha(JSON.stringify([backend,spec.generationFingerprint,spec.models,mlxInfo?.snapshotDigest || null]));
    const identity=validatePreparedEmbeddingIdentity({generation:gen,artifactDigest,runtimeDigest,colbertDim:48});
    const dense = granite || {runBatch:async texts => {
      const reply = await mlxRequest(socketPath,'/embed',{texts,expected_model:gen.mlxModel});
      if (!validateMlxEmbeddingResponse(reply,texts.length,gen.mlxModel,gen.vectorDim)) throw Error('Invalid MLX dense output');
      const info = await mlxRequest(socketPath,'/comparison');
      if (info.pid !== child.pid || info.snapshotDigest !== mlxInfo.snapshotDigest) throw Error('MLX session identity changed');
      metal = info.metal;
      return reply.vectors.map(v=>Float32Array.from(v));
    }};
    // Sessions and private model files belong to this server. A request leases
    // them for one call. The server disposes the sessions after the second call.
    const runtime = {identity, verifyArtifacts:async()=>{}, createModels:async()=>({granite:dense,colbert,dispose:async()=>{}})};
    if (closing) throw Error('Server window expired during preparation');
    server = http.createServer(async (req,res) => {
      const supplied=Buffer.from(req.headers.authorization || '');
      if (supplied.length!==authorization.length || !timingSafeEqual(supplied,authorization)) {res.writeHead(403).end();return;}
      const reply = (code,value,headers={}) => {res.writeHead(code,{'Content-Type':'application/json','Cache-Control':'no-store',...headers});res.end(JSON.stringify(value));};
      if (req.method==='GET' && req.url==='/health') {
        reply(200,{status:'ok',backend,identity,pid:process.pid,instanceId,completedRequests:completed,platform:process.platform,arch:process.arch,
          denseDevice:backend==='mlx'?'gpu':'cpu',colbertDevice:'cpu',...(mlxInfo?{mlx:mlxInfo,metal}: {})});
        return;
      }
      if (req.method==='POST' && req.url==='/finish') {
        if (active || completed!==2 || closing) {res.writeHead(409).end(); return;}
        closing=true;
        res.writeHead(204,{'Connection':'close'}).end(onStop);
        return;
      }
      if (req.method!=='POST' || req.url!=='/embed') {res.writeHead(404).end();return;}
      if (closing || active || admitted>=2) {res.writeHead(409).end();return;}
      const run = async () => {
        const parts=[]; let received=0;
        for await (const part of req) {
          received+=part.length;
          if (received>REMOTE_EMBEDDING_LIMITS.requestBytes) throw Error('Oversized request');
          parts.push(part);
        }
        const request=validateRemoteEmbeddingRequest(JSON.parse(Buffer.concat(parts).toString()));
        if (JSON.stringify(request.identity)!==JSON.stringify(identity)) throw Error('Requested runtime identity differs');
        admitted++;
        const started=performance.now();
        const result=await executeRemoteEmbeddingBatch(request,runtime);
        completed++;
        reply(200,result,{'X-Gmax-Instance':instanceId,'X-Gmax-Completed':String(completed),
          'X-Gmax-Server-Ms':String(performance.now()-started),...(metal?{'X-Gmax-Metal':JSON.stringify(metal)}:{})});
      };
      active=run();
      try {await active;} catch (err) {console.error(err.message); reply(400,{error:err.message});}
      finally {
        active=undefined;
      }
    });
    server.requestTimeout=180000; server.headersTimeout=5000; server.keepAliveTimeout=1000;
    await new Promise((resolve,reject)=>{
      server.once('error',reject);
      server.listen(port,'127.0.0.1',resolve);
    });
    console.log(JSON.stringify({event:'ready',port,backend,instanceId,identity,pid:process.pid,mlx:mlxInfo}));
    await new Promise(resolve=>{
      server.once('close',resolve);
      if (closing) onStop();
    });
  } finally {
    clearTimeout(deadline);
    process.removeListener('SIGTERM',onStop);process.removeListener('SIGINT',onStop);
    await stop();
  }
}
main().catch(err=>{console.error(err.message);process.exitCode=1;});
