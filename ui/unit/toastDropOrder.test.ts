// A burst of toasts — errors too — drops a plain one before a toast whose
// close commits something (a session's Delete with Undo): the Undo must not
// end early and commit the delete (R1-006).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

test('resolving a retry removes only the matching operation, even for identical messages', () => {
  const { toasts } = loadSource(new URL('../src/lib/toast.svelte.ts', import.meta.url), {});
  try {
    const fail = (scope?: string) => toasts.error('Couldn’t create workspace', 'Try again', scope);
    const first = fail('user-1/folder-a');
    assert.equal(fail('user-1/folder-a'), first);
    assert.equal(toasts.toasts[0].count, 2);
    const otherPath = fail('user-1/folder-b');
    const otherUser = fail('user-2/folder-a');
    const unrelated = fail();
    toasts.error('Couldn’t create workspace', 'Different reason', 'user-1/folder-a');
    assert.equal(toasts.toasts.length, 5);
    toasts.resolveErrors('user-1/folder-a');
    toasts.resolveErrors('user-1/folder-a');
    assert.deepEqual(Array.from(toasts.toasts, (t: { id: number }) => t.id), [otherPath, otherUser, unrelated]);
  } finally {
    toasts.dismissAll();
  }
});

test('a burst drops plain toasts before an undo toast', () => {
  const { toasts } = loadSource(new URL('../src/lib/toast.svelte.ts', import.meta.url), {});
  const closed: string[] = [];
  toasts.push('info', 'Deleted “prod”', undefined, 6000, { action: { label: 'Undo', run() {} }, onClose: (r: string) => closed.push(r) });
  for (let i = 0; i < 6; i++) toasts.info(`other ${i}`);
  assert.deepEqual(closed, [], 'the undo toast is still up');
  assert.ok(toasts.toasts.some((t: { title: string }) => t.title === 'Deleted “prod”'));
  assert.equal(toasts.toasts.length, 5);
  for (const t of [...toasts.toasts]) toasts.dismiss(t.id);
});

test('a burst of errors drops an error before an undo toast', () => {
  const { toasts } = loadSource(new URL('../src/lib/toast.svelte.ts', import.meta.url), {});
  const closed: string[] = [];
  toasts.push('info', 'Session deleted', undefined, 6000, { action: { label: 'Undo', run() {} }, onClose: (r: string) => closed.push(r) });
  for (let i = 0; i < 6; i++) toasts.error(`failed ${i}`);
  assert.deepEqual(closed, [], 'the undo toast is still up');
  assert.equal(toasts.toasts.length, 5);
  for (const t of [...toasts.toasts]) toasts.dismiss(t.id);
});
