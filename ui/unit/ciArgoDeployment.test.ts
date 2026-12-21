import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { ArgoCdAppDetail, ArgoCdNode, ArgoCdResourceStatus, ArgoCdRollout, ArgoCdTree } from '../src/lib/api/types/argocd.ts';
import { chronology, compareHealth, failures, replicas, resourceId, rollbackRisks, traffic, verify } from '../src/modules/ci/argocd/deployment.ts';
import { drift } from '../src/modules/ci/argocd/drift.ts';
import { nextWindow, scope } from '../src/modules/ci/argocd/syncPlan.ts';
import { byIssue, deploymentNotes, promotion } from '../src/modules/ci/jenkins/env/envModel.ts';
import * as model from '../src/modules/ci/argocd/argoModel.ts';
import * as status from '../src/lib/status.ts';
import { loadSource } from './sourceHarness.ts';

const stg = 'a'.repeat(40), prod = 'b'.repeat(40);
const time = '2026-06-01T10:00:00Z';
const app = (name:string, revision:string): ArgoCdAppDetail => ({
  name, revision, project:'main', images:[], sync:'Synced', health:'Healthy', auto_sync:false,
  destination:{server:'https://example.test'}, history:[], resources:[], conditions:[], external_urls:[],
  sync_policy:{automated:false,prune:false,self_heal:false}, reconciled_at:time,
  last_operation:{phase:'Succeeded',started_at:'2026-06-01T09:59:00Z',finished_at:time, revision,dry_run:false,prune:false,results:[]},
});
const node = (kind:string,name:string,parents:string[]=[]):ArgoCdNode => ({
  kind,name,uid:name,namespace:'shop',parents,version:'v1',images:[],info:[],health:{status:'Healthy'},
});
const resource = (name:string,wave:number):ArgoCdResourceStatus => ({
  kind:'Pod',namespace:'shop',name,wave,version:'v1',hook:false,requires_pruning:false,
});

test('refresh keeps production at bbbbbbb when staging at aaaaaaa moves first', () => {
  const apps = [app('staging',stg), app('production',prod)];
  const key = model.appKey(apps[1]);
  for (const list of [apps, [...apps].reverse()]) {
    const kept = model.landingApp(model.appRows(list,'','all',new Set()),list,key);
    assert.equal(list.find(x=>model.appKey(x)===kept)?.revision,prod);
  }
});

test('two builds with same tag stay separate by digest, unresolved tags never join', () => {
  const desired = ['jenkins','github-actions'].map((provider,i) => {
    const digest = 'sha256:' + String(i).repeat(64);
    return JSON.stringify({metadata:{annotations:{'otto.dev/artifacts':JSON.stringify([{provider,digest,run:String(i),commit:i?prod:stg}])}},
      spec:{template:{spec:{containers:[{image:'demo@'+digest}]}}}});
  });
  const tree: ArgoCdTree = {nodes:[], observations:[0,0,1,null].map((i,j) => ({uid:String(j),available:true,metrics:[],
    containers:[{name:'demo',image:'demo:latest',ready:j!==1,digest:i===null ? null : 'sha256:'+String(i).repeat(64)}]}))};
  const rows = replicas(tree, desired);
  assert.deepEqual(rows.map(g=>[g.pods.size,g.ready.size,g.builds[0]?.provider,g.pinned]),[[2,1,'jenkins',true],[1,1,'github-actions',true],[1,1,undefined,false]]);
});

test('older consumer flagged against live migration before review', () => {
  const obj = (name:string,annotations:Record<string,string>) => JSON.stringify({metadata:{name,annotations}});
  const risk = rollbackRisks([obj('orders',{'otto.dev/schema':'db','otto.dev/generation':'3'})],
    [obj('old-client',{'otto.dev/requires':'{"db":[1,2]}'})]);
  assert.match(risk.join(' '),/old-client.*db.*incompatible.*3/);
  assert.match(rollbackRisks([],[]).join(' '),/manually/);
});

test('accepted sync keeps waiting, fails readiness with owner and earliest wave, only verifies after reconciliation', () => {
  const a = app('prod',prod);
  const pod = node('Pod','web',['owner']);
  const nodes = [node('Deployment','owner'),pod];
  const w = {previous:'old',accepted:Date.now()};
  assert.equal(verify({...w,previous:a.last_operation?.started_at},a,{nodes}).state,'waiting');
  a.resources = [{...resource('api',1),health:'Missing'},resource('web',-3)];
  pod.health = {status:'Degraded',message:'Readiness probe failed'};
  assert.equal(failures(a,nodes)[0].wave,-3);
  const result = verify(w,a,{nodes});
  assert.equal(result.state,'blocked');
  assert.match(result.message,/Deployment\/shop\/owner.*Pod\/shop\/web.*Readiness/);
  pod.health = {status:'Healthy'};
  a.resources = [];
  a.reconciled_at = '2026-05-31T00:00:00Z';
  assert.equal(verify(w,a,{nodes}).state,'waiting');
  a.reconciled_at = time;
  assert.equal(verify(w,a,{nodes}).state,'healthy');
});

test('drift hides only approved generated fields and keeps an overwrite path grouped with its template', () => {
  const make = (uid:string,replicas:number) => JSON.stringify({metadata:{uid,annotations:{'otto.dev/template':'charts/api'}},spec:{replicas}});
  const base = {name:'app',kind:'Deployment',live:make('old',3),desired:make('new',3),hook:false,modified:true};
  const [changed,same] = drift([base,{...base,name:'other',desired:make('new',4)}],true);
  assert.deepEqual(changed.paths,['/spec/replicas']);
  assert.equal(changed.source,same.source);
  assert.equal(same.modified,false);
  assert.equal(drift([base],false)[0].modified,true);
});

test('selective plan excludes hooks and unselected resources, explains pruning and fails closed if selection disappears', () => {
  const rows = [resource('one',0),{...resource('gone',1),requires_pruning:true},{...resource('hook',0),hook:true}];
  const ids = rows.map(resourceId);
  assert.equal(scope(rows,null,false).affected,2);
  assert.equal(scope(rows,ids.slice(0,2),true).affected,2);
  assert.equal(scope(rows,[ids[1]],false).deletions[0].name,'gone');
  assert.equal(scope(rows,[ids[2]],true).valid,false);
  assert.equal(scope(rows,[],true).valid,false);
});

test('next window considers overlapping denies and unknown schedules', () => {
  const allow = {kind:'allow',schedule:'0 11 * * 1-5',duration:'2h',timezone:'UTC'};
  const deny = {...allow,kind:'deny',duration:'30m'};
  assert.equal(nextWindow({assigned:[allow,deny],can_sync:false},Date.parse(time)),Date.parse('2026-06-01T11:30:00Z'));
  assert.equal(nextWindow({assigned:[{...allow,timezone:'unknown'}],can_sync:false}),null);
});

test('stable health and proposed traffic are scoped to the rollout', () => {
  const r:ArgoCdRollout = {name:'pay',namespace:'shop',paused:true,aborted:false,strategy:'canary',actions:[],weight:15,next_weight:45,stable_rs:'a',current_rs:'b'};
  assert.match(traffic(r),/15% → 45%/);
  assert.match(traffic(r,true),/100%/);
  assert.match(compareHealth(r,[node('Rollout','pay'),node('ReplicaSet','pay-a',['pay']),node('ReplicaSet','other-b',['other'])]),/Stable a · Healthy.*current b · unknown/);
});

test('chronology strips names, repositories, usernames and non-SHA revision text', () => {
  const text = chronology([{id:1,revision:'secret',initiated_by:{automated:false,username:'alice'},source:{path:'sensitive'}},{id:0,revision:prod,deployed_at:time}]);
  assert.doesNotMatch(text,/secret|alice|sensitive/);
  assert.match(text,/bbbbbbbbbbbb/);
});

test('separate introduced revision, elapsed promotion, unresolved key and grouped issues', () => {
  const intro = {sha:stg,subject:'rollout',author:'dev',date:time};
  const a = {name:'staging',branch:'main',path:'stg',version_path:'stg/v',version:'v1',introduced:intro};
  const b = {...a,name:'production',introduced:{...intro,sha:prod,date:'2026-06-01T11:30:00Z'},version_note:'Cannot resolve tag'};
  assert.match(promotion(a,b),/1h 30m/);
  assert.equal(promotion(a,{...b,version:'other'}),'');
  assert.match(deploymentNotes([a,b]).join(' '),/Cannot resolve tag.*duplicate version paths/);
  assert.deepEqual(byIssue([{subject:'ABC-1 ABC-1'},{subject:'ABC-1 DEF-2'}]).map(([key,rows])=>[key,rows.length]),[['ABC-1',2],['DEF-2',1]]);
});

test('environment report identifies shared cluster, possibly renamed preset and failed refresh', async () => {
  const links = loadSource(new URL('../src/modules/ci/argocd/argoLinks.ts',import.meta.url), {
    '../../../lib/api/argocd':{argocdApi:{listConnections:async()=>[{id:'live',name:'dev'}],apps:async()=>[app('stage',stg),app('prod',prod)]}},
    '../../../lib/status':status,'./argoModel':model,'./argoOpen.svelte':{},
  });
  const rows = ['stage','prod','old'].map(name=>({name,branch:name,path:'',argocd_app:name}));
  const report = await links.envReport(rows);
  assert.match(report.notes.join(' '),/missing or renamed.*Shared cluster/);
  const down = loadSource(new URL('../src/modules/ci/argocd/argoLinks.ts',import.meta.url), {
    '../../../lib/api/argocd':{argocdApi:{listConnections:async()=>[{id:'down',name:'dev'}],apps:async()=>{throw Error('offline')}}},
    '../../../lib/status':status,'./argoModel':model,'./argoOpen.svelte':{},
  });
  assert.match((await down.envReport(rows)).notes.join(' '),/stage.*incomplete refresh.*prod.*incomplete refresh/);
});

import { runIdentity, hasPush } from '../src/modules/ci/argocd/buildEvidence.ts';
test('CI corroboration requires a provider-scoped build, full digest and push, never a pull', () => {
  const build = {provider:'github-actions' as const,run:'org/app/43',digest:'sha256:'+'e'.repeat(64),commit:prod};
  assert.deepEqual(runIdentity(build),{path:'org/app',number:43});
  assert.equal(runIdentity({...build,run:'../app/43'}),null);
  assert.deepEqual(runIdentity({...build,provider:'jenkins',run:'app/42'}),{path:'app',number:42});
  const part = {kind:'docker_push' as const,lines:[0,1] as [number,number],title:'docker push',data:{digest:build.digest}};
  assert.equal(hasPush([part],build),true);
  assert.equal(hasPush([{...part,title:'docker pull'}],build),false);
  assert.equal(hasPush([part],{...build,digest:'sha256:'+'b'.repeat(64)}),false);
});

test('manual ownership requires an intersecting changed path', () => {
  const managedFields = [{manager:'kubectl-scale',fieldsV1:{'f:spec':{'f:replicas':{}}}}];
  const make = (replicas:number) => JSON.stringify({metadata:{managedFields},spec:{replicas}});
  const row = {kind:'Deployment',name:'web',modified:true,hook:false,live:make(3),desired:make(2)};
  assert.deepEqual(drift([row],true)[0].manual,['kubectl-scale · /spec/replicas']);
  assert.deepEqual(drift([{...row,desired:make(3)}],true)[0].manual,[]);
});

test('promotion elapsed uses the last earlier deployment of the same full revision, even when heads differ', async () => {
  const a = {...app('stage',stg),repo:'repo',history:[
    {revision:prod,id:4,deployed_at:'2026-06-01T11:00:00Z'},
    {revision:prod,id:3,deployed_at:'2026-06-01T09:20:00Z'},
  ]};
  const b = {...app('prod',prod),repo:'repo',history:[{revision:prod,id:7,deployed_at:time}]};
  const links = loadSource(new URL('../src/modules/ci/argocd/argoLinks.ts',import.meta.url), {
    '../../../lib/api/argocd':{argocdApi:{listConnections:async()=>[{id:'live',name:'dev'}],apps:async()=>[a,b],app:async(r:{app:string})=>r.app==='prod'?b:a}},
    '../../../lib/status':status,'./argoModel':model,'./argoOpen.svelte':{},
  });
  const result = await links.promotionHistory('stage','prod');
  assert.deepEqual([result.from,result.to,result.minutes],[3,7,40]);
});

import { decisionRefs } from '../src/modules/ci/argocd/deployment.ts';
test('rollback review traces the decision and includes other services affected by rolling back the producer', () => {
  const schema = (version:number) => JSON.stringify({metadata:{annotations:{'otto.dev/schema':'orders','otto.dev/generation':String(version),'otto.dev/promotion':'OPS-412'}}});
  const peer = JSON.stringify({metadata:{name:'api',annotations:{'otto.dev/requires':'{"orders":[3,4]}'}}});
  assert.match(rollbackRisks([schema(3)],[schema(2)],[peer]).join(' '), /api.*incompatible with target generation 2/);
  assert.deepEqual(decisionRefs([schema(2),peer]),['OPS-412']);
});

test('sync projection observes IANA daylight offsets and expresses the result as an absolute instant', () => {
  const rule = {kind:'allow',schedule:'0 9 * * 1-5',duration:'1h',timezone:'America/New_York'};
  assert.equal(nextWindow({assigned:[rule],can_sync:false},Date.parse(time)),Date.parse('2026-06-01T13:00:00Z'));
});

test('a declared previous name identifies the new app without silently redirecting the old preset', async () => {
  const links = loadSource(new URL('../src/modules/ci/argocd/argoLinks.ts',import.meta.url), {
    '../../../lib/api/argocd':{argocdApi:{listConnections:async()=>[{id:'live',name:'dev'}],apps:async()=>[{...app('new',prod),previous_names:['old']}]}},
    '../../../lib/status':status,'./argoModel':model,'./argoOpen.svelte':{},
  });
  const row = {name:'production',branch:'main',path:'',argocd_app:'old'};
  const report = await links.envReport([row]);
  assert.match(report.notes.join(' '),/old was renamed to new/);
  assert.equal(report.cell(row),null);
});

test('generated-field filtering and refreshed template groups keep the open resource, including same-name rows in another namespace', () => {
  const make = (namespace: string, template: string, changed: boolean) => {
    const state = (uid:string, replicas:number) => JSON.stringify({metadata:{uid,annotations:{'otto.dev/template':template}},spec:{replicas}});
    return {group:'apps',kind:'Deployment',namespace,name:'cart',live:state('a',1),desired:state('b',changed ? 2 : 1),hook:false,modified:true};
  };
  const staging = make('staging','shared',false);
  const production = make('production','shared',true);
  const first = drift([staging,production],false);
  assert.equal(first[0].key,'apps/Deployment/staging/cart');
  const open = new Set([first[0].key]);
  const filtered = drift([staging,production],true);
  assert.deepEqual(filtered.map(row => [row.namespace,open.has(row.key)]),[['production',false],['staging',true]]);
  const refreshed = drift([production,make('staging','base',false)],true);
  assert.deepEqual(refreshed.map(row => [row.source,open.has(row.key)]),[['base',true],['shared',false]]);
});
