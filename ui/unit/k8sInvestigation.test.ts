import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import * as evidence from '../src/modules/kubernetes/investigation.ts';
import { parseLogLine, lineText } from '../src/modules/kubernetes/logRing.ts';

const drawer = new URL('../src/modules/kubernetes/Investigation.svelte', import.meta.url);
const timestamp = '2026-11-30T01:00:00Z';
const source = { clusterId:'alpha', ns:'shop', kind:'deployments', name:'api' };
const scopes = [source, {...source, ns:'ops'}, {...source, clusterId:'beta'}];
const sample = (scope: typeof source, uid: string) => ({
  metadata: { name: 'api-0', uid, namespace:scope.ns, labels:{'config-revision':uid} },
  spec: { nodeName:'node1', containers:[{name:'api',image:'mirror.local:5000/api:v2',
    resources:{requests:{cpu:'250m',memory:'64Mi'}}, livenessProbe:{failureThreshold:2}, readinessProbe:{} }] },
  status:{ reason:'Evicted', message:'memory', conditions:[{type:'Ready', status:'True', lastTransitionTime:'2026-11-30T01:00:25Z'}],
    containerStatuses:[{name:'api', restartCount:uid === 'old' ? 4 : 1, state:{running:{startedAt:timestamp},waiting:{reason:'ImagePullBackOff'}},
      lastState:{terminated:{reason:'Error',exitCode:1,finishedAt:timestamp}}}] },
});
const event = {type:'Warning',reason:'FailedScheduling',message:'0/1 nodes, insufficient cpu',count:2,first_seen:timestamp,last_seen:'2026-11-30T01:01:00Z'};

for (const scope of scopes) {
  const identity = evidence.scopeKey(scope);
  test(`${identity} refresh retains the matching UID, rejects racing logs and keeps probe evidence`, async () => {
    let uid = 'old', replace = false;
    const trace: string[] = [];
    const d = componentFunctions(drawer, ['capture'], {
      ...evidence, ...scope, target:{}, canLogs:true, selector:'app=api', entries:[], busy:false, summary:[], captured:'', gaps:[],
      previousRestarts:new Map(), signal:new AbortController().signal, dropped:0,
      loadErrorText:String, STREAM_ERROR_PREFIX:'ERROR:',
      fetchResourceSections: async (clusterId:string, kind:string, ns:string, name:string) => {
        trace.push(evidence.scopeKey({clusterId,ns,kind,name}));
        if (kind === 'deployments') return { manifest:{metadata:{uid:'control'}}, events:[{...event,reason:'ScalingReplicaSet'}]};
        return {manifest:sample(scope, uid),events:[event,{...event,reason:'Unhealthy',message:'Liveness probe failed'}]};
      },
      k8sApi:{
        resources: async (cluster:string, kind:string, opts:{ns:string}) => {
          assert.equal(cluster, scope.clusterId);
          assert.equal(opts.ns,scope.ns);
          assert.equal(kind,'pods');
          return {items:[{name:'api-0',namespace:opts.ns,extra:{uid,pod_ready:'False'},labels:{'config-revision':uid}},
            {name:'api-0',namespace:'unrelated',extra:{uid:'wrong',pod_ready:'True'}}]};
        },
        nodes:async () => ({nodes:[{name:'node1',pressure:['MemoryPressure']}]}),
      },
      followLogs:async (cluster:string, ns:string, name:string, opts:{previous:boolean}, emit:(text:string)=>void) => {
        assert.equal(cluster,scope.clusterId);
        assert.equal(ns,scope.ns);
        assert.equal(opts.previous,true);
        emit(`${timestamp} ${identity} ${uid}\n`);
        if (replace) uid='newer';
      },
    });
    await d.capture();
    assert.equal(trace[0],identity);
    assert.match(d.summary.join(' '),/0\/1 matching pods ready.*MemoryPressure/);
    assert.equal(d.entries.filter((e:evidence.Entry)=>e.log)[0].uid, 'old');
    uid='new';
    await d.capture();
    assert.match(d.summary.join(' '),/old · lifetime restarts 4 → —.*new · lifetime restarts — → 1/);
    const logEntries = d.entries.filter((e:evidence.Entry)=>e.log) as evidence.Entry[];
    assert.deepEqual([...logEntries.map(e=>e.uid)],['old','new']);
    assert.ok(logEntries.every(e=>e.message.includes(identity)));
    assert.match(d.entries.map((e:evidence.Entry)=>e.message).join(' '),/ScalingReplicaSet.*FailedScheduling.*Liveness probe/);
    replace=true;
    uid='racing';
    await d.capture();
    assert.match(d.gaps.join(' '),/Discarded unverified/);
    assert.ok(d.entries.every((e:evidence.Entry)=>!e.log || e.uid !== 'racing'));
    d.canLogs=false;
    await d.capture();
    assert.equal(d.entries.filter((e:evidence.Entry)=>e.log).length,0);
    assert.match(d.gaps.join(' '),/not authorized/);
  });
}

test('one ready replica and zero disruptions require explicit risk review before dispatch', async () => {
  const order:string[]=[];
  const actions = loadSource(new URL('../src/modules/kubernetes/actions.ts', import.meta.url), {
    '../../lib/api/k8s': { k8sApi:{
      availability: async (id:string, kind:string, ns:string) => {
        order.push(id + '/' + ns);
        return {manifest:{status:{readyReplicas:1}},budgets:[{name:'guard',allowed:0,required:1}]};
      },
      action:async () => {order.push('sent');return {ok:true};},
    } },
    '../../lib/confirmProd': {isProdEnv:()=>false,confirmProd:async ({what}:{what:string})=>{order.push(what);return false;}},
    '../../lib/toast.svelte':{}, '../../lib/stores/k8s.svelte':{k8s:{clusters:[]}},
    './k8s-util': {kindDef:()=>({singular:'Deployment'})}, '../../lib/k8s/actions':loadSource(new URL('../src/lib/k8s/actions.ts', import.meta.url), {
      '../confirm.svelte':{}, '../toast.svelte':{},
    }), '../../lib/toastError':{},
  });
  for (const s of scopes) {
    order.length = 0;
    await actions.runAction(s.clusterId,s.kind,{name:s.name,namespace:s.ns},{id:'restart',label:'Restart'});
    assert.equal(order[0],s.clusterId+'/'+s.ns);
    assert.match(order[1],/Outage possible.*1 ready.*guard allows 0 disruptions/);
    assert.equal(order.length,2);
  }
});

test('recorded scopes stay distinct, request peaks require uninterrupted samples and scheduling diagnostics include the registry', () => {
  assert.equal(new Set(scopes.map(evidence.scopeKey)).size,3);
  const m=sample(source,'new');
  assert.equal(evidence.requests(m,'memory'),64*1024*1024);
  assert.equal(evidence.requests(m,'cpu'),250);
  const history = {metric:'cpu_millis',kind:'gauge' as const,step_secs:60,points:[320,950,330,100].map((v,i)=>({v,t:new Date(Date.parse(timestamp)+60000*i).toISOString()}))};
  assert.equal(evidence.sustained(history,timestamp),320);
  history.points.splice(1,1);
  assert.equal(evidence.sustained(history,timestamp),null);
  assert.match(evidence.diagnostics(m).join(' '),/api · ImagePullBackOff.*mirror.local:5000.*Readiness.*21s.*25.0s.*Liveness.*11s/);
  assert.match(evidence.diagnostics({spec:{template:{spec:{nodeSelector:{pool:'fast'}}}}}).join(' '),/nodeSelector.*fast/);
  const cpu={type:'Resource',resource:{name:'cpu',current:{averageUtilization:95}}};
  assert.match(evidence.diagnostics({status:{currentReplicas:2,desiredReplicas:3,currentMetrics:[cpu]},spec:{metrics:[{type:'Resource',resource:{name:'cpu',target:{averageUtilization:80}}}]}}).join(' '),/2 current → 3 desired.*95.*80/);
});

test('event grouping, skew and attributed replica timestamps disclose missing overlap', () => {
  const later = '2026-11-30T01:02:00Z';
  const grouped=evidence.groupEvents([{...event,first_seen:event.last_seen,last_seen:later},event]);
  assert.equal(grouped.length,1);
  assert.equal(grouped[0].count,4);
  assert.equal(grouped[0].first_seen,timestamp);
  assert.equal(grouped[0].last_seen,later);
  assert.match(evidence.skew(null,later,Date.parse(timestamp)),/120s ahead/);
  const line=parseLogLine(`[pod/api-0/sidecar] ${later} ready`,true);
  assert.equal(line.pod,'api-0');
  assert.equal(line.ctr,'sidecar');
  const first=evidence.logTimestamp(lineText(line))!;
  assert.match(evidence.gapNotice(Date.parse(timestamp),first,line.pod),/api-0.*rotation/);
  assert.equal(evidence.gapNotice(first,first,line.pod),'');
});

test('rejected watch validators retry once with the same namespace and cluster', async () => {
  class ApiError extends Error { status=410; }
  const calls:string[]=[];
  const {k8sApi}=loadSource(new URL('../src/lib/api/k8s.ts', import.meta.url), {
    './client': {ApiError,api:{getConditional:async (url:string, token:string|null)=>{
      calls.push(url);
      if(token) throw new ApiError();
      return {data:{items:[]}};
    }}},
  });
  for (const s of scopes) {
    calls.length=0;
    await k8sApi.resourcesIfChanged(s.clusterId,s.kind,{ns:s.ns},'old');
    assert.equal(calls.length,2);
    assert.equal(calls[1],calls[0]);
    assert.ok(calls[0].includes('/'+s.clusterId+'/') && calls[0].includes('ns='+s.ns));
  }
});

test('the same-name Argo application opens only for the verified destination and revision', async () => {
  for (const s of scopes) {
    const opened:string[]=[];
    let revision = 'other';
    let destination = s.ns;
    let server = 'https://kubernetes.default.svc';
    let appName = 'api';
    let history:unknown[] = [];
    const d=componentFunctions(drawer,['openRevision'], {
      ...s,app:'api',gitRevision:'abc',appNamespace:'argocd',appError:'',revisionLookup:0,revisionView:null,
      target:{metadata:{uid:'target',name:s.name,namespace:s.ns}},signal:new AbortController().signal,
      fetchResourceSections:async (id:string,kind:string,ns:string,name:string)=>{
        assert.equal(id,s.clusterId);
        assert.equal(ns,'argocd');
        return {metadata:{uid:'app',name:appName,namespace:ns},status:{sync:{revision},history},spec:{destination:{namespace:destination,server}}};
      },loadErrorText:String,onopenresource:(kind:string,ns:string,name:string)=>opened.push([kind,ns,name].join('/')),
    });
    // The endpoint wraps the manifest.
    const fetch=d.fetchResourceSections;
    d.fetchResourceSections=async (...args:unknown[])=>({manifest:await fetch(...args)});
    await d.openRevision();
    assert.match(d.appError,/No exact match/);
    history=[{id:2,revision:'abcd'},{id:4,revisions:['x','abc']},{id:1,revision:'abc'}];
    await d.openRevision();
    assert.deepEqual([...d.revisionView.deployments.map((r:{id:number})=>r.id)],[4,1]);
    server='https://other.invalid';
    await d.openRevision();
    assert.equal(d.revisionView,null);
    assert.match(d.appError,/destination/);
    server='https://kubernetes.default.svc';
    appName='other';
    await d.openRevision();
    assert.equal(d.revisionView,null);
    assert.match(d.appError,/identity/);
    appName='api';
    revision='abc';
    destination='unrelated';
    await d.openRevision();
    assert.equal(opened.length,0);
    destination=s.ns;
    await d.openRevision();
    assert.deepEqual(opened,['applications/argocd/api']);
  }
});

test('maintenance holds the signed-in target through refresh, expiry, permission denial and cluster changes', async () => {
  for (const s of scopes) {
    const row={namespace:s.ns,kind:'deployment',workload:s.name,maintenance_until:0};
    const trace:string[]=[];
    let menu:any[]=[];
    const view=componentFunctions(new URL('../src/modules/kubernetes/monitor/MonitorCluster.svelte', import.meta.url), ['rowMenu','setMaintenance'], {
      canEdit:true,changingMaintenance:false,rows:[row],cluster:{id:s.clusterId},ctxMenu:{show:(_:unknown,items:any[])=>menu=items},
      toasts:{success:()=>{},error:()=>{}},loadErrorText:String,
      k8sApi:{monitorMaintenance:async (id:string,target:typeof row,mute:boolean)=>{
        trace.push([id,target.namespace,target.kind,target.workload,mute].join('/'));
      }},
      loadWorkloads:async()=>{trace.push('refreshed');},
    });
    const show=()=>view.rowMenu({preventDefault(){}},row);
    show();
    assert.match(menu[1].label,/30 minutes/);
    await view.setMaintenance(s.clusterId,row,true);
    row.maintenance_until=Date.now()/1000+1800;
    show();
    assert.match(menu[1].label,/Resume/);
    await view.setMaintenance(s.clusterId,row,false);
    row.maintenance_until=Date.now()/1000-1;
    show();
    assert.match(menu[1].label,/30 minutes/);
    view.canEdit=false;
    show();
    assert.equal(menu[1].disabled,true);
    await view.setMaintenance(s.clusterId,row,true);
    view.canEdit=true;
    view.cluster.id='elsewhere';
    await view.setMaintenance(s.clusterId,row,true);
    const key=[s.clusterId,s.ns,'deployment',s.name].join('/');
    assert.deepEqual(trace,[key+'/true','refreshed',key+'/false','refreshed']);
  }
});

test('three repeated probe tests hold the selected cluster, namespace and pod', async () => {
  for (const s of scopes) {
    const trace:string[]=[];
    const view=componentFunctions(new URL('../src/modules/kubernetes/monitor/MonitorSettings.svelte', import.meta.url),['runTest'],{
      saving:false,toggling:false,testBusy:false,testOpen:true,cfg:null,repeat:true,trials:[],cluster:{id:s.clusterId},
      testPod:'api-0',testNamespace:s.ns,loadGeneration:1,testError:'',testResult:null,loadErrorText:String,
      k8sApi:{monitorTest:async(id:string,{ns,pod}:{ns:string;pod:string})=>{
        trace.push([id,ns,pod].join('/'));
        return {namespace:ns,pod,probes:[{name:'ready',ms:5,bytes:12,failed_fields:trace.length===2?['service.uptime']:[]}]};
      }},
    });
    await view.runTest();
    assert.deepEqual(trace,Array(3).fill([s.clusterId,s.ns,'api-0'].join('/')));
    assert.equal(view.trials[1].probes[0].failed_fields[0],'service.uptime');
    assert.equal(view.trials[2].probes[0].bytes,12);
  }
});

test('bookmark includes both replicas at the minute limits and excludes older entries', () => {
  const center=Date.parse(timestamp);
  const entries=[-61000,-60000,60000,61000].map((offset,i)=>({uid:String(i),source:'replica-'+i,message:'event',at:new Date(center+offset).toISOString()}));
  assert.deepEqual(entries.filter(e=>evidence.inBookmark(e,center)).map(e=>e.uid),['1','2']);
  assert.equal(entries.filter(e=>evidence.inBookmark(e,null)).length,4);
});

test('mixed revisions are identified only inside the selected namespace', () => {
  const pod = (namespace:string, revision:string)=>({namespace, labels:{'config-revision':revision},extra:{pod_ready:'True'}} as any);
  const rows=[pod('shop','r1'),pod('ops','r2'),pod('shop','r2')];
  assert.ok(evidence.replicaSummary(rows,'shop').includes('Mixed revisions'));
  assert.ok(!evidence.replicaSummary(rows,'ops').includes('Mixed revisions'));
});

test('exec warns on a successful same-cluster namespace change and isolates rejected or unrelated attempts', () => {
  const execNamespaces = new Map<string,string>();
  const open = (scope:typeof source) => {
    const view = componentFunctions(new URL('../src/modules/kubernetes/ExecView.svelte', import.meta.url),
      ['shellScope','namespaceChange','rememberNamespace'], {
        ...scope, pod:'api-0', auth:{me:{id:'me'}},ws:{currentId:'dev'},execNamespaces,canExec:true,sessionId:null,
      });
    view.execKey = view.shellScope();
    view.attachedScope = JSON.stringify([view.execKey, view.ns]);
    return view;
  };
  const first=open(scopes[0]);
  first.rememberNamespace();
  assert.equal(open(scopes[1]).namespaceChange(),undefined);
  first.sessionId='s1';
  first.rememberNamespace();
  const second=open(scopes[1]);
  assert.equal(second.namespaceChange(),'shop');
  assert.equal(open(scopes[0]).namespaceChange(),undefined);
  second.sessionId='s2';
  second.rememberNamespace();
  assert.equal(open(scopes[0]).namespaceChange(),'ops');
  assert.equal(open(scopes[2]).namespaceChange(),undefined);
  first.ws.currentId='other';
  assert.equal(first.namespaceChange(),undefined);
});

test('k9s explains its cluster scope even from a single namespace', () => {
  const menu=loadSource(new URL('../src/modules/kubernetes/k9sLaunch.ts', import.meta.url), {
    '../../lib/confirmProd':{isProdEnv:(value:string)=>value==='prod'},
    '../../lib/contextmenu.svelte':{},'./k8s-util':{},
  });
  for (const s of scopes) {
    for (const environment of ['prod','dev']) {
      const items=menu.k9sModeItems({id:s.clusterId,name:s.clusterId,environment},()=>{});
      for (const item of items) assert.match(item.label,/cluster-wide/);
    }
  }
});

test('provider expiration and inferred renewals remain distinct through fresh reads in all recorded scopes', async () => {
  const at=Date.parse(timestamp);
  const values = new Map(scopes.map((s,i)=>[evidence.scopeKey(s), {credential_expires_at:at/1000+[120,3600,0][i]}]));
  for (const s of scopes) {
    const key=evidence.scopeKey(s);
    const read=()=>evidence.accessWarning(values.get(key),at);
    assert.match(read(),s.ns==='ops'?/^$/:s.clusterId==='beta'?/expired/:/expires at/);
    values.set(key,{credential_expires_at:at/1000+3600});
    assert.equal(read(),'');
  }
  assert.equal(evidence.accessWarning({},at),'');
  assert.match(evidence.accessWarning({renew_at:at/1000+180},at),/did not report expiry/);
});
