import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const page = new URL('../src/modules/personal-agents/AgentPage.svelte', import.meta.url);
const side = new URL('../src/modules/personal-agents/AgentSidePanel.svelte', import.meta.url);
const agent = { id: 'a', workspace_id: 'ws', name: 'A', soul_md: 'before', model: 'old', enabled: false, delivery: { type: 'slack', chat_id: 'team' } };
const schedule = { id: 's', agent_id: 'a', enabled: false, directive: 'Send a summary', delivery: { type: 'slack', chat_id: 'channel' } };
const common = {
  agent, agentId: agent.id, ws: { currentId: 'ws' }, loadErrorText: String, busy: false,
  toasts: { error() {}, success() {} }, routineLabel: String,
  setTimeout: () => 1,
};

function proposalFixture() {
  const bodies: object[] = [];
  const { personalAgentsApi } = loadSource(new URL('../src/lib/api/personalAgents.ts', import.meta.url), {
    './client': { api: { post: async (_path: string, body: object) => { bodies.push(body); return { ok: true }; } } },
  });
  const state = componentFunctions(side, ['applyProposal', 'dismissProposal', 'refreshProposal'], {
    ...common, personalAgentsApi, prop: { proposal: { id: 'p1', to: 'request' }, can_undo: false },
    editText: 'revised', proposalGen: 0, proposalSaving: false,
  });
  return { bodies, state };
}

test('apply edited sends the exact reviewed proposal ID and moves to Undo without waiting for WS', async () => {
  const { bodies, state } = proposalFixture();
  await state.applyProposal();
  assert.deepEqual(JSON.parse(JSON.stringify(bodies)), [{ proposal_id: 'p1', text: 'revised' }]);
  assert.equal(state.prop.proposal, null);
  assert.equal(state.prop.can_undo, true);
});

test('dismiss discards text attached to that proposal', async () => {
  const { state } = proposalFixture();
  await state.dismissProposal();
  assert.equal(state.editText, null);
});

test('a replaced proposal drops the previous draft and an older GET cannot bring it back', async () => {
  const { state } = proposalFixture();
  const first = deferred<object>();
  state.personalAgentsApi.proposal = () => first.promise;
  const stale = state.refreshProposal('a');
  state.personalAgentsApi.proposal = async () => ({ proposal: { id: 'p2' } });
  await state.refreshProposal('a');
  first.resolve({ proposal: { id: 'p1' } });
  await stale;
  assert.equal(state.editText, null);
  assert.equal(state.prop.proposal.id, 'p2');
});

function confirmations() {
  const asked: string[] = [];
  const writes: unknown[] = [];
  const outward = loadSource(new URL('../src/lib/confirmOutward.ts', import.meta.url), {
    './confirm.svelte': { confirmer: { ask: async (message: string) => { asked.push(message); return false; } } },
  });
  const delivery = loadSource(new URL('../src/modules/personal-agents/routineDelivery.ts', import.meta.url), { '../../lib/confirmOutward': outward });
  const state = {
    ...common, ...delivery, canEdit: true, schedules: [schedule],
    personalAgents: {
      updateSchedule: async (...args: unknown[]) => writes.push(args),
      setEnabled: async (...args: unknown[]) => writes.push(args),
      runNow: async (...args: unknown[]) => writes.push(args),
    },
    personalAgentsApi: { schedules: async () => [{ ...schedule, enabled: true }] },
  };
  return { state, writes, asked };
}

test('resuming one paused routine asks about its own destination before enabling', async () => {
  const { state, writes, asked } = confirmations();
  const ctx = componentFunctions(side, ['toggleRoutine', 'routineCurrent'], { ...state, agent: { ...agent, enabled: true } });
  await ctx.toggleRoutine(schedule);
  assert.equal(writes.length, 0);
  assert.match(asked[0], /Slack channel channel/);
});

test('settings Resume checks every active destination and honors cancellation', async () => {
  const { state, writes, asked } = confirmations();
  const ctx = componentFunctions(page, ['toggleAgent'], state);
  await ctx.toggleAgent();
  assert.equal(writes.length, 0);
  assert.match(asked[0], /Slack channel channel/);
});

test('a routine run cannot target another agent or a changed destination after confirmation', async () => {
  for (const change of [{ id: 'b' }, { delivery: { type: 'slack', chat_id: 'changed' } }]) {
    const { state, writes } = confirmations();
    const routine = { ...schedule, delivery: null };
    const ctx = componentFunctions(side, ['runRoutine', 'routineCurrent'], { ...state, schedules: [routine], confirmRoutineRun: async () => true });
    const request = ctx.runRoutine(routine);
    ctx.agent = { ...agent, ...change };
    await request;
    assert.equal(writes.length, 0);
  }
});

function settings() {
  const first = deferred<void>();
  const writes: Record<string, string>[] = [];
  const state = componentFunctions(page, ['saveSoul', 'setModel'], {
    ...common, soulDraft: 'first', soulDirty: true, soulSave: '', soulTimer: undefined, soulQueued: false,
    setupSave: '', setupTimer: undefined, modelChoices: [{ id: 'old' }], soulClosed: false, soulOwner: 'a',
    personalAgents: { update: async (_id: string, patch: Record<string, string>) => {
      writes.push(patch);
      if (writes.length === 1) await first.promise;
      state.agent = { ...state.agent, ...patch };
      return state.agent;
    } },
  });
  return { state, writes, first };
}

test('blur then close issues one instruction update', async () => {
  const { state, writes, first } = settings();
  const pending = state.saveSoul();
  void state.saveSoul();
  first.resolve();
  await pending;
  assert.equal(writes.length, 1);
});

test('a second blur returning to the initial text while saving persists the latest draft', async () => {
  const { state, writes, first } = settings();
  const pending = state.saveSoul();
  state.soulDraft = 'before';
  void state.saveSoul();
  first.resolve();
  await pending;
  assert.deepEqual(writes.map(p => p.soul_md), ['first', 'before']);
});

test('a focused pristine textarea cannot revert another editor’s instructions on blur', async () => {
  const { state, writes, first } = settings();
  state.soulDirty = false;
  first.resolve();
  await state.saveSoul();
  assert.equal(writes.length, 0);
});

test('failed model change puts the selection back on the saved model', async () => {
  const { state, first } = settings();
  const select = { value: 'rejected' };
  const save = state.setModel(select.value, select);
  first.reject(new Error('failed'));
  await save;
  assert.equal(select.value, 'old');
});

test('confirmation of a current routine still runs the reviewed schedule', async () => {
  const { state, writes } = confirmations();
  const ctx = componentFunctions(side, ['runRoutine', 'routineCurrent'], { ...state, confirmRoutineRun: async () => true });
  await ctx.runRoutine(schedule);
  assert.deepEqual(writes, [['a', 's']]);
});

test('apply without editing sends just the reviewed proposal ID', async () => {
  const { bodies, state } = proposalFixture();
  state.editText = null;
  await state.applyProposal();
  assert.deepEqual(JSON.parse(JSON.stringify(bodies)), [{ proposal_id: 'p1' }]);
});
