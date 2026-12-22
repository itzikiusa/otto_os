import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as slashActions from '../src/lib/slashActions.ts';
import { flowRows, opensFlow, withFlows } from '../src/modules/threads/runtime/hostCommands.ts';

const { LiveRegistry } = loadSource(new URL('../src/lib/live.ts', import.meta.url), { './poll': {} });

// The two doors between Threads and Factory: a draft handed to Factory's New
// work item (factoryHandoff.svelte.ts), and a run's thread opening its run (lib/factoryLinks.ts).

const plainOf = <V>(v: V): V => JSON.parse(JSON.stringify(v));

function handoff(presets: unknown[], fail = { times: 0 }) {
  const went: string[] = [];
  const factoryDraft: { value: unknown } = { value: null };
  let loads = 0;
  const live = new LiveRegistry();
  const mod = loadSource(new URL('../src/modules/threads/factoryHandoff.svelte.ts', import.meta.url), {
    '../../lib/api/thread-flows': { listFlowPresets: async () => { loads++; if (fail.times-- > 0) throw new Error('503'); return { presets }; } },
    '../../lib/live': { appLive: live },
    '../../lib/slashActions': slashActions,
    '../../lib/confirm.svelte': {},
    '../../lib/router.svelte': { router: { go: (to: string) => went.push(to) } },
    '../../lib/stores/factoryDraft.svelte': { factoryDraft },
  });
  return { flowOfDraft: mod.flowOfDraft, shortcuts: mod.flowShortcuts, sendToFactory: mod.sendToFactory, went, factoryDraft, live, loads: () => loads };
}
const FLOWS = [
  { id: 'feature-implementation', name: 'Feature Implementation', shortcut: '/feat', workspace_id: null },
  { id: 'chord', name: 'Chord', shortcut: 'alt+shift+f', workspace_id: null },
  { id: 'none', name: 'None', shortcut: null, workspace_id: null },
  { id: 'mine', name: 'My feature', shortcut: '/Feat', workspace_id: 'ws1' },
];

test('an old flow shortcut names its flow: a whole leading token, the workspace’s own flow first', async () => {
  const h = handoff(FLOWS);
  assert.equal((await h.flowOfDraft('/feat add SSO', 'ws1')).flowId, 'mine');
  assert.equal((await h.flowOfDraft('  /FEAT', 'ws1')).name, 'My feature');
  assert.equal(await h.flowOfDraft('/feature add SSO', 'ws1'), null);
  assert.equal(await h.flowOfDraft('run /feat now', 'ws1'), null);
  assert.equal(await h.flowOfDraft('plain words', 'ws1'), null);
  assert.equal(h.loads(), 1, 'one list per workspace');
});

test('a shortcut added, renamed or deleted in Factory is known at once, without a reload', async () => {
  const flows = [...FLOWS];
  const h = handoff(flows);
  assert.equal(await h.flowOfDraft('/tidy the docs', 'ws1'), null);
  flows.push({ id: 'tidy', name: 'Tidy', shortcut: '/tidy', workspace_id: 'ws1' });
  h.live.dispatch({ type: 'resource_changed', kind: 'workflow', op: 'created' });
  assert.equal(await h.flowOfDraft('/tidy the docs', 'ws1'), null, 'another list changed');
  h.live.dispatch({ type: 'resource_changed', kind: 'thread_flow_preset', op: 'created', id: 'tidy' });
  assert.equal((await h.flowOfDraft('/tidy the docs', 'ws1'))?.flowId, 'tidy');
  // The change came while the event socket was down.
  flows.pop();
  h.live.resync();
  assert.equal(await h.flowOfDraft('/tidy the docs', 'ws1'), null);
  assert.equal(h.loads(), 3);
});

test('the / popup lists the flows after Otto’s commands, described; one Otto or the agent has is left out', async () => {
  const h = handoff([
    ...FLOWS,
    { id: 'code-review', name: 'Code Review', description: 'Reviews a diff', shortcut: '/review', workspace_id: null },
    { id: 'perf', name: 'Performance', description: 'Finds slow paths', shortcut: '/perf', workspace_id: null },
  ]);
  assert.deepEqual([...h.shortcuts.commands('ws1')], [], 'not read yet');
  await h.shortcuts.load('ws1');
  const flows = plainOf(h.shortcuts.commands('ws1')) as { name: string; description: string; source: 'flow'; group: string }[];
  assert.deepEqual(flows.map((f) => [f.name, f.description, f.group]), [
    ['feat', 'My feature', 'Send to Factory'],
    ['perf', 'Performance · Finds slow paths', 'Send to Factory'],
  ]);
  assert.deepEqual([...h.shortcuts.commands('ws2')], [], 'another workspace');
  assert.equal(h.shortcuts.match('/review the diff', 'ws1'), null, '/review stays Otto’s own');

  const otto = [{ name: 'plan', description: '', source: 'interactive' as const }];
  const agent = [{ name: 'perf', description: '', source: 'agent' as const }];
  const names = (list: readonly { name: string }[]) => list.map((c) => c.name);
  assert.deepEqual(names(withFlows('/', [...otto, ...agent], flows)), ['plan', 'feat', 'perf', 'perf']);
  assert.deepEqual(names(withFlows('/fe', [], flows)), ['feat']);
  assert.deepEqual(names(withFlows('/feat add', [], flows)), [], 'the popup closes once the text goes on');
  const own = flowRows(flows, [{ name: 'perf' }] as never);
  assert.deepEqual(names(own), ['feat']);
  assert.deepEqual([opensFlow('/feat add x', own), opensFlow('/feature x', own), opensFlow('/perf x', own)], [true, false, false]);
});

test('a failed flow list never blocks a send and is asked again', async () => {
  const h = handoff(FLOWS, { times: 1 });
  assert.equal(await h.flowOfDraft('/feat add SSO', 'ws1'), null);
  assert.equal((await h.flowOfDraft('/feat add SSO', 'ws1')).flowId, 'mine');
});

test('Send to Factory carries the text without the shortcut, the attachments and the folder', () => {
  const h = handoff(FLOWS);
  const png = { mime: 'image/png', data_base64: 'iVBORw0KGgo=', name: 'shot.png' };
  h.sendToFactory({ request: ' /feat add SSO', attachments: [png], folder: '/repo' }, { token: '/feat', flowId: 'mine', name: 'My feature' });
  assert.deepEqual(plainOf(h.factoryDraft.value), { request: 'add SSO', attachments: [png], folder: '/repo', flow_id: 'mine' });
  h.sendToFactory({ request: 'add SSO', attachments: [], folder: null }, null);
  assert.deepEqual(plainOf(h.factoryDraft.value), { request: 'add SSO', attachments: [], folder: null });
  assert.deepEqual(h.went, ['factory?new=1', 'factory?new=1']);
});

function links(items: { id: string; title: string; flow_run_id?: string }[], runs: Record<string, string>, opts: { fail?: boolean; leave?: boolean } = {}) {
  const went: string[] = [];
  const read: string[] = [];
  const window = { location: { hash: '#/threads/t1' } };
  const mod = loadSource(new URL('../src/lib/factoryLinks.ts', import.meta.url), {
    './api/factory': {
      listFactoryItems: async () => { if (opts.leave) window.location.hash = '#/git'; if (opts.fail) throw new Error('403'); return { items }; },
      getFactoryItem: async (id: string) => { read.push(id); return { id, flow_run_id: runs[id] ?? null }; },
    },
    './router.svelte': { router: { go: (to: string) => went.push(to) } },
  }, { window });
  return { open: mod.openRunInFactory, went, read };
}
const RUN = { id: 'run1', workspace_id: 'ws1', title: 'Add SSO' };

test('a run opens its work item when it has one, else its own page', async () => {
  const items = [{ id: 'i1', title: 'Add SSO' }, { id: 'i2', title: 'Add SSO' }, { id: 'i3', title: 'Other' }];
  const l = links(items, { i1: 'run0', i2: 'run1' });
  await l.open(RUN);
  assert.deepEqual(l.went, ['factory/i2']);
  assert.deepEqual(l.read, ['i1', 'i2'], 'only the items with the run’s title are read');
  const named = links([{ id: 'i9', title: 'Renamed', flow_run_id: 'run1' }], {});
  await named.open(RUN);
  assert.deepEqual([named.went, named.read], [['factory/i9'], []], 'a row that names the run answers at once');
  const none = links(items, {});
  await none.open(RUN);
  assert.deepEqual(none.went, ['factory/run/run1']);
});

test('a failed lookup still opens the run; a person who moved on is left alone', async () => {
  const failed = links([], {}, { fail: true });
  await failed.open(RUN);
  assert.deepEqual(failed.went, ['factory/run/run1']);
  const left = links([], {}, { leave: true });
  await left.open(RUN);
  assert.deepEqual(left.went, []);
});
