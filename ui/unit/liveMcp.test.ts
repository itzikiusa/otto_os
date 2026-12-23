// The MCP pages follow changes made elsewhere: the quiet re-reads keep what the
// person is reading (older pages, a flipped switch) and a failed read keeps the
// last answer.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { setImmediate as settle } from 'node:timers/promises';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const mcp = (name: string) => new URL(`../src/modules/mcp/${name}.svelte`, import.meta.url);
const row = (id: string) => ({ id });
const ids = (rows: { id: string }[]) => Array.from(rows, (r) => r.id);

function audit(state: Record<string, unknown>, page: () => Promise<unknown>) {
  const queries: number[] = [];
  const view = componentFunctions(mcp('AuditTab'), ['refreshNewest'], {
    loading: false, generation: 1, newestRead: 0, rows: [], seenIds: new Set(), nextOffset: 0, hasMore: false,
    windowStart: 0, MAX_RENDERED_ROWS: 200, loadError: null, grid: null,
    query: (offset: number) => { queries.push(offset); return { offset }; },
    mcpCpApi: { cpAudit: page },
    holdScroll: async (_root: unknown, _sel: string, apply: () => void) => apply(),
    ...state,
  });
  return { view, queries };
}

test('audit: a new call goes on top and the older pages read with Load more stay', async () => {
  const { view, queries } = audit(
    { rows: ['c', 'b', 'a', 'z', 'y'].map(row), seenIds: new Set(['c', 'b', 'a', 'z', 'y']), nextOffset: 5, hasMore: true },
    async () => ({ rows: ['d', 'c', 'b'].map(row), has_more: true, next_offset: 3 }),
  );
  await view.refreshNewest();
  assert.deepEqual(ids(view.rows), ['d', 'c', 'b', 'a', 'z', 'y']);
  assert.equal(view.nextOffset, 6, 'Load more continues after the rows shown');
  assert.equal(view.hasMore, true);
  assert.deepEqual(queries, [0]);
});

test('audit: more than a page of new calls drops the older pages instead of hiding a hole', async () => {
  const { view } = audit(
    { rows: ['b', 'a'].map(row), seenIds: new Set(['b', 'a']), nextOffset: 2 },
    async () => ({ rows: ['h', 'g', 'f'].map(row), has_more: true, next_offset: 3 }),
  );
  await view.refreshNewest();
  assert.deepEqual(ids(view.rows), ['h', 'g', 'f']);
  assert.equal(view.nextOffset, 3);
  assert.equal(view.hasMore, true);
});

test('audit: a failed read keeps the rows; a filter changed meanwhile wins', async () => {
  const failing = audit({ rows: [row('a')] }, async () => { throw new Error('offline'); });
  await failing.view.refreshNewest();
  assert.deepEqual(ids(failing.view.rows), ['a']);
  assert.equal(failing.view.loadError, null);

  const answer = deferred<unknown>();
  const late = audit({ rows: [row('a')] }, () => answer.promise);
  const pending = late.view.refreshNewest();
  late.view.generation = 2;
  answer.resolve({ rows: [row('other')], has_more: false, next_offset: 1 });
  await pending;
  assert.deepEqual(ids(late.view.rows), ['a']);
});

test('audit, stats, otto server: of two overlapping reads the older answer never lands last', async () => {
  const answers: ReturnType<typeof deferred<any>>[] = [];
  const ask = () => { const d = deferred<any>(); answers.push(d); return d.promise; };
  const page = (id: string) => ({ rows: [row(id)], has_more: false, next_offset: 1 });
  const { view: log } = audit({}, ask);
  const stats = componentFunctions(mcp('StatsTab'), ['refreshQuietly'], {
    loading: false, generation: 1, stats: 'none', loadError: null, mcpCpApi: { cpStats: ask },
  });
  const home = ottoServer({ mcpCpApi: { cpOttoServer: ask } });
  const cases: [() => Promise<void>, (id: string) => unknown, () => unknown][] = [
    [() => log.refreshNewest(), page, () => log.rows[0].id],
    [() => stats.refreshQuietly(), (id) => id, () => stats.stats],
    [() => home.refreshQuietly(), (id) => id, () => home.status],
  ];
  for (const [read, answer, shown] of cases) {
    answers.length = 0;
    const one = read(), two = read();
    answers[1].resolve(answer('newer'));
    await two;
    answers[0].resolve(answer('older'));
    await one;
    assert.equal(shown(), 'newer');
  }
});

test('stats and tools: a change told during the first load is read after it', async () => {
  const timers: (() => void)[] = [];
  let reads = 0;
  const later = { setTimeout: (fn: () => void) => timers.push(fn) };
  const stats = componentFunctions(mcp('StatsTab'), ['refreshQuietly'], {
    loading: true, generation: 1, stats: 'old', loadError: null, mcpCpApi: { cpStats: async () => { reads++; return 'new'; } }, ...later,
  });
  const tools = componentFunctions(mcp('ToolsTab'), ['refreshTools'], {
    wsId: 'w', selectedServerId: 's', loading: true, destroyed: false, toolsGeneration: 1, busyTool: {}, loadError: null, tools: [],
    mcpCpApi: { cpTools: async () => { reads++; return [row('t')]; } }, ...later,
  });
  await stats.refreshQuietly();
  await tools.refreshTools();
  assert.deepEqual([reads, timers.length], [0, 2]);
  stats.loading = tools.loading = false;
  for (const fn of timers.splice(0)) fn();
  await settle();
  assert.deepEqual([stats.stats, ids(tools.tools)], ['new', ['t']]);
  // Closed during the load: it stops asking.
  tools.loading = tools.destroyed = true;
  await tools.refreshTools();
  assert.equal(timers.length, 0);
});

test('stats: new totals replace the old ones, a failed read keeps them', async () => {
  let answer: () => Promise<unknown> = async () => ({ total: 2 });
  const view = componentFunctions(mcp('StatsTab'), ['refreshQuietly'], {
    loading: false, generation: 1, stats: { total: 1 }, loadError: null, mcpCpApi: { cpStats: () => answer() },
  });
  await view.refreshQuietly();
  assert.equal(view.stats.total, 2);
  assert.equal(view.loading, false);
  answer = async () => { throw new Error('offline'); };
  await view.refreshQuietly();
  assert.equal(view.stats.total, 2);
  assert.equal(view.loadError, null);
});

test('tools: another window\'s switch arrives; one flipped here during the read is not undone', async () => {
  const answers: ReturnType<typeof deferred<any>>[] = [];
  const timers: (() => void)[] = [];
  const view = componentFunctions(mcp('ToolsTab'), ['refreshTools'], {
    wsId: 'w', selectedServerId: 's', loading: false, toolsGeneration: 1, busyTool: {}, loadError: null,
    tools: [{ id: 't', enabled: true }],
    mcpCpApi: { cpTools: () => { const d = deferred<any>(); answers.push(d); return d.promise; } },
    setTimeout: (fn: () => void) => timers.push(fn),
  });
  let pending = view.refreshTools();
  answers[0].resolve([{ id: 't', enabled: false }]);
  await pending;
  assert.equal(view.tools[0].enabled, false);

  pending = view.refreshTools();
  view.tools = [{ id: 't', enabled: true }];
  answers[1].resolve([{ id: 't', enabled: false }]);
  await pending;
  assert.equal(view.tools[0].enabled, true, 'the older answer is not applied');
  timers[0]();
  answers[2].resolve([{ id: 't', enabled: true }]);
  await settle();
  assert.equal(answers.length, 3, 'it asks once more');
});

function ottoServer(state: Record<string, unknown> = {}) {
  return componentFunctions(mcp('OttoServerHome'), ['refreshQuietly'], {
    wsId: 'w', quietReads: 0, catalogRequest: 1, attachGeneration: 1, gatewaySeq: 1, saving: false, loading: false,
    attachBusy: false, gatewayLoading: false, status: 'old', attach: 'old', gatewayTools: ['old'],
    loadError: null, attachError: null, gatewayError: null,
    mcpCpApi: { cpOttoServer: async () => 'new' },
    mcpCpExtraApi: { sessionAttach: async () => 'new', gatewayTools: async () => ({ tools: ['new'] }) },
    ...state,
  });
}

test('otto server: the switches follow another window, except one being saved here', async () => {
  const view = ottoServer();
  await view.refreshQuietly();
  assert.deepEqual([view.status, view.attach, view.gatewayTools[0]], ['new', 'new', 'new']);
  const saving = ottoServer({ saving: true });
  await saving.refreshQuietly();
  assert.deepEqual([saving.status, saving.attach], ['old', 'new']);
  const offline = ottoServer({ mcpCpApi: { cpOttoServer: async () => { throw new Error('offline'); } } });
  await offline.refreshQuietly();
  assert.deepEqual([offline.status, offline.loadError], ['old', null]);
});
