import test from 'node:test';
import assert from 'node:assert/strict';
import type { McpApproval, Session } from '../src/lib/api/types.ts';
import { address, history, restorable } from '../src/modules/personal-agents/channelHistory.ts';
import { replacementDraft, stageReplacement } from '../src/modules/personal-agents/attachmentReplacement.ts';
import { translateLocally } from '../src/modules/personal-agents/channelTranslation.ts';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

import { sampleReply } from '../src/modules/personal-agents/personaSample.ts';
const alpha: Session = {
  title:'First project', cwd:'/studio', status:'exited', connection_id:null, created_by:'owner', last_active_at:'2026-01-04',
  id: 'alpha', provider: 'claude', provider_session_id: 'mira', workspace_id: 'studio', kind: 'agent',
  meta: {source:'channel', channel:'slack', chat:'C1', thread:'4.2'}, archived:true, created_at:'2026-01-04',
};
const beta = {...alpha, id:'beta', provider_session_id:'lee', archived:false, created_at:'2026-01-05', meta:{...alpha.meta,thread:'4.3'}};

test('history binds preview to workspace, exact thread, mapping and provider, including delayed changes', async () => {
  const pending = deferred<Session[]>();
  const list = history([alpha, beta, {...alpha, workspace_id:'other'}], 'studio', false);
  assert.deepEqual(list.rows.map(address), ['Slack · C1 · Thread 4.3', 'Slack · C1 · Thread 4.2']);
  assert.ok(restorable(alpha, list));
  assert.ok(!restorable(alpha, {...list, limited:true}));
  const confirm = pending.promise.then(rows => restorable(alpha, history(rows, 'studio', false)));
  pending.resolve([alpha, {...beta, meta:alpha.meta}]);
  assert.equal(await confirm, false);
  assert.ok(!restorable(alpha, history([{...alpha,provider_session_id:'lee'}], 'studio', false)));
  assert.ok(!restorable(alpha, history([{...alpha,meta:{...alpha.meta,channel_detached:true}}], 'studio', false)));
});

test('replacement keeps Slack identity and thread, requires a fresh decision and excludes old bytes and comment', () => {
  const args = { path:'/studio/private.txt', workspace_id:'studio', team:'T7', channel:'C1', thread_ts:'4.2',
    slack_member_id:'U1', sha256:'old', slack_audience:{count:1}, initial_comment:'private' };
  const approval = {status:'pending',workspace_id:'studio',tool:'slack_upload_file',args_redacted_json:JSON.stringify(args)} as McpApproval;
  const replace = (path:string) => replacementDraft(approval,'studio','/studio',path);
  assert.deepEqual(replace('/studio/public.txt'), { sender:'U1', tool:'otto.slack_upload_file',
    arguments:{team:'T7',channel:'C1',thread_ts:'4.2',as:'user',workspace_id:'studio',path:'/studio/public.txt'} });
  assert.equal(replace('/studio/private.txt'), null);
  assert.equal(replace('/studio/../other'), null);
  assert.equal(replace('/studio2/other'), null);
  assert.equal(replacementDraft(approval,'other','/studio','/studio/public.txt'), null);
});

test('translation uses installed packs only, releases resources and leaves the delayed original unchanged', async () => {
  const pending = deferred<string>();
  let released = 0;
  const engine = {availability: async () => 'available',
    create: async () => ({translate: (original:string) => original === 'Ready' ? pending.promise : Promise.resolve('Hecho'), destroy: () => { released++; }})};
  const pair = {sourceLanguage:'en', targetLanguage:'es'};
  const first = translateLocally(engine,'Ready',pair);
  assert.equal(await translateLocally(engine,'Done',pair), 'Hecho');
  pending.resolve('Listo');
  assert.equal(await first, 'Listo');
  assert.equal(released, 2);
  await assert.rejects(translateLocally({...engine,availability:async () => 'downloadable'},'Private', pair));
  assert.equal(released, 2);
});

test('changing agent or draft discards a late local persona sample and keeps prompts separate', async () => {
  const first = deferred<string>();
  const calls: string[] = [];
  const ready = deferred<void>();
  let released = 0;
  const model = {availability: async () => 'available',
    create: async ({initialPrompts}: {initialPrompts: {content:string}[]}) => ({
      prompt: (question:string) => {
        calls.push(initialPrompts[0]!.content + ' · ' + question);
        ready.resolve();
        return question === 'A?' ? first.promise : Promise.resolve('B');
      },
      destroy: () => released++,
    }),
  };
  const alphaRequest = new AbortController();
  const a = sampleReply(model, 'Mira', 'A?', alphaRequest.signal);
  await ready.promise;
  alphaRequest.abort();
  assert.equal(await sampleReply(model, 'Lee', 'B?', new AbortController().signal), 'B');
  first.resolve('A');
  await assert.rejects(a, {name:'AbortError'});
  assert.equal(released, 2);
  assert.deepEqual(calls, ['Mira · A?', 'Lee · B?']);
  await assert.rejects(sampleReply({...model, availability:async () => 'downloadable'}, 'Mira', 'A?', new AbortController().signal));
});

test('replacement draft stays with its agent and cannot overwrite a concurrent chat or attachment', () => {
  const request = {agent:'Mira',workspace:'studio',chat:'alpha',text:'Request fresh approval for the safe file'};
  const draft = {text:'',images:[],context:[],sending:false,recovered:true,reopening:false,provider:null,freshContext:false,accountId:null};
  assert.equal(stageReplacement(request,{...request,agent:'Lee',chat:'beta'},draft),false);
  assert.equal(stageReplacement(request,{...request,workspace:'other'},draft),false);
  assert.equal(stageReplacement(request,request,{...draft,pendingAttachments:1}),false);
  assert.equal(stageReplacement(request,request,{...draft,recovered:false}),false);
  assert.equal(draft.text,'');
  assert.equal(stageReplacement(request,request,draft),true);
  assert.equal(stageReplacement({...request,text:'later'},request,draft),false);
  assert.equal(draft.text,request.text);
});

test('ChannelHistory displays separate timing and retries only on the original chat and thread', () => {
  const panel = componentFunctions(new URL('../src/modules/personal-agents/ChannelHistory.svelte', import.meta.url), ['matchingReceipt'], {});
  const receipt = {chat:'C1',thread:'4.2',response_ms:17,relay_ms:250,retries:2,source_id:'4.52',at:'2026-12-20T14:00:00Z'};
  const first = {...alpha,meta:{...alpha.meta,channel_receipt:receipt}};
  assert.deepEqual(panel.matchingReceipt(first),receipt);
  assert.equal(panel.matchingReceipt({...first,meta:{...first.meta,chat:'C2'}}),null);
  assert.equal(panel.matchingReceipt({...first,meta:{...first.meta,thread:'4.3'}}),null);
  assert.equal(panel.matchingReceipt({...first,meta:{...first.meta,thread:undefined}}),null);
  assert.equal(panel.matchingReceipt(beta),null);
});
