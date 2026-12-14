import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

function preferences(values: Map<string, string>) {
  const storage = {
    lsGet: (key: string) => values.get(key) ?? null,
    lsSet: (key: string, value: string) => values.set(key, value),
    lsRemove: (key: string) => values.delete(key),
  };
  const imports = { '../storage': storage };
  const { inboxDensity } = loadSource(
    new URL('../src/lib/stores/inboxDensity.svelte.ts', import.meta.url), imports,
  ) as typeof import('../src/lib/stores/inboxDensity.svelte.ts');
  const { createListDensity } = loadSource(
    new URL('../src/lib/stores/listDensity.svelte.ts', import.meta.url), imports,
  ) as typeof import('../src/lib/stores/listDensity.svelte.ts');
  return { inboxDensity, connections: createListDensity('connections'), git: createListDensity('git') };
}

test('inbox rows default to their existing spacing and leave independent page preferences untouched', () => {
  const values = new Map([['otto.density.connections', 'comfortable'], ['otto.density.git', 'compact']]);
  const before = [...values];
  const { inboxDensity } = preferences(values);
  assert.equal(inboxDensity.value, 'default');
  assert.deepEqual([...values], before, 'reading the preference never writes a default');
  for (const mode of ['compact', 'comfortable', 'default'] as const) {
    inboxDensity.set(mode);
    const reopened = preferences(values);
    assert.equal(reopened.inboxDensity.value, mode);
    assert.equal(reopened.connections.compact, false);
    assert.equal(reopened.git.compact, true);
  }
  assert.deepEqual([...values], before);
  values.set('otto.density.inbox', 'unrecognized');
  assert.equal(preferences(values).inboxDensity.value, 'default');
});
