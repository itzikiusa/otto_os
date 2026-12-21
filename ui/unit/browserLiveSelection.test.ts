import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

test('live selection reads the exact remote tab anew and never substitutes page text', async () => {
  const calls: Array<[string, boolean]> = [];
  const selection = { text: 'Selected passage', url: 'https://example.org/guide#part', title: 'Guide' };
  const { livePageSelection } = loadSource(new URL('../src/modules/browser/livePageText.ts', import.meta.url), {
    '../../lib/nativeBrowser': { nativeBrowserAvailable: false },
    '../../lib/stores/browserLive.svelte': { browserLive: { renderer: 'remote' } },
    '../../lib/api/client': {
      api: {
        bg: {
          get: async (path: string, _signal: unknown, opts: { noDedupe: boolean }) => {
            calls.push([path, opts.noDedupe]);
            if (calls.length === 1) return selection;
            if (calls.length === 2) return undefined; // 204, no active selection
            throw new Error('tab closed');
          },
        },
      },
    },
  });
  const tab = { id: 'tab/1?', mode: 'live', url: 'https://example.org/start', title: 'Start' };
  assert.deepEqual({ ...await livePageSelection(tab) }, selection);
  assert.equal(await livePageSelection(tab), null);
  assert.equal(await livePageSelection(tab), null);
  assert.equal(await livePageSelection({ ...tab, mode: 'reader' }), null);
  assert.deepEqual(calls, Array(3).fill(['/browser/tabs/tab%2F1%3F/live/selection', true]));
});
