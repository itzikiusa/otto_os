// Dragging a page in the sidebar or the Rail (shell/sidebarDrag.svelte.ts): in and
// out of Favorites at any time, and in order inside its own section.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { insertFavorite, moveAmong, reorderAmong } from '../src/lib/sidebar.ts';
import { loadSource } from './sourceHarness.ts';

const modules = [
  { id: 'home', group: 'work' }, { id: 'agents', group: 'work' }, { id: 'threads', group: 'work' },
  { id: 'git', group: 'build' }, { id: 'vault', group: 'build' },
];

function setup(favorites: string[], rowsTakeOut = false) {
  const orders: unknown[][] = [];
  const ui = {
    sidebarFavorites: favorites,
    setSidebarFavorites(next: string[]) { this.sidebarFavorites = next; },
    removeSidebarFavorite(id: string) { this.sidebarFavorites = this.sidebarFavorites.filter((x) => x !== id); },
    reorderSidebar(...a: unknown[]) { orders.push(a); },
  };
  const navUsage = { addFavorite(id: string, before?: string) { ui.sidebarFavorites = insertFavorite(ui.sidebarFavorites, id, before); } };
  const { SidebarDrag } = loadSource(new URL('../src/shell/sidebarDrag.svelte.ts', import.meta.url), {
    '../lib/sidebar': { moveAmong, reorderAmong },
    '../lib/stores/navUsage.svelte': { navUsage },
    '../lib/stores/ui.svelte': { ui },
  }, { setTimeout: () => 0 });
  const drag = new SidebarDrag(() => ({ favorites: ui.sidebarFavorites, modules }), rowsTakeOut);
  return { drag, ui, orders };
}

function event() {
  const e = { prevented: 0, stopped: 0, dataTransfer: { setData() {}, effectAllowed: '', dropEffect: '' }, preventDefault() { e.prevented++; }, stopPropagation() { e.stopped++; } };
  return e;
}

test('what a drop does depends on where it lands', () => {
  const { drag } = setup(['agents']);
  assert.equal(drag.kind('git', 'agents'), 'favorite');
  assert.equal(drag.kind('agents', 'git'), 'out');
  assert.equal(drag.kind('home', 'threads'), 'order');
  assert.equal(drag.kind('home', 'git'), null, 'a page stays in its section');
  assert.equal(drag.kind('home', 'home'), null);
  assert.equal(drag.kind(null, 'home'), null);
});

test('a page dropped on a favorite joins there; a favorite dropped on another trades places', () => {
  const { drag, ui } = setup(['agents', 'vault']);
  drag.start(event(), 'git');
  const over = event();
  drag.over(over, 'vault');
  assert.deepEqual([over.prevented, drag.overId, drag.side], [1, 'vault', 'before']);
  drag.drop(event(), 'vault');
  assert.deepEqual([...ui.sidebarFavorites], ['agents', 'git', 'vault']);
  assert.deepEqual([drag.id, drag.overId, drag.zone], [null, null, null]);
  drag.start(event(), 'agents');
  drag.over(event(), 'vault');
  assert.equal(drag.side, 'after');
  drag.drop(event(), 'vault');
  assert.deepEqual([...ui.sidebarFavorites], ['git', 'vault', 'agents']);
});

test('an area takes only what it can use', () => {
  const { drag, ui } = setup(['agents']);
  drag.start(event(), 'git');
  assert.deepEqual([drag.zoneTakes('favorites'), drag.zoneTakes('rest')], [true, false]);
  const refused = event();
  drag.zoneOver(refused, 'rest', 'work');
  assert.deepEqual([refused.prevented, drag.zone], [0, null]);
  drag.zoneDrop(event(), 'favorites');
  assert.deepEqual([...ui.sidebarFavorites], ['agents', 'git']);
  drag.start(event(), 'agents');
  drag.zoneOver(event(), 'rest', 'build');
  assert.equal(drag.zone, 'build');
  drag.zoneDrop(event(), 'rest');
  assert.deepEqual([...ui.sidebarFavorites], ['git']);
});

test('on the Rail any other row takes a favorite out; in the Navigator the section around it does', () => {
  const rail = setup(['agents'], true);
  rail.drag.start(event(), 'agents');
  rail.drag.over(event(), 'git');
  assert.equal(rail.drag.zone, 'git');
  rail.drag.drop(event(), 'git');
  assert.deepEqual([...rail.ui.sidebarFavorites], []);
  const nav = setup(['agents']);
  nav.drag.start(event(), 'agents');
  const over = event();
  nav.drag.over(over, 'git');
  assert.deepEqual([over.prevented, over.stopped], [0, 0], 'it bubbles to the section');
});

test('a drop inside its own section reorders the saved order', () => {
  const { drag, ui, orders } = setup([]);
  drag.start(event(), 'home');
  drag.drop(event(), 'threads');
  assert.deepEqual(orders.map(([, from, to]) => [from, to]), [['home', 'threads']]);
  assert.deepEqual([...ui.sidebarFavorites], []);
});

test('Option and an arrow move a favorite, plain arrows do not', () => {
  const { drag, ui } = setup(['agents', 'git']);
  const moved: string[] = [];
  const props = drag.rowProps('agents', (id: string) => moved.push(id));
  const key = (k: string, altKey: boolean) => ({ ...event(), key: k, altKey, metaKey: false, ctrlKey: false });
  props.onkeydown(key('ArrowDown', false));
  assert.deepEqual([...ui.sidebarFavorites], ['agents', 'git']);
  props.onkeydown(key('ArrowDown', true));
  assert.deepEqual([...ui.sidebarFavorites], ['git', 'agents']);
  assert.deepEqual(moved, ['agents']);
  assert.equal(drag.rowProps('home', () => {}).onkeydown, undefined);
});
