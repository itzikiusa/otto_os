import { test } from 'node:test';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { loadSource } from './sourceHarness.ts';
import * as scripts from '../src/lib/api/scripts.ts';
import { authConflict, compareEnvironment, compareMethods, fileChanges, variableSources } from '../src/modules/api/requestReview.ts';
import { fullRequestUrl, fillKnownVars } from '../src/lib/api/apiVars.ts';
import type { ExecuteApiReq } from '../src/lib/api/types';

const model = loadSource(new URL('../src/lib/stores/apiClient/model.ts', import.meta.url), {
  '../../api/types': { isSecretRef: () => false }, '../../confirm.svelte': {}, '../../id': { newId: () => 't' },
}, { crypto, TextEncoder, URL });

test('preview makes zero calls, two sends reach A then B, including a failed response and script write', async t => {
  const calls: string[] = [];
  const server = createServer((req,res) => {
    calls.push(req.url + ' ' + req.headers['x-region']);
    res.writeHead(calls.length === 1 ? 200 : 503, {'Set-Cookie':'session=opaque; Path=/'});
    res.end('{}');
  });
  server.listen(0, '127.0.0.1');
  await once(server,'listening');
  t.after(() => server.close());
  const address = server.address();
  assert.ok(address && typeof address === 'object');
  const base = 'http://127.0.0.1:' + address.port;
  const environments = ['A','B'].map(id => ({
    id,name:id, variables:{base,region:id,scope:'hidden-'+id, nested:'{{region}}'},secret_keys:['token'],
  }));
  const draft = {
    ...model.blankDraft(), name:'Login',requestId:'login',url:'{{base}}/{{region}}',
    headers:[{key:'X-Region',value:'{{nested}}'}],
    query:[{key:'flag',value:'',query_format:{bare:true}},{key:'',value:'x',query_format:{}}],
    pre_request_script:"pm.environment.set('before','ok')",
    post_response_script:"pm.environment.set('status',String(pm.response.code))",
    body_mode:'multipart',body:JSON.stringify([{key:'upload',type:'file',filename:'file.bin',value:'YQ=='}]),
  };
  let slot: Record<string, any> = {};
  const host = {
    wsId:()=>'w', base:()=>'/api-client',draft,activeEnv:environments[0],environments,loadHistory:()=>{},
    tabSet:{ tabs:[draft],cancelExecute(){},slot:()=>slot,patchSlot:(_:unknown,patch:object)=>{ slot={...slot,...patch}; } },
  };
  const sentIds: string[] = [];
  const api = {long:{ async post(_path: string, body: ExecuteApiReq) {
    const env = environments.find(e => e.id === body.environment_id);
    assert.ok(env);
    sentIds.push(env.id);
    const url = fullRequestUrl(body.url,body.query ?? [],{},env);
    assert.ok(url.startsWith(base+'/'));
    const response = await fetch(url,{headers:{ 'X-Region':fillKnownVars(body.headers![0].value,{},env) }});
    return {status:response.status,headers:[{key:'Set-Cookie',value:response.headers.get('set-cookie')}],
      status_text:response.statusText,duration_ms:10,body:await response.text(),trace:[{label:'Request',detail:'GET '+url}]};
  }}};
  const { ApiExecute } = loadSource(new URL('../src/lib/stores/apiClient/execute.svelte.ts',import.meta.url), {
    './model': model,'../../api/client':{api,isAbortError:()=>false,newHostConfirmHost:()=>null},
    '../../live':{appLive:{connected:()=>false}},'../../toast.svelte':{toasts:{error:assert.fail}},
    '../../api/scripts':scripts,'../../api/graphqlVars':{},'../../api/scriptRunner':{runScript:async (input:any)=>({
      ...input,run:input.kind==='pre' ? scripts.runPreRequest(input.code,input.request,input.vars)
        : scripts.runPostResponse(input.code,input.response,input.vars),
    })},
  }, {AbortController, DOMException});
  const exec = new ApiExecute(host);
  const preview = compareEnvironment(draft,{},environments[0],environments[1]);
  assert.deepEqual(preview.changes.map(change=>change.field),['URL','Header 1 · X-Region']);
  assert.equal(calls.length,0);
  assert.equal((await exec.execute())?.status,200);
  host.activeEnv = environments[1];
  assert.equal((await exec.execute())?.status,503);
  assert.deepEqual(sentIds,['A','B']);
  assert.deepEqual(calls,['/A?flag&=x A','/B?flag&=x B']);
  assert.equal(exec.runtimeVars.status,'503');
  assert.equal(exec.variableOrigin('status'),'After response · Login · B');
  assert.equal(exec.variableOrigin('before'),'Before sending · Login · B');
  exec.setRuntimeVar('status','new');
  assert.equal(exec.variableOrigin('status'),'Manual edit');
  exec.removeRuntimeVar('status');
  assert.equal(exec.variableOrigin('status'),null);
  const cookie = {name:'session',value:'opaque',domain:'127.0.0.1',path:'/'};
  const requests = [{id:'login',name:'Login',collection_id:'c'},{id:'follow',name:'Next',collection_id:'c'}];
  slot.resp = null; // A different request has replaced the original tab.
  assert.equal((await exec.cookieSources([cookie],requests,'follow')).get(cookie),'Login');
  assert.equal((await exec.cookieSources([cookie],requests,'login')).size,0);
  assert.equal((await exec.cookieSources([{...cookie,value:'new'}],requests,'follow')).size,0);
  assert.equal((await exec.cookieSources([cookie],requests.map(r=>({...r,collection_id:r.id})),'follow')).size,0);
  exec.clearCookieOrigins('another-workspace');
  assert.equal((await exec.cookieSources([cookie],requests,'follow')).get(cookie),'Login');
  exec.clearCookieOrigins('w');
  assert.equal((await exec.cookieSources([cookie],requests,'follow')).size,0);
  const changed = await model.snapshotFiles([{key:'upload',type:'file',filename:'file.bin',value:'Yg=='}]);
  assert.deepEqual(fileChanges(slot.files,changed),['Changed file.bin']);
  assert.deepEqual(fileChanges(slot.files,[]),['Removed file.bin']);
  assert.deepEqual(fileChanges([],changed),['Added file.bin']);
  assert.ok(!JSON.stringify(slot.files).includes('YQ=='));
});

test('source order and environment diff hide values and ignore session-shadowed changes', () => {
  const env = { name:'QA',variables:{scope:'private',a:'{{token}}'},secret_keys:['token'] };
  const runtime = { scope:'override' };
  assert.equal(fillKnownVars('{{constructor}} {{toString}}',runtime,env),'{{constructor}} {{toString}}');
  assert.deepEqual(variableSources(['{{constructor}}'],runtime,env),[{name:'constructor',sources:['Unset · sent literally']}]);
  assert.deepEqual(variableSources(['{{scope}} {{a}} {{$guid}}'],runtime,env),[
    {name:'scope',sources:['Session','QA']},{name:'a',sources:['QA']},
    {name:'$guid',sources:['Built-in']},{name:'token',sources:['QA · Keychain']},
  ]);
  const draft = { ...model.blankDraft(),url:'https://example.test',headers:[{key:'Authorization',value:'{{a}} {{scope}}'}] };
  const diff = compareEnvironment(draft,runtime,env,{...env,name:'Dev',variables:{...env.variables,scope:'other'}});
  assert.deepEqual(diff.changes,[{field:'Header 1 · Authorization',variables:['token']}]);
  assert.doesNotMatch(JSON.stringify(diff),/private|other|override/);
  assert.ok(authConflict({...draft,auth:{type:'bearer',token:'private'}},runtime,env));
  draft.headers[0].enabled=false;
  assert.equal(authConflict({...draft,auth:{type:'bearer',token:'private'}},runtime,env),'');
  const extras = {v:1,auth_override:{collection:'bearer',request:'basic'}};
  assert.deepEqual({...model.draftToExtras(model.extrasToDraft(draft,extras))},extras);
});

test('reflection diff compares fully-qualified paths, request shape and stream mode', () => {
  const method = (full:string) => ({full,name:'Run',input_type:'Input',input_schema:'{}',output_type:'Out',client_streaming:false,server_streaming:false});
  const before = [{name:'A',methods:[method('/A/Run'),method('/B/Run'),method('/C/Run')]}];
  const after = [{name:'A',methods:[{...method('/A/Run'),server_streaming:true},method('/D/Run'),{...method('/C/Run'),input_schema:'{"new":0}'}]}];
  assert.deepEqual(compareMethods(before,before),[]);
  assert.deepEqual(compareMethods(before,after),[
    {path:'/A/Run',change:'Input → Out → Input → stream Out'},
    {path:'/B/Run',change:'Removed'},
    {path:'/C/Run',change:'Request template changed'},
    {path:'/D/Run',change:'Added'},
  ]);
});
