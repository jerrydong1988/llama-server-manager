// Opt-in Windows hardware acceptance. Never operates on the user's manager data directory.
// node scripts/test-qwenox-real.cjs --root NEW_DIR --bin ABS --installation ABS --cases 2,6,0,1,3,4,5
const assert=require('node:assert/strict')
const fs=require('node:fs')
const path=require('node:path')
const net=require('node:net')
const crypto=require('node:crypto')
const {managementClient,sleep}=require('./lib/management-client.cjs')
const args=Object.fromEntries(Array.from({length:(process.argv.length-2)/2},(_,i)=>[process.argv[2+2*i].slice(2),process.argv[3+2*i]]))
for(const arg of ['bin','root','installation']) assert(path.isAbsolute(args[arg]))
assert(!fs.existsSync(args.root))
fs.mkdirSync(args.root,{recursive:true})
const client=managementClient({cli:path.join(args.bin,'lsm.exe'),app:path.join(args.bin,'llama-server-manager.exe'),data:path.join(args.root,'data'),timeout:500000})
const out={checks:[],passed:false}
const key=()=>crypto.randomBytes(20).toString('hex')
const secret=key(),routeKey=key(),quotaKey=key()
let started=false,id='',mcp
const file=path.join(args.root,'results.json')
function record(name,value){out.checks.push({name,value});fs.writeFileSync(file,JSON.stringify(out,null,2));console.log(name,JSON.stringify(value))}
async function port(){
 const s=net.createServer()
 await new Promise(resolve=>s.listen(0,'127.0.0.1',resolve))
 const p=s.address().port
 await new Promise(resolve=>s.close(resolve))
 return p
}
async function free(p){
 const s=net.createServer()
 return new Promise(resolve=>s.once('error',()=>resolve(false)).listen(p,'127.0.0.1',()=>s.close(()=>resolve(true))))
}
const request=(p,url,auth,body)=>fetch('http://127.0.0.1:'+p+url,{method:body?'POST':'GET',body:body?JSON.stringify(body):undefined,headers:{'Content-Type':'application/json',...(url.startsWith('/v1/messages')?{'anthropic-version':'2023-06-01'}:{}),...(auth?{Authorization:'Bearer '+auth}:{})},signal:AbortSignal.timeout(150000)})
async function mutate(op,params){
 const r=await client.call(op,params,{mutate:true,allowFailure:true})
 if(!r.ok)throw new Error(op+' '+JSON.stringify(r.error??r.data?.error??r.data?.status).replaceAll(secret,'***').replaceAll(routeKey,'***').replaceAll(quotaKey,'***').slice(0,600))
 return r.data.result
}
async function check(){
 await client.call('service.start');started=true
 const status=()=>client.call('service.status')
 await mutate('paths.authorize',{purpose:'engine',path:args.installation})
 await mutate('directories.add',{purpose:'engine',path:args.installation,revision:(await status()).revision})
 await mutate('engines.refresh')
 const inventory=(await client.call('engines.list')).engines.filter(x=>x.kind==='qwenox')
 record('detected',inventory.map(x=>x.exe));assert.equal(inventory.length,1)
 const engine=inventory[0]
 await mutate('engines.probe',{id:engine.id})
 const probe=(await client.call('engines.list')).engines.find(x=>x.id===engine.id)
 assert.equal(probe.capabilities.status,'detected',probe.capabilities.error)
 mcp=await client.mcp()
 const profiles=await mcp.tool('qwenox.profiles',{id:engine.id})
 const order=Object.keys(JSON.parse(fs.readFileSync(path.join(args.installation,'data','launcher-profiles.json'),'utf8').replace(/^\uFEFF/,'')).profiles)
 profiles.sort((a,b)=>order.indexOf(a.name)-order.indexOf(b.name))
 assert(profiles.length>0)
 record('profileCount',profiles.length)
 for(const i of args.cases.split(',').map(Number)){
 const p=profiles[i],{name,...profile}=p
 id='qx-'+i
 const ap=await port(),ep=await port(),rp=await port()
 assert.equal(new Set([ap,ep,rp]).size,3)
 const config={...profile,engine_kind:'qwenox',engine_id:engine.id,host:'127.0.0.1',port:ap,alias:'local-'+i,api_key:secret,name}
 Object.assign(config.qwenox,{engine_port:ep,token_cache:false,disk_cache_gib:0,allow_over_budget:true})
 if(args.chunk)config.qwenox.prefill_chunk=Number(args.chunk)
 if(args.small==='yes'){config.ctx_size=32768;config.qwenox.kv_pool_tokens=config.ctx_size*config.parallel}
 await mutate('instances.create',{id,config,revision:(await status()).revision})
 const estimate=await mcp.tool('qwenox.estimate',{id})
 assert(estimate.available && estimate.allowed)
 record('memory',{i,gib:estimate.required_gib,within:estimate.within_arena_budget})
 const prev=await mcp.tool('instances.validate',{id})
 assert(prev.command.includes('--lsm-qwenox-api')&&!JSON.stringify(prev).includes(secret))
 record('preview',{i,model:config.qwenox.api_model,ctx:config.ctx_size,slots:config.parallel})
 if(args.preview==='yes')continue
 if(args.conflict==='yes'){
  const other=net.createServer()
  await new Promise(resolve=>other.listen(ep,'127.0.0.1',resolve))
  try{
   const attempt=await client.call('instances.start',{id},{mutate:true,allowFailure:true})
   assert(!attempt.ok && other.listening,'occupied port not rejected')
   record('conflict',i)
  }finally{await new Promise(resolve=>other.close(resolve))}
 }
 const before=Date.now()
 await mutate('instances.start',{id})
 let h
 for(let n=0;n<240;n++){
  h=await mcp.tool('instances.health',{id})
  if(h.health==='ok')break
  if(!h.running||h.health==='fail')throw new Error('lost managed instance '+h.health)
  await sleep(1000)
 }
 assert.equal(h.health,'ok')
 const live=await mcp.tool('qwenox.status',{id})
 assert.equal(live.kv.nslots,config.parallel);assert.equal(live.kv.slot_ctx,config.ctx_size)
 assert(live.engine_pid!==live.api_pid && live.engine_pid===h.running.pid)
 record('ready',{i,ms:Date.now()-before,kv:live.kv.pool_tokens,engine:live.engine_pid,api:live.api_pid})
 const alias='router-'+i
 await mutate('routes.update',{revision:(await client.call('routes.get')).revision,patch:{
 host:'127.0.0.1',port:rp,strict_model_routing:true,health_check_interval_ms:1000,recovery_cooldown_ms:1000,timeout_ms:180000,
 api_keys:[{id:'test',name:'Qwenox acceptance',key:routeKey,enabled:true},{id:'strict',name:'Quota test',enabled:true,key:quotaKey,daily_token_limit:10000}],routes:[{id:'route-'+id,enabled:true,model_alias:alias,target_instance_id:id,max_concurrent_requests:config.parallel}]}})
 await mutate('routes.start',{})
 for(let n=0;n<45;n++){if((await client.call('routes.status')).healthy_routes===1)break;await sleep(800)}
 assert.equal((await client.call('routes.status')).healthy_routes,1)
 assert.equal((await request(ap,'/v1/models','')).status,401)
 const body={model:alias,messages:[{role:'user',content:'Reply with only the number. 17 + 25 = ?'}],temperature:0,enable_thinking:false,max_tokens:28}
 const denied=await request(rp,'/v1/chat/completions',quotaKey,body)
 const rejected=await denied.json()
 assert(!denied.ok && rejected.error?.code==='token_quota_unmetered','strict token quota must fail closed: '+denied.status+' '+rejected.error?.code)
 record('quota',{i,status:denied.status,code:rejected.error.code})
 if(args.metrics==='yes'){
   const sid=h.running.telemetry_session_id
   assert(sid,'missing telemetry session')
   const text='This is one row of a long text used for a monitoring test. '.repeat(Number(args.repeat||200))
   const long={...body,messages:[{role:'user',content:text+'\nWrite the integers from 1 to 500, in order, separated by commas.'}],max_tokens:Number(args.output||320),stream:true,stream_options:{include_usage:true}}
   // Also poll the same lightweight stream as a visible performance panel.
   // This uses the ephemeral test host only, never the default data directory.
   const runtime=require('./test-runtime-service.cjs')
   const testData=path.join(args.root,'data')
   const control=await runtime.readToken(testData)
   const endpoint=runtime.runtimeEndpoint(testData,control)
   const readings=[],pulses=[]
   let finished=false
   const reply=(async()=>{
     const response=await request(rp,'/v1/chat/completions',routeKey,long)
     const body=await response.text()
     assert.equal(response.status,200)
     assert(body.includes('[DONE]'))
     const usage=body.split(/\r?\n/).filter(l=>l.startsWith('data: {')).map(l=>JSON.parse(l.slice(6)).usage).find(Boolean)
     assert(usage?.completion_tokens>128)
     return usage
   })().finally(()=>{finished=true})
   while(!finished){
     const view=await runtime.request(endpoint,control,{command:'live_rates'},'qx-pulse-'+crypto.randomUUID())
     assert.equal(view.reply?.result,'live_rates')
     const pulse=view.reply.payload.find(r=>r.instanceId===id&&r.sessionId===sid)
     const task=pulse?.inference?.tasks?.[0]
     if(task){
       const rate=task[task.phase]
       if(rate?.value>0&&rate.sampledAt!==pulses.at(-1)?.ts){
         pulses.push({ts:rate.sampledAt,phase:task.phase,rate:rate.value,requestAverage:task.decodeAverage})
       }
     }
     const st=await mcp.tool('runtime.status',{})
     const f=st.monitoring?.[id]
     if(f && f.sessionId===sid && !readings.some(row=>row.ts===f.ts)){
       const task=f.inference?.tasks?.[0]
       readings.push({ts:f.ts,phase:task?.phase,active:f.activeRequests,
         decode:f.inference?.decode?.value,prefill:f.inference?.prefill?.value,
         requestAverage:task?.decodeAverage,request:task?.taskId,processed:task?.processedTokens,
         generated:task?.generatedTokens,interval:f.inference?.instancePrefill?.at(-1)?.rate})
     }
     if(!finished)await sleep(300)
   }
   const usage=await reply
   await sleep(1550)
   const frames=await mcp.tool('monitoring.series',{id,range_ms:180000})
   const summary=await mcp.tool('telemetry.requests',{id:sid,limit:20})
   const completed=summary.map(({task_id,source,prompt_tokens,cached_tokens,generated_tokens,prompt_tps,generation_tps,total_time_ms})=>
     ({task_id,source,prompt_tokens,cached_tokens,generated_tokens,prompt_tps,generation_tps,total_time_ms}))
   record('duringGeneration',{i,readings,pulses,completed,history:frames.length})
   assert(pulses.some(p=>p.phase==='prefill'&&p.rate>0),'no live panel prefill')
   assert(pulses.some(p=>p.phase==='decode'&&p.rate>0&&p.requestAverage>0),'no live panel decode or average')
   assert(readings.some(s=>s.phase==='prefill'&&s.prefill>0),'no live prefill')
   assert(readings.some(s=>s.phase==='decode'&&s.decode>0),'no live decode')
   assert(readings.some(s=>s.phase==='decode'&&s.requestAverage>0),'no request average')
   assert(readings.some(s=>s.phase==='prefill'&&s.interval>0),'missing instance prefill interval')
   assert(frames.some(f=>f.inference?.decode?.value>0)&&frames.some(f=>f.inference?.prefill?.value>0),'missing chart history')
   const measured=completed.filter(x=>x.source==='log' && x.prompt_tokens===usage.prompt_tokens && x.generated_tokens===usage.completion_tokens)
   assert.equal(measured.length,1,'missing/duplicate completion')
   assert(measured[0].prompt_tps>0&&measured[0].generation_tps>0)
   assert(!completed.some(x=>x.source==='proxy'&&!x.generated_tokens),'duplicate proxy placeholder')
   if(args.reuse==='yes'){
     const reuse=await request(rp,'/v1/chat/completions',routeKey,{...long,stream:false,max_tokens:12,stream_options:undefined})
     const value=await reuse.json()
     assert.equal(reuse.status,200)
     const cached=value.usage?.prompt_tokens_details?.cached_tokens
     assert(cached>0,'expected a repeated prefix')
     await sleep(1400)
     const latest=(await mcp.tool('telemetry.requests',{id:sid,limit:20}))[0]
     assert.equal(latest.prompt_tokens,value.usage.prompt_tokens)
     assert.equal(latest.cached_tokens,cached)
     const work=latest.prompt_tokens-cached
     if(work>0&&latest.prompt_time_ms>0)assert(Math.abs(latest.prompt_tps-work*1000/latest.prompt_time_ms)<0.01)
     record('cacheAccounting',{prompt:latest.prompt_tokens,cached,work,rate:latest.prompt_tps})
   }
   const direct=await request(ap,'/v1/chat/completions',secret,{...body,model:config.qwenox.api_model})
   assert.equal(direct.status,200)
   await direct.json()
   await sleep(1400)
   const after=await mcp.tool('telemetry.requests',{id:sid,limit:20})
   record('direct',{i,rows:after.length,input:after[0]?.prompt_tokens,output:after[0]?.generated_tokens})
   assert.equal(after.length,completed.length+(args.reuse==='yes'?2:1))
   assert(after[0]?.generated_tokens>0 && after[0]?.prompt_tokens>0)
 }
 const response=await request(rp,'/v1/chat/completions',routeKey,body)
 const j=await response.json()
 if(!response.ok)throw new Error('router '+response.status+' '+String(j.error?.message).slice(0,200))
 assert.match(j.choices[0].message.content,/42/)
 const stream=await request(rp,'/v1/chat/completions',routeKey,{...body,stream:true,stream_options:{include_usage:true}})
 const raw=await stream.text()
 const parts=raw.split(/\r?\n/).filter(l=>l.startsWith('data: {')).map(l=>JSON.parse(l.slice(6)))
 const answer=parts.flatMap(v=>v.choices??[]).map(v=>v.delta?.content||'').join('')
 record('sse',{status:stream.status,gotAnswer:answer.trim()==='42',done:raw.includes('[DONE]'),usage:parts.some(v=>!!v.usage)})
 assert(raw.includes('[DONE]')&&parts.some(v=>v.usage?.completion_tokens>0)&&answer.trim()==='42')
 const state=await mcp.tool('qwenox.status',{id})
 assert(state.live.output_tokens_total>0)
 const metrics=await mcp.tool('instances.metrics',{id})
 assert(metrics?.gen_tokens>0,'Missing generated tokens')
 const slots=await mcp.tool('instances.slots',{id})
 assert.equal(slots.length,config.parallel)
 const control=await request(rp,'/v1/chat/completions','',body)
 assert([401,403].includes(control.status),'public router requires auth')
 const unsupported=await request(rp,'/v1/chat/completions/input_tokens',routeKey,body)
 assert(unsupported.status>=400 && unsupported.status<500,'no exact Chat token count')
 if(args.extended==='yes'){
  const messages=await request(rp,'/v1/messages',routeKey,{model:alias,messages:body.messages,max_tokens:32,temperature:0})
  assert.equal(messages.status,200,'messages')
  const responses=await request(rp,'/v1/responses',routeKey,{model:alias,input:'Return 42.',max_output_tokens:32,temperature:0})
  assert.equal(responses.status,200,'responses')
  const completions=await request(rp,'/v1/completions',routeKey,{model:alias,prompt:'1 2 3',max_tokens:4,temperature:0})
  assert.equal(completions.status,200,'completions')
  if(args.image && config.mmproj_path && (config.qwenox.family==='35b'||config.ctx_size<=32768)) {
   const img=fs.readFileSync(args.image).toString('base64')
   const vision=await request(rp,'/v1/chat/completions',routeKey,{...body,messages:[{role:'user',content:[{type:'image_url',image_url:{url:'data:image/jpeg;base64,'+img}},{type:'text',text:'What color is this image? One English word.'}]}]})
   assert.equal(vision.status,200,'image')
   assert.match((await vision.json()).choices[0].message.content,/red/i)
   record('vision',i)
  }
  if(config.parallel===2){
   const answers=await Promise.all(['24+17','32+11'].map(async math=>{
    const x=await request(rp,'/v1/chat/completions',routeKey,{...body,messages:[{role:'user',content:'Reply with only the number. '+math+' = ?'}]})
    return (await x.json()).choices[0].message.content.trim()
   }))
   assert.deepEqual(answers,['41','43'])
   record('concurrent',i)
  }
  record('extraEndpoints',{i,chat:true,completions:true,responses:true,messages:true})
 }
 record('router',{i,stream:stream.status,generated:state.live.output_tokens_total,slots:slots.length,metrics:metrics.gen_tokens,unsupported:unsupported.status})
 if(args.failure==='api'||args.failure==='engine'){
  const check=await mcp.tool('qwenox.status',{id})
  const victim=args.failure==='api'?'api_pid':'engine_pid'
  assert.equal(check[victim],live[victim]);assert.equal(check.api_port,ap);assert.equal(check.engine_port,ep)
  assert.equal((await mcp.tool('instances.health',{id})).running.pid,live.engine_pid)
  process.kill(check[victim])
  for(let n=0;n<60;n++){if(await free(ep)&&await free(ap))break;await sleep(250)}
  assert(await free(ep)&&await free(ap),'sibling did not exit')
  const unavailable=await request(rp,'/v1/chat/completions',routeKey,body)
  assert(!unavailable.ok,'dead route accepted after exit')
  record('pairFailure',{i,victim,status:unavailable.status})
 }else await mutate('instances.stop',{id})
 await mutate('routes.stop',{})
 for(let k=0;k<40;k++){if(await free(ep)&&await free(ap))break;await sleep(200)}
 assert(await free(ep)&&await free(ap));record('closed',i)
 id=''
 }
 out.passed=true
}
check().catch(err=>{console.error(String(err.message).replaceAll(secret,'***').replaceAll(routeKey,'***').replaceAll(quotaKey,'***').slice(0,500),err.stack?.split('\n')[1]);process.exitCode=1}).finally(async()=>{
 if(started){
  await client.call('routes.stop',{},{mutate:true,allowFailure:true}).catch(()=>{})
  if(id)await client.call('instances.stop',{id},{mutate:true,allowFailure:true}).catch(()=>{})
  await mcp?.close()
  await client.call('service.stop',{},{mutate:true,allowFailure:true}).catch(()=>{})
  await sleep(1500)
 }
 fs.writeFileSync(file,JSON.stringify(out,null,2))
})
