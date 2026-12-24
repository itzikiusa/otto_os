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

/** The whole-agent actions the row, the panel and the page's ⋯ share. */
function agentActionsFixture(over: { answer?: boolean; current?: object; schedules?: () => Promise<unknown> } = {}) {
  const asked: string[] = [];
  const writes: unknown[] = [];
  const errors: string[] = [];
  const confirmer = { ask: async (message: string) => { asked.push(message); return over.answer ?? false; } };
  const outward = loadSource(new URL('../src/lib/confirmOutward.ts', import.meta.url), { './confirm.svelte': { confirmer } });
  const delivery = loadSource(new URL('../src/modules/personal-agents/routineDelivery.ts', import.meta.url), { '../../lib/confirmOutward': outward });
  const actions = loadSource(new URL('../src/modules/personal-agents/agentActions.svelte.ts', import.meta.url), {
    '../../lib/api/personalAgents': { personalAgentsApi: { schedules: over.schedules ?? (async () => [{ ...schedule, enabled: true }]) } },
    '../../lib/confirm.svelte': { confirmer },
    '../../lib/confirmOutward': outward,
    '../../lib/router.svelte': { router: {} },
    '../../lib/stores/personalAgents.svelte': { personalAgents: {
      agent: () => over.current ?? agent,
      setEnabled: async (...args: unknown[]) => writes.push(args),
    } },
    '../../lib/stores/workspace.svelte': { ws: common.ws },
    '../../lib/toast.svelte': { toasts: { error: (title: string) => errors.push(title), success() {} } },
    './confirmDelete': {},
    './routineDelivery': delivery,
  });
  return { actions, asked, writes, errors };
}

/** The agent's menu, with its actions recorded instead of loaded. */
function agentMenuFixture(role: string, schedules: object[] = []) {
  const ran: string[] = [];
  const record = (name: string) => async (_: unknown, routine?: { id: string }) => { ran.push(routine ? `${name} ${routine.id}` : name); };
  const menu = loadSource(new URL('../src/modules/personal-agents/agentMenu.ts', import.meta.url), {
    './agentActions.svelte': { runAgent: record('run'), toggleAgent: record('toggle'), resetAgent: record('reset'), removeAgent: record('delete') },
    '../../lib/router.svelte': { router: { go: (path: string) => ran.push(path) } },
    '../../lib/staleChunk': { recoverFromChunkError: () => false },
    '../../lib/stores/auth.svelte': { auth: { can: () => true, isRoot: false } },
    '../../lib/stores/personalAgents.svelte': { personalAgents: { schedulesByAgent: { a: schedules } } },
    '../../lib/stores/workspace.svelte': { ws: { workspaceById: new Map([['A', { my_role: role }]]) } },
    '../../lib/toastError': { toastError: assert.fail },
  });
  return { items: menu.agentMenuItems({ id: 'a', name: 'Ada', workspace_id: 'A', enabled: true, chat_session_id: 'chat' }), ran };
}

test('the agent menu lists every action, and picking one loads and runs it', async () => {
  const { items, ran } = agentMenuFixture('editor', [{ id: 'r1', directive: 'Brief' }, { id: 'r2', directive: 'Digest' }]);
  assert.deepEqual(Array.from(items, (i: any) => i.label ?? '-'), ['Run a routine now…', 'Pause', 'Open chat in Threads', '-', 'Reset agent…', 'Delete…']);
  items[0].children[1].action();
  for (const at of [1, 2, 4, 5]) items[at].action();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual([...ran].sort(), ['delete', 'reset', 'run r2', 'threads/chat', 'toggle']);
});

test('a viewer’s agent menu only opens the chat', () => {
  const { items } = agentMenuFixture('viewer');
  assert.deepEqual(Array.from(items, (i: any) => i.label), ['Open chat in Threads']);
});

test('resuming one paused routine asks about its own destination before enabling', async () => {
  const { state, writes, asked } = confirmations();
  const ctx = componentFunctions(side, ['toggleRoutine', 'routineCurrent'], { ...state, agent: { ...agent, enabled: true } });
  await ctx.toggleRoutine(schedule);
  assert.equal(writes.length, 0);
  assert.match(asked[0], /Slack channel channel/);
});

test('settings Resume checks every active destination and honors cancellation', async () => {
  const { writes, asked, actions } = agentActionsFixture();
  await actions.toggleAgent(agent);
  assert.equal(writes.length, 0);
  assert.match(asked[0], /Slack channel channel/);
});

test('Resume stops when the agent delivers elsewhere by the time you confirm', async () => {
  const { writes, actions, errors } = agentActionsFixture({ answer: true, current: { ...agent, delivery: { type: 'slack', chat_id: 'changed' } } });
  await actions.toggleAgent(agent);
  assert.equal(writes.length, 0);
  assert.deepEqual(errors, ['The agent changed']);
});

test('Resume writes once the current destinations are confirmed, and an unread routine list stops it', async () => {
  const ok = agentActionsFixture({ answer: true });
  await ok.actions.toggleAgent(agent);
  assert.deepEqual(ok.writes, [['a', true]]);
  const unread = agentActionsFixture({ answer: true, schedules: async () => { throw new Error('offline'); } });
  await unread.actions.toggleAgent(agent);
  assert.equal(unread.writes.length, 0);
  assert.deepEqual(unread.errors, ['Couldn’t resume A']);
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
