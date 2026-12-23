// Dragging in the connection list: which heading takes what, and which move it
// asks for. The page turns those into the same calls its menus make.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import type { ConnectionSection } from '../src/lib/api/types.ts';
import type { ListGroup } from '../src/modules/connections/connectionRows.ts';

const SRC = new URL('../src/modules/connections/', import.meta.url);
const sec = (id: string, parent_id: string | null = null) => ({ id, name: id, parent_id, position: 0 }) as ConnectionSection;
const group = (key: string, section: ConnectionSection | null = null): ListGroup => ({ key, label: key, items: [], section });
const open = group('open'), pinned = group('pinned'), ungrouped = group('ungrouped');
const platform = group('platform', sec('platform')), archive = group('archive', sec('archive'));

function setup() {
  const moves: string[] = [];
  const { directoryDrag, nestsInItself } = loadSource(new URL('directoryDrag.svelte.ts', SRC), {});
  const drag = directoryDrag({
    cluster: (id: string, to: string | null) => moves.push(`cluster ${id} > ${to}`),
    section: (id: string, to: string | null) => moves.push(`section ${id} > ${to}`),
  });
  const event = () => {
    const seen = { prevented: false, data: '' };
    return { seen, preventDefault() { seen.prevented = true; }, stopPropagation() {}, dataTransfer: { setData: (_: string, v: string) => { seen.data = v; } } };
  };
  /** Hover and drop on a heading; was the drop allowed there? */
  const drop = (to: ListGroup): boolean => {
    const at = drag.heading(to);
    if (!at) return false;
    const over = event();
    at.ondragover(over);
    at.ondrop(event());
    return over.seen.prevented;
  };
  return { drag, drop, event, moves, nestsInItself };
}

test('a cluster is filed in the section it is dropped on; Ungrouped takes it out', () => {
  const { drag, drop, event, moves } = setup();
  const start = event();
  drag.row('events').ondragstart(start);
  assert.equal(start.seen.data, 'events');
  assert.deepEqual([platform, archive, ungrouped].map(g => drag.takes(g)), [true, true, true]);
  assert.equal(drop(platform), true);
  assert.equal(drag.takes(archive), false, 'the drag is over');
  drag.row('events').ondragstart(event());
  assert.equal(drop(ungrouped), true);
  assert.deepEqual(moves, ['cluster events > platform', 'cluster events > null']);
});

test('a section moves into another one or to the top level, never onto its own heading', () => {
  const { drag, drop, event, moves } = setup();
  const start = () => drag.heading(platform).ondragstart(event());
  start();
  assert.equal(drag.takes(platform), false);
  assert.equal(drop(platform), false);
  assert.equal(drop(archive), true);
  start();
  assert.equal(drop(ungrouped), true);
  assert.deepEqual(moves, ['section platform > archive', 'section platform > null']);
});

test('Open now and Pinned take nothing, and nothing moves without a drag', () => {
  const { drag, drop, event, moves } = setup();
  assert.equal(drop(platform), false);
  drag.row('events').ondragstart(event());
  assert.deepEqual([open, pinned].map(g => [drag.takes(g), drop(g)]), [[false, false], [false, false]]);
  drag.row('events').ondragend();
  assert.equal(drop(platform), false);
  assert.deepEqual(moves, []);
});

test('Ungrouped is listed while something is dragged, once', () => {
  const { drag, event } = setup();
  const keys = (groups: ListGroup[]) => drag.groups(groups).map((g: ListGroup) => g.key).join();
  assert.equal(keys([pinned, platform]), 'pinned,platform');
  drag.row('events').ondragstart(event());
  assert.equal(keys([pinned, platform]), 'pinned,platform,ungrouped');
  assert.equal(keys([platform, ungrouped]), 'platform,ungrouped');
  drag.end();
  assert.equal(keys([platform]), 'platform');
});

test('a section cannot go inside itself or anything below it', () => {
  const { nestsInItself } = setup();
  const sections = [sec('a'), sec('b', 'a'), sec('c', 'b'), sec('d')];
  assert.deepEqual(['a', 'b', 'c', 'd', null].map(to => nestsInItself(sections, 'a', to)), [true, true, true, false, false]);
  assert.equal(nestsInItself(sections, 'c', 'a'), false);
  assert.equal(nestsInItself([sec('x', 'y'), sec('y', 'x')], 'z', 'x'), false, 'a broken tree still ends');
});

test('moving a section: one call, none when it stays or would nest in itself', async () => {
  const { nestsInItself } = setup();
  const calls: unknown[] = [], errors: string[] = [];
  const sections = [sec('a'), sec('b', 'a'), sec('d')];
  const { moveSection } = componentFunctions(new URL('ConnectionsPage.svelte', SRC), ['moveSection'], {
    nestsInItself, connectionList: { sections },
    api: { post: async (path: string, body: { parent_id: string | null }) => { calls.push([path, body.parent_id]); return { ...sections[0], ...body }; } },
    toasts: { error: (title: string) => errors.push(title) },
    toastError() {},
  });
  await moveSection(sections[0], 'b');
  await moveSection(sections[1], 'a');
  assert.deepEqual([calls, errors], [[], ['Invalid move']]);
  await moveSection(sections[1], 'd');
  await moveSection(sections[1], null);
  assert.deepEqual(calls, [['/connection-sections/b/move', 'd'], ['/connection-sections/b/move', null]]);
});

test('Test on a cluster says the result and leaves it on the row', async () => {
  const said: string[] = [], checks: unknown[] = [], paths: string[] = [];
  let answer: () => unknown = () => ({ ok: true, message: '3 brokers', latency_ms: 12 });
  const { testCluster } = loadSource(new URL('clusterTest.ts', SRC), {
    '../../lib/api/client': { api: { post: async (path: string) => { paths.push(path); return answer(); } } },
    '../../lib/stores/connectionList.svelte': { connectionList: { recordCheck: (id: string, c: { ok: boolean; message: string; latencyMs: number | null }) => checks.push([id, c.ok, c.message, c.latencyMs]) } },
    '../../lib/toast.svelte': { toasts: { success: (t: string, b: string) => said.push(`${t}: ${b}`), error: (t: string, b: string) => said.push(`${t}: ${b}`) } },
    '../../lib/toastError': { toastError: (t: string) => said.push(t) },
  });
  await testCluster({ id: 'k/1' });
  answer = () => ({ ok: false, message: 'refused', latency_ms: 3 });
  await testCluster({ id: 'k/1' });
  answer = () => { throw new Error('offline'); };
  await testCluster({ id: 'k/1' });
  assert.deepEqual(said, ['Connected: 3 brokers · 12ms', 'Couldn’t connect: refused', 'Couldn’t run the test']);
  assert.deepEqual(checks.slice(0, 2), [['k/1', true, '3 brokers', 12], ['k/1', false, 'refused', null]]);
  assert.equal((checks[2] as unknown[])[1], false);
  assert.deepEqual([...new Set(paths)], ['/brokers/clusters/k%2F1/test']);
});
