import { test } from 'node:test';
import assert from 'node:assert/strict';
import { criterionRows, metCount } from '../src/modules/workflows/goal/goalCheck.ts';
import { evidenceRounds, extensionChange, regressionRounds } from '../src/modules/workflows/goal/goalEvidence.ts';
import { emptyFields, toSpec } from '../src/modules/workflows/goal/goalForm.ts';
import { addresses, deliveryOptions, disconnected, extraTargets, recoveryOptions, previousDelivered, competitors } from '../src/modules/scheduled-tasks/recovery.ts';
import type { ScheduledTask, ScheduledTaskRun } from '../src/lib/api/types';

test('required outcomes and advisory findings remain separate across three checks', () => {
  const fields = emptyFields();
  fields.work = 'research';
  fields.sources = ' notes.md\n\n sources/baseline.csv';
  fields.criteria = [{id:'a',verify:'command',command:'test -s x',text:'Build',how:''}, {id:'b',verify:'agent',text:'Style',how:'',advisory:true}];
  const spec = toSpec(fields);
  assert.deepEqual(spec.links, ['notes.md','sources/baseline.csv']);
  const rows = criterionRows(spec.criteria, null);
  rows[0].history = [true,false,true].map((met,i)=>({iteration:i+1,met}));
  rows[1].history = [1,2,3].map(iteration=>({iteration,met:false}));
  rows[0].state = 'met';
  assert.deepEqual(regressionRounds(rows[0].history), [2]);
  assert.deepEqual(evidenceRounds(rows).map((r)=>r.blockers), [[],['Build'],[]]);
  assert.deepEqual(metCount(rows,{criteria_met:0,criteria_total:0}),{met:1,total:1});
  assert.equal(extensionChange({max_iterations:2, iteration:1, active_ms:1000, max_active_ms:900000,criteria_met:1,criteria_total:1},4,20),'+2 iterations · +5 active min');
});

test('schedule policy retains distinct dates and three recipients through JSON round trip', () => {
  const schedule = recoveryOptions('catch_up', 2, '2026-11-01, 2026-11-02\n2026-11-01', './out.md');
  assert.deepEqual(schedule.holidays, ['2026-11-01','2026-11-02']);
  const targets = [{kind:'slack',address:'alerts'}, {kind:'email',address:'a@example.org'}];
  const destination = {type:'telegram',chat_id:'primary',...deliveryOptions(targets,'20:00','09:00',120,3)};
  const task = JSON.parse(JSON.stringify({id:'a',enabled:true,cwd:'/repo',schedule,destination})) as ScheduledTask;
  assert.deepEqual(extraTargets(task.destination), targets);
  assert.equal(addresses(task.destination).length, 3);
  assert.equal(addresses(task.destination)[0].also,undefined);
  task.created_by = 'owner';
  assert.deepEqual(disconnected(task,null,{owner:'owner',verified:false}), ['email']);
  assert.deepEqual(disconnected(task,null,{owner:'other',verified:false}), []);
  assert.equal(task.destination.heartbeat, 3);
  assert.equal(task.destination.max_age_min,120);
  assert.deepEqual(disconnected(task, new Set(['telegram'])),['slack']);
  assert.equal(competitors([task],'/repo/out.md','',null).length,1);
  assert.equal(competitors([task],'/repo/out.md','','a').length,0);
  assert.equal(competitors([task],'  /repo/tmp/../out.md  ','',null).length,1);
  assert.equal(competitors([task],'bar/../../out.md','/repo/tmp',null).length,1);
});

test('report comparisons skip errors, undelivered reports and later deliveries', () => {
  const runs = ['later','current','failed','previous'].map((id) => ({id,delivered:id!=='failed',report_rel:'report.md'} as ScheduledTaskRun));
  assert.equal(previousDelivered(runs,'current')?.id, 'previous');
  assert.equal(previousDelivered(runs,'missing'),undefined);
});

import { addReplay, recordingVersion } from '../src/modules/workflows/goal/flowReplay.ts';
import type { ThreadFlowCheck } from '../src/lib/api/types';

test('recorded behavior reuses the immutable replay and expectation, rejecting unversioned or modified commands', () => {
  const version = 'da'.repeat(32);
  const command = `'/opt/Otto Tools/ottod' cases replay --from '/flow/recording' --digest ${version} --subject 'python3 fast.py'`;
  const check = { run_id: 'flow-1', title: 'Behavior matches', source: 'record', kind: 'command', expect: 'matched 3 of 3 cases', command } as ThreadFlowCheck;
  const fields = emptyFields();
  fields.criteria = addReplay(fields.criteria, check);
  assert.equal(fields.criteria.length, 1);
  assert.equal(addReplay(fields.criteria, check), fields.criteria);
  const criterion = toSpec(fields).criteria[0];
  assert.equal(criterion.command, command);
  assert.equal(criterion.verify,'command');
  assert.match(criterion.text,/matched 3 of 3 cases/);
  assert.equal(recordingVersion(check), version);
  assert.equal(recordingVersion({...check,source:'user'}), null);
  assert.equal(recordingVersion({...check,command:command.replace(version,'')}), null);
  assert.equal(recordingVersion({...check,command:command+' && echo extra'}), null);
});

import { chargedSteps, projectedIncrease } from '../src/modules/workflows/goal/goalEvidence.ts';
import type { WorkflowGraph } from '../src/lib/api/types';

test('goal extension costs include each additional worker and agent checker exactly once per round', () => {
  const graph = {nodes:[{id:'goal',kind:'loop',params:{steps:[
    {kind:'agent_prompt',params:{provider:'claude'}},
    {kind:'agent_prompt',params:{}},
    {kind:'check',params:{criteria:[{verify:'agent'},{verify:'agent'},{verify:'command'}],evaluator:{provider:'claude'}}},
  ]}}]} as WorkflowGraph;
  const steps = chargedSteps(graph,'codex');
  assert.deepEqual(steps,['claude','codex','claude']);
  assert.equal(projectedIncrease(steps,{claude:0.5,codex:1},3),6);
  assert.equal(projectedIncrease(steps,{claude:0.5},3),null);
  assert.equal(projectedIncrease(steps,{claude:0.5,codex:1},0),null);
});

import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const page = new URL('../src/modules/scheduled-tasks/ScheduledTasksPage.svelte',import.meta.url);
test('store-only run confirms once and keeps the saved schedule and current history selection',async()=>{
  const task={id:'t',name:'Report',workspace_id:'w',destination:{type:'email'},enabled:true};
  const answer=deferred<boolean>();
  let confirmations=0;
  const events:string[]=[];
  const ctx=componentFunctions(page,['oneRunLocal'],{
    runningIds:{},expandedId:null,ws:{currentId:'w'},taskCurrent:async()=>true,
    confirmer:{ask:()=>{confirmations++;return answer.promise;}},
    scheduledTasksApi:{runLocal:(id:string)=>events.push('local-'+id)},
    scheduledTasks:{loadRuns:(id:string)=>events.push('history-'+id)},toastError:assert.fail,
  });
  const first=ctx.oneRunLocal(task);
  await ctx.oneRunLocal(task);
  assert.equal(confirmations,1);
  ctx.expandedId='other';
  answer.resolve(true);
  await first;
  assert.equal(ctx.expandedId,'other');
  assert.deepEqual(events,['local-t','history-t']);
  assert.equal(task.destination.type,'email');
  assert.equal(task.enabled,true);
});

test('ownership acceptance shows instructions, then opens the cleared paused task for rebinding',async()=>{
  const task={id:'t',name:'Report',workspace_id:'w',prompt:'Verify output',provider:'codex'};
  const saved={...task,created_by:'new',enabled:false,destination:{type:'none'}};
  const events:string[]=[];
  const ctx=componentFunctions(page,['stewardship'],{
    ws:{currentId:'w'},
    confirmer:{ask:(msg:string)=>{assert.match(msg,/Verify output/);return true;}},
    scheduledTasksApi:{stewardship:async(_:unknown,action:string)=>{events.push(action);return saved;}},
    scheduledTasks:{loadList:(id:string)=>events.push('reload-'+id)},toastError:assert.fail,
    openForm:(value:unknown)=>{assert.equal(value,saved);events.push('rebind');},
  });
  await ctx.stewardship(task,'accept');
  assert.deepEqual(events,['accept','reload-w','rebind']);
});

import type { WorkflowCheckpoint } from '../src/lib/api/types';
test('held goal shows both failing attempts and the return without mixing sibling checks',()=>{
  const fields=emptyFields();
  fields.criteria[0].text='Run tests';
  const rows=criterionRows(fields.criteria,null);
  rows[0].key='goal.1::c1';
  rows[0].history=[1,2,3].map(iteration=>({iteration,met:false}));
  const checkpoints=['patch A','patch B','patch A','different step'].map((evidence,i)=>({
    kind:'check',status:'success',iteration:i===3 ? 3 : i+1,loop_id:'goal',step_index:i===3 ? 2 : 1,
    output:{verdict:'continue',criteria:[{id:'c1',met:false,evidence}]},
  } as WorkflowCheckpoint));
  assert.deepEqual(evidenceRounds(rows,checkpoints).map(r=>r.observations[0].failure),['patch A','patch B','patch A']);
});
