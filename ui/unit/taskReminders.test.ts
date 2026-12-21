import { test } from 'node:test';
import assert from 'node:assert/strict';
import { checkTaskReminders } from '../src/shell/taskReminders.ts';
import { readTasks, writeTasks } from '../src/lib/workspaceTasks.ts';

test('a late action import cannot consume a reminder for a hidden or abandoned workspace', async () => {
  const scope = { user: 'owner', workspace: 'studio' };
  const values = new Map<string, string>();
  const installed = { localStorage: {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, value),
  }, document: { visibilityState: 'visible' } };
  const old = new Map<string, PropertyDescriptor | undefined>();
  try {
    for (const [key, value] of Object.entries(installed)) {
      old.set(key, Object.getOwnPropertyDescriptor(globalThis, key));
      Object.defineProperty(globalThis, key, { configurable: true, value });
    }
    const task = { id: 'one', name: 'Read', links: [], details: { reminder: 10 } };
    assert.ok(writeTasks(scope, readTasks(scope)!, [task]));
    const offers: string[] = [];
    let current = true;
    const check = () => checkTaskReminders(scope, () => current, id => offers.push(id));
    const waiting = check();
    current = false;
    await waiting;
    current = true;
    const hiding = check();
    installed.document.visibilityState = 'hidden';
    await hiding;
    assert.deepEqual(offers, []);
    installed.document.visibilityState = 'visible';
    await check();
    await check();
    assert.deepEqual(offers, ['one']);
  } finally {
    for (const [key, descriptor] of old) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else Reflect.deleteProperty(globalThis, key);
    }
  }
});
