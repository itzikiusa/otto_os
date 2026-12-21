import test from 'node:test';
import assert from 'node:assert/strict';
import { sessionState } from '../src/lib/status.ts';
import { broadcastScope } from '../src/modules/agents/viewFilters.ts';
import { updateBroadcast } from '../src/modules/agents/broadcastReceipts.ts';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

test('broadcast receipts follow a delayed batch and retry only the missing session in the original workspace', async () => {
  const first = deferred<{ session_ids: string[] }>();
  const writes: string[][] = [];
  const ctl = componentFunctions(new URL('../src/modules/agents/Splits.svelte', import.meta.url), ['sendBroadcast'], {
    broadcastText: 'check', broadcastBusy: false, targetWorkspace: 'studio',
    failedDraft: null, failedTargets: [], broadcastTargets: ['mira', 'lee'],
    plural: () => '', toasts: { info() {}, warn() {} }, toastError: assert.fail,
    api: { post: (_: string, req: { session_ids: string[] }) => {
      writes.push([...req.session_ids]);
      return writes.length === 1 ? first.promise : Promise.resolve(req);
    } },
  });
  let receipts: ReturnType<typeof updateBroadcast> = { workspace: '', states: new Map() };
  const record = (e: Parameters<typeof updateBroadcast>[1]) => { receipts = updateBroadcast(receipts, e); };
  const held = ctl.sendBroadcast(record);
  assert.equal(receipts.states.get('lee'), 'Sending');
  ctl.broadcastTargets = ['sam', 'lee'];
  first.resolve({ session_ids: ['mira'] });
  await held;
  assert.equal(receipts.workspace, 'studio');
  assert.equal(receipts.states.get('mira'), 'Delivered');
  assert.equal(receipts.states.get('lee'), 'Missed');
  await ctl.sendBroadcast(record);
  assert.deepEqual(writes, [['mira','lee'], ['lee']]);
  assert.deepEqual([...receipts.states], [['mira','Delivered'], ['lee','Delivered']]);
  const failed = updateBroadcast(receipts, { workspace: 'other', targets: ['sam'], retry: true, delivered: null });
  assert.deepEqual([...failed.states], [['sam','Unconfirmed']]);
});

test('recipient preview uses one workspace, live state and pending authorizations before broadcast', () => {
  const rows = [
    {id:'a', workspace_id:'studio', title:'Mira', status:'idle'},
    {id:'b', workspace_id:'studio', title:'Lee', status:'working', meta:{runtime_waiting:true}},
    {id:'c', workspace_id:'elsewhere', title:'Private', status:'idle'},
  ];
  const scope = broadcastScope(['a','b'], rows);
  assert.equal(scope, 'studio');
  assert.equal(broadcastScope(['b','c'],rows), null);
  const view = componentFunctions(new URL('../src/modules/agents/Splits.svelte', import.meta.url), ['recipientLabel'], {
    targetWorkspace:scope, sessionState, ws:{getSession:(id:string)=>rows.find(row=>row.id===id), statusMap:{a:'working'}},
  });
  assert.equal(view.recipientLabel('a'), 'Mira · Working');
  assert.equal(view.recipientLabel('b'), 'Lee · Needs you');
  assert.equal(view.recipientLabel('c'), 'Session · Unavailable');
});
