import {test} from 'node:test';
import * as recovery from '../src/modules/scheduled-tasks/recovery.ts';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';
import ts from 'typescript';
import * as cadenceFields from '../src/lib/cadenceFields.ts';
import {runAtLocal} from '../src/lib/cadence.ts';
import {componentFunctions} from './componentFunctions.ts';
import {deferred,loadSource} from './sourceHarness.ts';

const taskEdits = loadSource(new URL('../src/modules/scheduled-tasks/taskEdits.ts', import.meta.url), {});

function handlers(path: string, state: Record<string, any>) {
  const url=new URL(`../src/${path}`,import.meta.url);
  const source=readFileSync(url,'utf8').split('<script lang="ts">')[1].split('</script>')[0];
  const ast=ts.createSourceFile('form.ts',source,ts.ScriptTarget.Latest,true);
  const names=ast.statements.filter(ts.isFunctionDeclaration).map(n=>n.name!.text);
  const guards:((to:string)=>boolean|Promise<boolean>)[]=[];
  const disposals:(()=>void)[]=[];
  const ctx=componentFunctions(url,names,{...state,$state:Object.assign((v:any)=>v,{snapshot:(v:any)=>v}),
    router:{guard:(fn:any)=>{guards.push(fn);return ()=>{};},replace(){}},
    onDestroy:(fn:()=>void)=>disposals.push(fn),untrack:(fn:()=>any)=>fn(),
    $effect:(fn:()=>void)=>fn(),
    guardUnsaved:(dirty:()=>boolean)=>{guards.push(async()=>!dirty()||await state.confirmer.ask());return ()=>{};},
  });
  // Execute the production guard registrations, not unrelated loading effects.
  const registrations=ast.statements.filter(n=>ts.isExpressionStatement(n)&&/(?:\$effect\([\s\S]*(?:router\.guard|guardUnsaved)|^onDestroy\()/.test(n.getText(ast))).map(n=>n.getText(ast)).join('\n');
  runInNewContext(ts.transpileModule(registrations,{compilerOptions:{target:ts.ScriptTarget.ES2022}}).outputText,ctx);
  return {ctx,dispose:()=>disposals.forEach(fn=>fn()),mayLeave:async(to='agents')=>{for(const guard of guards) if(!await guard(to))return false;return true;}};
}
function scheduled(create=false) {
  const calls:{kind:string;id:string;body:any;result:ReturnType<typeof deferred<any>>}[]=[];
  let confirm=false,prompts=0;
  const form=handlers('modules/scheduled-tasks/TaskForm.svelte',{
    ...recovery, policy: 'latest', limit: 3, holidays: '', output: '', targets: [], start: '', end: '', age: undefined, heartbeat: undefined,
    savedDestWhere: (d: Record<string,string>) => d.chat_id ?? d.to ?? d.url,
    creating:create,editId:create?null:'task-A',busy:false,error:'',formSnapshot:'',originalDest:'',originalDelivery:'',tzSent:'UTC',
    fName:'name A',fPrompt:'prompt A',fSkill:'',fKind:'agent_prompt',fProvider:'claude',fModel:'',fWorkflowId:'',fCadence:'interval',
    fEveryMin:60,fAt:'03:00',fWeekday:0,fCronExpr:'0 9 * * 1',fRunAt:'',fTimezone:'UTC',fSandbox:'none',fMaxRetries:0,
    fNotifyOnChange:false,fKeepJobs:false,fAttachProof:false,fDestType:'none',fChatId:'',fEmailTo:'',fUrl:'',fEnabled:true,fCwd:'/tmp',
    ws:{currentId:'ws-A'},tzOk:true,cronFieldCount:5,browserTz:'UTC',defaultAgentProvider:()=> 'claude',
    origRunAtRaw:'',origRunAtLocal:'',origRunAtTz:'',wfLoaded:false,wfError:'',showAdvanced:false,
    ...cadenceFields,...taskEdits,originalTask:null,scheduledTasksApi:{get:async()=>task},runAtLocal,tick:async()=>{},document:{getElementById:()=>null},
    formGeneration:0,formWorkspaceId:'ws-A',alive:true,
    confirmer:{ask:async()=>{prompts++;return confirm;}},confirmOutward:async()=>true,toasts:{success(){},error(){}},
    fieldError:null,intervalError:'',missingTime:false,
    loadErrorText:(e:unknown)=>e instanceof Error?e.message:String(e),toastError(){},
    scheduledTasks:{
      update:(id:string,body:any)=>{const result=deferred<any>();calls.push({kind:'patch',id,body,result});return result.promise;},
      create:(id:string,body:any)=>{const result=deferred<any>();calls.push({kind:'create',id,body,result});return result.promise;},
    },
  });
  form.ctx.formSnapshot=form.ctx.formState();
  return {...form,calls,setConfirm:(value:boolean)=>confirm=value,prompts:()=>prompts};
}
test('scheduled save retains fields typed during PATCH and saves again to the same task',async()=>{
  const h=scheduled();h.ctx.fName='submitted';const saving=h.ctx.save();
  h.ctx.fName='newer';h.ctx.fPrompt='newer prompt';h.ctx.fEveryMin=120;
  h.calls[0].result.resolve({id:'task-A',...h.calls[0].body});await saving;
  assert.equal(h.ctx.editId,'task-A');assert.equal(h.ctx.fName,'newer');assert.notEqual(h.ctx.formSnapshot,h.ctx.formState());
  h.ctx.scheduledTasksApi.get = async () => ({ id: 'task-A', ...h.calls[0].body });
  const again=h.ctx.save();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(h.calls[1].kind,'patch');assert.equal(h.calls[1].id,'task-A');assert.equal(h.calls[1].body.prompt,'newer prompt');
  h.calls[1].result.resolve({id:'task-A',...h.calls[1].body});await again;assert.equal(h.ctx.editId,null);
});
test('scheduled create adopts its new ID while preserving post-submit edits',async()=>{
  const h=scheduled(true);const creating=h.ctx.save();h.ctx.fName='newer';
  h.calls[0].result.resolve({id:'created-task',...h.calls[0].body});await creating;
  assert.equal(h.ctx.editId,'created-task');assert.equal(h.ctx.fName,'newer');
  const again=h.ctx.save();assert.equal(h.calls[1].kind,'patch');assert.equal(h.calls[1].id,'created-task');
  h.calls[1].result.resolve({id:'created-task',...h.calls[1].body});await again;
});
test('scheduled failed save retains all newer fields',async()=>{
  const h=scheduled();const saving=h.ctx.save();h.ctx.fPrompt='keep';h.ctx.fEveryMin=125;
  h.calls[0].result.reject(Error('offline'));await saving;
  assert.equal(h.ctx.editId,'task-A');assert.equal(h.ctx.fPrompt,'keep');assert.equal(h.ctx.fEveryMin,125);assert.match(h.ctx.error,/offline/);
});
for(const to of ['agents',''])test(`scheduled ${to||'workspace'} navigation uses the form leave decision`,async()=>{
  const h=scheduled();h.ctx.fPrompt='dirty';h.ctx.fEveryMin=90;
  assert.equal(await h.mayLeave(to),false,'Keep editing must reject navigation');assert.equal(h.ctx.fPrompt,'dirty');assert.equal(h.ctx.fEveryMin,90);assert.equal(h.calls.length,0);
  h.setConfirm(true);assert.equal(await h.mayLeave(to),true);assert.equal(h.prompts(),2);
});
test('scheduled clean navigation does not ask, late save cannot close replacement form',async()=>{
  const h=scheduled();assert.equal(await h.mayLeave(),true);assert.equal(h.prompts(),0);
  h.ctx.editId='task-A';const saving=h.ctx.save();h.ctx.ws.currentId='ws-B';h.ctx.editId='task-B';h.ctx.fName='B';h.ctx.formGeneration++;
  h.calls[0].result.resolve({id:'task-A',...h.calls[0].body});await saving;
  assert.equal(h.ctx.editId,'task-B');assert.equal(h.ctx.fName,'B');
});
// The store must not reload an old workspace after its form has been left.
test('scheduled create completion cannot replace another workspace list',async()=>{
  const created=deferred<any>();const lists:string[]=[];
  const {scheduledTasks:store}=loadSource(new URL('../src/lib/stores/scheduledTasks.svelte.ts',import.meta.url),{
    '../api/scheduledTasks':{scheduledTasksApi:{create:()=>created.promise,list:async(id:string)=>{lists.push(id);return [{id:`task-${id}`}];}}},
    '../loadError':{loadErrorText:String},'../lazyModule':{announceModule(){}},
  });
  await store.loadList('A');const saving=store.create('A',{});await store.loadList('B');
  created.resolve({id:'created-A'});await saving;
  assert.equal(store.list[0].id,'task-B');assert.equal(lists.join(','),'A,B');
});

function scheduledStoreLoads() {
  const requests:{id:string;result:ReturnType<typeof deferred<any>>}[]=[];
  const {scheduledTasks:store}=loadSource(new URL('../src/lib/stores/scheduledTasks.svelte.ts',import.meta.url),{
    '../api/scheduledTasks':{scheduledTasksApi:{list:(id:string)=>{const result=deferred<any>();requests.push({id,result});return result.promise;}}},
    '../loadError':{loadErrorText:String},'../lazyModule':{announceModule(){}},
  });
  return {store,requests};
}
for(const staleFails of [false,true])test(`scheduled A-B-A ignores old A ${staleFails?'failure':'success'} and finally`,async()=>{
  const {store,requests}=scheduledStoreLoads();
  const old=store.loadList('A');const other=store.loadList('B');requests[1].result.resolve([{id:'B'}]);await other;
  const latest=store.loadList('A');
  if(staleFails)requests[0].result.reject(Error('old failure'));else requests[0].result.resolve([{id:'old A'}]);await old;
  assert.equal(store.loadingList,true,'old completion must not clear current loading state');
  assert.equal(store.listError,null,'old failure must not become the current error');
  assert.equal(store.list.length,0,'old A rows must not replace the current A request');
  requests[2].result.resolve([{id:'new A'}]);await latest;
  assert.equal(store.list[0].id,'new A');assert.equal(store.loadingList,false);
});
test('scheduled reversed same-workspace load cannot replace the latest success',async()=>{
  const {store,requests}=scheduledStoreLoads();const older=store.loadList('A');const newer=store.loadList('A');
  requests[1].result.resolve([{id:'new'}]);await newer;requests[0].result.resolve([{id:'old'}]);await older;
  assert.equal(store.list[0].id,'new');
});

function loopStore() {
  const requests:{path:string;result:ReturnType<typeof deferred<any>>}[]=[];
  const {loops:store}=loadSource(new URL('../src/lib/stores/loops.svelte.ts',import.meta.url),{
    '../api/client':{api:{get:(path:string)=>{const result=deferred<any>();requests.push({path,result});return result.promise;}}},
    '../loadError':{loadErrorText:String},
  });
  async function load(id:string) {const pending=store.loadList(id);requests.at(-1)!.result.resolve([{id:`loop-${id}`}]);await pending;}
  return {store,requests,load};
}
for(const fails of [false,true])test(`goal A-B-A ignores old list ${fails?'failure':'success'} and finally`,async()=>{
  const h=loopStore();const old=h.store.loadList('A');await h.load('B');const current=h.store.loadList('A');
  if(fails)h.requests[0].result.reject(Error('old failure'));else h.requests[0].result.resolve([{id:'old-A'}]);await old;
  assert.equal(h.store.loadingList,true);assert.equal(h.store.listError,null);assert.equal(h.store.list.length,0);
  h.requests.at(-1)!.result.resolve([{id:'new-A'}]);await current;assert.equal(h.store.list[0].id,'new-A');
});
test('goal reversed same-workspace lists preserve the newer result',async()=>{
  const h=loopStore();const old=h.store.loadList('A');const current=h.store.loadList('A');
  h.requests[1].result.resolve([{id:'new'}]);await current;h.requests[0].result.resolve([{id:'old'}]);await old;
  assert.equal(h.store.list[0].id,'new');
});

test('background job consent stays with the shell task and participates in the dirty check',async()=>{
  const h=scheduled();
  h.ctx.fProvider='shell';
  h.ctx.formSnapshot=h.ctx.formState();
  h.ctx.fKeepJobs=true;
  assert.notEqual(h.ctx.formState(),h.ctx.formSnapshot);
  const saving=h.ctx.save();
  assert.equal(h.calls[0].body.keep_background_jobs,true);
  h.ctx.fProvider='claude';
  h.calls[0].result.resolve({id:'task-A',...h.calls[0].body});
  await saving;
  h.ctx.scheduledTasksApi.get = async () => ({ id: 'task-A', ...h.calls[0].body });
  const again=h.ctx.save();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(h.calls[1].body.keep_background_jobs,false);
  h.calls[1].result.resolve({id:'task-A',...h.calls[1].body});
  await again;
});

test('a preset picked during create cannot orphan the pending save or enable a duplicate create', async () => {
  const h = scheduled(true);
  Object.assign(h.ctx, { origRunAtRaw: '', origRunAtLocal: '', origRunAtTz: '', wfLoaded: false, wfError: '', showAdvanced: false });
  h.ctx.presets = [{ id: 'daily', name: 'Preset', prompt: 'new prompt', schedule: { cadence: 'daily' } }];
  const saving = h.ctx.save();
  h.ctx.applyPreset('daily');
  assert.equal(h.ctx.busy, true);
  assert.equal(h.ctx.fName, 'name A');
  h.calls[0].result.resolve({ id: 'created-task' });
  await saving;
  assert.equal(h.ctx.creating, false);
});

const task = {
  id: 'task-A', workspace_id: 'ws-A', name: 'original', prompt: 'existing', kind: 'agent_prompt', provider: 'claude',
  enabled: true, schedule: { cadence: 'daily', at: '09:00' }, timezone: 'UTC', destination: { type: 'none' },
};
test('renaming a task cannot resume it or restore stale instructions and timing', async () => {
  const h = scheduled();
  h.ctx.startEdit(task);
  h.ctx.fName = 'renamed';
  const save = h.ctx.save();
  assert.deepEqual(Object.keys(h.calls[0].body), ['name']);
  h.calls[0].result.resolve({});
  await save;
});
test('edits preserve the implicit UTC zone, even when the browser uses local time', () => {
  const h = scheduled();
  h.ctx.browserTz = 'Asia/Tokyo';
  h.ctx.startEdit({ ...task, timezone: '', schedule: { cadence: 'once', run_at: '2027-04-26T09:00:35Z' } });
  assert.equal(h.ctx.fTimezone, 'UTC');
  assert.equal(h.ctx.fRunAt, '2027-04-26T09:00');
});
test('task PATCH keeps explicit clears and advances the baseline after a pending save', async () => {
  const h = scheduled();
  const before = { ...task, skill: 'weekly', max_retries: 2 };
  h.ctx.startEdit(before);
  h.ctx.scheduledTasksApi.get = async () => before;
  h.ctx.fSkill = '';
  h.ctx.fEnabled = false;
  h.ctx.fMaxRetries = 0;
  const save = h.ctx.save();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(JSON.parse(JSON.stringify(h.calls[0].body)), { skill: null, enabled: false, max_retries: 0 });
  h.ctx.fName = 'renamed';
  h.calls[0].result.resolve({});
  await save;
  const again = h.ctx.save();
  assert.deepEqual(Object.keys(h.calls[1].body), ['name']);
  h.calls[1].result.resolve({});
  await again;
});
test('intervals reject fractional minutes and values longer than a year before save', async () => {
  const h = scheduled(true);
  for (const minutes of [5.5, 525601]) {
    h.ctx.fEveryMin = minutes;
    h.ctx.onIntervalInput({ currentTarget: { valueAsNumber: minutes } });
    assert.ok(h.ctx.intervalError);
    await h.ctx.save();
    assert.equal(h.calls.length, 0);
  }
  h.ctx.fEveryMin = 525600;
  h.ctx.onIntervalInput({ currentTarget: { valueAsNumber: 525600 } });
  assert.equal(h.ctx.intervalError, '');
});
test('task instructions cannot silently change provider during an edit', async () => {
  const h = scheduled();
  h.ctx.startEdit(task);
  h.ctx.fPrompt = 'New instructions';
  h.ctx.scheduledTasksApi.get = async () => ({ ...task, provider: 'shell' });
  await h.ctx.save();
  assert.equal(h.calls.length, 0);
  assert.match(h.ctx.error, /changed/);
  assert.equal(h.ctx.fPrompt, 'New instructions');
});
test('task editor displays one-digit hours and the implicit daily time as valid picker values', () => {
  const h = scheduled();
  h.ctx.startEdit({ ...task, schedule: { cadence: 'weekly', at: '9:05' } });
  assert.equal(h.ctx.fAt, '09:05');
  h.ctx.startEdit({ ...task, schedule: { cadence: 'daily' } });
  assert.equal(h.ctx.fAt, '09:00');
});

test('renaming while typing instructions does not adopt an unseen provider change', async () => {
  const h = scheduled();
  h.ctx.startEdit(task);
  h.ctx.fName = 'renamed';
  const rename = h.ctx.save();
  h.ctx.fPrompt = 'Newer instructions';
  const changed = { ...task, provider: 'shell' };
  h.calls[0].result.resolve(changed);
  await rename;
  h.ctx.scheduledTasksApi.get = async () => changed;
  const save = h.ctx.save();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(h.calls.length, 1);
  await save;
  assert.match(h.ctx.error, /changed/);
});

test('the daemon reordering schedule keys after an edit does not cause a false conflict', () => {
  const sorted = { ...task, schedule: { at: '09:00', cadence: 'daily' } };
  assert.equal(taskEdits.taskDefinition(task), taskEdits.taskDefinition(sorted));
});

test('editing the skill or working directory of a delivering task asks before changing its output', async () => {
  for (const key of ['fSkill', 'fCwd', 'fProvider', 'fModel', 'fNotifyOnChange']) {
    const h = scheduled();
    const saved = { ...task, destination: { type: 'slack', chat_id: 'team' } };
    h.ctx.scheduledTasksApi.get = async () => saved;
    h.ctx.startEdit(saved);
    h.ctx[key] = key === 'fNotifyOnChange' ? true : 'changed';
    let where = '';
    h.ctx.destWho = String;
    h.ctx.confirmOutward = async (request: { where: string }) => { where = request.where; return false; };
    const saving = h.ctx.save();
    await new Promise(resolve => setImmediate(resolve));
    assert.match(where, /team/, key);
    assert.equal(h.calls.length, 0);
    await saving;
  }
});

test('clearing the retry count serializes zero on the wire instead of keeping five retries', async () => {
  const h = scheduled();
  const saved = { ...task, max_retries: 5 };
  h.ctx.startEdit(saved);
  h.ctx.scheduledTasksApi.get = async () => saved;
  h.ctx.fMaxRetries = undefined;
  const saving = h.ctx.save();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(JSON.parse(JSON.stringify(h.calls[0].body)), { max_retries: 0 });
  h.calls[0].result.resolve({});
  await saving;
});

test('changing type to workflow leaves the hidden command and agent settings out of the request', () => {
  const { ctx } = scheduled(true);
  Object.assign(ctx, { fKind: 'workflow', fWorkflowId: 'wf', fSkill: 'review', fProvider: 'shell', fMaxRetries: 4, fSandbox: 'worktree' });
  const body = ctx.taskInput();
  assert.equal(body.workflow_id, 'wf');
  for (const key of ['prompt', 'skill', 'provider', 'model', 'cwd', 'max_retries', 'sandbox']) assert.equal(key in body, false, key);
  ctx.fKind = 'agent_prompt';
  assert.equal(ctx.taskInput().prompt, 'prompt A');
});

test('a blank Custom provider cannot silently select the default agent', async () => {
  const h = scheduled(true);
  h.ctx.fProvider = '   ';
  const saving = h.ctx.save();
  assert.equal(h.calls.length, 0);
  await saving;
  assert.equal(h.ctx.fieldError.id, 'sched-custom');
});

test('a shell task switched from a worktree preset needs a working folder before save', async () => {
  const h = scheduled(true);
  Object.assign(h.ctx, { fSandbox: 'worktree', fCwd: '', fSkill: 'review' });
  h.ctx.onProviderSelect('shell');
  const saving = h.ctx.save();
  assert.equal(h.calls.length, 0);
  await saving;
  assert.equal(h.ctx.fieldError.id, 'sched-folder');
  h.ctx.fCwd = '/repo';
  const retry = h.ctx.save();
  assert.equal(h.calls[0].body.sandbox, 'worktree');
  assert.equal(h.calls[0].body.cwd, '/repo');
  h.calls[0].result.resolve({ id: 'task' });
  await retry;
});
