import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deferred, loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

function setup(api: Record<string, unknown>) {
  return loadSource(new URL('../src/lib/stores/personalAgents.svelte.ts', import.meta.url), {
    '../api/personalAgents': { personalAgentsApi: api },
    '../lazyModule': { announceModule() {} }, '../loadError': { loadErrorText: String },
    './agentRunsWorking.svelte': { agentRunsWorking: { set() {} } },
  }).personalAgents;
}
const tick = () => new Promise(resolve => setImmediate(resolve));
const row = { workspace_id: 'A', id: 'a', name: 'One', schedules: [{ enabled: true }], autonomy: {} };
const event = { workspace_id: 'A', agent_id: 'a' };

test('late agent creation cannot reload an old workspace', async () => {
  const write = deferred<unknown>();
  const store = setup({ create: () => write.promise, list: async (id: string) => [{ ...row, workspace_id: id }] });
  await store.loadAgents('A');
  const creating = store.create('A', {});
  await store.loadAgents('B');
  write.resolve(row);
  await creating;
  assert.equal(store.agents[0].workspace_id, 'B');
});

test('a list captured before a rename cannot undo the saved agent', async () => {
  const old = deferred<unknown[]>();
  const updated = { ...row, name: 'Two' };
  let n = 0;
  const store = setup({ list: async () => ++n === 2 ? old.promise : [n === 1 ? row : updated], update: async () => updated });
  await store.loadAgents('A');
  const load = store.loadAgents('A');
  await store.update('a', { name: 'Two' });
  old.resolve([row]); await load;
  assert.equal(store.agents[0].name, 'Two');
});

test('a delayed change event read cannot resurrect a deleted agent', async () => {
  const read = deferred<unknown>();
  const store = setup({ list: async () => [row], get: () => read.promise });
  await store.loadAgents('A');
  store.applyChangedEvent({ ...event, what: 'agent' });
  store.applyChangedEvent({ ...event, what: 'deleted' });
  read.resolve(row); await tick();
  assert.equal(store.agents.length, 0);
});

test('a delayed list with schedule details cannot roll back a routine pause', async () => {
  const old = deferred<unknown[]>();
  const store = setup({ list: () => old.promise, updateSchedule: async () => {}, schedules: async () => [{ enabled: false }] });
  const load = store.loadAgents('A');
  await store.updateSchedule('a', 's', { enabled: false });
  old.resolve([row]); await load;
  assert.equal(store.schedulesByAgent.a[0].enabled, false);
});

test('new list details supersede an older routine read and clear its stale error', async () => {
  const old = deferred<unknown[]>();
  const store = setup({ list: async () => [row], schedules: () => old.promise });
  store.schedulesError.a = 'previous failure';
  const pending = store.loadSchedules('a');
  await store.loadAgents('A');
  old.reject(Error('older failure')); await pending;
  assert.equal(store.schedulesError.a, undefined);
  assert.equal(store.schedulesLoading.a, false);
});

test('a finish during the initial history request refreshes personal run status', async () => {
  const old = deferred<unknown[]>();
  let n = 0;
  const store = setup({ runs: async () => ++n === 1 ? old.promise : [{ status: 'succeeded' }] });
  store.watch();
  const reading = store.loadRuns('a');
  store.applyRunEvent({ ...event, status: 'succeeded' });
  old.resolve([{ status: 'running' }]); await reading; await tick();
  assert.equal(store.presence('a'), 'idle');
  assert.equal(store.runsByAgent.a[0].status, 'succeeded');
});

test('reconnect after missing a finish clears both the working flag and stale run history', async () => {
  const store = setup({ list: async () => [row], runs: async () => [{ status: 'canceled' }] });
  await store.loadAgents('A');
  store.watch();
  store.applyRunEvent({ ...event, status: 'running' });
  store.runsByAgent.a = [{ status: 'running' }];
  store.resyncRooms(); await tick();
  assert.equal(store.presence('a'), 'idle');
  assert.equal(store.runsByAgent.a[0].status, 'canceled');
});

test('reconnect during the first channel request refreshes even an uncached tail', async () => {
  const old = deferred<unknown[]>();
  let n = 0;
  const store = setup({ messagesBefore: async () => ++n === 1 ? old.promise : [{ id: 'new' }] });
  store.watchRooms(); store.setActiveRoom('r');
  const load = store.loadMessages('r');
  store.resyncRooms();
  old.resolve([]); await load; await tick();
  assert.equal(store.messagesByRoom.r[0]?.id, 'new');
});

test('late older-page error cannot replace a successful channel reconnect', async () => {
  const old = deferred<unknown[]>();
  const store = setup({ messagesBefore: async (_: string, before?: string) => before ? old.promise : [{ id: 'latest' }] });
  store.watchRooms(); store.setActiveRoom('r');
  await store.loadMessages('r');
  const loading = store.loadOlder('r');
  store.resyncRooms(); await tick();
  old.reject(Error('old channel read')); await loading;
  assert.ok(!store.messagesError.r);
  assert.equal(store.olderLoading.r, false);
});

const thread = { id: 's', workspace_id: 'A', meta: { source: 'personal_agent', personal_agent: 'a' }, status: 'working', last_sequence: 5 };
const done = { type: 'provider_session.updated', session_id: 's', provider_session: { status: 'ready' }, sequence: 6, ts: '2026-01-01T00:01:00Z' };
test('an agent thread discovered after switching workspaces is discarded', async () => {
  const read = deferred<unknown>();
  const store = setup({ list: async () => [], thread: () => read.promise });
  await store.loadAgents('A');
  store.applyThreadEvent(done);
  await store.loadAgents('B');
  read.resolve(thread); await tick();
  assert.equal(store.threads.length, 0);
});

test('a terminal runtime update during thread discovery survives an older GET', async () => {
  const read = deferred<unknown>();
  const store = setup({ thread: () => read.promise });
  store.applyThreadEvent({ ...done, sequence: 5, provider_session: { status: 'running' } });
  store.applyThreadEvent(done);
  read.resolve(thread); await tick();
  assert.equal(store.threads[0].status, 'idle');
});

test('a stale thread list cannot overwrite a newer live status', async () => {
  const read = deferred<unknown[]>();
  const store = setup({ threads: () => read.promise });
  store.threads = [thread];
  const load = store.loadThreads('A');
  store.applyThreadEvent(done);
  read.resolve([thread]); await load;
  assert.equal(store.threads[0].status, 'idle');
});

test('retry after a starter routine failure always uses the submitted agent template', async () => {
  const write = deferred<unknown>();
  const schedules: string[] = [];
  const ctx = componentFunctions(new URL('../src/modules/personal-agents/AgentQuickCreate.svelte', import.meta.url), ['create'], {
    ws: { currentId: 'A' }, busy: false, error: '', name: 'Agent', avatar: '', start: 'one', purpose: '', personality: 'warm',
    createdAgent: null, createdStart: '', scheduleIdemKey: '', newId: () => 'retry', loadErrorText: String,
    templateById: (id: string) => ({ id, schedule: id }),
    personalAgents: { create: () => write.promise, createSchedule: async (_: string, b: any) => { schedules.push(b.schedule); throw Error('offline'); } },
  });
  const create = ctx.create(); ctx.start = 'two'; write.resolve(row); await create;
  await ctx.create();
  assert.deepEqual(schedules, ['one', 'one']);
});

test('an agent resume refreshes the server-rearmed routines', async () => {
  const store = setup({
    list: async () => [{ ...row, enabled: false }],
    update: async () => ({ ...row, enabled: true }),
    schedules: async () => [{ enabled: true, next_run_at: 'new-slot' }],
  });
  await store.loadAgents('A');
  await store.setEnabled('a', true);
  assert.equal(store.schedulesByAgent.a[0].next_run_at, 'new-slot');
});

function editSheet() {
  const writes: any[] = [];
  const init = { ...row, provider: 'claude', avatar: 'first', cwd: '', browser: true, delivery: { type: 'slack', chat_id: 'old' } };
  const ctx = componentFunctions(new URL('../src/modules/personal-agents/AgentEditSheet.svelte', import.meta.url),
    ['save', 'deliveryTarget', 'buildDelivery', 'deliversReports'], {
      init, agent: init, section: 'setup', showAbout: false, showSetup: true, busy: false, error: '', errorField: '',
      fName: 'One', fAvatar: 'first', fSoul: '', fProvider: 'claude', fModel: '', fCwd: '', fBrowser: true, fEnabled: true,
      initialDestType: 'slack', initialDestTarget: 'old', fDestType: 'slack', fChatId: 'old', fEmailTo: '', fUrl: '',
      ws: { currentId: 'A' }, createdAgent: null, savedDestWhere: String, destWho: String,
      personalAgents: { update: async (_: string, patch: unknown) => { writes.push(JSON.parse(JSON.stringify(patch))); } },
      loadErrorText: String, toasts: { success() {} }, onclose() {},
    });
  return { ctx, writes };
}

test('changing the working folder leaves a concurrent provider and report destination intact', async () => {
  const { ctx, writes } = editSheet();
  ctx.agent = { ...ctx.agent, provider: 'codex', delivery: { type: 'none' } };
  ctx.fCwd = '/project';
  await ctx.save();
  assert.deepEqual(writes, [{ cwd: '/project' }]);
});

test('rename only patches the name, while changing provider explicitly clears the old model', async () => {
  const { ctx, writes } = editSheet();
  ctx.section = 'about'; ctx.fName = 'New'; await ctx.save();
  ctx.section = 'setup'; ctx.fProvider = 'codex'; await ctx.save();
  assert.deepEqual(writes, [{ name: 'New' }, { provider: 'codex', model: '' }]);
});

test('agent delivery confirmation locks Save and cannot submit a changed destination', async () => {
  const { ctx, writes } = editSheet();
  ctx.fChatId = 'confirmed';
  const answer = deferred<boolean>(); let confirmations = 0;
  ctx.confirmOutward = () => { confirmations++; return answer.promise; };
  const one = ctx.save(), two = ctx.save();
  ctx.fChatId = 'unconfirmed';
  answer.resolve(true); await Promise.all([one, two]);
  assert.equal(confirmations, 1);
  assert.equal(writes.length, 0);
  assert.match(ctx.error, /destination changed/);
  assert.equal(ctx.busy, false);
});

test('a confirmation for task A cannot resume it after leaving its workspace', async () => {
  const answer = deferred<boolean>(); let writes = 0;
  const ctx = componentFunctions(new URL('../src/modules/scheduled-tasks/ScheduledTasksPage.svelte', import.meta.url), ['toggle', 'taskCurrent'], {
    taskDefinition: JSON.stringify, scheduledTasksApi: { get: async () => ({ ...row, enabled: false }) },
    ws: { currentId: 'A' }, savedDestWhere: () => 'slack', confirmOutward: () => answer.promise, destWho: String,
    scheduledTasks: { setEnabled: async () => writes++ }, toggling: new Set(),
  });
  const toggle = ctx.toggle({ ...row, enabled: false });
  ctx.ws.currentId = 'B'; answer.resolve(true); await toggle;
  assert.equal(writes, 0);
});

test('repeated resume during the same write sends only one task PATCH', async () => {
  const write = deferred<void>(); let writes = 0;
  const ctx = componentFunctions(new URL('../src/modules/scheduled-tasks/ScheduledTasksPage.svelte', import.meta.url), ['toggle', 'taskCurrent'], {
    taskDefinition: JSON.stringify, scheduledTasksApi: { get: async () => ({ ...row, enabled: false }) },
    ws: { currentId: 'A' }, savedDestWhere: () => null, toggling: new Set(),
    scheduledTasks: { setEnabled: async () => { writes++; await write.promise; } },
  });
  const one = ctx.toggle({ ...row, enabled: false }), two = ctx.toggle({ ...row, enabled: false });
  write.resolve(); await Promise.all([one, two]);
  assert.equal(writes, 1);
  await ctx.toggle({ ...row, enabled: true });
  assert.equal(writes, 2);
});

test('retrying a failed starter schedule does not resend or reactivate the agent', async () => {
  const { ctx, writes } = editSheet();
  ctx.agent = null; ctx.createdAgent = row;
  ctx.pendingSchedule = { idempotency_key: 'key', schedule: { cadence: 'daily', at: '09:00' } };
  const retries: string[] = [];
  ctx.personalAgents.createSchedule = async (_: string, body: any) => retries.push(body.idempotency_key);
  await ctx.save();
  assert.deepEqual(retries, ['key']);
  assert.deepEqual(writes, []);
});

test('an explicit delivery clear survives the partial agent update', async () => {
  const { ctx, writes } = editSheet();
  ctx.fDestType = 'none';
  await ctx.save();
  assert.deepEqual(writes, [{ delivery: { type: 'none' } }]);
});

test('late quick-create completion cannot navigate away from the new workspace', async () => {
  const write = deferred<unknown>(); let navigations = 0;
  const ctx = componentFunctions(new URL('../src/modules/personal-agents/AgentQuickCreate.svelte', import.meta.url), ['create'], {
    ws: { currentId: 'A' }, busy: false, error: '', name: 'Agent', avatar: '', start: '', purpose: '', personality: 'warm',
    createdAgent: null, createdStart: '', scheduleIdemKey: '', newId: () => 'retry', loadErrorText: String,
    picked: null, templateById: () => null, personalAgents: { create: () => write.promise, loadAutonomy: async () => {} },
    personalAgentsApi: { setPersonality: async () => {} }, toasts: { success() {} },
    oncreated() { navigations++; }, onclose() {},
  });
  const creating = ctx.create(); ctx.ws.currentId = 'B'; write.resolve(row); await creating;
  assert.equal(navigations, 0);
  assert.equal(ctx.error, '');
});
