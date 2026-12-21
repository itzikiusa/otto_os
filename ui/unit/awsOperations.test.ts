import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import type { AwsAccount, S3ObjectHead } from '../src/lib/api/types/aws';
import { expiryWarning, fifoIssue, inventory, moveProgress, redriveThreshold, restoreStatus, retention, revisions, sqlPosition, targetLabel, validMessageDelay, stoppedAttachments } from '../src/modules/aws/operations.ts';
import { findMatchingK8sCluster } from '../src/modules/aws/crossLinks.ts';

const path = (file: string) => new URL('../src/modules/aws/' + file, import.meta.url);
const accounts = ['eu-west-1','us-east-1'].map((region, i) => ({
  id: 'account-' + i, name: i ? 'Production' : 'Staging', region,
  environment: i ? 'prod' : 'staging', auth_mode: 'profile', profile: 'private-config', endpoint_url: 'private-endpoint',
  identity: { account: 'private-' + i, arn: 'private-role-' + i, user_id: 'private-id' },
  session: { source: 'credentials', refreshable: false, expires_at: '2026-01-01T00:05:00Z' },
  target_revision: 'revision-' + i, principal_revision: 'principal-' + i,
  created_at: '', updated_at: '', created_by: 'private-creator',
} as AwsAccount));

test('AWS same-name EC2 action retains the approved account, role, revision and region across navigation', async () => {
  const calls: unknown[][] = [];
  for (const [i, account] of accounts.entries()) {
    const c = componentFunctions(path('Ec2View.svelte'), ['act'], {
      account, rowRegion: () => account.region, busy: {}, load() {}, resourceAccess: { can: () => true },
      awsApi: { ec2Action: (...args: unknown[]) => { calls.push(args); return {}; } },
      toastError: assert.fail, toasts: { success() {} },
      confirmProd({ where }: { where: string }) {
        assert.ok(where.includes(account.identity!.arn));
        return true;
      },
    });
    const pending = c.act({ name: 'orders', instance_id: 'i-123' }, 'stop');
    c.account = accounts[1-i];
    await pending;
    assert.deepEqual(calls[i], [account.id, 'i-123', 'stop', account.region, account.target_revision]);
  }
});

test('AWS regional permission comparison retains both selected account and default region', async () => {
  for (const [i, account] of accounts.entries()) {
    const calls: string[][] = [];
    const region = accounts[1-i].region;
    const c = componentFunctions(path('CompareRegions.svelte'), ['compare'], {
      account, region, error: '', pair: null, loading: false,
      awsApi: { permissionsIn: (id: string, rg: string) => { calls.push([id, rg]); return { services: { sqs: rg === region ? 'denied' : 'allowed' } }; } },
    });
    await c.compare();
    assert.deepEqual(calls, [[account.id, account.region], [account.id, region]]);
    assert.equal(c.pair[0].services.sqs, 'allowed');
    assert.equal(c.pair[1].services.sqs, 'denied');
    assert.equal(c.account.region, account.region);
  }
});

test('AWS inventory keeps aliases and no configuration, identity or session material', () => {
  assert.deepEqual(inventory(accounts).map(a => a.alias), ['Staging', 'Production']);
  assert.doesNotMatch(JSON.stringify(inventory(accounts)), /private|revision-|principal-|2026-/);
  assert.match(expiryWarning(accounts[0], 6, Date.parse('2026-01-01T00:00:00Z')), /5 min/);
  assert.equal(expiryWarning(accounts[0], 2, Date.parse('2026-01-01T00:00:00Z')), '');
});

test('SQS FIFO, retention, threshold and unknown totals do not assume service defaults', () => {
  assert.ok(fifoIssue('a', ''));
  assert.ok(fifoIssue('a', 'b'.repeat(129)));
  assert.ok(fifoIssue(' ', 'valid'));
  assert.equal(fifoIssue('a', '', 'true'), '');
  assert.equal(fifoIssue('a', 'unique'), '');
  assert.match(retention('10000','100',90000), /80%/);
  assert.match(redriveThreshold('{"maxReceiveCount":4}'), /4 receives/);
  assert.equal(redriveThreshold('bad'), '');
  assert.match(moveProgress({ moved: 3, total: 10 }), /7 remaining/);
  assert.match(moveProgress({ moved: 3, total: null }), /unknown remaining/);
});

test('SQS redrive starts at a bounded rate then stops exactly the active task in each region', async () => {
  for (const account of accounts) {
    const calls: unknown[][] = [];
    const source = `arn:aws:sqs:${account.region}:123:orders`;
    const c = componentFunctions(path('RedriveMonitor.svelte'), ['start','stop'], {
      account, source, region: account.region, rate: 2, validRate: true, destination: '',
      starting: false, stopping: false, started: '', warning: '', reload: 0, targetLabel, onsettled() {},
      toasts: { success() {} }, toastError: assert.fail, confirmProd: () => true,
      awsApi: {
        sqsRedrive: (...args: unknown[]) => { calls.push(args); return { task_handle: 'active' }; },
        sqsStop: (...args: unknown[]) => { calls.push(args); return 3; },
      },
    });
    await c.start();
    assert.equal((calls[0][1] as { rate: number }).rate, 2);
    await c.stop(c.started);
    assert.deepEqual(calls[1], [account.id, source, 'active', account.region, account.target_revision]);
  }
});

test('Athena SQL errors map into a selected range only when the executed text is unambiguous', () => {
  const q = 'select *\nfrom broken';
  assert.deepEqual(sqlPosition('line 2:6: invalid', q, 'previous;\n' + q), { line: 3, col: 6 });
  assert.deepEqual(sqlPosition('line 1:2', q, '  ' + q), { line: 1, col: 4 });
  assert.equal(sqlPosition('line 2:6', q, q + q), null);
  assert.equal(sqlPosition('line 2:6', q, 'edited'), null);
  const r = revisions([{query:q,data_scanned_bytes:20},{query:'other'},{query:q,data_scanned_bytes:10}]);
  assert.deepEqual(r.get(q), { number: 1, bytes: 30, measured: 2, runs: 2 });
  assert.equal(r.get('other')?.measured, 0);
});

test('S3 distinguishes online, restoring and restored metadata', () => {
  const head = { storage_class: 'DEEP_ARCHIVE' } as S3ObjectHead;
  assert.equal(restoreStatus(head), 'Restore required');
  assert.equal(restoreStatus({...head,restore:'ongoing-request="true"'}), 'Restore in progress');
  assert.equal(restoreStatus({...head,restore:'ongoing-request="false"'}), 'Restored');
  assert.equal(restoreStatus({...head,storage_class:'STANDARD'}), 'Online');
});

test('EKS and CloudWatch distinguish equal names across accounts while timestamps stay UTC', () => {
  const clusters = accounts.map(a => ({ id:a.id, name:'orders', source:'eks', aws_account_id:a.id,
    params:{ eks_region:a.region, eks_cluster:'orders', eks_principal:a.principal_revision } }));
  for (const [i,a] of accounts.entries()) {
    const c = componentFunctions(path('EksView.svelte'), ['changedPrincipal'], {account:a});
    assert.equal(c.changedPrincipal(clusters[i]), false);
    assert.equal(c.changedPrincipal(clusters[1-i]), true);
    assert.equal(findMatchingK8sCluster({ name:'orders' },a.id,a.region,clusters)?.id, a.id);
    assert.equal(findMatchingK8sCluster({ name:'orders' },a.id,accounts[1-i].region,clusters), null);
  }
  const { fmtLogTimestamp } = loadSource(path('util.ts'), {
    '../../lib/metric-format': {}, '../../lib/stores/now.svelte': {}, '../../lib/tabKeys': {},
  });
  assert.equal(fmtLogTimestamp(Date.parse('2026-01-01T03:00:00+03:00')), '2026-01-01 00:00:00.000');
});

import { observeScans, readSaved, saveRevision, savedScope } from '../src/modules/aws/athenaSaved.ts';
test('Athena saved revisions keep distinct measured scans across reloads and region changes', () => {
  const sql = 'select * from orders';
  const [a,b] = accounts;
  const scope = savedScope('user', a.id, a.region, 'primary');
  assert.notEqual(scope, savedScope('user', b.id, b.region, 'primary'));
  assert.notEqual(scope, savedScope('user', a.id, b.region, 'primary'));
  assert.notEqual(scope, savedScope('user', a.id, a.region, 'secondary'));
  const first = saveRevision([], 'Orders', sql);
  assert.equal(saveRevision(first, 'Orders', sql), first);
  const second = saveRevision(first, 'Orders', sql+' limit 1');
  const runs = [sql,sql,sql+' limit 1'].map((query,i) => ({
    query, id:'run-'+i, state:'SUCCEEDED' as const, data_scanned_bytes:[50,30,0][i], submitted_at:'',
  }));
  const stored = JSON.stringify(observeScans(second,runs));
  const restored = observeScans(readSaved(stored), [runs[0], {...runs[1], state:'RUNNING'}]);
  assert.deepEqual(restored.map(s => [s.revision, s.runs.length, s.runs.reduce((n,r) => n+r.bytes,0)]), [[2,1,0],[1,2,80]]);
  assert.deepEqual(readSaved('[null,{}]'), []);
});

test('S3 visible selections count only the checked objects under the current prefix', () => {
  const c = componentFunctions(path('S3Browser.svelte'), ['toggleObject','selectionTotals'], {
    rowsShown: [{kind:'file',key:'orders/a',obj:{size:5}}, {kind:'file',key:'orders/b',obj:{size:7}}, {kind:'prefix',key:'orders/logs/'}],
    checked: new Set(),
  });
  for (const key of ['orders/a','orders/b','orders/logs/','hidden/c']) c.toggleObject(key);
  assert.equal(c.selectionTotals().count, 2);
  assert.equal(c.selectionTotals().bytes, 12);
  c.toggleObject('orders/a');
  assert.equal(c.selectionTotals().bytes, 7);
  c.rowsShown = [];
  assert.equal(c.selectionTotals().count, 0);
});

test('S3 download reads fresh archive metadata before confirmation in both accounts', async () => {
  for (const account of accounts) {
    const warnings: string[] = [], prompts: string[] = [];
    const head: Partial<S3ObjectHead> = { size: 8, storage_class:'DEEP_ARCHIVE', restore:'' };
    const reasons: string[] = [];
    const {downloadObject} = loadSource(path('s3Download.ts'), {
      '../../lib/stores/auth.svelte': {}, '../../lib/toastError': {toastError:assert.fail},
      '../../lib/toast.svelte':{toasts:{warn:(text:string,detail:string)=>{warnings.push(text); reasons.push(detail)}}},
      '../../lib/external':{}, '../../lib/api/aws': {awsApi:{s3Head(id:string,bucket:string,key:string) {
        assert.deepEqual([id,bucket,key],[account.id,'orders','same']);
        return head;
      }}},
      '../../lib/confirmProd': {confirmProd({what}:{what:string}){prompts.push(what); return false;}},
      './s3Model':{}, './util':{fmtBytes:String}, './operations':{targetLabel,restoreStatus},
    });
    const attempt = () => downloadObject(account,'orders',{key:'same',size:2,storage_class:'STANDARD'},()=>false,assert.fail,assert.fail);
    await attempt();
    assert.deepEqual(warnings,['Restore required']);
    assert.equal(prompts.length,0);
    head.restore='ongoing-request="false"';
    await attempt();
    assert.match(prompts[0], /8 · DEEP_ARCHIVE · Restored/);
    delete head.storage_class;
    delete head.restore;
    head.archive_status = 'ARCHIVE_ACCESS';
    await attempt();
    assert.equal(reasons.at(-1), 'ARCHIVE_ACCESS · same');
    assert.equal(prompts.length,1);
    delete head.archive_status;
    await attempt();
    assert.match(prompts[1], /8 · STANDARD · Online/);
  }
});

test('SQS dead-letter sorting keeps the source and target together in both regions', () => {
  for (const account of accounts) {
    const arn = 'arn:aws:sqs:' + account.region + ':123:';
    const queues = ['orders','unrelated','z-dead'].map(name=>({name,url:arn+name}));
    const sqsAttrs = Object.fromEntries(queues.map(q=>[q.url,{attributes:{QueueArn:q.url},dlq_target_arn:q.name==='orders'?arn+'z-dead':null}]));
    const c = componentFunctions(path('SqsView.svelte'), ['sortedQueues'], {
      queueSort:'dlq',filter:'',queues,aws:{sqsAttrs},AWS_COLLATOR:new Intl.Collator('en'),
    });
    assert.equal(c.sortedQueues().map((q:{name:string})=>q.name).join(','),'unrelated,orders,z-dead');
  }
});

test('EKS context collisions prompt before import and keep the exact account and region', async () => {
  for (const account of accounts) {
    const events: string[] = [];
    const alias='orders-'+account.region;
    const c = componentFunctions(path('EksView.svelte'), ['openInK8s'], {
      account,canImport:true, importing:null, disposed:false, rowRegion:()=>account.region,
      k8s:{clustersLoaded:true,clusters:[{context_name:'orders'}],loadClusters(){}},
      confirmer:{promptText(){events.push('prompt');return alias},ask(text:string){
        assert.ok(text.includes(alias) && text.includes(account.name));events.push('confirm');return true;
      }},
      awsApi:{eksImport(id:string,name:string,body:{cluster_name_override:string},region:string,revision:string){
        assert.deepEqual([id,name,body.cluster_name_override,region,revision],[account.id,'orders',alias,account.region,account.target_revision]);
        events.push('import');return {id:'new',name:alias};
      }},
      toastError:assert.fail,toasts:{success(){}},jumpToK8s(){events.push('navigate')},
    });
    await c.openInK8s({name:'orders'});
    assert.deepEqual(events,['prompt','confirm','import','navigate']);
  }
});

test('SQS hidden FIFO delay never blocks sending and standard queues keep delay validation', () => {
  for (const value of [NaN,-1,1.5,901]) {
    assert.equal(validMessageDelay(true, value), true);
    assert.equal(validMessageDelay(false, value), false);
  }
  assert.equal(validMessageDelay(false, 900), true);
});

test('EC2 stopped orders instances show only their attached EBS volumes and public IPv4 addresses', () => {
  assert.deepEqual(stoppedAttachments(null), []);
  for (const [i,account] of accounts.entries()) {
    const volume = 'vol-' + account.region;
    const address = '192.0.2.' + (i+1);
    const association = {PublicIp:address, IpOwnerId:account.id};
    const details = {
      BlockDeviceMappings:[{Ebs:{VolumeId:volume}}, {}],
      NetworkInterfaces:[{Association:association,PrivateIpAddresses:[
        {Association:association},{Association:{PublicIp:'198.51.100.'+(i+1)}},null,
      ]}],
    };
    assert.deepEqual(stoppedAttachments(details),[volume,address,'198.51.100.'+(i+1)]);
  }
});
