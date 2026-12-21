import test from 'node:test';
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { staticClosure } from './staticClosure.ts';
import { componentFunctions } from './componentFunctions.ts';

test('the shell imports the unread bell but leaves notification rows out of startup', () => {
  const root = join(import.meta.dirname, '../src/shell');
  const dependencies = staticClosure(join(root, 'App.svelte'));
  assert.ok(dependencies.has(join(root, 'NotificationBell.svelte')));
  assert.ok(!dependencies.has(join(root, 'NotificationPanel.svelte')));
});

test('closing before a lazy panel mounts preserves unread state and returns focus', () => {
  const writes: string[][] = [];
  const displayed = [{ id: 'visible', created_at: 'earlier' }, { id: 'reissued', created_at: 'now' }];
  let focused = 0, retries = 0;
  const bell = componentFunctions(new URL('../src/shell/NotificationBell.svelte', import.meta.url), ['close', 'toggle'], {
    open: false, panel: { error: null, retry: () => retries++ }, actionError: null,
    viewedIds: new Map<string, string>(), btnEl: { focus: () => focused++ },
    notifications: { displayed, markManyRead: (ids: string[]) => writes.push(ids) },
  });
  bell.toggle();
  bell.close();
  assert.equal(focused, 1);
  assert.deepEqual(writes, []);
  assert.equal(retries, 0);

  bell.panel.error = 'offline';
  bell.toggle();
  assert.equal(retries, 1);
  bell.viewedIds.set('visible', 'earlier');
  bell.viewedIds.set('reissued', 'earlier');
  bell.close(false);
  assert.deepEqual(writes, [['visible']]);
  assert.equal(focused, 1, 'an explicit route action keeps focus on its destination');
});
