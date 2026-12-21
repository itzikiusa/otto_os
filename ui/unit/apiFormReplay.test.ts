import {test} from 'node:test';
import assert from 'node:assert/strict';
import { deferred } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import { validateMultipartFile } from '../src/modules/api/builderHelpers.ts';
import { formCodec } from '../src/modules/api/formRows.ts';

const { parseForm, encodeForm } = formCodec();

for (const marker of [{missing_content:true},{size:5}]) {
  test(`editing another multipart row preserves unavailable file marker ${JSON.stringify(marker)}`, () => {
    const rows = parseForm(JSON.stringify([{key:'file',type:'file',filename:'hello.txt',value:'',...marker},{key:'text',type:'text',value:'old'}]),'multipart');
    rows[1].value = 'new';
    const encoded = JSON.parse(encodeForm(rows,'multipart'));
    assert.equal(encoded[0].missing_content,true);
    assert.equal(encoded[1].value,'new');
    rows[0] = {...rows[0],value:'aGVsbG8=',missing_content:false,size:undefined};
    assert.equal(JSON.parse(encodeForm(rows,'multipart'))[0].missing_content,undefined);
  });
}

test('selected empty files stay distinct from historical unavailable files', () => {
  const rows = parseForm('[{"key":"file","type":"file","filename":"empty.txt","value":""}]','multipart');
  assert.equal(JSON.parse(encodeForm(rows,'multipart'))[0].missing_content,undefined);
});

function filePicker() {
  const files = [deferred<string>(),deferred<string>()];
  const errors: string[] = [];
  const formRows = [0,1].map(id => ({id,key:'file'+id,type:'file',value:''}));
  const handler = componentFunctions(new URL('../src/modules/api/RequestBuilder.svelte',import.meta.url),
    ['pickFile','updateFormRow','syncFormBody','setRowType'], {
      formRows, encodeForm, fileReads: new Map(), validateMultipartFile, lastFormEncoded:'',
      apiClient:{draft:{tabId:'one',body_mode:'multipart'},wsId:()=>'A'},
      fileToBase64:(file:any)=>files[file.id].promise, toasts:{error:(msg:string)=>errors.push(msg)},
    });
  const pick = (row:number,id:number,size=3) => handler.pickFile(row,{files:[{id,size,name:'f'+id}]});
  return {handler,files,pick,errors};
}

test('reselecting the same multipart field keeps the latest file', async () => {
  const {handler,files,pick} = filePicker();
  const first = pick(0,0), second = pick(0,1);
  files[1].resolve('YWJj'); await second;
  files[0].resolve('ZGVm'); await first;
  assert.equal(handler.formRows[0].filename,'f1');
});

test('switching a file field to text and back invalidates a pending file read', async () => {
  const {handler,files,pick} = filePicker();
  const first = pick(0,0);
  handler.setRowType(0,'text');
  handler.setRowType(0,'file');
  files[0].resolve('ZGVm'); await first;
  assert.equal(handler.formRows[0].value,'');
});

test('parallel multipart selections cannot jointly exceed the attachment limit', async () => {
  const {handler,files,pick,errors} = filePicker();
  const first = pick(0,0,12*1024*1024), second = pick(1,1,12*1024*1024);
  files[0].resolve('A'.repeat(16*1024*1024)); await first;
  files[1].resolve('A'.repeat(16*1024*1024)); await second;
  assert.equal(handler.formRows.filter((r:any) => r.value).length,1);
  assert.equal(errors.length,1);
});

test('a pending request delete cannot retarget another saved tab', async () => {
  const confirmation = deferred<boolean>(), deleted:string[] = [];
  const view = componentFunctions(new URL('../src/modules/api/RequestBuilder.svelte',import.meta.url), ['deleteSaved'], {
    saved:{name:'First',id:'one'},confirmer:{ask:()=>confirmation.promise},
    apiClient:{deleteRequest:async (id:string)=>deleted.push(id)},
  });
  const pending = view.deleteSaved();
  view.saved = {name:'Second',id:'two'};
  confirmation.resolve(true);
  await pending;
  assert.deepEqual(deleted,[]);
});

test('a pending discard does not close a draft replaced by a new edit', async () => {
  const confirmation = deferred<boolean>();
  const tabs = [{tabId:'one',body:'before'}];
  const view = componentFunctions(new URL('../src/modules/api/ApiPage.svelte',import.meta.url),['closeRequestTab'],{
    apiClient:{tabs,isDirty:()=>true,tabLabel:()=> 'one',closeTab:(i:number)=>tabs.splice(i,1)},
    confirmer:{ask:()=>confirmation.promise},
  });
  const pending = view.closeRequestTab(0);
  tabs[0] = {...tabs[0],body:'newer'};
  confirmation.resolve(true);
  await pending;
  assert.equal(tabs[0]?.body,'newer');
});

function grpcPicker() {
  const reply = deferred<any>();
  const draft = {tabId:'one',url:'https://rpc.test',headers:[],proto:'prior',grpc_method:'Old/Method',body:'{}'};
  const apiClient = {draft,wsId:()=>'A',activeEnv:{id:'env'}};
  const handler = componentFunctions(new URL('../src/modules/api/RequestBuilder.svelte',import.meta.url),
    ['onProtoFile','reflectGrpc','firstSupportedGrpcMethod','selectGrpcMethod','setGrpcServices'],{
      apiClient,draft,grpcReflecting:false,grpcServicesCache:new Map(),grpcCacheTick:0,lastGrpcTemplateByTab:new Map(),
      grpcGeneration:0,parseProto:async ()=>{},api:{long:{post:()=>reply.promise}},
      grpcServices:[{name:'Old'}], comparison:{tab:'one',changes:['previous']},
      compareMethods:()=>['replacement'], confirmer:{ask:async()=>false},
      toasts:{success(){},error(){}},toastError(){},
    });
  return {handler,apiClient,reply};
}

test('a later proto file supersedes an earlier read even when the first finishes first', async () => {
  const {handler,apiClient} = grpcPicker();
  const a = deferred<string>(), b = deferred<string>();
  const first = handler.onProtoFile({files:[{text:()=>a.promise}]});
  const second = handler.onProtoFile({files:[{text:()=>b.promise}]});
  a.resolve('first'); await first;
  b.resolve('second'); await second;
  assert.equal(apiClient.draft.proto,'second');
});

test('gRPC reflection with no invokable method preserves the uploaded schema and method', async () => {
  const {handler,apiClient,reply} = grpcPicker();
  const loading = handler.reflectGrpc();
  reply.resolve({services:[{name:'Service',methods:[{client_streaming:true}]}]});
  await loading;
  assert.equal(apiClient.draft.proto,'prior');
  assert.equal(apiClient.draft.grpc_method,'Old/Method');
});

test('canceling reflection keeps the last confirmed method comparison', async () => {
  const {handler, apiClient, reply} = grpcPicker();
  let asked = 0;
  handler.confirmer.ask = async () => { asked++; return false; };
  const before = handler.comparison;
  const loading = handler.reflectGrpc();
  reply.resolve({services:[{name:'Service',methods:[{full:'New/Method'}]}]});
  await loading;
  assert.equal(asked, 1);
  assert.equal(handler.comparison, before);
  assert.equal(handler.grpcServicesCache.size, 0);
  assert.equal(apiClient.draft.proto, 'prior');
});

test('gRPC reflection cannot replace an uploaded schema after switching environment', async () => {
  const {handler,apiClient,reply} = grpcPicker();
  const loading = handler.reflectGrpc();
  apiClient.activeEnv = {id:'other'};
  reply.resolve({services:[{name:'Service',methods:[{full:'New/Method'}]}]});
  await loading;
  assert.equal(apiClient.draft.proto,'prior');
  assert.equal(apiClient.draft.grpc_method,'Old/Method');
});

test('gRPC reflection is discarded when session variables change the endpoint', async () => {
  const {handler,apiClient,reply} = grpcPicker();
  apiClient.draft.url = '{{host}}';
  Object.assign(apiClient,{runtimeVars:{host:'https://a.test'}});
  const loading = handler.reflectGrpc();
  Object.assign(apiClient,{runtimeVars:{host:'https://b.test'}});
  reply.resolve({services:[{name:'Service',methods:[{full:'New/Method'}]}]});
  await loading;
  assert.equal(apiClient.draft.proto,'prior');
});
