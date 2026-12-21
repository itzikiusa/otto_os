import { test } from 'node:test';
import assert from 'node:assert/strict';
import { clusterProbe } from '../src/modules/brokers/clusterProbe.ts';
import type { TestClusterResp } from '../src/lib/api/types';

test('OT-29.28 timeout, negative response, stale success and retry use only the current cluster', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const calls: string[] = [];
  const states: string[] = [];
  const replies: ((r: TestClusterResp) => void)[] = [];
  const probe = clusterProbe(id => {
    calls.push(id);
    return new Promise(resolve => replies.push(resolve));
  }, String, (id, state) => states.push(id + ' ' + state.phase));
  const success = { ok: true, message: 'ready', latency_ms: 1, broker_count: 2 };
  probe.start('A');
  t.mock.timers.tick(20000);
  probe.start('A', true);
  probe.cancel();
  probe.start('B');
  replies[2]({ ...success, ok: false });
  await Promise.resolve();
  replies[0](success);
  replies[1](success);
  await Promise.resolve();
  probe.start('B', true);
  replies[3](success);
  await Promise.resolve();
  t.mock.timers.tick(30000);
  assert.deepEqual(calls, ['A', 'A', 'B', 'B']);
  assert.deepEqual(states, ['A connecting','A error','A connecting','B connecting','B error','B connecting','B ready']);
});

import { snapshot, analyze } from '../src/modules/brokers/groupHistory.ts';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import type { GroupDetail } from '../src/lib/api/types';

function group(high: number, current: number, low = 0, owner = 'a', state = 'Stable'): GroupDetail {
  const part = { topic: 'orders', partition: 0 };
  return { group_id: 'checkout', state, protocol_type: '', protocol: '', total_lag: high - current,
    members: [{ member_id: owner, client_id: 'test', host: '', assignments: [part] }],
    offsets: [{ ...part, current_offset: current, low_watermark: low, high_watermark: high, lag: high - current }] };
}
test('OT-29.01/05/08/09/10/23 equal lag, different rates, lost offsets, risk and owner changes', () => {
  const read = (...groups: GroupDetail[]) => analyze(groups.map((g, i) => snapshot(g, i * 5000)), groups.at(-1)!.offsets[0]);
  assert.equal(read(group(80, 50), group(90, 50), group(100, 50)).outcome, 'Stalled commits');
  assert.equal(read(group(80, 10), group(90, 25), group(100, 50)).outcome, 'Catch up in ~17 s–50 s');
  assert.equal(read(group(80, 40), group(90, 45), group(100, 50)).outcome, 'Growing');
  assert.equal(read(group(100, 50, 75)).outcome, 'Lost offsets 50–74');
  assert.equal(read(group(80, 40, 10), group(90, 45, 20), group(100, 50, 30)).risk, '20 s');
  const change = group(90, 45, 0, 'a', 'PreparingRebalance');
  assert.equal(snapshot(change, 1).rebalancing, true);
  const resumed = read(group(80, 10), change, group(100, 50, 0, 'b'));
  assert.equal(resumed.outcome, 'Measuring');
  assert.equal(resumed.before, 'a');
  assert.equal(resumed.owner, 'b');
  assert.equal(resumed.trend, '70 → 45 → 50');
});
test('OT-29.01/05/07–10/23 late A group and replicas cannot replace B lag 50, owner b or healthy ISR', async () => {
  const lag = deferred<GroupDetail>(), isr = deferred<any>();
  const h = componentFunctions(new URL('../src/modules/brokers/GroupsTab.svelte', import.meta.url), ['refreshDetail','checkReplicas','resetHistory'], {
    cluster: { id: 'A' }, detail: null, detailError: '', detailLoading: false, checking: '', replicas: null, replicationError: '', detailSession: 1, detailFetchSeq: 0, replicationSeq: 0, selected: 'checkout', snapshot, history: [],
    api: { get: (u: string) => u.includes('/groups/') ? lag.promise : isr.promise },
  });
  h.refreshDetail('checkout');
  const pending = h.checkReplicas('orders');
  h.cluster = { id: 'B' };
  h.detailSession++;
  h.resetHistory();
  h.api.get = async (u: string) => u.includes('/groups/') ? group(100, 50, 0, 'b') : { name: 'orders', isr: 3 };
  h.refreshDetail('checkout');
  await h.checkReplicas('orders');
  lag.resolve(group(700, 0, 200));
  isr.resolve({ name: 'orders', isr: 0 });
  await pending;
  assert.equal(h.detail.total_lag, 50);
  assert.equal(h.history.length, 1);
  assert.equal(h.history[0].owners.get('orders\0' + 0), 'b');
  assert.equal(h.replicas.isr, 3);
});

import { reconcile, sampledSchemas, topicSubject } from '../src/modules/brokers/schemaInspection.ts';
import { rehearse, publishRange } from '../src/modules/brokers/rangeReplay.ts';
import type { KafkaMessage, BrokerReplayResp } from '../src/lib/api/types';

const msg = (offset: number, schema_id = 10): KafkaMessage => ({
  offset, partition: 0, timestamp_ms: 5, key: null, value: { schema_id, text: '{}', format: 'json' },
  headers: [{ key: 'correlation-id', value: 'abc' }], size_bytes: 2,
});
test('OT-29.03 one matching ID is evidence, duplicates and missing IDs remain unresolved', () => {
  const req = { headers: msg(1).headers, value: 'x' };
  assert.match(reconcile(req, [msg(5)]), /P0 offset 5.*unconfirmed/);
  assert.match(reconcile(req, [msg(1), msg(2)]), /Unresolved/);
  assert.match(reconcile({ value: 'x' }, [msg(1)]), /Unresolved/);
});
test('OT-29.02 retained versions report the incompatible version and field with overlapping samples deduplicated', async () => {
  const h = componentFunctions(new URL('../src/modules/brokers/RetainedSchemas.svelte', import.meta.url), ['forecast'], {
    clusterId: 'A', subject: 'orders-value', match: topicSubject('orders-value'), versions: [{version: 1}, {version: 2}, {version: 3}],
    candidate: 'reader', active: null, busy: false, lines: [], error: '', sampledSchemas, AbortController, loadErrorText: String,
    api: {
      get: async (u: string) => ({ id: Number(u.at(-1)) * 10, schema_type: u.endsWith('/3') ? 'JSON' : 'AVRO' }),
      post: async (u: string, body: any) => u.endsWith('/consume') ? { messages: [msg(1),msg(5,20),msg(6,30)] } :
        { compatible: body.version !== 1, reader: body.avro_writer_id === 10 ? 'incompatible' : body.avro_writer_id === 20 ? 'full' : undefined, messages: body.version === 1 ? ['Missing field id'] : [] },
    },
  });
  await h.forecast();
  assert.match(h.lines[0], /v1 · #10 · 1 sampled · Reader incompatible Missing field id/);
  assert.match(h.lines[1], /v2.*Reader compatible/);
  assert.match(h.lines[2], /v3.*Reader unknown.*registry policy passed/);
});
test('OT-29.27 preview skips compacted offset, lost acknowledgement stops, resume sends pending only', async () => {
  const lines = rehearse({type: 'offset_range', partition: 0, from: 0, to: 3}, {
    partitions: [{ partition: 0, low: 0, high: 4 }], truncated: false, messages: [msg(0), msg(2), msg(3)],
  });
  assert.deepEqual(lines.map(r => r.result), ['pending', 'skipped', 'pending', 'pending']);
  const sent: number[] = [];
  async function send({ from }: { from: number }) {
    sent.push(from);
    if (from === 2) throw new Error('lost connection');
    return { count: 1, evidence_saved: true, evidence: [{partition: 0, offset: from, target_partition: 1, target_offset: from + 10}] } as BrokerReplayResp;
  }
  await publishRange(lines, 0, () => true, send);
  assert.deepEqual(lines.map(r => r.result), ['acknowledged', 'skipped', 'uncertain', 'pending']);
  await publishRange(lines, 0, () => true, send);
  assert.deepEqual(sent, [0, 2, 3]);
});

import { accessFailure, compressionSamples, inspectionView, maskValue, matchHeaders, retainWindow, retentionChange, summarizeSample, timestampLabel, tunnelDial } from '../src/modules/brokers/inspection.ts';
import type { ConsumeResp, TopicConfigEntry } from '../src/lib/api/types';

test('OT-29.04/06/11/12/14–16/24/25 a delayed window from A cannot change B rows, stored offsets, age, key, schema or timestamp source', async () => {
  const a = deferred<ConsumeResp>();
  const h = componentFunctions(new URL('../src/modules/brokers/SampleInspection.svelte', import.meta.url), ['clear','inspect','save'], {
    scope:'A', ctl:null, sample:null, busy:false, valid:true, problem:'', truncated:false, mask:false,
    AbortController, headers:false, start:0, end:120000, read:()=>a.promise, retainWindow, loadErrorText:String,
  });
  const pending = h.inspect();
  h.scope = 'B';
  const row = { ...msg(2), timestamp_ms: 70000, timestamp_type: 'LogAppendTime' as const, key:{text:'keyB',format:'string'},
    value:{ text:'AAE=', raw_base64:'AAE=', format:'base64', notice:'Avro decoding failed for schema 8.', schema_id:8 } };
  const jsonRow = { ...msg(4), timestamp_ms:70000, partition:1, value:{format:'json',text:'{"owner":{"id":"sensitive"},"qty":3}'} };
  h.read=async()=>({messages:[row, {...row, offset:3, timestamp_ms:20000}, jsonRow, {...row, offset:9, timestamp_ms:120000}]});
  await h.inspect();
  a.resolve({messages:[msg(800)], partitions:[], truncated:false});
  await pending;
  assert.deepEqual(h.sample.map((m: KafkaMessage) => m.offset), [2,3,4], 'exclusive end with overlapping timestamps preserves daemon order');
  const stats=summarizeSample(h.sample,120000);
  assert.deepEqual(stats.parts.map(([id,p])=>[id,p.ages,p.keys.size,p.missing]), [[0,[1,1,0,0,0],1,0],[1,[1,0,0,0,0],0,1]]);
  assert.deepEqual(stats.errors,[[8,2]]);
  assert.equal(h.sample[0].value.raw_base64,'AAE=');
  assert.match(timestampLabel(h.sample[0].timestamp_type),/broker/);
  assert.match(timestampLabel('CreateTime'),/producer/);
  assert.deepEqual(JSON.parse(maskValue(h.sample[2].value.text,'/owner/id')),{owner:{id:'[masked]'},qty:3});
  assert.throws(()=>maskValue(h.sample[2].value.text,'/owner/address'));
  assert.throws(()=>maskValue('{}','/__proto__/name'));
  const saved=inspectionView(0,120000,false,h.sample);
  assert.doesNotMatch(saved,/sensitive|AAE=|abc|keyB/);
  assert.equal(JSON.parse(saved).offsets[0].offset,2);
});
test('OT-29.13 Headers-only request finds B trace without a payload after late A result', async () => {
  const a = deferred<ConsumeResp>();
  const h = componentFunctions(new URL('../src/modules/brokers/SampleInspection.svelte', import.meta.url), ['clear','inspect'], {
    scope:'A', ctl:null, sample:null, busy:false, valid:true, problem:'', truncated:false, mask:false,
    AbortController, headers:true, start:0, end:120000, read:()=>a.promise, retainWindow, loadErrorText:String,
  });
  const pending=h.inspect();
  h.scope='B';
  h.read=async (req:any)=>{
    assert.equal(req.headers_only,true);
    return {messages:[{...msg(4), value:null, headers:[{key:'Trace',value:'xyz'}]}]};
  };
  await h.inspect();
  a.resolve({messages:[msg(800)],partitions:[],truncated:false});
  await pending;
  assert.deepEqual(matchHeaders(h.sample,'XYZ'),[{partition:0,offset:4,key:'Trace',value:'xyz'}]);
});
test('OT-29.17/21 delayed A overview cannot overwrite B tunnel dial and compression reporting', async () => {
  const a=deferred<any>();
  const stale = deferred<any>();
  const signal = new AbortController().signal;
  const h=componentFunctions(new URL('../src/modules/brokers/OverviewTab.svelte', import.meta.url), ['loadOverview', 'loadMetrics'], {
    metrics:null, metricsError:null, fetchClusterMetricsShared:()=>stale.promise,
    overview:null, loading:true, error:null, api:{ get:()=>a.promise }, loadErrorText:String,
  });
  let owner='A';
  const pending=h.loadOverview('A',()=>owner==='A');
  const oldMetrics = h.loadMetrics('A', signal, () => owner === 'A');
  owner='B';
  h.fetchClusterMetricsShared = async () => ({brokers:[{extra:[{name:'kafka_producer_compression_rate_avg', value:0.4}]}]});
  await h.loadMetrics('B', signal, () => owner === 'B');
  stale.resolve({brokers:[{extra:[{name:'kafka_producer_compression_rate_avg', value:0.9}]}]});
  await oldMetrics;
  h.api.get=async()=>({brokers:[{id:1,tunnel_dial:'socks_timeout'},{id:2,tunnel_dial:'connected'}]});
  await h.loadOverview('B',()=>owner==='B');
  a.resolve({brokers:[]}); await pending;
  assert.deepEqual(h.overview.brokers.map((b:any)=>tunnelDial(b.tunnel_dial)),['Bastion dial timed out','Last tunnel dial connected']);
  assert.equal(compressionSamples(h.metrics.brokers[0].extra),'0.400');
  assert.equal(compressionSamples([]),null);
});
test('OT-29.18/19 late A broker defaults cannot overwrite B comparison and projected retention', async () => {
  const a=deferred<any>();
  const h=componentFunctions(new URL('../src/modules/brokers/ConfigComparison.svelte',import.meta.url),['compare'],{
    clusterId:'A', detail:{name:'orders'}, broker:2, controller:null, busy:false,error:'',defaults:null,
    AbortController, api:{ get:()=>a.promise },loadErrorText:String,
  });
  const pending=h.compare();
  h.clusterId='B';h.busy=false;
  h.api.get=async()=>({'retention.ms':'3000'});
  await h.compare();
  a.resolve({'retention.ms':'99'});await pending;
  assert.equal(h.defaults['retention.ms'],'3000');
  const configs=[{name:'retention.ms',value:'2000'},{name:'cleanup.policy',value:'delete'}] as TopicConfigEntry[];
  assert.match(retentionChange(configs,'retention.ms','100',[msg(1)],1200),/2000 → 100.*1 of 1/);
});
test('OT-29.20/22 late A registry response cannot replace B subject mapping or error source', async () => {
  const a=deferred<any>();
  const h=componentFunctions(new URL('../src/modules/brokers/SchemaTab.svelte',import.meta.url),['loadBody'],{
    cluster:{id:'A'}, bodyCtl:null,bodyReq:0, bodyLoading:false,bodyError:null, selectedBody:null,
    AbortController, api:{get:()=>a.promise},cacheBody:()=>{},loadErrorText:String,accessFailure,
  });
  h.loadBody('old-key',true);
  h.cluster.id='B';
  h.api.get=async()=>({subject:'orders-value'});
  h.loadBody('orders-value',true);
  a.resolve({subject:'old-key'});await new Promise<void>(resolve=>setImmediate(resolve));
  assert.deepEqual(topicSubject(h.selectedBody.subject),{topic:'orders',field:'value'});
  assert.match(accessFailure('403'),/Registry/);
  assert.match(accessFailure('kafka: timeout'),/Kafka transport/);
  assert.match(accessFailure('SOCKS dial'),/Tunnel transport/);
});

import { cloneProduceDraft, produceDraftMatches } from '../src/modules/brokers/topicDetailHelpers.ts';

test('OT-29.26/03 recheck after approval blocks a changed reader and empty payloads, and uncertain sends stay blocked', async () => {
  const pin = { version: 1, id: 10 };
  let approvals = 0, writes = 0, reads = 0;
  const h = componentFunctions(new URL('../src/modules/brokers/TopicDetail.svelte', import.meta.url),
    ['produce', 'captureTopic', 'validateRecord'], {
      reads: new AbortController(), topic: 'orders', cluster: { id:'A', environment:'prod', schema_registry_url:'registry' },
      producing:false, guarded:true, uncertain:null, produceError:null, pValueErr:null, checkSchema:true, checkedSchema:null,
      pHeaders: [], pPartition:'', pValue:'{"id":1}', pKey:'', pValueMode:'payload', pKeyMode:'absent', pValueBase64:false, pKeyBase64:false,
      cloneProduceDraft, produceDraftMatches, loadErrorText:String, TextEncoder, formatBytes:String,
      confirmProd:async()=>{ approvals++; return true; },
      api:{
        post:async(url:string, req:any)=>{
          if (!url.endsWith('/validate')) { writes++; return; }
          if (++reads === 1) return { pin, issue:null };
          if (reads === 2) assert.deepEqual(req.schema_pin, pin);
          return {pin:{version:2,id:11},issue:'Schema changed from v1 to v2. $.name is required.'};
        },
      },
    });
  await h.produce();
  assert.match(h.pValueErr, /v1 to v2.*name is required/);
  assert.deepEqual([reads, approvals, writes], [2,1,0]);
  h.pValueMode='empty';
  await h.produce();
  assert.ok(h.pValueErr);
  h.uncertain={ value:'' };
  h.produceError=null;
  await h.produce();
  assert.deepEqual([reads, approvals, writes], [3,1,0]);
});

test('OT-29.26 binary bytes reach preflight before dispatch and retain the reviewed version', async () => {
  const pin = {version:2,id:11}, sent:any[] = [];
  let issue:string | null = 'Schema v2. $.id is required.';
  const h = componentFunctions(new URL('../src/modules/brokers/TopicDetail.svelte', import.meta.url),
    ['produce','captureTopic','validateRecord'], {
      reads:new AbortController(),topic:'orders',cluster:{id:'B',environment:'dev',schema_registry_url:'registry'},
      producing:false,guarded:false,uncertain:null,produceError:null,pValueErr:null,checkSchema:true,checkedSchema:null,
      pHeaders:[],pPartition:'',pValue:btoa('\x10\x01'),pKey:'',pValueMode:'payload',pKeyMode:'absent',pValueBase64:true,pKeyBase64:false,
      cloneProduceDraft,produceDraftMatches,loadErrorText:String,toasts:{success(){}},pKeepInputs:true,loadDetail(){},
      api:{ post: async(url:string, req:any) => {
        sent.push({url,req});
        return url.endsWith('/validate') ? {pin,issue} : {partition:1,offset:2};
      } },
    });
  await h.produce();
  assert.match(h.pValueErr,/id is required/);
  assert.equal(sent.length,1);
  issue=null;
  h.pValue=btoa('\x08\x01');
  await h.produce();
  assert.deepEqual(sent.map(s=>s.url),['validate','validate','produce'].map(s=>'/brokers/clusters/B/topics/orders/'+s));
  assert.deepEqual(sent[2].req.schema_pin,pin);
  assert.equal(sent[2].req.value,sent[1].req.value);
  assert.equal(sent[2].req.value_base64,true);
});
