import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { availableModules, moveAmong, moveWithinGroup } from '../src/lib/sidebar.ts';

test('Move down in Appearance skips rows moved to Favorites and preserves their original slots', () => {
  let order: string[] = [];
  const sidebarResolved = availableModules(() => true, []);
  const c = componentFunctions(new URL('../src/modules/settings/AppearanceSidebar.svelte', import.meta.url),
    ['moveSidebarItem'], { sidebarResolved, moveWithinGroup, moveAmong, sidebarFavIds: ['agents'],
      ui: { sidebarFavorites: ['agents'], setSidebarOrder(ids: string[]) { order = ids; } } });
  c.moveSidebarItem('home', 1);
  assert.deepEqual(order.slice(0, 4), ['threads', 'agents', 'home', 'rooms']);
  c.moveSidebarItem('threads', -1);
  assert.deepEqual(order.slice(0, 4), ['threads', 'agents', 'home', 'rooms']);
});
