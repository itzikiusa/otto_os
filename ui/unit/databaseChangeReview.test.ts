import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { windowTime, capacityGiB, independentOperator, diskHeadroom, latestRehearsal, auditRows, rowImageEstimate, cancellationBoundary, compensation, dependentViews, earliestWindow, impact, importSql, operationalRisks, overlaps, pendingEvents, rejectedRevision, storedRange, syntaxWarnings } from '../src/modules/database/change-review.ts';
import type { ChangeAttempt, ChangeEvent, DatabaseChange } from '../src/lib/api/types';

const component = new URL('../src/modules/database/DatabaseChanges.svelte',import.meta.url);
const script='ALTER TABLE orders ADD active INT;\nALTER TABLE orders ADD verified INT;\nALTER TABLE orders ADD active INT;';
const base = {
  id:'a',status:'approved',revision:4,content_hash:'reviewed',updated_at:'t',title:'Backfill',description:'Preserve existing orders',
  script,targets:[{connection_id:'db',node:'db:shop'}],
} as DatabaseChange;

test('concurrent edit while confirmation is open refuses dispatch, unchanged revision dispatches exactly once',async()=>{
  const calls:unknown[][]=[];
  const state=componentFunctions(component,['execute'],{
    selected:base, error:'', database:{connections:[]},executeMessage:()=>'',confirmer:{ask:async()=>true},
    perform:(_key:string,work:()=>void)=>work(),changesApi:{action:(...args:unknown[])=>calls.push(args)}
  });
  const exec=state.execute();
  state.selected={...base,revision:5};
  await exec;
  assert.deepEqual(calls,[]);
  assert.match(state.error,/updated/);
  const again=state.execute();
  state.selected={...base,revision:5,content_hash:'changed'};
  await again;
  assert.deepEqual(calls,[]);
  state.selected=base;
  await state.execute();
  assert.deepEqual(calls,[['a',4,'execute']]);
});

test('strict UTF-8 round trip preserves BOM, multibyte text and line endings and rejects binary or malformed input',()=>{
  const source='\ufeff-- שלום 👋\r\nSELECT 1;';
  assert.equal(importSql(new TextEncoder().encode(source)),source);
  assert.throws(()=>importSql(Uint8Array.from([0xc2,0])),/UTF-8/);
  assert.throws(()=>importSql(Uint8Array.from([0x41,0])),/encoding/);
});

test('reviewer character ranges stay exact across emoji, mixed line endings and revisions',()=>{
  const sql='-- 👋\r\n-- x\nUPDATE t';
  const normalized=sql.replace('\r\n','\n');
  const start=normalized.indexOf('UPDATE');
  const range=storedRange(sql,start,start+6)!;
  assert.equal(sql.slice(range.start,range.end),'UPDATE');
  assert.equal(storedRange(sql,0,0),null);
  const events=[
    {id:'a',revision:1,action:'created',data:{script:sql}},
    {id:'q',revision:1,action:'question',data:{note:'Why?'}},
    {id:'r',revision:1,action:'rejected',data:{note:'Too broad'}},
    {id:'b',revision:2,action:'revised',data:{script}},
  ] as ChangeEvent[];
  assert.deepEqual(rejectedRevision(events,2),{revision:1,before:sql,reason:'Too broad'});
  assert.deepEqual(pendingEvents(events,'question').map(e=>e.id),['q']);
  events.push({id:'done',revision:2,action:'resolved',data:{event_id:'q'}} as ChangeEvent);
  assert.deepEqual(pendingEvents(events,'question'),[]);
});

test('expected ranges, index writes and commit boundaries follow statements and dialects',()=>{
  const sql="-- expect rows 1..10\nUPDATE orders SET status='where; ok'; CREATE UNIQUE INDEX idx ON orders(id);";
  const mysql=impact(sql,'mysql');
  assert.equal(mysql.length,2);
  assert.deepEqual(mysql[0].expected,{min:1,max:10});
  assert.match(mysql[0].warnings.join(),/No WHERE/);
  assert.match(mysql[1].warnings.join(),/implicitly commit.*block writes/);
  const pg=impact(sql,'postgres');
  assert.match(pg[1].warnings.join(),/blocks writes/);
  assert.doesNotMatch(pg[1].warnings.join(),/implicitly commit/);
  assert.match(impact('CREATE INDEX CONCURRENTLY idx ON orders(id)','postgres')[0].warnings.join(),/allows writes/);
  assert.equal(syntaxWarnings("SELECT 'AUTO_INCREMENT'",'postgres').length,0);
  assert.equal(syntaxWarnings("CREATE TABLE orders (id INT AUTO_INCREMENT)",'postgres').length,1);
  assert.equal(syntaxWarnings('CREATE INDEX CONCURRENTLY idx ON orders(id)','mysql').length,1);
});

test('view candidates, object search and overlapping queue exclude unrelated targets',()=>{
  assert.deepEqual(dependentViews(script,'CREATE VIEW active_orders AS SELECT active FROM orders; CREATE VIEW users_v AS SELECT * FROM users','mysql'),['active_orders']);
  assert.deepEqual(dependentViews('ALTER TABLE orders DROP COLUMN active','CREATE VIEW flagged AS SELECT active FROM orders; CREATE VIEW unaffected AS SELECT id FROM orders; CREATE VIEW all_orders AS SELECT * FROM orders','mysql'),['flagged','all_orders']);
  const other={...base,id:'other' ,script:'DELETE FROM orders WHERE id=1'};
  assert.deepEqual(overlaps(base,[base,other,{...other,id:'gone',status:'cancelled'},{...other,id:'else',targets:[{connection_id:'other',node:'db:shop'}]}],'mysql'),[other]);
});

test('recovery drafts include only verified effects in reverse order as comments',()=>{
  const undo=compensation(script,'postgres',[1,2]);
  assert.equal(undo.split('\n').every(line=>line.startsWith('--')),true);
  assert.ok(undo.indexOf('DROP COLUMN verified')<undo.indexOf('DROP COLUMN active'));
  assert.equal(undo.match(/DROP COLUMN active/g)?.length,1);
  assert.equal(compensation(script,'mysql',[]),'');
  const state=componentFunctions(component,['clone','draft'],{
    selected:base,generation:0,detail:{},title:'',script:'',description:'',targetDb:'',child:'',auth:{me:{id:'u'}},
    executor:'',editing:false,draftTargets:[],connectionId:'db',draftTargetKeys:[],nextDraftTargetKey:1,note:'',error:'',structuredClone,
  });
  state.clone();
  assert.equal(state.detail,null);
  assert.equal(state.script,script);
  assert.match(state.description,/Preserve existing orders.*\n\nSource.*revision 4/);
  assert.equal(state.editing,true);
});

test('earliest common maintenance window and execution boundary are conservative',()=>{
  const times=['2026-01-01T10:00Z','2026-01-01T12:00Z','2026-01-01T11:00Z','2026-01-01T13:00Z'];
  assert.deepEqual(earliestWindow(times,0),{start:Date.parse(times[2]),end:Date.parse(times[1])});
  assert.equal(earliestWindow(times,Date.parse(times[1])),null);
  assert.match(cancellationBoundary([{state:'running',ordinal:1}] as ChangeAttempt[]),/after target 2 finishes/);
  assert.match(cancellationBoundary([{state:'queued',ordinal:0}] as ChangeAttempt[]),/before target 1 starts/);
});

test('credential errors disclose a useful reason without driver details',()=>{
  const state=componentFunctions(component,['credentialFailure'],{});
  const message=state.credentialFailure('native_scope_required: grant authority, user fixture-account secret-value');
  assert.match(message,/privileges/);
  assert.doesNotMatch(message,/fixture-account|secret-value/);
});

test('outstanding risks include open aftercare and unmatched reconciliation',()=>{
  const history=[{id:'a',action:'aftercare',data:{note:'Backfill'}},{id:'r',action:'reconciled',data:{attempt_id:'t'}}] as ChangeEvent[];
  const detail={change:base,attempts:[],history};
  assert.equal(operationalRisks(detail).length,2);
  history.push({id:'c',action:'checked',data:{event_id:'a'}} as ChangeEvent,{id:'v',action:'attested',data:{attempt_id:'t'}} as ChangeEvent);
  assert.deepEqual(operationalRisks(detail),[]);
});

test('history search binds object names only to authorized revision snapshots',()=>{
  const history=[
    {id:'1',revision:1,action:'created',data:{script:'ALTER TABLE inventory ADD active INT'}},
    {id:'2',revision:1,action:'rejected',data:{}},
    {id:'3',revision:2,action:'validated',data:{}},
    {id:'4',revision:4,action:'approved',data:{}},
  ] as ChangeEvent[];
  const detail={change:base,attempts:[],history};
  assert.deepEqual(auditRows(detail,'mysql','INVENTORY').map(r=>r.event.id),['1','2']);
  assert.deepEqual(auditRows(detail,'mysql','orders').map(r=>r.event.id),['4']);
});

test('log estimate scales measured row bytes to validated counts and refuses unmeasured values',()=>{
  const result={statement:1,affected:2,lock_us:42,row_bytes:100,failure:null};
  assert.equal(rowImageEstimate([result],['10','20']),3000);
  assert.equal(rowImageEstimate([{...result,affected:0}],['10']),null);
  assert.equal(rowImageEstimate([{...result,failure:'conflict'}],['10']),null);
  assert.equal(rowImageEstimate([result],['9007199254740993']),null);
});


test('show the latest saved fixture checks only on the reviewed revision',()=>{
  const observations=[
    {statement:1,verified:true,affected:10,lock_us:145},
    {statement:2,verified:true,affected:0,lock_us:88},
    {statement:3,verified:null,affected:null,lock_us:60,failure:'Column already exists.'},
  ];
  const history=[{id:'r',revision:4,action:'rehearsed',data:{observations}}] as ChangeEvent[];
  assert.deepEqual(latestRehearsal({history,change:base,attempts:[]})?.observations,observations);
  assert.equal(latestRehearsal({history,change:{...base,revision:5},attempts:[]}),undefined);
});

test('view consumers include indirect dependencies regardless of definition order',()=>{
  const sql='ALTER TABLE orders DROP COLUMN active';
  const catalog='CREATE VIEW active_summary AS SELECT * FROM flagged; CREATE VIEW unaffected AS SELECT id FROM orders; CREATE VIEW flagged AS SELECT active FROM public.orders;';
  assert.deepEqual(dependentViews(sql,catalog,'postgres'),['flagged','active_summary']);
});

test('evidence before reconciliation cannot clear the subsequent review requirement',()=>{
  const history=[
    {id:'old',action:'attested',data:{attempt_id:'t'}},
    {id:'after',action:'aftercare',data:{note:'Verify replication'}},
    {id:'r',action:'reconciled',data:{attempt_id:'t'}},
    {id:'other',action:'attested',data:{attempt_id:'different'}},
  ] as ChangeEvent[];
  const detail={change:base,attempts:[],history};
  assert.equal(operationalRisks(detail).length,2);
  history.push({id:'c',action:'checked',data:{event_id:'after',note:'Replica has 10 rows'}} as ChangeEvent);
  assert.deepEqual(operationalRisks(detail),['Reconciliation still needs independent verification']);
  history.push({id:'v',action:'attested',data:{attempt_id:'t',note:'Verified postconditions'}} as ChangeEvent);
  assert.deepEqual(operationalRisks(detail),[]);
});

test('legacy polling notifies only the author on unlock and defers to persisted notices on new daemons',async()=>{
  const calls:string[]=[];
  let next={change:{...base,author_id:'me'},target_locked:false} as {change:DatabaseChange;target_locked:boolean;overlaps?:unknown[]};
  const state=componentFunctions(component,['refresh'],{
    selected:base,generation:0,loading:false,changes:[base],connectionId:'db',loadError:'',note:'',editing:false,
    changesApi:{list:async()=>[base],get:async()=>next},detail:{target_locked:true},auth:{me:{id:'me'}},
    toasts:{info:(title:string)=>calls.push(title)},loadCapabilities:async()=>{},
  });
  await state.refresh();
  await state.refresh();
  assert.deepEqual(calls,['Database target available']);
  state.detail={target_locked:true};
  next={...next,overlaps:[]};
  await state.refresh();
  assert.equal(calls.length,1);
  state.detail={target_locked:true};
  next={change:{...base,author_id:'other'},target_locked:false};
  await state.refresh();
  assert.equal(calls.length,1);
});

test('disk estimate handles space, exact fit, shortfall, empty and unrepresentable inputs',()=>{
  assert.deepEqual(diskHeadroom(2,3.5),{bytes:1.5*2**30,warning:false,shortfall:false});
  assert.deepEqual(diskHeadroom(2,2),{bytes:0,warning:true,shortfall:false});
  assert.deepEqual(diskHeadroom(2,0),{bytes:2*2**30,warning:true,shortfall:true});
  for(const value of [undefined,NaN,Infinity,-Infinity,-1,Number.MAX_VALUE]){
    assert.equal(diskHeadroom(value,3),null);
    assert.equal(diskHeadroom(1,value),null);
  }
});

test('an operator cannot attest their own claim, reconciliation or impersonated work',()=>{
  const detail={change:{...base,author_id:'author',real_author_id:'origin',executor_id:'exec'},attempts:[],history:[
    {action:'claimed',actor_id:'exec',real_actor_id:'admin'},
    {action:'reconciled',actor_id:'first',real_actor_id:'second'},
  ] as ChangeEvent[]};
  for(const involved of ['author','origin','exec','admin','first','second']){
    assert.equal(independentOperator(detail,involved,'other'),false);
    assert.equal(independentOperator(detail,'other',involved),false);
  }
  assert.equal(independentOperator(detail,'independent','other'),true);
  assert.equal(independentOperator({...detail,history:[]},'independent','other'),false);
});

test('maintenance intervals name the month across US and UK locale preferences',()=>{
  const time=new Date(2035,4,2,11,0).getTime();
  for (const locale of ['en-US','en-GB']) {
    const display=windowTime(time,locale);
    assert.match(display,/May/);
    assert.match(display,/2035/);
    assert.match(display,/11:00/);
  }
});

test('copy headroom keeps the input GiB unit for shortfall, fractional space and ties',()=>{
  for(const [size,free,text] of [[10,8,'2 GiB'],[8,9.5,'1.5 GiB'],[8,8,'0 GiB']] as const) {
    const headroom=diskHeadroom(size,free)!;
    assert.equal(capacityGiB(headroom.bytes,'en-US'),text);
  }
});
