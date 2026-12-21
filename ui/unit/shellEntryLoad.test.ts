import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

test('cold tray navigation can warm the shell cache during await and retry a failed chunk', async () => {
  let inTemplate = true;
  let attempts = 0;
  const { once } = componentFunctions(new URL('../src/App.svelte', import.meta.url), ['once'], {
    untrack<T>(load: () => T) {
      const previous = inTemplate;
      inTemplate = false;
      try { return load(); } finally { inTemplate = previous; }
    },
  });
  const shell = once(async () => {
    // loadPage clears a reactive error entry before the first await.
    assert.equal(inTemplate, false, 'a reactive cache write during template evaluation would throw');
    if (++attempts === 1) throw new Error('offline');
    return 'mcp';
  });
  const pending = shell();
  assert.equal(inTemplate, true);
  assert.equal(shell(), pending);
  await assert.rejects(pending, /offline/);
  assert.equal(await shell(), 'mcp');
  assert.equal(await shell(), 'mcp');
  assert.equal(attempts, 2);
  assert.equal(inTemplate, true);
});
