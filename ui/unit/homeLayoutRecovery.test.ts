import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

function layout() {
  const box = { id: 'a', kind: 'sessions', w: 4, h: 4 };
  const persisted = [{ id: 'first', boxes: [box] }, { id: 'last', boxes: [{ ...box, id: 'b' }] }];
  const spaces = { active: 0, setNames() {}, select(n: number) { this.active = n; } };
  function load() {
    return loadSource(new URL('../src/modules/home/home.svelte.ts', import.meta.url), {
      '../../lib/stores/spaces.svelte': { spaces }, '../../lib/uiCommands/homePort': { registerHomePort() {} },
      '../../lib/stores/workspace.svelte': {}, './seed': {},
    }, { localStorage: { getItem: (k: string) => k === 'otto_home_views' ? JSON.stringify(persisted) : '1', setItem() {} } }, { relative: true }).home;
  }
  return { persisted, spaces, load };
}

test('moving a zoomed widget out of a space restores arrow navigation and rotation', () => {
  const home = layout().load();
  home.toggleZoom('a');
  assert.equal(home.rotating, false);
  assert.equal(home.moveBoxToView('first', 'a', 'last'), true);
  assert.equal(home.zoomedId, null);
  assert.equal(home.rotating, true);
  assert.equal(home.views[1].boxes[1].id, 'a');
});

test('deleting the selected last space selects its replacement on the shared floating bar', () => {
  const { spaces, load } = layout();
  const home = load();
  home.goTo(1);
  home.removeView('last');
  assert.equal(home.activeIndex, 0);
  assert.equal(spaces.active, home.activeIndex);
});

test('recovered layout ids uniquely identify each view and each independently editable widget', () => {
  const { persisted, load } = layout();
  persisted[1].id = 'first';
  persisted[1].boxes.push(persisted[0].boxes[0]);
  const home = load();
  assert.equal(new Set(home.views.map((v: any) => v.id)).size, 2);
  assert.equal(new Set(home.views.flatMap((v: any) => v.boxes.map((b: any) => b.id))).size, 3);
  home.removeBox('first', 'a');
  assert.equal(home.views[1].boxes.length, 2);
});

test('restored sizes are integer CSS grid spans just like drag resizes', () => {
  const { persisted, load } = layout();
  Object.assign(persisted[0].boxes[0], { w: 5.5, h: 3.1 });
  const box = load().views[0].boxes[0];
  assert.deepEqual([box.w, box.h], [6, 3]);
});

test('the shared-space effect preserves a new zoom chosen in the same turn by home_zoom_box', () => {
  const { load, spaces } = layout();
  const home = load();
  const { syncSpace } = componentFunctions(new URL('../src/modules/home/PinnedDashboard.svelte', import.meta.url),
    ['syncSpace'], { home, spaces, lastSpace: 0 });
  home.goTo(1);
  home.toggleZoom('b');
  syncSpace();
  assert.equal(home.zoomedId, 'b');
  spaces.select(0);
  syncSpace();
  assert.equal(home.zoomedId, null);
});
